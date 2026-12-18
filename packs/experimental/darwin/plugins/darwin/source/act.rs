use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::commands::{
    MAX_LINES_PER_CALL, MAX_TOTAL_WAIT_MS, ParsedCommand, parse_command_line, parse_instant,
};
use crate::risk_batch::{
    build_batched_decision_requests, compute_confirm_digest, parse_batched_decision_result,
};
use crate::safety::{
    DecisionOutcome, ElementMeta, FastPathKind, Mode, ModeVerdict, SafetyVerdict, assess_static,
    batch_hard_deny, mode_allows, provider_supports_images, safety_verdict,
};
use crate::worker_io::{
    WorkerConn, collect_label_targets, collect_ocr_targets, decode_worker_result,
    parse_authoritative_elements, unavailable_response, worker_command_json, worker_error_response,
    worker_http_request_with_state, wrap_with_image_part,
};
use crate::{
    ActPhase, ActStep, DEFAULT_DECISION_ENDPOINT, act_step, focus_params, opt_bool, opt_i32,
    opt_pid, opt_str, opt_u32_range, parse_decision_provider,
};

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
    let arr = obj.get("lines").and_then(Value::as_array).ok_or_else(|| {
        "op=act requires `lines` (an array of 1 to 32 command strings)".to_owned()
    })?;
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

fn state_target_map(input: &Value, key: &str) -> BTreeMap<usize, Value> {
    input
        .get("state")
        .and_then(|st| st.get(key))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    let idx = usize::try_from(t["line_index"].as_u64()?).ok()?;
                    Some((idx, t.clone()))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn run_act_or_instant(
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

    let mut mode_refusals = Vec::new();
    for (idx, cmd) in parsed.iter().enumerate() {
        if mode_allows(mode, cmd.class, allow_drive) == ModeVerdict::Refuse {
            let why = match mode {
                Mode::Background => {
                    "background mode permits only accessibility element actions (#N), `open`, and `wait` — not raw pointer or keyboard input"
                }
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

    let mut referenced_ids: Vec<u32> = parsed.iter().filter_map(|c| c.element_id).collect();
    referenced_ids.sort_unstable();
    referenced_ids.dedup();
    let mut marker_points: Vec<Value> = Vec::new();
    for cmd in &parsed {
        for (kx, ky) in [("x", "y"), ("x1", "y1"), ("x2", "y2")] {
            if let (Some(x), Some(y)) = (
                cmd.args.get(kx).and_then(Value::as_i64),
                cmd.args.get(ky).and_then(Value::as_i64),
            ) {
                marker_points.push(json!({"x": x, "y": y}));
            }
        }
    }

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

    struct InspectedContext {
        phase: ActPhase,
        elements: BTreeMap<u32, ElementMeta>,
        frame_seq: Option<u64>,
        pid: Option<i64>,
        window_id: Option<i64>,
        app: Option<String>,
        image_b64: Option<String>,
        image_size: Option<(u64, u64)>,
    }

    let inspected_ctx = if saved_phase == Some("inspecting") {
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
        InspectedContext {
            phase: ActPhase::Inspected,
            elements: map,
            frame_seq: inspected.get("frame_seq").and_then(Value::as_u64),
            pid: inspected.get("target_pid").and_then(Value::as_i64),
            window_id: inspected.get("window_id").and_then(Value::as_i64),
            app: inspected
                .get("target_app")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            image_b64: inspected
                .get("image_base64")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            image_size: img_size,
        }
    } else if saved_phase == Some("deciding") {
        let st = input.get("state").unwrap_or(&Value::Null);
        InspectedContext {
            phase: ActPhase::Decided,
            elements: parse_authoritative_elements(&st["elements"]),
            frame_seq: st.get("frame_seq").and_then(Value::as_u64),
            pid: st.get("target_pid").and_then(Value::as_i64),
            window_id: st.get("window_id").and_then(Value::as_i64),
            app: st
                .get("target_app")
                .and_then(Value::as_str)
                .map(str::to_owned),
            image_b64: None,
            image_size: None,
        }
    } else {
        InspectedContext {
            phase: ActPhase::Start,
            elements: BTreeMap::new(),
            frame_seq: None,
            pid: None,
            window_id: None,
            app: None,
            image_b64: None,
            image_size: None,
        }
    };
    let phase = inspected_ctx.phase;
    let mut authoritative_elements = inspected_ctx.elements;
    let observed_frame_seq = inspected_ctx.frame_seq;
    let observed_pid = inspected_ctx.pid;
    let observed_window_id = inspected_ctx.window_id;
    let observed_app = inspected_ctx.app;
    let inspected_image_b64 = inspected_ctx.image_b64;
    let inspected_image_size = inspected_ctx.image_size;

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
        Some("deciding") => state_target_map(input, "ocr_targets"),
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
        Some("deciding") => state_target_map(input, "label_targets"),
        _ => BTreeMap::new(),
    };
    let mut label_metas: BTreeMap<usize, ElementMeta> = BTreeMap::new();
    for (&idx, t) in &label_resolved {
        let meta = ElementMeta::from_json(&t["element"]);
        if let Some(id) = t["element_id"].as_u64().and_then(|v| u32::try_from(v).ok()) {
            authoritative_elements
                .entry(id)
                .or_insert_with(|| meta.clone());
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
            Some(
                "confirmed=true requires the matching `confirm_digest` returned by status=needs_confirmation",
            ),
        )
    } else {
        (
            false,
            Some(
                "confirm_digest does not match these exact lines, mode, or target elements; obtain fresh operator approval",
            ),
        )
    };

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
    let want_visual_risk = conn.is_some()
        && http_offered
        && decision_available
        && provider_supports_images(decision_provider);
    let needs_inspect = !referenced_ids.is_empty()
        || (!label_refs.is_empty() && phase == ActPhase::Start)
        || (!ocr_refs.is_empty() && phase == ActPhase::Start)
        || (want_visual_risk && any_needs_decision);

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
                FastPathKind::SafeTextField => "cleared safe text-field fast path".to_owned(),
                FastPathKind::ElementNav => {
                    "cleared read-only element navigation fast path".to_owned()
                }
                FastPathKind::PointerNav => {
                    "cleared non-clicking pointer navigation fast path".to_owned()
                }
                FastPathKind::Other => "cleared fast path".to_owned(),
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
                return Err(
                    "host offers no HTTP calls to inspect elements on the darwin worker".to_owned(),
                );
            }
            let worker = conn.expect("actStep checked has_worker");
            let capture_for_risk =
                decision_available && provider_supports_images(decision_provider);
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
