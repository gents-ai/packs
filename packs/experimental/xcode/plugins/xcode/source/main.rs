//! Bridges Gents tool calls to the pack-owned local `xcode_bridge.py` service,
//! which speaks stdio JSON-RPC 2.0 to Apple's `xcrun mcpbridge`.
//!
//! `op=help` is served offline inside WASM without launching any native process.
//! All other operations validate inputs here, verify the loopback service
//! endpoint and bearer token, and execute over host-mediated HTTP rounds
//! (including 202 polling for long-running Xcode builds and tests).
use std::io::{Read, Write};

use serde_json::{Map, Value, json};

const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_TIMEOUT_SECS: u64 = 480;
const MAX_DETAIL_CHARS: usize = 512;
const REQUEST_ID: &str = "xcode";
const ALLOWED_OPS: [&str; 7] = [
    "doctor", "tools", "call", "status", "reset", "close", "help",
];
const ALLOWED_TOPICS: [&str; 6] = [
    "overview", "setup", "workflow", "tools", "recovery", "mcp_http",
];
const USER_FIELDS: [&str; 8] = [
    "op",
    "tool",
    "arguments",
    "xcode_pid",
    "session_id",
    "probe",
    "timeout_s",
    "topic",
];
const HOST_FIELDS: [&str; 4] = ["http_calls", "http_results", "state", "service"];

fn unavailable(input: &Value, reason: &str) -> Value {
    if input.get("state").is_some() {
        return failure(
            input,
            format!("Xcode bridge availability changed after submission: {reason}"),
        );
    }
    let op = input.get("op").and_then(Value::as_str).unwrap_or("doctor");
    json!({
        "response": {
            "status": if op == "doctor" { "limited" } else { "unavailable" },
            "mode": "help_only",
            "reason": reason,
            "phase": "availability",
            "code_executed": false,
            "next": "Xcode integration requires macOS with Xcode 26.3+ (xcrun mcpbridge), a Gents runtime with plugin HTTP rounds and managed pack services, and install with --grant-authority. Call op=help with topic=setup for prerequisites and setup steps.",
            "next_call": {"op": "help", "topic": "setup"}
        }
    })
}

fn failure(input: &Value, error: String) -> Value {
    let submitted = input.get("state").is_some();
    json!({
        "response": {
            "status": "error",
            "error": error,
            "phase": if submitted { "transport" } else { "validation" },
            "code_executed": if submitted { Value::Null } else { json!(false) },
            "next": if submitted {
                "The submitted Xcode action outcome is unknown. Call op=doctor or op=status and inspect workspace/Issue Navigator state before repeating any build, test, or file edit."
            } else {
                "Fix the input arguments or call op=help with topic=overview or setup. This call did not contact Xcode."
            }
        }
    })
}

fn indeterminate_failure(error: String) -> Value {
    json!({
        "response": {
            "status": "error",
            "error": error,
            "phase": "transport",
            "code_executed": Value::Null,
            "next": "Input payload could not be decoded safely (it may have been a continuation after dispatch). Call op=status or op=doctor and inspect Xcode state before repeating any build, test, or write."
        }
    })
}

fn valid_identifier(value: &str, max_len: usize, allow_tool_punctuation: bool) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || b == b'_'
                || b == b'-'
                || (allow_tool_punctuation && matches!(b, b'.' | b':'))
        })
}

fn parse_loopback_origin(origin: &str) -> Result<&str, String> {
    let port_str = origin
        .strip_prefix("http://127.0.0.1:")
        .ok_or("Bridge endpoint must be http://127.0.0.1:<port>, without a path")?;
    let port = port_str
        .parse::<u16>()
        .ok()
        .filter(|port| *port > 0)
        .ok_or("Bridge endpoint port must be between 1 and 65535")?;
    if origin != format!("http://127.0.0.1:{port}") {
        return Err("Bridge endpoint must use canonical http://127.0.0.1:<port> form".into());
    }
    Ok(origin)
}

fn validate_token(token: Option<&str>) -> Result<&str, String> {
    token
        .filter(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| "Invalid bridge authentication token".into())
}

