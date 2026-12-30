//! Actions: a person acknowledges or dismisses a notice by creating a
//! `NoticeAction`; each pending one is applied to its notice and marked
//! `applied`, or `refused` with the reason.
use serde_json::{Map, Value, json};

use crate::actor::{Host, failure};
use crate::time::rfc3339;

const ACTIONS: &str = "NoticeAction";
const NOTICES: &str = "Notice";
const PAGE: usize = 256;
const MAX_PAGES: usize = 64;

/// The status `action` moves a notice in `status` to, if it moves it at all:
/// acknowledging changes only an open notice, dismissing an open or an
/// acknowledged one, so a later action never undoes an earlier one.
pub fn next_status(action: &str, status: &str) -> Result<Option<&'static str>, String> {
    match (action, status) {
        ("acknowledge", "open") => Ok(Some("acknowledged")),
        ("dismiss", "open" | "acknowledged") => Ok(Some("dismissed")),
        ("acknowledge" | "dismiss", _) => Ok(None),
        (other, _) => Err(format!(
            "unknown action {other}; use acknowledge or dismiss"
        )),
    }
}

fn rows(answer: &Value) -> Vec<Map<String, Value>> {
    answer["rows"]
        .as_array()
        .map(|rows| rows.iter().filter_map(|r| r.as_object().cloned()).collect())
        .unwrap_or_default()
}

fn text<'a>(row: &'a Map<String, Value>, field: &str) -> &'a str {
    row.get(field).and_then(Value::as_str).unwrap_or("")
}

fn update(
    host: &mut impl Host,
    collection: &str,
    doc_id: &str,
    fields: Value,
) -> Result<(), String> {
    let answer = host.call(&json!({
        "op": "doc_mutate",
        "action": "update",
        "collection": collection,
        "doc_id": doc_id,
        "fields": fields,
    }));
    match failure(&answer) {
        Some(reason) => Err(format!("updating {collection} {doc_id} failed: {reason}")),
        None => Ok(()),
    }
}

/// Applies every pending action at `now_ms`; returns how many it settled.
pub fn apply(host: &mut impl Host, now_ms: u64) -> Result<usize, String> {
    let now = rfc3339(now_ms);
    let mut settled = 0;
    for _ in 0..MAX_PAGES {
        let answer = host.call(&json!({
            "op": "doc_query",
            "collection": ACTIONS,
            "fields": ["_docID", "notice_id", "action"],
            "filter": {"status": {"_eq": "pending"}},
            "limit": PAGE,
        }));
        if let Some(reason) = failure(&answer) {
            return Err(format!("reading pending actions failed: {reason}"));
        }
        let pending = rows(&answer);
        for action in &pending {
            let outcome = settle(host, action, &now)?;
            let mut fields = json!({"status": "applied", "applied_at": now});
            if let Err(reason) = outcome {
                fields = json!({"status": "refused", "applied_at": now, "reason": reason});
            }
            update(host, ACTIONS, text(action, "_docID"), fields)?;
            settled += 1;
        }
        if pending.len() < PAGE {
            break;
        }
    }
    Ok(settled)
}

/// Applies one action to its notice: `Ok(Err(reason))` when the action
/// cannot apply, `Err` when the host failed.
fn settle(
    host: &mut impl Host,
    action: &Map<String, Value>,
    now: &str,
) -> Result<Result<(), String>, String> {
    let notice_id = text(action, "notice_id");
    let answer = host.call(&json!({
        "op": "doc_query",
        "collection": NOTICES,
        "fields": ["_docID", "status"],
        "filter": {"notice_id": {"_eq": notice_id}},
        "limit": 1,
    }));
    if let Some(reason) = failure(&answer) {
        return Err(format!("reading notice {notice_id} failed: {reason}"));
    }
    let Some(notice) = rows(&answer).into_iter().next() else {
        return Ok(Err(format!("no notice {notice_id} on this node")));
    };
    match next_status(text(action, "action"), text(&notice, "status")) {
        Err(reason) => Ok(Err(reason)),
        Ok(None) => Ok(Ok(())),
        Ok(Some(status)) => {
            update(
                host,
                NOTICES,
                text(&notice, "_docID"),
                json!({"status": status, "updated_at": now}),
            )?;
            Ok(Ok(()))
        }
    }
}
