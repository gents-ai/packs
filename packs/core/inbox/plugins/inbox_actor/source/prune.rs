//! Pruning: a dismissed or expired notice, and an applied or refused action,
//! is deleted once it has been closed for `KEEP_DAYS`. Open and acknowledged
//! notices and pending actions are kept however old they are.
use serde_json::json;

use crate::actor::{Host, failure};
use crate::time::rfc3339;

pub const KEEP_DAYS: u64 = 30;
const DAY_MS: u64 = 86_400_000;
const PAGE: usize = 256;
const MAX_PAGES: usize = 64;

/// (collection, closed statuses, the time it closed)
const CLOSED: [(&str, [&str; 2], &str); 2] = [
    ("Notice", ["dismissed", "expired"], "updated_at"),
    ("NoticeAction", ["applied", "refused"], "applied_at"),
];

/// Deletes what closed before `now_ms` less `KEEP_DAYS`; returns how many.
pub fn prune(host: &mut impl Host, now_ms: u64) -> Result<usize, String> {
    let cutoff = rfc3339(now_ms.saturating_sub(KEEP_DAYS * DAY_MS));
    let mut deleted = 0;
    for (collection, statuses, closed_at) in CLOSED {
        for _ in 0..MAX_PAGES {
            let answer = host.call(&json!({
                "op": "doc_query",
                "collection": collection,
                "fields": ["_docID"],
                "filter": {"status": {"_in": statuses}, closed_at: {"_lt": cutoff}},
                "limit": PAGE,
            }));
            if let Some(reason) = failure(&answer) {
                return Err(format!(
                    "reading old {collection} documents failed: {reason}"
                ));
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
                    "action": "delete",
                    "collection": collection,
                    "doc_id": id,
                    "fields": {},
                }));
                if let Some(reason) = failure(&answer) {
                    return Err(format!("deleting {collection} {id} failed: {reason}"));
                }
                deleted += 1;
            }
            if ids.len() < PAGE {
                break;
            }
        }
    }
    Ok(deleted)
}
