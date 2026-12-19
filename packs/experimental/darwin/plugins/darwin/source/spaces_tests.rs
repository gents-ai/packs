//! Spaces / focus handling: `bring_to_front`, `restore_focus`, and structured
//! worker capture errors (`error_code`).

use super::*;

fn service() -> Value {
    json!({
        "endpoint": "http://127.0.0.1:18775",
        "token": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "platform": "macos"
    })
}

fn worker_body(req: &Value) -> Value {
    serde_json::from_str(req["http_calls"]["requests"][0]["body"].as_str().unwrap()).unwrap()
}

#[test]
fn observe_defaults_do_not_change_focus() {
    let out = run(&json!({
        "op": "observe",
        "target_app": "Calculator",
        "service": service(),
        "http_calls": true
    }))
    .unwrap();
    let body = worker_body(&out);
    assert_eq!(body["bring_to_front"], false);
    assert_eq!(body["restore_focus"], false);
}

#[test]
fn observe_forwards_bring_to_front_and_restore_focus() {
    let out = run(&json!({
        "op": "observe",
        "target_app": "Calculator",
        "private_mode": true,
        "bring_to_front": true,
        "restore_focus": true,
        "service": service(),
        "http_calls": true
    }))
    .unwrap();
    assert_eq!(
        out["http_calls"]["requests"][0]["url"],
        "http://127.0.0.1:18775/observe"
    );
    let body = worker_body(&out);
    assert_eq!(body["bring_to_front"], true);
    assert_eq!(body["restore_focus"], true);
    assert_eq!(body["private_mode"], true);
}

#[test]
fn focus_flags_must_be_booleans_even_in_dry_run() {
    for op in ["observe", "act"] {
        let err = run(&json!({
            "op": op,
            "mode": "dry_run",
            "lines": ["wait 10"],
            "bring_to_front": "yes",
            "service": service(),
            "http_calls": true
        }))
        .unwrap_err();
        assert!(
            err.contains("bring_to_front must be a boolean"),
            "{op}: {err}"
        );
    }
    let err = run(
        &json!({"op": "observe", "restore_focus": 1, "service": service(), "http_calls": true}),
    )
    .unwrap_err();
    assert!(err.contains("restore_focus must be a boolean"), "{err}");
}

#[test]
fn off_space_capture_failure_is_structured_with_next_call() {
    let worker = json!({
        "error_code": "window_off_space",
        "error": "window capture failed closed: Calculator window is not on the current Space",
        "hint": "macOS can only capture windows on the current Space. Re-call with bring_to_front: true",
        "capture_error": "no on-screen window for pid 42 in shareable content",
        "windows": [{"window_id": 7, "title": "Calculator", "on_current_space": false, "state": "off_space",
                     "frame": {"x": 0, "y": 0, "w": 230, "h": 408}}]
    });
    let out = run(&json!({
        "op": "observe",
        "target_app": "Calculator",
        "private_mode": true,
        "service": service(),
        "http_calls": true,
        "http_results": {"worker": {"status": 409, "body": worker.to_string()}}
    }))
    .unwrap();
    assert_eq!(out["ok"], false);
    assert_eq!(out["status"], "worker_error");
    assert_eq!(out["http_status"], 409);
    assert_eq!(out["error_code"], "window_off_space");
    assert_eq!(out["windows"][0]["on_current_space"], false);
    assert_eq!(
        out["next_call"],
        json!({"op": "observe", "bring_to_front": true, "restore_focus": true})
    );
    assert!(
        out["error"]
            .as_str()
            .unwrap()
            .contains("not on the current Space")
    );
}

#[test]
fn screen_recording_denied_is_distinct_and_has_no_bring_to_front_hint() {
    let worker = json!({
        "error_code": "screen_recording_denied",
        "error": "window capture failed closed: Screen Recording is not granted to the darwin worker",
        "hint": "Grant Screen & System Audio Recording",
        "windows": []
    });
    let out = run(&json!({
        "op": "observe",
        "private_mode": true,
        "service": service(),
        "http_calls": true,
        "http_results": {"worker": {"status": 409, "body": worker.to_string()}}
    }))
    .unwrap();
    assert_eq!(out["error_code"], "screen_recording_denied");
    assert!(out.get("next_call").is_none());
}

