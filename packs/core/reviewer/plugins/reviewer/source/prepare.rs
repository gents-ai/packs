//! The review step: reads the pull request, its changed files and the house
//! rules from the base branch, decides what is read (slices, skipped files,
//! what a re-review leaves out), finds the call sites the readers start
//! from, writes the run's plan and starts its first stage. Nothing here is
//! chosen by pull-request content: the repository comes from the allowlist,
//! the rule files from the settings and the base branch from GitHub.
use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::config::Settings;
use crate::prompts::PrMeta;
use crate::run::{Earlier, Plan, RunDoc, SliceContext, RUN_FIELDS};
use crate::slices::{self, ChangedFile, Limits};
use crate::symbols;
use crate::{flow, target, time, wire, Call, NO_TOKEN};

const FILE_PAGES: usize = 3;
const MAX_TEXTS: usize = 40;
const MAX_SEARCHES: usize = 9;
const MAX_CALLER_FILES: usize = 30;
const MAX_EARLIER: usize = 10;
pub const STUCK_MINUTES: u64 = 45;

pub fn run(call: &Call) -> Value {
    match call.step() {
        "start" => start(call),
        "load" => load(call),
        "pulled" => pulled(call),
        "rules" => rules(call),
        "texts" => texts(call),
        "searched" => searched(call),
        "callers" => callers(call),
        other => call.fail(&format!("no step {other:?}"), Vec::new()),
    }
}

fn start(call: &Call) -> Value {
    let today = time::iso(time::day_start(call.now_ms));
    wire::data_round(
        vec![
            crate::config::query(),
            target::query(&call.target_id),
            wire::data_query("status", "ReviewerStatus", json!({ "status_id": { "_eq": "github" } }), &["owner_login"], 1),
            wire::data_query("runs", "ReviewRun", json!({ "target_id": { "_eq": call.target_id } }), RUN_FIELDS, 50),
            wire::data_query("posted", "ReviewDraft", json!({ "target_id": { "_eq": call.target_id }, "status": { "_eq": "posted" } }), &["head_sha", "findings", "posted_at", "posted_url"], 50),
            wire::data_query("today", "ReviewRun", json!({ "created_at": { "_ge": today } }), &["_docID"], 1000),
        ],
        json!({ "step": "load" }),
    )
}

fn first(input: &Value, id: &str) -> Option<Map<String, Value>> {
    wire::rows(input, id).ok().and_then(|r| r.into_iter().next())
}

/// The repository and number this command is about: the target's, or for a
/// pull request not seen yet, the command's payload.
fn subject(call: &Call) -> Option<(String, i64)> {
    let (repo, number) = call.target_id.rsplit_once('#')?;
    Some((repo.to_ascii_lowercase(), number.parse().ok().filter(|n: &i64| *n > 0)?))
}

