//! `hyprland`: the sandboxed client half of the gents Hyprland desktop pack.
//!
//! The plugin validates the caller's request, then reaches the native daemon
//! `gents-desktopd` over loopback HTTP: one `http_calls` round per op, plus an
//! optional `tool_calls` round into `gents/ocr` for `observe` with `ocr: true`.
//! `record` starts, stops or reports a screen recording; on stop the contact
//! sheet comes back as an image part (the video stays on disk). `screenshot`
//! saves a full-resolution PNG and returns a downscaled preview part.
//! The daemon is authoritative for everything that touches the desktop,
//! including the safety policy and the desktop confirmation prompt; the plugin
//! never approves anything itself. Request and response bodies are the shared
//! `desktop_core::protocol` types, so the two sides cannot drift.

mod help;

use std::io::{Read, Write};

use desktop_core::protocol::{
    self, ActRequest, MAX_RECORD_FPS, MAX_RECORD_SECS, Mode, ObserveRequest, ObserveResponse,
    OutputTarget, PROTOCOL_VERSION, RecordAction, RecordRequest, RecordResponse, RecordTarget,
    ScreenshotRequest, ScreenshotResponse, StopRequest, View, WindowTarget, WindowsRequest, paths,
};
use serde_json::{Map, Value, json};

const MAX_INPUT_BYTES: usize = 512 * 1024;
const DAEMON_REQ: &str = "daemon";
const OCR_REQ: &str = "ocr";
const SETUP_HINT: &str = "Install gents-desktopd (no root: the pack's packaging/install-user.sh; or the gents-desktop package), then run `systemctl --user enable --now gents-desktopd`; `op: \"help\", topic: \"setup\"` has the details.";

/// Fields the host fills in; callers may not set them.
const HOST_FIELDS: [&str; 7] = [
    "http_calls",
    "http_results",
    "tool_calls",
    "tool_results",
    "service",
    "state",
    "model_calls",
];

const KNOWN_FIELDS: [&str; 18] = [
    "op",
    "topic",
    "workspace",
    "window",
    "image",
    "elements",
    "ocr",
    "max_width",
    "element_limit",
    "lines",
    "mode",
    "snapshot",
    "view",
    "reason",
    "action",
    "output",
    "fps",
    "max_secs",
];

/// Connection details printed by `gents-desktopd attach`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Daemon {
    url: String,
    token: String,
}

fn is_loopback_origin(url: &str) -> bool {
    url.strip_prefix("http://127.0.0.1:")
        .and_then(|p| (!p.starts_with('0')).then_some(p))
        .and_then(|p| p.parse::<u16>().ok())
        .is_some_and(|p| p > 0)
}

fn is_hex_token(t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Reads the host-injected `service`; `Err` is the reason it is unusable.
fn daemon(input: &Value) -> Result<Daemon, String> {
    let service = match input.get("service") {
        None | Some(Value::Null) => return Err("the gents-desktopd service is not attached".into()),
        Some(s) => s,
    };
    if service.get("status").and_then(Value::as_str) == Some("unavailable") {
        return Err(service["error"]
            .as_str()
            .unwrap_or("the gents-desktopd service is unavailable")
            .to_owned());
    }
    let url = service["url"]
        .as_str()
        .filter(|u| is_loopback_origin(u))
        .ok_or("gents-desktopd reported no loopback url")?;
    let token = service["token"]
        .as_str()
        .filter(|t| is_hex_token(t))
        .ok_or("gents-desktopd reported no valid token")?;
    let peer = service["protocol"]
        .as_u64()
        .and_then(|p| u32::try_from(p).ok())
        .ok_or("gents-desktopd reported no protocol version")?;
    protocol::check_protocol(peer).map_err(|e| {
        format!("{e}; this pack speaks protocol {PROTOCOL_VERSION}, update the pack or the gents-desktop package so they match")
    })?;
    Ok(Daemon {
        url: url.to_owned(),
        token: token.to_owned(),
    })
}

fn opt_str<'a>(o: &'a Map<String, Value>, k: &str) -> Result<Option<&'a str>, String> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("{k} must be a string")),
    }
}

