//! The verifiable record of a local review (LocalReview): the exact state
//! read (base commit, working-tree hash, diff hash, file blobs), the pack
//! and prompt versions, what each stage ran with, and every finding with its
//! verdict and the excerpts it rests on, each with a sha256 anyone holding
//! the same files can recompute. `check` reads every excerpt again, from the
//! working tree or from a pull request's head, and marks the record verified
//! only when all of them match.
use serde_json::{json, Map, Value};

use crate::flow::{Finding, Outcome};
use crate::local::{self, Excerpt, LocalState};
use crate::run::{Pass, RunDoc};
use crate::{wire, Call, NO_TOKEN};

pub const PACK_VERSION: &str = "1.2.1";
const MAX_EVIDENCE_RANGES: usize = 3;
const MAX_RANGE_LINES: u32 = 40;
pub const FIELDS: &[&str] = &[
    "_docID", "local_id", "target_id", "run_id", "draft_id", "repo", "root", "branch", "commit_sha", "base_sha", "base_source", "tree_hash", "diff_hash", "files",
    "pack_version", "prompts_version", "stages", "findings", "record_hash", "verified", "verified_at", "verified_against", "mismatches", "summary", "pr_number",
    "pr_head_sha", "pr_match", "created_at",
];

/// A digest of every prompt the stages use, so a record names the exact
/// instructions its findings were read under.
pub fn prompts_version() -> String {
    use crate::prompts::*;
    let all = [SYSTEM, VOICE, FIND, CROSS_CHECK, SECOND_LOOK, AUDIT, VERIFY, TRIAGE, WRITE, SUGGEST, LENS_SHAPE, VERDICT_SHAPE, WRITE_SHAPE, SUGGEST_SHAPE, TRIAGE_SHAPE].join("\u{0}");
    local::sha256_hex(all.as_bytes())
}

fn clip_range(text: &str, start: u32, end: u32) -> Option<(u32, u32)> {
    let total = text.lines().count() as u32;
    let start = start.max(1);
    let end = end.min(total).min(start + MAX_RANGE_LINES - 1);
    (total > 0 && start <= end).then_some((start, end))
}

/// The excerpts a finding rests on: the lines it is anchored to (with two
/// lines around them) and up to three ranges its reader cited.
pub fn excerpts_for(f: &Finding, read: &dyn Fn(&str) -> Option<String>) -> Vec<Excerpt> {
    let c = &f.gathered.candidate;
    let mut ranges = vec![(c.path.clone(), c.start_line.unwrap_or(c.line).saturating_sub(2), c.line + 2)];
    ranges.extend(c.evidence_read.iter().take(MAX_EVIDENCE_RANGES).map(|r| (r.path.clone(), r.start_line, r.end_line)));
    let mut out: Vec<Excerpt> = Vec::new();
    for (path, start, end) in ranges {
        let Some(text) = read(&path) else { continue };
        let Some((s, e)) = clip_range(&text, start, end) else { continue };
        if let Some(x) = local::excerpt(&text, &path, s, e) {
            if !out.iter().any(|o| o.path == x.path && o.start == x.start && o.end == x.end) {
                out.push(x);
            }
        }
    }
    out
}

fn finding_json(f: &Finding, inline: bool, read: &dyn Fn(&str) -> Option<String>) -> Value {
    let c = &f.gathered.candidate;
    json!({
        "path": c.path, "line": c.line, "start_line": c.start_line, "title": c.title, "kind": c.kind,
        "severity": if f.judgement.blocking { "blocker" } else if inline { "issue" } else { "observation" },
        "claim": c.claim,
        "fingerprint": f.gathered.fingerprint,
        "verdict": {
            "decision": f.verdict.decision, "confidence": f.verdict.confidence, "impact": f.verdict.impact, "likelihood": f.verdict.likelihood,
            "evidence": f.verdict.evidence, "failure_mode": f.verdict.failure_mode, "introduced_by_this_change": f.verdict.introduced_by_this_pr,
        },
        "excerpts": excerpts_for(f, read),
    })
}

/// What each stage ran: how many units, how many ran with a bound slot, how
/// many were skipped because the slot was unbound, and how many failed.
fn stages_json(passes: &[Pass]) -> Value {
    let mut out = Map::new();
    for stage in crate::READING_STAGES {
        let mine: Vec<&Pass> = passes.iter().filter(|p| p.stage == *stage).collect();
        if mine.is_empty() {
            continue;
        }
        out.insert(
            (*stage).to_owned(),
            json!({
                "slot": stage,
                "units": mine.len(),
                "ran": mine.iter().filter(|p| p.status == "done").count(),
                "skipped": mine.iter().filter(|p| p.status == "skipped").count(),
                "failed": mine.iter().filter(|p| p.status == "failed").count(),
                "model_calls": mine.iter().map(|p| p.usage.model_calls).sum::<u32>(),
            }),
        );
    }
    Value::Object(out)
}