fn worker_response(result: &Value) -> Result<Value, String> {
    if let Some(error) = result.get("error") {
        let detail: String = error
            .as_str()
            .unwrap_or("unspecified host HTTP error")
            .chars()
            .take(MAX_DETAIL_CHARS)
            .collect();
        return Err(format!(
            "Bridge HTTP request failed: {detail}. The submitted Xcode action outcome is unknown."
        ));
    }
    let status = result
        .get("status")
        .and_then(Value::as_u64)
        .ok_or("Missing bridge HTTP status")?;
    let body_text = result
        .get("body")
        .and_then(Value::as_str)
        .ok_or("Missing bridge response body")?;
    let body: Value = serde_json::from_str(body_text)
        .map_err(|_| format!("Invalid bridge JSON response (HTTP {status})"))?;
    if (status == 200 || status == 202 || (400..600).contains(&status))
        && (body.get("response").is_some_and(Value::is_object)
            || (status == 202 && body.get("status").and_then(Value::as_str) == Some("running")))
    {
        return Ok(body);
    }
    Err(format!(
        "Unexpected bridge response (HTTP {status}); inspect Xcode state before retrying."
    ))
}

fn validate_fields(obj: &Map<String, Value>) -> Result<(), String> {
    if let Some(unknown) = obj
        .keys()
        .find(|key| !USER_FIELDS.contains(&key.as_str()) && !HOST_FIELDS.contains(&key.as_str()))
    {
        return Err(format!(
            "Unknown field {unknown:?}; valid fields are op, tool, arguments, xcode_pid, session_id, probe, timeout_s, topic"
        ));
    }
    Ok(())
}