fn load(call: &Call) -> Value {
    let (settings, refused) = Settings::from_input(call.input);
    if let Some(error) = refused {
        return call.fail(&error, Vec::new());
    }
    let Some((repo, number)) = subject(call) else { return call.fail("the command names no pull request", Vec::new()) };
    if !settings.enabled {
        return call.finish(Vec::new(), "warning", "the reviewer is off; turn it on to review", Vec::new());
    }
    if !settings.allows(&repo) {
        return call.fail(&format!("{repo} is not on the repository allowlist"), Vec::new());
    }
    let Some(token) = call.token.as_deref() else { return call.fail(NO_TOKEN, Vec::new()) };
    let owner_initiated = call.origin == "page";
    let today = wire::rows(call.input, "today").map(|r| r.len()).unwrap_or(0);
    if !owner_initiated && today >= settings.usize("daily_review_limit") {
        return call.finish(Vec::new(), "warning", &format!("the daily review limit ({}) is reached; the pull request waits", settings.int("daily_review_limit")), Vec::new());
    }
    let runs = wire::rows(call.input, "runs").unwrap_or_default();
    let busy = runs.iter().any(|r| wire::text(r, "status") == "running" && time::parse(wire::text(r, "updated_at")).is_some_and(|t| call.now_ms.saturating_sub(t) < STUCK_MINUTES * 60_000));
    if busy && !owner_initiated {
        return call.finish(Vec::new(), "info", "a review of this pull request is already running", Vec::new());
    }
    let head = call.payload_field("head_sha");
    let base = call.payload_field("base_sha");
    let mut requests = vec![wire::github_get("pull", &format!("/repos/{repo}/pulls/{number}"), token)];
    let commit_mode = head.len() == 40 && base.len() == 40 && head.bytes().chain(base.bytes()).all(|b| b.is_ascii_hexdigit());
    if commit_mode {
        requests.push(wire::github_get("compare", &format!("/repos/{repo}/compare/{base}...{head}"), token));
    } else {
        for page in 1..=FILE_PAGES {
            requests.push(wire::github_get(&format!("files{page}"), &format!("/repos/{repo}/pulls/{number}/files?per_page=100&page={page}"), token));
        }
    }
    let owner = first(call.input, "status").map(|r| wire::text(&r, "owner_login").to_owned()).unwrap_or_default();
    if owner.is_empty() {
        requests.push(wire::github_get("user", "/user", token));
    }
    let carried = json!({
        "settings": call.input.pointer("/data_results/settings"),
        "target": first(call.input, "target"),
        "runs": runs,
        "posted": wire::rows(call.input, "posted").unwrap_or_default(),
        "owner": owner,
        "commit_mode": commit_mode,
        "head": head,
        "base": base,
        "repo": repo,
        "number": number,
    });
    wire::http_round(requests, json!({ "step": "pulled", "carried": carried }))
}

fn settings_of(call: &Call) -> Settings {
    let input = json!({ "data_results": { "settings": call.state["carried"]["settings"] } });
    Settings::from_input(&input).0
}

fn normalised(patch: &str) -> Vec<String> {
    let mut lines: Vec<String> = patch.lines().filter(|l| (l.starts_with('+') || l.starts_with('-')) && !l.starts_with("+++") && !l.starts_with("---")).map(|l| l.split_whitespace().collect::<String>()).collect();
    lines.sort();
    lines
}

/// Changed lines between two versions of one file's patch, ignoring line
/// numbers and whitespace: a rebase alone changes nothing.
pub fn patch_delta(old: Option<&str>, new: Option<&str>) -> usize {
    let (a, b) = (old.map(normalised).unwrap_or_default(), new.map(normalised).unwrap_or_default());
    let (mut i, mut j, mut delta) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Equal => {
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => {
                delta += 1;
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                delta += 1;
                j += 1;
            }
        }
    }
    delta + (a.len() - i) + (b.len() - j)
}