/// The record's canonical content, without the fields `check` and posting
/// later fill in; its sha256 is the record hash.
fn canonical(state: &LocalState, run_id: &str, findings: &Value, stages: &Value) -> Value {
    json!({
        "pack_version": PACK_VERSION,
        "prompts_version": prompts_version(),
        "repo": state.repo,
        "run_id": run_id,
        "branch": state.branch,
        "commit_sha": state.commit,
        "base_sha": state.base_sha,
        "base_source": state.base_source,
        "tree_hash": state.tree_hash,
        "diff_hash": state.diff_hash,
        "files": state.files,
        "stages": stages,
        "findings": findings,
    })
}

pub fn record_hash(canonical: &Value) -> String {
    local::sha256_hex(canonical.to_string().as_bytes())
}

/// A Markdown summary anyone can check: the state, the findings with their
/// excerpts' hashes, and the record hash.
pub fn summary(canonical: &Value, hash: &str) -> String {
    let short = |v: &Value| v.as_str().unwrap_or_default().get(..12).unwrap_or_default().to_owned();
    let mut out = format!(
        "## Review of a local change to `{}`\n\nBase `{}`, working tree `{}`, diff `{}`, prompts `{}`, pack {}.\n\n",
        canonical["repo"].as_str().unwrap_or_default(),
        short(&canonical["base_sha"]),
        short(&canonical["tree_hash"]),
        short(&canonical["diff_hash"]),
        short(&canonical["prompts_version"]),
        canonical["pack_version"].as_str().unwrap_or_default(),
    );
    let findings = canonical["findings"].as_array().cloned().unwrap_or_default();
    if findings.is_empty() {
        out.push_str("Nothing to raise.\n\n");
    }
    for f in &findings {
        out.push_str(&format!("- **{}** ({}) `{}:{}`\n", f["title"].as_str().unwrap_or_default(), f["severity"].as_str().unwrap_or_default(), f["path"].as_str().unwrap_or_default(), f["line"]));
        for e in f["excerpts"].as_array().into_iter().flatten() {
            out.push_str(&format!("  - `{}:{}-{}` sha256 `{}`\n", e["path"].as_str().unwrap_or_default(), e["start"], e["end"], e["sha256"].as_str().unwrap_or_default()));
        }
    }
    out.push_str(&format!("\nRecord sha256 `{hash}`.\n"));
    out
}

fn all_excerpts(findings: &Value) -> Vec<Excerpt> {
    findings.as_array().into_iter().flatten().flat_map(|f| serde_json::from_value::<Vec<Excerpt>>(f["excerpts"].clone()).unwrap_or_default()).collect()
}

/// The LocalReview insert for a finished local run. Every excerpt is taken
/// from the working tree now and checked straight away against the tree the
/// review read: if the tree changed during the review, the record is not
/// verified.
pub fn build(call: &Call, run: &RunDoc, passes: &[Pass], outcome: &Outcome, draft_id: &str) -> Option<Value> {
    let state = run.plan.local.as_ref()?;
    let root = state.root.clone();
    let read = |p: &str| local::read_text(&root, p);
    let findings: Vec<Value> = outcome.inline.iter().map(|f| finding_json(f, true, &read)).chain(outcome.also_noticed.iter().map(|f| finding_json(f, false, &read))).collect();
    let findings = Value::Array(findings);
    let stages = stages_json(passes);
    let canon = canonical(state, &run.run_id, &findings, &stages);
    let hash = record_hash(&canon);
    let mut mismatches = Vec::new();
    for f in &state.files {
        if f.status == "removed" {
            continue;
        }
        let now = std::fs::read(std::path::Path::new(&root).join(&f.path)).ok().map(|b| local::blob_sha(&b));
        if now.as_deref() != Some(f.blob.as_str()) {
            mismatches.push(format!("{} changed in the working tree during the review", f.path));
        }
    }
    mismatches.extend(local::recheck(&all_excerpts(&findings), &read));
    Some(wire::insert(
        "LocalReview",
        json!({
            "local_id": run.run_id,
            "target_id": run.target_id,
            "run_id": run.run_id,
            "draft_id": draft_id,
            "repo": state.repo,
            "root": state.root,
            "branch": state.branch,
            "commit_sha": state.commit,
            "base_sha": state.base_sha,
            "base_source": state.base_source,
            "tree_hash": state.tree_hash,
            "diff_hash": state.diff_hash,
            "files": serde_json::to_string(&state.files).unwrap_or_default(),
            "pack_version": PACK_VERSION,
            "prompts_version": prompts_version(),
            "stages": stages.to_string(),
            "findings": findings.to_string(),
            "record_hash": hash,
            "verified": mismatches.is_empty(),
            "verified_at": call.now,
            "verified_against": "the working tree",
            "mismatches": serde_json::to_string(&mismatches).unwrap_or_default(),
            "summary": summary(&canon, &hash),
            "pr_number": 0,
            "pr_head_sha": "",
            "pr_match": "",
            "created_at": call.now,
            "updated_at": call.now,
        }),
    ))
}

