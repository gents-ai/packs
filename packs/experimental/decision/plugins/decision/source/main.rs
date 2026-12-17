//! Multi-backend decision-model plugin (`gents/decision`).
//!
//! Supports local/fleet self-hosted decision endpoints (`d3_mini`, `systemone`,
//! `nemotron`) and hosted decision APIs (`typesafe`, `openrouter`, `openai`,
//! `google`) with optional multimodal `images`, typed `schema` compilation +
//! deterministic `schema_hash`, provenance (`triggered_by`, `tags`), and
//! automatic DefraDB `DecisionRecord` persistence (`writes` + `op=history`).
//!
//! The plugin never opens a socket: it hands the host one HTTP request
//! (`http_calls`) or one DefraDB query (`data_calls`) and reads the host's
//! answer on the second round.

mod providers;
mod schema;

use std::io::{Read, Write};

use serde_json::{Map, Value, json};

use crate::providers::{
    ALLOW_ENV_KEYS, DECIDE_ROUTE, DEFAULT_ENDPOINT, Endpoint, HEALTH_ROUTE, MAX_IMAGES,
    MAX_IMAGE_BASE64_BYTES, PRESETS, Provider, build_decide_request, lookup_api_key,
    normalize_answers, parse_api_key_env, parse_images, resolve_target,
};
use crate::schema::{
    CompiledSchema, MAX_CRITERIA, MAX_QUESTIONS, MAX_TAGS, build_record_write, compile_schema,
    compute_schema_hash, decode_typed_record, now_rfc3339_utc_millis, parse_questions, parse_tags,
    sha256_hex,
};

const REQUEST_ID: &str = "decision";
const HISTORY_ID: &str = "history";
const MAX_INPUT_BYTES: usize = 512 * 1024;
/// Decision servers read the whole text/JSON context once per question and
/// finish an abandoned request, so text work is bounded before sending.
const MAX_WORK_BYTES: usize = 12 * 1024;
const MAX_DETAIL_CHARS: usize = 400;
const MAX_TRIGGERED_BY_CHARS: usize = 128;
const DEFAULT_HISTORY_LIMIT: u64 = 20;
const MAX_HISTORY_LIMIT: u64 = 256;
const MAX_HISTORY_OFFSET: u64 = 100_000;

const KNOWN_FIELDS: [&str; 19] = [
    "op",
    "provider",
    "endpoint",
    "model",
    "api_key_env",
    "context",
    "questions",
    "schema",
    "images",
    "record",
    "schema_name",
    "schema_hash",
    "triggered_by",
    "tags",
    "tag",
    "limit",
    "offset",
    "since",
    "until",
];
const HOST_FIELDS: [&str; 5] = [
    "http_calls",
    "http_results",
    "data_calls",
    "data_results",
    "state",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Decide,
    Health,
    History,
    Help,
}

#[derive(Debug)]
struct Failure {
    error: String,
    /// Whether repeating the exact same call later may succeed.
    retryable: bool,
}

fn invalid(error: impl Into<String>) -> Failure {
    Failure {
        error: error.into(),
        retryable: false,
    }
}

fn transient(error: impl Into<String>) -> Failure {
    Failure {
        error: error.into(),
        retryable: true,
    }
}

fn parse_op(value: Option<&Value>) -> Result<Op, Failure> {
    match value {
        None | Some(Value::Null) => Ok(Op::Decide),
        Some(Value::String(s)) => match s.as_str() {
            "decide" => Ok(Op::Decide),
            "health" => Ok(Op::Health),
            "history" => Ok(Op::History),
            "help" => Ok(Op::Help),
            other => Err(invalid(format!(
                "op {other:?} is not supported; use decide, health, history or help"
            ))),
        },
        Some(_) => Err(invalid("op must be decide, health, history or help")),
    }
}

