//! The owner's actions from the page, other than posting: discard a draft,
//! edit it before posting, hold or skip a pull request, cancel a review.
//! None of them reaches GitHub.
use serde_json::{json, Value};

use crate::markdown::Comment;
use crate::{target, wire, Call};

const EDITABLE: &[&str] = &["draft", "approved", "failed"];
const MAX_BODY: usize = 60_000;
const MAX_DISMISSED: usize = 500;

pub fn run(call: &Call) -> Value {
    if call.step() == "start" {
        return wire::data_round(
            vec![
                target::query(&call.target_id),
                wire::data_query("draft", "ReviewDraft", json!({ "draft_id": { "_eq": call.draft_id } }), &["_docID", "draft_id", "target_id", "status", "body", "findings", "event"], 1),
                wire::data_query("running", "ReviewRun", json!({ "target_id": { "_eq": call.target_id }, "status": { "_eq": "running" } }), &["_docID"], 20),
            ],
            json!({ "step": "act" }),
        );
    }
    let Some(target) = wire::rows(call.input, "target").ok().and_then(|r| r.into_iter().next()) else { return call.fail("no such pull request", Vec::new()) };
    let doc = wire::text(&target, "_docID").to_owned();
    let draft = wire::rows(call.input, "draft").ok().and_then(|r| r.into_iter().next());
    let stop_runs = |why: &str| -> Vec<Value> {
        wire::rows(call.input, "running").unwrap_or_default().iter().map(|r| wire::update("ReviewRun", wire::text(r, "_docID"), json!({ "status": "cancelled", "error": why, "updated_at": call.now }))).collect()
    };
    let head = wire::text(&target, "head_sha").to_owned();
    match call.action.as_str() {
        "hold" => {
            let reason = wire::clip(&call.payload_field("reason"), 200);
            let mut writes = stop_runs("held by the owner");
            writes.push(wire::update("ReviewTarget", &doc, json!({ "hold": true, "hold_reason": if reason.is_empty() { "held by you".into() } else { reason }, "stage": "held", "updated_at": call.now })));
            call.finish(Vec::new(), "info", "held; no review until released", writes)
        }
        "release" => call.finish(Vec::new(), "info", "released", vec![wire::update("ReviewTarget", &doc, json!({ "hold": false, "hold_reason": "", "stage": "idle", "stage_note": "released", "updated_at": call.now }))]),
        "skip" => {
            let mut writes = stop_runs("skipped by the owner");
            writes.push(wire::update("ReviewTarget", &doc, json!({ "skip_until_sha": head, "skip_reason": "skipped until the next push", "stage": "skipped", "stage_note": "skipped until the next push", "updated_at": call.now })));
            call.finish(Vec::new(), "info", "skipped until the next push", writes)
        }
        "unskip" => call.finish(Vec::new(), "info", "no longer skipped", vec![wire::update("ReviewTarget", &doc, json!({ "skip_until_sha": "", "skip_reason": "", "stage": "idle", "updated_at": call.now }))]),
        "cancel" => {
            let mut writes = stop_runs("cancelled by the owner");
            if writes.is_empty() {
                return call.finish(Vec::new(), "info", "no review is running", Vec::new());
            }
            writes.push(wire::update("ReviewTarget", &doc, json!({ "stage": "cancelled", "stage_note": "cancelled by you; use Re-review to read it again", "failed_sha": head, "needs_you": "", "updated_at": call.now })));
            call.finish(Vec::new(), "info", "review cancelled", writes)
        }
        "retry" => call.finish(Vec::new(), "info", "the failed review will be retried at the next check", vec![wire::update("ReviewTarget", &doc, json!({ "failed_sha": "", "stage": "idle", "needs_you": "", "updated_at": call.now }))]),
        "discard" => {
            let Some(draft) = draft else { return call.fail("no such draft", Vec::new()) };
            if !EDITABLE.contains(&wire::text(&draft, "status")) {
                return call.finish(Vec::new(), "info", &format!("the draft is already {}", wire::text(&draft, "status")), Vec::new());
            }
            let writes = vec![
                wire::update("ReviewDraft", wire::text(&draft, "_docID"), json!({ "status": "discarded", "updated_at": call.now })),
                wire::update("ReviewTarget", &doc, json!({ "needs_you": "", "updated_at": call.now })),
            ];
            call.finish(Vec::new(), "info", "draft discarded", writes)
        }
        "edit" => edit(call, &target, draft),
        other => call.fail(&format!("unknown action {other:?}"), Vec::new()),
    }
}

/// The owner's edit: a new body, new comment texts, and points removed. A
/// comment cannot be added or moved here, so every inline comment stays one
/// the program verified and anchored; a removed point is not raised again.
fn edit(call: &Call, target: &serde_json::Map<String, Value>, draft: Option<serde_json::Map<String, Value>>) -> Value {
    let Some(draft) = draft else { return call.fail("no such draft", Vec::new()) };
    if !EDITABLE.contains(&wire::text(&draft, "status")) {
        return call.fail(&format!("a {} draft cannot be edited", wire::text(&draft, "status")), Vec::new());
    }
    let payload = call.payload_json();
    let mut comments: Vec<Comment> = serde_json::from_str(wire::text(&draft, "findings")).unwrap_or_default();
    let removed: Vec<String> = payload["removed"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    if let Some(edits) = payload["comments"].as_array() {
        for e in edits {
            let (Some(print), Some(body)) = (e["fingerprint"].as_str(), e["body"].as_str()) else { continue };
            match comments.iter_mut().find(|c| c.fingerprint == print) {
                Some(c) => c.body = wire::clip(body, 8000),
                None => return call.fail("an edit names a comment the draft does not have", Vec::new()),
            }
        }
    }
    comments.retain(|c| !removed.contains(&c.fingerprint));
    let blockers = comments.iter().filter(|c| c.severity == crate::markdown::Severity::Blocker).count();
    let event = if blockers > 0 && wire::text(&draft, "event") == "REQUEST_CHANGES" { "REQUEST_CHANGES" } else { "COMMENT" };
    let body = payload["body"].as_str().map(|b| wire::clip(b, MAX_BODY)).unwrap_or_else(|| wire::text(&draft, "body").to_owned());
    let mut dismissed = target::dismissed(target);
    for print in removed {
        if !dismissed.contains(&print) {
            dismissed.push(print);
        }
    }
    let skip = dismissed.len().saturating_sub(MAX_DISMISSED);
    let dismissed: Vec<String> = dismissed.into_iter().skip(skip).collect();
    let writes = vec![
        wire::update(
            "ReviewDraft",
            wire::text(&draft, "_docID"),
            json!({ "body": body, "findings": serde_json::to_string(&comments).unwrap_or_default(), "findings_count": comments.len(), "blockers_count": blockers, "event": event, "status": "draft", "edited": true, "updated_at": call.now }),
        ),
        wire::update("ReviewTarget", wire::text(target, "_docID"), json!({ "dismissed": serde_json::to_string(&dismissed).unwrap_or_default(), "updated_at": call.now })),
    ];
    call.finish(Vec::new(), "info", &format!("draft edited; {} comment(s) kept", comments.len()), writes)
}
