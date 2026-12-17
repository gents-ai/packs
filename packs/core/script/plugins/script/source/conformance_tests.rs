//! Replays the Lean model of this plugin (`proofs/Packs/Script.lean`) against
//! `run` and `host_code`: every case of every family the model emits into
//! `proofs/families.schema.json`, with the expectation taken from the model.
//! No host here sleeps: a `sleep_ms` request is recorded and answered at once.
use super::*;
use crate::tests::rich_surface;
use serde_json::json;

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

/// Sets a request field from a model flag: left out, `false` or `true`.
fn set_flag(request: &mut Value, field: &str, flag: &Value) {
    match flag.as_str().expect("flag") {
        "absent" => {}
        "off" => request[field] = json!(false),
        "on" => request[field] = json!(true),
        other => panic!("unknown flag {other}"),
    }
}

fn tool(name: &str) -> Value {
    json!({
        "name": name,
        "description": format!("describes {name}"),
        "parameters": {"type": "object", "properties": {
            "argv": {"type": "array", "items": {"type": "string"}},
            "options": {"type": "object"},
        }},
    })
}

#[test]
fn mode_replays_the_model() {
    let cases = cases("packs_script_mode");
    assert_eq!(cases.len(), 2 * 4 * 2, "the whole domain is emitted");
    for (case, expected) in cases {
        let mut request = json!({"tool_calls": true});
        if case["help_is_text"] == true {
            request["help"] = json!("topics");
        }
        match case["discover"].as_str().expect("discover") {
            "absent" => {}
            "null" => request["discover"] = Value::Null,
            "text" => request["discover"] = json!("list"),
            "other" => request["discover"] = json!(7),
            other => panic!("unknown discover {other}"),
        }
        if case["script_is_text"] == true {
            request["script"] = json!("return 'ran'");
        }
        let (_, host) = rich_surface(vec![tool("probe")], |_, _| json!({"result": null}));
        let mode = match run(&request, host) {
            Ok(answer) if answer["help"] == "topics" => "help",
            Ok(answer) if answer == "ran" => "run",
            Ok(answer) if answer[0]["name"] == "probe" => "discover",
            Err(error) if error.starts_with("discover must be a string") => "discover_invalid",
            Err(error) if error.starts_with("script must be a JavaScript string") => {
                "script_invalid"
            }
            other => panic!("{case}: unexpected {other:?}"),
        };
        assert_eq!(mode, expected, "{case}");
    }
}

#[test]
fn tools_enabled_replays_the_model() {
    let cases = cases("packs_script_tools_enabled");
    assert_eq!(cases.len(), 3 * 3, "the whole domain is emitted");
    for (case, expected) in cases {
        let mut request = json!({
            "script": "return [typeof tools, typeof listTools, typeof searchTools, typeof describeTool].every(kind => kind !== 'undefined')"
        });
        set_flag(&mut request, "tool_calls", &case["tool_calls"]);
        set_flag(&mut request, "with_tools", &case["with_tools"]);
        let (_, host) = rich_surface(vec![tool("probe")], |_, _| json!({"result": null}));
        assert_eq!(run(&request, host).unwrap(), expected, "{case}");
        // Discovery without JavaScript is open exactly when the tools are.
        request["discover"] = json!("list");
        let (_, host) = rich_surface(vec![tool("probe")], |_, _| json!({"result": null}));
        assert_eq!(run(&request, host).is_ok(), expected, "{case}");
    }
}

