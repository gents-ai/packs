//! Local changes: a working tree in a folder the owner configured for a
//! repository (and allowed for plugins), reviewed before it reaches GitHub.
//!
//! The folder is bound read-only by the host for the one command that names
//! it. Nothing here runs git or anything from the tree: files are read as
//! data. The change is the working tree against the base branch commit, file
//! by file by git blob hash, so a pushed pull request can later be matched by
//! content, and every hash the record keeps can be recomputed by anyone with
//! the same files.
use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::config::Settings;
use crate::prompts::PrMeta;
use crate::run::{Plan, RUN_FIELDS};
use crate::slices::ChangedFile;
use crate::{target, wire, Call};

const MAX_TEXT: u64 = 1 << 20;
const CONTEXT: usize = 3;
const MAX_DIFF_WORK: usize = 4_000_000;
const ALWAYS_SKIPPED: &[&str] = &[".git", "node_modules", "target", ".venv", "__pycache__", ".DS_Store"];

/// One file the change touches.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalFile {
    pub path: String,
    /// added, modified or removed.
    pub status: String,
    /// Git blob hash in the working tree; empty when removed.
    pub blob: String,
    /// Git blob hash at the base commit; empty when added.
    pub base_blob: String,
}

/// The state a local change was read at.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LocalState {
    pub root: String,
    pub repo: String,
    pub branch: String,
    /// The commit the working tree is on, when the folder's git metadata is
    /// readable; the tree may hold uncommitted changes on top of it.
    pub commit: String,
    pub base_ref: String,
    pub base_sha: String,
    /// Where the base commit came from: the folder's remote-tracking ref
    /// (close to the merge base) or GitHub's branch tip.
    pub base_source: String,
    /// sha256 over every walked file's path and blob hash.
    pub tree_hash: String,
    /// sha256 over the change's files and patches.
    pub diff_hash: String,
    pub files: Vec<LocalFile>,
    pub walked: usize,
    /// The working tree held edits not yet committed on `commit`.
    #[serde(default)]
    pub uncommitted: bool,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The git blob hash of a file's bytes: what `git hash-object` prints and
/// GitHub reports as a file's `sha`.
pub fn blob_sha(bytes: &[u8]) -> String {
    let mut h = sha1_smol::Sha1::new();
    h.update(format!("blob {}\0", bytes.len()).as_bytes());
    h.update(bytes);
    h.digest().to_string()
}

pub fn target_id(repo: &str, root: &str) -> String {
    format!("local:{repo}:{}", root.trim_end_matches('/'))
}

/// The repository a configured local folder belongs to.
pub fn repo_of(settings: &Settings, root: &str) -> Option<String> {
    let root = root.trim_end_matches('/');
    settings.repos.iter().find(|r| r.list("local_paths").iter().any(|p| p.trim_end_matches('/') == root)).map(|r| r.name.to_ascii_lowercase())
}

fn read_bytes(root: &str, path: &str) -> Option<Vec<u8>> {
    let path = crate::tools::confined(path).ok()?;
    let full = Path::new(root).join(&path);
    let meta = std::fs::symlink_metadata(&full).ok()?;
    if !meta.is_file() || meta.len() > MAX_TEXT {
        return None;
    }
    std::fs::read(full).ok()
}

/// A file of the working tree as text; None when missing, a link, binary or
/// too large.
pub fn read_text(root: &str, path: &str) -> Option<String> {
    let bytes = read_bytes(root, path)?;
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// The root `.gitignore`'s simple patterns: names, globs and anchored paths.
/// Negations are not supported and are dropped.
pub fn ignore_rules(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!'))
        .map(|l| l.trim_end_matches('/').to_owned())
        .filter(|l| !l.is_empty())
        .collect()
}

/// A whole-string gitignore-style glob: `*` and `?` stay within one path
/// part, `**` crosses parts.
fn glob(pattern: &str, text: &str) -> bool {
    let mut re = String::from("^");
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                re.push_str(".*");
            }
            '*' => re.push_str("[^/]*"),
            '?' => re.push_str("[^/]"),
            c => re.push_str(&regex::escape(&c.to_string())),
        }
    }
    re.push('$');
    regex::Regex::new(&re).is_ok_and(|r| r.is_match(text))
}