fn opt_bool(o: &Map<String, Value>, k: &str, default: bool) -> Result<bool, String> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("{k} must be a boolean")),
    }
}

fn opt_u32(o: &Map<String, Value>, k: &str, min: u32, max: u32) -> Result<Option<u32>, String> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| (min..=max).contains(n))
            .map(Some)
            .ok_or_else(|| format!("{k} must be an integer from {min} to {max}")),
    }
}

fn http_round(d: &Daemon, path: &str, body: Value, state: Value) -> Value {
    json!({
        "http_calls": {
            "requests": [{
                "id": DAEMON_REQ,
                "method": "POST",
                "url": format!("{}{path}", d.url),
                "headers": {
                    "content-type": "application/json",
                    "authorization": format!("Bearer {}", d.token)
                },
                "body": body.to_string()
            }],
            "state": state
        }
    })
}

/// Decodes the daemon's reply; daemon errors keep their typed `code`.
fn daemon_reply(input: &Value) -> Result<Value, Value> {
    let entry = input
        .get("http_results")
        .and_then(|r| r.get(DAEMON_REQ))
        .ok_or_else(|| fail("transport", "the host returned no daemon result"))?;
    if let Some(e) = entry.get("error").and_then(Value::as_str) {
        return Err(fail(
            "transport",
            &format!("could not reach gents-desktopd: {e}"),
        ));
    }
    let status = entry.get("status").and_then(Value::as_u64).unwrap_or(0);
    let body: Value = serde_json::from_str(entry.get("body").and_then(Value::as_str).unwrap_or(""))
        .map_err(|_| {
            fail(
                "transport",
                &format!("gents-desktopd sent a non-JSON reply (HTTP {status})"),
            )
        })?;
    if status >= 400 || !(200..300).contains(&status) {
        let code = body["code"].as_str().unwrap_or("daemon_error");
        let msg = body["message"]
            .as_str()
            .unwrap_or("gents-desktopd refused the request");
        return Err(fail(code, msg));
    }
    Ok(body)
}

fn fail(code: &str, message: &str) -> Value {
    json!({"ok": false, "code": code, "error": message})
}

fn unavailable(op: &str, reason: &str) -> Value {
    json!({"ok": false, "op": op, "status": "unavailable", "error": reason, "setup": SETUP_HINT})
}

fn with_op(mut body: Value, op: &str) -> Value {
    if let Some(m) = body.as_object_mut() {
        m.insert("ok".into(), json!(true));
        m.insert("op".into(), json!(op));
    }
    body
}

fn observe_request(o: &Map<String, Value>) -> Result<ObserveRequest, String> {
    let window: WindowTarget = opt_str(o, "window")?
        .unwrap_or("agent")
        .parse()
        .map_err(|e| format!("window: {e}; use \"agent\", \"focused\" or a wN from op=windows"))?;
    Ok(ObserveRequest {
        window,
        image: opt_bool(o, "image", true)?,
        elements: opt_bool(o, "elements", true)?,
        max_width: opt_u32(o, "max_width", 320, 2560)?.unwrap_or(1280),
        element_limit: opt_u32(o, "element_limit", 1, 2000)?,
    })
}

fn act_request(o: &Map<String, Value>) -> Result<ActRequest, String> {
    let lines: Vec<String> = match o.get("lines") {
        Some(Value::Array(a)) if !a.is_empty() => a
            .iter()
            .map(|l| l.as_str().map(str::to_owned).ok_or("lines must be strings"))
            .collect::<Result<_, _>>()?,
        _ => {
            return Err(
                "op=act needs `lines`: 1 to 32 commands (see op=help topic=commands)".into(),
            );
        }
    };
    let mode: Mode = match opt_str(o, "mode")? {
        None => Mode::default(),
        Some(m) => serde_json::from_value(json!(m))
            .map_err(|_| format!("unknown mode {m:?}; use assist, dry_run or pilot"))?,
    };
    let view: Option<View> = match opt_str(o, "view")? {
        None => None,
        Some(v) => Some(
            serde_json::from_value(json!(v))
                .map_err(|_| format!("unknown view {v:?}; use follow or background"))?,
        ),
    };
    let req = ActRequest {
        lines,
        mode,
        snapshot: opt_str(o, "snapshot")?.map(str::to_owned),
        view,
    };
    // Parse here too, so a typo costs no round trip; the daemon re-checks.
    req.commands().map_err(|e| e.to_string())?;
    Ok(req)
}

