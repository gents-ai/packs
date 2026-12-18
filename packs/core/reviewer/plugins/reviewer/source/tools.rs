//! The read-only tools a reading stage may ask for: `read_file`, `search`,
//! `list_dir` and `diff_for`. The program carries them out against the
//! pull request's head commit through GitHub's read API; the answer only
//! names paths and patterns. Paths are confined to the repository (no
//! absolute path, no `..`, no backslash), the repository and the commit are
//! fixed by the program, and only GET requests are built here.
use std::collections::{BTreeMap, BTreeSet};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::answers::{Range, ToolCall};
use crate::{diff, wire};

pub const MAX_CALLS_PER_TURN: usize = 12;
const MAX_CACHED_FILE: usize = 400_000;
const MAX_CACHE: usize = 4_000_000;
const SEARCH_FILES: usize = 8;
const SEARCH_HITS: usize = 40;

pub fn confined(path: &str) -> Result<String, String> {
    let path = path.trim().trim_start_matches("./").trim_end_matches('/');
    if path.is_empty() {
        return Ok(String::new());
    }
    if path.starts_with('/') || path.contains('\\') || path.contains('\0') || path.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
        return Err(format!("{path:?} is not a path inside the repository"));
    }
    if path == ".git" || path.starts_with(".git/") {
        return Err("the .git directory is not readable".into());
    }
    Ok(path.to_owned())
}

/// What the tools know at the head: file texts read so far, the diff, and
/// the tree listing once fetched.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Workspace {
    pub repo: String,
    pub head: String,
    pub files: BTreeMap<String, Option<String>>,
    pub patches: BTreeMap<String, String>,
    pub tree: Option<Vec<String>>,
    pub tree_truncated: bool,
    /// Every path the reader opened with `read_file`, in order.
    pub opened: Vec<String>,
    /// Only complete lines delivered by read_file count as evidence.
    #[serde(default)]
    pub reads: Vec<Range>,
    pub search_limited: bool,
    /// The working tree of a local change: reads come from this folder,
    /// which the host bound read-only, and never from GitHub.
    #[serde(default)]
    pub local_root: Option<String>,
}

impl Workspace {
    pub fn new(repo: &str, head: &str, patches: BTreeMap<String, String>) -> Self {
        Self { repo: repo.into(), head: head.into(), patches, ..Self::default() }
    }

    pub fn read_covers(&self, cited: &Range) -> bool {
        let mut spans: Vec<_> = self.reads.iter().filter(|r| r.path == cited.path).collect();
        spans.sort_unstable_by_key(|r| r.start_line);
        let mut next = cited.start_line;
        for span in spans {
            if span.start_line > next {
                return false;
            }
            if span.end_line >= cited.end_line {
                return true;
            }
            next = next.max(span.end_line + 1);
        }
        false
    }

    pub fn text(&self, path: &str) -> Option<&str> {
        self.files.get(path).and_then(|t| t.as_deref())
    }

    pub fn keep(&mut self, path: &str, text: Option<String>) {
        let text = text.filter(|t| t.len() <= MAX_CACHED_FILE);
        self.files.insert(path.to_owned(), text);
        let mut size: usize = self.files.values().flatten().map(String::len).sum();
        while size > MAX_CACHE {
            let Some(oldest) = self.files.iter().find(|(p, t)| t.is_some() && !self.patches.contains_key(*p)).map(|(p, _)| p.clone()) else { break };
            size -= self.files.get(&oldest).and_then(|t| t.as_ref()).map_or(0, String::len);
            self.files.insert(oldest, None);
        }
    }
}

/// One tool call in flight.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pending {
    pub call: ToolCall,
    /// Set when the call is refused or answered without GitHub.
    pub result: Option<String>,
    /// Paths a search still needs fetched.
    pub fetch: Vec<String>,
}