pub fn ignored(path: &str, rules: &[String]) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.iter().any(|p| ALWAYS_SKIPPED.contains(p)) {
        return true;
    }
    let under = |rule: &str| glob(rule, path) || (1..parts.len()).any(|n| glob(rule, &parts[..n].join("/")));
    rules.iter().any(|rule| match rule.strip_prefix('/') {
        Some(anchored) => under(anchored),
        None if rule.contains('/') => under(rule),
        None => parts.iter().any(|p| glob(rule, p)),
    })
}

/// Every regular file under `prefix`, sorted, skipping links, ignored paths
/// and the git directory; and whether the walk stopped at `max`.
pub fn walk(root: &str, prefix: &str, rules: &[String], max: usize) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    let mut stack = vec![prefix.trim_matches('/').to_owned()];
    let mut truncated = false;
    while let Some(dir) = stack.pop() {
        let full = if dir.is_empty() { Path::new(root).to_path_buf() } else { Path::new(root).join(&dir) };
        let Ok(entries) = std::fs::read_dir(full) else { continue };
        let mut names: Vec<(String, bool)> = entries
            .flatten()
            .filter_map(|e| {
                let kind = e.file_type().ok()?;
                let name = e.file_name().into_string().ok()?;
                (!kind.is_symlink() && (kind.is_dir() || kind.is_file())).then_some((name, kind.is_dir()))
            })
            .collect();
        names.sort();
        for (name, is_dir) in names {
            let path = if dir.is_empty() { name } else { format!("{dir}/{name}") };
            if ignored(&path, rules) {
                continue;
            }
            if is_dir {
                stack.push(path);
            } else if out.len() >= max {
                truncated = true;
            } else {
                out.push(path);
            }
        }
    }
    out.sort();
    (out, truncated)
}

fn first_line(root: &str, rel: &str) -> Option<String> {
    let text = std::fs::read_to_string(Path::new(root).join(rel)).ok()?;
    text.lines().next().map(|l| l.trim().to_owned())
}

fn ref_sha(root: &str, git: &str, name: &str) -> Option<String> {
    if let Some(sha) = first_line(root, &format!("{git}/{name}")).filter(|s| is_sha(s)) {
        return Some(sha);
    }
    let packed = std::fs::read_to_string(Path::new(root).join(format!("{git}/packed-refs"))).ok()?;
    packed.lines().find_map(|l| {
        let (sha, r) = l.split_once(' ')?;
        (r.trim() == name && is_sha(sha)).then(|| sha.to_owned())
    })
}

pub fn is_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The branch, commit and remote-tracking base the folder's git metadata
/// names, when it is a plain `.git` folder inside the bound tree. A linked
/// worktree's metadata lives outside the folder and is not read.
pub fn git_info(root: &str, base_ref: &str) -> (String, String, Option<String>) {
    let Some(head) = first_line(root, ".git/HEAD") else { return (String::new(), String::new(), None) };
    let (branch, commit) = match head.strip_prefix("ref: ") {
        Some(r) => (r.trim_start_matches("refs/heads/").to_owned(), ref_sha(root, ".git", r).unwrap_or_default()),
        None if is_sha(&head) => (String::new(), head),
        None => (String::new(), String::new()),
    };
    let base = (!base_ref.is_empty()).then(|| ref_sha(root, ".git", &format!("refs/remotes/origin/{base_ref}"))).flatten();
    (branch, commit, base)
}

