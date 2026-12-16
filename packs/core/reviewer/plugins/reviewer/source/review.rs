//! Reading: fetch the pull request at its head, slice it, run the find and
//! cross-check lenses on every slice and a second look where both came up
//! empty, anchor the candidates, and hand them to verification.
use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::answers::{self, Candidate, LensAnswer};
use crate::prompts::{self, Lens, PrMeta};
use crate::settings::Settings;
use crate::slices::{self, ChangedFile, Scope};
use crate::{anchor, diff, wire, Call, NO_MODEL, NO_TOKEN};

const HOUSE_RULE_FILES: &[&str] = &["AGENTS.md", "CONTRIBUTING.md"];
const HOUSE_RULES_BYTES: usize = 20_000;
const SLICE_TEXT_BYTES: usize = 120_000;
const FETCH_PER_ROUND: usize = 16;
pub const MAX_CANDIDATES: usize = 20;
const CONTEXT_BYTES: usize = 24_000;
const LENS_TOKENS: u64 = 6000;

pub fn run(call: &Call) -> Value {
    match call.step() {
        "start" => wire::data_round(
            vec![
                crate::settings::query(),
                wire::data_query("target", "ReviewTarget", json!({ "target_id": { "_eq": call.target_id } }), crate::sync::TARGET_FIELDS, 1),
            ],
            json!({ "step": "load" }),
        ),
        "load" => load(call),
        "pull" => pull(call),
        "contents" => contents(call),
        "lenses" => lenses(call),
        "second" => second(call),
        other => call.fail(&format!("review has no step {other:?}"), Vec::new()),
    }
}

