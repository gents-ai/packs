//! Unit tests of the script runtime, with the host fakes the conformance
//! replay shares.
use super::*;
use serde_json::json;
use std::cell::RefCell;

#[test]
fn scratch_computation_needs_no_host() {
    assert_eq!(
        run(
            &json!({"script": "return input.reduce((a,b) => a+b, 0)", "input": [1,2,3]}),
            |_| panic!("unexpected host call")
        )
        .unwrap(),
        6
    );
}

#[test]
fn script_errors_report_the_message() {
    for (script, message) in [
        ("throw new Error('specific failure')", "specific failure"),
        ("return (", "unexpected"),
    ] {
        let error = run(&json!({"script": script}), |_| {
            panic!("unexpected host call")
        })
        .unwrap_err();
        assert!(error.to_lowercase().contains(message), "{error}");
    }
}

pub(crate) type Calls = Rc<RefCell<Vec<Value>>>;

/// A host whose surface is `names`. It answers `describe` and `describe_all`
/// itself, records every other request as sent, and answers each call, alone
/// or as a member of a batch, with `answer`.
pub(crate) fn surface(
    names: &'static [&'static str],
    answer: impl Fn(&Value, usize) -> Value + 'static,
) -> (Calls, impl Fn(String) -> Result<String, HostError>) {
    let defs: Vec<Value> = names
        .iter()
        .map(|name| {
            json!({
                "name": name,
                "description": format!("describes {name}"),
                "parameters": {"type": "object"},
            })
        })
        .collect();
    rich_surface(defs, answer)
}

pub(crate) fn rich_surface(
    defs: Vec<Value>,
    answer: impl Fn(&Value, usize) -> Value + 'static,
) -> (Calls, impl Fn(String) -> Result<String, HostError>) {
    let calls = Calls::default();
    let seen = calls.clone();
    (calls, move |request| {
        let request: Value = serde_json::from_str(&request).unwrap();
        let answered = if request.get("describe_all") == Some(&Value::Bool(true)) {
            let mut sorted = defs.clone();
            sorted.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            json!({"result": sorted})
        } else {
            match request.get("describe") {
                Some(Value::Null) => {
                    let names: Vec<&str> =
                        defs.iter().map(|d| d["name"].as_str().unwrap()).collect();
                    json!({"result": names})
                }
                Some(name) => {
                    let target = name.as_str().unwrap();
                    match defs.iter().find(|d| d["name"].as_str() == Some(target)) {
                        Some(def) => json!({"result": def}),
                        None => {
                            json!({"error": format!("tool '{target}' is not in this request's granted tool surface")})
                        }
                    }
                }
                None => {
                    let before = seen.borrow().len();
                    seen.borrow_mut().push(request.clone());
                    match request.get("batch").and_then(Value::as_array) {
                        Some(members) => json!({"results": members
                                .iter()
                                .map(|member| answer(member, before))
                                .collect::<Vec<_>>()}),
                        None => answer(&request, before),
                    }
                }
            }
        };
        Ok(answered.to_string())
    })
}

#[test]
fn locals_survive_awaits_and_tools_are_opt_in() {
    let (calls, host) = surface(&["add"], |_, _| json!({"result": 2}));
    let result = run(&json!({"tool_calls": true, "script": "let n=7; for(let i=0;i<3;i++) n += await tools.add({i}); return n;"}), host).unwrap();
    assert_eq!(result, 13);
    assert_eq!(
        *calls.borrow(),
        [0, 1, 2].map(|i| json!({"tool_name": "add", "arguments": {"i": i}}))
    );
    for request in [
        json!({"script": "return [typeof tools, typeof listTools, typeof searchTools, typeof describeTool]"}),
        json!({"tool_calls": true, "with_tools": false, "script": "return [typeof tools, typeof listTools, typeof searchTools, typeof describeTool]"}),
    ] {
        assert_eq!(
            run(&request, |_| panic!("unexpected host call")).unwrap(),
            json!(["undefined", "undefined", "undefined", "undefined"])
        );
    }
}

#[test]
fn errors_are_catchable_and_sleep_uses_the_host() {
    let (calls, host) = surface(&["refused"], |request, _| {
        if request.get("sleep_ms").is_some() {
            json!({"result": null})
        } else {
            json!({"error": "denied"})
        }
    });
    let result = run(&json!({"tool_calls": true, "script": "try { await tools.refused({}); } catch(e) { await sleep(1); return e.message; }"}), host).unwrap();
    assert_eq!(result, "denied");
    assert_eq!(calls.borrow()[1], json!({"sleep_ms": 1}));
}