fn search_terms(pattern: &str) -> Option<String> {
    let mut best = String::new();
    let mut word = String::new();
    let mut escaped = false;
    for c in pattern.chars().chain(std::iter::once(' ')) {
        if escaped {
            escaped = false;
            if word.len() > best.len() {
                best = word.clone();
            }
            word.clear();
            continue;
        }
        if c == '\\' {
            escaped = true;
            continue;
        }
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            if word.len() > best.len() {
                best = word.clone();
            }
            word.clear();
        }
    }
    (best.len() >= 3).then_some(best)
}

fn read_request(id: &str, ws: &Workspace, path: &str, token: &str) -> Value {
    wire::github_raw(id, &ws.repo, path, &ws.head, token)
}

/// The GitHub requests the first phase of a turn needs.
pub fn first_phase(ws: &mut Workspace, calls: Vec<ToolCall>, token: &str) -> (Vec<Pending>, Vec<Value>) {
    if let Some(root) = ws.local_root.clone() {
        return (local_phase(ws, &root, calls), Vec::new());
    }
    let mut pending = Vec::new();
    let mut requests = Vec::new();
    let mut need_tree = false;
    for (i, call) in calls.into_iter().take(MAX_CALLS_PER_TURN).enumerate() {
        let mut p = Pending { call: call.clone(), result: None, fetch: Vec::new() };
        match &call {
            ToolCall::ReadFile { path, .. } => match confined(path) {
                Err(e) => p.result = Some(e),
                Ok(path) if ws.files.get(&path).is_some_and(Option::is_some) => {}
                Ok(path) => requests.push(read_request(&format!("t{i}"), ws, &path, token)),
            },
            ToolCall::ListDir { path } => match confined(path) {
                Err(e) => p.result = Some(e),
                Ok(_) => need_tree |= ws.tree.is_none(),
            },
            ToolCall::DiffFor { path } => p.result = Some(match confined(path) {
                Err(e) => e,
                Ok(path) => match ws.patches.get(&path) {
                    Some(patch) => format!("diff of {path} in this pull request (old and new line numbers):\n{}", diff::render(&diff::parse_patch(patch))),
                    None => format!("{path} is not changed by this pull request"),
                },
            }),
            ToolCall::Search { pattern, path_prefix } => {
                if let Err(e) = Regex::new(pattern) {
                    p.result = Some(format!("the pattern is not a valid regular expression: {e}"));
                } else if let Some(Err(e)) = path_prefix.as_deref().map(confined) {
                    p.result = Some(e);
                } else if let Some(term) = search_terms(pattern).filter(|_| !ws.search_limited) {
                    let q = format!("{term} repo:{}", ws.repo);
                    requests.push(wire::github_get(&format!("t{i}"), &format!("/search/code?per_page=30&q={}", wire::encode_component(&q)), token));
                    need_tree |= ws.tree.is_none();
                }
            }
        }
        pending.push(p);
    }
    if need_tree {
        requests.push(wire::github_get("tree", &format!("/repos/{}/git/trees/{}?recursive=1", ws.repo, ws.head), token));
    }
    (pending, requests)
}

const LOCAL_WALK: usize = 20_000;
const LOCAL_SEARCH_FILES: usize = 5_000;