fn record_request(o: &Map<String, Value>) -> Result<RecordRequest, String> {
    let action: RecordAction = match opt_str(o, "action")? {
        None => RecordAction::Status,
        Some(a) => serde_json::from_value(json!(a))
            .map_err(|_| format!("unknown action {a:?}; use start, stop or status"))?,
    };
    let window = opt_str(o, "window")?;
    let output = opt_str(o, "output")?;
    let fps = opt_u32(o, "fps", 1, MAX_RECORD_FPS)?;
    let max_secs = opt_u32(o, "max_secs", 1, MAX_RECORD_SECS)?;
    if action != RecordAction::Start {
        // Target fields only mean something for start; a host that fills
        // schema defaults (window: agent) must not break stop or status.
        return Ok(RecordRequest {
            action,
            ..RecordRequest::default()
        });
    }
    let target = capture_target(window, output)?;
    let req = RecordRequest {
        action,
        target,
        fps,
        max_secs,
    };
    req.validate()?;
    Ok(req)
}

/// The target of `record` (start) and `screenshot`: `window` or `output`.
/// The schema defaults `window` to `agent`, so an explicit `output` wins over
/// that default; any other window together with an output is an error.
fn capture_target(
    window: Option<&str>,
    output: Option<&str>,
) -> Result<Option<RecordTarget>, String> {
    Ok(match (window, output) {
        (Some("agent") | None, Some(out)) => Some(RecordTarget::Output(
            serde_json::from_value::<OutputTarget>(json!(out))
                .map_err(|e| format!("output: {e}"))?,
        )),
        (Some(_), Some(_)) => {
            return Err("capture either a window or an output, not both".into());
        }
        (Some(w), None) => Some(RecordTarget::Window(w.parse().map_err(|e| {
            format!("window: {e}; use \"agent\", \"focused\" or a wN from op=windows")
        })?)),
        (None, None) => None,
    })
}

fn screenshot_request(o: &Map<String, Value>) -> Result<ScreenshotRequest, String> {
    Ok(ScreenshotRequest {
        target: capture_target(opt_str(o, "window")?, opt_str(o, "output")?)?,
    })
}

/// The screenshot reply: metadata, and the preview as an image part.
fn screenshot_result(mut r: ScreenshotResponse) -> Value {
    let preview = r.preview.take();
    let mut response = json!({
        "ok": true,
        "op": "screenshot",
        "path": r.path,
        "width": r.width,
        "height": r.height,
        "bytes": r.bytes,
        "target": r.target,
        "note": "saved at full resolution; the image attached is a downscaled preview. The operator's view was not switched."
    });
    match preview {
        Some(img) => {
            response["preview"] =
                json!({"mime": img.mime, "width": img.width, "height": img.height});
            json!({
                "response": response,
                "parts": [{"type": "image", "data": img.data_base64, "mimeType": img.mime}]
            })
        }
        None => response,
    }
}

/// The record reply: start → where it goes; stop → metadata plus the
/// contact sheet as an image part; status → what runs and the last result.
fn record_result(action: RecordAction, r: RecordResponse) -> Value {
    match action {
        RecordAction::Start => {
            let st = r.recording;
            json!({
                "ok": true,
                "op": "record",
                "recording": st.is_some(),
                "target": st.as_ref().map(|s| s.target.clone()),
                "path": st.as_ref().map(|s| s.path.clone()),
                "max_secs": st.as_ref().map(|s| s.max_secs),
                "fps": st.as_ref().map(|s| s.fps),
                "note": "recording; the operator's view was not switched. Call op=record action=stop to finish and get a contact sheet (you never get the video itself)."
            })
        }
        RecordAction::Stop => {
            let mut response = json!({"ok": true, "op": "record", "recording": false});
            if let Some(res) = r.result
                && let (Some(m), Value::Object(fields)) = (
                    response.as_object_mut(),
                    serde_json::to_value(res).unwrap_or_default(),
                )
            {
                m.extend(fields);
            }
            match r.sheet {
                Some(img) => {
                    response["sheet"] =
                        json!({"mime": img.mime, "width": img.width, "height": img.height});
                    json!({
                        "response": response,
                        "parts": [{"type": "image", "data": img.data_base64, "mimeType": img.mime}]
                    })
                }
                None => response,
            }
        }
        RecordAction::Status => json!({
            "ok": true,
            "op": "record",
            "recording": r.recording.is_some(),
            "current": r.recording,
            "last": r.result,
        }),
    }
}

