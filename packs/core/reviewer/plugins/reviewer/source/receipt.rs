//! Public commitments for a local review. Paths and excerpts stay in the
//! private record. The verifier reconstructs the same bytes from Git objects.
use crate::local::{is_sha, sha256_hex, LocalFile};
use serde_json::Value;

fn manifest(files: &[LocalFile]) -> String {
    let mut entries: Vec<_> = files.iter().collect();
    entries.sort_unstable_by_key(|entry| &entry.path);
    let mut bytes = Vec::new();
    for file in entries {
        for field in [&file.status, &file.path, &file.base_blob, &file.blob] {
            bytes.extend_from_slice(field.as_bytes());
            bytes.push(0);
        }
    }
    sha256_hex(&bytes)
}

/// Hash the final Markdown, including all the findings submitted to GitHub.
pub(crate) fn attach(
    review: &mut Value,
    local: &crate::local::LocalState,
    record: &str,
) -> Result<(), &'static str> {
    let base = &local.base_sha;
    if !is_sha(base)
        || record.len() != 64
        || !record.bytes().all(|b| b.is_ascii_hexdigit())
        || local.files.is_empty()
    {
        return Err("invalid review record");
    }
    let files = manifest(&local.files);
    let head = review["commit_id"]
        .as_str()
        .ok_or("missing review commit")?;
    let body = review["body"].as_str().ok_or("missing review body")?;
    if body.contains("<!-- gents-review-") {
        return Err("remove the reserved review receipt marker from the draft");
    }
    let summary = format!(
        "{}\n\nLocal review · revision `{head}` · record SHA-256 `{record}`",
        body.trim_end()
    );
    let hash = sha256_hex(summary.replace("\r\n", "\n").as_bytes());
    review["body"] = Value::String(format!(
        "{summary}\n\n<!-- gents-review-v1 {base} {head} {record} {files} {hash} -->"
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::blob_sha;

    #[test]
    fn manifest_matches_the_independent_git_verifier() {
        let file = |path: &str, status: &str, old: &[u8], new: &[u8]| LocalFile {
            path: path.into(),
            status: status.into(),
            base_blob: if old.is_empty() {
                String::new()
            } else {
                blob_sha(old)
            },
            blob: if new.is_empty() {
                String::new()
            } else {
                blob_sha(new)
            },
        };
        let files = [
            file("📄", "added", b"", b"new"),
            file("gone", "removed", b"old", b""),
            file("高", "added", b"", b"other"),
            file("changed", "modified", b"before", b"after"),
        ];
        assert_eq!(
            manifest(&files),
            "3685b14ff240884ee96dcba45faae3268c44e8f4aadebaf431ff8e074ba57e11"
        );
    }
}
