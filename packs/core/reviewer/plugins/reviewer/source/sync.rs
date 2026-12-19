//! A check: list the open pull requests of each allowlisted repository,
//! record what was seen, mark drafts of a moved or closed head stale, queue
//! reviews within the limits, and restart or fail runs that stopped making
//! progress. Only the allowlist names repositories; nothing a pull request
//! says changes which are read.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

use crate::config::Settings;
use crate::policy::{self, Membership, Pull, Verdict};
use crate::run::{self, RunDoc, RUN_FIELDS};
use crate::{flow, target, time, wire, Call, NO_TOKEN};

const MAX_MEMBERSHIP_READS: usize = 30;
const MAX_WRITES: usize = 400;
/// A run with no new pass for this long is restarted, at most twice.
const IDLE_MINUTES: u64 = 25;
const MAX_RETRIES: i64 = 2;
const MAX_RUN_HOURS: u64 = 4;

pub fn run(call: &Call) -> Value {
    match call.step() {
        "start" => {
            let today = time::iso(time::day_start(call.now_ms));
            wire::data_round(
                vec![
                    crate::config::query(),
                    target::all_query(),
                    wire::data_query("status", "ReviewerStatus", json!({ "status_id": { "_eq": "github" } }), &["_docID", "owner_login"], 1),
                    wire::data_query("open_drafts", "ReviewDraft", json!({ "status": { "_in": ["draft", "approved"] } }), &["_docID", "target_id", "head_sha"], 500),
                    wire::data_query("running", "ReviewRun", json!({ "status": { "_eq": "running" } }), RUN_FIELDS, 100),
                    wire::data_query("today", "ReviewRun", json!({ "created_at": { "_ge": today } }), &["target_id"], 1000),
                ],
                json!({ "step": "passes" }),
            )
        }
        "access" => access_result(call),
        "passes" => passes(call),
        "load" => load(call),
        "pulls" => pulls(call),
        "members" => members(call),
        other => call.fail(&format!("sync has no step {other:?}"), Vec::new()),
    }
}

fn carried(call: &Call) -> Value {
    call.state.get("rows").cloned().unwrap_or_else(|| call.input.get("data_results").cloned().unwrap_or(Value::Null))
}

fn rows(call: &Call, id: &str) -> Vec<Map<String, Value>> {
    let data = json!({ "data_results": carried(call) });
    wire::rows(&data, id).unwrap_or_default()
}

fn passes(call: &Call) -> Value {
    let running: Vec<String> = wire::rows(call.input, "running").unwrap_or_default().iter().map(|r| wire::text(r, "run_id").to_owned()).collect();
    let rows = call.input.get("data_results").cloned().unwrap_or(Value::Null);
    if running.is_empty() {
        return load(&call.with_state(json!({ "step": "load", "rows": rows })));
    }
    wire::data_round(
        vec![wire::data_query("run_passes", "ReviewPass", json!({ "run_id": { "_in": running } }), run::PASS_FIELDS, 4000)],
        json!({ "step": "load", "rows": rows }),
    )
}

fn status_write(call: &Call, level: &str, message: &str, owner: &str) -> Value {
    let fields = json!({ "level": level, "message": wire::clip(message, 1000), "checked_at": call.now, "owner_login": owner });
    match rows(call, "status").first() {
        Some(row) => wire::update("ReviewerStatus", wire::text(row, "_docID"), fields),
        None => {
            let mut f = fields;
            f["status_id"] = json!("github");
            wire::insert("ReviewerStatus", f)
        }
    }
}

/// A check that reaches GitHub logs one line; a quiet clock check that
/// changes nothing logs none, so the activity list stays readable.
fn done(call: &Call, commands: Vec<Value>, level: &str, message: &str, mut writes: Vec<Value>, owner: &str) -> Value {
    writes.push(status_write(call, level, message, owner));
    writes.truncate(MAX_WRITES);
    let mut out = call.finish(commands.clone(), level, message, writes);
    if call.origin == "clock" && level == "info" && commands.is_empty() {
        out["log"] = Value::Null;
    }
    out
}

