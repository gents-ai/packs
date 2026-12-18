//! Replays the Lean models of `proofs/Packs/Darwin.lean` against production
//! functions in `darwin`. Every case comes from `proofs/families.schema.json`.
use super::*;
use crate::commands::VerbClass;
use crate::safety::{
    DecisionOutcome, FastPathKind, Mode, RiskBucket, fast_path_eligible, mode_allows,
    risk_score_class, safety_verdict,
};

const SCHEMA: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../../proofs/families.schema.json"
);
const PREFIX: &str = "packs_darwin_";
const REPLAYED: [&str; 5] = [
    "packs_darwin_act_step",
    "packs_darwin_fast_path_eligible",
    "packs_darwin_mode_allows",
    "packs_darwin_risk_score_class",
    "packs_darwin_safety_verdict",
];

fn families() -> Map<String, Value> {
    let text =
        std::fs::read_to_string(SCHEMA).unwrap_or_else(|err| panic!("reading {SCHEMA}: {err}"));
    let schema: Value = serde_json::from_str(&text).expect("families.schema.json is JSON");
    schema["functions"].as_object().expect("functions").clone()
}

fn domain(shape: &Value) -> usize {
    match shape {
        Value::String(name) if name == "bool" => 2,
        shape => shape["values"]
            .as_array()
            .unwrap_or_else(|| panic!("no finite domain: {shape}"))
            .len(),
    }
}

fn replay(key: &str, production: impl Fn(&Value) -> Value) {
    assert!(REPLAYED.contains(&key), "{key} is not listed in REPLAYED");
    let families = families();
    let family = families
        .get(key)
        .unwrap_or_else(|| panic!("no family {key} in {SCHEMA}"));
    let cases = family["cases"]
        .as_array()
        .unwrap_or_else(|| panic!("family {key} has no cases"));
    let whole: usize = family["input"]["fields"]
        .as_array()
        .expect("input fields")
        .iter()
        .map(|field| domain(&field[1]))
        .product();
    assert_eq!(
        cases.len(),
        whole,
        "{key}: the cases are not the whole domain"
    );
    for case in cases {
        let input = &case["input"];
        assert_eq!(production(input), case["expected"], "{key} on {input}");
    }
}

fn flag(input: &Value, field: &str) -> bool {
    input[field]
        .as_bool()
        .unwrap_or_else(|| panic!("{field} is not a bool in {input}"))
}

fn word<'a>(input: &'a Value, field: &str) -> &'a str {
    input[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} is not a string in {input}"))
}

fn parse_verb_class(name: &str) -> VerbClass {
    match name {
        "element_act" => VerbClass::ElementAct,
        "pointer_act" => VerbClass::PointerAct,
        "keyboard_act" => VerbClass::KeyboardAct,
        "open_app" => VerbClass::OpenApp,
        "wait" => VerbClass::Wait,
        other => panic!("unknown verb_class {other}"),
    }
}

fn parse_mode(name: &str) -> Mode {
    match name {
        "dry_run" => Mode::DryRun,
        "background" => Mode::Background,
        "drive" => Mode::Drive,
        other => panic!("unknown mode {other}"),
    }
}

fn parse_phase(name: &str) -> ActPhase {
    match name {
        "start" => ActPhase::Start,
        "inspected" => ActPhase::Inspected,
        "decided" => ActPhase::Decided,
        "executed" => ActPhase::Executed,
        other => panic!("unknown phase {other}"),
    }
}

fn parse_decision_outcome(name: &str) -> DecisionOutcome {
    match name {
        "not_needed" => DecisionOutcome::NotNeeded,
        "low_risk" => DecisionOutcome::LowRisk,
        "high_risk" => DecisionOutcome::HighRisk,
        "malformed" => DecisionOutcome::Malformed,
        "unavailable" => DecisionOutcome::Unavailable,
        other => panic!("unknown decision outcome {other}"),
    }
}

#[test]
fn every_family_of_this_plugin_is_replayed() {
    let mut emitted: Vec<String> = families()
        .keys()
        .filter(|key| key.starts_with(PREFIX))
        .cloned()
        .collect();
    emitted.sort();
    assert_eq!(
        emitted, REPLAYED,
        "the families of Packs.Darwin and the replays here differ"
    );
}

#[test]
fn mode_allows_conforms() {
    replay("packs_darwin_mode_allows", |input| {
        let mode = parse_mode(word(input, "mode"));
        let vc = parse_verb_class(word(input, "verb_class"));
        let drive = flag(input, "drive_allowed");
        json!(mode_allows(mode, vc, drive).as_str())
    });
}

#[test]
fn fast_path_eligible_conforms() {
    replay("packs_darwin_fast_path_eligible", |input| {
        let vc = parse_verb_class(word(input, "verb_class"));
        let kind = match word(input, "kind") {
            "other" => FastPathKind::Other,
            "safe_text_field" => FastPathKind::SafeTextField,
            "element_nav" => FastPathKind::ElementNav,
            "pointer_nav" => FastPathKind::PointerNav,
            other => panic!("unknown fast_path kind {other}"),
        };
        json!(fast_path_eligible(
            vc,
            kind,
            flag(input, "in_dialog"),
            flag(input, "is_password"),
            flag(input, "is_navigation_or_url"),
            flag(input, "has_newline_or_ctrl"),
            flag(input, "name_safe"),
            flag(input, "floor_risky"),
        ))
    });
}

#[test]
fn risk_score_class_conforms() {
    replay("packs_darwin_risk_score_class", |input| {
        let bucket = match word(input, "bucket") {
            "low" => RiskBucket::Low,
            "medium" => RiskBucket::Medium,
            "high" => RiskBucket::High,
            "invalid" => RiskBucket::Invalid,
            other => panic!("unknown risk bucket {other}"),
        };
        json!(risk_score_class(bucket, flag(input, "irreversible")).as_str())
    });
}

#[test]
fn safety_verdict_conforms() {
    replay("packs_darwin_safety_verdict", |input| {
        let decision = parse_decision_outcome(word(input, "decision"));
        json!(
            safety_verdict(
                flag(input, "hard_deny"),
                flag(input, "always_confirm"),
                flag(input, "is_password_target"),
                flag(input, "floor_risky"),
                flag(input, "backs_out"),
                flag(input, "fast_path"),
                decision,
                flag(input, "confirmed"),
            )
            .as_str()
        )
    });
}

#[test]
fn act_step_conforms() {
    replay("packs_darwin_act_step", |input| {
        let step = act_step(
            parse_mode(word(input, "mode")),
            parse_phase(word(input, "phase")),
            flag(input, "has_worker"),
            flag(input, "needs_inspect"),
            flag(input, "any_mode_refuse"),
            flag(input, "any_hard_deny"),
            flag(input, "any_needs_decision"),
            flag(input, "decision_available"),
            flag(input, "any_confirm"),
            flag(input, "worker_aborted"),
        );
        json!(step.as_str())
    });
}
