//! Typed `schema` compilation, canonical SHA-256 schema hashing, question
//! validation, typed `record` decoding, and DefraDB `DecisionRecord` write
//! construction.

use serde_json::{Map, Value, json};

use crate::{Failure, invalid};

pub const MAX_QUESTIONS: usize = 16;
pub const MAX_CRITERIA: usize = 32;
pub const MAX_TAGS: usize = 16;
pub const MAX_TAG_CHARS: usize = 64;
const MAX_RECORD_FIELD_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone)]
pub enum CompiledField {
    Boolean { threshold: f64 },
    Enum,
    Score,
}

#[derive(Debug, Clone)]
pub struct CompiledSchema {
    pub name: String,
    pub questions: Map<String, Value>,
    pub fields: Vec<(String, CompiledField)>,
}

/// Parses and validates raw `questions` (`noul` / `choice` / `score`).
pub fn parse_questions(value: &Value) -> Result<Map<String, Value>, Failure> {
    let map = value
        .as_object()
        .filter(|m| !m.is_empty() && m.len() <= MAX_QUESTIONS)
        .ok_or_else(|| {
            invalid(format!(
                "questions must be an object with 1 to {MAX_QUESTIONS} entries"
            ))
        })?;
    for (name, question) in map {
        if name.trim().is_empty() {
            return Err(invalid("question names must not be empty"));
        }
        check_question(question).map_err(|e| invalid(format!("question {name:?}: {e}")))?;
    }
    Ok(map.clone())
}

/// Lean: `Packs.Decision.questionAccepted`.
pub fn check_question(value: &Value) -> Result<(), String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "must be an object".to_owned())?;
    if let Some(field) = obj
        .keys()
        .find(|k| !["type", "instructions", "criteria"].contains(&k.as_str()))
    {
        return Err(format!("field {field:?} is not known"));
    }
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "type must be choice, noul or score".to_owned())?;
    let instructions = obj
        .get("instructions")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if instructions.is_empty() {
        return Err("nonempty instructions are required".to_owned());
    }
    let criteria = obj.get("criteria");
    match kind {
        "noul" => {
            if criteria.is_some() {
                return Err("noul takes no criteria".to_owned());
            }
        }
        "choice" => {
            let Some(options) = criteria.and_then(Value::as_object) else {
                return Err("choice criteria must be an object of 2 to 32 options".to_owned());
            };
            if !(2..=MAX_CRITERIA).contains(&options.len()) {
                return Err(format!(
                    "choice criteria must have 2 to {MAX_CRITERIA} options"
                ));
            }
            if options
                .iter()
                .any(|(k, v)| k.trim().is_empty() || !(v.is_string() || v.is_null()))
            {
                return Err(
                    "choice criteria must map nonempty option names to string or null".to_owned(),
                );
            }
        }
        "score" => {
            let Some(labels) = criteria.and_then(Value::as_array) else {
                return Err("score criteria must be an array of 2 to 32 labels".to_owned());
            };
            if !(2..=MAX_CRITERIA).contains(&labels.len()) {
                return Err(format!(
                    "score criteria must have 2 to {MAX_CRITERIA} labels"
                ));
            }
            if labels
                .iter()
                .any(|v| v.as_str().map(str::trim).unwrap_or("").is_empty())
            {
                return Err("score criteria labels must be nonempty strings".to_owned());
            }
        }
        _ => return Err("type must be choice, noul or score".to_owned()),
    }
    Ok(())
}