/// Builds the final observe result: text for the model, the frame as a part.
fn observe_result(mut obs: ObserveResponse, ocr: Option<Value>) -> Value {
    let image = obs.image.take();
    let lines: Vec<String> = obs.elements.iter().map(|e| e.to_line()).collect();
    let mut response = json!({
        "ok": true,
        "op": "observe",
        "snapshot": obs.snapshot.id,
        "expires_ms": obs.snapshot.created_ms + obs.snapshot.ttl_ms,
        "window": obs.window,
        "elements": lines,
        "truncated": obs.truncated,
    });
    if let Some(o) = ocr {
        response["ocr"] = o;
    }
    match image {
        Some(img) => {
            response["image"] = json!({"mime": img.mime, "width": img.width, "height": img.height});
            json!({
                "response": response,
                "parts": [{"type": "image", "data": img.data_base64, "mimeType": img.mime}]
            })
        }
        None => response,
    }
}

fn ocr_summary(input: &Value) -> Value {
    let Some(entry) = input.get("tool_results").and_then(|r| r.get(OCR_REQ)) else {
        return json!({"status": "unavailable", "reason": "gents/ocr returned nothing"});
    };
    if let Some(e) = entry.get("error").and_then(Value::as_str) {
        return json!({"status": "unavailable", "reason": e});
    }
    // gents/ocr answers `{documents: [{markdown, error?}]}`, possibly wrapped
    // in `{response: ...}` when it also attaches parts.
    let r = entry.get("result").unwrap_or(entry);
    let r = r.get("response").unwrap_or(r);
    if r.get("ok") == Some(&Value::Bool(false)) {
        return json!({"status": "failed", "reason": r["error"]});
    }
    let doc = &r["documents"][0];
    if let Some(e) = doc.get("error").filter(|e| !e.is_null()) {
        return json!({"status": "failed", "reason": e});
    }
    match doc.get("markdown").and_then(Value::as_str) {
        // Drop the `<!-- document: ... -->` header line ocr adds.
        Some(md) => {
            json!({"status": "ok", "text": md.split_once("-->\n\n").map_or(md, |(_, t)| t)})
        }
        None => json!({"status": "failed", "reason": "gents/ocr returned no text"}),
    }
}

fn run(input: &Value) -> Value {
    let Some(o) = input.as_object() else {
        return fail("invalid_input", "input must be a JSON object");
    };
    if let Some(k) = o
        .keys()
        .find(|k| !KNOWN_FIELDS.contains(&k.as_str()) && !HOST_FIELDS.contains(&k.as_str()))
    {
        return fail(
            "invalid_input",
            &format!("unknown field {k:?}; see op=help"),
        );
    }
    match step(input, o) {
        Ok(v) | Err(v) => v,
    }
}