fn pulled(call: &Call) -> Value {
    let carried = &call.state["carried"];
    let settings = settings_of(call);
    let repo = carried["repo"].as_str().unwrap_or_default().to_owned();
    let number = carried["number"].as_i64().unwrap_or_default();
    let commit_mode = carried["commit_mode"].as_bool().unwrap_or(false);
    let pull = match wire::http(call.input, "pull") {
        Ok(a) if a.ok() => a.json().unwrap_or(Value::Null),
        Ok(a) => return call.fail(&a.refusal(), Vec::new()),
        Err(e) => return call.fail(&e, Vec::new()),
    };
    if !commit_mode && pull["state"].as_str() != Some("open") {
        return call.finish(Vec::new(), "info", "the pull request is closed; nothing to review", Vec::new());
    }
    let owner = carried["owner"].as_str().filter(|o| !o.is_empty()).map(str::to_owned).or_else(|| {
        wire::http(call.input, "user").ok().and_then(|a| a.json()).and_then(|u| u["login"].as_str().map(str::to_owned))
    });
    let author = pull.pointer("/user/login").and_then(Value::as_str).unwrap_or_default().to_owned();
    let (head_sha, base_sha) = if commit_mode {
        (carried["head"].as_str().unwrap_or_default().to_owned(), carried["base"].as_str().unwrap_or_default().to_owned())
    } else {
        (pull.pointer("/head/sha").and_then(Value::as_str).unwrap_or_default().to_owned(), pull.pointer("/base/sha").and_then(Value::as_str).unwrap_or_default().to_owned())
    };
    let pr = PrMeta {
        repo: repo.clone(),
        number,
        title: pull["title"].as_str().unwrap_or_default().to_owned(),
        author: author.clone(),
        body: wire::clip(pull["body"].as_str().unwrap_or_default(), 8000),
        base_ref: pull.pointer("/base/ref").and_then(Value::as_str).unwrap_or_default().to_owned(),
        base_sha,
        head_sha: head_sha.clone(),
        own: owner.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(&author)),
    };
    let mut files: Vec<ChangedFile> = Vec::new();
    let mut limitations = Vec::new();
    if commit_mode {
        match wire::http(call.input, "compare") {
            Ok(a) if a.ok() => {
                let body = a.json().unwrap_or(Value::Null);
                files = slices::parse_files(&body["files"]);
                if files.len() >= 300 {
                    limitations.push("GitHub lists at most 300 changed files for a commit range; files past those were not read".into());
                }
            }
            Ok(a) => return call.fail(&a.refusal(), Vec::new()),
            Err(e) => return call.fail(&e, Vec::new()),
        }
    } else {
        for page in 1..=FILE_PAGES {
            match wire::http(call.input, &format!("files{page}")) {
                Ok(a) if a.ok() => files.extend(slices::parse_files(&a.json().unwrap_or(Value::Null))),
                Ok(a) => return call.fail(&a.refusal(), Vec::new()),
                Err(e) => return call.fail(&e, Vec::new()),
            }
        }
        if pull["changed_files"].as_u64().is_some_and(|n| n as usize > files.len()) {
            limitations.push(format!("the pull request changes {} files; only the first {} GitHub lists were considered", pull["changed_files"], files.len()));
        }
    }
    // A re-review reads only what changed in the pull request's own change
    // since the review that was posted.
    let runs: Vec<Map<String, Value>> = serde_json::from_value(carried["runs"].clone()).unwrap_or_default();
    let posted: Vec<Map<String, Value>> = serde_json::from_value(carried["posted"].clone()).unwrap_or_default();
    let last_posted = posted.iter().filter(|d| wire::text(d, "head_sha") != head_sha).max_by_key(|d| wire::text(d, "posted_at").to_owned());
    let previous = last_posted.and_then(|d| runs.iter().find(|r| wire::text(r, "head_sha") == wire::text(d, "head_sha"))).and_then(|r| RunDoc::from_row(r).ok());
    let forced = call.action == "rereview" || call.origin == "page";
    let mut mode = if commit_mode { "commit" } else { "full" }.to_owned();
    let mut unchanged = Vec::new();
    if let (Some(prev), false) = (&previous, commit_mode) {
        let old: BTreeMap<&str, Option<&str>> = prev.plan.files.iter().map(|f| (f.path.as_str(), f.patch.as_deref())).collect();
        let mut delta = 0;
        for f in &files {
            let d = patch_delta(old.get(f.path.as_str()).copied().flatten(), f.patch.as_deref());
            if d == 0 && old.contains_key(f.path.as_str()) {
                unchanged.push(f.path.clone());
            }
            delta += d;
        }
        if delta < settings.usize("rereview_min_changed_lines").max(1) && !forced {
            let writes = carried["target"]["_docID"].as_str().map(|doc| vec![wire::update("ReviewTarget", doc, json!({ "reviewed_sha": head_sha, "stage": "reviewed", "stage_note": "no change to the pull request's own diff since the last review", "updated_at": call.now }))]).unwrap_or_default();
            return call.finish(Vec::new(), "info", "nothing changed in the pull request's own diff since the last posted review", writes);
        }
        mode = "incremental".into();
    }
    let rule_files = settings.repo(&repo).map(|r| r.list("rule_files")).unwrap_or_default();
    let Some(token) = call.token.as_deref() else { return call.fail(NO_TOKEN, Vec::new()) };
    let mut requests: Vec<Value> = rule_files.iter().enumerate().map(|(i, p)| wire::github_raw(&format!("rule{i}"), &repo, p, &pr.base_ref, token)).collect();
    let previous_sha = previous.as_ref().map(|p| p.head_sha.clone());
    if let Some(prev) = &previous_sha {
        requests.push(wire::github_get("since", &format!("/repos/{repo}/compare/{prev}...{head_sha}"), token));
    }
    let earlier: Vec<Earlier> = last_posted
        .map(|d| serde_json::from_str::<Vec<Value>>(wire::text(d, "findings")).unwrap_or_default())
        .unwrap_or_default()
        .iter()
        .take(MAX_EARLIER)
        .enumerate()
        .map(|(i, c)| Earlier {
            id: format!("p{}", i + 1),
            path: c["path"].as_str().unwrap_or_default().into(),
            line: c["line"].as_u64().unwrap_or(0) as u32,
            title: c["title"].as_str().unwrap_or_default().into(),
            said: wire::clip(c["body"].as_str().unwrap_or_default(), 1500),
            raised_at: previous_sha.clone().unwrap_or_default(),
        })
        .collect();
    let target_row: Map<String, Value> = serde_json::from_value(carried["target"].clone()).unwrap_or_default();
    let plan = Plan {
        pr,
        mode,
        previous_sha,
        origin: call.origin.clone(),
        notes: settings.repo(&repo).map(|r| r.text("notes").to_owned()).unwrap_or_default(),
        files,
        unchanged,
        dismissed: target::dismissed(&target_row),
        already_raised: earlier.iter().map(|e| format!("{} ({}:{})", e.title, e.path, e.line)).collect(),
        earlier: if mode_reviews_earlier(&previous) { earlier } else { Vec::new() },
        limitations,
        ..Plan::default()
    };
    let mut state = call.state.clone();
    state["step"] = json!("rules");
    state["plan"] = serde_json::to_value(&plan).unwrap_or_default();
    state["rule_files"] = json!(rule_files);
    wire::http_round(requests, state)
}

