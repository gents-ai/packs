use super::*;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn service() -> Value {
    json!({"url": "http://127.0.0.1:18776", "token": TOKEN, "protocol": PROTOCOL_VERSION, "version": "0.1.0"})
}

fn with_host(mut v: Value) -> Value {
    v["service"] = service();
    v["http_calls"] = json!(true);
    v
}

fn reply(status: u64, body: Value) -> Value {
    json!({ DAEMON_REQ: {"status": status, "body": body.to_string()} })
}

#[test]
fn help_is_offline_and_default() {
    let v = run(&json!({}));
    assert_eq!(v["op"], "help");
    for t in ["overview", "commands", "modes", "safety", "setup"] {
        assert_eq!(run(&json!({"op": "help", "topic": t}))["ok"], true, "{t}");
    }
    assert_eq!(run(&json!({"op": "help", "topic": "nope"}))["ok"], false);
}

#[test]
fn help_describes_the_visible_agent_workspace_and_follow() {
    let text = |t: &str| {
        run(&json!({"op": "help", "topic": t}))["help"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let overview = text("overview");
    assert!(overview.contains("agent workspace `gents`"), "{overview}");
    assert!(!overview.contains("special:gents"), "{overview}");
    let modes = text("modes");
    assert!(
        modes.contains("view: {switched, workspace}") && modes.contains("GENTS_DESKTOP_FOLLOW=0")
    );
    assert!(modes.contains("view=follow|background") && modes.contains("only when the operator"));
    assert!(text("commands").contains("view=follow|background"));
    assert!(text("setup").contains("SUPER+CTRL+ALT+G"));
}

#[test]
fn unknown_fields_and_ops_refused() {
    assert_eq!(
        run(&json!({"op": "windows", "x": 1}))["code"],
        "invalid_input"
    );
    assert_eq!(run(&json!({"op": "dance"}))["code"], "invalid_input");
    assert_eq!(run(&json!([1]))["code"], "invalid_input");
}

#[test]
fn unavailable_without_service() {
    let v = run(&json!({"op": "windows", "http_calls": true}));
    assert_eq!(v["status"], "unavailable");
    assert!(v["setup"].as_str().unwrap().contains("gents-desktopd"));
    let v = run(&json!({"op": "doctor", "service": {"status": "unavailable", "error": "boom"}}));
    assert_eq!(v["error"], "boom");
}

#[test]
fn rejects_bad_service() {
    for s in [
        json!({"url": "http://example.com:1", "token": TOKEN, "protocol": 1}),
        json!({"url": "http://127.0.0.1:0", "token": TOKEN, "protocol": 1}),
        json!({"url": "http://127.0.0.1:18776", "token": "short", "protocol": 1}),
        json!({"url": "http://127.0.0.1:18776", "token": TOKEN}),
        json!({"url": "http://127.0.0.1:18776", "token": TOKEN, "protocol": 999}),
    ] {
        let v = run(&json!({"op": "windows", "http_calls": true, "service": s}));
        assert_eq!(v["status"], "unavailable", "{s}");
    }
}

#[test]
fn validates_before_any_round_trip() {
    let v = run(&with_host(json!({"op": "act", "lines": ["press #1"]})));
    assert_eq!(v["code"], "invalid_input", "#N needs a snapshot: {v}");
    let v = run(&with_host(
        json!({"op": "act", "lines": ["fly away"], "snapshot": "s"}),
    ));
    assert_eq!(v["code"], "invalid_input");
    let v = run(&with_host(
        json!({"op": "act", "lines": ["wait 5"], "mode": "turbo"}),
    ));
    assert_eq!(v["code"], "invalid_input");
    let v = run(&with_host(json!({"op": "observe", "window": "w0"})));
    assert_eq!(v["code"], "invalid_input");
    let v = run(&with_host(json!({"op": "observe", "max_width": 99999})));
    assert_eq!(v["code"], "invalid_input");
}

#[test]
fn first_round_calls_the_daemon_with_auth() {
    let v = run(&with_host(
        json!({"op": "act", "lines": ["launch \"papers\""]}),
    ));
    let r = &v["http_calls"]["requests"][0];
    assert_eq!(r["url"], "http://127.0.0.1:18776/v1/act");
    assert_eq!(r["headers"]["authorization"], format!("Bearer {TOKEN}"));
    let body: Value = serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["mode"], "assist");
    assert_eq!(body["lines"][0], "launch \"papers\"");
    // No `view`: the daemon default, and the field is not sent at all.
    assert!(body.get("view").is_none(), "{body}");
}

#[test]
fn act_view_is_passed_through_and_checked() {
    for view in ["follow", "background"] {
        let v = run(&with_host(
            json!({"op": "act", "lines": ["launch \"papers\""], "view": view}),
        ));
        let r = &v["http_calls"]["requests"][0];
        let body: Value = serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
        assert_eq!(body["view"], view, "{body}");
    }
    for bad in [json!("hidden"), json!(true), json!(null)] {
        let v = run(&with_host(
            json!({"op": "act", "lines": ["wait 5"], "view": bad}),
        ));
        if bad.is_null() {
            // null is the same as leaving it out.
            assert!(v["http_calls"].is_object(), "{v}");
        } else {
            assert_eq!(v["code"], "invalid_input", "{bad}: {v}");
        }
    }
}

#[test]
fn second_round_returns_the_daemon_body() {
    let mut i = with_host(json!({"op": "stop"}));
    i["http_results"] = reply(200, json!({"generation": 3, "cancelled": true}));
    let v = run(&i);
    assert_eq!(
        (v["ok"].clone(), v["op"].clone(), v["generation"].clone()),
        (json!(true), json!("stop"), json!(3))
    );
    i["http_results"] = reply(409, json!({"code": "locked", "message": "session locked"}));
    let v = run(&i);
    assert_eq!(
        (v["ok"].clone(), v["code"].clone()),
        (json!(false), json!("locked"))
    );
    i["http_results"] = json!({ DAEMON_REQ: {"error": "connection refused"} });
    assert_eq!(run(&i)["code"], "transport");
}

fn observe_reply() -> Value {
    json!({
        "snapshot": {"id": "s1", "window": "w2", "generation": 1, "created_ms": 1000, "ttl_ms": 60000},
        "window": {"id": "w2", "address": "0xabc", "pid": 7, "class": "org.gnome.Papers", "title": "Document Viewer",
                   "workspace": "gents", "monitor": "eDP-1", "geometry": {"x": 0, "y": 0, "w": 875, "h": 600}, "focused": false, "a11y": true},
        "image": {"mime": "image/jpeg", "width": 1280, "height": 877, "data_base64": "AAAA"},
        "elements": [{"id": "#1", "role": "toggle button", "name": "Main Menu", "states": ["focusable"],
                      "bounds": {"x": 828, "y": 0, "w": 34, "h": 34}, "actions": ["click"]}],
        "truncated": false
    })
}

#[test]
fn observe_returns_image_part_and_element_lines() {
    let mut i = with_host(json!({"op": "observe"}));
    i["http_results"] = reply(200, observe_reply());
    let v = run(&i);
    assert_eq!(v["parts"][0]["type"], "image");
    assert_eq!(v["parts"][0]["data"], "AAAA");
    assert_eq!(v["response"]["snapshot"], "s1");
    assert!(
        v["response"]["elements"][0]
            .as_str()
            .unwrap()
            .starts_with("#1")
    );
    assert!(
        v["response"]["image"].get("data_base64").is_none(),
        "no base64 in the text"
    );
}

#[test]
fn observe_with_ocr_takes_a_tool_round() {
    let mut i = with_host(json!({"op": "observe", "ocr": true}));
    i["tool_calls"] = json!(true);
    i["http_results"] = reply(200, observe_reply());
    let v = run(&i);
    let req = &v["tool_calls"]["requests"][0];
    assert_eq!(
        (
            req["tool_name"].clone(),
            req["arguments"]["data_base64"].clone()
        ),
        (json!("ocr"), json!("AAAA"))
    );
    let mut i3 = with_host(json!({"op": "observe", "ocr": true}));
    i3["state"] = v["tool_calls"]["state"].clone();
    i3["tool_results"] = json!({ OCR_REQ: {"result": {"documents": [{"markdown": "<!-- document: window.jpg (jpeg) -->\n\nOpen a Document"}]}} });
    let v3 = run(&i3);
    assert_eq!(v3["response"]["ocr"]["text"], "Open a Document");
    assert_eq!(v3["parts"][0]["data"], "AAAA");
    // Without tool_calls granted, OCR degrades instead of failing.
    let mut i = with_host(json!({"op": "observe", "ocr": true}));
    i["http_results"] = reply(200, observe_reply());
    assert_eq!(run(&i)["response"]["ocr"]["status"], "unavailable");
}