/// The record rebuilt from its document, for checking its hash.
pub fn canonical_of(row: &Map<String, Value>) -> Value {
    let parse = |k: &str| serde_json::from_str::<Value>(wire::text(row, k)).unwrap_or(Value::Null);
    json!({
        "pack_version": wire::text(row, "pack_version"),
        "prompts_version": wire::text(row, "prompts_version"),
        "repo": wire::text(row, "repo"),
        "run_id": wire::text(row, "run_id"),
        "branch": wire::text(row, "branch"),
        "commit_sha": wire::text(row, "commit_sha"),
        "base_sha": wire::text(row, "base_sha"),
        "base_source": wire::text(row, "base_source"),
        "tree_hash": wire::text(row, "tree_hash"),
        "diff_hash": wire::text(row, "diff_hash"),
        "files": parse("files"),
        "stages": parse("stages"),
        "findings": parse("findings"),
    })
}

pub fn state_of(row: &Map<String, Value>) -> LocalState {
    LocalState {
        root: wire::text(row, "root").into(),
        repo: wire::text(row, "repo").into(),
        branch: wire::text(row, "branch").into(),
        commit: wire::text(row, "commit_sha").into(),
        base_sha: wire::text(row, "base_sha").into(),
        base_source: wire::text(row, "base_source").into(),
        tree_hash: wire::text(row, "tree_hash").into(),
        diff_hash: wire::text(row, "diff_hash").into(),
        files: serde_json::from_str(wire::text(row, "files")).unwrap_or_default(),
        ..LocalState::default()
    }
}

/// Problems with a record before any excerpt is read: a hash that does not
/// match its content.
pub fn integrity(row: &Map<String, Value>) -> Option<String> {
    (record_hash(&canonical_of(row)) != wire::text(row, "record_hash")).then(|| "the record's content does not match its hash".to_owned())
}

// ---- the `check` command ----

pub fn query(draft_id: &str) -> Value {
    wire::data_query("record", "LocalReview", json!({ "draft_id": { "_eq": draft_id } }), FIELDS, 1)
}

pub fn run(call: &Call) -> Value {
    match call.step() {
        "start" => wire::data_round(vec![crate::config::query(), query(&call.draft_id)], json!({ "step": "load" })),
        "load" => load(call),
        "pulled" => pulled(call),
        "fetched" => fetched(call),
        other => call.fail(&format!("check has no step {other:?}"), Vec::new()),
    }
}

fn finish_check(call: &Call, row: &Map<String, Value>, against: &str, mismatches: Vec<String>, extra: Value) -> Value {
    let verified = mismatches.is_empty();
    let mut fields = json!({
        "verified": verified,
        "verified_at": call.now,
        "verified_against": against,
        "mismatches": serde_json::to_string(&mismatches).unwrap_or_default(),
        "updated_at": call.now,
    });
    if let (Some(f), Some(e)) = (fields.as_object_mut(), extra.as_object()) {
        f.extend(e.clone());
    }
    let message = if verified { format!("every excerpt matches {against}") } else { format!("{} excerpt(s) do not match {against}", mismatches.len()) };
    call.finish(Vec::new(), if verified { "info" } else { "warning" }, &message, vec![wire::update("LocalReview", wire::text(row, "_docID"), fields)])
}

fn load(call: &Call) -> Value {
    let (settings, refused) = crate::config::Settings::from_input(call.input);
    if let Some(e) = refused {
        return call.fail(&e, Vec::new());
    }
    let Some(row) = wire::rows(call.input, "record").ok().and_then(|r| r.into_iter().next()) else { return call.fail("no such local review", Vec::new()) };
    if !settings.allows(wire::text(&row, "repo")) {
        return call.fail("the repository is not allowlisted", Vec::new());
    }
    let findings: Value = serde_json::from_str(wire::text(&row, "findings")).unwrap_or(Value::Null);
    let excerpts = all_excerpts(&findings);
    if let Some(problem) = integrity(&row) {
        return finish_check(call, &row, "its own hash", vec![problem], json!({}));
    }
    let number = call.payload_json()["number"].as_i64().unwrap_or(0);
    if number <= 0 {
        // The working tree the record names.
        let root = wire::text(&row, "root").trim_end_matches('/').to_owned();
        if call.path.trim_end_matches('/') != root {
            return call.fail("checking against the working tree needs that folder bound", Vec::new());
        }
        let read = |p: &str| local::read_text(&root, p);
        return finish_check(call, &row, "the working tree", local::recheck(&excerpts, &read), json!({}));
    }
    let Some(token) = call.token.as_deref() else { return call.fail(NO_TOKEN, Vec::new()) };
    let repo = wire::text(&row, "repo");
    wire::http_round(vec![wire::github_get("pull", &format!("/repos/{repo}/pulls/{number}"), token)], json!({ "step": "pulled", "row": row, "number": number }))
}

