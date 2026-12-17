//! The owner's settings: one ReviewerSettings document whose `config` is a
//! JSON object the page writes. The plugin never writes it. Every key,
//! type and bound comes from `spec.json`, the same spec the page
//! validates against, so the two cannot disagree. Unknown keys, wrong types
//! and out-of-range values are refused; nothing is silently repaired.
use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde_json::{json, Map, Value};

use crate::wire;

pub const SETTINGS_ID: &str = "default";
pub const FIELDS: &[&str] = &["settings_id", "enabled", "config", "updated_at"];

/// The settings spec the page renders and validates with; the plugin keeps
/// its own copy because it is built from its folder alone, and a test holds
/// the two identical.
const SPEC_SOURCE: &str = include_str!("../spec.json");

pub fn spec() -> &'static Value {
    static SPEC: OnceLock<Value> = OnceLock::new();
    SPEC.get_or_init(|| {
        let start = SPEC_SOURCE.find('{').expect("spec object");
        let end = SPEC_SOURCE.rfind('}').expect("spec object");
        serde_json::from_str(&SPEC_SOURCE[start..=end]).expect("spec.json holds one JSON object")
    })
}

fn global_fields() -> impl Iterator<Item = &'static Value> {
    spec()["groups"].as_array().into_iter().flatten().flat_map(|g| g["fields"].as_array().into_iter().flatten())
}

fn repo_fields() -> impl Iterator<Item = &'static Value> {
    spec()["repo_fields"].as_array().into_iter().flatten()
}

pub fn max_repos() -> usize {
    spec()["max_repos"].as_u64().unwrap_or(16) as usize
}

/// A repository name GitHub could hold: `owner/name`, nothing else.
pub fn valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else { return false };
    valid_login(owner)
        && (1..=100).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && name != "."
        && name != ".."
}

pub fn valid_login(login: &str) -> bool {
    (1..=39).contains(&login.len())
        && login.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !login.starts_with('-')
}