fn load(call: &Call) -> Value {
    let data = json!({ "data_results": carried(call) });
    let (settings, refused) = Settings::from_input(&data);
    let owner = rows(call, "status").first().map(|r| wire::text(r, "owner_login").to_owned()).unwrap_or_default();
    let mut state = call.state.clone();
    if let Some(passes) = call.input.pointer("/data_results/run_passes") {
        state["run_passes"] = passes.clone();
    }
    if let Some(error) = refused {
        return done(call, Vec::new(), "error", &error, Vec::new(), &owner);
    }
    if call.origin == "page" && call.payload_field("mode") == "access" {
        let Some(token) = call.token.as_deref() else {
            return done(call, Vec::new(), "error", NO_TOKEN, Vec::new(), "");
        };
        state["step"] = json!("access");
        return wire::http_round(vec![wire::github_get("access", "/access", token)], state);
    }
    if !settings.enabled {
        return done(call, Vec::new(), "warning", "Reviewer is off; turn it on to check pull requests", Vec::new(), &owner);
    }
    if settings.repos.is_empty() {
        return done(call, Vec::new(), "warning", "No repositories are listed; add one in the settings", Vec::new(), &owner);
    }
    if !settings.flag("discover_pull_requests") {
        // Local working trees only: nothing in this check reaches GitHub.
        let mut plan = Plan { writes: Vec::new(), commands: local_commands(call, &settings), queued: 0, skipped: 0 };
        let targets = rows(call, "targets");
        let by_id: BTreeMap<String, &Map<String, Value>> = targets.iter().map(|t| (wire::text(t, "target_id").to_owned(), t)).collect();
        let running = rows(call, "running");
        let run_passes = state.get("run_passes").cloned().unwrap_or(Value::Null);
        watchdog(call, &settings, &running, &run_passes, &by_id, &mut plan);
        let message = format!("Checked {} local working tree(s); pull-request discovery is off", plan.commands.iter().filter(|c| c["action"] == "local").count());
        return done(call, plan.commands, "info", &message, plan.writes, &owner);
    }
    let Some(token) = call.token.as_deref() else {
        return done(call, Vec::new(), "error", NO_TOKEN, Vec::new(), &owner);
    };
    let mut requests = vec![wire::github_get("user", "/user", token)];
    for (i, repo) in settings.repos.iter().enumerate() {
        let (o, n) = repo.name.split_once('/').unwrap_or_default();
        let body = json!({ "query": policy::PULLS_QUERY.trim(), "variables": { "owner": o, "name": n } });
        requests.push(wire::github_post(&format!("repo{i}"), "/graphql", token, &body));
    }
    state["step"] = json!("pulls");
    wire::http_round(requests, state)
}

fn access_result(call: &Call) -> Value {
    let access = wire::http(call.input, "access").ok().filter(|a| a.ok()).and_then(|a| a.json());
    let Some(info) = access.as_ref().and_then(Value::as_object).filter(|v| !wire::text(v, "login").is_empty() && v["read"].is_array() && v["post"].is_array()) else {
        return done(call, Vec::new(), "error", "Could not verify the desktop GitHub login. Check the launcher and gh account.", Vec::new(), "");
    };
    let owner = wire::text(info, "login");
    let (settings, _) = Settings::from_input(&json!({ "data_results": carried(call) }));
    let mut message = format!("Desktop grants for @{owner}");
    let mut missing = false;
    for repo in &settings.repos {
        let granted = |key: &str| info[key].as_array().is_some_and(|names| names.iter().any(|v| v.as_str() == Some(repo.name.as_str())));
        let mode = if !granted("read") {
            missing = true;
            "no access"
        } else if granted("post") {
            "read and post"
        } else {
            "read only"
        };
        message.push_str(&format!(" · {} ({mode})", repo.name));
    }
    done(call, Vec::new(), if missing { "warning" } else { "info" }, &message, Vec::new(), owner)
}

