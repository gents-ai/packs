//! Which changed files are read, in which slices, and what is left out. The
//! program decides scope: a file it skips is reported as not reviewed, with
//! the reason, never read in part without saying so.
use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::diff::{self, Hunk};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub previous: Option<String>,
    pub status: String,
    /// GitHub's unified patch; None for a binary file or one too large to show.
    pub patch: Option<String>,
}

impl ChangedFile {
    pub fn hunks(&self) -> Vec<Hunk> {
        self.patch.as_deref().map(diff::parse_patch).unwrap_or_default()
    }
    pub fn changed(&self) -> usize {
        diff::changed_count(&self.hunks())
    }
    fn added_text(&self) -> String {
        let mut out = String::new();
        for hunk in self.hunks() {
            for line in hunk.lines.iter().filter(|l| l.kind == '+') {
                out.push_str(&line.text);
                out.push('\n');
            }
        }
        out.truncate(out.len().min(200_000));
        out
    }
}

/// GitHub's `files` entries (pulls or compare).
pub fn parse_files(value: &Value) -> Vec<ChangedFile> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some(ChangedFile {
                path: item.get("filename")?.as_str()?.to_owned(),
                previous: item.get("previous_filename").and_then(Value::as_str).map(str::to_owned),
                status: item.get("status").and_then(Value::as_str).unwrap_or("modified").to_owned(),
                patch: item.get("patch").and_then(Value::as_str).map(str::to_owned),
            })
        })
        .collect()
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern")
}

pub fn test_path(path: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| re(r"(?i)(^|/)(tests?|__tests__|e2e|spec|test_support)/|(_tests?|\.test|\.spec|_spec)\.\w+$|(^|/)(test_[^/]+|tests\.\w+)$")).is_match(path)
}

pub fn doc_path(path: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| re(r"(?i)\.(md|mdx|txt|rst)$|(^|/)docs?/")).is_match(path)
}

struct Risk {
    name: &'static str,
    weight: f64,
    path: Regex,
    text: Regex,
}

fn risks() -> &'static [Risk] {
    static R: OnceLock<Vec<Risk>> = OnceLock::new();
    R.get_or_init(|| {
        vec![
            Risk {
                name: "authorization",
                weight: 8.0,
                path: re(r"(?i)acp|auth|permission|polic|access|token|crypto|sign|secret|identity|capabilit|kms|encrypt|cipher|ecies|hkdf|hmac|nonce"),
                text: re(r"(?i)\b(authoriz|authenticat|permission|polic(y|ies)|acp|allow|deny|forbid|signature|verify_|is_owner|can_[a-z]+|encrypt|decrypt|cipher|nonce|hmac|hkdf|zeroiz|encapsulat|decapsulat)\w*"),
            },
            Risk {
                name: "failure paths",
                weight: 4.0,
                path: re(r"(?i)error|recover|retry|fallback|migrat"),
                text: re(r"\b(unwrap\(|expect\(|panic!|catch\b|except\b|rollback|retry|timeout|Err\(|unreachable!)|\.ok\(\)"),
            },
            Risk {
                name: "concurrency",
                weight: 3.0,
                path: re(r"(?i)lock|sync|concurren|queue|worker|sched"),
                text: re(r"(?i)\b(Mutex|RwLock|spawn|atomic|channel|thread|race|goroutine)\b|\block\(|select!"),
            },
            Risk {
                name: "proofs and models",
                weight: 3.0,
                path: re(r"(?i)\.(tla|lean|cfg)$|(^|/)(proofs?|models?|specs?)/"),
                text: re(r"\b(theorem|lemma|invariant|INVARIANT|SPECIFICATION)\b"),
            },
        ]
    })
}

const NESTED_ROOTS: &[&str] = &["crates", "packages", "apps", "bin", "services", "libs", "cmd", "internal", "pkg"];

fn group_of(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.len() {
        1 => "(root)".into(),
        n if NESTED_ROOTS.contains(&parts[0]) && n > 2 => format!("{}/{}", parts[0], parts[1]),
        _ => parts[0].into(),
    }
}

