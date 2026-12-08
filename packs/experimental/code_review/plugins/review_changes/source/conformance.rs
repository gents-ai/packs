//! Replays the Lean decision models of `proofs/Packs/CodeReview.lean` against this plugin.
//! `proofs/families.schema.json` holds every case the models emit (each function over its
//! whole domain); each test below runs the plugin's own code on every case of one family and
//! takes its expectation from the model alone.
use super::*;
use serde_json::Map;

const SCHEMA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../../proofs/families.schema.json");
const PREFIX: &str = "packs_code_review_";
/// The families this file replays, one test each.
const REPLAYED: [&str; 6] = [
    "packs_code_review_candidate_admitted",
    "packs_code_review_minimum_budget",
    "packs_code_review_reply_judgement",
    "packs_code_review_spawn_action",
    "packs_code_review_start_decision",
    "packs_code_review_verdict_outcome",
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

/// Runs `production` on every case of the family `key` and compares its answer with the
/// model's. The cases must be the family's whole domain.
fn replay(key: &str, production: impl Fn(&Value) -> Value) {
    assert!(REPLAYED.contains(&key), "{key} is not listed in REPLAYED");
    let families = families();
    let family = families.get(key).unwrap_or_else(|| panic!("no family {key} in {SCHEMA}"));
    let cases = family["cases"].as_array().unwrap_or_else(|| panic!("family {key} has no cases"));
    let whole: usize = family["input"]["fields"].as_array().expect("input fields").iter().map(|field| domain(&field[1])).product();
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

#[test]
fn every_family_of_this_plugin_is_replayed() {
    let mut emitted: Vec<String> = families().keys().filter(|key| key.starts_with(PREFIX)).cloned().collect();
    emitted.sort();
    assert_eq!(emitted, REPLAYED, "the families of Packs.CodeReview and the replays here differ");
}

/// `Packs.CodeReview.minimumBudget`: the model's lens count and verifier cap are the plugin's,
/// and the budget the model derives from them is the one step 0 holds a run to.
#[test]
fn the_model_budget_is_the_plugin_budget() {
    let key = "packs_code_review_minimum_budget";
    assert!(REPLAYED.contains(&key), "{key} is not listed in REPLAYED");
    let families = families();
    let family = families.get(key).unwrap_or_else(|| panic!("no family {key} in {SCHEMA}"));
    let cases = family["cases"].as_array().unwrap_or_else(|| panic!("family {key} has no cases"));
    assert_eq!(cases.len(), 1, "{key}: the model emits the one shipped configuration");
    let (input, expected) = (&cases[0]["input"], &cases[0]["expected"]);
    assert_eq!(input["lenses"], json!(LENSES.len()), "{key}: the lens count");
    assert_eq!(input["max_verify"], json!(MAX_VERIFY), "{key}: the verifier cap");
    assert_eq!(expected, &json!(MIN_BUDGET), "{key} on {input}");
    // The same count from the plugin's own parts: recon, the scans, the verifiers and triage.
    assert_eq!(expected, &json!(1 + LENSES.len() + MAX_VERIFY + 1), "{key} on {input}");
}

/// Step 0 through `step`, at the bounds of each condition.
#[test]
fn start_decision() {
    replay("packs_code_review_start_decision", |input| {
        let budget = match (flag(input, "budget_in_range"), flag(input, "budget_covers")) {
            (true, true) => MIN_BUDGET,
            (true, false) => MIN_BUDGET - 1,
            (false, true) => MAX_BUDGET + 1,
            (false, false) => 0,
        };
        let spawns = if flag(input, "spawns_cover") { MIN_BUDGET } else { MIN_BUDGET - 1 };
        let output = step(json!({
            "agent_budget": budget,
            "caller": {"cwd": "/repo", "tool_call_id": "call_1"},
            "ceiling": {"max_live": 8, "remaining_spawns": spawns, "result_bytes": 65_536},
            "children": {},
            "pin": null,
        }));
        if output["fail"]["code"] == "workflow_invalid_input" {
            json!("reject")
        } else if let Some(message) = output["suspend"]["message"].as_str() {
            assert_eq!(output["effects"], Value::Null, "a paused start spawns nothing");
            match (message.contains("agent_budget"), message.contains("max_spawns")) {
                (true, false) => json!("pause_budget"),
                (false, true) => json!("pause_spawns"),
                _ => panic!("the pause names neither or both bounds: {message}"),
            }
        } else {
            assert_eq!(output["effects"]["spawn"][0]["slot"], "recon", "{output}");
            json!("recon")
        }
    });
}

#[test]
fn spawn_action_under_the_ceiling() {
    replay("packs_code_review_spawn_action", |input| {
        match spawn_action(flag(input, "has_pending"), flag(input, "has_room"), flag(input, "has_live")) {
            SpawnAction::Wait => json!("wait"),
            SpawnAction::Spawn => json!("spawn"),
            SpawnAction::Pause => json!("pause"),
        }
    });
}

/// One slot's reply through `Ctx::judge_fresh`, against the recon schema.
#[test]
fn reply_judgement_of_a_child() {
    let sha = "a".repeat(40);
    let conforming = json!({"base_sha": sha, "head_sha": sha, "base_tree": sha, "head_tree": sha, "name_only": "", "stat": ""});
    replay("packs_code_review_reply_judgement", |input| {
        let completed = flag(input, "completed");
        let text = if flag(input, "valid") {
            format!("```json\n{conforming}\n```")
        } else {
            "```json\n{\"base_sha\": 1}\n```".to_owned()
        };
        // A reply is cut when the host says so of the child or of the text it returned.
        let cuts: &[(bool, bool)] = if flag(input, "truncated") { &[(true, false), (false, true), (true, true)] } else { &[(false, false)] };
        // A child that did not complete is one that ended otherwise, or was never spawned.
        let states: &[Option<&str>] = if completed { &[Some("completed")] } else { &[Some("failed"), Some("interrupted"), None] };
        let mut answers = Vec::new();
        for (child_cut, text_cut) in cuts {
            for state in states {
                let mut children = BTreeMap::new();
                if let Some(state) = state {
                    children.insert("recon".to_owned(), Child { state: (*state).into(), truncated: *child_cut, ..Child::default() });
                }
                let mut texts = BTreeMap::new();
                if flag(input, "readable") {
                    texts.insert("recon".to_owned(), ChildOutputSlice { text: text.clone(), truncated: *text_cut });
                }
                let mut carried = Carried::default();
                if flag(input, "exhausted") {
                    carried.corrections.insert("recon".into(), output_schema::MAX_CORRECTIONS);
                } else {
                    carried.corrections.insert("recon".into(), output_schema::MAX_CORRECTIONS - 1);
                }
                let ctx = Ctx {
                    input: JobStepInput { children, ..JobStepInput::default() },
                    args: Args::from(None),
                    budget: DEFAULT_BUDGET,
                    texts,
                    carried: RefCell::new(carried),
                };
                answers.push(match ctx.judge_fresh("recon", &recon_schema(), "recon") {
                    Judged::Ok(value) => {
                        assert_eq!(value, conforming);
                        "accepted"
                    }
                    Judged::Correct(message) => {
                        assert_eq!(message.slot, "recon");
                        "correct"
                    }
                    Judged::Failed(why) if why.contains("did not succeed") => "not_succeeded",
                    Judged::Failed(why) if why.contains("not readable") => "unreadable",
                    Judged::Failed(why) if why.contains("exceeded result_bytes") => "truncated",
                    Judged::Failed(why) if why.contains("never met the output_schema") => "gave_up",
                    Judged::Failed(why) => panic!("unclassified failure on {input}: {why}"),
                });
            }
        }
        assert!(answers.iter().all(|answer| *answer == answers[0]), "realizations disagree on {input}: {answers:?}");
        json!(answers[0])
    });
}

/// One candidate through `select_candidates`, at the confidence floor and the lens cap.
#[test]
fn candidate_admitted_by_a_scan() {
    let candidate = |slug: &str, path: &str, confidence: i64| {
        json!({"slug": slug, "title": "t", "path": path, "line": 3, "severity": "Major", "excerpt": "e", "impact": "i", "confidence": confidence})
    };
    replay("packs_code_review_candidate_admitted", |input| {
        let paths = vec!["src/lib.rs".to_owned()];
        // The candidates kept before the one under test: one short of the cap, or the cap; the
        // first shares the tested slug when the tested one is not fresh.
        let before = if flag(input, "under_cap") { MAX_CANDIDATES - 1 } else { MAX_CANDIDATES };
        let mut candidates: Vec<Value> = (0..before)
            .map(|i| {
                let slug = if i == 0 && !flag(input, "fresh") { "tested".to_owned() } else { format!("kept-{i}") };
                candidate(&slug, "src/lib.rs", 100)
            })
            .collect();
        let path = if flag(input, "path_changed") { "src/lib.rs" } else { "src/untouched.rs" };
        let confidence = if flag(input, "confident") { MIN_CONFIDENCE } else { MIN_CONFIDENCE - 1 };
        candidates.push(candidate("tested", path, confidence));
        let mut scans = vec![Ok(json!({"blocked": false, "blocker": "", "candidates": candidates}))];
        scans.resize(LENSES.len(), Ok(json!({"blocked": false, "blocker": "", "candidates": []})));
        let (kept, limitations) = select_candidates(&scans, &paths);
        assert!(limitations.is_empty());
        assert!(kept.len() == before || kept.len() == before + 1, "{kept:?}");
        json!(kept.len() == before + 1)
    });
}

/// One candidate's verdict through `verify_groups`, at the confidence floor.
#[test]
fn verdict_outcome_of_a_candidate() {
    let pin = Pin { base_sha: "b".into(), head_sha: "h".into(), base_tree: "bt".into(), head_tree: "ht".into() };
    replay("packs_code_review_verdict_outcome", |input| {
        let finding = json!({"finding_id": "correctness:a", "path": "p", "line": 1, "severity": "Major", "impact": "i", "lens": "correctness"});
        let groups = vec![Group { key: "p:1".into(), candidates: vec![finding] }];
        let confidence = if flag(input, "confident") { MIN_CONFIDENCE } else { MIN_CONFIDENCE - 1 };
        let evidence = if flag(input, "has_evidence") { " seen at L1 " } else { " \n " };
        let verdicts: Vec<Value> = match word(input, "verdict") {
            "missing" => vec![json!({"finding_id": "correctness:other", "verdict": "confirmed", "confidence": 100, "evidence": "x", "reasoning": "r"})],
            "other" => vec![json!({"finding_id": "correctness:a", "verdict": "uncertain", "confidence": confidence, "evidence": evidence, "reasoning": "r"})],
            verdict => vec![json!({"finding_id": "correctness:a", "verdict": verdict, "confidence": confidence, "evidence": evidence, "reasoning": "r"})],
        };
        let outputs = vec![Ok(json!({"base_tree": "bt", "head_tree": "ht", "verdicts": verdicts}))];
        let verified = verify_groups(&groups, &outputs, &pin);
        match (verified.confirmed.len(), verified.refuted, verified.unverified.len()) {
            (1, 0, 0) => json!("confirmed"),
            (0, 1, 0) => json!("refuted"),
            (0, 0, 1) => json!("unverified"),
            counts => panic!("the candidate is counted {counts:?} on {input}"),
        }
    });
}