/// Compiles a typed `schema` (`{name, fields}`) into canonical decision
/// `questions` plus field metadata for decoding a typed `record`.
pub fn compile_schema(value: &Value) -> Result<CompiledSchema, Failure> {
    let obj = value
        .as_object()
        .ok_or_else(|| invalid("schema must be an object with name and fields"))?;
    if let Some(extra) = obj
        .keys()
        .find(|k| !["name", "fields"].contains(&k.as_str()))
    {
        return Err(invalid(format!(
            "schema field {extra:?} is not known; expected name and fields"
        )));
    }
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("schema.name must be a non-empty string"))?
        .to_owned();
    let fields_map = obj
        .get("fields")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty() && m.len() <= MAX_QUESTIONS)
        .ok_or_else(|| {
            invalid(format!(
                "schema.fields must be an object with 1 to {MAX_QUESTIONS} entries"
            ))
        })?;

    let mut questions = Map::with_capacity(fields_map.len());
    let mut fields = Vec::with_capacity(fields_map.len());

    for (field_name, spec) in fields_map {
        if field_name.trim().is_empty() {
            return Err(invalid("schema field names must not be empty"));
        }
        let spec_obj = spec
            .as_object()
            .ok_or_else(|| invalid(format!("schema.fields.{field_name} must be an object")))?;
        let kind = spec_obj
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                invalid(format!(
                    "schema.fields.{field_name}.type must be boolean, enum or score"
                ))
            })?;
        let instructions = spec_obj
            .get("instructions")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                invalid(format!(
                    "schema.fields.{field_name}.instructions must be a non-empty string"
                ))
            })?;

        let (question, compiled_field) = match kind {
            "boolean" => {
                if let Some(extra) = spec_obj
                    .keys()
                    .find(|k| !["type", "instructions", "threshold"].contains(&k.as_str()))
                {
                    return Err(invalid(format!(
                        "schema.fields.{field_name} has unknown field {extra:?}"
                    )));
                }
                let threshold = match spec_obj.get("threshold") {
                    None | Some(Value::Null) => 0.5,
                    Some(v) => v
                        .as_f64()
                        .filter(|t| t.is_finite() && *t > 0.0 && *t < 1.0)
                        .ok_or_else(|| {
                            invalid(format!(
                                "schema.fields.{field_name}.threshold must be a number strictly between 0 and 1"
                            ))
                        })?,
                };
                (
                    json!({"type": "noul", "instructions": instructions}),
                    CompiledField::Boolean { threshold },
                )
            }
            "enum" => {
                if let Some(extra) = spec_obj
                    .keys()
                    .find(|k| !["type", "instructions", "options", "values"].contains(&k.as_str()))
                {
                    return Err(invalid(format!(
                        "schema.fields.{field_name} has unknown field {extra:?}"
                    )));
                }
                let criteria = match (spec_obj.get("options"), spec_obj.get("values")) {
                    (Some(_), Some(_)) => {
                        return Err(invalid(format!(
                            "schema.fields.{field_name} must specify either options or values, not both"
                        )));
                    }
                    (Some(opts), None) => opts.clone(),
                    (None, Some(vals)) => {
                        let arr = vals.as_array().ok_or_else(|| {
                            invalid(format!(
                                "schema.fields.{field_name}.values must be an array of 2 to {MAX_CRITERIA} strings"
                            ))
                        })?;
                        let mut map = Map::new();
                        for v in arr {
                            let s = v
                                .as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .ok_or_else(|| {
                                    invalid(format!(
                                        "schema.fields.{field_name}.values entries must be non-empty strings"
                                    ))
                                })?;
                            if map.insert(s.to_owned(), Value::Null).is_some() {
                                return Err(invalid(format!(
                                    "schema.fields.{field_name}.values contains duplicate {s:?}"
                                )));
                            }
                        }
                        Value::Object(map)
                    }
                    (None, None) => {
                        return Err(invalid(format!(
                            "schema.fields.{field_name} requires options or values"
                        )));
                    }
                };
                (
                    json!({
                        "type": "choice",
                        "instructions": instructions,
                        "criteria": criteria,
                    }),
                    CompiledField::Enum,
                )
            }
            "score" => {
                if let Some(extra) = spec_obj
                    .keys()
                    .find(|k| !["type", "instructions", "scale"].contains(&k.as_str()))
                {
                    return Err(invalid(format!(
                        "schema.fields.{field_name} has unknown field {extra:?}"
                    )));
                }
                let scale = spec_obj.get("scale").cloned().ok_or_else(|| {
                    invalid(format!(
                        "schema.fields.{field_name} requires scale (array of 2 to {MAX_CRITERIA} labels)"
                    ))
                })?;
                (
                    json!({
                        "type": "score",
                        "instructions": instructions,
                        "criteria": scale,
                    }),
                    CompiledField::Score,
                )
            }
            other => {
                return Err(invalid(format!(
                    "schema.fields.{field_name}.type {other:?} is not supported; use boolean, enum or score"
                )));
            }
        };

        check_question(&question)
            .map_err(|e| invalid(format!("schema.fields.{field_name}: {e}")))?;
        questions.insert(field_name.clone(), question);
        fields.push((field_name.clone(), compiled_field));
    }

    Ok(CompiledSchema {
        name,
        questions,
        fields,
    })
}

/// Parses optional `tags` (0..=16 unique non-empty trimmed strings, each <= 64 chars).
pub fn parse_tags(value: Option<&Value>) -> Result<Vec<String>, Failure> {
    let Some(val) = value.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let arr = val
        .as_array()
        .ok_or_else(|| invalid("tags must be an array of strings"))?;
    if arr.len() > MAX_TAGS {
        return Err(invalid(format!(
            "tags may contain at most {MAX_TAGS} items"
        )));
    }
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let s = item
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid(format!("tags[{idx}] must be a non-empty string")))?;
        if s.chars().count() > MAX_TAG_CHARS {
            return Err(invalid(format!(
                "tags[{idx}] exceeds {MAX_TAG_CHARS} characters"
            )));
        }
        if !out.iter().any(|existing| existing == s) {
            out.push(s.to_owned());
        }
    }
    Ok(out)
}

