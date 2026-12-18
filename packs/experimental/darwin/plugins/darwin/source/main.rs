//! `darwin` macOS desktop observation, accessibility control, and safety-gated
//! action plugin.
//!
//! Architecture:
//! - Sandboxed Rust WASM `.afb` owns command parsing, instant-command
//!   translation, mode enforcement, deterministic hard-deny/confirmation
//!   floors, and batched `gents/decision` (`/v1/systemone`) risk gating via
//!   `tool_calls`. Every policy transition is backed by Lean 4
//!   (`proofs/Packs/Darwin.lean`) and concurrent safety interleavings are
//!   modeled in TLA+ (`proofs/tla/DarwinActionSafety.tla`).
//! - Pack-owned Swift `PluginService` (`worker/darwin_worker.swift`) is the sole
//!   authoritative owner of Accessibility element metadata (`/inspect_elements`),
//!   macOS ScreenCaptureKit observation (`/observe`), Background AX actions, and
//!   Drive Quartz input (`/act`), plus concurrent `/stop` cancellation.

mod commands;
mod safety;

use std::collections::BTreeMap;
use std::io::{Read, Write};

use serde_json::{Map, Value, json};

use crate::commands::{
    MAX_LINES_PER_CALL, MAX_TOTAL_WAIT_MS, ParsedCommand, parse_command_line, parse_instant,
};
use crate::safety::{
    DECISION_PROVIDERS, DecisionOutcome, ElementMeta, Mode, ModeVerdict, SafetyVerdict,
    assess_static, batch_hard_deny, build_batched_decision_requests, compute_confirm_digest,
    mode_allows, parse_batched_decision_result, provider_is_self_hosted, provider_supports_images,
    safety_verdict,
};

const MAX_INPUT_BYTES: usize = 1024 * 1024;
const DEFAULT_DECISION_PROVIDER: &str = "d3_mini";
const DEFAULT_DECISION_ENDPOINT: &str = "local";
const WORKER_REQ_ID: &str = "worker";
const VISION_REQ_ID: &str = "vision";
const MAX_DECISION_QUESTIONS: usize = 16;
const MAX_DECISION_CONTEXT_BUDGET: usize = 9_600;

const HOST_FIELDS: [&str; 8] = [
    "http_calls",
    "http_results",
    "tool_calls",
    "tool_results",
    "model_calls",
    "model_results",
    "service",
    "state",
];

const KNOWN_FIELDS: [&str; 28] = [
    "op",
    "topic",
    "mode",
    "allow_drive",
    "confirmed",
    "confirm_digest",
    "lines",
    "phrase",
    "center_x",
    "center_y",
    "target_app",
    "target_pid",
    "window_id",
    "private_mode",
    "compact",
    "max_width",
    "max_elements",
    "include_image",
    "include_ocr",
    "observe_after",
    "request_permissions",
    "decision_provider",
    "decision_endpoint",
    "decision_model",
    "questions",
    "visual",
    "bring_to_front",
    "restore_focus",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActPhase {
    Start,
    Inspected,
    Decided,
    Executed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActStep {
    Unavailable,
    ModeRefuse,
    Deny,
    InspectWorker,
    CallDecision,
    DryRunPlan,
    NeedsConfirm,
    DispatchWorker,
    FinishOk,
    FinishAborted,
}

impl ActStep {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::ModeRefuse => "mode_refuse",
            Self::Deny => "deny",
            Self::InspectWorker => "inspect_worker",
            Self::CallDecision => "call_decision",
            Self::DryRunPlan => "dry_run_plan",
            Self::NeedsConfirm => "needs_confirm",
            Self::DispatchWorker => "dispatch_worker",
            Self::FinishOk => "finish_ok",
            Self::FinishAborted => "finish_aborted",
        }
    }
}

/// Lean: `Packs.Darwin.actStep`.
#[allow(clippy::too_many_arguments)]
pub fn act_step(
    mode: Mode,
    phase: ActPhase,
    has_worker: bool,
    needs_inspect: bool,
    any_mode_refuse: bool,
    any_hard_deny: bool,
    any_needs_decision: bool,
    decision_available: bool,
    any_confirm: bool,
    worker_aborted: bool,
) -> ActStep {
    match phase {
        ActPhase::Executed => {
            if worker_aborted {
                ActStep::FinishAborted
            } else {
                ActStep::FinishOk
            }
        }
        ActPhase::Start => {
            if any_mode_refuse {
                ActStep::ModeRefuse
            } else if any_hard_deny {
                ActStep::Deny
            } else if needs_inspect {
                if has_worker {
                    ActStep::InspectWorker
                } else {
                    ActStep::Unavailable
                }
            } else if any_needs_decision && decision_available {
                ActStep::CallDecision
            } else if mode == Mode::DryRun {
                ActStep::DryRunPlan
            } else if any_confirm {
                ActStep::NeedsConfirm
            } else if has_worker {
                ActStep::DispatchWorker
            } else {
                ActStep::Unavailable
            }
        }
        ActPhase::Inspected => {
            if any_mode_refuse {
                ActStep::ModeRefuse
            } else if any_hard_deny {
                ActStep::Deny
            } else if any_needs_decision && decision_available {
                ActStep::CallDecision
            } else if mode == Mode::DryRun {
                ActStep::DryRunPlan
            } else if any_confirm {
                ActStep::NeedsConfirm
            } else if has_worker {
                ActStep::DispatchWorker
            } else {
                ActStep::Unavailable
            }
        }
        ActPhase::Decided => {
            if any_mode_refuse {
                ActStep::ModeRefuse
            } else if any_hard_deny {
                ActStep::Deny
            } else if mode == Mode::DryRun {
                ActStep::DryRunPlan
            } else if any_confirm {
                ActStep::NeedsConfirm
            } else if has_worker {
                ActStep::DispatchWorker
            } else {
                ActStep::Unavailable
            }
        }
    }
}

#[derive(Debug, Clone)]
struct WorkerConn {
    endpoint: String,
    token: String,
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
    token.len() == 64 && token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn extract_worker(input: &Value) -> Result<Option<WorkerConn>, String> {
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

fn opt_bool(obj: &Map<String, Value>, key: &str, default: bool) -> Result<bool, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

/// `(bring_to_front, restore_focus)` forwarded to the worker. Space/focus
/// handling: macOS can only capture windows on the current Space, so
/// `bring_to_front` activates the target (switching Spaces) before
/// observe/act/decide; drive mode activates automatically. `restore_focus`
/// re-activates the previously frontmost app afterwards.
fn focus_params(obj: &Map<String, Value>) -> Result<(bool, bool), String> {
    Ok((
        opt_bool(obj, "bring_to_front", false)?,
        opt_bool(obj, "restore_focus", false)?,
    ))
}

/// Structured worker refusal (e.g. `error_code: window_off_space`) so callers
/// can branch on a precise reason instead of parsing an HTTP error string.
/// Returns `None` for success bodies or errors without an `error_code`.
fn worker_error_response(op: &str, results: &Value) -> Option<Value> {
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
    for key in ["hint", "windows", "focus", "capture_error"] {
        if let Some(v) = body.get(key) {
            out[key] = v.clone();
        }
    }
    if code == "window_off_space" {
        out["next_call"] = json!({"op": op, "bring_to_front": true, "restore_focus": true});
    }
    Some(out)
}

fn opt_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn opt_i32(obj: &Map<String, Value>, key: &str, default: i32) -> Result<i32, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => n
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| format!("{key} must be a 32-bit integer")),
        Some(_) => Err(format!("{key} must be an integer")),
    }
}

