//! Which changed files are read, in which slices, and what is left out.
//! The program decides scope: a file over the budget is reported as not
//! reviewed instead of being read in part without saying so.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::diff::{self, Hunk};

pub const MAX_SLICES: usize = 6;
pub const MAX_FETCHED: usize = 32;
const SLICE_PATCH_BYTES: usize = 40_000;
const FILE_PATCH_BYTES: usize = 60_000;
/// Above this, a file is shown as windows around its hunks, not whole.
pub const WHOLE_FILE_BYTES: usize = 40_000;
const WINDOW: u32 = 60;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub previous: Option<String>,
    pub status: String,
    pub hunks: Vec<Hunk>,
    pub patch_bytes: usize,
}

pub fn parse_files(value: &Value) -> Vec<(ChangedFile, bool)> {
    let Some(items) = value.as_array() else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            let path = item.get("filename")?.as_str()?.to_owned();
            let patch = item.get("patch").and_then(Value::as_str);
            Some((
                ChangedFile {
                    path,
                    previous: item.get("previous_filename").and_then(Value::as_str).map(str::to_owned),
                    status: item.get("status").and_then(Value::as_str).unwrap_or("modified").to_owned(),
                    hunks: patch.map(diff::parse_patch).unwrap_or_default(),
                    patch_bytes: patch.map_or(0, str::len),
                },
                patch.is_some(),
            ))
        })
        .collect()
}

const GENERATED_NAMES: &[&str] = &[
    "package-lock.json", "yarn.lock", "pnpm-lock.yaml", "Cargo.lock", "go.sum", "poetry.lock", "Gemfile.lock",
    "composer.lock", "Pipfile.lock", "uv.lock", "bun.lockb", "flake.lock",
];
const GENERATED_DIRS: &[&str] = &["vendor/", "node_modules/", "dist/", "build/", "third_party/", "__snapshots__/"];
const BINARY_EXT: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".pdf", ".zip", ".gz", ".tar", ".woff", ".woff2", ".ttf",
    ".otf", ".mp4", ".mov", ".wasm", ".afb", ".bin", ".so", ".dylib", ".dll", ".exe", ".jar",
];

pub fn skip_reason(file: &ChangedFile, has_patch: bool) -> Option<&'static str> {
    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
    let lower = file.path.to_ascii_lowercase();
    if GENERATED_NAMES.contains(&name)
        || GENERATED_DIRS.iter().any(|d| lower.starts_with(d) || lower.contains(&format!("/{d}")))
        || lower.ends_with(".min.js")
        || lower.ends_with(".min.css")
        || lower.ends_with(".map")
        || lower.ends_with(".snap")
    {
        return Some("generated or vendored");
    }
    if BINARY_EXT.iter().any(|ext| lower.ends_with(ext)) {
        return Some("binary");
    }
    if !has_patch {
        return Some("GitHub shows no text diff for it (binary or too large)");
    }
    if file.hunks.is_empty() {
        return Some("only a rename or mode change");
    }
    if file.patch_bytes > FILE_PATCH_BYTES {
        return Some("its diff is too large to read in one pass");
    }
    None
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scope {
    pub files: Vec<ChangedFile>,
    pub slices: Vec<Vec<usize>>,
    pub fetch: Vec<String>,
    pub not_reviewed: Vec<(String, String)>,
}

pub fn plan(parsed: Vec<(ChangedFile, bool)>) -> Scope {
    let mut files = Vec::new();
    let mut not_reviewed = Vec::new();
    for (file, has_patch) in parsed {
        match skip_reason(&file, has_patch) {
            Some(reason) => not_reviewed.push((file.path.clone(), reason.to_owned())),
            None => files.push(file),
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let mut slices: Vec<Vec<usize>> = Vec::new();
    let mut size = 0usize;
    let mut kept = Vec::new();
    let mut fetch = Vec::new();
    for file in files {
        let fits_slice = slices.last().is_some_and(|s| !s.is_empty() && size + file.patch_bytes <= SLICE_PATCH_BYTES);
        let needs_fetch = file.status != "removed";
        if !fits_slice && slices.len() >= MAX_SLICES || needs_fetch && fetch.len() >= MAX_FETCHED {
            not_reviewed.push((file.path.clone(), "over the size budget of one review".to_owned()));
            continue;
        }
        if !fits_slice {
            slices.push(Vec::new());
            size = 0;
        }
        size += file.patch_bytes;
        if needs_fetch {
            fetch.push(file.path.clone());
        }
        slices.last_mut().expect("a slice").push(kept.len());
        kept.push(file);
    }
    Scope { files: kept, slices, fetch, not_reviewed }
}

/// What the reader is shown of one file at the head: all of it when small,
/// otherwise numbered windows around its hunks.
pub fn head_view(file: &ChangedFile, content: Option<&str>) -> String {
    let Some(content) = content else {
        return if file.status == "removed" { "(the file is removed at the head)\n".to_owned() } else { "(the file could not be read at the head)\n".to_owned() };
    };
    let total = content.lines().count() as u32;
    if content.len() <= WHOLE_FILE_BYTES {
        return diff::numbered(content, 1, total.max(1));
    }
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for hunk in &file.hunks {
        let news: Vec<u32> = hunk.lines.iter().filter_map(|l| l.new).collect();
        if let (Some(first), Some(last)) = (news.first(), news.last()) {
            let range = (first.saturating_sub(WINDOW).max(1), (last + WINDOW).min(total));
            match ranges.last_mut() {
                Some(prev) if range.0 <= prev.1 + 1 => prev.1 = prev.1.max(range.1),
                _ => ranges.push(range),
            }
        }
    }
    let mut out = format!("(the file has {total} lines; shown around its changes)\n");
    for (from, to) in ranges {
        out.push_str(&format!("...\n{}", diff::numbered(content, from, to)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn generated_binary_and_oversized_files_are_reported_not_read() {
        let files = json!([
            {"filename": "src/a.rs", "status": "modified", "patch": "@@ -1,1 +1,1 @@\n-a\n+b"},
            {"filename": "Cargo.lock", "status": "modified", "patch": "@@ -1,1 +1,1 @@\n-a\n+b"},
            {"filename": "img/logo.png", "status": "added"},
            {"filename": "src/gone.rs", "status": "removed", "patch": "@@ -1,1 +0,0 @@\n-a"},
        ]);
        let scope = plan(parse_files(&files));
        assert_eq!(scope.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["src/a.rs", "src/gone.rs"]);
        assert_eq!(scope.fetch, ["src/a.rs"]);
        assert_eq!(scope.slices, vec![vec![0, 1]]);
        assert_eq!(scope.not_reviewed.len(), 2);
    }
}