fn target_doc(call: &Call) -> String {
    call.state.get("target_doc").and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// The target goes back to idle (or failed) with a note, and nothing else.
fn stop(call: &Call, doc: &str, stage: &str, note: &str, level: &str, head: &str) -> Value {
    let mut fields = json!({ "stage": stage, "stage_note": note, "updated_at": call.now });
    if stage == "failed" && !head.is_empty() {
        fields["failed_sha"] = json!(head);
    }
    let writes = if doc.is_empty() { Vec::new() } else { vec![wire::update("ReviewTarget", doc, fields)] };
    call.finish(Vec::new(), level, note, writes)
}

fn load(call: &Call) -> Value {
    let settings = Settings::from_input(call.input).unwrap_or_else(|_| Settings::off());
    let Some(target) = wire::rows(call.input, "target").ok().and_then(|rows| rows.into_iter().next()) else {
        return call.fail("no such pull request", Vec::new());
    };
    let doc = wire::text(&target, "_docID").to_owned();
    let repo = wire::text(&target, "repo").to_owned();
    if !settings.enabled {
        return stop(call, &doc, "idle", "Reviewer is off", "info", "");
    }
    if !settings.allows(&repo) {
        return stop(call, &doc, "idle", "the repository is no longer allowlisted", "warning", "");
    }
    if !crate::has_model(call.input) {
        return stop(call, &doc, "failed", NO_MODEL, "error", "");
    }
    let Some(token) = call.token.as_deref() else {
        return stop(call, &doc, "failed", NO_TOKEN, "error", "");
    };
    let number = wire::int(&target, "number");
    let base_ref = wire::text(&target, "base_ref").to_owned();
    let mut requests = vec![wire::github_get("pull", &format!("/repos/{repo}/pulls/{number}"), token)];
    for page in 1..=3 {
        requests.push(wire::github_get(&format!("files{page}"), &format!("/repos/{repo}/pulls/{number}/files?per_page=100&page={page}"), token));
    }
    if !base_ref.is_empty() {
        for (i, path) in HOUSE_RULE_FILES.iter().enumerate() {
            requests.push(wire::github_raw(&format!("rules{i}"), &repo, path, &base_ref, token));
        }
    }
    wire::http_round(requests, json!({ "step": "pull", "target_doc": doc, "repo": repo, "number": number, "base_ref": base_ref }))
}

fn pull(call: &Call) -> Value {
    let doc = target_doc(call);
    let repo = call.state["repo"].as_str().unwrap_or_default().to_owned();
    let number = call.state["number"].as_i64().unwrap_or_default();
    let pull = match wire::http(call.input, "pull") {
        Ok(answer) if answer.ok() => answer.json().unwrap_or(Value::Null),
        Ok(answer) => return stop(call, &doc, "failed", &answer.refusal(), "error", ""),
        Err(error) => return stop(call, &doc, "failed", &error, "error", ""),
    };
    let Some(parsed) = crate::sync::parse_pull(&repo, &pull) else {
        return stop(call, &doc, "failed", "GitHub's answer for the pull request was not understood", "error", "");
    };
    if pull.get("state").and_then(Value::as_str) != Some("open") {
        return stop(call, &doc, "closed", "closed or merged", "info", "");
    }
    let mut parsed_files = Vec::new();
    for page in 1..=3 {
        match wire::http(call.input, &format!("files{page}")) {
            Ok(answer) if answer.ok() => {
                let items = answer.json().unwrap_or(Value::Null);
                let count = items.as_array().map_or(0, Vec::len);
                parsed_files.extend(slices::parse_files(&items));
                if count < 100 {
                    break;
                }
            }
            Ok(answer) => return stop(call, &doc, "failed", &answer.refusal(), "error", &parsed.head_sha),
            Err(error) => return stop(call, &doc, "failed", &error, "error", &parsed.head_sha),
        }
    }
    let mut house_rules = String::new();
    for (i, path) in HOUSE_RULE_FILES.iter().enumerate() {
        if let Ok(answer) = wire::http(call.input, &format!("rules{i}")) {
            if answer.ok() && !answer.body.trim().is_empty() {
                house_rules.push_str(&format!("## {path}\n\n{}\n\n", wire::clip(&answer.body, HOUSE_RULES_BYTES)));
            }
        }
    }
    let scope = slices::plan(parsed_files);
    let meta = PrMeta {
        repo: repo.clone(),
        number,
        title: parsed.title.clone(),
        author: parsed.author.clone(),
        body: pull.get("body").and_then(Value::as_str).unwrap_or_default().to_owned(),
        base_ref: parsed.base_ref.clone(),
        head_sha: parsed.head_sha.clone(),
    };
    if scope.files.is_empty() {
        let state = json!({ "step": "done", "target_doc": doc, "meta": meta, "house_rules": house_rules, "scope": scope, "views": {}, "answers": {} });
        return hand_off(call, &state, Vec::new());
    }
    let state = json!({ "step": "contents", "target_doc": doc, "meta": meta, "house_rules": house_rules, "scope": scope, "views": {}, "fetched": 0 });
    fetch_more(call, state)
}

fn fetch_more(call: &Call, state: Value) -> Value {
    let scope: Scope = serde_json::from_value(state["scope"].clone()).expect("scope in state");
    let fetched = state["fetched"].as_u64().unwrap_or(0) as usize;
    if fetched >= scope.fetch.len() {
        return start_lenses(call, state);
    }
    let Some(token) = call.token.as_deref() else {
        return stop(call, &target_doc(call), "failed", NO_TOKEN, "error", "");
    };
    let meta: PrMeta = serde_json::from_value(state["meta"].clone()).unwrap_or_default();
    let requests = scope.fetch[fetched..]
        .iter()
        .take(FETCH_PER_ROUND)
        .enumerate()
        .map(|(i, path)| wire::github_raw(&format!("file{}", fetched + i), &meta.repo, path, &meta.head_sha, token))
        .collect();
    wire::http_round(requests, state)
}

fn contents(call: &Call) -> Value {
    let mut state = call.state.clone();
    let scope: Scope = serde_json::from_value(state["scope"].clone()).expect("scope in state");
    let fetched = state["fetched"].as_u64().unwrap_or(0) as usize;
    let end = (fetched + FETCH_PER_ROUND).min(scope.fetch.len());
    for i in fetched..end {
        let path = &scope.fetch[i];
        let Some(file) = scope.files.iter().find(|f| &f.path == path) else { continue };
        let content = wire::http(call.input, &format!("file{i}")).ok().filter(|a| a.ok()).map(|a| a.body);
        state["views"][path] = json!(slices::head_view(file, content.as_deref()));
    }
    state["fetched"] = json!(end);
    fetch_more(call, state)
}

fn views(state: &Value) -> BTreeMap<String, String> {
    serde_json::from_value(state["views"].clone()).unwrap_or_default()
}

/// One slice as the reader sees it, kept inside its byte budget: whole
/// files first, then only the diff for what does not fit.
pub fn slice_text(scope: &Scope, slice: &[usize], views: &BTreeMap<String, String>) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut diff_only = Vec::new();
    for &i in slice {
        let file = &scope.files[i];
        let rename = file.previous.as_ref().map(|p| format!(", renamed from `{p}`")).unwrap_or_default();
        out.push_str(&format!("## `{}` ({}{rename})\n\n### Diff (old new marker text)\n{}\n", file.path, file.status, diff::render(&file.hunks)));
        let view = views.get(&file.path).map(String::as_str).unwrap_or("(not fetched)\n");
        if out.len() + view.len() <= SLICE_TEXT_BYTES {
            out.push_str(&format!("### At the head\n{view}\n"));
        } else {
            diff_only.push(file.path.clone());
            out.push_str("### At the head\n(left out to keep this slice readable; judge from the diff)\n\n");
        }
    }
    (out, diff_only)
}