fn valid_team(team: &str) -> bool {
    (1..=100).contains(&team.len())
        && team.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !team.starts_with('-')
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 200
        && !path.starts_with('/')
        && !path.contains('\\')
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

/// A local working tree: an absolute folder, never the filesystem root.
fn valid_dir(path: &str) -> bool {
    path.starts_with('/')
        && path.len() > 1
        && path.len() <= 400
        && !path.contains('\\')
        && path.trim_end_matches('/').split('/').skip(1).all(|part| !part.is_empty() && part != "." && part != "..")
}

fn check_item(kind: &str, item: &Value, key: &str) -> Result<(), String> {
    let Some(text) = item.as_str() else { return Err(format!("{key} holds a value that is not text")) };
    let ok = match kind {
        "login" => valid_login(text),
        "team" => valid_team(text),
        "path" => valid_path(text),
        "dir" => valid_dir(text),
        "glob" => !text.is_empty() && text.len() <= 200 && !text.starts_with('/'),
        _ => !text.trim().is_empty() && text.len() <= 200,
    };
    if ok {
        Ok(())
    } else {
        Err(format!("{key} holds {text:?}, which is not a valid {kind}"))
    }
}

fn check(field: &Value, value: &Value, at: &str) -> Result<(), String> {
    let key = format!("{at}{}", field["key"].as_str().unwrap_or_default());
    match field["type"].as_str().unwrap_or_default() {
        "bool" => value.as_bool().map(|_| ()).ok_or(format!("{key} must be true or false")),
        "int" => {
            let n = value.as_i64().filter(|_| value.is_i64() || value.is_u64()).ok_or(format!("{key} must be a whole number"))?;
            let (min, max) = (field["min"].as_i64().unwrap_or(i64::MIN), field["max"].as_i64().unwrap_or(i64::MAX));
            if n < min || n > max {
                return Err(format!("{key} must be between {min} and {max}"));
            }
            Ok(())
        }
        "number" => {
            let n = value.as_f64().ok_or(format!("{key} must be a number"))?;
            let (min, max) = (field["min"].as_f64().unwrap_or(f64::MIN), field["max"].as_f64().unwrap_or(f64::MAX));
            if !(min..=max).contains(&n) {
                return Err(format!("{key} must be between {min} and {max}"));
            }
            Ok(())
        }
        "enum" => {
            let text = value.as_str().ok_or(format!("{key} must be text"))?;
            let values: Vec<&str> = field["values"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            if values.contains(&text) {
                Ok(())
            } else {
                Err(format!("{key} must be one of {}", values.join(", ")))
            }
        }
        "login" => {
            let text = value.as_str().ok_or(format!("{key} must be text"))?;
            if text.is_empty() || valid_login(text) {
                Ok(())
            } else {
                Err(format!("{key} is not a GitHub login"))
            }
        }
        "repo" => {
            let text = value.as_str().ok_or(format!("{key} must be text"))?;
            if valid_repo(text) {
                Ok(())
            } else {
                Err(format!("{key} {text:?} is not owner/name"))
            }
        }
        "text" => {
            let text = value.as_str().ok_or(format!("{key} must be text"))?;
            let max = field["max_length"].as_u64().unwrap_or(4000) as usize;
            if text.len() > max {
                return Err(format!("{key} is longer than {max} characters"));
            }
            Ok(())
        }
        "list" => {
            let items = value.as_array().ok_or(format!("{key} must be a list"))?;
            let max = field["max_items"].as_u64().unwrap_or(20) as usize;
            if items.len() > max {
                return Err(format!("{key} holds more than {max} items"));
            }
            let kind = field["item"].as_str().unwrap_or("text");
            for item in items {
                check_item(kind, item, &key)?;
            }
            let mut seen: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
            seen.sort_unstable();
            if seen.windows(2).any(|w| w[0].eq_ignore_ascii_case(w[1])) {
                return Err(format!("{key} names an item twice"));
            }
            Ok(())
        }
        "exceptions" => {
            let items = value.as_array().ok_or(format!("{key} must be a list"))?;
            let max = field["max_items"].as_u64().unwrap_or(20) as usize;
            if items.len() > max {
                return Err(format!("{key} holds more than {max} items"));
            }
            let mut seen = Vec::new();
            for item in items {
                let object = item.as_object().ok_or(format!("{key} items must be objects"))?;
                if object.keys().any(|k| k != "number" && k != "login") {
                    return Err(format!("{key} items take only number and login"));
                }
                let number = object.get("number").and_then(Value::as_u64).filter(|n| *n > 0).ok_or(format!("{key} needs a pull request number"))?;
                let login = object.get("login").and_then(Value::as_str).filter(|l| valid_login(l)).ok_or(format!("{key} needs a GitHub login"))?;
                let entry = (number, login.to_ascii_lowercase());
                if seen.contains(&entry) {
                    return Err(format!("{key} lists a pull request twice"));
                }
                seen.push(entry);
            }
            Ok(())
        }
        other => Err(format!("{key} has an unknown type {other}")),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Repo {
    pub name: String,
    pub values: Map<String, Value>,
}

impl Repo {
    pub fn text(&self, key: &str) -> &str {
        self.values.get(key).and_then(Value::as_str).unwrap_or_default()
    }
    pub fn flag(&self, key: &str) -> bool {
        self.values.get(key).and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn list(&self, key: &str) -> Vec<String> {
        strings(self.values.get(key))
    }
    pub fn exception(&self, number: i64, login: &str) -> bool {
        self.values.get("review_author_exceptions").and_then(Value::as_array).into_iter().flatten().any(|e| {
            e["number"].as_i64() == Some(number) && e["login"].as_str().is_some_and(|l| l.eq_ignore_ascii_case(login))
        })
    }
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// Valid settings with every default filled in.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub values: Map<String, Value>,
    pub repos: Vec<Repo>,
}

impl Settings {
    pub fn off() -> Self {
        Self::parse(false, "{}").expect("defaults are valid")
    }

    /// The defaults merged under the owner's values, or why they are refused.
    pub fn parse(enabled: bool, config: &str) -> Result<Self, String> {
        let raw: Value = if config.trim().is_empty() { json!({}) } else { serde_json::from_str(config).map_err(|e| format!("the settings are not JSON: {e}"))? };
        let object = raw.as_object().ok_or("the settings must be a JSON object")?;
        let globals: BTreeMap<&str, &Value> = global_fields().map(|f| (f["key"].as_str().unwrap_or_default(), f)).collect();
        let mut values = Map::new();
        for (key, field) in &globals {
            values.insert((*key).to_owned(), field["default"].clone());
        }
        let mut repos = Vec::new();
        for (key, value) in object {
            if key == "repos" {
                continue;
            }
            let field = globals.get(key.as_str()).ok_or(format!("unknown setting {key}"))?;
            check(field, value, "")?;
            values.insert(key.clone(), value.clone());
        }
        let listed = object.get("repos").cloned().unwrap_or(json!([]));
        let listed = listed.as_array().ok_or("repos must be a list")?;
        if listed.len() > max_repos() {
            return Err(format!("at most {} repositories", max_repos()));
        }
        let fields: BTreeMap<&str, &Value> = repo_fields().map(|f| (f["key"].as_str().unwrap_or_default(), f)).collect();
        for entry in listed {
            let entry = entry.as_object().ok_or("each repository must be an object")?;
            let name = entry.get("name").and_then(Value::as_str).ok_or("each repository needs a name")?.to_ascii_lowercase();
            let at = format!("repos.{name}.");
            let mut repo_values = Map::new();
            for (key, field) in &fields {
                if *key != "name" {
                    repo_values.insert((*key).to_owned(), field["default"].clone());
                }
            }
            for (key, value) in entry {
                let field = fields.get(key.as_str()).ok_or(format!("unknown setting {at}{key}"))?;
                check(field, value, &at)?;
                if key != "name" {
                    repo_values.insert(key.clone(), value.clone());
                }
            }
            if repos.iter().any(|r: &Repo| r.name == name) {
                return Err(format!("repository {name} is listed twice"));
            }
            repos.push(Repo { name, values: repo_values });
        }
        let settings = Self { enabled, values, repos };
        settings.cross_checks()?;
        Ok(settings)
    }

    fn cross_checks(&self) -> Result<(), String> {
        let org = self.text("trusted_author_org").to_ascii_lowercase();
        if !self.list("trusted_author_teams").is_empty() && org.is_empty() {
            return Err("trusted_author_teams needs trusted_author_org".into());
        }
        for repo in &self.repos {
            if !repo.list("trusted_author_teams").is_empty() && org.is_empty() {
                return Err(format!("trusted_author_teams for {} needs trusted_author_org", repo.name));
            }
            let has_exceptions = repo.values.get("review_author_exceptions").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
            if has_exceptions && repo.name.split('/').next() != Some(org.as_str()) {
                return Err(format!("review_author_exceptions for {} need a repository owned by trusted_author_org", repo.name));
            }
        }
        if self.int("slice_max_changed_lines") > self.int("max_changed_lines") {
            return Err("slice_max_changed_lines cannot be above max_changed_lines".into());
        }
        Ok(())
    }

    pub fn from_row(row: Option<&Map<String, Value>>) -> Result<Self, String> {
        let Some(row) = row else { return Ok(Self::off()) };
        Self::parse(wire::flag(row, "enabled"), wire::text(row, "config"))
    }

    /// Settings as the plugin acts on them; invalid settings act as off and
    /// say why.
    pub fn from_input(input: &Value) -> (Self, Option<String>) {
        match wire::rows(input, "settings").and_then(|rows| Self::from_row(rows.first())) {
            Ok(settings) => (settings, None),
            Err(error) => (Self::off(), Some(format!("the settings are refused: {error}"))),
        }
    }

    pub fn int(&self, key: &str) -> i64 {
        self.values.get(key).and_then(Value::as_i64).unwrap_or_else(|| panic!("integer setting {key}"))
    }
    pub fn num(&self, key: &str) -> f64 {
        self.values.get(key).and_then(Value::as_f64).unwrap_or_else(|| panic!("number setting {key}"))
    }
    pub fn flag(&self, key: &str) -> bool {
        self.values.get(key).and_then(Value::as_bool).unwrap_or_else(|| panic!("boolean setting {key}"))
    }
    pub fn text(&self, key: &str) -> &str {
        self.values.get(key).and_then(Value::as_str).unwrap_or_else(|| panic!("text setting {key}"))
    }
    pub fn list(&self, key: &str) -> Vec<String> {
        strings(self.values.get(key))
    }
    pub fn usize(&self, key: &str) -> usize {
        self.int(key).max(0) as usize
    }

    pub fn repo(&self, name: &str) -> Option<&Repo> {
        self.repos.iter().find(|r| r.name.eq_ignore_ascii_case(name))
    }

    pub fn allows(&self, name: &str) -> bool {
        self.repo(name).is_some()
    }
}

pub fn query() -> Value {
    wire::data_query("settings", "ReviewerSettings", json!({ "settings_id": { "_eq": SETTINGS_ID } }), FIELDS, 1)
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_plugin_spec_is_the_page_spec() {
        let page = include_str!("../../../pages/reviewer/page.js");
        let start = page.find("export const SPEC = ").expect("the page holds the spec") + "export const SPEC = ".len();
        let end = page.find("// ---- end of spec ----").expect("the spec ends");
        let theirs: Value = serde_json::from_str(page[start..end].trim().trim_end_matches(';')).expect("the page's spec is JSON");
        assert_eq!(&theirs, spec());
    }

    use super::*;

    #[test]
    fn defaults_fill_in_and_every_spec_default_is_itself_valid() {
        let s = Settings::off();
        assert!(!s.enabled);
        assert_eq!(s.int("check_minutes"), 5);
        assert_eq!(s.num("min_confidence"), 0.7);
        assert!(!s.flag("auto_post"));
        for field in global_fields() {
            check(field, &field["default"], "").unwrap();
        }
        let repo = Settings::parse(true, r#"{"repos":[{"name":"Octo/Repo"}]}"#).unwrap();
        assert_eq!(repo.repos[0].name, "octo/repo");
        assert_eq!(repo.repos[0].text("scope"), "requested+mine");
        assert!(repo.repos[0].list("rule_files").contains(&"AGENTS.md".to_owned()));
    }

    #[test]
    fn unknown_keys_wrong_types_and_bounds_are_refused() {
        for (config, why) in [
            (r#"{"auto_approve":true}"#, "unknown setting auto_approve"),
            (r#"{"check_minutes":"5"}"#, "check_minutes must be a whole number"),
            (r#"{"check_minutes":0}"#, "check_minutes must be between 1 and 60"),
            (r#"{"min_confidence":1.5}"#, "min_confidence must be between"),
            (r#"{"request_changes_when":"always"}"#, "must be one of blockers, never"),
            (r#"{"repos":[{"name":"../etc"}]}"#, "is not owner/name"),
            (r#"{"repos":[{"name":"a/b","post_as":"owner"}]}"#, "unknown setting repos.a/b.post_as"),
            (r#"{"repos":[{"name":"a/b"},{"name":"A/B"}]}"#, "listed twice"),
            (r#"{"trusted_author_teams":["core"]}"#, "needs trusted_author_org"),
            (r#"{"trusted_author_org":"acme","repos":[{"name":"other/x","review_author_exceptions":[{"number":1,"login":"bob"}]}]}"#, "owned by trusted_author_org"),
            (r#"{"repos":[{"name":"a/b","rule_files":["../secret"]}]}"#, "not a valid path"),
            (r#"{"skip_authors":["bob","Bob"]}"#, "names an item twice"),
            ("[1]", "must be a JSON object"),
        ] {
            let error = Settings::parse(true, config).unwrap_err();
            assert!(error.contains(why), "{config}: {error}");
        }
        let many: Vec<Value> = (0..17).map(|i| json!({"name": format!("o/r{i}")})).collect();
        assert!(Settings::parse(true, &json!({"repos": many}).to_string()).unwrap_err().contains("at most 16"));
    }

    #[test]
    fn invalid_settings_act_as_off() {
        let input = json!({"data_results": {"settings": {"result": {"rows": [{"enabled": true, "config": "{\"nope\":1}"}]}}}});
        let (settings, error) = Settings::from_input(&input);
        assert!(!settings.enabled);
        assert!(error.unwrap().contains("unknown setting nope"));
    }
}
