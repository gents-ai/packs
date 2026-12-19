use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::WORKER_REQ_ID;
use crate::commands::ParsedCommand;
use crate::safety::ElementMeta;

#[derive(Debug, Clone)]
pub struct WorkerConn {
    pub endpoint: String,
    pub token: String,
}

fn is_canonical_loopback_origin(endpoint: &str) -> bool {
    let Some(port_str) = endpoint.strip_prefix("http://127.0.0.1:") else {
        return false;
    };
    !port_str.is_empty()
        && !port_str.starts_with('0')
        && port_str.bytes().all(|b| b.is_ascii_digit())
        && port_str.parse::<u16>().ok().filter(|p| *p > 0).is_some()
}

fn is_valid_hex_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn extract_worker(input: &Value) -> Result<Option<WorkerConn>, String> {
    let Some(service) = input.get("service") else {
        return Ok(None);
    };
    if service.is_null() {
        return Ok(None);
    }
    if service.get("status").and_then(Value::as_str) == Some("unavailable") {
        let reason = service["error"]
            .as_str()
            .unwrap_or("native macOS worker service is unavailable");
        return Err(reason.to_owned());
    }
    let endpoint = service["endpoint"]
        .as_str()
        .filter(|e| is_canonical_loopback_origin(e))
        .ok_or_else(|| "worker service did not report a canonical loopback endpoint".to_owned())?;
    let token = service["token"]
        .as_str()
        .filter(|t| is_valid_hex_token(t))
        .ok_or_else(|| "worker service did not report a valid 64-hex bearer token".to_owned())?;
    Ok(Some(WorkerConn {
        endpoint: endpoint.to_owned(),
        token: token.to_owned(),
    }))
}

pub fn unavailable_response(op: &str, reason: &str, http_offered: bool) -> Value {
    json!({
        "ok": false,
        "op": op,
        "status": "unavailable",
        "reason": reason,
        "capabilities": {
            "macos_worker": false,
            "http_calls": http_offered
        },
        "next": "This pack requires macOS with `/usr/bin/swift` and a runtime installed with `--grant-authority` (child_process + loopback OutboundHttp). Call `op=help` with `topic=setup` for permissions and installation instructions.",
        "next_call": {"op": "help", "topic": "setup"}
    })
}

pub fn worker_http_request(conn: &WorkerConn, path: &str, body: Value) -> Value {
    json!({
        "http_calls": {
            "requests": [{
                "id": WORKER_REQ_ID,
                "method": "POST",
                "url": format!("{}{path}", conn.endpoint),
                "headers": {
                    "content-type": "application/json",
                    "authorization": format!("Bearer {}", conn.token)
                },
                "body": body.to_string()
            }]
        }
    })
}

pub fn worker_http_request_with_state(
    conn: &WorkerConn,
    path: &str,
    body: Value,
    state: Value,
) -> Value {
    json!({
        "http_calls": {
            "requests": [{
                "id": WORKER_REQ_ID,
                "method": "POST",
                "url": format!("{}{path}", conn.endpoint),
                "headers": {
                    "content-type": "application/json",
                    "authorization": format!("Bearer {}", conn.token)
                },
                "body": body.to_string()
            }],
            "state": state
        }
    })
}

pub fn worker_error_response(op: &str, results: &Value) -> Option<Value> {
    let entry = results.get(WORKER_REQ_ID)?;
    let status = entry.get("status").and_then(Value::as_u64)?;
    if status < 400 {
        return None;
    }
    let body: Value = serde_json::from_str(entry.get("body").and_then(Value::as_str)?).ok()?;
    let code = body.get("error_code").and_then(Value::as_str)?;
    let mut out = json!({
        "ok": false,
        "op": op,
        "status": "worker_error",
        "http_status": status,
        "error_code": code,
        "error": body.get("error").cloned().unwrap_or(Value::Null),
    });
    for key in [
        "hint",
        "windows",
        "focus",
        "capture_error",
        "worker_restarting",
    ] {
        if let Some(v) = body.get(key) {
            out[key] = v.clone();
        }
    }
    if code == "window_off_space" {
        out["next_call"] = json!({"op": op, "bring_to_front": true, "restore_focus": true});
    } else if code == "worker_restarting_for_permission" {
        out["next_call"] = json!({"op": op});
    }
    Some(out)
}

/// Lifts `image_base64` (top-level on `observe` or under `worker.observation` on `act`)
/// into Gents' multimodal tool-result `parts` envelope (`gents_protocol::message`).
pub fn wrap_with_image_part(mut body: Value) -> Value {
    let extracted: Option<(String, String)> = if let Some(b64) = body
        .get("image_base64")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
    {
        let mime = body
            .get("image_mime")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("image/jpeg")
            .to_owned();
        if let Some(map) = body.as_object_mut() {
            map.remove("image_base64");
            map.insert("image_part".into(), json!(0));
        }
        Some((b64, mime))
    } else if let Some(obs) = body
        .get_mut("worker")
        .and_then(|w| w.get_mut("observation"))
        .and_then(Value::as_object_mut)
    {
        if let Some(b64) = obs
            .get("image_base64")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        {
            let mime = obs
                .get("image_mime")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("image/jpeg")
                .to_owned();
            obs.remove("image_base64");
            obs.insert("image_part".into(), json!(0));
            Some((b64, mime))
        } else {
            None
        }
    } else {
        None
    };

    match extracted {
        Some((data, mime_type)) => json!({
            "response": body,
            "parts": [{
                "type": "image",
                "mimeType": mime_type,
                "data": data
            }]
        }),
        None => body,
    }
}