fn lens_prompt(state: &Value, lens: Lens, slice_index: usize) -> String {
    let scope: Scope = serde_json::from_value(state["scope"].clone()).expect("scope in state");
    let meta: PrMeta = serde_json::from_value(state["meta"].clone()).unwrap_or_default();
    let rules = state["house_rules"].as_str().unwrap_or_default();
    let slice = &scope.slices[slice_index];
    let (text, _) = slice_text(&scope, slice, &views(state));
    let files: Vec<String> = slice.iter().map(|&i| scope.files[i].path.clone()).collect();
    prompts::lens(lens, &meta, rules, &files, &text, (slice_index, scope.slices.len()))
}

fn lens_id(lens: Lens, slice: usize) -> String {
    format!("{}{slice}", match lens {
        Lens::Find => "find",
        Lens::CrossCheck => "cross",
        Lens::SecondLook => "second",
    })
}

fn parse_id(id: &str) -> Option<(Lens, usize)> {
    for (prefix, lens) in [("find", Lens::Find), ("cross", Lens::CrossCheck), ("second", Lens::SecondLook)] {
        if let Some(rest) = id.strip_prefix(prefix) {
            return rest.trim_end_matches('r').parse().ok().map(|n| (lens, n));
        }
    }
    None
}

fn start_lenses(call: &Call, mut state: Value) -> Value {
    let count = state["scope"]["slices"].as_array().map_or(0, Vec::len);
    let mut requests = Vec::new();
    for slice in 0..count {
        for lens in [Lens::Find, Lens::CrossCheck] {
            requests.push(wire::model_request(&lens_id(lens, slice), lens_prompt(&state, lens, slice), LENS_TOKENS));
        }
    }
    state["step"] = json!("lenses");
    state["answers"] = json!({});
    state["asked"] = json!(requests.iter().map(|r| r["id"].clone()).collect::<Vec<_>>());
    state["retry"] = json!(false);
    let _ = call;
    wire::model_round(requests, state)
}