fn stem(path: &str) -> String {
    static SUFFIX: OnceLock<Regex> = OnceLock::new();
    static PREFIX: OnceLock<Regex> = OnceLock::new();
    let name = path.rsplit('/').next().unwrap_or(path);
    let name = name.rsplit_once('.').map_or(name, |(a, _)| a);
    let name = SUFFIX.get_or_init(|| re(r"(?i)(_test|\.test|\.spec|_spec|_tests)$")).replace(name, "");
    PREFIX.get_or_init(|| re(r"(?i)^test_")).replace(&name, "").to_lowercase()
}

/// Sources in path order, each followed by the tests that share its stem.
fn tests_beside_sources(mut files: Vec<ChangedFile>) -> Vec<ChangedFile> {
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let (tests, sources): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| test_path(&f.path));
    let mut attached: BTreeMap<usize, Vec<ChangedFile>> = BTreeMap::new();
    let mut loose = Vec::new();
    for test in tests {
        match sources.iter().position(|s| stem(&s.path) == stem(&test.path)) {
            Some(i) => attached.entry(i).or_default().push(test),
            None => loose.push(test),
        }
    }
    let mut out = Vec::new();
    for (i, source) in sources.into_iter().enumerate() {
        out.push(source);
        out.extend(attached.remove(&i).unwrap_or_default());
    }
    out.extend(loose);
    out
}

pub fn risk_of(files: &[ChangedFile]) -> (f64, Vec<String>) {
    let code: Vec<&ChangedFile> = files.iter().filter(|f| !doc_path(&f.path)).collect();
    let mut score = 0.0;
    let mut reasons = Vec::new();
    for risk in risks() {
        let named = code.iter().any(|f| risk.path.is_match(&f.path));
        let lines = if named { 0 } else { code.iter().map(|f| f.added_text().lines().filter(|l| risk.text.is_match(l)).count()).sum() };
        let share = if named { 1.0 } else { (lines as f64 / 8.0).min(1.0) };
        score += risk.weight * share;
        if named || lines >= 3 {
            reasons.push(risk.name.to_owned());
        }
    }
    if code.is_empty() {
        score -= 4.0;
    } else if code.iter().all(|f| test_path(&f.path)) {
        score -= 2.0;
    }
    ((score * 100.0).round() / 100.0, reasons)
}

/// A glob as the settings write it: `*` within a segment, `**` across them.
pub fn glob_matches(glob: &str, path: &str) -> bool {
    let mut out = String::from("^");
    let chars: Vec<char> = glob.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' if chars.get(i + 1) == Some(&'*') => {
                if chars.get(i + 2) == Some(&'/') {
                    out.push_str("(?:.*/)?");
                    i += 2;
                } else {
                    out.push_str(".*");
                    i += 1;
                }
            }
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            c => out.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    out.push('$');
    let subject = if glob.contains('/') { path } else { path.rsplit('/').next().unwrap_or(path) };
    Regex::new(&out).is_ok_and(|r| r.is_match(subject))
}

const DATA_FILE: &[&str] = &[".json", ".jsonl", ".ndjson", ".txt", ".csv", ".tsv", ".svg", ".map", ".xml", ".vocab", ".model", ".ipynb", ".pbtxt"];
const BINARY_EXT: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".pdf", ".zip", ".gz", ".tar", ".woff", ".woff2", ".ttf", ".otf", ".mp4",
    ".mov", ".wasm", ".afb", ".bin", ".so", ".dylib", ".dll", ".exe", ".jar",
];
pub const MACHINE_LINE_CHARS: usize = 20_000;