fn opt_u32_range(
    obj: &Map<String, Value>,
    key: &str,
    default: u32,
    min: u32,
    max: u32,
) -> Result<u32, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => {
            let v = n
                .as_u64()
                .and_then(|x| u32::try_from(x).ok())
                .ok_or_else(|| format!("{key} must be an integer in {min}..={max}"))?;
            if !(min..=max).contains(&v) {
                return Err(format!("{key} must be in {min}..={max}"));
            }
            Ok(v)
        }
        Some(_) => Err(format!("{key} must be an integer in {min}..={max}")),
    }
}

fn parse_decision_provider<'a>(obj: &'a Map<String, Value>) -> Result<&'a str, String> {
    let provider = opt_str(obj, "decision_provider")?.unwrap_or(DEFAULT_DECISION_PROVIDER);
    if !DECISION_PROVIDERS.contains(&provider) {
        return Err(format!(
            "decision_provider {provider:?} is not supported; use {}",
            DECISION_PROVIDERS.join(", ")
        ));
    }
    Ok(provider)
}

fn opt_pid(obj: &Map<String, Value>, key: &str) -> Result<Option<i32>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            let v = n
                .as_i64()
                .and_then(|x| i32::try_from(x).ok())
                .filter(|x| *x > 0)
                .ok_or_else(|| format!("{key} must be a positive 32-bit PID"))?;
            Ok(Some(v))
        }
        Some(_) => Err(format!("{key} must be a positive integer PID")),
    }
}

