use super::*;

fn sample_service(endpoint: &str) -> Value {
    json!({"endpoint": endpoint, "token": "a".repeat(64)})
}

#[test]
fn help_works_offline_for_every_topic() {
    for topic in ALLOWED_TOPICS {
        let out = run(&json!({"op": "help", "topic": topic})).unwrap();
        assert_eq!(out["response"]["status"], "ok", "topic={topic}: {out}");
        assert_eq!(out["response"]["code_executed"], false, "topic={topic}: {out}");
        assert!(out["response"]["next"].is_string(), "topic={topic}: {out}");
    }
    let default_help = run(&json!({"op": "help"})).unwrap();
    assert!(default_help["response"]["ops"].is_object());
    assert!(run(&json!({"op": "help", "topic": "nope"})).is_err());
}

#[test]
fn validation_rejects_invalid_inputs_without_service() {
    for bad in [
        json!([]),
        json!({"unknown": 1}),
        json!({"op": "shell"}),
        json!({"op": "call"}),
        json!({"op": "call", "tool": "../bad"}),
        json!({"op": "call", "tool": "BuildProject", "arguments": [1, 2]}),
        json!({"op": "doctor", "arguments": {}}),
        json!({"op": "doctor", "tool": "BuildProject"}),
        json!({"op": "tools", "probe": true}),
        json!({"op": "doctor", "topic": "setup"}),
        json!({"op": "doctor", "timeout_s": 0}),
        json!({"op": "doctor", "timeout_s": 481}),
        json!({"op": "doctor", "xcode_pid": 0}),
        json!({"op": "doctor", "session_id": "bad session!"}),
    ] {
        assert!(run(&bad).is_err(), "expected error for {bad}");
    }
}

#[test]
fn unavailable_service_degrades_gracefully() {
    let no_http = run(&json!({"op": "doctor"})).unwrap();
    assert_eq!(no_http["response"]["status"], "limited");
    assert_eq!(no_http["response"]["code_executed"], false);
    assert_eq!(no_http["response"]["next_call"], json!({"op": "help", "topic": "setup"}));

    let missing_service = run(&json!({"op": "tools", "http_calls": true})).unwrap();
    assert_eq!(missing_service["response"]["status"], "unavailable");
    assert_eq!(missing_service["response"]["code_executed"], false);

    let failed_service = run(&json!({
        "op": "call",
        "tool": "BuildProject",
        "http_calls": true,
        "service": {"status": "unavailable", "error": "python3 not found"}
    }))
    .unwrap();
    assert_eq!(failed_service["response"]["status"], "unavailable");
    assert_eq!(failed_service["response"]["reason"], "python3 not found");
    assert_eq!(failed_service["response"]["code_executed"], false);
}

#[test]
fn loopback_endpoint_and_token_are_strictly_validated() {
    let ok = run(&json!({
        "op": "call",
        "tool": "BuildProject",
        "arguments": {"tabIdentifier": "windowtab1"},
        "xcode_pid": 1234,
        "session_id": "sess-1",
        "timeout_s": 240,
        "http_calls": true,
        "service": sample_service("http://127.0.0.1:18766")
    }))
    .unwrap();
    let req = &ok["http_calls"]["requests"][0];
    assert_eq!(req["url"], "http://127.0.0.1:18766/call");
    assert_eq!(req["method"], "POST");
    let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["op"], "call");
    assert_eq!(body["tool"], "BuildProject");
    assert_eq!(body["xcode_pid"], 1234);
    assert_eq!(body["session_id"], "sess-1");
    assert_eq!(body["timeout_s"], 240);

    for bad_origin in [
        "http://example.com:18766",
        "https://127.0.0.1:18766",
        "http://127.0.0.1:0",
        "http://127.0.0.1:018766",
        "http://127.0.0.1:18766/mcp",
        "http://127.0.0.1:99999",
    ] {
        assert!(
            run(&json!({
                "op": "doctor",
                "http_calls": true,
                "service": sample_service(bad_origin)
            }))
            .is_err(),
            "{bad_origin}"
        );
    }

    assert!(
        run(&json!({
            "op": "doctor",
            "http_calls": true,
            "service": {"endpoint": "http://127.0.0.1:18766", "token": "short"}
        }))
        .is_err()
    );
}

#[test]
fn polling_and_image_parts_pass_through() {
    let running = run(&json!({
        "op": "call",
        "tool": "BuildProject",
        "http_calls": true,
        "service": sample_service("http://127.0.0.1:18766"),
        "state": {"submitted": true},
        "http_results": {
            "xcode": {
                "status": 202,
                "body": json!({"status": "running", "job": "b".repeat(32)}).to_string()
            }
        }
    }))
    .unwrap();
    let poll = &running["http_calls"]["requests"][0];
    assert_eq!(poll["method"], "GET");
    assert_eq!(
        poll["url"],
        format!("http://127.0.0.1:18766/jobs/{}", "b".repeat(32))
    );

    let completed_body = json!({
        "response": {"status": "ok", "tool": "RenderPreview"},
        "parts": [{"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"}]
    });
    let done = run(&json!({
        "op": "call",
        "tool": "RenderPreview",
        "http_calls": true,
        "service": sample_service("http://127.0.0.1:18766"),
        "state": {"submitted": true},
        "http_results": {
            "xcode": {
                "status": 200,
                "body": completed_body.to_string()
            }
        }
    }))
    .unwrap();
    assert_eq!(done, completed_body);
}

#[test]
fn transport_failure_after_submission_preserves_unknown_execution() {
    let err = run(&json!({
        "op": "call",
        "tool": "BuildProject",
        "http_calls": true,
        "service": sample_service("http://127.0.0.1:18766"),
        "state": {"submitted": true},
        "http_results": {"xcode": {"error": "request timed out"}}
    }))
    .unwrap_err();
    let out = failure(&json!({"state": {"submitted": true}}), err);
    assert_eq!(out["response"]["phase"], "transport");
    assert!(out["response"]["code_executed"].is_null());
}

#[test]
fn oversized_or_malformed_stdin_is_indeterminate() {
    let huge = vec![b' '; MAX_INPUT_BYTES + 1];
    let oversized = process_stdin(&huge);
    assert_eq!(oversized["response"]["status"], "error");
    assert_eq!(oversized["response"]["phase"], "transport");
    assert!(oversized["response"]["code_executed"].is_null());

    let malformed = process_stdin(b"{not-json");
    assert_eq!(malformed["response"]["status"], "error");
    assert_eq!(malformed["response"]["phase"], "transport");
    assert!(malformed["response"]["code_executed"].is_null());
}
