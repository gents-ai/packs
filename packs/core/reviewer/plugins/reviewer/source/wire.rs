//! The host round protocol: data, http and model requests, their answers,
//! and the documents the final output writes.
use serde_json::{json, Map, Value};

pub const API: &str = "http://127.0.0.1:18768";
const USER_AGENT: &str = "gents-reviewer";

pub fn data_query(id: &str, collection: &str, filter: Value, fields: &[&str], limit: u32) -> Value {
    json!({
        "id": id,
        "query": {
            "collection": collection,
            "filter": filter,
            "limit": limit,
            "fields": fields,
        }
    })
}

pub fn data_round(requests: Vec<Value>, state: Value) -> Value {
    json!({ "data_calls": { "requests": requests, "state": state } })
}

pub fn http_round(requests: Vec<Value>, state: Value) -> Value {
    json!({ "http_calls": { "requests": requests, "state": state } })
}

pub fn model_round(requests: Vec<Value>, state: Value) -> Value {
    json!({ "model_calls": { "requests": requests, "state": state } })
}

fn github_headers(token: &str, accept: &str) -> Value {
    json!({
        "authorization": format!("Bearer {token}"),
        "accept": accept,
        "x-github-api-version": "2022-11-28",
        "user-agent": USER_AGENT,
    })
}

pub fn github_get(id: &str, path: &str, token: &str) -> Value {
    json!({
        "id": id,
        "method": "GET",
        "url": format!("{API}{path}"),
        "headers": github_headers(token, "application/vnd.github+json"),
    })
}

/// A file's bytes at one commit, as text.
pub fn github_raw(id: &str, repo: &str, path: &str, git_ref: &str, token: &str) -> Value {
    json!({
        "id": id,
        "method": "GET",
        "url": format!("{API}/repos/{repo}/contents/{}?ref={}", encode_path(path), encode_component(git_ref)),
        "headers": github_headers(token, "application/vnd.github.raw+json"),
    })
}

pub fn github_post(id: &str, path: &str, token: &str, body: &Value) -> Value {
    let mut headers = github_headers(token, "application/vnd.github+json");
    headers["content-type"] = json!("application/json");
    json!({
        "id": id,
        "method": "POST",
        "url": format!("{API}{path}"),
        "headers": headers,
        "body": body.to_string(),
    })
}

pub fn model_request(id: &str, prompt: String, max_tokens: u64) -> Value {
    json!({ "id": id, "prompt": prompt, "max_tokens": max_tokens })
}

pub fn encode_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn encode_path(path: &str) -> String {
    path.split('/').map(encode_component).collect::<Vec<_>>().join("/")
}

/// The rows a data request answered, or why it did not.
pub fn rows(input: &Value, id: &str) -> Result<Vec<Map<String, Value>>, String> {
    let answer = input
        .pointer(&format!("/data_results/{id}"))
        .ok_or_else(|| format!("no data answer for {id}"))?;
    if let Some(error) = answer.get("error").and_then(Value::as_str) {
        return Err(error.to_owned());
    }
    Ok(answer
        .pointer("/result/rows")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(|row| row.as_object().cloned()).collect())
        .unwrap_or_default())
}

pub struct Http {
    pub status: u16,
    pub headers: Map<String, Value>,
    pub body: String,
}

impl Http {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Option<Value> {
        serde_json::from_str(&self.body).ok()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(Value::as_str)
    }

    /// Why GitHub refused, in words the page shows.
    pub fn refusal(&self) -> String {
        let message = self
            .json()
            .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        if self.header("x-ratelimit-remaining") == Some("0") || self.status == 429 {
            let reset = self
                .header("x-ratelimit-reset")
                .and_then(|s| s.parse::<u64>().ok())
                .map(|s| format!(" until {}", crate::time::iso(s * 1000)))
                .unwrap_or_default();
            return format!("GitHub rate limit reached{reset}");
        }
        match self.status {
            401 => "GitHub refused access (401). Check the desktop gh login.".to_owned(),
            403 => format!("GitHub denied access (403){}", suffix(&message)),
            404 => "GitHub answered 404: the repository or pull request is missing or the token cannot see it".to_owned(),
            status => format!("GitHub answered {status}{}", suffix(&message)),
        }
    }
}

fn suffix(message: &str) -> String {
    if message.is_empty() {
        String::new()
    } else {
        format!(": {}", clip(message, 200))
    }
}

pub fn http(input: &Value, id: &str) -> Result<Http, String> {
    let answer = input
        .pointer(&format!("/http_results/{id}"))
        .ok_or_else(|| format!("no http answer for {id}"))?;
    if let Some(error) = answer.get("error").and_then(Value::as_str) {
        return Err(format!("GitHub could not be reached: {}", clip(error, 200)));
    }
    Ok(Http {
        status: answer.get("status").and_then(Value::as_u64).unwrap_or(0) as u16,
        headers: answer.get("headers").and_then(Value::as_object).cloned().unwrap_or_default(),
        body: answer.get("body").and_then(Value::as_str).unwrap_or_default().to_owned(),
    })
}

/// An answer with no text: the same prompt would come back empty again, so it is not resent.
/// A reasoning model that spends its whole output budget thinking answers this way; the slot's
/// profile needs a lower reasoning effort.
pub const EMPTY_ANSWER: &str = "the model returned no text; bind this slot to a profile with reasoning effort low or medium";

pub fn model_text(input: &Value, id: &str) -> Result<String, String> {
    let answer = input
        .pointer(&format!("/model_results/{id}"))
        .ok_or_else(|| format!("no model answer for {id}"))?;
    if let Some(error) = answer.get("error").and_then(Value::as_str) {
        return Err(clip(error, 300));
    }
    answer
        .get("text")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| EMPTY_ANSWER.to_owned())
}

pub fn insert(collection: &str, fields: Value) -> Value {
    json!({ "op": "insert", "collection": collection, "fields": fields, "on_conflict": "ignore" })
}

pub fn update(collection: &str, doc_id: &str, fields: Value) -> Value {
    json!({ "op": "update", "collection": collection, "doc_id": doc_id, "fields": fields })
}

/// One ReviewerEvent row. The runtime fills `chain_id` from the command.
pub fn event(command_id: &str, action: &str, target_id: &str, level: &str, message: &str, at: &str) -> Value {
    json!({
        "event_id": format!("{command_id}:{action}:{level}"),
        "action": action,
        "target_id": target_id,
        "level": level,
        "message": clip(message, 1000),
        "at": at,
    })
}

pub fn command(command_id: String, action: &str, target_id: &str, draft_id: &str, origin: &str, at: &str, payload: String) -> Value {
    json!({
        "command_id": command_id,
        "action": action,
        "target_id": target_id,
        "draft_id": draft_id,
        "origin": origin,
        "requested_at": at,
        "payload": payload,
    })
}

pub fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

pub fn text<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub fn int(row: &Map<String, Value>, key: &str) -> i64 {
    row.get(key).and_then(Value::as_i64).unwrap_or_default()
}

pub fn flag(row: &Map<String, Value>, key: &str) -> bool {
    row.get(key).and_then(Value::as_bool).unwrap_or(false)
}