/// Reads the answers to the ids asked; refused ones are asked once more
/// with the reason, then given up as unread.
fn take_answers(call: &Call, state: &mut Value) -> Option<Value> {
    let asked: Vec<String> = serde_json::from_value(state["asked"].clone()).unwrap_or_default();
    let retry = state["retry"].as_bool().unwrap_or(false);
    let mut again = Vec::new();
    for id in &asked {
        let reply_id = if retry { format!("{id}r") } else { id.clone() };
        let parsed = wire::model_text(call.input, &reply_id).and_then(|text| {
            let answer: LensAnswer = answers::parse(&text)?;
            answer.check()?;
            Ok(answer)
        });
        match parsed {
            Ok(answer) => state["answers"][id] = serde_json::to_value(answer).expect("answer to JSON"),
            Err(error) if !retry => {
                let (lens, slice) = parse_id(id).expect("own id");
                again.push(wire::model_request(&format!("{id}r"), prompts::correction(&lens_prompt(state, lens, slice), &error), LENS_TOKENS));
            }
            Err(error) => state["failed"][id] = json!(error),
        }
    }
    if again.is_empty() {
        return None;
    }
    state["asked"] = json!(again.iter().map(|r| r["id"].as_str().unwrap_or_default().trim_end_matches('r').to_owned()).collect::<Vec<_>>());
    state["retry"] = json!(true);
    Some(wire::model_round(again, state.clone()))
}

fn lenses(call: &Call) -> Value {
    let mut state = call.state.clone();
    if let Some(round) = take_answers(call, &mut state) {
        return round;
    }
    let count = state["scope"]["slices"].as_array().map_or(0, Vec::len);
    let empty_slices: Vec<usize> = (0..count)
        .filter(|&slice| {
            [Lens::Find, Lens::CrossCheck].iter().all(|&lens| {
                state["answers"]
                    .get(lens_id(lens, slice))
                    .and_then(|a| a["candidates"].as_array())
                    .is_some_and(Vec::is_empty)
            })
        })
        .collect();
    if empty_slices.is_empty() {
        return hand_off(call, &state, Vec::new());
    }
    let requests: Vec<Value> = empty_slices
        .iter()
        .map(|&slice| wire::model_request(&lens_id(Lens::SecondLook, slice), lens_prompt(&state, Lens::SecondLook, slice), LENS_TOKENS))
        .collect();
    state["step"] = json!("second");
    state["asked"] = json!(requests.iter().map(|r| r["id"].clone()).collect::<Vec<_>>());
    state["retry"] = json!(false);
    wire::model_round(requests, state)
}

fn second(call: &Call) -> Value {
    let mut state = call.state.clone();
    if let Some(round) = take_answers(call, &mut state) {
        return round;
    }
    hand_off(call, &state, Vec::new())
}

fn near(a: &Candidate, b: &Candidate) -> bool {
    a.path == b.path && a.side == b.side && a.line.abs_diff(b.line) <= 2
}

/// Candidates of every lens, duplicates folded, blockers first, capped.
pub fn gather(answers: &Map<String, Value>) -> Vec<Candidate> {
    let mut ids: Vec<&String> = answers.keys().collect();
    ids.sort_by_key(|id| parse_id(id).map(|(lens, slice)| (slice, lens as u8)));
    let mut out: Vec<Candidate> = Vec::new();
    for id in ids {
        let Ok(answer) = serde_json::from_value::<LensAnswer>(answers[id].clone()) else { continue };
        for candidate in answer.candidates {
            if !out.iter().any(|c| near(c, &candidate)) {
                out.push(candidate);
            }
        }
    }
    out.sort_by_key(|c| !c.blocking);
    out.truncate(MAX_CANDIDATES);
    out
}

fn window(view: &str, from: u32, to: u32) -> String {
    view.lines()
        .filter(|line| {
            line.split_whitespace()
                .next()
                .and_then(|n| n.parse::<u32>().ok())
                .is_some_and(|n| n >= from && n <= to)
        })
        .map(|line| format!("{line}\n"))
        .collect()
}