/// What the change touches: working-tree files whose blob differs from the
/// base tree's, and base files no longer there.
pub fn changed(local: &BTreeMap<String, String>, base: &BTreeMap<String, String>, rules: &[String]) -> Vec<LocalFile> {
    let mut out = Vec::new();
    for (path, blob) in local {
        match base.get(path) {
            Some(b) if b == blob => {}
            Some(b) => out.push(LocalFile { path: path.clone(), status: "modified".into(), blob: blob.clone(), base_blob: b.clone() }),
            None => out.push(LocalFile { path: path.clone(), status: "added".into(), blob: blob.clone(), base_blob: String::new() }),
        }
    }
    for (path, b) in base {
        if !local.contains_key(path) && !ignored(path, rules) {
            out.push(LocalFile { path: path.clone(), status: "removed".into(), blob: String::new(), base_blob: b.clone() });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

pub fn tree_hash(blobs: &BTreeMap<String, String>) -> String {
    let mut text = String::new();
    for (p, b) in blobs {
        text.push_str(&format!("{b} {p}\n"));
    }
    sha256_hex(text.as_bytes())
}

pub fn diff_hash(files: &[ChangedFile]) -> String {
    let mut text = String::new();
    for f in files {
        text.push_str(&format!("{}\0{}\0{}\0", f.path, f.status, f.patch.as_deref().unwrap_or("")));
    }
    sha256_hex(text.as_bytes())
}

/// The shortest edit script between two line lists (Myers), as pairs of
/// (old index, new index) for kept lines. None when the work would be large.
fn common_lines(a: &[&str], b: &[&str]) -> Option<Vec<(usize, usize)>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m) as usize;
    let offset = max as isize + 1;
    let mut v = vec![0isize; 2 * max + 3];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut work = 0usize;
    'outer: for d in 0..=max as isize {
        trace.push(v.clone());
        work += v.len();
        if work > MAX_DIFF_WORK {
            return None;
        }
        let mut k = -d;
        while k <= d {
            let i = (k + offset) as usize;
            let mut x = if k == -d || (k != d && v[i - 1] < v[i + 1]) { v[i + 1] } else { v[i - 1] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[i] = x;
            if x >= n && y >= m {
                trace.push(v.clone());
                break 'outer;
            }
            k += 2;
        }
    }
    let mut kept = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (0..trace.len() as isize - 1).rev() {
        let v = &trace[d as usize];
        let k = x - y;
        let i = (k + offset) as usize;
        let prev_k = if k == -d || (k != d && v[i - 1] < v[i + 1]) { k + 1 } else { k - 1 };
        let prev_x = if d == 0 { 0 } else { v[(prev_k + offset) as usize] };
        let prev_y = prev_x - prev_k;
        while x > prev_x.max(0) && y > prev_y.max(0) && x > 0 && y > 0 && a[(x - 1) as usize] == b[(y - 1) as usize] {
            x -= 1;
            y -= 1;
            kept.push((x as usize, y as usize));
        }
        if d == 0 {
            break;
        }
        x = prev_x;
        y = prev_y;
    }
    while x > 0 && y > 0 && a[(x - 1) as usize] == b[(y - 1) as usize] {
        x -= 1;
        y -= 1;
        kept.push((x as usize, y as usize));
    }
    kept.reverse();
    Some(kept)
}

/// A unified patch in GitHub's form (hunks only, no file headers).
pub fn unified(old: &str, new: &str) -> String {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    // One op per line: ' ' kept, '-' removed, '+' added, with its line numbers.
    let mut ops: Vec<(char, usize, usize)> = Vec::new();
    match common_lines(&a, &b) {
        Some(kept) => {
            let (mut i, mut j) = (0, 0);
            for (ki, kj) in kept.into_iter().chain(std::iter::once((a.len(), b.len()))) {
                while i < ki {
                    ops.push(('-', i, j));
                    i += 1;
                }
                while j < kj {
                    ops.push(('+', i, j));
                    j += 1;
                }
                if ki < a.len() {
                    ops.push((' ', i, j));
                    i += 1;
                    j += 1;
                }
            }
        }
        None => {
            ops.extend((0..a.len()).map(|i| ('-', i, 0)));
            ops.extend((0..b.len()).map(|j| ('+', a.len(), j)));
        }
    }
    let changes: Vec<usize> = ops.iter().enumerate().filter(|(_, o)| o.0 != ' ').map(|(i, _)| i).collect();
    let mut out = String::new();
    let mut idx = 0;
    while idx < changes.len() {
        let start = changes[idx].saturating_sub(CONTEXT);
        let mut end = changes[idx];
        while idx < changes.len() && changes[idx] <= end + 2 * CONTEXT {
            end = changes[idx];
            idx += 1;
        }
        let end = (end + CONTEXT).min(ops.len() - 1);
        let hunk = &ops[start..=end];
        let old_count = hunk.iter().filter(|o| o.0 != '+').count();
        let new_count = hunk.iter().filter(|o| o.0 != '-').count();
        let old_start = hunk.iter().find(|o| o.0 != '+').map_or(hunk[0].1, |o| o.1 + 1);
        let new_start = hunk.iter().find(|o| o.0 != '-').map_or(hunk[0].2, |o| o.2 + 1);
        out.push_str(&format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"));
        for (op, i, j) in hunk {
            let line = if *op == '+' { b[*j] } else { a[*i] };
            out.push_str(&format!("{op}{line}\n"));
        }
    }
    out.trim_end_matches('\n').to_owned()
}

/// One cited stretch of a file, and the hash anyone can recompute.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Excerpt {
    pub path: String,
    pub start: u32,
    pub end: u32,
    pub sha256: String,
    pub text: String,
}

pub fn lines_of(text: &str, start: u32, end: u32) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let (s, e) = (start.max(1) as usize, end as usize);
    (s <= e && e <= lines.len()).then(|| lines[s - 1..e].join("\n"))
}

