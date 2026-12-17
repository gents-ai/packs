//! Runs every plugin case file natively and compares it with its recorded
//! output. The same files run through the WebAssembly host under
//! `gents config pack test`, so a difference between the two is a bug in one of them.

use std::path::{Path, PathBuf};

use serde_json::Value;

fn case_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|d| d.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default();
    files.retain(|f| f.extension().is_some_and(|e| e == "json"));
    files.sort();
    files
}

fn run_case(path: &Path) -> Result<(), String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let case: Value = serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let want = case
        .get("expect")
        .ok_or_else(|| format!("{name} has no recorded output"))?;
    let got: Value = serde_json::from_str(&crate::run(&case["input"].to_string(), 0))
        .map_err(|e| format!("{name}: {e}"))?;
    if &got != want {
        return Err(format!("{name}: got {got}"));
    }
    Ok(())
}

#[test]
fn every_inbox_case_reproduces_its_recorded_output() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let files = case_files(&dir);
    assert!(
        files.len() >= 5,
        "{} has {} cases",
        dir.display(),
        files.len()
    );
    let failures: Vec<String> = files.iter().filter_map(|f| run_case(f).err()).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
