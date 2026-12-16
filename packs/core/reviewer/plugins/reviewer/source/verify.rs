//! Verification and writing: every candidate is put to an adversarial check,
//! the program keeps the confirmed ones and decides blockers, the comments
//! are written, and the program assembles the draft.
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};

use crate::anchor::Status;
use crate::answers::{self, Candidate, Decision, Impact, Kind, Likelihood, Verdict, WriteAnswer, Written};
use crate::markdown::{self, Finding, Severity};
use crate::prompts::{self, PrMeta};
use crate::settings::Settings;
use crate::{wire, Call};

const VERIFY_TOKENS: u64 = 2500;
const WRITE_TOKENS: u64 = 6000;
const DRAFT_FIELDS: &[&str] = &["_docID", "draft_id", "status", "head_sha"];

pub fn run(call: &Call) -> Value {
    match call.step() {
        "start" => wire::data_round(
            vec![
                crate::settings::query(),
                wire::data_query("target", "ReviewTarget", json!({ "target_id": { "_eq": call.target_id } }), crate::sync::TARGET_FIELDS, 1),
                wire::data_query(
                    "drafts",
                    "ReviewDraft",
                    json!({ "target_id": { "_eq": call.target_id }, "status": { "_in": ["draft", "approved", "failed"] } }),
                    DRAFT_FIELDS,
                    50,
                ),
            ],
            json!({ "step": "load" }),
        ),
        "load" => load(call),
        "verdicts" => verdicts(call),
        "written" => written(call),
        other => call.fail(&format!("verify has no step {other:?}"), Vec::new()),
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Item {
    candidate: Candidate,
    anchor: Status,
    line: u32,
    start_line: Option<u32>,
    context: String,
}

fn payload(call: &Call) -> Value {
    serde_json::from_str(&call.payload).unwrap_or(Value::Null)
}

fn items(payload: &Value) -> Vec<Item> {
    serde_json::from_value(payload["candidates"].clone()).unwrap_or_default()
}

fn meta(payload: &Value) -> PrMeta {
    serde_json::from_value(payload["meta"].clone()).unwrap_or_default()
}

fn idle(call: &Call, doc: &str, note: &str, level: &str) -> Value {
    let writes = vec![wire::update("ReviewTarget", doc, json!({ "stage": "idle", "stage_note": note, "updated_at": call.now }))];
    call.finish(Vec::new(), level, note, writes)
}

fn load(call: &Call) -> Value {
    let settings = Settings::from_input(call.input).unwrap_or_else(|_| Settings::off());
    let Some(target) = wire::rows(call.input, "target").ok().and_then(|rows| rows.into_iter().next()) else {
        return call.fail("no such pull request", Vec::new());
    };
    let doc = wire::text(&target, "_docID").to_owned();
    let payload = payload(call);
    let meta = meta(&payload);
    if meta.head_sha.is_empty() {
        return call.fail("the verify command carries no review", Vec::new());
    }
    if !settings.enabled {
        return idle(call, &doc, "Reviewer is off", "info");
    }
    if wire::text(&target, "head_sha") != meta.head_sha {
        return idle(call, &doc, "new commits arrived while reading; the new head is read next", "info");
    }
    let drafts: Vec<Value> = wire::rows(call.input, "drafts").unwrap_or_default().into_iter().map(Value::Object).collect();
    let mut state = json!({ "target_doc": doc, "drafts": drafts, "auto_post": settings.auto_post, "verdicts": {}, "retry": false });
    let items = items(&payload);
    if items.is_empty() {
        return finish_draft(call, &state, &[], None);
    }
    if !crate::has_model(call.input) {
        let writes = vec![wire::update("ReviewTarget", &doc, json!({ "stage": "failed", "stage_note": crate::NO_MODEL, "failed_sha": meta.head_sha, "updated_at": call.now }))];
        return call.fail(crate::NO_MODEL, writes);
    }
    let requests = (0..items.len()).map(|i| wire::model_request(&format!("v{i}"), verify_prompt(&payload, &items[i]), VERIFY_TOKENS)).collect();
    state["step"] = json!("verdicts");
    state["asked"] = json!((0..items.len()).map(|i| format!("v{i}")).collect::<Vec<_>>());
    wire::model_round(requests, state)
}

fn verify_prompt(payload: &Value, item: &Item) -> String {
    let mut shown = serde_json::to_value(&item.candidate).expect("candidate to JSON");
    // The verifier judges blocking on its own, without the finder's view.
    if let Some(object) = shown.as_object_mut() {
        object.remove("blocking");
        object.insert("line".into(), json!(item.line));
        object.insert("start_line".into(), json!(item.start_line));
    }
    prompts::verify(&meta(payload), payload["house_rules"].as_str().unwrap_or_default(), &shown, &item.context)
}

/// Answers to the ids asked, each parsed and checked; a refused one is
/// asked again once with the reason.
fn collect<T: DeserializeOwned + serde::Serialize>(
    call: &Call,
    state: &mut Value,
    key: &str,
    check: impl Fn(&T) -> Result<(), String>,
    prompt: impl Fn(&str) -> (String, u64),
) -> Option<Value> {
    let asked: Vec<String> = serde_json::from_value(state["asked"].clone()).unwrap_or_default();
    let retry = state["retry"].as_bool().unwrap_or(false);
    let mut again = Vec::new();
    for id in &asked {
        let reply = if retry { format!("{id}r") } else { id.clone() };
        let parsed = wire::model_text(call.input, &reply).and_then(|text| {
            let value: T = answers::parse(&text)?;
            check(&value)?;
            Ok(value)
        });
        match parsed {
            Ok(value) => state[key][id] = serde_json::to_value(value).expect("answer to JSON"),
            Err(error) if !retry => {
                let (text, tokens) = prompt(id);
                again.push(wire::model_request(&format!("{id}r"), prompts::correction(&text, &error), tokens));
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

/// Kept: confirmed, sure enough, and introduced by this pull request.
pub fn survives(v: &Verdict) -> bool {
    v.decision == Decision::Confirm && v.confidence >= 0.7 && v.introduced_by_this_pr
}

/// A blocker needs both readings to call it one, with high confidence, a
/// serious and plausible failure, and for security a shown path from input.
pub fn is_blocker(c: &Candidate, v: &Verdict) -> bool {
    c.blocking
        && v.blocking
        && v.blocking_confidence >= 0.8
        && v.confidence >= 0.8
        && matches!(v.impact, Impact::Critical | Impact::High)
        && v.likelihood != Likelihood::Unlikely
        && !matches!(c.kind, Kind::Nit | Kind::Simplicity | Kind::Question | Kind::Test)
        && (c.kind != Kind::Security || !v.reachability.trim().is_empty())
}

fn confirmed(payload: &Value, state: &Value) -> Vec<(Item, Verdict)> {
    items(payload)
        .into_iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let verdict: Verdict = serde_json::from_value(state["verdicts"].get(format!("v{i}"))?.clone()).ok()?;
            survives(&verdict).then_some((item, verdict))
        })
        .collect()
}

fn verdicts(call: &Call) -> Value {
    let payload = payload(call);
    let all = items(&payload);
    let mut state = call.state.clone();
    let prompt = |id: &str| {
        let i: usize = id[1..].parse().unwrap_or(0);
        (verify_prompt(&payload, &all[i]), VERIFY_TOKENS)
    };
    if let Some(round) = collect::<Verdict>(call, &mut state, "verdicts", Verdict::check, prompt) {
        return round;
    }
    let kept = confirmed(&payload, &state);
    if kept.is_empty() {
        return finish_draft(call, &state, &[], None);
    }
    let meta = meta(&payload);
    let notes: Vec<String> = serde_json::from_value(payload["preexisting_notes"].clone()).unwrap_or_default();
    let shown = write_input(&kept);
    state["step"] = json!("written");
    state["asked"] = json!(["write"]);
    state["retry"] = json!(false);
    wire::model_round(vec![wire::model_request("write", prompts::write(&meta, &shown, &notes), WRITE_TOKENS)], state)
}

fn write_input(kept: &[(Item, Verdict)]) -> Value {
    Value::Array(
        kept.iter()
            .enumerate()
            .map(|(index, (item, verdict))| {
                json!({
                    "index": index,
                    "kind": item.candidate.kind,
                    "path": item.candidate.path,
                    "line": item.line,
                    "start_line": item.start_line,
                    "side": item.candidate.side,
                    "anchored_code": item.candidate.anchor_text,
                    "claim": item.candidate.claim,
                    "verified_evidence": verdict.evidence,
                    "failure_mode": verdict.failure_mode,
                    "rule_citation": item.candidate.rule_citation,
                    "blocking": is_blocker(&item.candidate, verdict),
                })
            })
            .collect(),
    )
}

fn written(call: &Call) -> Value {
    let payload = payload(call);
    let mut state = call.state.clone();
    let kept = confirmed(&payload, &state);
    let meta = meta(&payload);
    let notes: Vec<String> = serde_json::from_value(payload["preexisting_notes"].clone()).unwrap_or_default();
    let count = kept.len();
    let check = |w: &WriteAnswer| {
        let mut indexes: Vec<usize> = w.findings.iter().map(|f| f.index).collect();
        indexes.sort_unstable();
        if indexes != (0..count).collect::<Vec<_>>() {
            return Err(format!("findings must hold exactly one entry for each index 0 to {}", count.saturating_sub(1)));
        }
        Ok(())
    };
    let prompt = |_: &str| (prompts::write(&meta, &write_input(&kept), &notes), WRITE_TOKENS);
    if let Some(round) = collect::<WriteAnswer>(call, &mut state, "written", check, prompt) {
        return round;
    }
    let answer: Option<WriteAnswer> = serde_json::from_value(state["written"]["write"].clone()).ok();
    finish_draft(call, &state, &kept, answer)
}

/// The program's own text for a finding the writing step did not return.
fn plain(item: &Item, verdict: &Verdict) -> Written {
    Written {
        index: 0,
        title: item.candidate.title.clone(),
        point: item.candidate.claim.clone(),
        evidence: Some(verdict.evidence.clone()).filter(|e| !e.trim().is_empty()),
        fix_kind: answers::FixKind::None,
        fix: None,
    }
}

fn finish_draft(call: &Call, state: &Value, kept: &[(Item, Verdict)], answer: Option<WriteAnswer>) -> Value {
    let payload = payload(call);
    let meta = meta(&payload);
    let doc = state["target_doc"].as_str().unwrap_or_default().to_owned();
    let findings: Vec<Finding> = kept
        .iter()
        .enumerate()
        .map(|(index, (item, verdict))| {
            let text = answer
                .as_ref()
                .and_then(|a| a.findings.iter().find(|f| f.index == index).cloned())
                .unwrap_or_else(|| plain(item, verdict));
            let severity = if is_blocker(&item.candidate, verdict) {
                Severity::Blocker
            } else if matches!(item.candidate.kind, Kind::Nit | Kind::Simplicity) {
                Severity::Nit
            } else {
                Severity::Issue
            };
            Finding {
                path: item.candidate.path.clone(),
                line: item.line,
                start_line: item.start_line,
                side: item.candidate.side,
                inline: item.anchor != Status::Unanchored,
                severity,
                kind: item.candidate.kind,
                title: text.title,
                point: text.point,
                evidence: text.evidence,
                fix_kind: text.fix_kind,
                fix: text.fix,
                line_count: item.start_line.map_or(1, |s| item.line - s + 1),
            }
        })
        .collect();
    let lead = answer.as_ref().map(|a| a.verdict_paragraph.clone()).unwrap_or_default();
    let notes: Vec<String> = match &answer {
        Some(a) => a.preexisting_notes.clone(),
        None => serde_json::from_value(payload["preexisting_notes"].clone()).unwrap_or_default(),
    };
    let not_reviewed: Vec<(String, String)> = payload["not_reviewed"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| (n["path"].as_str().unwrap_or_default().to_owned(), n["why"].as_str().unwrap_or_default().to_owned()))
        .collect();
    let files_read = payload["files_read"].as_u64().unwrap_or(0);
    let draft = markdown::assemble(&lead, &findings, &notes, &not_reviewed, files_read);
    let blockers = findings.iter().filter(|f| f.severity == Severity::Blocker).count();
    let event = if blockers > 0 { "REQUEST_CHANGES" } else { "COMMENT" };
    let auto = state["auto_post"].as_bool().unwrap_or(false) && !findings.is_empty() && findings.iter().all(|f| f.inline);
    let status = if auto { "approved" } else { "draft" };
    let short = &meta.head_sha[..meta.head_sha.len().min(12)];
    let draft_id = format!("{}@{short}:{}", call.target_id, call.now_ms);

    let mut writes: Vec<Value> = state["drafts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["_docID"].as_str())
        .map(|id| wire::update("ReviewDraft", id, json!({ "status": "stale", "updated_at": call.now })))
        .collect();
    writes.push(wire::insert(
        "ReviewDraft",
        json!({
            "draft_id": draft_id,
            "target_id": call.target_id,
            "repo": meta.repo,
            "number": meta.number,
            "head_sha": meta.head_sha,
            "event": event,
            "body": draft.body,
            "findings": serde_json::to_string(&draft.comments).expect("comments to JSON"),
            "findings_count": findings.len(),
            "blockers_count": blockers,
            "coverage": draft.coverage,
            "status": status,
            "created_at": call.now,
            "updated_at": call.now,
        }),
    ));
    let note = match (findings.len(), blockers) {
        (0, _) => "nothing to raise".to_owned(),
        (n, 0) => format!("{n} point{}", if n == 1 { "" } else { "s" }),
        (n, b) => format!("{n} point{}, {b} blocking", if n == 1 { "" } else { "s" }),
    };
    writes.push(wire::update(
        "ReviewTarget",
        &doc,
        json!({ "stage": "reviewed", "stage_note": note, "reviewed_sha": meta.head_sha, "draft_id": draft_id, "updated_at": call.now }),
    ));
    let commands = if auto {
        vec![wire::command(call.child_id("post", &draft_id), "post", &call.target_id, &draft_id, "auto", &call.now, String::new())]
    } else {
        Vec::new()
    };
    let failed = state["failed"].as_object().map_or(0, Map::len);
    let mut message = format!("draft ready: {note}");
    if failed > 0 {
        message.push_str(&format!(" ({failed} answers were refused and left out)"));
    }
    call.finish(commands, "info", &message, writes)
}