pub fn excerpt(text: &str, path: &str, start: u32, end: u32) -> Option<Excerpt> {
    let body = lines_of(text, start, end)?;
    Some(Excerpt { path: path.into(), start, end, sha256: sha256_hex(body.as_bytes()), text: body })
}

/// The excerpts that no longer match: each is read again from `read` and its
/// hash compared with the recorded one.
pub fn recheck(excerpts: &[Excerpt], read: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let mut cache: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut bad = Vec::new();
    for e in excerpts {
        let text = cache.entry(e.path.clone()).or_insert_with(|| read(&e.path));
        let now = text.as_deref().and_then(|t| lines_of(t, e.start, e.end));
        match now {
            Some(body) if sha256_hex(body.as_bytes()) == e.sha256 => {}
            Some(_) => bad.push(format!("{}:{}-{} reads differently", e.path, e.start, e.end)),
            None => bad.push(format!("{}:{}-{} is no longer there", e.path, e.start, e.end)),
        }
    }
    bad
}

fn object_id(id: &str) -> bool {
    is_sha(id) && id.bytes().any(|b| b != b'0')
}

/// GitHub reports the old blob for a deletion. Local renames are separate
/// removals and additions, so a single rename row cannot attest to both.
fn reviewed_blob(file: &LocalFile) -> Option<&str> {
    match file.status.as_str() {
        "added" if file.base_blob.is_empty() && object_id(&file.blob) => Some(&file.blob),
        "modified" if object_id(&file.base_blob) && object_id(&file.blob) && file.base_blob != file.blob => Some(&file.blob),
        "removed" if file.blob.is_empty() && object_id(&file.base_blob) => Some(&file.base_blob),
        _ => None,
    }
}

/// A matching HEAD alone says nothing about uncommitted edits. Consume
/// each reviewed path exactly once before classifying the commit.
pub fn pull_match(state: &LocalState, head_sha: &str, pull_files: &[Value]) -> &'static str {
    if !object_id(head_sha) || !object_id(&state.commit) || state.files.is_empty() || state.files.len() != pull_files.len() {
        return "differs";
    }
    let mut expected = BTreeMap::new();
    for file in &state.files {
        let path = file.path.as_str();
        let Some(blob) = reviewed_blob(file) else { return "differs" };
        if path.is_empty() || crate::tools::confined(path).as_deref() != Ok(path)
            || expected.insert(path, (file.status.as_str(), blob)).is_some()
        {
            return "differs";
        }
    }
    for row in pull_files {
        let (Some(path), Some(status), Some(blob)) = (row["filename"].as_str(), row["status"].as_str(), row["sha"].as_str()) else {
            return "differs";
        };
        if row.get("previous_filename").is_some() || expected.remove(path) != Some((status, blob)) {
            return "differs";
        }
    }
    if !state.uncommitted && state.commit == head_sha { "same commit" } else { "same content" }
}

// ---- the `local` command ----

pub fn run(call: &Call) -> Value {
    match call.step() {
        "start" => start(call),
        "load" => load(call),
        _ => crate::prepare::run(call),
    }
}

const LOCAL_FIELDS: &[&str] = &["_docID", "local_id", "tree_hash", "created_at"];
const BASE_GUESSES: &[&str] = &["refs/remotes/origin/HEAD", "refs/remotes/origin/main", "refs/remotes/origin/master", "refs/heads/main", "refs/heads/master"];

fn start(call: &Call) -> Value {
    if call.path.is_empty() {
        return call.fail("a local review needs the folder of a working tree", Vec::new());
    }
    wire::data_round(
        vec![
            crate::config::query(),
            target::query(&call.target_id),
            wire::data_query("runs", "ReviewRun", json!({ "target_id": { "_eq": call.target_id } }), RUN_FIELDS, 50),
            wire::data_query("records", "LocalReview", json!({ "target_id": { "_eq": call.target_id } }), LOCAL_FIELDS, 200),
        ],
        json!({ "step": "load" }),
    )
}

/// The base commit: the merge base of HEAD with the configured base branch
/// (its remote-tracking ref first, then the local branch), or with the
/// remote's default branch.
fn base_of(repo: &crate::gitobj::Repo, head: &str, base_ref: &str) -> Option<(String, String)> {
    let names: Vec<String> = if base_ref.is_empty() {
        BASE_GUESSES.iter().map(|s| (*s).to_owned()).collect()
    } else {
        vec![format!("refs/remotes/origin/{base_ref}"), format!("refs/heads/{base_ref}")]
    };
    names.iter().find_map(|n| {
        let tip = repo.resolve(n)?;
        Some((repo.merge_base(head, &tip)?, n.clone()))
    })
}

