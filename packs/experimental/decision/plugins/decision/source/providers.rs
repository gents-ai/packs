//! Provider selection, endpoint validation, allow-listed API key lookup, and
//! per-provider wire codecs for `gents/decision`.

use serde_json::{Map, Value, json};

use crate::{Failure, invalid};

/// Built-in named presets and the origin each resolves to for self-hosted
/// providers. Aligned with the manifest's `OutboundHttp` grant.
pub const PRESETS: [(&str, &str); 3] = [
    ("local", "http://127.0.0.1:8000"),
    ("spark-1", "http://100.74.68.88:8000"),
    ("spark-2", "http://100.86.62.91:8000"),
];
pub const DEFAULT_ENDPOINT: &str = "local";
pub const DECIDE_ROUTE: &str = "/v1/systemone";
pub const HEALTH_ROUTE: &str = "/health";

pub const ALLOW_ENV_KEYS: [&str; 4] = [
    "TYPESAFE_API_KEY",
    "OPENROUTER_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
];

pub const MAX_IMAGES: usize = 4;
pub const MAX_IMAGE_BASE64_BYTES: usize = 350 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    D3Mini,
    SystemOne,
    Nemotron,
    TypeSafe,
    OpenRouter,
    OpenAi,
    Google,
}

impl Provider {
    pub fn parse(value: Option<&Value>) -> Result<Self, Failure> {
        match value {
            None | Some(Value::Null) => Ok(Self::D3Mini),
            Some(Value::String(s)) => match s.as_str() {
                "d3_mini" => Ok(Self::D3Mini),
                "systemone" => Ok(Self::SystemOne),
                "nemotron" => Ok(Self::Nemotron),
                "typesafe" => Ok(Self::TypeSafe),
                "openrouter" => Ok(Self::OpenRouter),
                "openai" => Ok(Self::OpenAi),
                "google" => Ok(Self::Google),
                other => Err(invalid(format!(
                    "provider {other:?} is not supported; use d3_mini, systemone, nemotron, typesafe, openrouter, openai or google"
                ))),
            },
            Some(_) => Err(invalid(
                "provider must be d3_mini, systemone, nemotron, typesafe, openrouter, openai or google",
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::D3Mini => "d3_mini",
            Self::SystemOne => "systemone",
            Self::Nemotron => "nemotron",
            Self::TypeSafe => "typesafe",
            Self::OpenRouter => "openrouter",
            Self::OpenAi => "openai",
            Self::Google => "google",
        }
    }

    /// Lean: `Packs.Decision.providerRequiresKey`.
    pub fn requires_key(self) -> bool {
        match self {
            Self::D3Mini | Self::SystemOne | Self::Nemotron => false,
            Self::TypeSafe | Self::OpenRouter | Self::OpenAi | Self::Google => true,
        }
    }

    /// Lean: `Packs.Decision.providerSupportsImages`.
    pub fn supports_images(self) -> bool {
        match self {
            Self::Nemotron => false,
            Self::D3Mini
            | Self::SystemOne
            | Self::TypeSafe
            | Self::OpenRouter
            | Self::OpenAi
            | Self::Google => true,
        }
    }

    pub fn default_env_key(self) -> Option<&'static str> {
        match self {
            Self::D3Mini | Self::SystemOne | Self::Nemotron => None,
            Self::TypeSafe => Some("TYPESAFE_API_KEY"),
            Self::OpenRouter => Some("OPENROUTER_API_KEY"),
            Self::OpenAi => Some("OPENAI_API_KEY"),
            Self::Google => Some("GEMINI_API_KEY"),
        }
    }

    pub fn default_model(self) -> Option<&'static str> {
        match self {
            // Self-hosted /v1/systemone servers (spark-1/spark-2 vllm-sr/d3,
            // local vllm-sr/d3-mini, local Nemotron) resolve their loaded model
            // when `model` is omitted, avoiding 404 alias mismatches.
            Self::D3Mini | Self::SystemOne | Self::Nemotron => None,
            Self::TypeSafe => Some("jev-latest"),
            Self::OpenRouter => Some("typesafe/jev-1.14"),
            Self::OpenAi => Some("gpt-6-luna"),
            Self::Google => Some("gemini-decision-2"),
        }
    }

