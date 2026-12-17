//! A pull request the reviewer tracks (ReviewTarget): what discovery saw,
//! where its review stands and the owner's holds on it.
use serde_json::{json, Value};

use crate::wire;

pub const FIELDS: &[&str] = &[
    "_docID", "target_id", "repo", "number", "title", "author", "author_type", "url", "head_sha", "base_ref", "is_draft", "pr_state",
    "pr_updated_at", "own", "requested", "labels", "stage", "stage_note", "queued_at", "run_id", "reviewed_sha", "failed_sha",
    "draft_id", "review_count", "last_review_at", "hold", "hold_reason", "skip_until_sha", "skip_reason", "needs_you", "dismissed",
    "updated_at",
];

pub fn id(repo: &str, number: i64) -> String {
    format!("{repo}#{number}")
}

pub fn query(target_id: &str) -> Value {
    wire::data_query("target", "ReviewTarget", json!({ "target_id": { "_eq": target_id } }), FIELDS, 1)
}

pub fn all_query() -> Value {
    wire::data_query("targets", "ReviewTarget", json!({}), FIELDS, 1000)
}

/// Fingerprints of points the owner removed from a draft or discarded.
pub fn dismissed(row: &serde_json::Map<String, Value>) -> Vec<String> {
    serde_json::from_str(wire::text(row, "dismissed")).unwrap_or_default()
}