fn pulls(call: &Call) -> Value {
    let data = json!({ "data_results": carried(call) });
    let (settings, _) = Settings::from_input(&data);
    let Some(owner) = wire::http(call.input, "user").ok().filter(|a| a.ok()).and_then(|a| a.json())
        .and_then(|u| u["login"].as_str().filter(|s| !s.is_empty()).map(str::to_owned))
    else {
        return done(call, Vec::new(), "error", "Could not verify the GitHub account. Discovery stopped.", Vec::new(), "");
    };
    let mut all: Vec<Pull> = Vec::new();
    let mut problems = Vec::new();
    let mut fetched = Vec::new();
    for (i, repo) in settings.repos.iter().enumerate() {
        match wire::http(call.input, &format!("repo{i}")) {
            Ok(a) if a.ok() => {
                let body = a.json().unwrap_or(Value::Null);
                if let Some(error) = body.pointer("/errors/0/message").and_then(Value::as_str) {
                    problems.push(format!("{}: {}", repo.name, wire::clip(error, 200)));
                    continue;
                }
                fetched.push(repo.name.clone());
                all.extend(policy::parse_pulls(&repo.name, &body));
            }
            Ok(a) => problems.push(format!("{}: {}", repo.name, a.refusal())),
            Err(e) => problems.push(format!("{}: {e}", repo.name)),
        }
    }
    let mut checks: BTreeSet<(String, String, String)> = BTreeSet::new();
    for pull in &all {
        let Some(repo) = settings.repo(&pull.repo) else { continue };
        if !matches!(policy::select(pull, &settings, repo, &owner), Verdict::Review(_)) {
            continue;
        }
        for check in policy::author_checks(&settings, repo, pull, &owner) {
            match check {
                Membership::Team { org, team } => checks.insert((org, team, pull.author.clone())),
                Membership::Org { org } => checks.insert((org, String::new(), pull.author.clone())),
            };
        }
    }
    let checks: Vec<(String, String, String)> = checks.into_iter().take(MAX_MEMBERSHIP_READS).collect();
    let mut state = call.state.clone();
    state["step"] = json!("members");
    state["owner"] = json!(owner);
    state["pulls"] = serde_json::to_value(&all).unwrap_or_default();
    state["problems"] = json!(problems);
    state["fetched"] = json!(fetched);
    state["checks"] = json!(checks);
    let Some(token) = call.token.as_deref() else { return call.fail(NO_TOKEN, Vec::new()) };
    if checks.is_empty() {
        return members(&call.with_state(state));
    }
    let requests = checks
        .iter()
        .enumerate()
        .map(|(i, (org, team, user))| {
            let path = if team.is_empty() { format!("/orgs/{org}/members/{user}") } else { format!("/orgs/{org}/teams/{team}/memberships/{user}") };
            wire::github_get(&format!("m{i}"), &path, token)
        })
        .collect();
    wire::http_round(requests, state)
}

struct Plan {
    writes: Vec<Value>,
    commands: Vec<Value>,
    queued: usize,
    skipped: usize,
}