/// The same tools over a local working tree, answered at once.
fn local_phase(ws: &mut Workspace, root: &str, calls: Vec<ToolCall>) -> Vec<Pending> {
    let rules = crate::local::ignore_rules(&crate::local::read_text(root, ".gitignore").unwrap_or_default());
    calls
        .into_iter()
        .take(MAX_CALLS_PER_TURN)
        .map(|call| {
            let mut p = Pending { call: call.clone(), result: None, fetch: Vec::new() };
            match &call {
                ToolCall::ReadFile { path, .. } => match confined(path) {
                    Err(e) => p.result = Some(e),
                    Ok(path) if ws.files.get(&path).is_some_and(Option::is_some) => {}
                    Ok(path) => match crate::local::read_text(root, &path) {
                        Some(text) => ws.keep(&path, Some(text)),
                        None => p.result = Some(format!("{path} does not exist in the working tree, or is binary, a link or too large")),
                    },
                },
                ToolCall::ListDir { path } => {
                    p.result = Some(match confined(path) {
                        Err(e) => e,
                        Ok(dir) => {
                            let (files, _) = crate::local::walk(root, &dir, &rules, LOCAL_WALK);
                            let saved = ws.tree.replace(files);
                            let listed = list_dir(ws, &dir);
                            ws.tree = saved;
                            listed
                        }
                    })
                }
                ToolCall::DiffFor { path } => p.result = Some(match confined(path) {
                    Err(e) => e,
                    Ok(path) => match ws.patches.get(&path) {
                        Some(patch) => format!("diff of {path} in this change (old and new line numbers):\n{}", diff::render(&diff::parse_patch(patch))),
                        None => format!("{path} is not changed by this change"),
                    },
                }),
                ToolCall::Search { pattern, path_prefix } => {
                    p.result = Some(match (Regex::new(pattern), path_prefix.as_deref().map(confined).transpose()) {
                        (Err(e), _) => format!("the pattern is not a valid regular expression: {e}"),
                        (_, Err(e)) => e,
                        (Ok(re), Ok(prefix)) => {
                            let (hits, searched) = crate::local::grep(root, &prefix.unwrap_or_default(), &re, LOCAL_SEARCH_FILES, SEARCH_HITS);
                            let mut out = format!("searched {searched} files of the working tree\n");
                            for (path, line, text) in &hits {
                                out.push_str(&format!("{path}:{line}: {text}\n"));
                            }
                            if hits.is_empty() {
                                out.push_str("no matches");
                            }
                            out
                        }
                    })
                }
            }
            p
        })
        .collect()
}

/// Takes the first phase's answers into the workspace; returns the file
/// reads searches still need.
pub fn second_phase(ws: &mut Workspace, pending: &mut [Pending], input: &Value, token: &str) -> (Vec<Value>, Vec<(String, String)>) {
    if ws.tree.is_none() {
        if let Ok(answer) = wire::http(input, "tree") {
            if let Some(tree) = answer.json().filter(|_| answer.ok()) {
                ws.tree_truncated = tree["truncated"].as_bool().unwrap_or(false);
                ws.tree = Some(
                    tree["tree"].as_array().into_iter().flatten().filter(|e| e["type"] == "blob").filter_map(|e| e["path"].as_str().map(str::to_owned)).collect(),
                );
            }
        }
    }
    let mut fetch = BTreeSet::new();
    for (i, p) in pending.iter_mut().enumerate() {
        if p.result.is_some() {
            continue;
        }
        let id = format!("t{i}");
        match &p.call {
            ToolCall::ReadFile { path, .. } => {
                let path = confined(path).unwrap_or_default();
                if ws.files.get(&path).is_some_and(Option::is_some) {
                    continue;
                }
                match wire::http(input, &id) {
                    Ok(a) if a.ok() => ws.keep(&path, Some(a.body)),
                    Ok(a) if a.status == 404 => p.result = Some(format!("{path} does not exist at the head commit")),
                    Ok(a) => p.result = Some(a.refusal()),
                    Err(e) => p.result = Some(e),
                }
            }
            ToolCall::Search { pattern, path_prefix } => {
                let prefix = path_prefix.as_deref().and_then(|p| confined(p).ok()).unwrap_or_default();
                let mut paths: Vec<String> = Vec::new();
                match wire::http(input, &id) {
                    Ok(a) if a.ok() => {
                        let found = a.json().unwrap_or(Value::Null);
                        paths = found["items"].as_array().into_iter().flatten().filter_map(|i| i["path"].as_str().map(str::to_owned)).collect();
                    }
                    Ok(a) if a.status == 403 || a.status == 429 => ws.search_limited = true,
                    _ => {}
                }
                let re = Regex::new(pattern).ok();
                let in_tree = |path: &String| ws.tree.as_ref().is_none_or(|t| t.contains(path));
                p.fetch = paths
                    .into_iter()
                    .filter(|path| path.starts_with(&prefix) && in_tree(path) && !ws.files.contains_key(path))
                    .filter(|_| re.is_some())
                    .take(SEARCH_FILES)
                    .collect();
                fetch.extend(p.fetch.iter().cloned());
            }
            _ => {}
        }
    }
    let names: Vec<(String, String)> = fetch.into_iter().enumerate().map(|(i, path)| (format!("f{i}"), path)).collect();
    (names.iter().map(|(id, path)| read_request(id, ws, path, token)).collect(), names)
}

