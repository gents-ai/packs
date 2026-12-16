//! The text each review call sends. Pull-request content is fenced as
//! untrusted data; the instructions come only from this pack.
use serde::{Deserialize, Serialize};

const SYSTEM: &str = include_str!("../prompts/system.md");
const FIND: &str = include_str!("../prompts/find.md");
const CROSS_CHECK: &str = include_str!("../prompts/cross_check.md");
const SECOND_LOOK: &str = include_str!("../prompts/second_look.md");
const VERIFY: &str = include_str!("../prompts/verify.md");
const WRITE: &str = include_str!("../prompts/write.md");

const LENS_SHAPE: &str = r#"{"candidates": [{"kind": "bug", "title": "...", "claim": "...", "path": "src/x.rs", "line": 42, "start_line": null, "side": "RIGHT", "anchor_text": "...", "rule_citation": null, "blocking": false, "evidence_read": [{"path": "src/x.rs", "start_line": 30, "end_line": 50}]}], "impression": "...", "checked": ["..."], "not_checked": [], "preexisting_notes": []}"#;
const VERDICT_SHAPE: &str = r#"{"decision": "confirm", "confidence": 0.9, "evidence": "...", "introduced_by_this_pr": true, "blocking": false, "blocking_confidence": 0, "impact": "medium", "likelihood": "possible", "failure_mode": "...", "reachability": ""}"#;
const WRITE_SHAPE: &str = r#"{"verdict_paragraph": "...", "findings": [{"index": 0, "title": "...", "point": "...", "evidence": null, "fix_kind": "none", "fix": null}], "preexisting_notes": []}"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lens {
    Find,
    CrossCheck,
    SecondLook,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PrMeta {
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub author: String,
    pub body: String,
    pub base_ref: String,
    pub head_sha: String,
}

/// Strips the closing tag an author could use to leave the fence.
fn fenced(kind: &str, text: &str) -> String {
    let clean = text.replace("</untrusted", "<\\/untrusted");
    format!("<untrusted {kind}>\n{clean}\n</untrusted>\n")
}

fn header(pr: &PrMeta, house_rules: &str) -> String {
    let mut out = format!("{SYSTEM}\n# Pull request\n\nRepository `{}`, pull request #{} by `{}`, into `{}`.\n\n", pr.repo, pr.number, pr.author, pr.base_ref);
    out.push_str(&fenced("title", &pr.title));
    out.push_str(&fenced("description", &crate::wire::clip(&pr.body, 4000)));
    if house_rules.trim().is_empty() {
        out.push_str("\n# House rules\n\nThe repository has no house-rule file on its base branch.\n");
    } else {
        out.push_str(&format!("\n# House rules (from the base branch)\n\n{house_rules}\n"));
    }
    out
}

pub fn lens(lens: Lens, pr: &PrMeta, house_rules: &str, files: &[String], slice: &str, part: (usize, usize)) -> String {
    let task = match lens {
        Lens::Find => FIND,
        Lens::CrossCheck => CROSS_CHECK,
        Lens::SecondLook => SECOND_LOOK,
    };
    let mut out = header(pr, house_rules);
    out.push_str(&format!("\n# Slice {} of {}\n\nFiles in this slice: {}\n\n", part.0 + 1, part.1, files.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ")));
    out.push_str(&fenced("diff-and-files", slice));
    out.push_str(&format!("\n{task}\nAnswer shape:\n{LENS_SHAPE}\n"));
    out
}

pub fn verify(pr: &PrMeta, house_rules: &str, candidate: &serde_json::Value, context: &str) -> String {
    let mut out = header(pr, house_rules);
    out.push_str(&format!("\n# Candidate\n\n{}\n\n", serde_json::to_string_pretty(candidate).unwrap_or_default()));
    out.push_str(&fenced("diff-and-code", context));
    out.push_str(&format!("\n{VERIFY}\nAnswer shape:\n{VERDICT_SHAPE}\n"));
    out
}

pub fn write(pr: &PrMeta, confirmed: &serde_json::Value, notes: &[String]) -> String {
    let mut out = format!("{SYSTEM}\n# Pull request\n\nRepository `{}`, pull request #{}.\n\n", pr.repo, pr.number);
    out.push_str(&format!("# Confirmed findings\n\n{}\n\n", serde_json::to_string_pretty(confirmed).unwrap_or_default()));
    out.push_str(&format!("# Notes on code this pull request did not change\n\n{}\n\n", serde_json::to_string(notes).unwrap_or_default()));
    out.push_str(&format!("{WRITE}\nAnswer shape:\n{WRITE_SHAPE}\n"));
    out
}

/// The same request again, once, after an answer the program refused.
pub fn correction(prompt: &str, error: &str) -> String {
    format!("{prompt}\n# Correction\n\nYour previous answer was refused: {error}. Answer again with exactly one JSON object of the shape above and nothing else.\n")
}