#[test]
fn one_script_waits_for_a_condition_then_applies_a_bulk_change() {
    let (calls, host) = surface(&["query", "write"], |request, before| {
        let result = if request["tool_name"] == "query" {
            json!({"ready": before > 1})
        } else {
            Value::Null
        };
        json!({"result": result})
    });
    let answer = run(
        &json!({"tool_calls": true, "script": r#"
            while (!(await tools.query({})).ready) await sleep(1);
            for (const path of ['a', 'b', 'c']) await tools.write({path, content: 'done'});
            return {changed: 3};
        "#}),
        host,
    )
    .unwrap();
    assert_eq!(answer, json!({"changed": 3}));
    let calls = calls.borrow();
    assert_eq!(calls.len(), 6);
    assert_eq!(calls[1], json!({"sleep_ms": 1}));
    assert_eq!(calls[5]["arguments"]["path"], "c");
}

#[test]
fn calls_started_together_reach_the_host_as_one_batch() {
    let (calls, host) = surface(&["read", "write"], |request, _| {
        match request["arguments"]["path"].as_str() {
            Some("missing") => json!({"error": "no such file"}),
            Some(path) => json!({"result": format!("contents of {path}")}),
            None => json!({"result": null}),
        }
    });
    let answer = run(
            &json!({"tool_calls": true, "script": r#"
            const [a, b] = await Promise.all(['a', 'b'].map(path => tools.read({path})));
            const settled = await Promise.allSettled([tools.read({path: 'missing'}), tools.read({path: 'c'}), sleep(5)]);
            const alone = await tools.read({path: 'd'});
            return {a, b, alone, settled: settled.map(s => s.status === 'fulfilled' ? s.value : s.reason.message)};
        "#}),
            host,
        )
        .unwrap();
    assert_eq!(
        answer,
        json!({"a": "contents of a", "b": "contents of b", "alone": "contents of d",
                "settled": ["no such file", "contents of c", null]})
    );
    let read = |path: &str| json!({"tool_name": "read", "arguments": {"path": path}});
    assert_eq!(
        *calls.borrow(),
        [
            json!({"batch": [read("a"), read("b")]}),
            json!({"batch": [read("missing"), read("c"), {"sleep_ms": 5}]}),
            read("d"),
        ]
    );
}

#[test]
fn an_old_host_or_malformed_batch_fails_with_a_named_protocol_error() {
    let error = run(
        &json!({"tool_calls": true, "script": "return Object.keys(tools);"}),
        |_| Ok(json!({"error": "expected {tool_name, arguments} or {sleep_ms}"}).to_string()),
    )
    .unwrap_err();
    assert!(
        error.contains("ScriptHostProtocolMismatch: describe"),
        "{error}"
    );
    for reply in [
        json!({"error": "expected {tool_name, arguments} or {sleep_ms}"}),
        json!({"results": []}),
    ] {
        let error = run(
            &json!({"script": "await Promise.all([sleep(0), sleep(0)]);"}),
            move |_| Ok(reply.to_string()),
        )
        .unwrap_err();
        assert!(
            error.contains("ScriptHostProtocolMismatch: batch"),
            "{error}"
        );
    }
}

#[test]
fn a_batch_host_error_preserves_the_hosts_own_diagnostic() {
    let error = run(
        &json!({"script": "await Promise.all([sleep(0), sleep(0)]);"}),
        |_| Ok(json!({"error": "TOO_LARGE: host request exceeds 1 MiB"}).to_string()),
    )
    .unwrap_err();
    assert!(error.contains("TOO_LARGE"), "{error}");
    assert!(!error.contains("ScriptHostProtocolMismatch"), "{error}");
}

#[test]
fn a_call_the_script_never_awaits_still_reaches_the_host() {
    for script in [
        "tools.write({path: 'a'}); return 1;",
        "tools.write({path: 'a'}); throw new Error('after the call');",
    ] {
        let (calls, host) = surface(&["write"], |_, _| json!({"result": null}));
        let outcome = run(&json!({"tool_calls": true, "script": script}), host);
        assert_eq!(
            *calls.borrow(),
            [json!({"tool_name": "write", "arguments": {"path": "a"}})],
            "{script}"
        );
        match outcome {
            Ok(value) => assert_eq!(value, 1, "{script}"),
            Err(error) => assert!(error.contains("after the call"), "{error}"),
        }
    }
}

#[test]
fn the_surface_is_listed_and_described_without_spending_a_call() {
    let (calls, host) = surface(&["query", "write"], |_, _| {
        panic!("introspection made a tool call")
    });
    let answer = run(
        &json!({"tool_calls": true, "script": r#"
            return {
                names: Object.keys(tools),
                has: ['query' in tools, 'nope' in tools],
                types: [typeof tools.query, typeof tools.nope],
                same: tools.query === tools.query,
                name: tools.write.name,
                description: tools.write.description,
                parameters: tools.write.parameters,
                signature: tools.write.signature,
                example: tools.write.example,
                toolKeys: Object.keys(tools.write),
                awaited: (await tools) === tools,
                awaited_tool: (await tools.query) === tools.query,
            };
        "#}),
        host,
    )
    .unwrap();
    assert_eq!(
        answer,
        json!({
            "names": ["query", "write"],
            "has": [true, false],
            "types": ["function", "undefined"],
            "same": true,
            "name": "write",
            "description": "describes write",
            "parameters": {"type": "object"},
            "signature": "write(args?: Record<string, unknown>)",
            "example": "await tools.write({})",
            "toolKeys": ["name", "description", "parameters", "signature", "example"],
            "awaited": true,
            "awaited_tool": true,
        })
    );
    assert!(calls.borrow().is_empty());
}

#[test]
fn proxy_introspection_never_throws_and_exposes_real_keys_and_examples() {
    let defs = vec![
        json!({
            "name": "config",
            "description": "Manage config. List agents via [\"agent\",\"list\"].",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string", "enum": ["agent", "tools"]}},
                    "options": {"type": "object"}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "read_file",
            "description": "Read a file.",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }
        }),
    ];
    let (_, host) = rich_surface(defs, |_, _| panic!("introspection made a tool call"));
    let answer = run(
        &json!({"tool_calls": true, "script": r#"
            return {
                rootKeys: Object.keys(tools),
                cmdKeys: Object.keys(tools.config),
                subKeys: Object.keys(tools.config.agent),
                flatKeys: Object.keys(tools.read_file),
                flatSpread: {...tools.read_file},
                cmdExample: describeTool('config').example,
                flatExample: describeTool('read_file').example,
            };
        "#}),
        host,
    )
    .unwrap();
    assert_eq!(answer["rootKeys"], json!(["config", "read_file"]));
    assert_eq!(
        answer["cmdKeys"],
        json!([
            "name",
            "description",
            "parameters",
            "signature",
            "example",
            "agent",
            "tools"
        ])
    );
    assert_eq!(
        answer["subKeys"],
        json!(["name", "description", "parameters", "signature", "example"])
    );
    assert_eq!(
        answer["flatKeys"],
        json!(["name", "description", "parameters", "signature", "example"])
    );
    assert_eq!(answer["flatSpread"]["name"], "read_file");
    assert_eq!(
        answer["flatSpread"]["example"],
        "await tools.read_file({ path: \"...\" })"
    );
    assert_eq!(answer["cmdExample"], "await tools.config.agent()");
    assert_eq!(
        answer["flatExample"],
        "await tools.read_file({ path: \"...\" })"
    );
}

#[test]
fn proxy_coercion_and_console_logging_never_fire_phantom_host_calls() {
    let defs = vec![json!({
        "name": "config",
        "description": "Manage config.",
        "parameters": {
            "type": "object",
            "properties": {
                "argv": {"type": "array", "items": {"type": "string"}},
                "options": {"type": "object"}
            },
            "required": ["argv"]
        }
    })];
    let (calls, host) = rich_surface(
        defs.clone(),
        |request, _| json!({"result": {"seen": request["arguments"]}}),
    );
    let answer = run(
        &json!({"tool_calls": true, "script": r#"
            console.log(tools.config);
            console.log(tools.config.agent);
            const rootStr = String(tools.config);
            const subStr = String(tools.config.agent);
            const tmpl = `${tools.config}:${tools.config.agent}`;
            const jsonTools = JSON.stringify(tools);
            const jsonConfig = JSON.stringify(tools.config) ?? 'undefined';
            const entries = Object.entries(tools.config).map(([k]) => k);
            const forIn = [];
            for (const k in tools.config) forIn.push(k);
            const spread = {...tools.config};
            const applyResult = await tools.config.apply();
            return {
                rootStr, subStr, tmpl, jsonTools, jsonConfig,
                entries, forIn, spreadName: spread.name, applyResult
            };
        "#}),
        host,
    )
    .unwrap();
    assert_eq!(
        answer["console"],
        json!(["[tool config]", "[tool config.agent]"])
    );
    let result = &answer["result"];
    assert_eq!(result["rootStr"], "[tool config]");
    assert_eq!(result["subStr"], "[tool config.agent]");
    assert_eq!(result["tmpl"], "[tool config]:[tool config.agent]");
    assert_eq!(result["jsonTools"], "{}");
    assert_eq!(result["jsonConfig"], "undefined");
    assert_eq!(
        result["entries"],
        json!(["name", "description", "parameters", "signature", "example"])
    );
    assert_eq!(
        result["forIn"],
        json!(["name", "description", "parameters", "signature", "example"])
    );
    assert_eq!(result["spreadName"], "config");
    assert_eq!(
        *calls.borrow(),
        [json!({"tool_name": "config", "arguments": {"argv": ["apply"]}})],
        "only explicit tools.config.apply() may hit the host; coercion must emit zero calls"
    );
}

#[test]
fn probing_a_missing_tool_does_not_leak_stale_hint_into_later_errors() {
    let (_, host) = surface(&["query"], |_, _| json!({"result": {}}));
    let error = run(
            &json!({"tool_calls": true, "script": "if (tools.nope) {} await tools.query({}); const fn = undefined; return fn();"}),
            host,
        )
        .unwrap_err();
    assert!(error.contains("not a function"), "{error}");
    assert!(
        !error.contains("tools.nope"),
        "stale missing tool leaked: {error}"
    );
}

#[test]
fn wait_throws_clear_error_on_refusal_and_passes_request_id() {
    let defs = vec![json!({
        "name": "agent",
        "description": "Manage agent sessions.",
        "parameters": {
            "type": "object",
            "properties": {
                "argv": {"type": "array", "items": {"type": "string"}},
                "options": {"type": "object"}
            },
            "required": ["argv"]
        }
    })];
    let (_, host) = rich_surface(defs.clone(), |_, _| panic!("no host call on refusal"));
    let refused = run(
            &json!({"tool_calls": true, "script": r#"
            try {
                await wait({ok: false, message: "target 'missing' is not allowed", next_call: {tool: "agent", argv: ["list"]}});
            } catch (e) {
                return {name: e.name, message: e.message};
            }
        "#}),
            host,
        )
        .unwrap();
    assert_eq!(refused["name"], "Error");
    assert_eq!(
        refused["message"],
        "target 'missing' is not allowed; next_call: {\"tool\":\"agent\",\"argv\":[\"list\"]}"
    );

    let (calls, host) = rich_surface(defs, |request, _| {
        assert_eq!(request["arguments"]["options"]["request_id"], "r-77");
        json!({"result": {
            "ok": true,
            "session_id": "s-1",
            "view": "last",
            "request": {
                "request_id": "r-77",
                "lifecycle_state": "completed",
                "terminal_reason": null,
                "terminalized_at": "2026-12-01T00:00:00Z"
            },
            "messages": {"items": [{"role": "assistant", "text": "\"ok\"", "text_truncated": false}]}
        }})
    });
    let done = run(
            &json!({"tool_calls": true, "script": "return await wait({session_id: 's-1', request_id: 'r-77'});"}),
            host,
        )
        .unwrap();
    assert_eq!(done["reply"], "ok");
    assert_eq!(done["request_id"], "r-77");
    assert_eq!(
        *calls.borrow(),
        [
            json!({"tool_name": "agent", "arguments": {"argv": ["read", "s-1"], "options": {"view": "last", "request_id": "r-77"}}})
        ]
    );
}

#[test]
fn chainable_argv_proxy_supports_nested_segments_positional_args_options_and_non_thenable() {
    let defs = vec![
        json!({
            "name": "config",
            "description": "Read and update configuration. Copy agent_did from [\"agent\",\"list\"].",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}},
                    "options": {"type": "object", "additionalProperties": true}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "sessions",
            "description": "Inspect session transcripts.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}},
                    "options": {"type": "object"}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "read_file",
            "description": "Read a file.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"}
                },
                "required": ["path"]
            }
        }),
    ];
    let (calls, host) = rich_surface(
        defs,
        |request, _| json!({"result": {"seen": request["arguments"]}}),
    );
    let answer = run(
            &json!({"tool_calls": true, "script": r#"
            const direct = await tools.config({argv: ["agent", "list"]});
            const listed = await tools.config.agent.list();
            const created = await tools.config.agent.create({display_name: "Researcher"});
            const transcript = await tools.sessions.transcript("s-42", {limit: 20});
            const helped = await tools.config.help("agent");
            const hyphen = await tools.config["event-source"].list();
            const numeric = await tools.config.agent.get(7, true);
            const flatMissingSub = typeof tools.read_file.sub;
            const awaitedConfig = (await tools.config) === tools.config;
            const awaitedSub = typeof (await tools.config.agent) === 'function';
            const subThen = tools.config.agent.then === undefined;
            const subName = tools.config.agent.list.name;
            const configSig = tools.config.signature;
            const configEx = tools.config.example;
            const readSig = tools.read_file.signature;
            return {
                direct, listed, created, transcript, helped, hyphen, numeric,
                flatMissingSub, awaitedConfig, awaitedSub, subThen, subName, configSig, configEx, readSig
            };
        "#}),
            host,
        )
        .unwrap();
    assert_eq!(answer["flatMissingSub"], "undefined");
    assert_eq!(answer["awaitedConfig"], true);
    assert_eq!(answer["awaitedSub"], true);
    assert_eq!(answer["subThen"], true);
    assert_eq!(answer["subName"], "config.agent.list");
    assert_eq!(
            answer["configSig"],
            "config(args: { argv: string[]; options?: Record<string, unknown> }) /* also tools.config.<cmd>(...args, options?) */"
        );
    assert_eq!(answer["configEx"], "await tools.config.agent.list()");
    assert_eq!(answer["readSig"], "read_file(args: { path: string })");
    assert_eq!(
        *calls.borrow(),
        [
            json!({"tool_name": "config", "arguments": {"argv": ["agent", "list"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["agent", "list"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["agent", "create"], "options": {"display_name": "Researcher"}}}),
            json!({"tool_name": "sessions", "arguments": {"argv": ["transcript", "s-42"], "options": {"limit": 20}}}),
            json!({"tool_name": "config", "arguments": {"argv": ["help", "agent"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["event-source", "list"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["agent", "get", "7", "true"]}}),
        ]
    );
}

#[test]
fn chainable_argv_proxy_lifts_top_level_schema_props_and_omits_empty_options() {
    let defs = vec![
        json!({
            "name": "config",
            "description": "Manage config.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}},
                    "target_id": {"type": "string"},
                    "set": {"type": "object"},
                    "clear": {"type": "array", "items": {"type": "string"}},
                    "options": {"type": "object", "additionalProperties": true}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "db",
            "description": "Unified DefraDB tool.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}},
                    "options": {"type": "object", "additionalProperties": true}
                },
                "required": ["argv"]
            }
        }),
    ];
    let (calls, host) = rich_surface(
        defs,
        |request, _| json!({"result": {"seen": request["arguments"]}}),
    );
    run(
            &json!({"tool_calls": true, "script": r#"
            await tools.db.help({});
            await tools.config.schedule.create("s-1", {set: {cron: "*/5 * * * *"}});
            await tools.config.tools.update({target_id: "t1", set: {a: 1}, clear: ["x"]});
            await tools.db.query.find({collection: "Order", fields: ["id"]});
            await tools.config.schedule.update("s-1", {set: {enabled: false}, options: {dry_run: true}, argv: ["ignored"]});
            await tools.db.help({options: {}});
            return "ok";
        "#}),
            host,
        )
        .unwrap();
    assert_eq!(
        *calls.borrow(),
        [
            json!({"tool_name": "db", "arguments": {"argv": ["help"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["schedule", "create", "s-1"], "set": {"cron": "*/5 * * * *"}}}),
            json!({"tool_name": "config", "arguments": {"argv": ["tools", "update"], "target_id": "t1", "set": {"a": 1}, "clear": ["x"]}}),
            json!({"tool_name": "db", "arguments": {"argv": ["query", "find"], "options": {"collection": "Order", "fields": ["id"]}}}),
            json!({"tool_name": "config", "arguments": {"argv": ["schedule", "update", "s-1"], "set": {"enabled": false}, "options": {"dry_run": true}}}),
            json!({"tool_name": "db", "arguments": {"argv": ["help"]}}),
        ]
    );
}

#[test]
fn command_tools_accept_array_args_and_non_json_returns_coerce_to_null() {
    let defs = vec![
        json!({
            "name": "db",
            "description": "Unified DefraDB tool.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}},
                    "options": {"type": "object", "additionalProperties": true}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "config",
            "description": "Manage config.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}},
                    "target_id": {"type": "string"},
                    "set": {"type": "object"},
                    "clear": {"type": "array", "items": {"type": "string"}},
                    "options": {"type": "object", "additionalProperties": true}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "read_file",
            "description": "Read a file.",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }
        }),
    ];
    let (calls, host) = rich_surface(
        defs.clone(),
        |request, _| json!({"result": {"seen": request["arguments"]}}),
    );
    let answer = run(
            &json!({"tool_calls": true, "script": r#"
            await tools.db.help(['schema', 'collection']);
            await tools.db.query(['find'], {collection: 'Order', limit: 5});
            await tools.db(['help', 'schema']);
            await tools.db(['query', 'find'], {collection: 'Order', fields: ['id']});
            await tools.config(['schedule', 'create', 's-1'], {set: {cron: '*/5 * * * *'}, dry_run: true});
            await tools.config.agent.get([7, true]);
            await tools.read_file({path: 'a.txt'}, undefined);
            let flatArrErr;
            try { await tools.read_file(['a.txt']); } catch (e) { flatArrErr = e.message; }
            let badElemErr;
            try { await tools.db.help([{bad: 1}]); } catch (e) { badElemErr = e.message; }
            let badRootElem;
            try { await tools.db([{x: 1}]); } catch (e) { badRootElem = e.message; }
            let badRootTrailing;
            try { await tools.db(['help'], 'not-an-object'); } catch (e) { badRootTrailing = e.message; }
            let sparseRootErr;
            try { await tools.db(['help', , 'schema']); } catch (e) { sparseRootErr = e.message; }
            let sparseChainErr;
            try { await tools.db.help(['schema', , 'collection']); } catch (e) { sparseChainErr = e.message; }
            let extraObjArgErr;
            try { await tools.read_file({path: 'a.txt'}, 'extra'); } catch (e) { extraObjArgErr = e.message; }
            return {flatArrErr, badElemErr, badRootElem, badRootTrailing, sparseRootErr, sparseChainErr, extraObjArgErr};
        "#}),
            host,
        )
        .unwrap();
    assert!(
        answer["flatArrErr"]
            .as_str()
            .unwrap()
            .contains("a tool call expects an object of arguments"),
        "{answer}"
    );
    assert!(
        answer["badElemErr"]
            .as_str()
            .unwrap()
            .contains("expects leading primitive arguments"),
        "{answer}"
    );
    for key in ["badRootElem", "badRootTrailing", "sparseRootErr"] {
        assert!(
                answer[key]
                    .as_str()
                    .unwrap()
                    .contains("tools.db array form expects an array of primitive arguments and an optional options object"),
                "{key}: {answer}"
            );
    }
    assert!(
        answer["sparseChainErr"]
            .as_str()
            .unwrap()
            .contains("expects leading primitive arguments"),
        "{answer}"
    );
    assert!(
        answer["extraObjArgErr"]
            .as_str()
            .unwrap()
            .contains("a tool call accepts a single arguments object"),
        "{answer}"
    );
    assert_eq!(
        *calls.borrow(),
        [
            json!({"tool_name": "db", "arguments": {"argv": ["help", "schema", "collection"]}}),
            json!({"tool_name": "db", "arguments": {"argv": ["query", "find"], "options": {"collection": "Order", "limit": 5}}}),
            json!({"tool_name": "db", "arguments": {"argv": ["help", "schema"]}}),
            json!({"tool_name": "db", "arguments": {"argv": ["query", "find"], "options": {"collection": "Order", "fields": ["id"]}}}),
            json!({"tool_name": "config", "arguments": {"argv": ["schedule", "create", "s-1"], "set": {"cron": "*/5 * * * *"}, "options": {"dry_run": true}}}),
            json!({"tool_name": "config", "arguments": {"argv": ["agent", "get", "7", "true"]}}),
            json!({"tool_name": "read_file", "arguments": {"path": "a.txt"}}),
        ]
    );

    for script in [
        "return () => 1;",
        "return Symbol('x');",
        "return {toJSON() { return undefined; }};",
        "return tools.db;",
        "return undefined;",
    ] {
        let (_, host) = rich_surface(defs.clone(), |_, _| json!({"result": null}));
        let out = run(&json!({"tool_calls": true, "script": script}), host).unwrap();
        assert_eq!(out, Value::Null, "{script}");
    }

    let (_, host) = rich_surface(defs, |_, _| json!({"result": null}));
    let with_console = run(
        &json!({"tool_calls": true, "script": "console.log('hi'); return () => 1;"}),
        host,
    )
    .unwrap();
    assert_eq!(with_console, json!({"result": null, "console": ["hi"]}));

    let protocol_err = run(
        &json!({"tool_calls": true, "script": "return await tools.db(['help']);"}),
        |request| {
            let req: Value = serde_json::from_str(&request).unwrap();
            if req.get("describe") == Some(&Value::Null) {
                Ok(json!({"result": ["db"]}).to_string())
            } else {
                Ok(json!({"unexpected": true}).to_string())
            }
        },
    )
    .unwrap_err();
    assert!(
        protocol_err.contains("ScriptHostProtocolMismatch"),
        "{protocol_err}"
    );
}

#[test]
fn js_reserved_proxy_props_match_discover_constant() {
    let js_props = run(
        &json!({"script": "return [...__RESERVED_PROPS].sort();"}),
        |_| panic!("unexpected host call"),
    )
    .unwrap();
    let mut rust_props: Vec<&str> = discover::RESERVED_PROXY_PROPS.to_vec();
    rust_props.sort_unstable();
    assert_eq!(js_props, json!(rust_props));
}

#[test]
fn require_is_not_defined_surfaces_sandbox_hint() {
    // Compute-only call must not advertise ungranted tools.read/write/list_files.
    let error = run(
        &json!({"script": "const fs = require('fs'); return fs;"}),
        |_| panic!("unexpected host call"),
    )
    .unwrap_err();
    assert!(
        error.contains("tool calls are disabled on this compute-only request"),
        "{error}"
    );
    assert!(!error.contains("tools.read"), "{error}");

    // Full file surface names read, write, list_files.
    let (_, host) = surface(&["read", "write", "list_files"], |_, _| {
        panic!("unexpected tool call")
    });
    let error = run(
        &json!({"tool_calls": true, "script": "const fs = require('fs'); return fs;"}),
        host,
    )
    .unwrap_err();
    assert!(
        error.contains("Hint: Node's require()/fs are unavailable in the script sandbox; use await tools.read({path: ...}), tools.write(...), or tools.list_files({})."),
        "{error}"
    );

    // Partial file surface names only granted file tools.
    let (_, host) = surface(&["read", "db"], |_, _| panic!("unexpected tool call"));
    let error = run(
        &json!({"tool_calls": true, "script": "const fs = require('fs'); return fs;"}),
        host,
    )
    .unwrap_err();
    assert!(error.contains("await tools.read({path: ...})"), "{error}");
    assert!(!error.contains("tools.write"), "{error}");
    assert!(!error.contains("tools.list_files"), "{error}");

    // Surface without file tools states no file tools are granted and lists granted tools.
    let (_, host) = surface(&["db", "config"], |_, _| panic!("unexpected tool call"));
    let error = run(
        &json!({"tool_calls": true, "script": "const fs = require('fs'); return fs;"}),
        host,
    )
    .unwrap_err();
    assert!(
        error.contains("no file tools are granted on this request (granted tools: db, config)"),
        "{error}"
    );
    assert!(!error.contains("tools.read"), "{error}");
}

#[test]
fn argv_and_options_are_reserved_on_command_proxies() {
    let defs = vec![
        json!({
            "name": "db",
            "description": "Unified DefraDB tool.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}},
                    "options": {"type": "object"}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "config",
            "description": "Manage config.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}},
                    "options": {"type": "object"}
                },
                "required": ["argv"]
            }
        }),
    ];
    let (calls, host) = rich_surface(defs.clone(), |_, _| panic!("unexpected host call"));
    let inspection = run(
        &json!({"tool_calls": true, "script": r#"
            return {
                dbArgv: typeof tools.db.argv,
                dbOptions: typeof tools.db.options,
                chainArgv: typeof tools.db.query.argv,
                chainOptions: typeof tools.db.query.options,
                hasArgv: 'argv' in tools.db,
                hasOptions: 'options' in tools.db,
                hasChainArgv: 'argv' in tools.db.query,
                keys: Object.keys(tools.db),
            };
        "#}),
        host,
    )
    .unwrap();
    assert_eq!(
        inspection,
        json!({
            "dbArgv": "undefined",
            "dbOptions": "undefined",
            "chainArgv": "undefined",
            "chainOptions": "undefined",
            "hasArgv": false,
            "hasOptions": false,
            "hasChainArgv": false,
            "keys": ["name", "description", "parameters", "signature", "example"],
        })
    );
    assert!(calls.borrow().is_empty());

    for script in [
        "return await tools.db.argv(['schema', 'collection', 'list']);",
        "return await tools.db.options({collection: 'Order'});",
        "return await tools.db.query.argv(['find']);",
        "return await tools.config.argv(['agent', 'list']);",
    ] {
        let (calls, host) = rich_surface(defs.clone(), |_, _| panic!("unexpected host call"));
        let err = run(&json!({"tool_calls": true, "script": script}), host).unwrap_err();
        assert!(calls.borrow().is_empty(), "{script} hit host");
        assert!(err.contains("not a function"), "{script}: {err}");
        assert!(
            err.contains("is an argument key, not a subcommand"),
            "{script}: {err}"
        );
    }
}

#[test]
fn discovery_helper_promise_methods_do_not_emit_unknown_tool_hint() {
    let defs = vec![json!({
        "name": "db",
        "description": "Unified DefraDB tool.",
        "parameters": {
            "type": "object",
            "properties": {"argv": {"type": "array", "items": {"type": "string"}}},
            "required": ["argv"]
        }
    })];
    for script in [
        "return await tools.listTools().catch(e => []);",
        "return await listTools().catch(e => []);",
        "return await searchTools('db').catch(e => []);",
        "return await describeTool('db').then(d => d);",
    ] {
        let (_, host) = rich_surface(defs.clone(), |_, _| panic!("unexpected tool call"));
        let err = run(&json!({"tool_calls": true, "script": script}), host).unwrap_err();
        assert!(err.contains("not a function"), "{script}: {err}");
        assert!(
            !err.contains("tools.NAME"),
            "{script} leaked UNKNOWN_TOOL_HINT: {err}"
        );
        assert!(err.contains("is synchronous"), "{script}: {err}");
    }
}

#[test]
fn missing_script_and_tools_tdz_errors_surface_clear_hints() {
    let err = run(&json!({"with_tools": true}), |_| {
        panic!("unexpected host call")
    })
    .unwrap_err();
    assert!(
        err.starts_with("script must be a JavaScript string"),
        "{err}"
    );
    assert!(err.contains("\"script\""), "{err}");
    assert!(err.contains("\"discover\""), "{err}");
    assert!(err.contains("\"help\""), "{err}");

    let (_, host) = surface(&["config"], |_, _| panic!("unexpected tool call"));
    let err = run(
        &json!({"tool_calls": true, "script": "const tools = await tools.config({argv: ['agent', 'list']}); return tools;"}),
        host,
    )
    .unwrap_err();
    assert!(err.contains("tools is not initialized"), "{err}");
    assert!(err.contains("already a pre-bound global"), "{err}");
    assert!(err.contains("TDZ"), "{err}");
}

#[test]
fn help_answers_filter_to_enabled_and_granted_tools() {
    // Compute-only help does not touch host or leak file/run/background tools.
    let topics = run(&json!({"help": "topics"}), |_| {
        panic!("unexpected host call")
    })
    .unwrap();
    let topics_text = topics["text"].as_str().unwrap();
    assert!(topics_text.contains("compute-only"), "{topics_text}");
    assert!(!topics_text.contains("tools.read"), "{topics_text}");

    for topic in ["tools", "files", "runs", "background"] {
        let res = run(&json!({"help": topic}), |_| panic!("unexpected host call")).unwrap();
        assert!(
            res["text"].as_str().unwrap().contains("compute-only"),
            "{topic}: {res}"
        );
    }

    // Restricted surface with only db and read: topics shows tools + files, omits runs + background.
    let (_, host) = surface(&["db", "read"], |_, _| panic!("unexpected tool call"));
    let restricted_topics = run(&json!({"tool_calls": true, "help": "topics"}), host).unwrap();
    let text = restricted_topics["text"].as_str().unwrap();
    assert!(text.contains("- tools:"), "{text}");
    assert!(text.contains("- files:"), "{text}");
    assert!(!text.contains("- runs:"), "{text}");
    assert!(!text.contains("- background:"), "{text}");
    assert!(text.contains("db, read"), "{text}");

    let (_, host) = surface(&["db", "read"], |_, _| panic!("unexpected tool call"));
    let tools_help = run(&json!({"tool_calls": true, "help": "tools"}), host).unwrap();
    let tools_text = tools_help["text"].as_str().unwrap();
    assert!(
        tools_text.contains("Granted tools on this request: db, read"),
        "{tools_text}"
    );
    assert!(tools_text.contains("tools.db"), "{tools_text}");
    assert!(!tools_text.contains("tools.config"), "{tools_text}");
    assert!(!tools_text.contains("tools.sessions"), "{tools_text}");
    assert!(!tools_text.contains("`agent`"), "{tools_text}");
    assert!(!tools_text.contains("`process`"), "{tools_text}");

    let (_, host) = surface(&["db", "read"], |_, _| panic!("unexpected tool call"));
    let files_help = run(&json!({"tool_calls": true, "help": "files"}), host).unwrap();
    let files_text = files_help["text"].as_str().unwrap();
    assert!(files_text.contains("tools.read"), "{files_text}");
    assert!(!files_text.contains("tools.write"), "{files_text}");
    assert!(!files_text.contains("tools.edit"), "{files_text}");
    assert!(!files_text.contains("tools.list_files"), "{files_text}");

    let (_, host) = surface(&["db", "read"], |_, _| panic!("unexpected tool call"));
    let runs_help = run(&json!({"tool_calls": true, "help": "runs"}), host).unwrap();
    let runs_text = runs_help["text"].as_str().unwrap();
    assert!(
        runs_text.contains("No run-waiting tools are granted"),
        "{runs_text}"
    );
    assert!(!runs_text.contains("`agent`"), "{runs_text}");
    assert!(!runs_text.contains("`process`"), "{runs_text}");

    let (_, host) = surface(&["db", "read"], |_, _| panic!("unexpected tool call"));
    let bg_help = run(&json!({"tool_calls": true, "help": "background"}), host).unwrap();
    let bg_text = bg_help["text"].as_str().unwrap();
    assert!(
        bg_text.contains("Background script execution is not granted"),
        "{bg_text}"
    );
    assert!(!bg_text.contains("`process`"), "{bg_text}");

    // Process-only grants runs + background without mentioning agent or config.
    let (_, host) = surface(&["process"], |_, _| panic!("unexpected tool call"));
    let proc_runs = run(&json!({"tool_calls": true, "help": "runs"}), host).unwrap();
    let proc_runs_text = proc_runs["text"].as_str().unwrap();
    assert!(proc_runs_text.contains("`process`"), "{proc_runs_text}");
    assert!(!proc_runs_text.contains("`agent`"), "{proc_runs_text}");
    assert!(!proc_runs_text.contains("`config`"), "{proc_runs_text}");

    let (_, host) = surface(&["process"], |_, _| panic!("unexpected tool call"));
    let proc_bg = run(&json!({"tool_calls": true, "help": "background"}), host).unwrap();
    assert!(proc_bg["text"]
        .as_str()
        .unwrap()
        .contains("[\"spawn\",\"script\"]"));

    // Full surface exposes all 4 topics and keeps searchTools limit 8 + batch limit 4.
    const ALL: &[&str] = &[
        "agent",
        "config",
        "db",
        "edit",
        "glob",
        "grep",
        "list_files",
        "process",
        "read",
        "sessions",
        "write",
    ];
    let (_, host) = surface(ALL, |_, _| panic!("unexpected tool call"));
    let full_tools = run(&json!({"tool_calls": true, "help": "tools"}), host).unwrap();
    let full_tools_text = full_tools["text"].as_str().unwrap();
    assert!(
        full_tools_text.contains("default limit 8"),
        "{full_tools_text}"
    );
    assert!(
        full_tools_text.contains("up to four consecutive calls"),
        "{full_tools_text}"
    );
    assert!(
        full_tools_text.contains("tools.config.agent.list()"),
        "{full_tools_text}"
    );
    assert!(
        full_tools_text.contains("tools.sessions.transcript"),
        "{full_tools_text}"
    );
    assert!(
        full_tools_text.contains("tools.db.query.find"),
        "{full_tools_text}"
    );

    let (_, host) = surface(ALL, |_, _| panic!("unexpected tool call"));
    let full_files = run(&json!({"tool_calls": true, "help": "files"}), host).unwrap();
    let full_files_text = full_files["text"].as_str().unwrap();
    for tool in [
        "tools.read",
        "tools.write",
        "tools.edit",
        "tools.list_files",
        "tools.glob",
        "tools.grep",
    ] {
        assert!(
            full_files_text.contains(tool),
            "missing {tool}: {full_files_text}"
        );
    }
}

#[test]
fn kebab_dot_chain_reference_error_surfaces_bracket_and_camel_hint() {
    let defs = vec![json!({
        "name": "config",
        "description": "Manage config.",
        "parameters": {
            "type": "object",
            "properties": {
                "argv": {"type": "array", "items": {"type": "string"}},
                "options": {"type": "object"}
            },
            "required": ["argv"]
        }
    })];
    let (_, host) = rich_surface(defs.clone(), |_, _| panic!("unexpected tool call"));
    let err = run(
        &json!({"tool_calls": true, "script": "return await tools.config.event-source.list();"}),
        host,
    )
    .unwrap_err();
    assert!(
            err.contains("Hint: JavaScript parses 'tools.config.event-source' as subtraction (tools.config.event - source). Use bracket syntax tools.config[\"event-source\"] or camelCase tools.config.eventSource instead."),
            "{err}"
        );

    let (_, host) = rich_surface(defs.clone(), |_, _| panic!("unexpected tool call"));
    let err = run(
            &json!({"tool_calls": true, "script": "return await tools.config.agent-target.create({});"}),
            host,
        )
        .unwrap_err();
    assert!(
        err.contains("tools.config[\"agent-target\"]") && err.contains("tools.config.agentTarget"),
        "{err}"
    );

    let (_, host) = rich_surface(defs.clone(), |_, _| panic!("unexpected tool call"));
    let err = run(
        &json!({"tool_calls": true, "script": "return await tools.github-search({});"}),
        host,
    )
    .unwrap_err();
    assert!(
        err.contains("Use bracket syntax tools[\"github-search\"] instead.")
            && !err.contains("githubSearch"),
        "{err}"
    );

    // Normal subtraction, non-tools dot-subtraction, and quoted kebab strings must not trigger a false hint.
    for script in [
        "const obj = {count: 3}; return obj.count - missingVar;",
        "const order = {price: 10}; return order.price-discount;",
        "const s = 'tools.config.event-source'; return source;",
    ] {
        let (_, host) = rich_surface(defs.clone(), |_, _| panic!("unexpected tool call"));
        let err = run(&json!({"tool_calls": true, "script": script}), host).unwrap_err();
        assert!(!err.contains("Hint: JavaScript parses"), "{script}: {err}");
    }
}

#[test]
fn chain_normalizes_camel_and_snake_subresources_and_strips_duplicate_prefixes() {
    let defs = vec![
        json!({
            "name": "config",
            "description": "Manage config.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}},
                    "target_id": {"type": "string"},
                    "set": {"type": "object"},
                    "options": {"type": "object", "additionalProperties": true}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "db",
            "description": "Unified DefraDB tool.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}},
                    "options": {"type": "object", "additionalProperties": true}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "custom_cmd",
            "description": "Custom command tool with snake_case declared subcommand.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string", "enum": ["my_sub"]}},
                    "options": {"type": "object"}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "custom_kebab",
            "description": "Custom command tool with kebab-case declared subcommand.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string", "enum": ["event-source"]}},
                    "options": {"type": "object"}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "make",
            "description": "Run make targets (no declared enum).",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "npm",
            "description": "Run npm commands (no declared enum).",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["argv"]
            }
        }),
        json!({
            "name": "read_file",
            "description": "Read a file.",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }
        }),
    ];
    let (calls, host) = rich_surface(
        defs,
        |request, _| json!({"result": {"seen": request["arguments"]}}),
    );
    run(
        &json!({"tool_calls": true, "script": r#"
            await tools.config.eventSource.list();
            await tools.config.event_source.list();
            await tools.config.agentTarget.create("my_target", {display_name: "Helper"});
            await tools.config.agent_target.get("my_target");
            await tools.config.mcpService.list();
            await tools.config.pluginSource.get("my_plugin");
            await tools.config.datastoreSurface.list();
            await tools.db.p2p.enrollment.renewalPolicy({auto_renew: true});
            await tools.db.help.query.field_page();
            await tools.config.help.eventSource();
            await tools.config.help.page.sdk.useQuery();
            await tools.config.page.help.sdk.useQuery();
            await tools.custom_cmd.my_sub("keep_arg");
            await tools.custom_kebab.eventSource();
            await tools.make.build_all();
            await tools.npm.run.buildProd();
            await tools.read_file({path: "a_b.txt"});
            await tools.db.help(["help"]);
            await tools.config.help(["help"]);
            await tools.db.help(["help", "schema"]);
            await tools.db.query({argv: ["query", "find"], options: {collection: "Order"}});
            await tools.db.query({argv: ["find"], collection: "Order"});
            await tools.config.eventSource(["eventSource", "list"]);
            await tools.config.agent.get("agent");
            return "ok";
        "#}),
        host,
    )
    .unwrap();
    assert_eq!(
        *calls.borrow(),
        [
            json!({"tool_name": "config", "arguments": {"argv": ["event-source", "list"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["event-source", "list"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["agent-target", "create", "my_target"], "options": {"display_name": "Helper"}}}),
            json!({"tool_name": "config", "arguments": {"argv": ["agent-target", "get", "my_target"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["mcp-service", "list"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["plugin-source", "get", "my_plugin"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["datastore-surface", "list"]}}),
            json!({"tool_name": "db", "arguments": {"argv": ["p2p", "enrollment", "renewal-policy"], "options": {"auto_renew": true}}}),
            json!({"tool_name": "db", "arguments": {"argv": ["help", "query", "field_page"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["help", "event-source"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["help", "page", "sdk", "useQuery"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["page", "help", "sdk", "useQuery"]}}),
            json!({"tool_name": "custom_cmd", "arguments": {"argv": ["my_sub", "keep_arg"]}}),
            json!({"tool_name": "custom_kebab", "arguments": {"argv": ["event-source"]}}),
            json!({"tool_name": "make", "arguments": {"argv": ["build_all"]}}),
            json!({"tool_name": "npm", "arguments": {"argv": ["run", "buildProd"]}}),
            json!({"tool_name": "read_file", "arguments": {"path": "a_b.txt"}}),
            json!({"tool_name": "db", "arguments": {"argv": ["help"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["help"]}}),
            json!({"tool_name": "db", "arguments": {"argv": ["help", "schema"]}}),
            json!({"tool_name": "db", "arguments": {"argv": ["query", "find"], "options": {"collection": "Order"}}}),
            json!({"tool_name": "db", "arguments": {"argv": ["query", "find"], "options": {"collection": "Order"}}}),
            json!({"tool_name": "config", "arguments": {"argv": ["event-source", "list"]}}),
            json!({"tool_name": "config", "arguments": {"argv": ["agent", "get", "agent"]}}),
        ]
    );
}

#[test]
fn discovery_helpers_are_accessible_on_tools_proxy_without_shadowing_real_tools() {
    let defs = vec![json!({
        "name": "read_file",
        "description": "Read a file.",
        "parameters": {
            "type": "object",
            "properties": {"path": {"type": "string"}},
            "required": ["path"]
        }
    })];
    let (_, host) = rich_surface(defs, |_, _| panic!("no tool calls"));
    let answer = run(
        &json!({"tool_calls": true, "script": r#"
            return {
                sameList: tools.listTools === listTools,
                sameSearch: tools.searchTools === searchTools,
                sameDescribe: tools.describeTool === describeTool,
                listed: tools.listTools(),
                searched: tools.searchTools('file'),
                described: tools.describeTool('read_file').name,
                keys: Object.keys(tools),
            };
        "#}),
        host,
    )
    .unwrap();
    assert_eq!(answer["sameList"], true);
    assert_eq!(answer["sameSearch"], true);
    assert_eq!(answer["sameDescribe"], true);
    assert_eq!(answer["listed"][0]["name"], "read_file");
    assert_eq!(answer["searched"][0]["name"], "read_file");
    assert_eq!(answer["described"], "read_file");
    assert_eq!(answer["keys"], json!(["read_file"]));

    // If a real tool is named searchTools, tools.searchTools invokes the real tool.
    let (calls, host) = surface(&["searchTools"], |_, _| json!({"result": "real-tool"}));
    let shadowed = run(
            &json!({"tool_calls": true, "script": "return {called: await tools.searchTools({q: 'x'}), globalStillWorks: searchTools('search').length};"}),
            host,
        )
        .unwrap();
    assert_eq!(shadowed["called"], "real-tool");
    assert_eq!(shadowed["globalStillWorks"], 1);
    assert_eq!(
        *calls.borrow(),
        [json!({"tool_name": "searchTools", "arguments": {"q": "x"}})]
    );
}

#[test]
fn progressive_discovery_uses_one_host_call_and_zero_js_mode_matches_js_globals() {
    let defs = vec![
        json!({
            "name": "read_file",
            "description": "Read a UTF-8 file under workspace.\nMore details here.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "offset": {"type": "integer"},
                    "limit": {"type": "integer"}
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "config",
            "description": "Read or update agent configuration.",
            "parameters": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}},
                    "options": {"type": "object"}
                },
                "required": ["argv"]
            }
        }),
    ];
    let host_calls = Rc::new(Cell::new(0usize));
    let count_js = host_calls.clone();
    let defs_js = defs.clone();
    let js_answer = run(
        &json!({"tool_calls": true, "script": r#"
            const all = listTools();
            const filtered = listTools('file');
            const hits = searchTools('offset file');
            const desc = describeTool('config');
            return {
                all, filtered, hits, desc,
                offProxy: ['listTools' in tools, 'searchTools' in tools, 'describeTool' in tools],
            };
        "#}),
        move |request| {
            count_js.set(count_js.get() + 1);
            let request: Value = serde_json::from_str(&request).unwrap();
            assert_eq!(request, json!({"describe_all": true}));
            Ok(json!({"result": defs_js}).to_string())
        },
    )
    .unwrap();
    assert_eq!(
        host_calls.get(),
        1,
        "all discovery cached from one describe_all call"
    );
    assert_eq!(js_answer["offProxy"], json!([false, false, false]));
    assert_eq!(js_answer["desc"]["example"], "await tools.config.help()");

    let (_, zero_host) = rich_surface(defs.clone(), |_, _| panic!("no tool calls"));
    let zero_list = run(&json!({"tool_calls": true, "discover": "list"}), zero_host).unwrap();
    assert_eq!(zero_list, js_answer["all"]);

    let (_, zero_host) = rich_surface(defs.clone(), |_, _| panic!("no tool calls"));
    let zero_filtered = run(
        &json!({"tool_calls": true, "discover": "list file"}),
        zero_host,
    )
    .unwrap();
    assert_eq!(zero_filtered, js_answer["filtered"]);

    let (_, zero_host) = rich_surface(defs.clone(), |_, _| panic!("no tool calls"));
    let zero_search = run(
        &json!({"tool_calls": true, "discover": "search offset file"}),
        zero_host,
    )
    .unwrap();
    assert_eq!(zero_search, js_answer["hits"]);

    let (_, zero_host) = rich_surface(defs, |_, _| panic!("no tool calls"));
    let zero_desc = run(
        &json!({"tool_calls": true, "discover": "describe config"}),
        zero_host,
    )
    .unwrap();
    assert_eq!(zero_desc, js_answer["desc"]);
}

#[test]
fn discovery_falls_back_when_host_lacks_describe_all_or_catalog_exceeds_limit() {
    for err_msg in [
        "expected {tool_name, arguments} or {sleep_ms}, {describe} or {batch}: unknown field",
        "the tool catalog exceeds 1 MiB; describe tools individually",
    ] {
        let answer = run(&json!({"tool_calls": true, "discover": "list"}), move |request| {
                let request: Value = serde_json::from_str(&request).unwrap();
                let reply = if request.get("describe_all").is_some() {
                    json!({"error": err_msg})
                } else if request.get("describe") == Some(&Value::Null) {
                    json!({"result": ["read_file"]})
                } else {
                    json!({"result": {"name": "read_file", "description": "Read a file.", "parameters": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}}})
                };
                Ok(reply.to_string())
            })
            .unwrap();
        assert_eq!(
            answer,
            json!([{"name": "read_file", "summary": "Read a file.", "command": false}])
        );
    }
}

#[test]
fn self_healing_errors_give_one_turn_recovery_with_signature_and_example() {
    let defs = vec![
        json!({
            "name": "read_file",
            "description": "Read a file.",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }
        }),
        json!({
            "name": "write_file",
            "description": "Write a file.",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}, "content": {"type": "string"}},
                "required": ["path", "content"]
            }
        }),
    ];

    let (_, host) = rich_surface(defs.clone(), |_, _| panic!("unexpected tool call"));
    let error = run(
        &json!({"tool_calls": true, "script": "return await tools.read_fil({});"}),
        host,
    )
    .unwrap_err();
    assert!(error.contains("not a function"), "{error}");
    assert!(error.contains("closest matches: read_file"), "{error}");
    assert!(
        error.contains("read_file(args: { path: string })"),
        "{error}"
    );
    assert!(
        error.contains("Example: await tools.read_file({ path: \"...\" })"),
        "{error}"
    );

    let (_, host) = rich_surface(defs.clone(), |_, _| panic!("unexpected tool call"));
    let error = run(
        &json!({"tool_calls": true, "script": "return await tools.read_file.open('a.txt');"}),
        host,
    )
    .unwrap_err();
    assert!(
        error.contains("tools.read_file has no method 'open'"),
        "{error}"
    );
    assert!(
        error.contains("read_file(args: { path: string })"),
        "{error}"
    );
    assert!(
        error.contains("Example: await tools.read_file({ path: \"...\" })"),
        "{error}"
    );

    let (_, host) = rich_surface(defs.clone(), |_, _| panic!("unexpected tool call"));
    let error = run(
        &json!({"tool_calls": true, "script": "return describeTool('read_fil');"}),
        host,
    )
    .unwrap_err();
    assert!(error.contains("did you mean: read_file"), "{error}");
    assert!(
        error.contains("read_file(args: { path: string })"),
        "{error}"
    );
    assert!(
        error.contains("Example: await tools.read_file({ path: \"...\" })"),
        "{error}"
    );

    let (_, host) = rich_surface(defs.clone(), |_, _| panic!("unexpected tool call"));
    let error = run(
        &json!({"tool_calls": true, "script": "return await tools.read_file('a.txt');"}),
        host,
    )
    .unwrap_err();
    assert!(
        error.contains("read_file(args: { path: string })"),
        "{error}"
    );
    assert!(
        error.contains("Example: await tools.read_file({ path: \"...\" })"),
        "{error}"
    );

    let (_, host) = rich_surface(defs, |_, _| json!({"error": "missing field `path`"}));
    let message = run(
            &json!({"tool_calls": true, "script": "try { await tools.read_file({}); } catch (e) { return e.message; }"}),
            host,
        )
        .unwrap();
    let message = message.as_str().unwrap();
    assert!(message.starts_with("missing field `path`\n"), "{message}");
    assert!(
        message.contains("read_file(args: { path: string })"),
        "{message}"
    );
    assert!(
        message.contains("Example: await tools.read_file({ path: \"...\" })"),
        "{message}"
    );
    assert!(message.contains("describeTool(\"read_file\")"), "{message}");
}

#[test]
fn calling_a_name_off_the_surface_says_how_to_list_it() {
    let (calls, host) = surface(&["query"], |_, _| panic!("unexpected tool call"));
    let error = run(
        &json!({"tool_calls": true, "script": "return await tools.nope({});"}),
        host,
    )
    .unwrap_err();
    assert!(error.contains("not a function"), "{error}");
    assert!(error.contains("tools.nope"), "{error}");
    assert!(error.contains("listTools()"), "{error}");
    assert!(error.contains("Object.keys(tools)"), "{error}");
    assert!(calls.borrow().is_empty());
    let error = run(&json!({"script": "return undefined();"}), |_| {
        panic!("unexpected host call")
    })
    .unwrap_err();
    assert!(!error.contains("listTools()"), "{error}");
}

/// Answers `healthy` host calls, then reports the invocation stopped.
fn stops_after(
    healthy: usize,
) -> (
    Rc<RefCell<Vec<Value>>>,
    impl Fn(String) -> Result<String, HostError>,
) {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let seen = calls.clone();
    (calls, move |request| {
        let mut calls = seen.borrow_mut();
        calls.push(serde_json::from_str(&request).unwrap());
        if calls.len() > healthy {
            Err(HostError::Stopped)
        } else {
            Ok(json!({"result": null}).to_string())
        }
    })
}

#[test]
fn a_stopped_invocation_ends_a_script_that_never_calls_the_host() {
    for script in [
        "while (true) {}",
        "while (true) { try { while (true) {} } catch (e) {} finally { continue; } }",
        "while (true) { try { await (async () => { while (true) {} })(); } catch (e) {} }",
    ] {
        let (calls, host) = stops_after(3);
        let error = run(&json!({"script": script}), host).unwrap_err();
        assert_eq!(error, CANCELLED, "{script}");
        let calls = calls.borrow();
        assert_eq!(calls.len(), 4, "{script}");
        assert!(
            calls.iter().all(|call| call == &json!({"sleep_ms": 0})),
            "{script}"
        );
    }
}

#[test]
fn a_stopped_invocation_ends_a_script_that_catches_the_failed_call() {
    for script in [
        "while (true) { try { await sleep(1); } catch (e) {} }",
        "try { await sleep(1); } catch (e) { return e.message; }",
    ] {
        let (calls, host) = stops_after(0);
        let error = run(&json!({"script": script}), host).unwrap_err();
        assert_eq!(error, CANCELLED, "{script}");
        assert_eq!(*calls.borrow(), [json!({"sleep_ms": 1})], "{script}");
    }
}

#[test]
fn probes_are_rare_and_other_refusals_do_not_cancel() {
    let calls = Rc::new(Cell::new(0u32));
    let seen = calls.clone();
    let loops = 4 * PROBE_EVERY * 10_000;
    let answer = run(
        &json!({"script": format!("let n = 0; for (let i = 0; i < {loops}; i++) n++; return n;")}),
        move |_| {
            seen.set(seen.get() + 1);
            Err(HostError::Failed("refused".into()))
        },
    )
    .unwrap();
    assert_eq!(answer, loops);
    // QuickJS counts each backward jump and call, a few per iteration.
    assert!((4..=16).contains(&calls.get()), "{} probes", calls.get());
}

#[test]
#[ignore = "timing: prints the cost of the interrupt checks on a tight loop"]
fn measure_probe_overhead() {
    let script = "let n = 0; for (let i = 0; i < 100000000; i++) n++; return n;";
    for label in ["free host", "50us host"] {
        let calls = Rc::new(Cell::new(0u32));
        let seen = calls.clone();
        let slow = label != "free host";
        let started = std::time::Instant::now();
        run(&json!({"script": script}), move |_| {
            seen.set(seen.get() + 1);
            if slow {
                // A busy host, not a sleeping one: the cost is spent on this thread.
                let busy = std::time::Instant::now();
                while busy.elapsed() < std::time::Duration::from_micros(50) {
                    std::hint::spin_loop();
                }
            }
            Ok(json!({"result": null}).to_string())
        })
        .unwrap();
        eprintln!("{label}: {:?}, {} probes", started.elapsed(), calls.get());
    }
}