/// Takes the search fetches in and writes every result.
pub fn results(ws: &mut Workspace, pending: Vec<Pending>, fetched: &[(String, String)], input: &Value, max_bytes: usize) -> String {
    for (id, path) in fetched {
        let text = wire::http(input, id).ok().filter(|a| a.ok()).map(|a| a.body);
        ws.keep(path, text);
    }
    let mut out = String::new();
    for p in pending {
        let (title, body) = match &p.call {
            ToolCall::ReadFile { path, start_line, end_line } => (format!("read_file {path}"), p.result.unwrap_or_else(|| read_file(ws, path, *start_line, *end_line, max_bytes))),
            ToolCall::ListDir { path } => (format!("list_dir {path}"), p.result.unwrap_or_else(|| list_dir(ws, path))),
            ToolCall::DiffFor { path } => (format!("diff_for {path}"), p.result.unwrap_or_default()),
            ToolCall::Search { pattern, path_prefix } => (format!("search {pattern:?}"), p.result.unwrap_or_else(|| search(ws, pattern, path_prefix.as_deref().unwrap_or(""), max_bytes))),
        };
        out.push_str(&format!("### {title}\n{}\n", wire::clip(&body, max_bytes)));
    }
    out
}

fn read_file(ws: &mut Workspace, path: &str, start: Option<u32>, end: Option<u32>, max_bytes: usize) -> String {
    let path = confined(path).unwrap_or_default();
    let Some(text) = ws.text(&path).map(str::to_owned) else {
        return format!("{path} could not be read (too large, binary or missing)");
    };
    let total = text.lines().count() as u32;
    let from = start.unwrap_or(1).max(1);
    let to = end.unwrap_or(total).min(total);
    if from > to {
        return format!("{path} has no such range ({total} lines)");
    }
    let header = format!("{path}, lines {from}-{to} of {total}:\n");
    let body = diff::numbered(&text, from, to);
    // results() clips the header and body together. A partially visible
    // line is not enough to substantiate a reference to that line.
    let visible = max_bytes.saturating_sub(header.len());
    let count = body.bytes().take(visible).filter(|&b| b == b'\n').count() as u32;
    if count > 0 {
        if !ws.opened.contains(&path) {
            ws.opened.push(path.clone());
        }
        ws.reads.push(Range { path, start_line: from, end_line: from + count - 1 });
    }
    format!("{header}{body}")
}

fn list_dir(ws: &Workspace, path: &str) -> String {
    let dir = confined(path).unwrap_or_default();
    let Some(tree) = &ws.tree else { return "the repository listing could not be read".into() };
    let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
    let mut entries = BTreeSet::new();
    for file in tree.iter().filter(|f| f.starts_with(&prefix)) {
        let rest = &file[prefix.len()..];
        entries.insert(match rest.split_once('/') {
            Some((d, _)) => format!("{d}/"),
            None => rest.to_owned(),
        });
    }
    if entries.is_empty() {
        return format!("{dir:?} has no entries at the head commit");
    }
    entries.into_iter().take(400).collect::<Vec<_>>().join("\n")
}