/// Reads the change from the folder alone: HEAD, its merge base with the
/// base branch, both trees and the working tree, from local git objects and
/// files. Nothing here reaches GitHub.
fn load(call: &Call) -> Value {
    let (settings, refused) = Settings::from_input(call.input);
    if let Some(error) = refused {
        return call.fail(&error, Vec::new());
    }
    if !settings.enabled && call.origin != "page" {
        return call.finish(Vec::new(), "info", "the reviewer is off", Vec::new());
    }
    let Some(repo_name) = repo_of(&settings, &call.path) else {
        return call.fail("this folder is not a configured local working tree of an allowlisted repository", Vec::new());
    };
    if call.target_id != target_id(&repo_name, &call.path) {
        return call.fail("the command's target does not name this folder", Vec::new());
    }
    let busy = wire::rows(call.input, "runs").unwrap_or_default().iter().any(|r| {
        wire::text(r, "status") == "running" && crate::time::parse(wire::text(r, "updated_at")).is_some_and(|t| call.now_ms.saturating_sub(t) < crate::prepare::STUCK_MINUTES * 60_000)
    });
    if busy {
        return call.finish(Vec::new(), "info", "a review of this local change is already running", Vec::new());
    }
    let root = call.path.trim_end_matches('/').to_owned();
    let Some(git) = crate::gitobj::Repo::open(&root) else {
        return call.fail("the folder has no readable .git folder (a linked worktree keeps its metadata outside the folder; configure the main checkout)", Vec::new());
    };
    let Some(head) = git.resolve("HEAD") else { return call.fail("HEAD names no commit", Vec::new()) };
    let base_ref = settings.repo(&repo_name).map(|r| r.text("local_base").to_owned()).unwrap_or_default();
    let Some((base_sha, base_source)) = base_of(&git, &head, &base_ref) else {
        return call.fail("no merge base with the base branch was found in the folder's git history", Vec::new());
    };
    let (Some(base_files), Some(head_files)) = (git.tree_of(&base_sha).and_then(|t| git.files(&t)), git.tree_of(&head).and_then(|t| git.files(&t))) else {
        return call.fail("the folder's git objects could not be read", Vec::new());
    };
    let rules = ignore_rules(&read_text(&root, ".gitignore").unwrap_or_default());
    let uncommitted_too = settings.flag("local_include_uncommitted");
    let blobs: BTreeMap<String, String> = if uncommitted_too {
        let (paths, truncated) = walk(&root, "", &rules, settings.usize("local_max_files"));
        if truncated {
            return call.fail(&format!("the working tree holds more than {} files; raise local_max_files or ignore more", settings.usize("local_max_files")), Vec::new());
        }
        // Untracked files count only when git would not ignore them and they
        // are not in either tree's ignored set; tracked files always count.
        paths.iter().filter_map(|p| read_bytes(&root, p).map(|b| (p.clone(), blob_sha(&b)))).collect()
    } else {
        head_files.clone()
    };
    let tree = tree_hash(&blobs);
    let forced = call.origin == "page";
    // A failed run has no LocalReview. Suppress automatic retries of that
    // exact tree, not of HEAD: uncommitted edits can change the review.
    if !forced && wire::rows(call.input, "target").unwrap_or_default().iter().any(|t| wire::text(t, "failed_sha") == tree) {
        return call.finish(Vec::new(), "info", "the review of this tree failed; use Review again to retry", Vec::new());
    }
    if !forced && wire::rows(call.input, "records").unwrap_or_default().iter().any(|r| wire::text(r, "tree_hash") == tree) {
        return call.finish(Vec::new(), "info", "the working tree is as it was at its last review", Vec::new());
    }
    let files = changed(&blobs, &base_files, &rules);
    if files.is_empty() {
        return call.finish(Vec::new(), "info", "the working tree does not differ from its base", Vec::new());
    }
    let max = settings.usize("local_max_changed_files");
    if files.len() > max {
        return call.fail(&format!("the local change touches {} files; at most {max} are reviewed", files.len()), Vec::new());
    }
    let dirty = uncommitted_too && !changed(&blobs, &head_files, &rules).is_empty();
    let state = LocalState {
        root: root.clone(),
        repo: repo_name.clone(),
        branch: git.branch(),
        commit: head.clone(),
        base_ref: base_ref.clone(),
        base_sha: base_sha.clone(),
        base_source: format!("merge base with {base_source}"),
        tree_hash: tree,
        files,
        walked: blobs.len(),
        uncommitted: dirty,
        ..LocalState::default()
    };
    let new_text = |f: &LocalFile| if uncommitted_too { read_text(&root, &f.path) } else { git.text(&f.blob) };
    let mut changed_files = Vec::new();
    let mut limitations = Vec::new();
    for f in &state.files {
        let old = (!f.base_blob.is_empty()).then(|| git.text(&f.base_blob)).flatten();
        let patch = match f.status.as_str() {
            "added" => new_text(f).map(|n| unified("", &n)),
            "removed" => old.map(|o| unified(&o, "")),
            _ => old.zip(new_text(f)).map(|(o, n)| unified(&o, &n)),
        };
        if patch.is_none() {
            limitations.push(format!("`{}` is binary, too large or unreadable and was compared by hash only", f.path));
        }
        changed_files.push(ChangedFile { path: f.path.clone(), previous: None, status: f.status.clone(), patch: patch.filter(|p| !p.is_empty()) });
    }
    let mut state = state;
    state.diff_hash = diff_hash(&changed_files);
    if dirty {
        limitations.push("the working tree holds uncommitted edits; they are part of this review".into());
    }
    // House rules come from the base commit's tree, never from the change.
    let mut house_rules = String::new();
    let mut rule_files_read = Vec::new();
    let max_rules = settings.usize("max_rule_file_bytes");
    for name in settings.repo(&repo_name).map(|r| r.list("rule_files")).unwrap_or_default() {
        let Some(text) = base_files.get(&name).and_then(|b| git.text(b)) else { continue };
        if text.trim().is_empty() || house_rules.len() >= max_rules {
            continue;
        }
        let room = max_rules - house_rules.len();
        house_rules.push_str(&format!("## `{name}`\n\n{}\n\n", wire::clip(&text, room)));
        rule_files_read.push(name);
    }
    let folder = root.rsplit('/').next().unwrap_or_default().to_owned();
    let pr = PrMeta {
        repo: repo_name.clone(),
        number: 0,
        title: if state.branch.is_empty() { format!("Local change in {folder}") } else { format!("Local change in {folder} ({})", state.branch) },
        author: String::new(),
        body: String::new(),
        base_ref: base_sha.clone(),
        base_sha,
        head_sha: head,
        own: true,
    };
    let target_row: Map<String, Value> = wire::rows(call.input, "target").ok().and_then(|r| r.into_iter().next()).unwrap_or_default();
    let plan = Plan {
        pr,
        mode: "local".into(),
        origin: call.origin.clone(),
        house_rules,
        rule_files_read,
        notes: settings.repo(&repo_name).map(|r| r.text("notes").to_owned()).unwrap_or_default(),
        files: changed_files,
        dismissed: target::dismissed(&target_row),
        limitations,
        local: Some(state),
        ..Plan::default()
    };
    let carried = json!({
        "settings": call.input.pointer("/data_results/settings"),
        "target": wire::rows(call.input, "target").ok().and_then(|r| r.into_iter().next()),
    });
    let next = json!({ "step": "rules", "plan": plan, "rule_files": [], "carried": carried });
    let sub = json!({});
    crate::prepare::run(&call.with_input(&sub).with_state(next))
}

