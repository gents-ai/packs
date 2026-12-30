//! Expiry: the open notices whose `expires_at` has passed become `expired`.
use serde_json::json;

use crate::actor::{Host, failure};
use crate::time::rfc3339;

const COLLECTION: &str = "Notice";
const PAGE: usize = 256;
const MAX_PAGES: usize = 64;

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
