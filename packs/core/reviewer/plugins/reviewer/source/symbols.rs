//! Program-chosen context for the readers: the functions a slice changes,
//! the places that call them, and other functions that use the same key
//! types or write helpers as the added lines. The program finds them; the
//! reader decides what they mean.
use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Value};

use crate::slices::{test_path, ChangedFile};

pub const MAX_FUNCTIONS: usize = 6;
const SITES_PER_FUNCTION: usize = 3;
const BEFORE: usize = 3;
const AFTER: usize = 12;
pub const MAX_HELPERS: usize = 4;
const SITES_PER_HELPER: usize = 5;
const AROUND: usize = 3;
const TOO_COMMON: &[&str] = &["new", "default", "from", "into", "main", "run", "get", "set", "init", "drop", "clone", "fmt", "eq", "test", "build", "call", "apply", "next"];

fn definitions() -> &'static [Regex] {
    static R: OnceLock<Vec<Regex>> = OnceLock::new();
    R.get_or_init(|| {
        [
            r#"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?(?:extern\s+"[^"]*"\s+)?fn\s+([A-Za-z_]\w*)"#,
            r"^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s*\*?\s*([A-Za-z_$][\w$]*)",
            r"^\s*func\s+(?:\([^)]*\)\s*)?([A-Za-z_]\w*)",
            r"^\s*(?:async\s+)?def\s+([A-Za-z_]\w*)",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("a fixed pattern"))
        .collect()
    })
}

pub fn defined_name(line: &str) -> Option<String> {
    definitions().iter().find_map(|r| r.captures(line).map(|c| c[1].to_owned()))
}

fn extension(path: &str) -> &str {
    path.rsplit_once('.').map_or("", |(_, e)| e)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Function {
    pub name: String,
    pub path: String,
    pub line: usize,
}

/// Functions whose bodies hold a changed line, read from the head text.
pub fn changed_functions(files: &[&ChangedFile], text: &dyn Fn(&str) -> Option<String>) -> Vec<Function> {
    let mut out: Vec<Function> = Vec::new();
    for file in files {
        if file.status == "removed" {
            continue;
        }
        let Some(content) = text(&file.path) else { continue };
        let lines: Vec<&str> = content.lines().collect();
        for hunk in file.hunks() {
            for number in hunk.lines.iter().filter(|l| l.kind == '+').filter_map(|l| l.new) {
                let number = number as usize;
                for index in (number.saturating_sub(400)..number).rev() {
                    let Some(name) = lines.get(index).and_then(|l| defined_name(l)) else { continue };
                    if name.len() > 3 && !TOO_COMMON.contains(&name.as_str()) && !out.iter().any(|f| f.name == name) {
                        out.push(Function { name, path: file.path.clone(), line: index + 1 });
                    }
                    break;
                }
            }
        }
    }
    out
}

/// Key types and write helpers the added lines use, most used first.
pub fn state_helpers(files: &[&ChangedFile]) -> Vec<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"\b([A-Z][A-Za-z0-9_]*(?:Key|Index))::|\b([a-z_][a-z0-9_]*(?:key|index|put|delete|insert|write|store|remove)[a-z0-9_]*)\s*\(").expect("a fixed pattern"));
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for file in files.iter().filter(|f| !test_path(&f.path)) {
        for hunk in file.hunks() {
            for line in hunk.lines.iter().filter(|l| l.kind == '+') {
                if defined_name(&line.text).is_some() {
                    continue;
                }
                for c in re.captures_iter(&line.text) {
                    let name = c.get(1).or(c.get(2)).map(|m| m.as_str().to_owned()).unwrap_or_default();
                    if name.len() > 4 {
                        *counts.entry(name).or_default() += 1;
                    }
                }
            }
        }
    }
    let mut ranked: Vec<(String, usize)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    ranked.into_iter().map(|(n, _)| n).collect()
}

fn excerpt(lines: &[&str], line: usize, before: usize, after: usize) -> String {
    let from = line.saturating_sub(1 + before);
    let to = (line + after).min(lines.len());
    (from..to).map(|i| format!("{}: {}", i + 1, lines[i])).collect::<Vec<_>>().join("\n")
}

fn enclosing(lines: &[&str], line: usize) -> Option<String> {
    (line.saturating_sub(400)..line).rev().find_map(|i| lines.get(i).and_then(|l| defined_name(l)))
}