fn help_response() -> Value {
    let presets: Map<String, Value> = PRESETS
        .iter()
        .map(|(name, origin)| ((*name).to_owned(), json!(origin)))
        .collect();
    json!({
        "ok": true,
        "op": "help",
        "default_provider": Provider::D3Mini.as_str(),
        "default_endpoint": DEFAULT_ENDPOINT,
        "port_variable": "GENTS_DECISION_PORT",
        "presets": presets,
        "providers": {
            "d3_mini": {
                "default_model": Provider::D3Mini.default_model(),
                "requires_key": false,
                "supports_images": true,
                "route": DECIDE_ROUTE
            },
            "systemone": {
                "default_model": null,
                "requires_key": false,
                "supports_images": true,
                "route": DECIDE_ROUTE
            },
            "nemotron": {
                "default_model": Provider::Nemotron.default_model(),
                "requires_key": false,
                "supports_images": false,
                "route": DECIDE_ROUTE
            },
            "typesafe": {
                "origin": Provider::TypeSafe.pinned_origin(),
                "default_model": Provider::TypeSafe.default_model(),
                "default_api_key_env": Provider::TypeSafe.default_env_key(),
                "supports_images": true,
                "route": Provider::TypeSafe.decide_path()
            },
            "openrouter": {
                "origin": Provider::OpenRouter.pinned_origin(),
                "default_model": Provider::OpenRouter.default_model(),
                "default_api_key_env": Provider::OpenRouter.default_env_key(),
                "supports_images": true,
                "route": Provider::OpenRouter.decide_path()
            },
            "openai": {
                "origin": Provider::OpenAi.pinned_origin(),
                "default_model": Provider::OpenAi.default_model(),
                "default_api_key_env": Provider::OpenAi.default_env_key(),
                "supports_images": true,
                "route": Provider::OpenAi.decide_path()
            },
            "google": {
                "origin": Provider::Google.pinned_origin(),
                "default_model": Provider::Google.default_model(),
                "default_api_key_env": Provider::Google.default_env_key(),
                "supports_images": true,
                "route": Provider::Google.decide_path()
            }
        },
        "allow_listed_api_key_envs": ALLOW_ENV_KEYS,
        "persistence": {
            "collection": "DecisionRecord",
            "stamped": ["caller_did"],
            "indexed_fields": ["caller_did", "schema_name", "schema_hash", "triggered_by", "provider", "ok"],
            "history_order": "newest-first by recorded_at (RFC3339 UTC milliseconds; legacy rows without recorded_at sort last)",
            "history_filters": ["schema_name", "schema_hash", "triggered_by", "tag", "since", "until", "limit", "offset"],
            "default_record_with_schema": true,
            "default_record_with_questions": false,
            "query_op": "history"
        },
        "protocol": {
            "decide_route": DECIDE_ROUTE,
            "health_route": HEALTH_ROUTE,
            "question_types": {
                "noul": "Yes/no predicate; omit criteria. Returns probability `noul` in [0, 1].",
                "choice": "Pick one option; criteria is an object of 2..=32 option names mapped to description or null.",
                "score": "Rate on a scale; criteria is an array of 2..=32 labels, lowest first."
            },
            "schema_field_types": {
                "boolean": "Compiles to noul; decodes to bool via threshold (default 0.5).",
                "enum": "Compiles to choice from values array or options object; decodes to string.",
                "score": "Compiles to score from scale array; decodes to expected score number."
            },
            "limits": {
                "max_questions": MAX_QUESTIONS,
                "max_criteria": MAX_CRITERIA,
                "max_work_bytes": MAX_WORK_BYTES,
                "max_input_bytes": MAX_INPUT_BYTES,
                "max_images": MAX_IMAGES,
                "max_image_base64_bytes": MAX_IMAGE_BASE64_BYTES,
                "max_tags": MAX_TAGS
            }
        }
    })
}

fn parse_optional_nonempty_str<'a>(
    input: &'a Map<String, Value>,
    field: &str,
) -> Result<Option<&'a str>, Failure> {
    match input.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.trim())),
        Some(_) => Err(invalid(format!("{field} must be a non-empty string"))),
    }
}