#[test]
fn console_lines_replays_the_model() {
    for (case, expected) in cases("packs_script_console_lines") {
        let request = json!({
            "script": "for (const chars of input) console.log('x'.repeat(chars)); return 1;",
            "input": case["line_chars"],
        });
        let answer = run(&request, |_| panic!("unexpected host call")).unwrap();
        let printed: Vec<&str> = match answer.get("console") {
            Some(lines) => {
                assert_eq!(answer["result"], 1, "{case}");
                let lines = lines.as_array().expect("console lines");
                lines.iter().map(|line| line.as_str().unwrap()).collect()
            }
            None => {
                assert_eq!(answer, 1, "{case}");
                Vec::new()
            }
        };
        let omitted = printed
            .last()
            .and_then(|line| line.strip_prefix('('))
            .and_then(|line| line.strip_suffix(" more console lines omitted)"))
            .map(|count| count.parse::<u64>().expect("omitted count"));
        let kept = &printed[..printed.len() - usize::from(omitted.is_some())];
        assert_eq!(
            json!({"kept": kept.len(), "omitted": omitted.unwrap_or(0)}),
            expected,
            "{case}"
        );
        // The kept lines are the first printed ones, whole, within the budget.
        let chars: Vec<u64> = case["line_chars"]
            .as_array()
            .unwrap()
            .iter()
            .map(|chars| chars.as_u64().unwrap())
            .collect();
        let lengths: Vec<u64> = kept.iter().map(|line| line.len() as u64).collect();
        assert_eq!(lengths, chars[..kept.len()], "{case}");
        assert!(
            lengths.iter().sum::<u64>() <= CONSOLE_CHARS as u64,
            "{case}"
        );
    }
}

#[test]
fn process_wait_secs_replays_the_model() {
    for (case, expected) in cases("packs_script_process_wait_secs") {
        let (calls, host) = rich_surface(vec![tool("process")], |_, _| json!({"result": "done"}));
        let request = json!({
            "tool_calls": true,
            "script": "return await wait({tool_call_id: 't-1'}, {timeout_ms: input});",
            "input": case["timeout_ms"],
        });
        assert_eq!(run(&request, host).unwrap(), "done", "{case}");
        assert_eq!(
            *calls.borrow(),
            [json!({"tool_name": "process", "arguments": {
                "argv": ["wait", "t-1"],
                "options": {"timeout_secs": expected},
            }})],
            "{case}"
        );
    }
}

#[test]
fn agent_poll_sleeps_replays_the_model() {
    for (case, expected) in cases("packs_script_agent_poll_sleeps") {
        // A run that never ends: every read finds it running.
        let (calls, host) = rich_surface(vec![tool("agent")], |request, _| {
            if request.get("sleep_ms").is_some() {
                json!({"result": null})
            } else {
                json!({"result": {"request": {"lifecycle_state": "running", "terminalized_at": null}}})
            }
        });
        let request = json!({
            "tool_calls": true,
            "script": "try { return await wait({session_id: 's-1'}, {timeout_ms: input}); } catch (error) { return error.message; }",
            "input": case["timeout_ms"],
        });
        let answer = run(&request, host).unwrap();
        let timeout = &case["timeout_ms"];
        assert!(
            answer
                .as_str()
                .is_some_and(|text| text
                    .starts_with(&format!("the run is still running after {timeout} ms"))),
            "{case}: {answer}"
        );
        let calls = calls.borrow();
        let sleeps: Vec<Value> = calls
            .iter()
            .filter_map(|call| call.get("sleep_ms").cloned())
            .collect();
        assert_eq!(Value::Array(sleeps.clone()), expected, "{case}");
        // The run is read before each sleep and once more after the last.
        assert_eq!(calls.len(), 2 * sleeps.len() + 1, "{case}");
    }
}

#[test]
fn host_call_code_replays_the_model() {
    for (case, expected) in cases("packs_script_host_call_code") {
        let code = i32::try_from(case["code"].as_i64().expect("code")).expect("an i32 code");
        let read = match host_code(code) {
            HostCode::Stopped => "stopped",
            HostCode::TooLarge => "too_large",
            HostCode::Refused => "refused",
            HostCode::Answer(length) => {
                assert_eq!(i64::try_from(length), Ok(i64::from(code)), "{case}");
                "answer"
            }
        };
        assert_eq!(read, expected, "{case}");
    }
}