/// Call sites of the changed functions in the files given, callers in the
/// same language first and tests last.
pub fn callers(functions: &[Function], texts: &BTreeMap<String, String>) -> Value {
    let mut out = Vec::new();
    for f in functions.iter().take(MAX_FUNCTIONS) {
        let Ok(call) = Regex::new(&format!(r"\b{}\s*(::<[^>]*>)?\(", regex::escape(&f.name))) else { continue };
        let mut sites: Vec<(bool, String, usize, String)> = Vec::new();
        for (path, text) in texts.iter().filter(|(p, _)| extension(p) == extension(&f.path)) {
            let lines: Vec<&str> = text.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                if call.is_match(line) && defined_name(line).as_deref() != Some(f.name.as_str()) {
                    sites.push((test_path(path), path.clone(), i + 1, excerpt(&lines, i + 1, BEFORE, AFTER)));
                }
            }
        }
        sites.sort_by_key(|s| s.0);
        let sites: Vec<Value> = sites.into_iter().take(SITES_PER_FUNCTION).map(|(_, path, line, excerpt)| json!({"path": path, "line": line, "excerpt": excerpt})).collect();
        if !sites.is_empty() {
            out.push(json!({"function": f.name, "defined_at": format!("{}:{}", f.path, f.line), "call_sites": sites}));
        }
    }
    Value::Array(out)
}

/// Functions the change did not touch that use the same helpers.
pub fn other_users(helpers: &[String], changed: &[Function], own_paths: &[String], texts: &BTreeMap<String, String>) -> Value {
    let changed: Vec<&str> = changed.iter().map(|f| f.name.as_str()).collect();
    let extensions: Vec<&str> = own_paths.iter().map(|p| extension(p)).collect();
    let mut out = Vec::new();
    for helper in helpers.iter().take(MAX_HELPERS) {
        let Ok(re) = Regex::new(&format!(r"\b{}\s*(::|\()", regex::escape(helper))) else { continue };
        let mut sites = Vec::new();
        let mut seen = Vec::new();
        for (path, text) in texts.iter().filter(|(p, _)| !test_path(p) && extensions.contains(&extension(p))) {
            let lines: Vec<&str> = text.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                if sites.len() >= SITES_PER_HELPER || !re.is_match(line) || defined_name(line).is_some() {
                    continue;
                }
                let Some(function) = enclosing(&lines, i + 1) else { continue };
                let key = format!("{path}#{function}");
                if changed.contains(&function.as_str()) || seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                sites.push(json!({"path": path, "function": function, "line": i + 1, "excerpt": excerpt(&lines, i + 1, AROUND, AROUND)}));
            }
        }
        if !sites.is_empty() {
            out.push(json!({"helper": helper, "used_unchanged_in": sites}));
        }
    }
    Value::Array(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, patch: &str) -> ChangedFile {
        ChangedFile { path: path.into(), previous: None, status: "modified".into(), patch: Some(patch.into()) }
    }

    #[test]
    fn changed_functions_callers_and_other_writers() {
        let lib = "pub fn repair_index(db: &Db) {\n    db.put_index_key(1);\n    db.put_index_key(2);\n}\n";
        let caller = "fn open(db: &Db) {\n    repair_index(db);\n    check_format(db)?;\n}\n";
        let sibling = "fn merge(db: &Db) {\n    db.put_index_key(9);\n}\n";
        let changed = file("src/lib.rs", "@@ -1,3 +1,4 @@\n pub fn repair_index(db: &Db) {\n     db.put_index_key(1);\n+    db.put_index_key(2);\n }");
        let text = |p: &str| (p == "src/lib.rs").then(|| lib.to_owned());
        let functions = changed_functions(&[&changed], &text);
        assert_eq!(functions, vec![Function { name: "repair_index".into(), path: "src/lib.rs".into(), line: 1 }]);
        let mut texts = BTreeMap::new();
        texts.insert("src/lib.rs".to_owned(), lib.to_owned());
        texts.insert("src/open.rs".to_owned(), caller.to_owned());
        texts.insert("src/merge.rs".to_owned(), sibling.to_owned());
        let found = callers(&functions, &texts);
        assert_eq!(found[0]["call_sites"][0]["path"], "src/open.rs");
        assert!(found[0]["call_sites"][0]["excerpt"].as_str().unwrap().contains("3:     check_format(db)?;"));
        let helpers = state_helpers(&[&changed]);
        assert_eq!(helpers, ["put_index_key"]);
        let others = other_users(&helpers, &functions, &["src/lib.rs".into()], &texts);
        assert_eq!(others[0]["used_unchanged_in"][0]["function"], "merge");
    }
}