fn parse_triggered_by(input: &Map<String, Value>) -> Result<Option<&str>, Failure> {
    let val = parse_optional_nonempty_str(input, "triggered_by")?;
    if let Some(s) = val {
        if s.chars().count() > MAX_TRIGGERED_BY_CHARS {
            return Err(invalid(format!(
                "triggered_by exceeds {MAX_TRIGGERED_BY_CHARS} characters"
            )));
        }
    }
    Ok(val)
}

fn parse_record_flag(input: &Map<String, Value>, has_schema: bool) -> Result<bool, Failure> {
    match input.get("record") {
        None | Some(Value::Null) => Ok(has_schema),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(invalid("record must be a boolean")),
    }
}

fn parse_history_limit(input: &Map<String, Value>) -> Result<u64, Failure> {
    match input.get("limit") {
        None | Some(Value::Null) => Ok(DEFAULT_HISTORY_LIMIT),
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=MAX_HISTORY_LIMIT).contains(n))
            .ok_or_else(|| {
                invalid(format!(
                    "limit must be an integer between 1 and {MAX_HISTORY_LIMIT}"
                ))
            }),
    }
}

fn parse_history_offset(input: &Map<String, Value>) -> Result<u64, Failure> {
    match input.get("offset") {
        None | Some(Value::Null) => Ok(0),
        Some(v) => v
            .as_u64()
            .filter(|n| *n <= MAX_HISTORY_OFFSET)
            .ok_or_else(|| {
                invalid(format!(
                    "offset must be an integer between 0 and {MAX_HISTORY_OFFSET}"
                ))
            }),
    }
}

