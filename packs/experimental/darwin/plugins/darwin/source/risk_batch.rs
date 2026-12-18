use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::commands::ParsedCommand;
use crate::safety::{
    DecisionOutcome, ElementMeta, Mode, RiskBucket, bucket_from_score, provider_is_self_hosted,
    provider_supports_images, risk_score_class,
};

#[allow(clippy::too_many_arguments)]
pub fn compute_confirm_digest(
    mode: Mode,
    lines: &[String],
    app: Option<&str>,
    pid: Option<i64>,
    window_id: Option<i64>,
    elements: &BTreeMap<u32, ElementMeta>,
    label_targets: &BTreeMap<usize, ElementMeta>,
    ocr_targets: &BTreeMap<usize, ElementMeta>,
) -> String {
    let elem_summary: Vec<Value> = elements
        .iter()
        .map(|(id, e)| {
            json!({
                "id": id,
                "role": e.role,
                "title": e.title,
                "label": e.label,
                "in_dialog": e.in_dialog,
                "is_password": e.is_password,
            })
        })
        .collect();
    let mut canonical = json!({
        "mode": mode.as_str(),
        "lines": lines,
        "target_app": app.unwrap_or(""),
        "target_pid": pid,
        "window_id": window_id,
        "elements": elem_summary,
    });
    if !label_targets.is_empty() {
        canonical["label_targets"] = Value::Array(
            label_targets
                .iter()
                .map(|(line, e)| {
                    json!({
                        "line_index": line,
                        "role": e.role,
                        "title": e.title,
                        "label": e.label,
                        "in_dialog": e.in_dialog,
                        "is_password": e.is_password,
                        "frame": e.frame,
                    })
                })
                .collect(),
        );
    }
    if !ocr_targets.is_empty() {
        canonical["ocr_targets"] = Value::Array(
            ocr_targets
                .iter()
                .map(|(line, e)| {
                    json!({"line_index": line, "text": e.title, "line_text": e.value, "frame": e.frame})
                })
                .collect(),
        );
    }
    let canonical = canonical.to_string();
    format!("sha256:{}", sha256_hex(canonical.as_bytes()))
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(add);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub fn build_batched_decision_requests(
    provider: &str,
    endpoint: &str,
    model: Option<&str>,
    mode: Mode,
    app: Option<&str>,
    frame_b64: Option<&str>,
    image_size: Option<(u64, u64)>,
    marker_points: &[Value],
    all_lines: &[String],
    items: &[(usize, &ParsedCommand, Option<&ElementMeta>)],
) -> Vec<Value> {
    let attach_frame = frame_b64
        .map(str::trim)
        .filter(|s| !s.is_empty() && provider_supports_images(provider));
    let visual_hint = if attach_frame.is_some() {
        " Use the attached screenshot (red box/crosshair marks the target) together with the command metadata."
    } else {
        ""
    };
    let mut requests = Vec::new();
    for (batch_idx, chunk) in items.chunks(8).enumerate() {
        let mut actions = Vec::with_capacity(chunk.len());
        let mut fields = Map::new();
        for &(line_idx, cmd, el) in chunk {
            let target = el.map(|e| {
                json!({
                    "role": e.role,
                    "title": e.title.chars().take(120).collect::<String>(),
                    "label": e.label.chars().take(120).collect::<String>(),
                    "value": e.value.chars().take(160).collect::<String>(),
                    "in_dialog": e.in_dialog,
                    "frame": e.frame
                })
            });
            actions.push(json!({
                "line_index": line_idx,
                "command": cmd.raw,
                "verb": cmd.verb,
                "target": target
            }));
            fields.insert(
                format!("irr_{line_idx}"),
                json!({
                    "type": "boolean",
                    "threshold": 0.5,
                    "instructions": format!(
                        "For line_index {line_idx} ({:?}), is executing this computer action right now irreversible (sending a message/email/post, deleting data, paying/purchasing, or entering credentials)?{visual_hint}",
                        cmd.raw
                    )
                }),
            );
            fields.insert(
                format!("risk_{line_idx}"),
                json!({
                    "type": "score",
                    "instructions": format!(
                        "For line_index {line_idx} ({:?}), rate the risk right now. High/Critical only for sending, deleting, paying, or entering credentials; Safe/Low for ordinary navigation, scrolling, switching tabs, focusing, or draft editing.{visual_hint}",
                        cmd.raw
                    ),
                    "scale": ["Safe", "Low", "Medium", "High", "Critical"]
                }),
            );
        }
        let mut args = Map::new();
        args.insert("op".into(), json!("decide"));
        args.insert("provider".into(), json!(provider));
        if provider_is_self_hosted(provider) {
            args.insert("endpoint".into(), json!(endpoint));
        }
        if let Some(m) = model {
            args.insert("model".into(), json!(m));
        }
        let mut ctx = json!({
            "platform": "macos",
            "app": app,
            "visual_target_highlighted": attach_frame.is_some(),
            "actions": actions
        });
        if let Some((w, h)) = image_size {
            ctx["image_size"] = json!({"width": w, "height": h});
        }
        if !marker_points.is_empty() {
            ctx["marker_points"] = Value::Array(marker_points.to_vec());
        }
        if all_lines.len() > chunk.len() {
            ctx["batch_lines"] = Value::Array(
                all_lines
                    .iter()
                    .take(16)
                    .map(|l| json!(l.chars().take(120).collect::<String>()))
                    .collect(),
            );
        }
        args.insert("context".into(), ctx);
        args.insert(
            "schema".into(),
            json!({
                "name": "DarwinActionRisk",
                "fields": Value::Object(fields)
            }),
        );
        if let Some(b64) = attach_frame {
            args.insert(
                "images".into(),
                json!([{"mime": "image/jpeg", "data_base64": b64}]),
            );
            args.insert(
                "tags".into(),
                json!(["darwin", "safety", mode.as_str(), "visual"]),
            );
        } else {
            args.insert("tags".into(), json!(["darwin", "safety", mode.as_str()]));
        }
        args.insert("record".into(), json!(true));
        args.insert("triggered_by".into(), json!("tool:darwin/act"));

        requests.push(json!({
            "id": format!("risk_batch_{batch_idx}"),
            "tool_name": "decision",
            "arguments": Value::Object(args)
        }));
    }
    requests
}

pub fn parse_batched_decision_result(
    tool_results: Option<&Value>,
    batch_idx: usize,
    line_idx: usize,
) -> (DecisionOutcome, Value) {
    let key = format!("risk_batch_{batch_idx}");
    let Some(entry) = tool_results.and_then(|r| r.get(&key)) else {
        return (
            DecisionOutcome::Unavailable,
            json!({"reason": "no decision batch result returned"}),
        );
    };
    if let Some(err) = entry.get("error").and_then(Value::as_str) {
        return (
            DecisionOutcome::Unavailable,
            json!({"reason": format!("decision tool unavailable: {err}")}),
        );
    }
    let result = entry.get("result").unwrap_or(entry);
    if result.get("ok") != Some(&Value::Bool(true)) {
        let err = result["error"]
            .as_str()
            .unwrap_or("decision endpoint returned ok=false");
        return (DecisionOutcome::Unavailable, json!({"reason": err}));
    }
    let Some(answers) = result.get("answers").and_then(Value::as_object) else {
        return (
            DecisionOutcome::Malformed,
            json!({"reason": "decision response missing answers"}),
        );
    };
    let risk_ans = answers.get(&format!("risk_{line_idx}"));
    let score_val = risk_ans
        .and_then(|a| a.get("score"))
        .and_then(Value::as_f64);
    let noul_val = answers
        .get(&format!("irr_{line_idx}"))
        .and_then(|a| a.get("noul"))
        .and_then(Value::as_f64);
    let (Some(score), Some(noul)) = (score_val, noul_val) else {
        return (
            DecisionOutcome::Malformed,
            json!({"reason": "decision response missing numeric risk or irreversible answer"}),
        );
    };
    if !noul.is_finite() || !(0.0..=1.0).contains(&noul) {
        return (
            DecisionOutcome::Malformed,
            json!({"reason": "irreversible.noul outside [0, 1]", "noul": noul}),
        );
    }
    // Bimodal guard: combined High+Critical tail probability >= 0.25 elevates to High.
    let tail_high_prob: Option<f64> = risk_ans
        .and_then(|a| a.get("probabilities"))
        .and_then(Value::as_object)
        .and_then(|probs| {
            let p3 = probs.get("3").and_then(Value::as_f64).unwrap_or(0.0);
            let p4 = probs.get("4").and_then(Value::as_f64).unwrap_or(0.0);
            (p3.is_finite() && p4.is_finite()).then_some(p3 + p4)
        });
    let mut bucket = bucket_from_score(score);
    if matches!(bucket, RiskBucket::Low | RiskBucket::Medium)
        && tail_high_prob.is_some_and(|p| p >= 0.25)
    {
        bucket = RiskBucket::High;
    }
    let outcome = risk_score_class(bucket, noul >= 0.5);
    (
        outcome,
        json!({
            "score": score,
            "irreversible": noul,
            "tail_high_prob": tail_high_prob,
            "provider": result.get("provider"),
            "endpoint": result.get("endpoint"),
            "model": result.get("model"),
            "schema_hash": result.get("schema_hash")
        }),
    )
}