    pub fn pinned_origin(self) -> Option<&'static str> {
        match self {
            Self::D3Mini | Self::SystemOne | Self::Nemotron => None,
            Self::TypeSafe => Some("https://api.typesafe.ai"),
            Self::OpenRouter => Some("https://openrouter.ai"),
            Self::OpenAi => Some("https://api.openai.com"),
            Self::Google => Some("https://generativelanguage.googleapis.com"),
        }
    }

    pub fn decide_path(self) -> &'static str {
        match self {
            Self::D3Mini | Self::SystemOne | Self::Nemotron | Self::TypeSafe => DECIDE_ROUTE,
            Self::OpenRouter => "/api/v1/decisions",
            Self::OpenAi => "/v1/decisions",
            Self::Google => "/v1beta/decisions",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub name: String,
    pub origin: String,
    pub is_preset: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInput {
    pub mime: String,
    pub data_base64: String,
}

/// Validates a bare `http://host[:port]` or `https://host[:port]` origin with
/// no path, query, fragment, whitespace, or userinfo.
pub fn is_valid_bare_origin(text: &str) -> bool {
    let rest = if let Some(r) = text.strip_prefix("http://") {
        r
    } else if let Some(r) = text.strip_prefix("https://") {
        r
    } else {
        return false;
    };
    if rest.is_empty()
        || rest
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        || rest.contains(['/', '?', '#', '@', '\\'])
    {
        return false;
    }
    let (host, port_opt, is_ipv6) = if let Some(after_bracket) = rest.strip_prefix('[') {
        let Some((ipv6, tail)) = after_bracket.split_once(']') else {
            return false;
        };
        if ipv6.is_empty() || !ipv6.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
            return false;
        }
        if tail.is_empty() {
            (ipv6, None, true)
        } else if let Some(port) = tail.strip_prefix(':') {
            (ipv6, Some(port), true)
        } else {
            return false;
        }
    } else if let Some((h, p)) = rest.rsplit_once(':') {
        (h, Some(p), false)
    } else {
        (rest, None, false)
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || (!is_ipv6 && host.contains(':'))
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.') || (is_ipv6 && b == b':'))
    {
        return false;
    }
    if let Some(port) = port_opt {
        if port.is_empty()
            || port.starts_with('0')
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().ok().filter(|p| *p > 0).is_none()
        {
            return false;
        }
    }
    true
}

/// Lean: `Packs.Decision.route`.
pub fn resolve_endpoint(value: Option<&Value>) -> Result<Endpoint, Failure> {
    let name = match value {
        None | Some(Value::Null) => DEFAULT_ENDPOINT,
        Some(Value::String(s)) => s.as_str(),
        Some(_) => {
            return Err(invalid(
                "endpoint must be a preset (local, spark-1, spark-2) or a bare http(s)://host[:port] origin",
            ));
        }
    };
    if let Some((preset, origin)) = PRESETS.iter().find(|(candidate, _)| *candidate == name) {
        return Ok(Endpoint {
            name: (*preset).to_owned(),
            origin: (*origin).to_owned(),
            is_preset: true,
        });
    }
    if is_valid_bare_origin(name) {
        return Ok(Endpoint {
            name: name.to_owned(),
            origin: name.to_owned(),
            is_preset: false,
        });
    }
    Err(invalid(
        "endpoint must be local, spark-1, spark-2, or a bare http(s)://host[:port] origin without path or credentials",
    ))
}

/// Resolves the target endpoint for `provider`. Hosted providers always use
/// their pinned HTTPS origin so allow-listed API keys can never be redirected.
pub fn resolve_target(provider: Provider, endpoint_arg: Option<&Value>) -> Result<Endpoint, Failure> {
    if let Some(pinned) = provider.pinned_origin() {
        if matches!(endpoint_arg, Some(v) if !v.is_null()) {
            return Err(invalid(format!(
                "hosted provider {} uses its pinned HTTPS origin ({pinned}) and does not accept a custom endpoint",
                provider.as_str()
            )));
        }
        return Ok(Endpoint {
            name: provider.as_str().to_owned(),
            origin: pinned.to_owned(),
            is_preset: true,
        });
    }
    resolve_endpoint(endpoint_arg)
}

pub fn parse_api_key_env(provider: Provider, value: Option<&Value>) -> Result<Option<&'static str>, Failure> {
    match value {
        None | Some(Value::Null) => Ok(provider.default_env_key()),
        Some(Value::String(s)) => {
            let Some(&allowed) = ALLOW_ENV_KEYS.iter().find(|&&k| k == s.as_str()) else {
                return Err(invalid(format!(
                    "api_key_env {s:?} is not allow-listed; use one of {}",
                    ALLOW_ENV_KEYS.join(", ")
                )));
            };
            if !provider.requires_key() {
                return Err(invalid(format!(
                    "self-hosted provider {} does not send an API key; omit api_key_env",
                    provider.as_str()
                )));
            }
            Ok(Some(allowed))
        }
        Some(_) => Err(invalid(format!(
            "api_key_env must be one of {}",
            ALLOW_ENV_KEYS.join(", ")
        ))),
    }
}