/// The code a verifier sees for one candidate: its file's diff, the head
/// around the anchor, and the ranges it cites, within a byte budget.
pub fn context(scope: &Scope, views: &BTreeMap<String, String>, candidate: &Candidate, file: &ChangedFile) -> String {
    let mut out = format!("## Diff of `{}` (old new marker text)\n{}\n", file.path, wire::clip(&diff::render(&file.hunks), 12_000));
    if let Some(view) = views.get(&file.path) {
        let at = window(view, candidate.line.saturating_sub(50), candidate.line + 50);
        if !at.is_empty() {
            out.push_str(&format!("## `{}` at the head, around line {}\n{at}\n", file.path, candidate.line));
        }
    }
    for range in candidate.evidence_read.iter().take(3) {
        if range.path == file.path && range.start_line + 50 >= candidate.line && range.end_line <= candidate.line + 50 {
            continue;
        }
        let shown = views.get(&range.path).map(|v| window(v, range.start_line, range.end_line.min(range.start_line + 80)));
        if let Some(text) = shown.filter(|t| !t.is_empty()) {
            out.push_str(&format!("## `{}` lines {}-{}\n{text}\n", range.path, range.start_line, range.end_line));
        } else if !scope.files.iter().any(|f| f.path == range.path) {
            out.push_str(&format!("## `{}` lines {}-{}\n(not available to this review)\n", range.path, range.start_line, range.end_line));
        }
    }
    wire::clip(&out, CONTEXT_BYTES)
}

fn strings(answers: &Map<String, Value>, key: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for answer in answers.values() {
        for item in answer[key].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !item.trim().is_empty() && !out.iter().any(|o| o == item) {
                out.push(item.to_owned());
            }
        }
    }
    out.truncate(max);
    out
}

/// Ends reading: the target shows it is being verified and the verify
/// command carries what verification needs.
fn hand_off(call: &Call, state: &Value, mut writes: Vec<Value>) -> Value {
    let scope: Scope = serde_json::from_value(state["scope"].clone()).expect("scope in state");
    let views = views(state);
    let answers = state["answers"].as_object().cloned().unwrap_or_default();
    let meta: PrMeta = serde_json::from_value(state["meta"].clone()).unwrap_or_default();
    let mut not_reviewed: Vec<Value> = scope.not_reviewed.iter().map(|(p, why)| json!({ "path": p, "why": why })).collect();
    for (i, slice) in scope.slices.iter().enumerate() {
        let failed = [Lens::Find, Lens::CrossCheck].iter().all(|&lens| state["failed"].get(lens_id(lens, i)).is_some());
        if failed {
            for &f in slice {
                not_reviewed.push(json!({ "path": scope.files[f].path, "why": "the reading of its slice did not come back in the required shape" }));
            }
        }
    }
    let candidates: Vec<Value> = gather(&answers)
        .into_iter()
        .filter_map(|candidate| {
            let file = scope.files.iter().find(|f| f.path == candidate.path)?;
            let anchored = anchor::anchor(&file.hunks, candidate.side, candidate.line, candidate.start_line, &candidate.anchor_text);
            let context = context(&scope, &views, &candidate, file);
            Some(json!({ "candidate": candidate, "anchor": anchored.status, "line": anchored.line, "start_line": anchored.start_line, "context": context }))
        })
        .collect();
    let payload = json!({
        "meta": meta,
        "house_rules": state["house_rules"],
        "candidates": candidates,
        "impressions": answers.values().filter_map(|a| a["impression"].as_str()).filter(|s| !s.is_empty()).take(4).collect::<Vec<_>>(),
        "checked": strings(&answers, "checked", 12),
        "preexisting_notes": strings(&answers, "preexisting_notes", 3),
        "not_reviewed": not_reviewed,
        "files_read": scope.files.len(),
    });
    let doc = target_doc(call);
    writes.push(wire::update(
        "ReviewTarget",
        &doc,
        json!({ "stage": "verifying", "stage_note": format!("verifying {} candidate points", candidates.len()), "head_sha": meta.head_sha, "updated_at": call.now }),
    ));
    let command = wire::command(
        call.child_id("verify", &format!("{}@{}", call.target_id, &meta.head_sha[..meta.head_sha.len().min(12)])),
        "verify",
        &call.target_id,
        "",
        &call.origin,
        &call.now,
        payload.to_string(),
    );
    call.finish(vec![command], "info", &format!("read {} files; {} candidate points to verify", scope.files.len(), candidates.len()), writes)
}