fn members(call: &Call) -> Value {
    let data = json!({ "data_results": carried(call) });
    let (settings, _) = Settings::from_input(&data);
    let owner = call.state["owner"].as_str().unwrap_or_default().to_owned();
    let pulls: Vec<Pull> = serde_json::from_value(call.state["pulls"].clone()).unwrap_or_default();
    let problems: Vec<String> = serde_json::from_value(call.state["problems"].clone()).unwrap_or_default();
    let fetched: Vec<String> = serde_json::from_value(call.state["fetched"].clone()).unwrap_or_default();
    let checks: Vec<(String, String, String)> = serde_json::from_value(call.state["checks"].clone()).unwrap_or_default();
    let mut confirmed: BTreeSet<(String, String, String)> = BTreeSet::new();
    for (i, check) in checks.iter().enumerate() {
        let Ok(answer) = wire::http(call.input, &format!("m{i}")) else { continue };
        let member = if check.1.is_empty() { answer.status == 204 } else { answer.ok() && answer.json().is_some_and(|b| b["state"] == "active") };
        if member {
            confirmed.insert(check.clone());
        }
    }
    let mut plan = Plan { writes: Vec::new(), commands: Vec::new(), queued: 0, skipped: 0 };
    let targets = rows(call, "targets");
    let today: Vec<String> = rows(call, "today").iter().map(|r| wire::text(r, "target_id").to_owned()).collect();
    let running = rows(call, "running");
    let mut in_flight = running.len();
    let by_id: BTreeMap<String, &Map<String, Value>> = targets.iter().map(|t| (wire::text(t, "target_id").to_owned(), t)).collect();
    let open: BTreeSet<String> = pulls.iter().map(|p| target::id(&p.repo, p.number)).collect();
    // Drafts of a moved or closed head are stale and never posted.
    let heads: BTreeMap<String, &str> = pulls.iter().map(|p| (target::id(&p.repo, p.number), p.head_sha.as_str())).collect();
    for d in rows(call, "open_drafts") {
        let tid = wire::text(&d, "target_id");
        let repo_fetched = fetched.iter().any(|r| tid.starts_with(&format!("{r}#")));
        let moved = heads.get(tid).is_some_and(|h| *h != wire::text(&d, "head_sha"));
        if repo_fetched && (moved || !open.contains(tid)) {
            plan.writes.push(wire::update("ReviewDraft", wire::text(&d, "_docID"), json!({ "status": "stale", "error": if moved { "the head moved" } else { "the pull request closed" }, "updated_at": call.now })));
        }
    }
    for t in &targets {
        let tid = wire::text(t, "target_id");
        let repo_fetched = fetched.iter().any(|r| tid.starts_with(&format!("{r}#")));
        if repo_fetched && !open.contains(tid) && wire::text(t, "pr_state") == "open" {
            plan.writes.push(wire::update("ReviewTarget", wire::text(t, "_docID"), json!({ "pr_state": "closed", "stage": "closed", "needs_you": "", "updated_at": call.now })));
        }
    }
    for pull in &pulls {
        decide(call, &settings, &owner, pull, by_id.get(&target::id(&pull.repo, pull.number)).copied(), &today, &confirmed, &mut in_flight, &mut plan);
    }
    plan.commands.extend(local_commands(call, &settings));
    let run_passes = call.state.get("run_passes").cloned().unwrap_or(Value::Null);
    watchdog(call, &settings, &running, &run_passes, &by_id, &mut plan);
    let mut message = format!("Checked {} of {} repositories: {} open pull requests, {} queued for review", fetched.len(), settings.repos.len(), pulls.len(), plan.queued);
    if plan.skipped > 0 {
        message.push_str(&format!(", {} skipped", plan.skipped));
    }
    let level = if problems.is_empty() { "info" } else { "warning" };
    if !problems.is_empty() {
        message.push_str(&format!("; {}", problems.join("; ")));
    }
    done(call, plan.commands, level, &message, plan.writes, &owner)
}