pub fn lookup_api_key(
    provider: Provider,
    env_name: Option<&str>,
    env_lookup: &impl Fn(&str) -> Option<String>,
) -> Result<Option<String>, Failure> {
    if !provider.requires_key() {
        return Ok(None);
    }
    let Some(name) = env_name else {
        return Err(invalid(format!(
            "provider {} requires an allow-listed API key",
            provider.as_str()
        )));
    };
    let val = env_lookup(name)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    match val {
        Some(key) => Ok(Some(key)),
        None => Err(invalid(format!(
            "provider {} requires environment variable {name} to be set (and approved in manifold.env.AllowList)",
            provider.as_str()
        ))),
    }
}

pub fn parse_images(value: Option<&Value>) -> Result<Vec<ImageInput>, Failure> {
    let Some(val) = value.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let arr = val
        .as_array()
        .ok_or_else(|| invalid("images must be an array of {mime, data_base64} objects"))?;
    if arr.len() > MAX_IMAGES {
        return Err(invalid(format!(
            "images may contain at most {MAX_IMAGES} items"
        )));
    }
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| invalid(format!("images[{idx}] must be an object")))?;
        if let Some(extra) = obj
            .keys()
            .find(|k| !["mime", "data_base64"].contains(&k.as_str()))
        {
            return Err(invalid(format!(
                "images[{idx}] has unknown field {extra:?}; expected mime and data_base64"
            )));
        }
        let mime = obj
            .get("mime")
            .and_then(Value::as_str)
            .filter(|m| matches!(*m, "image/jpeg" | "image/png"))
            .ok_or_else(|| {
                invalid(format!(
                    "images[{idx}].mime must be \"image/jpeg\" or \"image/png\""
                ))
            })?;
        let data = obj
            .get("data_base64")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .ok_or_else(|| {
                invalid(format!(
                    "images[{idx}].data_base64 must be a non-empty base64 string"
                ))
            })?;
        if data.len() > MAX_IMAGE_BASE64_BYTES {
            return Err(invalid(format!(
                "images[{idx}].data_base64 exceeds {MAX_IMAGE_BASE64_BYTES} bytes"
            )));
        }
        if !data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_'))
        {
            return Err(invalid(format!(
                "images[{idx}].data_base64 contains invalid base64 characters"
            )));
        }
        out.push(ImageInput {
            mime: mime.to_owned(),
            data_base64: data.to_owned(),
        });
    }
    Ok(out)
}

pub struct PreparedHttpRequest {
    pub url: String,
    pub headers: Map<String, Value>,
    pub body: String,
}

