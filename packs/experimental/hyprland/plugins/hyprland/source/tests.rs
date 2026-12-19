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
    let commands = text("commands");
    assert!(commands.contains("op=record action=start") && commands.contains("contact sheet"));
    assert!(commands.contains("Never switches the view"));
    assert!(text("safety").contains("record_outside_agent_workspace"));
    assert!(text("safety").contains("screenshot_outside_agent_workspace"));
    assert!(commands.contains("op=screenshot") && commands.contains("use op=observe instead"));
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
    // `browse` needs an absolute folder or one starting with ~.
    let v = run(&with_host(
        json!({"op": "act", "lines": ["browse \"Videos\""]}),
    ));
    assert_eq!(v["code"], "invalid_input", "{v}");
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
fn browse_goes_to_the_daemon_as_written() {
    let v = run(&with_host(
        json!({"op": "act", "lines": ["browse \"~/Videos/gents\""], "view": "background"}),
    ));
    let r = &v["http_calls"]["requests"][0];
    let body: Value = serde_json::from_str(r["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["lines"][0], "browse \"~/Videos/gents\"");
    assert_eq!(body["view"], "background");
}

#[test]
fn help_covers_files_and_terminals() {
    let text = |t: &str| {
        run(&json!({"op": "help", "topic": t}))["help"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let commands = text("commands");
    assert!(commands.contains("browse \"folder\""), "{commands}");
    let safety = text("safety");
    for want in [
        "terminal_command",
        "file_delete",
        "permanent_delete",
        "sensitive_folder",
        "browse_outside_home",
        "never use a terminal",
    ] {
        assert!(safety.to_lowercase().contains(want), "{want}: {safety}");
    }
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

fn record_body(input: Value) -> Value {
    let v = run(&with_host(input));
    let req = &v["http_calls"]["requests"][0];
    assert_eq!(req["url"], "http://127.0.0.1:18776/v1/record", "{v}");
    serde_json::from_str(req["body"].as_str().unwrap()).unwrap()
}

#[test]
fn record_builds_typed_requests() {
    assert_eq!(
        record_body(json!({"op": "record"})),
        json!({"action": "status"})
    );
    assert_eq!(
        record_body(json!({"op": "record", "action": "start"})),
        json!({"action": "start"}),
        "the daemon defaults to the agent window, 10 fps, 60 s"
    );
    assert_eq!(
        record_body(
            json!({"op": "record", "action": "start", "window": "w3", "fps": 5, "max_secs": 20})
        ),
        json!({"action": "start", "target": {"window": "w3"}, "fps": 5, "max_secs": 20})
    );
    // An explicit output wins over the schema's window default.
    assert_eq!(
        record_body(
            json!({"op": "record", "action": "start", "window": "agent", "output": "eDP-1"})
        ),
        json!({"action": "start", "target": {"output": "eDP-1"}})
    );
    assert_eq!(
        record_body(json!({"op": "record", "action": "start", "output": "agent"})),
        json!({"action": "start", "target": {"output": "agent"}})
    );
    // Target fields are ignored by stop and status (hosts may fill defaults).
    assert_eq!(
        record_body(json!({"op": "record", "action": "stop", "window": "agent"})),
        json!({"action": "stop"})
    );
    for bad in [
        json!({"op": "record", "action": "pause"}),
        json!({"op": "record", "action": "start", "fps": 0}),
        json!({"op": "record", "action": "start", "fps": 31}),
        json!({"op": "record", "action": "start", "max_secs": 601}),
        json!({"op": "record", "action": "start", "window": "w3", "output": "eDP-1"}),
        json!({"op": "record", "action": "start", "window": "front"}),
        json!({"op": "record", "action": "start", "output": ""}),
    ] {
        let v = run(&with_host(bad.clone()));
        assert_eq!(v["code"], "invalid_input", "{bad} → {v}");
    }
}

#[test]
fn record_replies_start_status_and_stop_with_the_sheet() {
    let status = json!({"target": "w2 (chromium)", "since_ms": 1, "path": "/home/op/Videos/gents/gents-20261218-031500-w2-chromium.mp4", "fps": 10, "max_secs": 60, "pilot": false});
    let mut input = with_host(json!({"op": "record", "action": "start", "window": "w2"}));
    input["http_results"] = reply(200, json!({"recording": status}));
    let v = run(&input);
    assert_eq!(v["ok"], true);
    assert_eq!(v["recording"], true);
    assert_eq!(v["target"], "w2 (chromium)");
    assert!(v["path"].as_str().unwrap().ends_with(".mp4"));
    assert_eq!(v["max_secs"], 60);
    assert!(v["note"].as_str().unwrap().contains("not switched"));

    let result = json!({
        "target": "w2 (chromium)", "path": "/v/x.mp4", "duration_ms": 5000, "frames": 50,
        "dropped": 0, "width": 1400, "height": 960, "codec": "h264", "ended_by": "stop_requested",
        "size_bytes": 12345, "fps": 10, "sheet_ms": [0, 1000, 2000, 3000, 4000, 4900]
    });
    let sheet = json!({"mime": "image/jpeg", "width": 1280, "height": 584, "data_base64": "AQID"});
    let mut input = with_host(json!({"op": "record", "action": "stop"}));
    input["http_results"] = reply(200, json!({"result": result, "sheet": sheet}));
    let v = run(&input);
    let r = &v["response"];
    assert_eq!(r["ok"], true);
    assert_eq!(r["op"], "record");
    assert_eq!(r["recording"], false);
    for k in [
        "path",
        "duration_ms",
        "frames",
        "dropped",
        "width",
        "height",
        "codec",
        "ended_by",
    ] {
        assert!(!r[k].is_null(), "{k} missing: {r}");
    }
    assert_eq!(r["frames"], 50);
    assert_eq!(
        r["sheet"],
        json!({"mime": "image/jpeg", "width": 1280, "height": 584})
    );
    assert_eq!(
        v["parts"],
        json!([{"type": "image", "data": "AQID", "mimeType": "image/jpeg"}])
    );

    let mut input = with_host(json!({"op": "record"}));
    input["http_results"] = reply(200, json!({"result": result}));
    let v = run(&input);
    assert_eq!(
        (v["recording"].clone(), v["last"]["frames"].clone()),
        (json!(false), json!(50))
    );

    // Daemon refusals keep their code.
    let mut input = with_host(json!({"op": "record", "action": "start", "window": "w1"}));
    input["http_results"] = reply(
        403,
        json!({"code": "denied", "message": "denied_by_operator: the operator denied this recording"}),
    );
    let v = run(&input);
    assert_eq!(
        (v["ok"].clone(), v["code"].clone()),
        (json!(false), json!("denied"))
    );
}

#[test]
fn screenshot_builds_requests_and_returns_a_preview_part() {
    let body = |input: Value| {
        let v = run(&with_host(input));
        let req = &v["http_calls"]["requests"][0];
        assert_eq!(req["url"], "http://127.0.0.1:18776/v1/screenshot", "{v}");
        serde_json::from_str::<Value>(req["body"].as_str().unwrap()).unwrap()
    };
    assert_eq!(body(json!({"op": "screenshot"})), json!({}));
    assert_eq!(
        body(json!({"op": "screenshot", "window": "w5"})),
        json!({"target": {"window": "w5"}})
    );
    assert_eq!(
        body(json!({"op": "screenshot", "window": "agent", "output": "agent"})),
        json!({"target": {"output": "agent"}})
    );
    for bad in [
        json!({"op": "screenshot", "window": "w3", "output": "eDP-1"}),
        json!({"op": "screenshot", "window": "front"}),
    ] {
        assert_eq!(
            run(&with_host(bad.clone()))["code"],
            "invalid_input",
            "{bad}"
        );
    }

    let mut input = with_host(json!({"op": "screenshot", "window": "w5"}));
    input["http_results"] = reply(
        200,
        json!({
            "path": "/home/op/Pictures/gents/gents-20261218-040000-w5-chromium.png",
            "width": 1250, "height": 1570, "bytes": 81234, "target": "w5 (chromium)",
            "preview": {"mime": "image/jpeg", "width": 1019, "height": 1280, "data_base64": "AQID"}
        }),
    );
    let v = run(&input);
    let r = &v["response"];
    assert_eq!(
        (r["ok"].clone(), r["op"].clone()),
        (json!(true), json!("screenshot"))
    );
    assert_eq!(
        (r["width"].clone(), r["height"].clone(), r["bytes"].clone()),
        (json!(1250), json!(1570), json!(81234))
    );
    assert!(r["path"].as_str().unwrap().ends_with(".png"));
    assert_eq!(
        r["preview"],
        json!({"mime": "image/jpeg", "width": 1019, "height": 1280})
    );
    assert_eq!(
        v["parts"],
        json!([{"type": "image", "data": "AQID", "mimeType": "image/jpeg"}])
    );
    let mut input = with_host(json!({"op": "screenshot", "output": "eDP-1"}));
    input["http_results"] = reply(
        403,
        json!({"code": "denied", "message": "denied_by_operator: the operator denied this screenshot"}),
    );
    assert_eq!(run(&input)["code"], "denied");
}
