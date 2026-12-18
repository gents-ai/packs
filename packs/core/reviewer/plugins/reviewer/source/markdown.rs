//! The program, not the writer, lays out the review: the summary, each
//! inline comment, the fix blocks and the coverage note.
use serde::{Deserialize, Serialize};

use crate::answers::{FixKind, Kind, Side};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Blocker,
    Issue,
    Nit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub path: String,
    pub line: u32,
    pub start_line: Option<u32>,
    pub side: Side,
    pub inline: bool,
    pub severity: Severity,
    pub kind: Kind,
    pub title: String,
    pub point: String,
    pub evidence: Option<String>,
    pub fix_kind: FixKind,
    pub fix: Option<String>,
    pub line_count: u32,
    pub fingerprint: String,
    pub confidence: f64,
}

/// One inline comment as the draft stores it and the post sends it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub path: String,
    pub line: u32,
    pub start_line: Option<u32>,
    pub side: Side,
    pub severity: Severity,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub fingerprint: String,
    #[serde(default)]
    pub confidence: f64,
}

pub struct Draft {
    pub body: String,
    pub comments: Vec<Comment>,
    pub coverage: String,
}

const MAX_SUGGESTION_LINES: usize = 6;

/// Review text in the house register: no dashes the style rules out, no
/// self-description, no raw HTML the layout did not put there.
pub fn clean(text: &str) -> String {
    let replaced = text
        .replace(" \u{2014} ", ", ")
        .replace('\u{2014}', ", ")
        .replace('\u{2013}', "-")
        .replace(['\u{201c}', '\u{201d}'], "\"")
        .replace(['\u{2018}', '\u{2019}'], "'")
        .replace("<details", "&lt;details")
        .replace("</details", "&lt;/details");
    let sentences: Vec<&str> = replaced.split_inclusive(['.', '?', '!']).collect();
    let kept: String = sentences.into_iter().filter(|s| !self_described(s)).collect();
    kept.trim().to_owned()
}

fn self_described(sentence: &str) -> bool {
    let lower = format!(" {} ", sentence.to_ascii_lowercase());
    [" i am ", " i'm ", " i think ", " i believe "].iter().any(|p| lower.contains(p))
}

fn fence(text: &str) -> &'static str {
    if text.contains("```") {
        "````"
    } else {
        "```"
    }
}

fn comment_body(f: &Finding) -> String {
    let mut body = clean(&f.point);
    if let Some(evidence) = f.evidence.as_deref().map(clean).filter(|e| !e.is_empty()) {
        body.push_str(&format!("\n\n<details><summary>Why</summary>\n\n{evidence}\n\n</details>"));
    }
    let fix = f.fix.as_deref().map(|s| s.trim_end_matches('\n')).filter(|s| !s.trim().is_empty());
    match (f.fix_kind, fix) {
        (FixKind::Suggestion, Some(fix)) if f.inline && f.side == Side::Right && fix.lines().count() <= MAX_SUGGESTION_LINES => {
            let mark = fence(fix);
            body.push_str(&format!("\n\n{mark}suggestion\n{fix}\n{mark}"));
        }
        (FixKind::Suggestion | FixKind::Diff, Some(fix)) => {
            let mark = fence(fix);
            let lang = if f.fix_kind == FixKind::Diff { "diff" } else { "" };
            body.push_str(&format!("\n\n<details><summary>Suggested change</summary>\n\n{mark}{lang}\n{fix}\n{mark}\n\n</details>"));
        }
        _ => {}
    }
    body
}

fn location(f: &Finding) -> String {
    match f.start_line {
        Some(start) if start != f.line => format!("`{}:{start}-{}`", f.path, f.line),
        _ => format!("`{}:{}`", f.path, f.line),
    }
}

/// Body sections the program adds after the points.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extras {
    pub also_noticed: Vec<String>,
    pub earlier: Vec<String>,
    pub limitations: Vec<String>,
}

