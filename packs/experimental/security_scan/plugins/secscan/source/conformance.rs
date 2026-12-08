//! Replays the Lean decision models of `proofs/Packs/SecurityScan.lean`
//! against this plugin. `proofs/families.schema.json` holds every case the
//! models emit (each function over its whole domain); each test below runs
//! the plugin's own code on every case of one family and takes its
//! expectation from the model alone.
use serde_json::{json, Map, Value};

use crate::matchers::{registry, NoiseTier};
use crate::payload::{best_tier, placement, Placement};
use crate::scan::{admits_extension, compile_patterns, scan_files, CandidateMatch, MAX_FILE_BYTES};
use crate::{run, FileCandidates};

const SCHEMA: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../../proofs/families.schema.json"
);
const PREFIX: &str = "packs_security_scan_";
/// The families this file replays, one test each.
const REPLAYED: [&str; 6] = [
    "packs_security_scan_admits_extension",
    "packs_security_scan_best_tier",
    "packs_security_scan_file_reported",
    "packs_security_scan_input_mode",
    "packs_security_scan_placement",
    "packs_security_scan_tier_precedes",
];

fn families() -> Map<String, Value> {
    let text = std::fs::read_to_string(SCHEMA).unwrap_or_else(|err| panic!("reading {SCHEMA}: {err}"));
    let schema: Value = serde_json::from_str(&text).expect("families.schema.json is JSON");
    schema["functions"].as_object().expect("functions").clone()
}

/// The number of values of one input field's wire shape.
fn domain(shape: &Value) -> usize {
    match shape {
        Value::String(name) if name == "bool" => 2,
        shape => shape["values"].as_array().unwrap_or_else(|| panic!("no finite domain: {shape}")).len(),
    }
}

/// Runs `production` on every case of the family `key` and compares its
/// answer with the model's. The cases must be the family's whole domain.
fn replay(key: &str, production: impl Fn(&Value) -> Value) {
    assert!(REPLAYED.contains(&key), "{key} is not listed in REPLAYED");
    let families = families();
    let family = families.get(key).unwrap_or_else(|| panic!("no family {key} in {SCHEMA}"));
    let cases = family["cases"].as_array().unwrap_or_else(|| panic!("family {key} has no cases"));
    let whole: usize = family["input"]["fields"]
        .as_array()
        .expect("input fields")
        .iter()
        .map(|field| domain(&field[1]))
        .product();
    assert_eq!(cases.len(), whole, "{key}: the cases are not the whole domain");
    for case in cases {
        let input = &case["input"];
        assert_eq!(production(input), case["expected"], "{key} on {input}");
    }
}

fn flag(input: &Value, field: &str) -> bool {
    input[field].as_bool().unwrap_or_else(|| panic!("{field} is not a bool in {input}"))
}

fn word<'a>(input: &'a Value, field: &str) -> &'a str {
    input[field].as_str().unwrap_or_else(|| panic!("{field} is not a string in {input}"))
}

/// The tier with this wire name, which is its payload label.
fn tier(label: &str) -> NoiseTier {
    [NoiseTier::Precise, NoiseTier::Normal, NoiseTier::Noisy]
        .into_iter()
        .find(|tier| tier.label() == label)
        .unwrap_or_else(|| panic!("no tier labelled {label}"))
}

#[test]
fn every_family_of_this_plugin_is_replayed() {
    let mut emitted: Vec<String> = families().keys().filter(|key| key.starts_with(PREFIX)).cloned().collect();
    emitted.sort();
    assert_eq!(emitted, REPLAYED, "the families of Packs.SecurityScan and the replays here differ");
}

#[test]
fn input_mode() {
    // A root holding one finding, so a scan of it is told from a scan of an
    // empty `files` list by its count.
    let root = std::env::temp_dir().join(format!("secscan-conformance-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("leak.rs"), "let api_key = \"sk_live_ABCDEF1234567890\";\n").unwrap();
    replay("packs_security_scan_input_mode", |input| {
        let mut call = Map::new();
        if flag(input, "has_root") {
            call.insert("root".into(), json!(root.to_str().unwrap()));
        }
        if flag(input, "has_files") {
            call.insert("files".into(), json!([]));
        }
        match run(&Value::Object(call).to_string()) {
            Ok(output) if output.candidate_files == 1 => json!("root"),
            Ok(output) => {
                assert_eq!(output.candidate_files, 0);
                json!("files")
            }
            Err(why) => {
                assert!(why.contains("exactly one of"), "{why}");
                json!("rejected")
            }
        }
    });
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn admits_extension_gate() {
    replay("packs_security_scan_admits_extension", |input| {
        let gated = flag(input, "gated");
        let matchers: Vec<_> = registry().iter().filter(|m| m.extensions.is_empty() != gated).collect();
        assert!(!matchers.is_empty(), "the registry has no matcher with gated = {gated}");
        // Every matcher of the registry on this side of the gate answers alike.
        let answers: Vec<bool> = matchers
            .iter()
            .map(|matcher| {
                let extension = match word(input, "extension") {
                    "absent" => None,
                    "listed" => Some(matcher.extensions.first().copied().unwrap_or("rs")),
                    "unlisted" => Some("unlisted-extension"),
                    other => panic!("unknown extension {other}"),
                };
                admits_extension(matcher, extension)
            })
            .collect();
        assert!(answers.iter().all(|answer| *answer == answers[0]), "matchers disagree on {input}");
        json!(answers[0])
    });
}

#[test]
fn file_reported() {
    let patterns = compile_patterns().unwrap();
    let cap = MAX_FILE_BYTES as usize;
    replay("packs_security_scan_file_reported", |input| {
        let mut content = if flag(input, "has_match") {
            "let api_key = \"sk_live_ABCDEF1234567890\";\n".to_owned()
        } else {
            "fn ok() {}\n".to_owned()
        };
        let size = match word(input, "size") {
            "within" => content.len(),
            "at_cap" => cap,
            "over" => cap + 1,
            other => panic!("unknown size {other}"),
        };
        content.push_str(&"\n".repeat(size - content.len()));
        assert_eq!(content.len(), size);
        let reported = scan_files(&patterns, vec![("src/config.rs".to_owned(), content)]);
        json!(!reported.is_empty())
    });
}

#[test]
fn tier_precedes() {
    replay("packs_security_scan_tier_precedes", |input| {
        json!(tier(word(input, "first")) <= tier(word(input, "second")))
    });
}

#[test]
fn best_tier_of_a_file() {
    replay("packs_security_scan_best_tier", |input| {
        // Worst tier first, so the answer is not the first candidate's.
        let matches = [("has_noisy", NoiseTier::Noisy), ("has_normal", NoiseTier::Normal), ("has_precise", NoiseTier::Precise)]
            .into_iter()
            .filter(|(field, _)| flag(input, field))
            .map(|(_, tier)| CandidateMatch { slug: "slug", tier, line: 1, excerpt: String::new() })
            .collect();
        let file = FileCandidates { path: "src/lib.rs".into(), matches };
        json!(best_tier(&file).label())
    });
}

#[test]
fn placement_under_the_cap() {
    replay("packs_security_scan_placement", |input| {
        match placement(flag(input, "overflowed"), flag(input, "fits")) {
            Placement::Full => json!("full"),
            Placement::Inventory => json!("inventory"),
        }
    });
}