pub fn decode_worker_result(results: &Value) -> Result<Value, String> {
    let entry = results
        .get(WORKER_REQ_ID)
        .ok_or_else(|| "host returned no result for the worker HTTP call".to_owned())?;
    if let Some(err) = entry.get("error").and_then(Value::as_str) {
        return Err(format!("darwin worker HTTP error: {err}"));
    }
    let status = entry
        .get("status")
        .and_then(Value::as_u64)
        .ok_or_else(|| "darwin worker HTTP result missing status".to_owned())?;
    let body_str = entry.get("body").and_then(Value::as_str).unwrap_or("");
    let parsed: Value = serde_json::from_str(body_str)
        .map_err(|_| format!("darwin worker returned non-JSON body (HTTP {status})"))?;
    if status >= 400 {
        let msg = parsed["error"]
            .as_str()
            .unwrap_or("darwin worker refused request");
        return Err(format!("darwin worker HTTP {status}: {msg}"));
    }
    Ok(parsed)
}

pub fn parse_authoritative_elements(raw: &Value) -> BTreeMap<u32, ElementMeta> {
    let mut map = BTreeMap::new();
    if let Some(arr) = raw.as_array() {
        for item in arr {
            if let Some(id) = item.get("id").and_then(Value::as_u64)
                && let Ok(id_u32) = u32::try_from(id)
            {
                map.insert(id_u32, ElementMeta::from_json(item));
            }
        }
    }
    map
}

pub fn collect_ocr_targets(
    raw: &Value,
    refs: &[Value],
) -> Result<BTreeMap<usize, Value>, Vec<Value>> {
    let mut resolved = BTreeMap::new();
    let mut unresolved = Vec::new();
    let entries = raw.as_array().cloned().unwrap_or_default();
    for r in refs {
        let Some(idx) = r["line_index"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
        else {
            continue;
        };
        let entry = entries
            .iter()
            .find(|e| e["line_index"].as_u64() == Some(idx as u64));
        match entry {
            Some(e)
                if e["status"].as_str() == Some("resolved")
                    && e["ocr_id"].as_u64().is_some()
                    && e["center"]["x"].as_i64().is_some()
                    && e["center"]["y"].as_i64().is_some()
                    && e["frame"].is_object()
                    && e["matched_text"]
                        .as_str()
                        .is_some_and(|t| !t.trim().is_empty()) =>
            {
                resolved.insert(idx, e.clone());
            }
            Some(e) => unresolved.push(e.clone()),
            None => unresolved.push(json!({
                "line_index": idx,
                "status": "not_found",
                "error": "worker did not resolve this OCR target (worker may predate OCR targets)"
            })),
        }
    }
    if unresolved.is_empty() {
        Ok(resolved)
    } else {
        Err(unresolved)
    }
}

pub fn collect_label_targets(
    raw: &Value,
    refs: &[Value],
) -> Result<BTreeMap<usize, Value>, Vec<Value>> {
    let mut resolved = BTreeMap::new();
    let mut unresolved = Vec::new();
    let entries = raw.as_array().cloned().unwrap_or_default();
    for r in refs {
        let Some(idx) = r["line_index"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
        else {
            continue;
        };
        let entry = entries
            .iter()
            .find(|e| e["line_index"].as_u64() == Some(idx as u64));
        match entry {
            Some(e)
                if e["status"].as_str() == Some("resolved")
                    && e["element_id"].as_u64().is_some()
                    && e["element"].is_object() =>
            {
                resolved.insert(idx, e.clone());
            }
            Some(e) => unresolved.push(e.clone()),
            None => unresolved.push(json!({
                "line_index": idx,
                "status": "not_found",
                "error": "worker did not resolve this label target"
            })),
        }
    }
    if unresolved.is_empty() {
        Ok(resolved)
    } else {
        Err(unresolved)
    }
}

pub fn worker_command_json(
    idx: usize,
    cmd: &ParsedCommand,
    ocr: &BTreeMap<usize, Value>,
    labels: &BTreeMap<usize, Value>,
) -> Value {
    let mut v = cmd.to_worker_json();
    if cmd.verb == "ocr_click" {
        if let Some(t) = ocr.get(&idx) {
            v["args"]["ocr_id"] = t["ocr_id"].clone();
            v["args"]["frame_seq"] = t["frame_seq"].clone();
            v["args"]["x"] = t["center"]["x"].clone();
            v["args"]["y"] = t["center"]["y"].clone();
            v["args"]["frame"] = t["frame"].clone();
            v["args"]["matched_text"] = t["matched_text"].clone();
            v["target"] = json!({"id": t["id"], "text": t["text"], "matched_text": t["matched_text"], "confidence": t["confidence"]});
        }
    } else if let Some(t) = labels.get(&idx) {
        v["element_id"] = t["element_id"].clone();
        v["args"]["element_id"] = t["element_id"].clone();
        v["args"]["from_label_frame"] = json!(true);
        if let Some(seq) = t.get("frame_seq") {
            v["args"]["label_frame_seq"] = seq.clone();
        }
        let el = &t["element"];
        let expected_name = format!(
            "{} {}",
            el["title"].as_str().unwrap_or(""),
            el["label"].as_str().unwrap_or("")
        )
        .trim()
        .to_owned();
        if !expected_name.is_empty() {
            v["args"]["expected_label"] = json!(expected_name);
        }
        v["target"] = el.clone();
    }
    v
}