fn step(input: &Value, o: &Map<String, Value>) -> Result<Value, Value> {
    let bad = |e: String| fail("invalid_input", &e);
    let op = opt_str(o, "op").map_err(bad)?.unwrap_or("help");
    if op == "help" {
        let topic = opt_str(o, "topic").map_err(bad)?.unwrap_or("overview");
        return help::topic(topic).map_err(bad);
    }
    // Validate before touching the daemon, so mistakes cost nothing.
    let body = match op {
        "doctor" | "status" => json!({}),
        "windows" => serde_json::to_value(WindowsRequest {
            workspace: opt_str(o, "workspace").map_err(bad)?.map(str::to_owned),
        })
        .expect("serializable"),
        "observe" => serde_json::to_value(observe_request(o).map_err(bad)?).expect("serializable"),
        "act" => serde_json::to_value(act_request(o).map_err(bad)?).expect("serializable"),
        "record" => serde_json::to_value(record_request(o).map_err(bad)?).expect("serializable"),
        "screenshot" => {
            serde_json::to_value(screenshot_request(o).map_err(bad)?).expect("serializable")
        }
        "stop" => serde_json::to_value(StopRequest {
            reason: opt_str(o, "reason").map_err(bad)?.map(str::to_owned),
        })
        .expect("serializable"),
        other => {
            return Err(bad(format!(
                "unknown op {other:?}; use help, doctor, windows, observe, act, record, screenshot, stop or status"
            )));
        }
    };
    let phase = input.get("state").and_then(|s| s["phase"].as_str());

    // Round 3 (observe + ocr): merge the OCR text into the kept observation.
    if phase == Some("ocr") {
        let kept: ObserveResponse = serde_json::from_value(input["state"]["observe"].clone())
            .map_err(|_| fail("transport", "lost the observation between rounds"))?;
        return Ok(observe_result(kept, Some(ocr_summary(input))));
    }

    // Round 2: the daemon answered.
    if input.get("http_results").is_some() {
        let reply = daemon_reply(input)?;
        if op == "record" {
            let action = record_request(o).map_err(bad)?.action;
            let r: RecordResponse = serde_json::from_value(reply)
                .map_err(|e| fail("transport", &format!("unexpected record reply: {e}")))?;
            return Ok(record_result(action, r));
        }
        if op == "screenshot" {
            let r: ScreenshotResponse = serde_json::from_value(reply)
                .map_err(|e| fail("transport", &format!("unexpected screenshot reply: {e}")))?;
            return Ok(screenshot_result(r));
        }
        if op != "observe" {
            return Ok(with_op(reply, op));
        }
        let obs: ObserveResponse = serde_json::from_value(reply)
            .map_err(|e| fail("transport", &format!("unexpected observe reply: {e}")))?;
        let want_ocr = opt_bool(o, "ocr", false).map_err(bad)?;
        return match (&obs.image, want_ocr) {
            (Some(img), true) if input.get("tool_calls") == Some(&Value::Bool(true)) => {
                let args = json!({"name": "window.jpg", "data_base64": img.data_base64});
                Ok(json!({"tool_calls": {
                    "requests": [{"id": OCR_REQ, "tool_name": "ocr", "arguments": args}],
                    "state": {"phase": "ocr", "observe": obs}
                }}))
            }
            (_, true) => Ok(observe_result(
                obs,
                Some(
                    json!({"status": "unavailable", "reason": "gents/ocr is not wired for this caller (tool_calls), or the observation has no image"}),
                ),
            )),
            _ => Ok(observe_result(obs, None)),
        };
    }

    // Round 1: ask the daemon.
    let d = match daemon(input) {
        Ok(d) => d,
        Err(reason) => return Ok(unavailable(op, &reason)),
    };
    if input.get("http_calls") != Some(&Value::Bool(true)) {
        return Err(fail(
            "transport",
            "the host offers no HTTP calls to reach gents-desktopd",
        ));
    }
    let path = match op {
        "doctor" => paths::DOCTOR,
        "status" => paths::STATUS,
        "windows" => paths::WINDOWS,
        "observe" => paths::OBSERVE,
        "act" => paths::ACT,
        "record" => paths::RECORD,
        "screenshot" => paths::SCREENSHOT,
        _ => paths::STOP,
    };
    Ok(http_round(&d, path, body, json!({"phase": "daemon"})))
}

fn main() -> std::io::Result<()> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let out = if bytes.len() > MAX_INPUT_BYTES {
        fail(
            "invalid_input",
            &format!("input may be at most {MAX_INPUT_BYTES} bytes"),
        )
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) => run(&v),
            Err(_) => fail("invalid_input", "input must be valid JSON"),
        }
    };
    std::io::stdout().write_all(out.to_string().as_bytes())
}

#[cfg(test)]
mod tests;