#[allow(clippy::too_many_arguments)]
fn decide(call: &Call, settings: &Settings, owner: &str, pull: &Pull, existing: Option<&Map<String, Value>>, today: &[String], confirmed: &BTreeSet<(String, String, String)>, in_flight: &mut usize, plan: &mut Plan) {
    let Some(repo) = settings.repo(&pull.repo) else { return };
    let tid = target::id(&pull.repo, pull.number);
    let own = pull.author.eq_ignore_ascii_case(owner);
    let requested = pull.requested.iter().any(|l| l.eq_ignore_ascii_case(owner));
    let seen = json!({
        "repo": pull.repo, "number": pull.number, "title": pull.title, "author": pull.author, "author_type": pull.author_type, "url": pull.url,
        "head_sha": pull.head_sha, "base_ref": pull.base_ref, "is_draft": pull.draft, "pr_state": "open", "pr_updated_at": pull.updated_at,
        "own": own, "requested": requested, "labels": pull.labels.join(", "), "updated_at": call.now,
    });
    let field = |k: &str| existing.map(|t| wire::text(t, k).to_owned()).unwrap_or_default();
    let reviewing = existing.is_some_and(|t| wire::text(t, "stage") == "reviewing");
    let skip_reason = |why: String| -> Option<String> { Some(why) };
    let membership = |m: &Membership| match m {
        Membership::Team { org, team } => confirmed.contains(&(org.clone(), team.clone(), pull.author.clone())),
        Membership::Org { org } => confirmed.contains(&(org.clone(), String::new(), pull.author.clone())),
    };
    let reviewed = field("reviewed_sha");
    let why_not: Option<String> = match policy::select(pull, settings, repo, owner) {
        Verdict::Skip(why) => Some(why),
        Verdict::Review(_) if reviewing => None,
        Verdict::Review(_) => {
            if let Some(problem) = policy::author_problem(settings, repo, pull, owner, &membership) {
                Some(problem)
            } else if existing.is_some_and(|t| wire::flag(t, "hold")) {
                skip_reason(format!("held: {}", field("hold_reason")))
            } else if field("skip_until_sha") == pull.head_sha {
                skip_reason("skipped until the next push".into())
            } else if reviewed == pull.head_sha {
                None
            } else if field("failed_sha") == pull.head_sha {
                skip_reason("the review of this commit failed; use Re-review".into())
            } else if settings.flag("skip_merge_queue") && pull.in_merge_queue {
                skip_reason("in the merge queue".into())
            } else if let Some(approved) = policy::approved_at(settings.text("skip_approved"), owner, pull) {
                let _ = approved;
                skip_reason("approved; not reviewed again".into())
            } else if !reviewed.is_empty() && !own && !requested && !repo.flag("rereview_on_push") {
                skip_reason("new push since the review, and your review was not re-requested".into())
            } else if !reviewed.is_empty() && !(requested && !own) {
                spacing(call, settings, existing, today, &tid)
            } else {
                None
            }
        }
    };
    let mut fields = seen;
    let needs_review = why_not.is_none() && !reviewing && reviewed != pull.head_sha;
    match &why_not {
        Some(why) if !reviewing => {
            fields["stage"] = json!("skipped");
            fields["stage_note"] = json!(why);
            plan.skipped += 1;
        }
        _ => {}
    }
    if needs_review {
        if *in_flight >= settings.usize("max_reviews") {
            fields["stage"] = json!("waiting");
            fields["stage_note"] = json!(format!("waiting for a free review slot ({} at a time)", settings.int("max_reviews")));
        } else {
            *in_flight += 1;
            plan.queued += 1;
            fields["stage"] = json!("queued");
            fields["stage_note"] = json!(if reviewed.is_empty() { "new" } else { "new push" });
            fields["queued_at"] = json!(call.now);
            plan.commands.push(wire::command(format!("review:{tid}:{}", pull.head_sha), "review", &tid, "", "sync", &call.now, String::new()));
        }
    }
    match existing {
        Some(t) => plan.writes.push(wire::update("ReviewTarget", wire::text(t, "_docID"), fields)),
        None => {
            fields["target_id"] = json!(tid);
            fields["review_count"] = json!(0);
            fields["hold"] = json!(false);
            fields["dismissed"] = json!("[]");
            if fields.get("stage").is_none() {
                fields["stage"] = json!("reviewed");
            }
            plan.writes.push(wire::insert("ReviewTarget", fields));
        }
    }
}

/// Why a pull request reviewed before is not read again yet.
fn spacing(call: &Call, settings: &Settings, existing: Option<&Map<String, Value>>, today: &[String], tid: &str) -> Option<String> {
    let t = existing?;
    let per_pr = settings.int("rereview_max_per_pr");
    if per_pr > 0 && wire::int(t, "review_count") > per_pr {
        return Some(format!("re-review limit reached for this pull request ({per_pr}); use Re-review to read the current head"));
    }
    let gap = settings.int("rereview_min_gap_minutes").max(0) as u64 * 60_000;
    if let Some(last) = time::parse(wire::text(t, "last_review_at")) {
        if gap > 0 && call.now_ms < last + gap {
            return Some(format!("reviewed at {}; the next re-review is not before {}", &time::iso(last)[11..16], &time::iso(last + gap)[11..16]));
        }
    }
    let per_day = settings.usize("rereview_max_per_day");
    if per_day > 0 && today.iter().filter(|t| *t == tid).count() >= per_day {
        return Some(format!("reviewed {per_day} times today already"));
    }
    None
}

