//! Unified-diff hunks of one file, as GitHub's `patch` field gives them.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// `+`, `-` or ` `.
    pub kind: char,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<Line>,
}

fn range_start(spec: &str) -> Option<u32> {
    spec.split(',').next()?.parse().ok()
}

pub fn parse_patch(patch: &str) -> Vec<Hunk> {
    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut old, mut new) = (0u32, 0u32);
    for raw in patch.lines() {
        if let Some(rest) = raw.strip_prefix("@@ ") {
            let mut parts = rest.split_whitespace();
            let o = parts.next().and_then(|p| p.strip_prefix('-')).and_then(range_start);
            let n = parts.next().and_then(|p| p.strip_prefix('+')).and_then(range_start);
            if let (Some(o), Some(n)) = (o, n) {
                old = o;
                new = n;
                hunks.push(Hunk { header: raw.to_owned(), lines: Vec::new() });
            }
            continue;
        }
        let Some(hunk) = hunks.last_mut() else { continue };
        if raw.starts_with('\\') {
            continue;
        }
        let (kind, text) = match raw.chars().next() {
            Some('+') => ('+', &raw[1..]),
            Some('-') => ('-', &raw[1..]),
            Some(' ') => (' ', &raw[1..]),
            None => (' ', ""),
            _ => (' ', raw),
        };
        let line = match kind {
            '+' => {
                new += 1;
                Line { kind, old: None, new: Some(new - 1), text: text.to_owned() }
            }
            '-' => {
                old += 1;
                Line { kind, old: Some(old - 1), new: None, text: text.to_owned() }
            }
            _ => {
                old += 1;
                new += 1;
                Line { kind, old: Some(old - 1), new: Some(new - 1), text: text.to_owned() }
            }
        };
        hunk.lines.push(line);
    }
    hunks
}

/// The diff with both line numbers on every line, so an anchor can be read
/// off it: `  old   new  ±text`.
pub fn render(hunks: &[Hunk]) -> String {
    let mut out = String::new();
    let num = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
    for hunk in hunks {
        out.push_str(&hunk.header);
        out.push('\n');
        for line in &hunk.lines {
            out.push_str(&format!("{:>6} {:>6} {}{}\n", num(line.old), num(line.new), line.kind, line.text));
        }
    }
    out
}

/// A file's lines `from..=to` (1-based), each with its number.
pub fn numbered(content: &str, from: u32, to: u32) -> String {
    let mut out = String::new();
    for (i, line) in content.lines().enumerate() {
        let n = i as u32 + 1;
        if n >= from && n <= to {
            out.push_str(&format!("{n:>6}  {line}\n"));
        }
    }
    out
}

pub fn changed_count(hunks: &[Hunk]) -> usize {
    hunks.iter().flat_map(|h| &h.lines).filter(|l| l.kind != ' ').count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_follow_the_hunk_header() {
        let hunks = parse_patch("@@ -10,3 +10,4 @@ fn a()\n keep\n-old\n+new\n+more\n ctx\n\\ No newline at end of file");
        assert_eq!(hunks.len(), 1);
        let lines = &hunks[0].lines;
        assert_eq!(lines[0], Line { kind: ' ', old: Some(10), new: Some(10), text: "keep".into() });
        assert_eq!(lines[1], Line { kind: '-', old: Some(11), new: None, text: "old".into() });
        assert_eq!(lines[2], Line { kind: '+', old: None, new: Some(11), text: "new".into() });
        assert_eq!(lines[3].new, Some(12));
        assert_eq!(lines[4], Line { kind: ' ', old: Some(12), new: Some(13), text: "ctx".into() });
        assert_eq!(changed_count(&hunks), 3);
        assert!(render(&hunks).contains("    11        -old"));
    }
}
