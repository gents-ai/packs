//! The owner's settings, read from the one ReviewerSettings document the
//! page writes. This plugin never writes it.
use serde_json::{json, Map, Value};

use crate::wire;

pub const SETTINGS_ID: &str = "default";
pub const MAX_REPOS: usize = 16;
pub const FIELDS: &[&str] = &["settings_id", "enabled", "repos", "auto_post", "max_reviews", "daily_post_limit", "check_minutes"];

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub repos: Vec<String>,
    pub ignored: Vec<String>,
    pub auto_post: bool,
    pub max_reviews: usize,
    pub daily_post_limit: usize,
}

pub fn query() -> Value {
    wire::data_query("settings", "ReviewerSettings", json!({ "settings_id": { "_eq": SETTINGS_ID } }), FIELDS, 1)
}

/// A repository name GitHub could hold: `owner/name`, nothing else.
pub fn valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else { return false };
    let owner_ok = (1..=39).contains(&owner.len())
        && owner.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !owner.starts_with('-');
    let name_ok = (1..=100).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && name != "."
        && name != "..";
    owner_ok && name_ok
}

impl Settings {
    pub fn off() -> Self {
        Self { enabled: false, repos: Vec::new(), ignored: Vec::new(), auto_post: false, max_reviews: 2, daily_post_limit: 10 }
    }

    pub fn from_row(row: Option<&Map<String, Value>>) -> Self {
        let Some(row) = row else { return Self::off() };
        let mut repos = Vec::new();
        let mut ignored = Vec::new();
        for entry in wire::text(row, "repos").split(|c: char| c == ',' || c.is_whitespace()) {
            let entry = entry.trim().trim_end_matches('/').to_ascii_lowercase();
            if entry.is_empty() || repos.contains(&entry) {
                continue;
            }
            if valid_repo(&entry) && repos.len() < MAX_REPOS {
                repos.push(entry);
            } else {
                ignored.push(entry);
            }
        }
        let bounded = |key: &str, default: i64, max: i64| match row.get(key).and_then(Value::as_i64) {
            Some(value) => value.clamp(0, max) as usize,
            None => default as usize,
        };
        Self {
            enabled: wire::flag(row, "enabled"),
            repos,
            ignored,
            auto_post: wire::flag(row, "auto_post"),
            max_reviews: bounded("max_reviews", 2, 5).max(1),
            daily_post_limit: bounded("daily_post_limit", 10, 50),
        }
    }

    pub fn from_input(input: &Value) -> Result<Self, String> {
        let rows = wire::rows(input, "settings")?;
        Ok(Self::from_row(rows.first()))
    }

    pub fn allows(&self, repo: &str) -> bool {
        self.repos.iter().any(|r| r == repo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repos_are_an_allowlist_of_plain_names() {
        let row = json!({"repos": "Gents-AI/packs, octo/repo\n../etc bad name foo/.. a/b/c", "enabled": true, "max_reviews": 99})
            .as_object()
            .cloned()
            .unwrap();
        let s = Settings::from_row(Some(&row));
        assert_eq!(s.repos, vec!["gents-ai/packs", "octo/repo"]);
        assert_eq!(s.ignored, vec!["../etc", "bad", "name", "foo/..", "a/b/c"]);
        assert_eq!(s.max_reviews, 5);
        assert!(s.enabled && !s.auto_post);
        assert!(!Settings::from_row(None).enabled);
    }
}
