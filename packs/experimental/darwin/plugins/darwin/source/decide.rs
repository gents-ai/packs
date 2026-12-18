use serde_json::{Map, Value, json};

use crate::safety::{provider_is_self_hosted, provider_supports_images};
use crate::worker_io::{
    WorkerConn, decode_worker_result, worker_error_response, worker_http_request_with_state,
};
use crate::{
    DEFAULT_DECISION_ENDPOINT, MAX_DECISION_CONTEXT_BUDGET, MAX_DECISION_QUESTIONS, VISION_REQ_ID,
    focus_params, opt_bool, opt_pid, opt_str, opt_u32_range, parse_decision_provider,
};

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

pub fn run_decide(
    input: &Value,
    obj: &Map<String, Value>,
    conn: &WorkerConn,
) -> Result<Value, String> {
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