fn mode_reviews_earlier(previous: &Option<RunDoc>) -> bool {
    previous.is_some()
}

fn plan_of(call: &Call) -> Plan {
    serde_json::from_value(call.state["plan"].clone()).unwrap_or_default()
}

fn with_plan(call: &Call, step: &str, plan: &Plan) -> Value {
    let mut state = call.state.clone();
    state["step"] = json!(step);
    state["plan"] = serde_json::to_value(plan).unwrap_or_default();
    state
}

fn rules(call: &Call) -> Value {
    let settings = settings_of(call);
    let mut plan = plan_of(call);
    let max = settings.usize("max_rule_file_bytes");
    let names: Vec<String> = serde_json::from_value(call.state["rule_files"].clone()).unwrap_or_default();
    // A local plan arrives with its house rules already read from the base tree.
    let mut rules = std::mem::take(&mut plan.house_rules);
    for (i, name) in names.iter().enumerate() {
        let Ok(answer) = wire::http(call.input, &format!("rule{i}")) else { continue };
        if !answer.ok() || answer.body.trim().is_empty() || rules.len() >= max {
            continue;
        }
        let room = max - rules.len();
        rules.push_str(&format!("## `{name}`\n\n{}\n\n", wire::clip(&answer.body, room)));
        plan.rule_files_read.push(name.clone());
    }
    plan.house_rules = rules;
    if let Ok(since) = wire::http(call.input, "since") {
        if let Some(body) = since.json().filter(|_| since.ok()) {
            let commits: Vec<Value> = body["commits"].as_array().into_iter().flatten().map(|c| json!({"sha": c["sha"], "message": wire::clip(c.pointer("/commit/message").and_then(Value::as_str).unwrap_or_default(), 300)})).collect();
            plan.commits_since = Value::Array(commits);
            let paths: Vec<&str> = plan.earlier.iter().map(|e| e.path.as_str()).collect();
            let diffs: Vec<Value> = body["files"].as_array().into_iter().flatten().filter(|f| f["filename"].as_str().is_some_and(|p| paths.contains(&p))).map(|f| json!({"path": f["filename"], "patch": wire::clip(f["patch"].as_str().unwrap_or_default(), 8000)})).collect();
            plan.diffs_since = Value::Array(diffs);
        }
    }
    let globs = settings.list("generated_globs");
    let limits = Limits {
        above: settings.usize("slice_above_changed_lines"),
        max_changed: settings.usize("slice_max_changed_lines"),
        max_files: settings.usize("slice_max_files"),
        max_slices: settings.usize("max_slices"),
        too_large: settings.usize("max_changed_lines"),
    };
    let unchanged = plan.unchanged.clone();
    let reading: Vec<ChangedFile> = plan.files.iter().filter(|f| !unchanged.contains(&f.path)).cloned().collect();
    let sliced = slices::plan(&reading, &globs, limits);
    if sliced.too_large {
        return refuse_too_large(call, &plan, sliced.changed);
    }
    plan.skipped = sliced.skipped;
    plan.skipped.extend(unchanged.iter().map(|p| (p.clone(), format!("unchanged since the review of `{}`", plan.previous_sha.as_deref().unwrap_or_default().get(..7).unwrap_or_default()))));
    plan.slices = sliced.slices;
    plan.beyond = sliced.beyond;
    if !plan.beyond.is_empty() {
        plan.limitations.push(format!("{} slice(s) beyond the limit of {} were not read: {}", plan.beyond.len(), limits.max_slices, plan.beyond.iter().map(|s| format!("`{}`", s.name)).collect::<Vec<_>>().join(", ")));
    }
    let wanted: Vec<String> = plan.slices.iter().flat_map(|s| s.paths.iter()).filter(|p| plan.file(p).is_some_and(|f| f.status != "removed")).take(MAX_TEXTS).cloned().collect();
    if let Some(root) = plan.local.as_ref().map(|l| l.root.clone()) {
        let texts: BTreeMap<String, String> = wanted.iter().filter_map(|p| crate::local::read_text(&root, p).map(|t| (p.clone(), t))).collect();
        let mut state = with_plan(call, "texts", &plan);
        state["local_texts"] = json!(texts);
        let sub = json!({});
        return texts_of(&call.with_input(&sub).with_state(state));
    }
    let Some(token) = call.token.as_deref() else { return call.fail(NO_TOKEN, Vec::new()) };
    let requests: Vec<Value> = wanted.iter().enumerate().map(|(i, p)| wire::github_raw(&format!("x{i}"), &plan.pr.repo, p, &plan.pr.head_sha, token)).collect();
    let mut state = with_plan(call, "texts", &plan);
    state["wanted"] = json!(wanted);
    if requests.is_empty() {
        let sub = json!({});
        return texts(&call.with_input(&sub).with_state(state));
    }
    wire::http_round(requests, state)
}