pub fn skip_reason(file: &ChangedFile, globs: &[String]) -> Option<String> {
    let lower = file.path.to_ascii_lowercase();
    if BINARY_EXT.iter().any(|e| lower.ends_with(e)) {
        return Some("binary".into());
    }
    if let Some(glob) = globs.iter().find(|g| glob_matches(g, &file.path)) {
        return Some(format!("generated or vendored ({glob})"));
    }
    let Some(patch) = &file.patch else {
        return Some(if file.status == "renamed" { "pure rename".into() } else { "GitHub shows no text diff for it (binary or too large)".into() });
    };
    if file.hunks().is_empty() {
        return Some(if file.status == "renamed" { "pure rename".into() } else { "no text changes".into() });
    }
    if DATA_FILE.iter().any(|e| lower.ends_with(e)) {
        let longest = patch.lines().filter(|l| l.starts_with('+') || l.starts_with('-')).map(str::len).max().unwrap_or(0);
        if longest > MACHINE_LINE_CHARS {
            return Some(format!("machine-written data (a line of {longest} characters)"));
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Slice {
    pub name: String,
    pub paths: Vec<String>,
    pub changed: usize,
    pub risk: f64,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub slices: Vec<Slice>,
    pub beyond: Vec<Slice>,
    pub skipped: Vec<(String, String)>,
    pub changed: usize,
    pub too_large: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub above: usize,
    pub max_changed: usize,
    pub max_files: usize,
    pub max_slices: usize,
    pub too_large: usize,
}

fn merge_small(slices: Vec<Slice>, max_changed: usize, max_files: usize) -> Vec<Slice> {
    let small = max_changed / 4;
    let mut out: Vec<(Slice, Vec<String>)> = Vec::new();
    let mut bin: Option<usize> = None;
    for slice in slices {
        if slice.changed >= small {
            out.push((slice, Vec::new()));
            continue;
        }
        if let Some(i) = bin {
            let (b, parts) = &mut out[i];
            if b.changed + slice.changed <= max_changed / 2 && b.paths.len() + slice.paths.len() <= max_files {
                parts.push(slice.name.clone());
                b.paths.extend(slice.paths);
                b.changed += slice.changed;
                for r in slice.reasons {
                    if !b.reasons.contains(&r) {
                        b.reasons.push(r);
                    }
                }
                b.risk = b.risk.max(slice.risk);
                continue;
            }
        }
        let name = slice.name.clone();
        out.push((slice, vec![name]));
        bin = Some(out.len() - 1);
    }
    out.into_iter()
        .map(|(mut s, parts)| {
            if parts.len() > 1 {
                s.name = if parts.len() > 3 { format!("{} + {} more", parts[..3].join(" + "), parts.len() - 3) } else { parts.join(" + ") };
            }
            s
        })
        .collect()
}

pub fn plan(files: &[ChangedFile], globs: &[String], limits: Limits) -> Plan {
    let mut skipped = Vec::new();
    let mut kept = Vec::new();
    for file in files {
        match skip_reason(file, globs) {
            Some(reason) => skipped.push((file.path.clone(), reason)),
            None => kept.push(file.clone()),
        }
    }
    let total: usize = kept.iter().map(ChangedFile::changed).sum();
    let sliced = total > limits.above;
    let (max_changed, max_files, max_slices) = if sliced { (limits.max_changed, limits.max_files, limits.max_slices) } else { (usize::MAX, usize::MAX, 1) };
    let mut groups: BTreeMap<String, Vec<ChangedFile>> = BTreeMap::new();
    for file in kept {
        let key = if sliced { group_of(&file.path) } else { "the whole change".into() };
        groups.entry(key).or_default().push(file);
    }
    let mut slices = Vec::new();
    for (group, members) in groups {
        let mut chunks: Vec<Vec<ChangedFile>> = vec![Vec::new()];
        let mut size = 0;
        for file in tests_beside_sources(members) {
            let lines = file.changed();
            let last = chunks.last().expect("a chunk");
            let attached = test_path(&file.path) && last.iter().any(|o| stem(&o.path) == stem(&file.path));
            let full = size + lines > max_changed || last.len() >= max_files;
            if size > 0 && full && !attached {
                chunks.push(Vec::new());
                size = 0;
            }
            chunks.last_mut().expect("a chunk").push(file);
            size += lines;
        }
        let count = chunks.len();
        for (i, chunk) in chunks.into_iter().enumerate() {
            let (risk, reasons) = risk_of(&chunk);
            slices.push(Slice {
                name: if count > 1 { format!("{group} ({}/{count})", i + 1) } else { group.clone() },
                paths: chunk.iter().map(|f| f.path.clone()).collect(),
                changed: chunk.iter().map(ChangedFile::changed).sum(),
                risk,
                reasons,
            });
        }
    }
    slices.sort_by(|a, b| b.risk.partial_cmp(&a.risk).unwrap_or(std::cmp::Ordering::Equal).then(b.changed.cmp(&a.changed)).then(a.name.cmp(&b.name)));
    let changed = slices.iter().map(|s| s.changed).sum();
    let mut packed = if sliced { merge_small(slices, max_changed, max_files) } else { slices };
    let beyond = if packed.len() > max_slices { packed.split_off(max_slices) } else { Vec::new() };
    Plan { slices: packed, beyond, skipped, changed, too_large: total > limits.too_large }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, added: usize) -> ChangedFile {
        let body: String = (0..added).map(|i| format!("+line {i}\n")).collect();
        ChangedFile { path: path.into(), previous: None, status: "modified".into(), patch: Some(format!("@@ -1,0 +1,{added} @@\n{body}")) }
    }

    const LIMITS: Limits = Limits { above: 400, max_changed: 600, max_files: 12, max_slices: 4, too_large: 60_000 };

    #[test]
    fn generated_binary_and_renamed_files_are_reported_not_read() {
        let globs = vec!["Cargo.lock".to_owned(), "vendor/**".to_owned()];
        let rename = ChangedFile { path: "b.rs".into(), previous: Some("a.rs".into()), status: "renamed".into(), patch: None };
        let files = vec![file("src/a.rs", 3), file("Cargo.lock", 3), file("vendor/x/y.rs", 3), file("logo.png", 1), rename];
        let plan = plan(&files, &globs, LIMITS);
        assert_eq!(plan.slices.len(), 1);
        assert_eq!(plan.slices[0].paths, ["src/a.rs"]);
        let reasons: Vec<&str> = plan.skipped.iter().map(|(_, r)| r.as_str()).collect();
        assert_eq!(reasons, ["generated or vendored (Cargo.lock)", "generated or vendored (vendor/**)", "binary", "pure rename"]);
    }

    #[test]
    fn large_changes_slice_by_area_riskiest_first_with_tests_beside_sources() {
        let files = vec![file("crates/net/src/peer.rs", 300), file("crates/acp/src/policy.rs", 300), file("crates/acp/tests/policy_test.rs", 50), file("docs/x.md", 10)];
        let plan = plan(&files, &[], LIMITS);
        assert_eq!(plan.slices[0].name, "crates/acp");
        assert_eq!(plan.slices[0].paths, ["crates/acp/src/policy.rs", "crates/acp/tests/policy_test.rs"]);
        assert!(plan.slices[0].reasons.contains(&"authorization".to_owned()));
        assert!(plan.slices[0].risk >= 8.0);
        assert_eq!(plan.changed, 660);
    }

    #[test]
    fn slices_beyond_the_limit_are_listed_not_dropped() {
        let files: Vec<ChangedFile> = (0..6).map(|i| file(&format!("area{i}/f.rs"), 200)).collect();
        let plan = plan(&files, &[], LIMITS);
        assert_eq!(plan.slices.len() + plan.beyond.len(), 6);
        assert_eq!(plan.beyond.len(), 2);
    }

    #[test]
    fn globs() {
        assert!(glob_matches("*.lock", "deep/dir/yarn.lock"));
        assert!(glob_matches("**/vendor/**", "a/vendor/b/c.rs"));
        assert!(glob_matches("vendor/**", "vendor/x.rs"));
        assert!(!glob_matches("vendor/**", "src/vendor.rs"));
        assert!(test_path("crates/a/tests/x.rs") && test_path("src/a_test.go") && !test_path("src/attest.rs"));
    }
}