pub fn assemble(lead: &str, findings: &[Finding], notes: &[String], not_reviewed: &[(String, String)], files_read: u64, extras: &Extras) -> Draft {
    let mut body = String::new();
    let lead = clean(lead);
    if findings.is_empty() {
        if !extras.limitations.is_empty() || !not_reviewed.is_empty() || files_read == 0 {
            body.push_str("Coverage was incomplete. No inline findings were confirmed.");
        } else if !extras.also_noticed.is_empty() || !notes.is_empty() {
            body.push_str("No inline findings. See the notes below.");
        } else {
            body.push_str(&format!("Read the changes in {files_read} file{}; nothing to raise.", if files_read == 1 { "" } else { "s" }));
        }
    } else if !lead.is_empty() {
        body.push_str(&lead);
    }
    let blockers: Vec<&Finding> = findings.iter().filter(|f| f.severity == Severity::Blocker).collect();
    if !blockers.is_empty() {
        let titles: Vec<String> = blockers.iter().map(|f| clean(&f.title)).collect();
        body.push_str(&format!(
            "\n\n{} need{} a change before this merges: {}. Based on source review only. No code was executed.",
            if blockers.len() == 1 { "One point" } else { "These points" },
            if blockers.len() == 1 { "s" } else { "" },
            titles.join("; ")
        ));
    }
    let inline: Vec<&Finding> = findings.iter().filter(|f| f.inline).collect();
    if !inline.is_empty() {
        body.push_str("\n\n");
        for f in &inline {
            body.push_str(&format!("- {} {}\n", location(f), clean(&f.title)));
        }
    }
    for f in findings.iter().filter(|f| !f.inline) {
        body.push_str(&format!("\n\n**{}** ({})\n\n{}", clean(&f.title), location(f), comment_body(f)));
    }
    if !extras.earlier.is_empty() {
        body.push_str("\n\nEarlier points:\n\n");
        for line in &extras.earlier {
            body.push_str(&format!("- {}\n", clean(line)));
        }
    }
    if !extras.also_noticed.is_empty() {
        body.push_str("\n\n<details><summary>Also noticed</summary>\n\n");
        for line in &extras.also_noticed {
            body.push_str(&format!("- {}\n", clean(line)));
        }
        body.push_str("\n</details>");
    }
    let notes: Vec<String> = notes.iter().map(|n| clean(n)).filter(|n| !n.is_empty()).take(3).collect();
    if !notes.is_empty() {
        body.push_str("\n\n<details><summary>Already there before this change</summary>\n\n");
        for note in notes {
            body.push_str(&format!("- {note}\n"));
        }
        body.push_str("\n</details>");
    }
    let mut coverage = String::new();
    for line in &extras.limitations {
        coverage.push_str(&format!("- {}\n", clean(line)));
    }
    if !not_reviewed.is_empty() || !coverage.is_empty() {
        for (path, why) in not_reviewed.iter().take(30) {
            coverage.push_str(&format!("- `{path}`: {why}\n"));
        }
        if not_reviewed.len() > 30 {
            coverage.push_str(&format!("- and {} more\n", not_reviewed.len() - 30));
        }
        body.push_str(&format!("\n\n<details><summary>Not reviewed</summary>\n\n{coverage}\n</details>"));
    }
    let comments = inline
        .iter()
        .map(|f| Comment {
            path: f.path.clone(),
            line: f.line,
            start_line: f.start_line.filter(|s| *s != f.line),
            side: f.side,
            severity: f.severity,
            title: clean(&f.title),
            body: comment_body(f),
            fingerprint: f.fingerprint.clone(),
            confidence: f.confidence,
        })
        .collect();
    Draft { body: body.trim().to_owned(), comments, coverage }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(inline: bool, severity: Severity) -> Finding {
        Finding {
            path: "src/a.rs".into(),
            line: 12,
            start_line: None,
            side: Side::Right,
            inline,
            severity,
            kind: Kind::Bug,
            title: "Off by one".into(),
            point: "Shouldn't this be `<=` \u{2014} the last item is skipped?".into(),
            evidence: Some("`src/a.rs:12` stops at `len - 1`.".into()),
            fix_kind: FixKind::Suggestion,
            fix: Some("    for i in 0..=n {".into()),
            line_count: 1,
            fingerprint: "f".into(),
            confidence: 0.9,
        }
    }

    #[test]
    fn dashes_and_self_description_never_reach_the_review() {
        assert_eq!(clean("Fine \u{2014} mostly. I think so. Ok."), "Fine, mostly. Ok.");
    }

    #[test]
    fn partial_coverage_and_observations_are_not_clean_reviews() {
        let partial = Extras { limitations: vec!["verification skipped".into()], ..Extras::default() };
        let body = assemble("", &[], &[], &[], 3, &partial).body;
        assert!(body.contains("Coverage was incomplete"));
        assert!(!body.contains("nothing to raise"));
        let observation = Extras { also_noticed: vec!["A rare edge case".into()], ..Extras::default() };
        let body = assemble("", &[], &[], &[], 3, &observation).body;
        assert!(body.contains("A rare edge case"));
        assert!(!body.contains("nothing to raise"));
    }

    #[test]
    fn layout_is_the_programs() {
        let draft = assemble("Clear split of the parser.", &[finding(true, Severity::Blocker), finding(false, Severity::Issue)], &[], &[("big.bin".into(), "binary".into())], 3, &Extras::default());
        assert!(draft.body.starts_with("Clear split of the parser."));
        assert!(draft.body.contains("One point needs a change before this merges: Off by one."));
        assert!(draft.body.contains("- `src/a.rs:12` Off by one"));
        assert!(draft.body.contains("<summary>Not reviewed</summary>"));
        assert_eq!(draft.comments.len(), 1);
        assert!(draft.comments[0].body.contains("```suggestion\n    for i in 0..=n {\n```"));
        assert!(!draft.comments[0].body.contains('\u{2014}'));
        let empty = assemble("", &[], &[], &[], 1, &Extras::default());
        assert_eq!(empty.body, "Read the changes in 1 file; nothing to raise.");
    }
}