fn refuse_too_large(call: &Call, plan: &Plan, changed: usize) -> Value {
    let note = format!("too large to review: {changed} changed lines");
    let writes = call.state["carried"]["target"]["_docID"].as_str().map(|doc| vec![wire::update("ReviewTarget", doc, json!({ "stage": "skipped", "stage_note": note, "failed_sha": plan.pr.head_sha, "updated_at": call.now }))]).unwrap_or_default();
    call.finish(Vec::new(), "warning", &note, writes)
}

fn texts(call: &Call) -> Value {
    texts_of(call)
}

fn texts_of(call: &Call) -> Value {
    let mut plan = plan_of(call);
    let wanted: Vec<String> = serde_json::from_value(call.state["wanted"].clone()).unwrap_or_default();
    let mut texts: BTreeMap<String, String> = serde_json::from_value(call.state["local_texts"].clone()).unwrap_or_default();
    for (i, path) in wanted.iter().enumerate() {
        if let Some(a) = wire::http(call.input, &format!("x{i}")).ok().filter(|a| a.ok()) {
            texts.insert(path.clone(), a.body);
        }
    }
    let mut names: Vec<String> = Vec::new();
    let mut helpers: Vec<String> = Vec::new();
    for slice in &plan.slices {
        let files: Vec<&ChangedFile> = slice.paths.iter().filter_map(|p| plan.file(p)).collect();
        let lookup = |p: &str| texts.get(p).cloned();
        for f in symbols::changed_functions(&files, &lookup).into_iter().take(symbols::MAX_FUNCTIONS) {
            if !names.contains(&f.name) {
                names.push(f.name);
            }
        }
        for h in symbols::state_helpers(&files).into_iter().take(symbols::MAX_HELPERS) {
            if !helpers.contains(&h) {
                helpers.push(h);
            }
        }
    }
    if let Some(root) = plan.local.as_ref().map(|l| l.root.clone()) {
        // A working tree is searched whole, for every changed function.
        let mut found: Vec<String> = Vec::new();
        for term in names.iter().chain(helpers.iter()) {
            let Ok(re) = regex::Regex::new(&format!(r"\b{}\b", regex::escape(term))) else { continue };
            let (hits, _) = crate::local::grep(&root, "", &re, 5_000, 60);
            for (path, _, _) in hits {
                if !texts.contains_key(&path) && !found.contains(&path) && found.len() < MAX_CALLER_FILES {
                    found.push(path);
                }
            }
        }
        for path in &found {
            if let Some(t) = crate::local::read_text(&root, path) {
                texts.insert(path.clone(), t);
            }
        }
        let mut state = with_plan(call, "callers", &plan);
        state["texts"] = json!(texts);
        state["found"] = json!([]);
        let sub = json!({});
        return callers(&call.with_input(&sub).with_state(state));
    }
    let terms: Vec<String> = names.iter().chain(helpers.iter()).take(MAX_SEARCHES).cloned().collect();
    if terms.len() < names.len() + helpers.len() {
        plan.limitations.push(format!("call sites were looked up for {} of {} changed functions and helpers (GitHub's code search allows few requests a minute)", terms.len(), names.len() + helpers.len()));
    }
    let Some(token) = call.token.as_deref() else { return call.fail(NO_TOKEN, Vec::new()) };
    let requests: Vec<Value> = terms
        .iter()
        .enumerate()
        .map(|(i, t)| wire::github_get(&format!("q{i}"), &format!("/search/code?per_page=20&q={}", wire::encode_component(&format!("{t} repo:{}", plan.pr.repo))), token))
        .collect();
    let mut state = with_plan(call, "searched", &plan);
    state["texts"] = json!(texts);
    state["terms"] = json!(terms);
    if requests.is_empty() {
        let sub = json!({});
        return searched(&call.with_input(&sub).with_state(state));
    }
    wire::http_round(requests, state)
}