#[test]
fn worker_restarting_for_permission_propagates_flag_and_retry_hint() {
    let worker = json!({
        "error_code": "worker_restarting_for_permission",
        "worker_restarting": true,
        "error": "Screen Recording permission is now granted; darwin worker is restarting to pick it up",
        "hint": "Retry this call now — the runtime will respawn the worker with live Screen Recording access.",
        "windows": []
    });
    let out = run(&json!({
        "op": "observe",
        "private_mode": true,
        "service": service(),
        "http_calls": true,
        "http_results": {"worker": {"status": 409, "body": worker.to_string()}}
    }))
    .unwrap();
    assert_eq!(out["error_code"], "worker_restarting_for_permission");
    assert_eq!(out["worker_restarting"], true);
    assert_eq!(out["next_call"], json!({"op": "observe"}));
}

#[test]
fn legacy_worker_errors_without_code_still_surface_as_errors() {
    let err = run(&json!({
        "op": "observe",
        "service": service(),
        "http_calls": true,
        "http_results": {"worker": {"status": 404, "body": "{\"error\":\"target application is not running\"}"}}
    }))
    .unwrap_err();
    assert!(err.contains("HTTP 404"), "{err}");
}

#[test]
fn decide_observe_round_returns_structured_capture_error() {
    let worker =
        json!({"error_code": "window_minimized", "error": "minimized", "hint": "un-minimize"});
    let out = run(&json!({
        "op": "decide",
        "visual": true,
        "questions": {"q": {"type": "noul", "instructions": "Is a dialog open?"}},
        "service": service(),
        "http_calls": true,
        "tool_calls": true,
        "state": {"phase": "decide_observe"},
        "http_results": {"worker": {"status": 409, "body": worker.to_string()}}
    }))
    .unwrap();
    assert_eq!(out["op"], "decide");
    assert_eq!(out["error_code"], "window_minimized");
    assert!(
        out.get("tool_calls").is_none(),
        "no decision call on a failed observation"
    );
}

#[test]
fn decide_forwards_focus_flags_to_observe() {
    let out = run(&json!({
        "op": "decide",
        "target_app": "Calculator",
        "bring_to_front": true,
        "questions": {"q": {"type": "noul", "instructions": "Is a dialog open?"}},
        "service": service(),
        "http_calls": true,
        "tool_calls": true
    }))
    .unwrap();
    assert_eq!(out["http_calls"]["state"]["phase"], "decide_observe");
    let body = worker_body(&out);
    assert_eq!(body["bring_to_front"], true);
    assert_eq!(body["restore_focus"], false);
}

#[test]
fn act_dispatch_forwards_focus_flags_to_worker() {
    // `wait` needs no decision and no inspection, so round 1 dispatches.
    let out = run(&json!({
        "op": "act",
        "mode": "drive",
        "allow_drive": true,
        "target_app": "Calculator",
        "restore_focus": true,
        "lines": ["wait 10"],
        "service": service(),
        "http_calls": true
    }))
    .unwrap();
    assert_eq!(
        out["http_calls"]["requests"][0]["url"],
        "http://127.0.0.1:18775/act"
    );
    let body = worker_body(&out);
    assert_eq!(body["mode"], "drive");
    assert_eq!(body["bring_to_front"], false);
    assert_eq!(body["restore_focus"], true);
    assert_eq!(body["target_app"], "Calculator");
}

#[test]
fn bring_to_front_does_not_change_the_confirm_digest_or_safety_verdict() {
    let base = json!({"op": "act", "mode": "dry_run", "lines": ["open \"Safari\""]});
    let mut with_focus = base.clone();
    with_focus["bring_to_front"] = json!(true);
    with_focus["restore_focus"] = json!(true);
    let a = run(&base).unwrap();
    let b = run(&with_focus).unwrap();
    assert_eq!(a["confirm_digest"], b["confirm_digest"]);
    assert_eq!(a["safety"], b["safety"]);
}

#[test]
fn help_modes_documents_spaces() {
    let out = run(&json!({"op": "help", "topic": "modes"})).unwrap();
    let spaces = out["help"]["spaces"].as_str().unwrap();
    assert!(spaces.contains("bring_to_front"));
    assert!(spaces.contains("window_off_space"));
    assert!(
        out["help"]["drive"]
            .as_str()
            .unwrap()
            .contains("focus_lost")
    );
}
