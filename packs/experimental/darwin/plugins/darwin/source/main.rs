mod act;
mod commands;
mod decide;
mod help;
mod risk_batch;
mod safety;
mod worker_io;

use std::io::{Read, Write};

use serde_json::{Map, Value, json};

use crate::act::run_act_or_instant;
use crate::decide::run_decide;
use crate::help::help_response;
use crate::safety::{DECISION_PROVIDERS, Mode};
use crate::worker_io::{
    decode_worker_result, extract_worker, unavailable_response, worker_error_response,
    worker_http_request, wrap_with_image_part,
};

const MAX_INPUT_BYTES: usize = 1024 * 1024;
pub(crate) const DEFAULT_DECISION_PROVIDER: &str = "d3_mini";
pub(crate) const DEFAULT_DECISION_ENDPOINT: &str = "local";
pub(crate) const WORKER_REQ_ID: &str = "worker";
pub(crate) const VISION_REQ_ID: &str = "vision";
pub(crate) const MAX_DECISION_QUESTIONS: usize = 16;
pub(crate) const MAX_DECISION_CONTEXT_BUDGET: usize = 9_600;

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
    #[cfg(test)]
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

pub(crate) fn opt_bool(obj: &Map<String, Value>, key: &str, default: bool) -> Result<bool, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

pub(crate) fn focus_params(obj: &Map<String, Value>) -> Result<(bool, bool), String> {
    Ok((
        opt_bool(obj, "bring_to_front", false)?,
        opt_bool(obj, "restore_focus", false)?,
    ))
}

pub(crate) fn opt_str<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

pub(crate) fn opt_i32(obj: &Map<String, Value>, key: &str, default: i32) -> Result<i32, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => n
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| format!("{key} must be a 32-bit integer")),
        Some(_) => Err(format!("{key} must be an integer")),
    }
}

pub(crate) fn opt_u32_range(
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

pub(crate) fn parse_decision_provider(obj: &Map<String, Value>) -> Result<&str, String> {
    let provider = opt_str(obj, "decision_provider")?.unwrap_or(DEFAULT_DECISION_PROVIDER);
    if !DECISION_PROVIDERS.contains(&provider) {
        return Err(format!(
            "decision_provider {provider:?} is not supported; use {}",
            DECISION_PROVIDERS.join(", ")
        ));
    }
    Ok(provider)
}

pub(crate) fn opt_pid(obj: &Map<String, Value>, key: &str) -> Result<Option<i32>, String> {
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

    if ![
        "doctor", "apps", "observe", "act", "instant", "decide", "stop",
    ]
    .contains(&op)
    {
        return Err(format!(
            "unknown op {op:?}; use help, doctor, apps, observe, act, instant, decide or stop"
        ));
    }

    let http_offered = input.get("http_calls") == Some(&Value::Bool(true));
    let (conn, unavailable_reason) = match extract_worker(input) {
        Ok(Some(c)) => (Some(c), None),
        Ok(None) => (
            None,
            Some("native macOS darwin worker service is not attached".to_owned()),
        ),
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
#[path = "spaces_tests.rs"]
mod spaces_tests;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