fn searched(call: &Call) -> Value {
    let mut plan = plan_of(call);
    let texts: BTreeMap<String, String> = serde_json::from_value(call.state["texts"].clone()).unwrap_or_default();
    let terms: Vec<String> = serde_json::from_value(call.state["terms"].clone()).unwrap_or_default();
    let mut found: Vec<String> = Vec::new();
    let mut limited = false;
    for i in 0..terms.len() {
        match wire::http(call.input, &format!("q{i}")) {
            Ok(a) if a.ok() => {
                for item in a.json().unwrap_or(Value::Null)["items"].as_array().into_iter().flatten().take(6) {
                    if let Some(p) = item["path"].as_str() {
                        if !texts.contains_key(p) && !found.iter().any(|f| f == p) {
                            found.push(p.to_owned());
                        }
                    }
                }
            }
            Ok(a) if a.status == 403 || a.status == 429 => limited = true,
            _ => {}
        }
    }
    if limited {
        plan.limitations.push("GitHub's code search was rate limited, so some call sites were not looked up".into());
    }
    found.truncate(MAX_CALLER_FILES);
    let Some(token) = call.token.as_deref() else { return call.fail(NO_TOKEN, Vec::new()) };
    let requests: Vec<Value> = found.iter().enumerate().map(|(i, p)| wire::github_raw(&format!("y{i}"), &plan.pr.repo, p, &plan.pr.head_sha, token)).collect();
    let mut state = with_plan(call, "callers", &plan);
    state["found"] = json!(found);
    if requests.is_empty() {
        let sub = json!({});
        return callers(&call.with_input(&sub).with_state(state));
    }
    wire::http_round(requests, state)
}