fn pulled(call: &Call) -> Value {
    let row: Map<String, Value> = serde_json::from_value(call.state["row"].clone()).unwrap_or_default();
    let pull = match wire::http(call.input, "pull") {
        Ok(a) if a.ok() => a.json().unwrap_or(Value::Null),
        Ok(a) => return call.fail(&a.refusal(), Vec::new()),
        Err(e) => return call.fail(&e, Vec::new()),
    };
    let head = pull.pointer("/head/sha").and_then(Value::as_str).unwrap_or_default().to_owned();
    if !local::is_sha(&head) {
        return call.fail("GitHub did not name the pull request's head", Vec::new());
    }
    let findings: Value = serde_json::from_str(wire::text(&row, "findings")).unwrap_or(Value::Null);
    let mut paths: Vec<String> = all_excerpts(&findings).into_iter().map(|e| e.path).collect();
    paths.sort();
    paths.dedup();
    paths.truncate(16);
    let Some(token) = call.token.as_deref() else { return call.fail(NO_TOKEN, Vec::new()) };
    let repo = wire::text(&row, "repo");
    let requests: Vec<Value> = paths.iter().enumerate().map(|(i, p)| wire::github_raw(&format!("e{i}"), repo, p, &head, token)).collect();
    let mut state = call.state.clone();
    state["step"] = json!("fetched");
    state["head"] = json!(head);
    state["paths"] = json!(paths);
    if requests.is_empty() {
        let sub = json!({});
        return fetched(&call.with_input(&sub).with_state(state));
    }
    wire::http_round(requests, state)
}

fn fetched(call: &Call) -> Value {
    let row: Map<String, Value> = serde_json::from_value(call.state["row"].clone()).unwrap_or_default();
    let head = call.state["head"].as_str().unwrap_or_default().to_owned();
    let paths: Vec<String> = serde_json::from_value(call.state["paths"].clone()).unwrap_or_default();
    let texts: std::collections::BTreeMap<String, String> =
        paths.iter().enumerate().filter_map(|(i, p)| wire::http(call.input, &format!("e{i}")).ok().filter(|a| a.ok()).map(|a| (p.clone(), a.body))).collect();
    let findings: Value = serde_json::from_str(wire::text(&row, "findings")).unwrap_or(Value::Null);
    let read = |p: &str| texts.get(p).cloned();
    let against = format!("pull request #{} at `{}`", call.state["number"], head.get(..12).unwrap_or_default());
    finish_check(call, &row, &against, local::recheck(&all_excerpts(&findings), &read), json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pack_version_is_the_manifests() {
        let manifest: Value = serde_json::from_str(include_str!("../../../manifest.json")).unwrap();
        assert_eq!(manifest["version"], PACK_VERSION);
    }

    #[test]
    fn a_record_hash_covers_its_content_and_catches_an_edit() {
        let state = LocalState { repo: "o/r".into(), base_sha: "b".repeat(40), tree_hash: "t".into(), diff_hash: "d".into(), ..LocalState::default() };
        let findings = json!([{ "title": "T", "severity": "issue", "path": "a.rs", "line": 3, "excerpts": [{ "path": "a.rs", "start": 1, "end": 3, "sha256": "x", "text": "abc" }] }]);
        let canon = canonical(&state, "run", &findings, &json!({}));
        let hash = record_hash(&canon);
        let mut row: Map<String, Value> = Map::new();
        for (k, v) in canon.as_object().unwrap() {
            row.insert(k.clone(), if v.is_string() { v.clone() } else { json!(v.to_string()) });
        }
        row.insert("record_hash".into(), json!(hash));
        assert_eq!(integrity(&row), None);
        row.insert("findings".into(), json!(findings.to_string().replace("\"T\"", "\"U\"")));
        assert!(integrity(&row).is_some());
        let text = summary(&canon, &hash);
        assert!(text.contains(&hash) && text.contains("`a.rs:1-3` sha256 `x`"));
    }

    #[test]
    fn prompts_have_one_stable_version() {
        assert_eq!(prompts_version(), prompts_version());
        assert_eq!(prompts_version().len(), 64);
    }
}