/// Restarts units of runs that stopped making progress, and fails runs that
/// cannot finish, so a pull request is never left reviewing forever.
fn watchdog(call: &Call, settings: &Settings, running: &[Map<String, Value>], run_passes: &Value, targets: &BTreeMap<String, &Map<String, Value>>, plan: &mut Plan) {
    let data = json!({ "data_results": { "p": run_passes } });
    let all = wire::rows(&data, "p").unwrap_or_default();
    for row in running {
        let Ok(run) = RunDoc::from_row(row) else { continue };
        let passes: Vec<run::Pass> = all.iter().filter(|p| wire::text(p, "run_id") == run.run_id).filter_map(|p| serde_json::from_str(wire::text(p, "result")).ok()).collect();
        let last = all
            .iter()
            .filter(|p| wire::text(p, "run_id") == run.run_id)
            .filter_map(|p| time::parse(wire::text(p, "at")))
            .chain(time::parse(&run.updated_at))
            .max()
            .unwrap_or(0);
        let started = time::parse(&run.created_at).unwrap_or(0);
        let target = targets.get(&run.target_id);
        let replaced = target.is_some_and(|t| wire::text(t, "run_id") != run.run_id);
        let too_old = call.now_ms.saturating_sub(started) > MAX_RUN_HOURS * 3_600_000;
        if replaced || (call.now_ms.saturating_sub(last) > IDLE_MINUTES * 60_000 && run.retries >= MAX_RETRIES) || too_old {
            let why = if replaced { "replaced by a newer review" } else { "stopped making progress" };
            plan.writes.push(wire::update("ReviewRun", &run.doc, json!({ "status": if replaced { "cancelled" } else { "failed" }, "error": why, "updated_at": call.now })));
            if let (Some(t), false) = (target, replaced) {
                plan.writes.push(wire::update("ReviewTarget", wire::text(t, "_docID"), json!({ "stage": "failed", "stage_note": why, "failed_sha": run.head_sha, "needs_you": format!("review failed: {why}"), "updated_at": call.now })));
            }
            continue;
        }
        if call.now_ms.saturating_sub(last) <= IDLE_MINUTES * 60_000 {
            continue;
        }
        let Some(next) = flow::next(&run.plan, &passes, settings) else { continue };
        let retry = run.retries + 1;
        plan.writes.push(wire::update("ReviewRun", &run.doc, json!({ "retries": retry, "updated_at": call.now })));
        for unit in &next.units {
            let id = format!("{}:r{retry}", run::pass_id(&run.run_id, &next.stage, unit));
            let mut command = wire::command(id, &next.stage, &run.target_id, "", "run", &call.now, json!({ "run_id": run.run_id, "unit": unit }).to_string());
            if let Some(l) = &run.plan.local {
                command["path"] = json!(l.root);
            }
            plan.commands.push(command);
        }
    }
}

/// One look at each configured local working tree per check period: the
/// `local` command hashes the tree and reviews it only when it changed.
pub fn local_commands(call: &Call, settings: &Settings) -> Vec<Value> {
    let period = settings.int("check_minutes").max(1) as u64 * 60_000;
    let bucket = call.now_ms / period;
    let mut out = Vec::new();
    for repo in &settings.repos {
        for root in repo.list("local_paths") {
            let root = root.trim_end_matches('/').to_owned();
            let tid = crate::local::target_id(&repo.name.to_ascii_lowercase(), &root);
            let mut command = wire::command(format!("local:{tid}:{bucket}"), "local", &tid, "", "sync", &call.now, String::new());
            command["path"] = json!(root);
            out.push(command);
        }
    }
    out
}

/// The owner asked to review a pull request again now, whatever its history.
pub fn rereview_allowed(settings: &Settings, repo: &str) -> Result<(), String> {
    if !settings.enabled {
        return Err("the reviewer is off".into());
    }
    if !settings.allows(repo) {
        return Err(format!("{repo} is not on the repository allowlist"));
    }
    Ok(())
}
