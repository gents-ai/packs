//! Replays the Lean model of this plugin (`proofs/Packs/DynamicWorkflows.lean`)
//! against `step_with`: every case of every family the model emits into
//! `proofs/families.schema.json`, with the expectation taken from the model.
use super::*;
use serde_json::json;

const SCRIPT: &str = "module.exports = (input) => ({})";
const HANDLE: &str = "rome";

/// The cases of the family `key`, as `(input, expected)`.
fn cases(key: &str) -> Vec<(Value, Value)> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../../../proofs/families.schema.json"
    );
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let schema: Value = serde_json::from_str(&text).expect("the family schema is JSON");
    let cases = schema["functions"][key]["cases"]
        .as_array()
        .unwrap_or_else(|| panic!("{key} is not a family of {path}; run `make proofs-regen`"));
    assert!(!cases.is_empty(), "{key} has no cases");
    cases
        .iter()
        .map(|case| (case["input"].clone(), case["expected"].clone()))
        .collect()
}

fn flag(input: &Value, name: &str) -> bool {
    input[name]
        .as_bool()
        .unwrap_or_else(|| panic!("{name} is a boolean of {input}"))
}

/// The step input a case describes.
fn step_input(case: &Value) -> Value {
    let mut input = json!({"args": {}});
    if flag(case, "script_present") {
        input["script"] = json!(SCRIPT);
    }
    input["pin"] = if flag(case, "step0") {
        Value::Null
    } else {
        json!({"script_id": "earlier", "agent_budget": 3, "handle": "earlier"})
    };
    if flag(case, "handle_present") {
        input["args"]["handle"] = json!(HANDLE);
    }
    input
}

/// The script output a case describes.
fn script_output(case: &Value) -> Value {
    let mut effects = json!({});
    if flag(case, "spawns") {
        effects["spawn"] =
            json!([{"slot": "s", "attempt": 0, "target": "t", "prompt": "p", "title": "t"}]);
    }
    if flag(case, "pinned") {
        effects["pin"] = json!({"script_id": "mine", "source_digest": "sha256:mine", "agent_budget": 1, "handle": "mine"});
    }
    json!({"effects": effects})
}

fn host_answer(case: &Value) -> Result<Value, HostError> {
    match case["host_answer"].as_str().expect("host_answer") {
        "output" => Ok(script_output(case)),
        "no_script" => Err(HostError::NoScript),
        "engine_failed" => Err(HostError::Engine("the script does not compile".into())),
        "bad_input" => Err(HostError::BadInput("not JSON".into())),
        "too_large" => Err(HostError::TooLarge),
        other => panic!("unknown host answer {other}"),
    }
}

/// The model's name for what a step ended with.
fn outcome(case: &Value, stepped: &Stepped) -> &'static str {
    let output = match stepped {
        Stepped::Trap(_) => return "trap",
        Stepped::Output(output) => output,
    };
    if let Some(failure) = output.get("fail") {
        assert_eq!(failure["code"], "workflow_invalid_input", "{output}");
        return match failure["message"].as_str() {
            Some(NO_SCRIPT_MESSAGE) => "invalid_no_script",
            Some(NO_HANDLE_MESSAGE) => "invalid_no_handle",
            other => panic!("unknown failure {other:?}"),
        };
    }
    let mut passed = script_output(case);
    if flag(case, "pinned") {
        // A pin the output carries is named after the script and otherwise kept.
        let digest = format!("{:x}", Sha256::digest(SCRIPT.as_bytes()));
        passed["effects"]["pin"]["script_id"] = json!(digest);
        passed["effects"]["pin"]["source_digest"] = json!(format!("sha256:{digest}"));
    }
    if *output == passed {
        return "pass_through";
    }
    assert_eq!(output["effects"]["pin"]["handle"], HANDLE, "{output}");
    let mut unpinned = output.clone();
    unpinned["effects"]
        .as_object_mut()
        .expect("effects")
        .remove("pin");
    assert_eq!(unpinned, passed, "a stamped pin is the only change");
    "stamp_pin"
}

#[test]
fn step_outcome_replays_the_model() {
    let cases = cases("packs_dynamic_workflows_step_outcome");
    assert_eq!(cases.len(), 2 * 5 * 16, "the whole domain is emitted");
    for (case, expected) in cases {
        let called = std::cell::Cell::new(false);
        let stepped = step_with(step_input(&case), |_| {
            called.set(true);
            host_answer(&case)
        });
        assert_eq!(outcome(&case, &stepped), expected, "{case}");
        assert_eq!(
            called.get(),
            flag(&case, "script_present"),
            "the host is asked exactly when the call has a script: {case}"
        );
    }
}

#[test]
fn pinned_budget_replays_the_model() {
    for (case, expected) in cases("packs_dynamic_workflows_pinned_budget") {
        let mut input = json!({"pin": null, "script": SCRIPT, "args": {"handle": HANDLE}});
        if !case["named"].is_null() {
            input["agent_budget"] = case["named"].clone();
        }
        let spawning = json!({"spawns": true, "pinned": false});
        let Stepped::Output(output) = step_with(input, |_| Ok(script_output(&spawning))) else {
            panic!("a spawning step 0 is output: {case}")
        };
        assert_eq!(output["effects"]["pin"]["agent_budget"], expected, "{case}");
    }
}