fn run(input: &Value) -> Result<Value, String> {
    let obj = input
        .as_object()
        .ok_or_else(|| "Input must be a JSON object".to_owned())?;
    validate_fields(obj)?;

    let op = match obj.get("op") {
        None | Some(Value::Null) => "doctor",
        Some(Value::String(value)) => value.as_str(),
        Some(_) => return Err("op must be a string".into()),
    };
    if !ALLOWED_OPS.contains(&op) {
        return Err(
            "op must be one of doctor, tools, call, status, reset, close, or help".into(),
        );
    }

    if op == "help" {
        let help: Value =
            serde_json::from_str(include_str!("help.json")).map_err(|e| e.to_string())?;
        let topic = match obj.get("topic") {
            None | Some(Value::Null) => "overview",
            Some(Value::String(value)) => value.as_str(),
            Some(_) => return Err("topic must be a string".into()),
        };
        if !ALLOWED_TOPICS.contains(&topic) {
            return Err(
                "Unknown help topic. Use overview, setup, workflow, tools, recovery, or mcp_http."
                    .into(),
            );
        }
        let section = help
            .get(topic)
            .ok_or("Requested help topic is missing from help catalog")?;
        return Ok(json!({"response": section}));
    }

    if obj.get("topic").is_some_and(|v| !v.is_null()) {
        return Err("topic is only valid with op=help".into());
    }

    let tool = match obj.get("tool") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if valid_identifier(value, 128, true) => Some(value.as_str()),
        Some(_) => {
            return Err(
                "tool must be 1-128 ASCII letters, digits, underscores, hyphens, dots, or colons"
                    .into(),
            );
        }
    };
    if op == "call" && tool.is_none() {
        return Err(
            "tool is required for op=call. Call op=tools first to discover available Xcode tools."
                .into(),
        );
    }
    if tool.is_some() && !matches!(op, "call" | "tools") {
        return Err("tool is only valid with op=call or op=tools".into());
    }

    let arguments = match obj.get("arguments") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => {
            if op != "call" {
                return Err("arguments is only valid with op=call".into());
            }
            Some(Value::Object(map.clone()))
        }
        Some(_) => return Err("arguments must be a JSON object".into()),
    };

    let xcode_pid = match obj.get("xcode_pid") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let pid = value
                .as_u64()
                .filter(|pid| *pid >= 1 && *pid <= u32::MAX as u64)
                .ok_or("xcode_pid must be a positive integer PID")?;
            Some(pid)
        }
    };

    let session_id = match obj.get("session_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if valid_identifier(value, 128, false) => Some(value.as_str()),
        Some(_) => {
            return Err(
                "session_id must be 1-128 ASCII letters, digits, underscores, or hyphens".into(),
            );
        }
    };

    let probe = match obj.get("probe") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => {
            if op != "doctor" {
                return Err("probe is only valid with op=doctor".into());
            }
            *flag
        }
        Some(_) => return Err("probe must be a boolean".into()),
    };

    let timeout_s = match obj.get("timeout_s") {
        None | Some(Value::Null) => 180u64,
        Some(value) => value
            .as_u64()
            .filter(|secs| (1..=MAX_TIMEOUT_SECS).contains(secs))
            .ok_or_else(|| format!("timeout_s must be an integer between 1 and {MAX_TIMEOUT_SECS}"))?,
    };

    if obj.get("http_calls") != Some(&Value::Bool(true)) {
        return Ok(unavailable(
            input,
            "Host plugin HTTP support is unavailable",
        ));
    }
    let service = obj.get("service");
    if service
        .and_then(|s| s.get("status"))
        .and_then(Value::as_str)
        == Some("unavailable")
    {
        return Ok(unavailable(
            input,
            service
                .and_then(|s| s.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("Managed Xcode bridge service could not start"),
        ));
    }
    let Some(service_obj) = service.and_then(Value::as_object) else {
        return Ok(unavailable(
            input,
            "This runtime did not supply the managed Xcode bridge service",
        ));
    };

    let origin = parse_loopback_origin(
        service_obj
            .get("endpoint")
            .and_then(Value::as_str)
            .ok_or("Missing bridge endpoint")?,
    )?;
    let token = validate_token(service_obj.get("token").and_then(Value::as_str))?;

    let build_request = |method: &str, route: String, body: Option<Value>, state: Value| {
        let mut req = json!({
            "id": REQUEST_ID,
            "method": method,
            "url": format!("{origin}{route}"),
            "headers": {
                "Authorization": format!("Bearer {token}"),
                "Content-Type": "application/json"
            }
        });
        if let Some(body) = body {
            req["body"] = Value::String(body.to_string());
        }
        json!({"http_calls": {"requests": [req], "state": state}})
    };

    if let Some(state) = obj.get("state") {
        let result = obj
            .get("http_results")
            .and_then(|results| results.get(REQUEST_ID))
            .ok_or("Missing bridge HTTP result")?;
        let body = worker_response(result)?;
        if body.get("status").and_then(Value::as_str) == Some("running") {
            let job = body
                .get("job")
                .and_then(Value::as_str)
                .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or("Invalid bridge job handle")?;
            return Ok(build_request("GET", format!("/jobs/{job}"), None, state.clone()));
        }
        return Ok(body);
    }

    let mut payload = Map::new();
    payload.insert("op".into(), json!(op));
    payload.insert("timeout_s".into(), json!(timeout_s));
    if let Some(tool) = tool {
        payload.insert("tool".into(), json!(tool));
    }
    if let Some(arguments) = arguments {
        payload.insert("arguments".into(), arguments);
    }
    if let Some(pid) = xcode_pid {
        payload.insert("xcode_pid".into(), json!(pid));
    }
    if let Some(session_id) = session_id {
        payload.insert("session_id".into(), json!(session_id));
    }
    if op == "doctor" {
        payload.insert("probe".into(), json!(probe));
    }

    Ok(build_request(
        "POST",
        "/call".into(),
        Some(Value::Object(payload)),
        json!({"submitted": true}),
    ))
}

fn process_stdin(bytes: &[u8]) -> Value {
    if bytes.len() > MAX_INPUT_BYTES {
        return indeterminate_failure(format!(
            "Input exceeds maximum size of {MAX_INPUT_BYTES} bytes"
        ));
    }
    match serde_json::from_slice::<Value>(bytes) {
        Ok(input) => run(&input).unwrap_or_else(|error| failure(&input, error)),
        Err(_) => indeterminate_failure("Input must be valid JSON".into()),
    }
}

fn main() -> std::io::Result<()> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let output = process_stdin(&bytes);
    std::io::stdout().write_all(output.to_string().as_bytes())
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