fn unavailable_response(op: &str, reason: &str, http_offered: bool) -> Value {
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

fn help_response(topic: &str) -> Result<Value, String> {
    let content = match topic {
        "overview" => json!({
            "summary": "macOS screen observation, Accessibility (AXUIElement) background control, and safety-gated desktop execution.",
            "ops": ["help", "doctor", "apps", "observe", "act", "instant", "decide", "stop"],
            "modes": ["dry_run (default)", "background (AX elements + open, pointer stays put)", "drive (real mouse/keyboard, requires allow_drive=true)"],
            "workflow": [
                "1. Call op=doctor to check Screen Recording and Accessibility permissions.",
                "2. Call op=observe (optionally with target_app and private_mode=true) to get the latest JPEG frame and #N accessibility elements.",
                "3. Call op=act with command lines (e.g. `type #3 \"hello\"`, `press #4`) in mode=dry_run or mode=background. Element metadata is fetched authoritatively from the worker, never trusted from the caller.",
                "4. Use op=decide to ask gents/decision (or the optional vision slot) about screen state, risk, or target disambiguation."
            ]
        }),
        "commands" => json!({
            "element_commands": [
                "press #N / click #N — invoke AXPress on element #N (works in background mode)",
                "type #N \"text\" — set/insert text on element #N (works in background mode)",
                "focus #N — focus element #N (works in background mode)",
                "select #N — select a row/cell/list item (owning outline/table `AXSelectedRows`, else `AXSelected`; works in background mode)"
            ],
            "element_notes": "`press #N` falls back to `AXPick`, then selecting the element or its enclosing row when the target rejects `AXPress` (e.g. Finder sidebar labels). Elements report `value` (non-secure text-field content or control state) and `actions`.",
            "ocr_commands": [
                "click #oN [left|right|middle] [xN] — drive mode: click OCR item #oN from op=observe include_ocr=true (`ocr_items`)",
                "click_text \"Leave Server\" [left|right|middle] [xN] — drive mode: click the single on-screen OCR text matching exactly (else one whole-word occurrence); ambiguous or missing matches fail closed with status=ambiguous_target/unresolved_target"
            ],
            "pointer_and_keyboard_commands": [
                "move X Y | click X Y [left|right|middle] [xN] | double X Y",
                "drag X1 Y1 X2 Y2 | scroll X Y DX DY",
                "type \"text\" (real keycodes for the current keyboard layout, unicode fallback per character) | paste \"text\" (clipboard + cmd+v, previous clipboard restored)",
                "press KEY[+KEY] | hold KEY | release KEY | wait MS"
            ],
            "app_commands": [
                "open \"App Name\" | open \"https://example.com\""
            ],
            "instant_phrases": [
                "scroll down [N], scroll up [N], next tab, previous tab, zoom in, zoom out, open Safari, press cmd+t, click, double click, right click, type <text>"
            ]
        }),
        "modes" => json!({
            "dry_run": "Default mode. Parses, validates, and runs the full safety gate + decision risk check, and returns what would happen without injecting any OS event.",
            "background": "Acts inside the target app through macOS Accessibility (press/type/focus #N) and `open` while your cursor stays untouched. Refuses raw pointer/keyboard events.",
            "drive": "Injects real Quartz mouse and keyboard events. Refused unless `allow_drive: true` is explicitly passed. Automatically brings the target (target_app/target_pid, else the app frontmost at batch start) to the front and pins input to it: before every input event the worker checks the frontmost app (re-activating once per batch, else aborting with error_code=focus_lost) and refuses pointer events whose point lands on another app's window (pointer_target_mismatch). After `open \"App\"` the pin moves to that app.",
            "spaces": "Windows on other macOS Spaces are listed with on_current_space=false/state=off_space and can be read through Accessibility, but their pixels cannot be captured (error_code=window_off_space). Pass `bring_to_front: true` (observe/act/decide) to activate the target and switch to its Space, and `restore_focus: true` to re-activate the previously frontmost app afterwards. Background `open` stays behind (`open -g`) unless bring_to_front=true."
        }),
        "safety" => json!({
            "layers": [
                "1. Authoritative worker inspect: `#N` element roles, titles, dialog flags, and password flags are queried directly from the Swift worker and re-verified against live AX state right before acting.",
                "2. Hard deny: shell pipes (`curl ... | sh`), `sudo`, `osascript -e`, destructive `rm -rf /`, `dd if=`, fork bombs (checked per-line AND concatenated across typed lines) — never overridden by confirmed=true.",
                "3. Always confirm: canonicalized quit/close/delete/send shortcuts (`cmd+q`, `cmd+shift+q`, `cmd+w`, `cmd+backspace`, `cmd+return`), typed text with control chars/newlines, password/secure fields.",
                "4. AX element name floor: targets containing risky stems (send, delete, pay, submit, password, etc.) always require confirmation; only pure back-out buttons without risky stems are exempt.",
                "5. Fast path: `press #N` or single-line `type #N` on an ordinary named text/search field outside dialogs clears immediately.",
                "5b. OCR clicks (`click #oN`, `click_text`): the worker resolves the text against its cached OCR table (ambiguous/missing/low-confidence fail closed), the clicked text goes through the same irreversible-stem floor as AX names (e.g. `Leave Server` needs confirmation), the confirm digest binds the resolved text and box, and the worker re-OCRs the box right before clicking.",
                "6. Batched decision model (`gents/decision` /v1/systemone): scores remaining mutating actions on risk (0..4) and irreversibility; fails closed on malformed or unavailable answers."
            ],
            "confirming": "When a call returns status=needs_confirmation, review the flagged lines and re-call with `confirmed: true` only after operator approval."
        }),
        "decision" => json!({
            "dependency": "gents/decision",
            "default_provider": DEFAULT_DECISION_PROVIDER,
            "default_model": "vllm-sr/d3-mini",
            "wiring": "Grant BOTH `{\"plugin\": \"gents/darwin\", \"tool_calls\": true}` AND `{\"plugin\": \"gents/decision\"}` in the calling agent's Tools document.",
            "provider_field": "decision_provider (`d3_mini` default, `systemone`, `nemotron`, `typesafe`, `openrouter`, `openai`, `google`)",
            "endpoint_field": "decision_endpoint (for self-hosted providers: `local` or explicit `http://127.0.0.1:<GENTS_DECISION_PORT>`)",
            "persistence": "All op=act risk checks use the typed DarwinActionRisk schema with record=true, triggered_by=tool:darwin/act, and tags=[darwin, safety, <mode>]."
        }),
        "setup" => json!({
            "platform": "macOS 14+ with Command Line Tools (`/usr/bin/swift`)",
            "permissions": [
                "System Settings > Privacy & Security > Screen Recording (for op=observe frames)",
                "System Settings > Privacy & Security > Accessibility (for AX tree, background actions, and drive input)"
            ],
            "install": [
                "gents config pack install ./packs/experimental/darwin --home <home> --grant-authority",
                "Optional custom worker port: GENTS_DARWIN_WORKER_PORT=18775",
                "Optional local decision server port: GENTS_DECISION_PORT=8000 (then pass decision_endpoint=http://127.0.0.1:<port>)"
            ]
        }),
        other => {
            return Err(format!(
                "unknown help topic {other:?}; use overview, commands, modes, safety, decision or setup"
            ));
        }
    };
    Ok(json!({
        "ok": true,
        "op": "help",
        "topic": topic,
        "help": content
    }))
}

fn worker_http_request(conn: &WorkerConn, path: &str, body: Value) -> Value {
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

fn worker_http_request_with_state(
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

/// Lifts any base64 screenshot (`image_base64`) out of the JSON body (either at
/// top level for `op=observe` or under `worker.observation` for `op=act` with
/// `observe_after=true`) into Gents' multimodal tool-result `parts` envelope so
/// vision-capable models see the real image without overflowing the text cap.
fn wrap_with_image_part(mut body: Value) -> Value {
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

fn decode_worker_result(results: &Value) -> Result<Value, String> {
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

fn parse_authoritative_elements(raw: &Value) -> BTreeMap<u32, ElementMeta> {
    let mut map = BTreeMap::new();
    if let Some(arr) = raw.as_array() {
        for item in arr {
            if let Some(id) = item.get("id").and_then(Value::as_u64) {
                if let Ok(id_u32) = u32::try_from(id) {
                    map.insert(id_u32, ElementMeta::from_json(item));
                }
            }
        }
    }
    map
}

fn extract_lines(obj: &Map<String, Value>, op: &str) -> Result<Vec<String>, String> {
    if op == "instant" {
        let phrase = opt_str(obj, "phrase")?
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "op=instant requires a non-empty `phrase` string".to_owned())?;
        let cx = opt_i32(obj, "center_x", 640)?;
        let cy = opt_i32(obj, "center_y", 400)?;
        return parse_instant(phrase, cx, cy).ok_or_else(|| {
            format!(
                "phrase {phrase:?} did not match an instant command; use op=act with explicit lines or call op=help topic=commands"
            )
        });
    }
    let arr = obj
        .get("lines")
        .and_then(Value::as_array)
        .ok_or_else(|| "op=act requires `lines` (an array of 1 to 32 command strings)".to_owned())?;
    if arr.is_empty() || arr.len() > MAX_LINES_PER_CALL {
        return Err(format!(
            "lines must contain 1 to {MAX_LINES_PER_CALL} commands"
        ));
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err("every entry in `lines` must be a string".to_owned());
        };
        out.push(s.to_owned());
    }
    Ok(out)
}

/// Keeps only worker-resolved OCR targets (exactly one match, confident).
/// Returns every unresolved entry (ambiguous, not found, stale, low
/// confidence, or missing) so the caller fails closed.
fn collect_ocr_targets(raw: &Value, refs: &[Value]) -> Result<BTreeMap<usize, Value>, Vec<Value>> {
    let mut resolved = BTreeMap::new();
    let mut unresolved = Vec::new();
    let entries = raw.as_array().cloned().unwrap_or_default();
    for r in refs {
        let Some(idx) = r["line_index"].as_u64().and_then(|v| usize::try_from(v).ok()) else {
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
                    && e["matched_text"].as_str().is_some_and(|t| !t.trim().is_empty()) =>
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

/// Keeps only worker-resolved live label targets (exactly one match).
/// Returns every unresolved entry (ambiguous, not found, or missing) so the
/// caller fails closed instead of guessing a neighbour element.
fn collect_label_targets(raw: &Value, refs: &[Value]) -> Result<BTreeMap<usize, Value>, Vec<Value>> {
    let mut resolved = BTreeMap::new();
    let mut unresolved = Vec::new();
    let entries = raw.as_array().cloned().unwrap_or_default();
    for r in refs {
        let Some(idx) = r["line_index"].as_u64().and_then(|v| usize::try_from(v).ok()) else {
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

/// Worker command payload; OCR clicks carry the resolved, gate-approved
/// coordinates and label commands carry the resolved live `#N` element id.
fn worker_command_json(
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

fn run_act_or_instant(
    input: &Value,
    obj: &Map<String, Value>,
    op: &str,
    conn: Option<&WorkerConn>,
    unavailable_reason: Option<&str>,
    http_offered: bool,
) -> Result<Value, String> {
    let mode = Mode::parse(obj.get("mode"))?;
    let allow_drive = opt_bool(obj, "allow_drive", false)?;
    let (bring_to_front, restore_focus) = focus_params(obj)?;
    let confirmed_flag = opt_bool(obj, "confirmed", false)?;
    let supplied_confirm_digest = opt_str(obj, "confirm_digest")?
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let target_app = opt_str(obj, "target_app")?;
    let target_pid = opt_pid(obj, "target_pid")?;
    let requested_window_id = opt_pid(obj, "window_id")?;
    let decision_provider = parse_decision_provider(obj)?;
    let decision_endpoint = opt_str(obj, "decision_endpoint")?.unwrap_or(DEFAULT_DECISION_ENDPOINT);
    let decision_model = opt_str(obj, "decision_model")?
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let saved_phase = input
        .get("state")
        .and_then(|s| s.get("phase"))
        .and_then(Value::as_str);

    // Phase: Executed — worker `/act` round returned.
    if saved_phase == Some("dispatched") {
        let saved_report = input
            .get("state")
            .and_then(|s| s.get("safety_report"))
            .cloned()
            .unwrap_or(Value::Null);
        let worker_results = input
            .get("http_results")
            .ok_or_else(|| "missing worker http_results after dispatch".to_owned())?;
        if let Some(mut structured) = worker_error_response(op, worker_results) {
            if let Some(map) = structured.as_object_mut() {
                map.insert("mode".into(), json!(mode.as_str()));
                map.insert("safety".into(), saved_report);
            }
            return Ok(structured);
        }
        let worker_body = match decode_worker_result(worker_results) {
            Ok(body) => body,
            Err(err) => {
                return Ok(json!({
                    "ok": false,
                    "op": op,
                    "mode": mode.as_str(),
                    "status": "transport_error",
                    "error": err,
                    "safety": saved_report,
                    "warning": "Actions were already submitted to the macOS worker before transport failed; inspect the desktop with op=observe before retrying."
                }));
            }
        };
        let aborted = worker_body
            .get("aborted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let step = act_step(
            mode,
            ActPhase::Executed,
            conn.is_some(),
            false,
            false,
            false,
            false,
            false,
            false,
            aborted,
        );
        return match step {
            ActStep::FinishAborted => Ok(wrap_with_image_part(json!({
                "ok": false,
                "op": op,
                "mode": mode.as_str(),
                "status": "aborted",
                "safety": saved_report,
                "worker": worker_body
            }))),
            ActStep::FinishOk => Ok(wrap_with_image_part(json!({
                "ok": true,
                "op": op,
                "mode": mode.as_str(),
                "status": "executed",
                "safety": saved_report,
                "worker": worker_body
            }))),
            _ => unreachable!(),
        };
    }

    // Parse commands and enforce total wait budget (stays safely under http_timeout_ms).
    let raw_lines = extract_lines(obj, op)?;
    let mut parsed: Vec<ParsedCommand> = Vec::with_capacity(raw_lines.len());
    let mut total_wait_ms: u64 = 0;
    for (idx, line) in raw_lines.iter().enumerate() {
        let cmd =
            parse_command_line(line).map_err(|e| format!("line {} ({line:?}): {e}", idx + 1))?;
        total_wait_ms = total_wait_ms.saturating_add(cmd.wait_ms);
        parsed.push(cmd);
    }
    if total_wait_ms > MAX_TOTAL_WAIT_MS {
        return Err(format!(
            "total wait across batch is {total_wait_ms} ms, exceeding the {MAX_TOTAL_WAIT_MS} ms cap"
        ));
    }

    // Check mode permissions.
    let mut mode_refusals = Vec::new();
    for (idx, cmd) in parsed.iter().enumerate() {
        if mode_allows(mode, cmd.class, allow_drive) == ModeVerdict::Refuse {
            let why = match mode {
                Mode::Background => "background mode permits only accessibility element actions (#N), `open`, and `wait` — not raw pointer or keyboard input",
                Mode::Drive => "drive mode requires explicit `allow_drive: true`",
                Mode::DryRun => "dry_run does not execute mutating commands",
            };
            mode_refusals.push(json!({
                "index": idx,
                "line": cmd.raw,
                "verb": cmd.verb,
                "reason": why
            }));
        }
    }

    // Collect referenced `#N` IDs that require authoritative worker metadata,
    // plus pointer coordinates for visual safety target overlays.
    let mut referenced_ids: Vec<u32> = parsed.iter().filter_map(|c| c.element_id).collect();
    referenced_ids.sort_unstable();
    referenced_ids.dedup();
    let mut marker_points: Vec<Value> = Vec::new();
    for cmd in &parsed {
        if let (Some(x), Some(y)) = (cmd.args.get("x").and_then(Value::as_i64), cmd.args.get("y").and_then(Value::as_i64)) {
            marker_points.push(json!({"x": x, "y": y}));
        }
        if let (Some(x), Some(y)) = (cmd.args.get("x1").and_then(Value::as_i64), cmd.args.get("y1").and_then(Value::as_i64)) {
            marker_points.push(json!({"x": x, "y": y}));
        }
        if let (Some(x), Some(y)) = (cmd.args.get("x2").and_then(Value::as_i64), cmd.args.get("y2").and_then(Value::as_i64)) {
            marker_points.push(json!({"x": x, "y": y}));
        }
    }

    // OCR click targets (`click #oN`, `click_text "..."`) are resolved by the
    // worker against its cached OCR table during `/inspect_elements`.
    let ocr_refs: Vec<Value> = parsed
        .iter()
        .enumerate()
        .filter(|(_, c)| c.verb == "ocr_click")
        .map(|(idx, c)| {
            let mut r = json!({"line_index": idx});
            if let Some(id) = c.args.get("ocr_id") {
                r["ocr_id"] = id.clone();
            }
            if let Some(q) = c.args.get("query") {
                r["query"] = q.clone();
            }
            r
        })
        .collect();

    // Live label targets (`press "label"`, `focus "label"`, `select "label"`)
    // are resolved fresh against the target app's AX tree during `/inspect_elements`.
    let label_refs: Vec<Value> = parsed
        .iter()
        .enumerate()
        .filter_map(|(idx, c)| {
            let query = c.args.get("label_query")?.as_str()?;
            let mut r = json!({"line_index": idx, "query": query, "verb": c.verb});
            if let Some(role) = c.args.get("role") {
                r["role"] = role.clone();
            }
            Some(r)
        })
        .collect();

    // Extract authoritative worker metadata (and optional in-memory safety
    // frame) if we already ran `/inspect_elements`.
    let (
        phase,
        mut authoritative_elements,
        observed_frame_seq,
        observed_pid,
        observed_window_id,
        observed_app,
        inspected_image_b64,
        inspected_image_size,
    ): (
        ActPhase,
        BTreeMap<u32, ElementMeta>,
        Option<u64>,
        Option<i64>,
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<(u64, u64)>,
    ) = if saved_phase == Some("inspecting") {
        let worker_results = input
            .get("http_results")
            .ok_or_else(|| "missing worker http_results after inspect_elements".to_owned())?;
        let inspected = decode_worker_result(worker_results)?;
        let map = parse_authoritative_elements(&inspected["elements"]);
        let missing: Vec<u32> = referenced_ids
            .iter()
            .copied()
            .filter(|id| !map.contains_key(id))
            .collect();
        if !missing.is_empty() {
            return Ok(json!({
                "ok": false,
                "op": op,
                "mode": mode.as_str(),
                "status": "stale_elements",
                "missing_element_ids": missing,
                "error": "one or more #N elements are not in the worker's current observation; call op=observe first"
            }));
        }
        let img_size = match (
            inspected.get("width").and_then(Value::as_u64),
            inspected.get("height").and_then(Value::as_u64),
        ) {
            (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
            _ => None,
        };
        (
            ActPhase::Inspected,
            map,
            inspected.get("frame_seq").and_then(Value::as_u64),
            inspected.get("target_pid").and_then(Value::as_i64),
            inspected.get("window_id").and_then(Value::as_i64),
            inspected
                .get("target_app")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            inspected
                .get("image_base64")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            img_size,
        )
    } else if saved_phase == Some("deciding") {
        let st = input.get("state").unwrap_or(&Value::Null);
        (
            ActPhase::Decided,
            parse_authoritative_elements(&st["elements"]),
            st.get("frame_seq").and_then(Value::as_u64),
            st.get("target_pid").and_then(Value::as_i64),
            st.get("window_id").and_then(Value::as_i64),
            st.get("target_app")
                .and_then(Value::as_str)
                .map(str::to_owned),
            None,
            None,
        )
    } else {
        (ActPhase::Start, BTreeMap::new(), None, None, None, None, None, None)
    };

    let ocr_resolved: BTreeMap<usize, Value> = match saved_phase {
        Some("inspecting") if !ocr_refs.is_empty() => {
            let inspected = input
                .get("http_results")
                .map(decode_worker_result)
                .transpose()?
                .unwrap_or(Value::Null);
            match collect_ocr_targets(&inspected["ocr_targets"], &ocr_refs) {
                Ok(map) => map,
                Err(unresolved) => {
                    let ambiguous = unresolved
                        .iter()
                        .any(|t| t["status"].as_str() == Some("ambiguous"));
                    return Ok(json!({
                        "ok": false,
                        "op": op,
                        "mode": mode.as_str(),
                        "status": if ambiguous { "ambiguous_target" } else { "unresolved_target" },
                        "targets": unresolved,
                        "error": "one or more OCR click targets did not resolve to exactly one on-screen text; nothing was executed. Re-observe with include_ocr=true and use `click #oN` with an explicit id."
                    }));
                }
            }
        }
        Some("deciding") => input
            .get("state")
            .and_then(|st| st.get("ocr_targets"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| {
                        let idx = usize::try_from(t["line_index"].as_u64()?).ok()?;
                        Some((idx, t.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => BTreeMap::new(),
    };
    let label_resolved: BTreeMap<usize, Value> = match saved_phase {
        Some("inspecting") if !label_refs.is_empty() => {
            let inspected = input
                .get("http_results")
                .map(decode_worker_result)
                .transpose()?
                .unwrap_or(Value::Null);
            match collect_label_targets(&inspected["label_targets"], &label_refs) {
                Ok(map) => map,
                Err(unresolved) => {
                    let ambiguous = unresolved
                        .iter()
                        .any(|t| t["status"].as_str() == Some("ambiguous"));
                    return Ok(json!({
                        "ok": false,
                        "op": op,
                        "mode": mode.as_str(),
                        "status": if ambiguous { "ambiguous_target" } else { "unresolved_target" },
                        "targets": unresolved,
                        "error": "one or more label targets did not resolve uniquely; nothing was executed. Disambiguate with role=<AXRole> or inspect the returned candidates and pass #N."
                    }));
                }
            }
        }
        Some("deciding") => input
            .get("state")
            .and_then(|st| st.get("label_targets"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| {
                        let idx = usize::try_from(t["line_index"].as_u64()?).ok()?;
                        Some((idx, t.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => BTreeMap::new(),
    };
    let mut label_metas: BTreeMap<usize, ElementMeta> = BTreeMap::new();
    for (&idx, t) in &label_resolved {
        let meta = ElementMeta::from_json(&t["element"]);
        if let Some(id) = t["element_id"].as_u64().and_then(|v| u32::try_from(v).ok()) {
            authoritative_elements.entry(id).or_insert_with(|| meta.clone());
        }
        label_metas.insert(idx, meta);
    }
    let ocr_metas: BTreeMap<usize, ElementMeta> = ocr_resolved
        .iter()
        .map(|(idx, t)| (*idx, ElementMeta::from_ocr_target(t)))
        .collect();
    let target_of = |idx: usize, cmd: &ParsedCommand| -> Option<&ElementMeta> {
        cmd.element_id
            .and_then(|id| authoritative_elements.get(&id))
            .or_else(|| label_metas.get(&idx))
            .or_else(|| ocr_metas.get(&idx))
    };

    // Action-bound confirmation: `confirmed: true` only clears confirmation
    // when paired with the exact `confirm_digest` computed over `(mode, lines,
    // target_app, target_pid, window_id, authoritative_elements)`.
    let effective_app = observed_app.as_deref().or(target_app);
    let effective_pid = observed_pid.or(target_pid.map(i64::from));
    let effective_window_id = observed_window_id.or(requested_window_id.map(i64::from));
    let expected_confirm_digest = compute_confirm_digest(
        mode,
        &raw_lines,
        effective_app,
        effective_pid,
        effective_window_id,
        &authoritative_elements,
        &ocr_metas,
    );
    let (confirmed, confirm_mismatch_reason): (bool, Option<&'static str>) = if !confirmed_flag {
        (false, None)
    } else if supplied_confirm_digest == Some(expected_confirm_digest.as_str()) {
        (true, None)
    } else if supplied_confirm_digest.is_none() {
        (
            false,
            Some("confirmed=true requires the matching `confirm_digest` returned by status=needs_confirmation"),
        )
    } else {
        (
            false,
            Some("confirm_digest does not match these exact lines, mode, or target elements; obtain fresh operator approval"),
        )
    };

    // Static assessment (per-line AND batch-wide hard deny).
    let batch_denied = batch_hard_deny(&parsed);
    let assessments: Vec<_> = parsed
        .iter()
        .enumerate()
        .map(|(idx, cmd)| assess_static(cmd, target_of(idx, cmd), batch_denied, confirmed))
        .collect();

    let any_mode_refuse = !mode_refusals.is_empty();
    let any_hard_deny = assessments.iter().any(|a| a.hard_deny_reason.is_some());
    let decision_items: Vec<(usize, &ParsedCommand, Option<&ElementMeta>)> = parsed
        .iter()
        .zip(assessments.iter())
        .enumerate()
        .filter(|(_, (_, a))| a.needs_decision)
        .map(|(idx, (cmd, _))| (idx, cmd, target_of(idx, cmd)))
        .collect();
    let any_needs_decision = !decision_items.is_empty();
    let decision_available = input.get("tool_calls") == Some(&Value::Bool(true));
    let want_visual_risk =
        conn.is_some() && http_offered && decision_available && provider_supports_images(decision_provider);
    // OCR targets must be resolved (and fail closed when ambiguous) before
    // any verdict, so an OCR click always inspects first.
    let needs_inspect = !referenced_ids.is_empty()
        || (!label_refs.is_empty() && phase == ActPhase::Start)
        || (!ocr_refs.is_empty() && phase == ActPhase::Start)
        || (want_visual_risk && any_needs_decision);

    // Pre-compute verdicts (using `tool_results` when `phase == Decided`, else conservative).
    let tool_results = input.get("tool_results");
    let mut line_to_batch: BTreeMap<usize, usize> = BTreeMap::new();
    for (pos, &(line_idx, _, _)) in decision_items.iter().enumerate() {
        line_to_batch.insert(line_idx, pos / 8);
    }

    let mut safety_report = Vec::with_capacity(parsed.len());
    let mut denied = Vec::new();
    let mut confirmations = Vec::new();
    for (idx, (cmd, assess)) in parsed.iter().zip(assessments.iter()).enumerate() {
        let (decision_outcome, decision_detail) = if !assess.needs_decision {
            (DecisionOutcome::NotNeeded, Value::Null)
        } else if phase == ActPhase::Decided {
            let batch_idx = *line_to_batch.get(&idx).unwrap_or(&0);
            parse_batched_decision_result(tool_results, batch_idx, idx)
        } else {
            (
                DecisionOutcome::Unavailable,
                json!({"reason": "gents/decision tool not granted to this caller; failing closed"}),
            )
        };
        let verdict = safety_verdict(
            assess.hard_deny_reason.is_some(),
            assess.always_confirm_reason.is_some(),
            assess.is_password_target,
            assess.floor_risky,
            assess.backs_out,
            assess.fast_path,
            decision_outcome,
            confirmed,
        );
        let reason = if let Some(r) = assess.hard_deny_reason {
            r.to_owned()
        } else if let Some(r) = assess.always_confirm_reason {
            r.to_owned()
        } else if assess.is_password_target {
            "target is a password or secure text field".to_owned()
        } else if assess.floor_risky && !assess.backs_out {
            "target element name matches a risky irreversible stem".to_owned()
        } else if assess.fast_path {
            match assess.fast_path_kind {
                safety::FastPathKind::SafeTextField => "cleared safe text-field fast path".to_owned(),
                safety::FastPathKind::ElementNav => "cleared read-only element navigation fast path".to_owned(),
                safety::FastPathKind::PointerNav => "cleared non-clicking pointer navigation fast path".to_owned(),
                safety::FastPathKind::Other => "cleared fast path".to_owned(),
            }
        } else {
            format!("decision outcome: {}", decision_outcome.as_str())
        };
        let entry = json!({
            "index": idx,
            "line": cmd.raw,
            "verb": cmd.verb,
            "verdict": verdict.as_str(),
            "fast_path": assess.fast_path,
            "decision": decision_outcome.as_str(),
            "decision_detail": decision_detail,
            "reason": reason
        });
        match verdict {
            SafetyVerdict::Deny => denied.push(entry.clone()),
            SafetyVerdict::Confirm => confirmations.push(entry.clone()),
            SafetyVerdict::Allow => {}
        }
        safety_report.push(entry);
    }

    let step = act_step(
        mode,
        phase,
        conn.is_some(),
        needs_inspect,
        any_mode_refuse,
        any_hard_deny,
        any_needs_decision,
        decision_available,
        !confirmations.is_empty(),
        false,
    );

    match step {
        ActStep::ModeRefuse => Ok(json!({
            "ok": false,
            "op": op,
            "mode": mode.as_str(),
            "status": "mode_refused",
            "refused": mode_refusals
        })),
        ActStep::Deny => Ok(json!({
            "ok": false,
            "op": op,
            "mode": mode.as_str(),
            "status": "denied",
            "denied": denied,
            "safety": safety_report
        })),
        ActStep::Unavailable => Ok(unavailable_response(
            op,
            unavailable_reason.unwrap_or("native macOS darwin worker service is not attached"),
            http_offered,
        )),
        ActStep::InspectWorker => {
            if !http_offered {
                return Err("host offers no HTTP calls to inspect elements on the darwin worker".to_owned());
            }
            let worker = conn.expect("actStep checked has_worker");
            let capture_for_risk = decision_available && provider_supports_images(decision_provider);
            Ok(worker_http_request_with_state(
                worker,
                "/inspect_elements",
                json!({
                    "element_ids": referenced_ids,
                    "target_app": target_app,
                    "target_pid": target_pid,
                    "window_id": requested_window_id,
                    "private_mode": opt_bool(obj, "private_mode", false)?,
                    "include_image": capture_for_risk,
                    "max_width": 1024,
                    "marker_points": marker_points,
                    "ocr_refs": ocr_refs,
                    "label_refs": label_refs
                }),
                json!({"phase": "inspecting"}),
            ))
        }
        ActStep::CallDecision => {
            let requests = build_batched_decision_requests(
                decision_provider,
                decision_endpoint,
                decision_model,
                mode,
                effective_app,
                inspected_image_b64.as_deref(),
                inspected_image_size,
                &marker_points,
                &raw_lines,
                &decision_items,
            );
            let elements_state: Vec<Value> = authoritative_elements
                .iter()
                .map(|(id, e)| {
                    json!({
                        "id": id,
                        "role": e.role,
                        "title": e.title,
                        "label": e.label,
                        "in_dialog": e.in_dialog,
                        "is_password": e.is_password,
                        "frame": e.frame
                    })
                })
                .collect();
            Ok(json!({
                "tool_calls": {
                    "requests": requests,
                    "state": {
                        "phase": "deciding",
                        "elements": elements_state,
                        "frame_seq": observed_frame_seq,
                        "target_pid": observed_pid,
                        "window_id": effective_window_id,
                        "target_app": observed_app,
                        "ocr_targets": ocr_resolved.values().cloned().collect::<Vec<_>>(),
                        "label_targets": label_resolved.values().cloned().collect::<Vec<_>>(),
                        "visual_frame_attached": inspected_image_b64.is_some()
                    }
                }
            }))
        }
        ActStep::DryRunPlan => {
            let planned: Vec<Value> = parsed
                .iter()
                .enumerate()
                .map(|(idx, c)| worker_command_json(idx, c, &ocr_resolved, &label_resolved))
                .collect();
            Ok(json!({
                "ok": true,
                "op": op,
                "mode": "dry_run",
                "status": "dry_run",
                "would_confirm": confirmations,
                "confirm_digest": expected_confirm_digest,
                "planned": planned,
                "safety": safety_report
            }))
        }
        ActStep::NeedsConfirm => {
            let mut resp = json!({
                "ok": false,
                "op": op,
                "mode": mode.as_str(),
                "status": "needs_confirmation",
                "confirm_digest": expected_confirm_digest,
                "confirm": confirmations,
                "safety": safety_report,
                "next": format!(
                    "Ask the operator to approve these exact actions, then re-call with `confirmed: true` and `confirm_digest: \"{expected_confirm_digest}\"`."
                )
            });
            if let Some(err) = confirm_mismatch_reason {
                resp["confirm_error"] = json!(err);
            }
            Ok(resp)
        }
        ActStep::DispatchWorker => {
            if !http_offered {
                return Err("host offers no HTTP calls to reach the darwin worker".to_owned());
            }
            let worker = conn.expect("actStep checked has_worker");
            let commands_json: Vec<Value> = parsed
                .iter()
                .enumerate()
                .map(|(idx, c)| worker_command_json(idx, c, &ocr_resolved, &label_resolved))
                .collect();
            let worker_payload = json!({
                "mode": mode.as_str(),
                "allow_drive": allow_drive,
                "confirmed": confirmed,
                "expected_frame_seq": observed_frame_seq,
                "expected_window_id": effective_window_id,
                "target_app": effective_app,
                "target_pid": target_pid.map(i64::from).or(observed_pid),
                "bring_to_front": bring_to_front,
                "restore_focus": restore_focus,
                "private_mode": opt_bool(obj, "private_mode", false)?,
                "compact": opt_bool(obj, "compact", false)?,
                "observe_after": opt_bool(obj, "observe_after", true)?,
                "include_image": opt_bool(obj, "include_image", true)?,
                "include_ocr": opt_bool(obj, "include_ocr", false)?,
                "max_width": opt_u32_range(obj, "max_width", 1024, 320, 2560)?,
                "max_elements": opt_u32_range(obj, "max_elements", 200, 1, 500)?,
                "commands": commands_json
            });
            Ok(worker_http_request_with_state(
                worker,
                "/act",
                worker_payload,
                json!({
                    "phase": "dispatched",
                    "mode": mode.as_str(),
                    "safety_report": safety_report
                }),
            ))
        }
        ActStep::FinishOk | ActStep::FinishAborted => unreachable!(),
    }
}

/// Compacts worker observation summary so `context_bytes * question_count`
/// always fits safely under `gents/decision`'s 12 KiB work cap.
fn compact_decision_context(obs: &Value, question_count: usize) -> Value {
    let per_question_budget = MAX_DECISION_CONTEXT_BUDGET / question_count.max(1);
    let mut elements = Vec::new();
    let mut used = 256usize;
    if let Some(arr) = obs.get("elements").and_then(Value::as_array) {
        for el in arr {
            let compact = json!({
                "id": el["id"],
                "role": el["role"],
                "title": el["title"],
                "label": el["label"],
                "value": el["value"].as_str().map(|v| v.chars().take(80).collect::<String>()),
                "in_dialog": el["in_dialog"],
                "is_password": el["is_password"]
            });
            let len = compact.to_string().len() + 2;
            if used + len > per_question_budget {
                break;
            }
            used += len;
            elements.push(compact);
        }
    }
    json!({
        "frontmost_app": obs.get("frontmost_app"),
        "target_app": obs.get("target_app"),
        "private_mode": obs.get("private_mode"),
        "frame_seq": obs.get("frame_seq"),
        "ocr_text": obs.get("ocr_text").and_then(Value::as_str).map(|s| s.chars().take(2000).collect::<String>()),
        "elements_included": elements.len(),
        "elements_total": obs.get("elements").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
        "elements": elements
    })
}

fn run_decide(input: &Value, obj: &Map<String, Value>, conn: &WorkerConn) -> Result<Value, String> {
    let visual = opt_bool(obj, "visual", false)?;
    let questions = obj
        .get("questions")
        .and_then(Value::as_object)
        .filter(|q| !q.is_empty() && q.len() <= MAX_DECISION_QUESTIONS)
        .ok_or_else(|| {
            format!("op=decide requires `questions` (1 to {MAX_DECISION_QUESTIONS} typed noul/choice/score questions)")
        })?;
    let decision_provider = parse_decision_provider(obj)?;
    let decision_endpoint = opt_str(obj, "decision_endpoint")?.unwrap_or(DEFAULT_DECISION_ENDPOINT);
    let decision_model = opt_str(obj, "decision_model")?
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let tool_calls_offered = input.get("tool_calls") == Some(&Value::Bool(true));
    let model_calls_offered = input.get("model_calls") == Some(&Value::Bool(true));
    let use_multimodal_decision =
        visual && tool_calls_offered && provider_supports_images(decision_provider);
    let use_vision_slot = visual && !use_multimodal_decision && model_calls_offered;

    // Early capability check BEFORE spending Round 1 on `/observe`.
    if visual && !use_multimodal_decision && !use_vision_slot {
        return Err(
            "visual=true requires either `tool_calls: true` + `gents/decision` with a multimodal provider (e.g. `d3_mini`, `google`, `openai`, `openrouter`, `typesafe`) or binding the optional `vision` inference slot"
                .to_owned(),
        );
    }
    if !visual && !tool_calls_offered {
        return Err(
            "op=decide requires granting BOTH `{\"plugin\": \"gents/darwin\", \"tool_calls\": true}` and `{\"plugin\": \"gents/decision\"}` in the calling agent's Tools"
                .to_owned(),
        );
    }

    let saved_phase = input
        .get("state")
        .and_then(|s| s.get("phase"))
        .and_then(Value::as_str);

    // Round 2b: vision model_slot answered (only trusted when paired with host state).
    if saved_phase == Some("decide_vision") {
        let model_results = input
            .get("model_results")
            .ok_or_else(|| "missing model_results after vision round".to_owned())?;
        let entry = model_results
            .get(VISION_REQ_ID)
            .ok_or_else(|| "host returned no result for vision model call".to_owned())?;
        if let Some(err) = entry.get("error").and_then(Value::as_str) {
            return Err(format!("vision model_slot error: {err}"));
        }
        return Ok(json!({
            "ok": true,
            "op": "decide",
            "backend": "vision_model_slot",
            "answer": entry.get("text").cloned().unwrap_or(Value::Null),
            "observation": input.get("state").and_then(|s| s.get("observation")).cloned().unwrap_or(Value::Null)
        }));
    }

    // Round 2a: gents/decision answered (only trusted when paired with host state).
    if saved_phase == Some("decide_tool") {
        let tool_results = input
            .get("tool_results")
            .ok_or_else(|| "missing tool_results after gents/decision round".to_owned())?;
        let entry = tool_results
            .get("decide")
            .ok_or_else(|| "host returned no result for gents/decision call".to_owned())?;
        if let Some(err) = entry.get("error").and_then(Value::as_str) {
            return Err(format!("gents/decision error: {err}"));
        }
        let result = entry.get("result").unwrap_or(entry);
        return Ok(json!({
            "ok": result.get("ok") == Some(&Value::Bool(true)),
            "op": "decide",
            "backend": "gents/decision",
            "decision": result,
            "observation": input.get("state").and_then(|s| s.get("observation")).cloned().unwrap_or(Value::Null)
        }));
    }

    // Round 1 -> Round 2: worker observation arrived.
    if saved_phase == Some("decide_observe") {
        let worker_results = input
            .get("http_results")
            .ok_or_else(|| "missing worker http_results after decide observe".to_owned())?;
        if let Some(refusal) = worker_error_response("decide", worker_results) {
            return Ok(refusal);
        }
        let obs = decode_worker_result(worker_results)?;
        let summary = compact_decision_context(&obs, questions.len());
        if use_vision_slot {
            let Some(image_b64) = obs.get("image_base64").and_then(Value::as_str) else {
                let reason = obs["image_error"]
                    .as_str()
                    .unwrap_or("worker observation did not include a JPEG image");
                return Err(reason.to_owned());
            };
            let prompt = format!(
                "Answer these desktop questions about the attached macOS screenshot and accessibility elements as concise JSON.\nElements: {}\nQuestions: {}",
                summary,
                Value::Object(questions.clone())
            );
            return Ok(json!({
                "model_calls": {
                    "requests": [{
                        "id": VISION_REQ_ID,
                        "prompt": prompt,
                        "images": [{
                            "mime": "image/jpeg",
                            "data_base64": image_b64
                        }],
                        "max_tokens": 512
                    }],
                    "state": { "phase": "decide_vision", "observation": summary }
                }
            }));
        }
        let mut args = Map::new();
        args.insert("op".into(), json!("decide"));
        args.insert("provider".into(), json!(decision_provider));
        if provider_is_self_hosted(decision_provider) {
            args.insert("endpoint".into(), json!(decision_endpoint));
        }
        if let Some(m) = decision_model {
            args.insert("model".into(), json!(m));
        }
        args.insert("context".into(), summary.clone());
        args.insert("questions".into(), Value::Object(questions.clone()));
        args.insert("record".into(), json!(true));
        args.insert("schema_name".into(), json!("DarwinScreenDecision"));
        args.insert("triggered_by".into(), json!("tool:darwin/decide"));
        if visual {
            let Some(image_b64) = obs.get("image_base64").and_then(Value::as_str) else {
                let reason = obs["image_error"]
                    .as_str()
                    .unwrap_or("worker observation did not include a JPEG image");
                return Err(reason.to_owned());
            };
            args.insert(
                "images".into(),
                json!([{"mime": "image/jpeg", "data_base64": image_b64}]),
            );
            args.insert("tags".into(), json!(["darwin", "decide", "visual"]));
        } else {
            args.insert("tags".into(), json!(["darwin", "decide"]));
        }
        return Ok(json!({
            "tool_calls": {
                "requests": [{
                    "id": "decide",
                    "tool_name": "decision",
                    "arguments": Value::Object(args)
                }],
                "state": { "phase": "decide_tool", "observation": summary }
            }
        }));
    }

    if input.get("http_calls") != Some(&Value::Bool(true)) {
        return Err("host offers no HTTP calls to reach the darwin worker".to_owned());
    }
    let (bring_to_front, restore_focus) = focus_params(obj)?;
    let body = json!({
        "target_app": opt_str(obj, "target_app")?,
        "target_pid": opt_pid(obj, "target_pid")?,
        "window_id": opt_pid(obj, "window_id")?,
        "private_mode": opt_bool(obj, "private_mode", false)?,
        "max_width": opt_u32_range(obj, "max_width", 1280, 320, 2560)?,
        "max_elements": opt_u32_range(obj, "max_elements", 200, 1, 500)?,
        "include_image": visual,
        "include_ocr": opt_bool(obj, "include_ocr", false)?,
        "bring_to_front": bring_to_front,
        "restore_focus": restore_focus
    });
    Ok(worker_http_request_with_state(
        conn,
        "/observe",
        body,
        json!({"phase": "decide_observe"}),
    ))
}

fn run(input: &Value) -> Result<Value, String> {
    let obj = input
        .as_object()
        .ok_or_else(|| "input must be a JSON object".to_owned())?;
    if let Some(unknown) = obj
        .keys()
        .find(|k| !KNOWN_FIELDS.contains(&k.as_str()) && !HOST_FIELDS.contains(&k.as_str()))
    {
        return Err(format!(
            "unknown field {unknown:?}; call op=help for supported parameters"
        ));
    }

    let op = opt_str(obj, "op")?.unwrap_or("observe");
    if op == "help" {
        let topic = opt_str(obj, "topic")?.unwrap_or("overview");
        return help_response(topic);
    }

    if !["doctor", "apps", "observe", "act", "instant", "decide", "stop"].contains(&op) {
        return Err(format!(
            "unknown op {op:?}; use help, doctor, apps, observe, act, instant, decide or stop"
        ));
    }

    let http_offered = input.get("http_calls") == Some(&Value::Bool(true));
    let (conn, unavailable_reason) = match extract_worker(input) {
        Ok(Some(c)) => (Some(c), None),
        Ok(None) => (None, Some("native macOS darwin worker service is not attached".to_owned())),
        Err(reason) => (None, Some(reason)),
    };

    if op == "act" || op == "instant" {
        return run_act_or_instant(
            input,
            obj,
            op,
            conn.as_ref(),
            unavailable_reason.as_deref(),
            http_offered,
        );
    }

    let Some(worker) = conn.as_ref() else {
        return Ok(unavailable_response(
            op,
            unavailable_reason
                .as_deref()
                .unwrap_or("native macOS darwin worker service is not attached"),
            http_offered,
        ));
    };

    match op {
        "decide" => run_decide(input, obj, worker),
        "doctor" => {
            if let Some(res) = input.get("http_results") {
                let mut body = decode_worker_result(res)?;
                if let Some(map) = body.as_object_mut() {
                    map.insert("ok".into(), json!(true));
                    map.insert("op".into(), json!("doctor"));
                }
                return Ok(body);
            }
            if !http_offered {
                return Err("host offers no HTTP calls to reach the darwin worker".to_owned());
            }
            Ok(worker_http_request(
                worker,
                "/doctor",
                json!({
                    "request_permissions": opt_bool(obj, "request_permissions", false)?
                }),
            ))
        }
        "apps" => {
            if let Some(res) = input.get("http_results") {
                let mut body = decode_worker_result(res)?;
                if let Some(map) = body.as_object_mut() {
                    map.insert("ok".into(), json!(true));
                    map.insert("op".into(), json!("apps"));
                }
                return Ok(body);
            }
            if !http_offered {
                return Err("host offers no HTTP calls to reach the darwin worker".to_owned());
            }
            Ok(worker_http_request(worker, "/apps", json!({})))
        }
        "observe" => {
            if let Some(res) = input.get("http_results") {
                if let Some(refusal) = worker_error_response("observe", res) {
                    return Ok(refusal);
                }
                let mut body = decode_worker_result(res)?;
                if let Some(map) = body.as_object_mut() {
                    map.insert("ok".into(), json!(true));
                    map.insert("op".into(), json!("observe"));
                }
                return Ok(wrap_with_image_part(body));
            }
            if !http_offered {
                return Err("host offers no HTTP calls to reach the darwin worker".to_owned());
            }
            let (bring_to_front, restore_focus) = focus_params(obj)?;
            let body = json!({
                "target_app": opt_str(obj, "target_app")?,
                "target_pid": opt_pid(obj, "target_pid")?,
                "window_id": opt_pid(obj, "window_id")?,
                "private_mode": opt_bool(obj, "private_mode", false)?,
                "compact": opt_bool(obj, "compact", false)?,
                "max_width": opt_u32_range(obj, "max_width", 1280, 320, 2560)?,
                "max_elements": opt_u32_range(obj, "max_elements", 200, 1, 500)?,
                "include_image": opt_bool(obj, "include_image", true)?,
                "include_ocr": opt_bool(obj, "include_ocr", false)?,
                "bring_to_front": bring_to_front,
                "restore_focus": restore_focus
            });
            Ok(worker_http_request(worker, "/observe", body))
        }
        "stop" => {
            if let Some(res) = input.get("http_results") {
                let mut body = decode_worker_result(res)?;
                if let Some(map) = body.as_object_mut() {
                    map.insert("ok".into(), json!(true));
                    map.insert("op".into(), json!("stop"));
                }
                return Ok(body);
            }
            if !http_offered {
                return Err("host offers no HTTP calls to reach the darwin worker".to_owned());
            }
            Ok(worker_http_request(worker, "/stop", json!({})))
        }
        _ => unreachable!(),
    }
}

fn main() -> std::io::Result<()> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let result = if bytes.len() > MAX_INPUT_BYTES {
        Err(format!("input may be at most {MAX_INPUT_BYTES} bytes"))
    } else {
        serde_json::from_slice::<Value>(&bytes)
            .map_err(|_| "input must be valid JSON".to_owned())
            .and_then(|input| run(&input))
    };
    let output = result.unwrap_or_else(|error| {
        let mut map = Map::new();
        map.insert("ok".into(), json!(false));
        map.insert("error".into(), json!(error));
        Value::Object(map)
    });
    std::io::stdout().write_all(output.to_string().as_bytes())
}

#[cfg(test)]
#[path = "conformance.rs"]
mod conformance;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
#[cfg(test)]
#[path = "spaces_tests.rs"]
mod spaces_tests;