/// Normalizes an RFC3339 UTC instant to `YYYY-MM-DDTHH:MM:SS.sssZ` so string
/// comparison against `recorded_at` is chronological (fractional seconds are
/// padded to milliseconds; anything else is refused).
fn normalize_rfc3339_millis(raw: &str) -> Option<String> {
    let body = raw.strip_suffix('Z')?;
    let (main, frac) = match body.split_once('.') {
        Some((main, frac)) => (main, Some(frac)),
        None => (body, None),
    };
    let bytes = main.as_bytes();
    if bytes.len() != 19 {
        return None;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let ok = match index {
            4 | 7 => *byte == b'-',
            10 => *byte == b'T',
            13 | 16 => *byte == b':',
            _ => byte.is_ascii_digit(),
        };
        if !ok {
            return None;
        }
    }
    let num = |start: usize, end: usize| main[start..end].parse::<u32>().unwrap_or(u32::MAX);
    let (month, day, hour, minute, second) =
        (num(5, 7), num(8, 10), num(11, 13), num(14, 16), num(17, 19));
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    if let Some(frac) = frac {
        if frac.is_empty() || frac.len() > 9 || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let millis = match frac {
        Some(frac) => format!("{:0<3}", &frac[..frac.len().min(3)]),
        None => "000".to_owned(),
    };
    Some(format!("{main}.{millis}Z"))
}

/// `since`/`until` are enforced in-plugin: `recorded_at` is a String field and
/// DefraDB's String operators (`_eq`, `_neq`, `_in`, `_nin`, `_like`, `_nlike`,
/// `_ilike`, `_nilike`) have no `_geq`/`_leq`, so a range filter is refused.
fn parse_history_bound(input: &Map<String, Value>, field: &str) -> Result<Option<String>, Failure> {
    let Some(raw) = parse_optional_nonempty_str(input, field)? else {
        return Ok(None);
    };
    normalize_rfc3339_millis(raw).map(Some).ok_or_else(|| {
        invalid(format!(
            "{field} must be an RFC3339 UTC timestamp such as 2026-12-17T00:00:00.000Z; got {raw:?}"
        ))
    })
}

fn run(input: &Value) -> Result<Value, Failure> {
    run_with_env(input, |k| std::env::var(k).ok())
}

/// Lean: `Packs.Decision.round`.
fn run_with_env(
    input: &Value,
    env_lookup: impl Fn(&str) -> Option<String>,
) -> Result<Value, Failure> {
    let input = input
        .as_object()
        .ok_or_else(|| invalid("input must be a JSON object"))?;
    if let Some(field) = input
        .keys()
        .find(|k| !KNOWN_FIELDS.contains(&k.as_str()) && !HOST_FIELDS.contains(&k.as_str()))
    {
        return Err(invalid(format!(
            "the field {field:?} is not known; valid fields are {}",
            KNOWN_FIELDS.join(", ")
        )));
    }
    let op = parse_op(input.get("op"))?;
    if op == Op::Help {
        return Ok(help_response());
    }
    if op == Op::History {
        return run_history(input);
    }

    let provider = Provider::parse(input.get("provider"))?;
    let ep = resolve_target(provider, input.get("endpoint"))?;

    match op {
        Op::Help | Op::History => unreachable!(),
        Op::Health => {
            if provider.requires_key() {
                return Err(invalid(format!(
                    "op=health checks self-hosted /health endpoints; hosted provider {} does not expose /health",
                    provider.as_str()
                )));
            }
            if let Some(results) = input.get("http_results") {
                return health_answer(provider, &ep, results);
            }
            if input.get("http_calls") != Some(&Value::Bool(true)) {
                return Err(invalid(
                    "the host offers this plugin no HTTP calls; install the pack with its network grant approved",
                ));
            }
            Ok(json!({"http_calls": {"requests": [{
                "id": REQUEST_ID,
                "method": "GET",
                "url": format!("{}{HEALTH_ROUTE}", ep.origin),
                "headers": {}
            }]}}))
        }
        Op::Decide => run_decide(input, provider, &ep, &env_lookup),
    }
}

fn run_history(input: &Map<String, Value>) -> Result<Value, Failure> {
    let schema_name = parse_optional_nonempty_str(input, "schema_name")?;
    let schema_hash = parse_optional_nonempty_str(input, "schema_hash")?;
    let triggered_by = parse_triggered_by(input)?;
    let tag_filter = parse_optional_nonempty_str(input, "tag")?;
    let since = parse_history_bound(input, "since")?;
    let until = parse_history_bound(input, "until")?;
    if let (Some(low), Some(high)) = (since.as_deref(), until.as_deref()) {
        if low > high {
            return Err(invalid(format!(
                "since {low:?} is after until {high:?}; swap the bounds for an inclusive window"
            )));
        }
    }
    let limit = parse_history_limit(input)?;
    let offset = parse_history_offset(input)?;
    if let Some(results) = input.get("data_results") {
        let entry = results
            .get(HISTORY_ID)
            .ok_or_else(|| invalid("the host returned no data result for history"))?;
        if let Some(err) = entry.get("error").and_then(Value::as_str) {
            return Err(invalid(format!("DecisionRecord query failed: {err}")));
        }
        let rows = entry
            .get("result")
            .and_then(|r| r.get("rows"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let raw_row_count = rows.len();
        let mut seen_ids = std::collections::BTreeSet::new();
        let mut filtered: Vec<Value> = rows
            .into_iter()
            .filter(|row| match row.get("_docID").and_then(Value::as_str) {
                Some(id) => seen_ids.insert(id.to_owned()),
                None => true,
            })
            .filter(|row| match tag_filter {
                None => true,
                Some(want) => row
                    .get("tags")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| arr.iter().any(|t| t.as_str() == Some(want))),
            })
            .filter(|row| {
                let ts = row
                    .get("recorded_at")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                if let Some(lo) = since.as_deref() {
                    if !ts.is_some_and(|t| t >= lo) {
                        return false;
                    }
                }
                if let Some(hi) = until.as_deref() {
                    if !ts.is_some_and(|t| t <= hi) {
                        return false;
                    }
                }
                true
            })
            .collect();
        // Order newest-first by `recorded_at` descending, placing any legacy
        // rows without a timestamp after timestamped rows.
        filtered.sort_by(|a, b| {
            let ta = a
                .get("recorded_at")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let tb = b
                .get("recorded_at")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            match (ta, tb) {
                (Some(sa), Some(sb)) => sb.cmp(sa),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
        });
        let total_in_window = filtered.len();
        // `since`/`until` are applied here rather than in DefraDB, so a
        // datastore-level `offset` cannot be used: it would skip rows before the
        // filter ran, repeating some rows and dropping others across pages.
        // `tag` is pushed into the query and needs no skip here, but it is kept
        // in the same in-plugin path so the walk stays exact either way.
        let skipped = if tag_filter.is_some() || since.is_some() || until.is_some() {
            (offset as usize).min(total_in_window)
        } else {
            0
        };
        let records: Vec<Value> = filtered
            .into_iter()
            .skip(skipped)
            .take(limit as usize)
            .map(enrich_history_row)
            .collect();
        let remaining = total_in_window.saturating_sub(skipped);
        let has_more = !records.is_empty()
            && (remaining > records.len() || raw_row_count >= MAX_HISTORY_LIMIT as usize);
        let mut resp = json!({
            "ok": true,
            "op": "history",
            "order": "newest_first",
            "offset": offset,
            "count": records.len(),
            "has_more": has_more,
            "records": records,
        });
        if has_more {
            resp["next_offset"] = json!(offset.saturating_add(resp["count"].as_u64().unwrap_or(0)));
        }
        return Ok(resp);
    }
    let mut filter = Map::new();
    filter.insert("caller_did".into(), json!({"_eq": "$caller.did"}));
    if let Some(name) = schema_name {
        filter.insert("schema_name".into(), json!({"_eq": name}));
    }
    if let Some(hash) = schema_hash {
        filter.insert("schema_hash".into(), json!({"_eq": hash}));
    }
    if let Some(src) = triggered_by {
        filter.insert("triggered_by".into(), json!({"_eq": src}));
    }
    // `tag` is pushed into the datastore (`tags` is a String list, and DefraDB's
    // list operator block has `_any`), so a tag-filtered page sees the newest
    // matching rows instead of only the newest rows overall. The in-plugin tag
    // check below stays as defense in depth.
    if let Some(tag) = tag_filter {
        filter.insert("tags".into(), json!({"_any": {"_eq": tag}}));
    }
    // `since`/`until` stay in-plugin: `recorded_at` is a String and DefraDB's
    // String operator block has no `_geq`/`_leq`.
    // Fetch up to MAX_HISTORY_LIMIT rows ordered by recorded_at DESC so both
    // post-filtering by `since`/`until` and legacy null-timestamp rows
    // never hide recent decisions when `limit` is small.
    let mut query = json!({
        "collection": "DecisionRecord",
        "filter": Value::Object(filter),
        "order": {"recorded_at": "DESC"},
        "limit": MAX_HISTORY_LIMIT,
        "fields": [
            "_docID",
            "caller_did",
            "schema_name",
            "schema_hash",
            "triggered_by",
            "tags",
            "provider",
            "endpoint",
            "model",
            "context_json",
            "questions_json",
            "answers_json",
            "record_json",
            "ok",
            "error",
            "recorded_at"
        ]
    });
    if offset > 0 && tag_filter.is_none() && since.is_none() && until.is_none() {
        query["offset"] = json!(offset);
    }
    Ok(json!({
        "data_calls": {
            "requests": [{
                "id": HISTORY_ID,
                "query": query
            }]
        }
    }))
}

fn enrich_history_row(row: Value) -> Value {
    let Some(mut obj) = row.as_object().cloned() else {
        return row;
    };
    if let Some(parsed) = obj
        .get("record_json")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
    {
        obj.insert("record".into(), parsed);
    }
    if let Some(parsed) = obj
        .get("answers_json")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
    {
        obj.insert("answers".into(), parsed);
    }
    Value::Object(obj)
}

fn resolve_questions_and_schema(
    input: &Map<String, Value>,
) -> Result<(Map<String, Value>, Option<CompiledSchema>), Failure> {
    let raw_q = input.get("questions").filter(|v| !v.is_null());
    let raw_s = input.get("schema").filter(|v| !v.is_null());
    match (raw_q, raw_s) {
        (Some(_), Some(_)) => Err(invalid(
            "provide either questions or schema for op=decide, not both",
        )),
        (None, None) => Err(invalid(
            "either questions or schema is required for op=decide",
        )),
        (Some(q), None) => Ok((parse_questions(q)?, None)),
        (None, Some(s)) => {
            let compiled = compile_schema(s)?;
            let qs = compiled.questions.clone();
            Ok((qs, Some(compiled)))
        }
    }
}

fn run_decide(
    input: &Map<String, Value>,
    provider: Provider,
    ep: &Endpoint,
    env_lookup: &impl Fn(&str) -> Option<String>,
) -> Result<Value, Failure> {
    let context = input
        .get("context")
        .filter(|v| !v.is_null())
        .ok_or_else(|| invalid("context is required for op=decide"))?;
    let (questions, compiled_schema) = resolve_questions_and_schema(input)?;
    let images = parse_images(input.get("images"))?;
    let model_override = parse_optional_nonempty_str(input, "model")?;
    let explicit_schema_name = parse_optional_nonempty_str(input, "schema_name")?;
    let triggered_by = parse_triggered_by(input)?;
    let tags = parse_tags(input.get("tags"))?;
    let api_key_env = parse_api_key_env(provider, input.get("api_key_env"))?;
    let should_record = parse_record_flag(input, compiled_schema.is_some())?;

    if let Some(results) = input.get("http_results") {
        let effective_model = model_override.or_else(|| provider.default_model());
        let schema_name = compiled_schema
            .as_ref()
            .map(|s| s.name.as_str())
            .or(explicit_schema_name)
            .unwrap_or("");
        let image_hashes: Vec<String> = images
            .iter()
            .map(|img| format!("sha256:{}", sha256_hex(img.data_base64.as_bytes())))
            .collect();
        return decide_answer(
            provider,
            ep,
            effective_model,
            context,
            &questions,
            compiled_schema.as_ref(),
            schema_name,
            triggered_by.unwrap_or(""),
            &tags,
            &image_hashes,
            should_record,
            results,
        );
    }

    if input.get("http_calls") != Some(&Value::Bool(true)) {
        return Err(invalid(
            "the host offers this plugin no HTTP calls; install the pack with its network grant approved",
        ));
    }

    let api_key = lookup_api_key(provider, api_key_env, env_lookup)?;

    if !images.is_empty() && !provider.supports_images() {
        return Err(invalid(format!(
            "provider {} is text-only and does not accept images; use d3_mini, systemone, typesafe, openrouter, openai or google for multimodal decisions",
            provider.as_str()
        )));
    }

    let context_bytes = context.to_string().len();
    let work: usize = questions
        .values()
        .map(|q| context_bytes + q.to_string().len())
        .sum();
    if work > MAX_WORK_BYTES {
        let asked = match questions.len() {
            1 => "1 question".to_owned(),
            n => format!("{n} questions"),
        };
        return Err(invalid(format!(
            "decision reads the context once per question: {asked} over {context_bytes} bytes of context is {work} bytes of work, more than the {MAX_WORK_BYTES} it can answer before the timeout; shorten the context or ask fewer questions"
        )));
    }

    let req = build_decide_request(
        provider,
        ep,
        model_override,
        api_key.as_deref(),
        context,
        &questions,
        &images,
    );

    Ok(json!({
        "http_calls": {
            "requests": [{
                "id": REQUEST_ID,
                "method": "POST",
                "url": req.url,
                "headers": Value::Object(req.headers),
                "body": req.body,
            }]
        }
    }))
}

fn unwrap_http_result<'a>(ep: &Endpoint, results: &'a Value) -> Result<(u64, &'a str), Failure> {
    let result = results
        .get(REQUEST_ID)
        .ok_or_else(|| invalid("the host returned no result for the decision request"))?;
    if let Some(error) = result.get("error").and_then(Value::as_str) {
        return Err(host_error(&ep.name, error));
    }
    let status = result
        .get("status")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("the host returned an HTTP result with no status"))?;
    let text = result.get("body").and_then(Value::as_str).unwrap_or("");
    Ok((status, text))
}

fn health_answer(provider: Provider, ep: &Endpoint, results: &Value) -> Result<Value, Failure> {
    let (status, text) = unwrap_http_result(ep, results)?;
    if status != 200 {
        return Err(refusal(&ep.name, status, text));
    }
    let body: Value = serde_json::from_str(text).unwrap_or_else(|_| json!({"raw": detail(text)}));
    Ok(json!({
        "ok": true,
        "op": "health",
        "provider": provider.as_str(),
        "endpoint": ep.name,
        "origin": ep.origin,
        "health": body,
    }))
}

#[allow(clippy::too_many_arguments)]
fn decide_answer(
    provider: Provider,
    ep: &Endpoint,
    fallback_model: Option<&str>,
    context: &Value,
    questions: &Map<String, Value>,
    compiled_schema: Option<&CompiledSchema>,
    schema_name: &str,
    triggered_by: &str,
    tags: &[String],
    image_hashes: &[String],
    should_record: bool,
    results: &Value,
) -> Result<Value, Failure> {
    let (status, text) = unwrap_http_result(ep, results)?;
    if status != 200 {
        return Err(refusal(&ep.name, status, text));
    }
    let body: Value = serde_json::from_str(text).map_err(|_| {
        invalid(format!(
            "decision endpoint {} returned a body that is not JSON",
            ep.name
        ))
    })?;
    let answers = normalize_answers(&body).ok_or_else(|| {
        invalid(format!(
            "decision endpoint {} returned no answers object",
            ep.name
        ))
    })?;
    let mut filtered_answers = Map::with_capacity(questions.len());
    for (name, question) in questions {
        let asked = question["type"].as_str().unwrap_or_default();
        let answered = answers.get(name).ok_or_else(|| {
            invalid(format!(
                "decision endpoint {} did not answer question {name:?}",
                ep.name
            ))
        })?;
        if !answer_fits(asked, answered) {
            return Err(invalid(format!(
                "decision endpoint {} answered question {name:?} with something other than a {asked} answer",
                ep.name
            )));
        }
        if !answer_within_criteria(question, answered) {
            return Err(invalid(format!(
                "decision endpoint {} answered question {name:?} with an out-of-range or unknown {asked} value",
                ep.name
            )));
        }
        filtered_answers.insert(name.clone(), answered.clone());
    }

    let response_model = body
        .get("model")
        .and_then(Value::as_str)
        .or(fallback_model);
    let typed_record = compiled_schema.map(|s| decode_typed_record(s, &filtered_answers));
    let schema_hash = compute_schema_hash(schema_name, questions, compiled_schema);

    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("op".into(), json!("decide"));
    out.insert("provider".into(), json!(provider.as_str()));
    out.insert("endpoint".into(), json!(ep.name));
    out.insert("origin".into(), json!(ep.origin));
    out.insert(
        "model".into(),
        response_model.map(|m| json!(m)).unwrap_or(Value::Null),
    );
    if !schema_name.is_empty() {
        out.insert("schema_name".into(), json!(schema_name));
    }
    out.insert("schema_hash".into(), json!(schema_hash));
    if !triggered_by.is_empty() {
        out.insert("triggered_by".into(), json!(triggered_by));
    }
    if !tags.is_empty() {
        out.insert("tags".into(), json!(tags));
    }
    if !image_hashes.is_empty() {
        out.insert("image_hashes".into(), json!(image_hashes));
    }
    out.insert(
        "answers".into(),
        Value::Object(filtered_answers.clone()),
    );
    if let Some(ref rec) = typed_record {
        out.insert("record".into(), Value::Object(rec.clone()));
    }
    out.insert("recorded".into(), json!(should_record));
    if let Some(usage) = body.get("usage") {
        out.insert("usage".into(), usage.clone());
    }
    if should_record {
        let recorded_at = now_rfc3339_utc_millis();
        out.insert("recorded_at".into(), json!(recorded_at));
        out.insert(
            "writes".into(),
            Value::Array(vec![build_record_write(
                schema_name,
                &schema_hash,
                triggered_by,
                tags,
                image_hashes,
                provider.as_str(),
                &ep.name,
                response_model.unwrap_or(""),
                context,
                questions,
                &filtered_answers,
                typed_record.as_ref(),
                &recorded_at,
            )]),
        );
    }
    Ok(Value::Object(out))
}

/// Validates answer value bounds and choice membership against the asked question.
fn answer_within_criteria(question: &Value, answer: &Value) -> bool {
    match question["type"].as_str().unwrap_or_default() {
        "noul" => answer
            .get("noul")
            .and_then(Value::as_f64)
            .is_some_and(|p| (0.0..=1.0).contains(&p)),
        "choice" => {
            let chosen = answer.get("choice").and_then(Value::as_str);
            let options = question.get("criteria").and_then(Value::as_object);
            matches!((chosen, options), (Some(c), Some(opts)) if opts.contains_key(c))
        }
        "score" => {
            let score = answer.get("score").and_then(Value::as_f64);
            let len = question
                .get("criteria")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            matches!(score, Some(s) if len >= 2 && (0.0..=((len - 1) as f64)).contains(&s))
        }
        _ => false,
    }
}

/// Lean: `Packs.Decision.answerFits`.
fn answer_fits(asked: &str, answer: &Value) -> bool {
    let number = |key: &str| {
        answer
            .get(key)
            .and_then(Value::as_f64)
            .is_some_and(f64::is_finite)
    };
    answer.get("type").and_then(Value::as_str) == Some(asked)
        && match asked {
            "noul" => number("noul"),
            "choice" => answer.get("choice").is_some_and(Value::is_string),
            "score" => number("score"),
            _ => false,
        }
}

/// Lean: `Packs.Decision.hostErrorRetryable`.
fn host_error(endpoint: &str, error: &str) -> Failure {
    if error.contains("timed out") {
        transient(format!(
            "decision endpoint {endpoint} did not answer in time ({error}); it may be busy, stalled or down. Not retried and not sent elsewhere"
        ))
    } else if error.contains("could not be reached") {
        transient(format!(
            "decision endpoint {endpoint} could not be reached; the server is down or off the network. Not retried and not sent elsewhere"
        ))
    } else if (error.starts_with("the http request to ") && error.ends_with(" failed"))
        || error.contains("response was cut off")
    {
        transient(format!(
            "decision endpoint {endpoint} dropped the connection before answering ({error}); it may be restarting. Not retried and not sent elsewhere"
        ))
    } else {
        invalid(format!(
            "the host refused the decision request to {endpoint}: {error}"
        ))
    }
}

/// Lean: `Packs.Decision.refusalClass`, `Packs.Decision.refusalRetryable`.
fn refusal(endpoint: &str, status: u64, body: &str) -> Failure {
    let detail = detail(body);
    match status {
        401 | 403 => invalid(format!(
            "decision endpoint {endpoint} rejected authentication or bearer token (HTTP {status})"
        )),
        400 | 422 => invalid(format!(
            "decision endpoint {endpoint} rejected the questions (HTTP {status}): {detail}"
        )),
        429 | 503 => transient(format!(
            "decision endpoint {endpoint} is busy (HTTP {status}); try again later. Not retried"
        )),
        500..=599 => transient(format!(
            "decision endpoint {endpoint} failed (HTTP {status}): {detail}"
        )),
        _ => invalid(format!(
            "decision endpoint {endpoint} answered HTTP {status}: {detail}"
        )),
    }
}

fn detail(body: &str) -> String {
    let line = body.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_DETAIL_CHARS) {
        Some((cut, _)) => format!("{}...", &line[..cut]),
        None => line,
    }
}

fn main() -> std::io::Result<()> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let result = if bytes.len() > MAX_INPUT_BYTES {
        Err(invalid(format!(
            "the input may be at most {MAX_INPUT_BYTES} bytes"
        )))
    } else {
        serde_json::from_slice::<Value>(&bytes)
            .map_err(|_| invalid("the input must be JSON"))
            .and_then(|input| run(&input))
    };
    let output =
        result.unwrap_or_else(|f| json!({"ok": false, "error": f.error, "retryable": f.retryable}));
    std::io::stdout().write_all(output.to_string().as_bytes())
}

#[cfg(test)]
#[path = "conformance.rs"]
mod conformance;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