fn context_as_text(context: &Value) -> String {
    match context {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn build_openai_questions(questions: &Map<String, Value>) -> Vec<Value> {
    let mut out = Vec::with_capacity(questions.len());
    for (name, q) in questions {
        let kind = q["type"].as_str().unwrap_or_default();
        let instructions = q["instructions"].as_str().unwrap_or_default();
        let item = match kind {
            "noul" => json!({
                "name": name,
                "type": "predicate",
                "instructions": instructions,
            }),
            "choice" => {
                let choices: Vec<Value> = q["criteria"]
                    .as_object()
                    .into_iter()
                    .flat_map(|m| m.iter())
                    .map(|(opt, desc)| {
                        let mut entry = Map::new();
                        entry.insert("value".into(), json!(opt));
                        if let Some(d) = desc.as_str() {
                            entry.insert("description".into(), json!(d));
                        }
                        Value::Object(entry)
                    })
                    .collect();
                json!({
                    "name": name,
                    "type": "choice",
                    "instructions": instructions,
                    "choices": choices,
                })
            }
            "score" => {
                let levels: Vec<Value> = q["criteria"]
                    .as_array()
                    .into_iter()
                    .flat_map(|arr| arr.iter().enumerate())
                    .map(|(i, lbl)| {
                        json!({
                            "label": i.to_string(),
                            "description": lbl.as_str().unwrap_or_default(),
                        })
                    })
                    .collect();
                json!({
                    "name": name,
                    "type": "score",
                    "instructions": instructions,
                    "levels": levels,
                })
            }
            _ => continue,
        };
        out.push(item);
    }
    out
}

/// Encodes one provider-specific HTTP request for `op=decide`.
pub fn build_decide_request(
    provider: Provider,
    ep: &Endpoint,
    model_override: Option<&str>,
    api_key: Option<&str>,
    context: &Value,
    questions: &Map<String, Value>,
    images: &[ImageInput],
) -> PreparedHttpRequest {
    let effective_model = model_override
        .map(str::to_owned)
        .or_else(|| provider.default_model().map(str::to_owned));
    let url = format!("{}{}", ep.origin, provider.decide_path());

    let mut headers = Map::new();
    headers.insert("content-type".into(), json!("application/json"));

    let payload = match provider {
        Provider::D3Mini | Provider::SystemOne | Provider::Nemotron => {
            let mut obj = json!({"state": context, "questions": questions});
            if let Some(ref m) = effective_model {
                obj["model"] = json!(m);
            }
            if !images.is_empty() {
                let urls: Vec<Value> = images
                    .iter()
                    .map(|img| json!(format!("data:{};base64,{}", img.mime, img.data_base64)))
                    .collect();
                obj["images"] = Value::Array(urls);
            }
            obj
        }
        Provider::TypeSafe => {
            if let Some(key) = api_key {
                headers.insert("authorization".into(), json!(format!("Bearer {key}")));
            }
            let mut state_val = context.clone();
            let mut obj = json!({"questions": questions});
            if let Some(ref m) = effective_model {
                obj["model"] = json!(m);
            }
            if !images.is_empty() {
                headers.insert("TypeSafe-Danger-Zone-Images".into(), json!("true"));
                let mut assets = Map::new();
                let mut frame_ids = Vec::with_capacity(images.len());
                for (i, img) in images.iter().enumerate() {
                    let format = if img.mime == "image/png" { "png" } else { "jpg" };
                    let id = format!("image_{i}");
                    frame_ids.push(json!(id));
                    assets.insert(
                        id,
                        json!({
                            "type": "image",
                            "format": format,
                            "data_base64": img.data_base64,
                        }),
                    );
                }
                if let Some(map) = state_val.as_object_mut() {
                    map.insert("frames".into(), Value::Array(frame_ids));
                } else {
                    state_val = json!({"text": state_val, "frames": frame_ids});
                }
                obj["assets"] = Value::Object(assets);
            }
            obj["state"] = state_val;
            obj
        }
        Provider::OpenRouter => {
            if let Some(key) = api_key {
                headers.insert("authorization".into(), json!(format!("Bearer {key}")));
            }
            let state = if images.is_empty() {
                context.clone()
            } else {
                let mut parts = vec![json!(context_as_text(context))];
                for img in images {
                    parts.push(json!({
                        "type": "image_url",
                        "image_url": {
                            "url": format!("data:{};base64,{}", img.mime, img.data_base64)
                        }
                    }));
                }
                Value::Array(parts)
            };
            let mut obj = json!({"state": state, "questions": questions});
            if let Some(ref m) = effective_model {
                obj["model"] = json!(m);
            }
            obj
        }
        Provider::OpenAi => {
            if let Some(key) = api_key {
                headers.insert("authorization".into(), json!(format!("Bearer {key}")));
            }
            let mut content = vec![if context.is_string() {
                json!({"type": "input_text", "text": context})
            } else {
                json!({"type": "input_json", "data": context})
            }];
            for img in images {
                content.push(json!({
                    "type": "input_image",
                    "image_url": format!("data:{};base64,{}", img.mime, img.data_base64),
                }));
            }
            let mut obj = json!({
                "input": [{"role": "user", "content": content}],
                "questions": build_openai_questions(questions),
            });
            if let Some(ref m) = effective_model {
                obj["model"] = json!(m);
            }
            obj
        }
        Provider::Google => {
            if let Some(key) = api_key {
                headers.insert("x-goog-api-key".into(), json!(key));
            }
            let input_val = if images.is_empty() {
                context.clone()
            } else {
                let mut parts = vec![json!({"text": context_as_text(context)})];
                for img in images {
                    parts.push(json!({
                        "inlineData": {
                            "mimeType": img.mime,
                            "data": img.data_base64,
                        }
                    }));
                }
                Value::Array(parts)
            };
            let mut obj = json!({"input": input_val, "questions": questions});
            if let Some(ref m) = effective_model {
                obj["model"] = json!(m);
            }
            obj
        }
    };

    PreparedHttpRequest {
        url,
        headers,
        body: payload.to_string(),
    }
}

/// Normalizes provider-specific answer envelopes (including OpenAI's array /
/// `predicate` form) into the canonical `{name: {type: "noul"|"choice"|"score", ...}}` map.
pub fn normalize_answers(body: &Value) -> Option<Map<String, Value>> {
    let raw = body.get("answers")?;
    if let Some(obj) = raw.as_object() {
        let mut out = Map::with_capacity(obj.len());
        for (name, ans) in obj {
            out.insert(name.clone(), normalize_single_answer(ans));
        }
        return Some(out);
    }
    if let Some(arr) = raw.as_array() {
        let mut out = Map::with_capacity(arr.len());
        for entry in arr {
            let Some(name) = entry.get("name").and_then(Value::as_str) else {
                continue;
            };
            out.insert(name.to_owned(), normalize_single_answer(entry));
        }
        return Some(out);
    }
    None
}

fn normalize_single_answer(ans: &Value) -> Value {
    let Some(obj) = ans.as_object() else {
        return ans.clone();
    };
    let raw_type = obj.get("type").and_then(Value::as_str).unwrap_or_default();
    let canonical_type = if raw_type == "predicate" {
        "noul"
    } else {
        raw_type
    };
    let mut out = obj.clone();
    out.remove("name");
    if raw_type == "predicate" {
        out.insert("type".into(), json!("noul"));
        if !out.contains_key("noul") {
            if let Some(prob) = obj.get("probability").or_else(|| obj.get("value")) {
                out.insert("noul".into(), prob.clone());
            }
        }
    } else if canonical_type == "choice" && !out.contains_key("choice") {
        if let Some(val) = obj.get("value") {
            out.insert("choice".into(), val.clone());
        }
    } else if canonical_type == "score" && !out.contains_key("score") {
        if let Some(val) = obj.get("value").or_else(|| obj.get("expected_value")) {
            out.insert("score".into(), val.clone());
        }
    }
    Value::Object(out)
}