/// Matches in the files read or found so far; the result says which scope
/// was searched, since GitHub's index covers the default branch only.
fn search(ws: &Workspace, pattern: &str, prefix: &str, max_bytes: usize) -> String {
    let Ok(re) = Regex::new(pattern) else { return "invalid pattern".into() };
    let mut hits = Vec::new();
    let mut searched = 0;
    for (path, text) in ws.files.iter().filter(|(p, _)| p.starts_with(prefix)) {
        let Some(text) = text else { continue };
        searched += 1;
        for (i, line) in text.lines().enumerate() {
            if re.is_match(line) {
                hits.push(format!("{path}:{}: {}", i + 1, wire::clip(line.trim(), 200)));
                if hits.len() >= SEARCH_HITS {
                    break;
                }
            }
        }
        if hits.len() >= SEARCH_HITS {
            break;
        }
    }
    let scope = if ws.search_limited {
        format!("GitHub's code search is rate limited right now, so only the {searched} files read so far were searched")
    } else {
        format!("searched the {searched} files read so far and the files GitHub's code index names for this pattern (the index covers the default branch; matches are read at the head commit)")
    };
    let body = if hits.is_empty() { "no matches".to_owned() } else { hits.join("\n") };
    wire::clip(&format!("{scope}:\n{body}"), max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_inside_the_repository() {
        for bad in ["/etc/passwd", "../x", "a/../../b", "a\\b", ".git/config", ".git", "a//b"] {
            assert!(confined(bad).is_err(), "{bad}");
        }
        assert_eq!(confined("./src/a.rs").unwrap(), "src/a.rs");
        assert_eq!(confined("").unwrap(), "");
    }

    #[test]
    fn requests_are_reads_of_the_head_commit_only() {
        let mut ws = Workspace::new("o/r", "abc", BTreeMap::new());
        let calls = vec![
            ToolCall::ReadFile { path: "src/a.rs".into(), start_line: None, end_line: None },
            ToolCall::ReadFile { path: "../../etc".into(), start_line: None, end_line: None },
            ToolCall::Search { pattern: r"fn\s+load_key\(".into(), path_prefix: None },
            ToolCall::ListDir { path: "src".into() },
        ];
        let (pending, requests) = first_phase(&mut ws, calls, "tok");
        assert!(pending[1].result.as_deref().unwrap().contains("not a path inside"));
        for r in &requests {
            assert_eq!(r["method"], "GET");
            assert!(r["url"].as_str().unwrap().starts_with("https://api.github.com/"));
        }
        assert!(requests[0]["url"].as_str().unwrap().ends_with("/repos/o/r/contents/src/a.rs?ref=abc"));
        assert!(requests[1]["url"].as_str().unwrap().contains("q=load_key%20repo%3Ao%2Fr"), "{}", requests[1]["url"]);
        assert!(requests[2]["url"].as_str().unwrap().contains("/git/trees/abc?recursive=1"));
    }

    #[test]
    fn evidence_requires_complete_lines_without_gaps() {
        let mut ws = Workspace::default();
        ws.keep("a.rs", Some("first\nsecond\nthird\n".into()));
        let cite = |start_line, end_line| Range { path: "a.rs".into(), start_line, end_line };
        read_file(&mut ws, "a.rs", Some(9), None, 1000);
        assert!(ws.opened.is_empty());
        let budget = "a.rs, lines 1-3 of 3:\n     1  first\n     2  sec".len();
        read_file(&mut ws, "a.rs", None, None, budget);
        assert!(ws.read_covers(&cite(1, 1)));
        assert!(!ws.read_covers(&cite(2, 2)));
        read_file(&mut ws, "a.rs", Some(3), Some(3), 1000);
        assert!(!ws.read_covers(&cite(1, 3)));
        read_file(&mut ws, "a.rs", Some(2), Some(2), 1000);
        assert!(ws.read_covers(&cite(1, 3)));
        assert!(!ws.read_covers(&cite(1, 4)));
        assert!(!ws.read_covers(&Range { path: "b.rs".into(), ..cite(1, 1) }));
    }

    #[test]
    fn reads_number_lines_and_record_what_was_opened() {
        let mut ws = Workspace::new("o/r", "abc", BTreeMap::new());
        ws.keep("a.rs", Some("one\ntwo\nthree\n".into()));
        let out = read_file(&mut ws, "a.rs", Some(2), None, 1000);
        assert!(out.contains("lines 2-3 of 3") && out.contains("     2  two"));
        assert_eq!(ws.opened, ["a.rs"]);
        let found = search(&ws, "thr+ee", "", 1000);
        assert!(found.contains("a.rs:3: three"));
        assert_eq!(search_terms(r"\bload_key\s*\("), Some("load_key".into()));
    }
}