/// Decodes validated answers into a flat typed JSON object matching the schema.
pub fn decode_typed_record(
    schema: &CompiledSchema,
    answers: &Map<String, Value>,
) -> Map<String, Value> {
    let mut record = Map::with_capacity(schema.fields.len());
    for (name, kind) in &schema.fields {
        let Some(ans) = answers.get(name) else {
            continue;
        };
        let typed = match kind {
            CompiledField::Boolean { threshold } => ans
                .get("noul")
                .and_then(Value::as_f64)
                .map(|p| Value::Bool(p >= *threshold)),
            CompiledField::Enum => ans.get("choice").cloned(),
            CompiledField::Score => ans.get("score").cloned(),
        };
        if let Some(v) = typed {
            record.insert(name.clone(), v);
        }
    }
    record
}

/// Deterministic `sha256:<hex>` digest over the canonical schema name,
/// compiled questions, and boolean thresholds (since `serde_json::Map` uses
/// sorted keys by default).
pub fn compute_schema_hash(
    schema_name: &str,
    questions: &Map<String, Value>,
    compiled: Option<&CompiledSchema>,
) -> String {
    let mut thresholds = Map::new();
    if let Some(s) = compiled {
        for (name, kind) in &s.fields {
            if let CompiledField::Boolean { threshold } = kind {
                thresholds.insert(name.clone(), json!(threshold));
            }
        }
    }
    let canonical = json!({
        "schema_name": schema_name,
        "questions": Value::Object(questions.clone()),
        "thresholds": Value::Object(thresholds),
    })
    .to_string();
    format!("sha256:{}", sha256_hex(canonical.as_bytes()))
}

pub fn sha256_hex(data: &[u8]) -> String {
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

fn bounded_json_string(value: &Value) -> String {
    let text = value.to_string();
    if text.len() <= MAX_RECORD_FIELD_BYTES {
        return text;
    }
    let mut cut = MAX_RECORD_FIELD_BYTES.saturating_sub(3);
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}...", &text[..cut])
}

/// Formats the current UTC wall-clock time as RFC3339 with milliseconds
/// (`YYYY-MM-DDTHH:MM:SS.sssZ`), which sorts identically lexicographically and
/// chronologically.
pub fn now_rfc3339_utc_millis() -> String {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let days = (total_secs / 86_400) as i64;
    let rem = total_secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    // Howard Hinnant's civil-from-days algorithm (UTC proleptic Gregorian).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}

/// Constructs a `DecisionRecord` DefraDB insert write. Omits `caller_did`
/// because the host stamps it from `manifest.json` `data.stamped`, omits
/// `tags` when empty so DefraDB mutations never receive `[]`, and binds any
/// attached `image_hashes` into `context_json` without persisting raw pixels.
#[allow(clippy::too_many_arguments)]
pub fn build_record_write(
    schema_name: &str,
    schema_hash: &str,
    triggered_by: &str,
    tags: &[String],
    image_hashes: &[String],
    provider: &str,
    endpoint: &str,
    model: &str,
    context: &Value,
    questions: &Map<String, Value>,
    answers: &Map<String, Value>,
    record: Option<&Map<String, Value>>,
    recorded_at: &str,
) -> Value {
    let record_json = record
        .map(|r| Value::Object(r.clone()).to_string())
        .unwrap_or_else(|| "{}".to_owned());
    let audited_context = if image_hashes.is_empty() {
        context.clone()
    } else if let Some(obj) = context.as_object() {
        let mut copy = obj.clone();
        copy.insert("_image_hashes".into(), json!(image_hashes));
        Value::Object(copy)
    } else {
        json!({"value": context, "_image_hashes": image_hashes})
    };
    let mut fields = Map::new();
    fields.insert("schema_name".into(), json!(schema_name));
    fields.insert("schema_hash".into(), json!(schema_hash));
    fields.insert("triggered_by".into(), json!(triggered_by));
    if !tags.is_empty() {
        fields.insert("tags".into(), json!(tags));
    }
    fields.insert("provider".into(), json!(provider));
    fields.insert("endpoint".into(), json!(endpoint));
    fields.insert("model".into(), json!(model));
    fields.insert(
        "context_json".into(),
        json!(bounded_json_string(&audited_context)),
    );
    fields.insert(
        "questions_json".into(),
        json!(bounded_json_string(&Value::Object(questions.clone()))),
    );
    fields.insert(
        "answers_json".into(),
        json!(bounded_json_string(&Value::Object(answers.clone()))),
    );
    fields.insert("record_json".into(), json!(record_json));
    fields.insert("ok".into(), json!(true));
    fields.insert("error".into(), json!(""));
    fields.insert("recorded_at".into(), json!(recorded_at));
    json!({
        "op": "insert",
        "collection": "DecisionRecord",
        "fields": Value::Object(fields),
    })
}
