//! The actor's loop over the host's events and its one job: on every tick,
//! the open notices whose `expires_at` has passed become `expired`.
use serde_json::{Value, json};

use crate::time::rfc3339;

const COLLECTION: &str = "Notice";
const PAGE: usize = 256;
const MAX_PAGES: usize = 64;

/// One `host_call`: a request object in, the host's answer out.
pub trait Host {
    fn call(&mut self, request: &Value) -> Value;
}

fn failure(answer: &Value) -> Option<String> {
    (answer["ok"] != json!(true)).then(|| {
        answer["error"]
            .as_str()
            .unwrap_or("the host gave no reason")
            .to_owned()
    })
}

/// Sweeps once at `started_ms`, then on every tick until the host shuts the
/// actor down. A sweep that fails is said on stderr and retried on the next
/// tick; only an event the host cannot deliver ends the actor.
pub fn run(host: &mut impl Host, started_ms: u64) -> Result<(), String> {
    report(sweep(host, started_ms));
    loop {
        let answer = host.call(&json!({"op": "next_event"}));
        if let Some(reason) = failure(&answer) {
            return Err(format!("next_event failed: {reason}"));
        }
        let event = &answer["event"];
        match event["kind"].as_str() {
            Some("shutdown") => return Ok(()),
            Some("tick") => {
                if let Some(now_ms) = event["now_ms"].as_u64() {
                    report(sweep(host, now_ms));
                }
            }
            _ => {}
        }
    }
}

fn report(swept: Result<usize, String>) {
    if let Err(reason) = swept {
        eprintln!("inbox_expiry: {reason}");
    }
}

/// Marks every open notice that expired before `now_ms`; returns how many.
pub fn sweep(host: &mut impl Host, now_ms: u64) -> Result<usize, String> {
    let now = rfc3339(now_ms);
    let mut expired = 0;
    for _ in 0..MAX_PAGES {
        let answer = host.call(&json!({
            "op": "doc_query",
            "collection": COLLECTION,
            "fields": ["_docID"],
            "filter": {"status": {"_eq": "open"}, "expires_at": {"_lt": now}},
            "limit": PAGE,
        }));
        if let Some(reason) = failure(&answer) {
            return Err(format!("reading expired notices failed: {reason}"));
        }
        let ids: Vec<String> = answer["rows"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| row["_docID"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for id in &ids {
            let answer = host.call(&json!({
                "op": "doc_mutate",
                "action": "update",
                "collection": COLLECTION,
                "doc_id": id,
                "fields": {"status": "expired", "updated_at": now},
            }));
            if let Some(reason) = failure(&answer) {
                return Err(format!("marking notice {id} expired failed: {reason}"));
            }
            expired += 1;
        }
        if ids.len() < PAGE {
            break;
        }
    }
    Ok(expired)
}