/// Lines in the working tree that match a pattern, for the reading tools
/// and the call-site lookup of a local change.
pub fn grep(root: &str, prefix: &str, re: &regex::Regex, max_files: usize, max_hits: usize) -> (Vec<(String, usize, String)>, usize) {
    let rules = ignore_rules(&read_text(root, ".gitignore").unwrap_or_default());
    let (paths, _) = walk(root, prefix, &rules, max_files);
    let mut hits = Vec::new();
    let mut searched = 0;
    for p in paths {
        let Some(text) = read_text(root, &p) else { continue };
        searched += 1;
        for (i, line) in text.lines().enumerate() {
            if re.is_match(line) {
                hits.push((p.clone(), i + 1, crate::wire::clip(line.trim(), 200)));
                if hits.len() >= max_hits {
                    return (hits, searched);
                }
            }
        }
    }
    (hits, searched)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(old: &str, patch: &str) -> String {
        let old: Vec<&str> = old.lines().collect();
        let mut out: Vec<String> = Vec::new();
        let mut at = 0usize;
        for line in patch.lines() {
            if let Some(h) = line.strip_prefix("@@ -") {
                let start: usize = h.split([',', ' ']).next().unwrap().parse().unwrap();
                let start = start.saturating_sub(1).max(at);
                while at < start {
                    out.push(old[at].to_owned());
                    at += 1;
                }
            } else if let Some(l) = line.strip_prefix('+') {
                out.push(l.to_owned());
            } else if line.starts_with('-') {
                at += 1;
            } else if let Some(l) = line.strip_prefix(' ') {
                out.push(l.to_owned());
                at += 1;
            }
        }
        out.extend(old[at..].iter().map(|s| (*s).to_owned()));
        out.join("\n")
    }

    #[test]
    fn blob_hashes_match_git() {
        assert_eq!(blob_sha(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
        assert_eq!(blob_sha(b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
    }

    #[test]
    fn patches_apply_back_to_the_new_text() {
        let cases = [
            ("a\nb\nc\nd\ne\nf\ng\nh\ni\nj", "a\nb\nX\nd\ne\nf\ng\nh\nY\nj\nk"),
            ("", "one\ntwo"),
            ("one\ntwo", ""),
            ("same\nlines", "same\nlines\nmore"),
            ("x\ny\nz", "y\nz\nx"),
        ];
        for (old, new) in cases {
            let patch = unified(old, new);
            assert_eq!(apply(old, &patch), new, "patch:\n{patch}");
            let parsed = crate::diff::parse_patch(&patch);
            assert!(!parsed.is_empty() || old == new);
        }
        assert_eq!(unified("same", "same"), "");
    }

    #[test]
    fn hunk_headers_number_lines_from_one() {
        let patch = unified("a\nb\nc", "a\nB\nc");
        assert!(patch.starts_with("@@ -1,3 +1,3 @@"), "{patch}");
    }

    #[test]
    fn changes_are_found_by_blob_hash() {
        let local: BTreeMap<String, String> = [("a.rs", "1"), ("b.rs", "2"), ("new.rs", "3")].iter().map(|(p, b)| ((*p).into(), (*b).into())).collect();
        let base: BTreeMap<String, String> = [("a.rs", "1"), ("b.rs", "9"), ("gone.rs", "4"), ("target/x", "5")].iter().map(|(p, b)| ((*p).into(), (*b).into())).collect();
        let found = changed(&local, &base, &[]);
        let names: Vec<(&str, &str)> = found.iter().map(|f| (f.path.as_str(), f.status.as_str())).collect();
        assert_eq!(names, vec![("b.rs", "modified"), ("gone.rs", "removed"), ("new.rs", "added")]);
    }

    #[test]
    fn ignore_rules_cover_names_globs_and_anchored_paths() {
        let rules = ignore_rules("# c\n*.log\n/build\ndocs/gen/*\n!keep.log\n");
        assert!(ignored("a/b/x.log", &rules));
        assert!(ignored("build", &rules));
        assert!(!ignored("src/build", &rules));
        assert!(ignored("docs/gen/a.md", &rules));
        assert!(ignored("x/node_modules", &rules));
        assert!(!ignored("src/main.rs", &rules));
    }

    #[test]
    fn excerpts_recheck_and_catch_any_change() {
        let text = "fn a() {}\nfn b() {\n    1\n}\n";
        let e = excerpt(text, "src/a.rs", 2, 3).unwrap();
        assert!(recheck(std::slice::from_ref(&e), &|_| Some(text.to_owned())).is_empty());
        let edited = text.replace("1", "2");
        assert_eq!(recheck(std::slice::from_ref(&e), &|_| Some(edited.clone())).len(), 1);
        assert_eq!(recheck(std::slice::from_ref(&e), &|_| None), vec!["src/a.rs:2-3 is no longer there".to_owned()]);
        assert!(excerpt(text, "src/a.rs", 3, 9).is_none());
    }

    fn reviewed_change() -> (LocalState, Vec<Value>) {
        let before = blob_sha(b"before");
        let after = blob_sha(b"after");
        let state = LocalState {
            commit: "c".repeat(40),
            files: vec![
                LocalFile { path: "a.rs".into(), status: "modified".into(), blob: after.clone(), base_blob: before.clone() },
                LocalFile { path: "old.rs".into(), status: "removed".into(), blob: String::new(), base_blob: before.clone() },
                LocalFile { path: "new.rs".into(), status: "added".into(), blob: after.clone(), base_blob: String::new() },
            ],
            ..LocalState::default()
        };
        let rows = vec![
            json!({"filename": "old.rs", "status": "removed", "sha": before}),
            json!({"filename": "new.rs", "status": "added", "sha": after}),
            json!({"filename": "a.rs", "status": "modified", "sha": after}),
        ];
        (state, rows)
    }

    #[test]
    fn matching_a_commit_still_requires_the_exact_reviewed_files() {
        let (mut state, mut rows) = reviewed_change();
        assert_eq!(pull_match(&state, &state.commit, &rows), "same commit");
        assert_eq!(pull_match(&state, &"d".repeat(40), &rows), "same content");
        assert_eq!(pull_match(&state, "", &rows), "differs");
        assert_eq!(pull_match(&state, &state.commit, &[]), "differs");
        assert_eq!(pull_match(&state, &state.commit, &rows[..2]), "differs");
        state.uncommitted = true;
        assert_eq!(pull_match(&state, &state.commit, &rows), "same content");
        rows[2]["sha"] = json!(blob_sha(b"committed version"));
        assert_eq!(pull_match(&state, &state.commit, &rows), "differs");
    }

    #[test]
    fn incomplete_or_ambiguous_pull_files_never_match() {
        let (state, rows) = reviewed_change();
        for replacement in [
            Value::Null,
            rows[1].clone(),
            json!({"filename": "old.rs", "status": "removed"}),
            json!({"filename": "old.rs", "sha": rows[0]["sha"]}),
            json!({"filename": "old.rs", "status": "removed", "sha": blob_sha(b"other")}),
            json!({"filename": "old.rs", "status": "added", "sha": rows[0]["sha"]}),
            json!({"filename": "old.rs", "status": "renamed", "previous_filename": "other.rs", "sha": rows[0]["sha"]}),
        ] {
            let mut edited = rows.clone();
            edited[0] = replacement;
            assert_eq!(pull_match(&state, &state.commit, &edited), "differs", "{edited:?}");
        }
        let mut extra = rows.clone();
        extra.push(Value::Null);
        assert_eq!(pull_match(&state, &state.commit, &extra), "differs");
    }

    #[test]
    fn malformed_records_fail_even_with_identical_pull_rows() {
        let (mut state, mut rows) = reviewed_change();
        state.files.push(state.files[0].clone());
        rows.push(rows[2].clone());
        assert_eq!(pull_match(&state, &state.commit, &rows), "differs");
        let (mut state, mut rows) = reviewed_change();
        state.files[0].blob = "0".repeat(40);
        rows[2]["sha"] = json!(state.files[0].blob);
        assert_eq!(pull_match(&state, &state.commit, &rows), "differs");
        let (mut state, mut rows) = reviewed_change();
        state.files[0].path = "../a.rs".into();
        rows[2]["filename"] = json!(state.files[0].path);
        assert_eq!(pull_match(&state, &state.commit, &rows), "differs");
    }

    #[test]
    fn walking_reads_files_and_skips_links_ignored_paths_and_git() {
        let dir = std::env::temp_dir().join(format!("reviewer-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/topic\n").unwrap();
        std::fs::create_dir_all(dir.join(".git/refs/heads")).unwrap();
        std::fs::write(dir.join(".git/refs/heads/topic"), format!("{}\n", "a".repeat(40))).unwrap();
        std::fs::write(dir.join(".git/packed-refs"), format!("# pack\n{} refs/remotes/origin/main\n", "b".repeat(40))).unwrap();
        std::fs::write(dir.join("out/x.bin"), "x").unwrap();
        std::fs::write(dir.join(".gitignore"), "out/\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/hosts", dir.join("src/link")).unwrap();
        let root = dir.to_str().unwrap();
        let rules = ignore_rules(&read_text(root, ".gitignore").unwrap());
        let (paths, truncated) = walk(root, "", &rules, 100);
        assert_eq!(paths, vec![".gitignore".to_owned(), "src/a.rs".to_owned()]);
        assert!(!truncated);
        assert!(read_text(root, "src/link").is_none());
        assert!(read_text(root, "../x").is_none());
        let (branch, commit, base) = git_info(root, "main");
        assert_eq!((branch.as_str(), commit, base), ("topic", "a".repeat(40), Some("b".repeat(40))));
        let (hits, searched) = grep(root, "", &regex::Regex::new(r"fn a").unwrap(), 100, 10);
        assert_eq!((hits.len(), searched), (1, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