fn callers(call: &Call) -> Value {
    let settings = settings_of(call);
    let mut plan = plan_of(call);
    let mut texts: BTreeMap<String, String> = serde_json::from_value(call.state["texts"].clone()).unwrap_or_default();
    let found: Vec<String> = serde_json::from_value(call.state["found"].clone()).unwrap_or_default();
    for (i, path) in found.iter().enumerate() {
        if let Some(a) = wire::http(call.input, &format!("y{i}")).ok().filter(|a| a.ok()) {
            texts.insert(path.clone(), a.body);
        }
    }
    plan.context = plan
        .slices
        .iter()
        .map(|slice| {
            let files: Vec<&ChangedFile> = slice.paths.iter().filter_map(|p| plan.file(p)).collect();
            let lookup = |p: &str| texts.get(p).cloned();
            let functions = symbols::changed_functions(&files, &lookup);
            let helpers = symbols::state_helpers(&files);
            SliceContext {
                callers_of_changed_functions: symbols::callers(&functions, &texts),
                other_users_of_the_same_keys: symbols::other_users(&helpers, &functions, &slice.paths, &texts),
            }
        })
        .collect();
    begin(call, &settings, plan)
}

/// Writes the run and starts its first stage.
fn begin(call: &Call, settings: &Settings, plan: Plan) -> Value {
    let carried = &call.state["carried"];
    let run_id = format!("{}@{}:{}", call.target_id, &plan.pr.head_sha[..plan.pr.head_sha.len().min(12)], call.now_ms);
    let target_id = call.target_id.clone();
    let mut writes = vec![wire::insert(
        "ReviewRun",
        json!({
            "run_id": run_id,
            "target_id": target_id,
            "repo": plan.pr.repo,
            "number": plan.pr.number,
            "head_sha": plan.pr.head_sha,
            "mode": plan.mode,
            "status": "running",
            "stage": "reading",
            "data": serde_json::to_string(&plan).unwrap_or_default(),
            "retries": 0,
            "error": "",
            "created_at": call.now,
            "updated_at": call.now,
        }),
    )];
    let target_fields = json!({
        "run_id": run_id,
        "stage": "reviewing",
        "stage_note": format!("{} slice(s) to read", plan.slices.len()),
        "head_sha": plan.pr.head_sha,
        "updated_at": call.now,
    });
    let target_doc = carried["target"]["_docID"].as_str().unwrap_or_default().to_owned();
    if target_doc.is_empty() {
        let mut fields = target_fields.clone();
        let extra = json!({
            "target_id": target_id, "repo": plan.pr.repo, "number": plan.pr.number, "title": plan.pr.title, "author": plan.pr.author,
            "url": if plan.local.is_some() { String::new() } else { format!("https://github.com/{}/pull/{}", plan.pr.repo, plan.pr.number) },
            "base_ref": plan.pr.base_ref, "pr_state": if plan.local.is_some() { "local" } else { "open" },
            "own": plan.pr.own, "queued_at": call.now, "review_count": 0, "hold": false, "dismissed": "[]",
        });
        if let (Some(f), Some(e)) = (fields.as_object_mut(), extra.as_object()) {
            f.extend(e.clone());
        }
        writes.push(wire::insert("ReviewTarget", fields));
    } else {
        writes.push(wire::update("ReviewTarget", &target_doc, target_fields));
    }
    let doc = RunDoc { doc: String::new(), run_id: run_id.clone(), target_id: target_id.clone(), status: "running".into(), head_sha: plan.pr.head_sha.clone(), retries: 0, updated_at: call.now.clone(), created_at: call.now.clone(), plan };
    let commands = crate::stage::advance(call, &doc, &[], settings, &mut Vec::new(), "");
    let message = format!(
        "planned {} slice(s) of {} changed file(s){}; {} skipped",
        doc.plan.slices.len(),
        doc.plan.files.len(),
        if doc.plan.mode == "incremental" { " since the last posted review" } else { "" },
        doc.plan.skipped.len()
    );
    let _ = flow::STAGES;
    call.finish(commands, "info", &message, writes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rebase_is_no_change_and_an_edit_is() {
        let old = "@@ -1,2 +1,2 @@\n-a\n+b\n c";
        let moved = "@@ -10,2 +10,2 @@\n-a\n+b   \n c";
        assert_eq!(patch_delta(Some(old), Some(moved)), 0);
        assert_eq!(patch_delta(Some(old), Some("@@ -1,2 +1,2 @@\n-a\n+c\n c")), 2);
        assert_eq!(patch_delta(None, Some(old)), 2);
    }
}
