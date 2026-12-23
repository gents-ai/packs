//! Downloads one URL into the node's ingest folder through the pack's worker
//! and records it as an `IngestFile` row. The body never passes through this
//! plugin: it asks the worker over loopback HTTP (`http_calls`) to start the
//! download, then waits on it round by round until the worker reports the
//! file, a failure, or this call has waited as long as it may.
use std::io::{Read, Write};

use serde_json::{json, Map, Value};

const MAX_INPUT_BYTES: usize = 1024 * 1024;
const DEFAULT_MAX_MIB: u64 = 2048;
const MAX_MAX_MIB: u64 = 1024 * 1024;
/// Each wait holds the worker's answer for up to `WAIT_SECS`, so one call
/// waits about seven minutes before handing back a `fetch_id`.
const MAX_WAITS: u64 = 28;
const WAIT_SECS: u64 = 15;
const CALL: &str = "worker";

const NO_SERVICE: &str = "this runtime started no download worker for the ingest pack; install \
     the pack with --grant-authority on a runtime that manages pack services";
const NO_NETWORK: &str =
    "the host offers this plugin no HTTP; install the ingest pack with --grant-authority";

fn failed(error: impl Into<String>) -> Value {
    json!({"status": "failed", "error": error.into()})
}

struct Worker {
    endpoint: String,
    token: String,
}

/// The worker the runtime started, as its readiness line described it. Only a
/// loopback endpoint is believed: the token is sent to nothing else.
fn worker(input: &Value) -> Result<Worker, String> {
    let service = match input.get("service") {
        Some(Value::Object(service)) => service,
        _ => return Err(NO_SERVICE.to_owned()),
    };
    if service.get("status").and_then(Value::as_str) == Some("unavailable") {
        let why = service.get("error").and_then(Value::as_str).unwrap_or("no reason given");
        return Err(format!("the download worker did not start: {why}"));
    }
    let endpoint = service.get("endpoint").and_then(Value::as_str).unwrap_or_default();
    let token = service.get("token").and_then(Value::as_str).unwrap_or_default();
    let port = endpoint.strip_prefix("http://127.0.0.1:").unwrap_or_default();
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) || token.is_empty() {
        return Err("the download worker's readiness line names no loopback endpoint and token".to_owned());
    }
    Ok(Worker {
        endpoint: endpoint.to_owned(),
        token: token.to_owned(),
    })
}

fn call(worker: &Worker, request: Value, waits: u64) -> Value {
    let mut request = request;
    request["id"] = json!(CALL);
    request["headers"] = json!({
        "authorization": format!("Bearer {}", worker.token),
        "content-type": "application/json",
    });
    json!({"http_calls": {"requests": [request], "state": {"waits": waits}}})
}

fn start(worker: &Worker, url: &str, max_bytes: u64) -> Value {
    call(
        worker,
        json!({
            "method": "POST",
            "url": format!("{}/fetch", worker.endpoint),
            "body": json!({"url": url, "max_bytes": max_bytes}).to_string(),
        }),
        0,
    )
}

fn wait(worker: &Worker, fetch_id: &str, waits: u64) -> Value {
    call(
        worker,
        json!({"url": format!("{}/fetch/{fetch_id}?wait={WAIT_SECS}", worker.endpoint)}),
        waits,
    )
}

fn text<'a>(fields: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    fields.get(name).and_then(Value::as_str)
}

/// The finished download as the caller sees it and as the `IngestFile` row.
fn stored(url: &str, file: &Map<String, Value>) -> Value {
    let row = json!({
        "sha256": text(file, "sha256"),
        "url": url,
        "final_url": text(file, "final_url"),
        "name": text(file, "name"),
        "path": text(file, "path"),
        "bytes": file.get("bytes").and_then(Value::as_u64),
        "pages": file.get("pages").and_then(Value::as_u64),
        "content_type": text(file, "content_type"),
        "etag": text(file, "etag"),
        "last_modified": text(file, "last_modified"),
        "fetched_at": text(file, "fetched_at"),
    });
    json!({
        "status": "ok",
        "file": row,
        "next": "work out its structure with ingest_rows op profile: path is file.path, file_sha256 is file.sha256",
        "writes": [{
            "op": "insert",
            "collection": "IngestFile",
            "on_conflict": "ignore",
            "fields": row,
        }],
    })
}

fn answered(worker: &Worker, results: &Value, waits: u64) -> Value {
    let Some(response) = results.get(CALL) else {
        return failed("the host returned no answer from the download worker");
    };
    if let Some(error) = response.get("error").and_then(Value::as_str) {
        return failed(format!("the download worker could not be asked: {error}"));
    }
    let body: Value = response
        .get("body")
        .and_then(Value::as_str)
        .and_then(|body| serde_json::from_str(body).ok())
        .unwrap_or(Value::Null);
    let status = response.get("status").and_then(Value::as_u64).unwrap_or(0);
    if status != 200 {
        let why = body.get("error").and_then(Value::as_str).unwrap_or("no reason given");
        return failed(format!("the download worker answered HTTP {status}: {why}"));
    }
    let fetch_id = body.get("id").and_then(Value::as_str).unwrap_or_default();
    let url = body.get("url").and_then(Value::as_str).unwrap_or_default();
    match body.get("state").and_then(Value::as_str) {
        Some("done") => match body.get("file").and_then(Value::as_object) {
            Some(file) => stored(url, file),
            None => failed("the download worker reported a finished fetch without its file"),
        },
        Some("failed") => failed(body.get("error").and_then(Value::as_str).unwrap_or("the fetch failed")),
        Some("fetching") if fetch_id.is_empty() => failed("the download worker named no fetch id"),
        Some("fetching") if waits >= MAX_WAITS => json!({
            "status": "fetching",
            "fetch_id": fetch_id,
            "url": url,
            "bytes": body.get("bytes"),
            "expected_bytes": body.get("expected_bytes"),
            "pages": body.get("pages"),
            "waiting": body.get("waiting"),
            "next": "the download is still running; call ingest_fetch again with only this fetch_id",
        }),
        Some("fetching") => wait(worker, fetch_id, waits + 1),
        _ => failed("the download worker's answer names no state"),
    }
}

pub fn run(input: &Value) -> Value {
    let worker = match worker(input) {
        Ok(worker) => worker,
        Err(why) => return failed(why),
    };
    if let Some(results) = input.get("http_results") {
        let waits = input.pointer("/state/waits").and_then(Value::as_u64).unwrap_or(0);
        return answered(&worker, results, waits);
    }
    if input.get("http_calls") != Some(&Value::Bool(true)) {
        return failed(NO_NETWORK);
    }
    if let Some(fetch_id) = input.get("fetch_id").filter(|id| !id.is_null()) {
        return match fetch_id.as_str() {
            Some(id) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
                wait(&worker, id, 0)
            }
            _ => failed("fetch_id must be the fetch_id a previous ingest_fetch call returned"),
        };
    }
    let Some(url) = input.get("url").and_then(Value::as_str).filter(|url| !url.is_empty()) else {
        return failed("give the url to download, or the fetch_id of a download still running");
    };
    let max_mib = match input.get("max_mib") {
        None | Some(Value::Null) => DEFAULT_MAX_MIB,
        Some(given) => match given.as_u64() {
            Some(mib) if (1..=MAX_MAX_MIB).contains(&mib) => mib,
            _ => return failed(format!("max_mib must be a whole number from 1 to {MAX_MAX_MIB}")),
        },
    };
    start(&worker, url, max_mib * 1024 * 1024)
}

fn main() -> std::io::Result<()> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let input = if bytes.len() > MAX_INPUT_BYTES {
        Value::Null
    } else {
        serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null)
    };
    std::io::stdout().write_all(run(&input).to_string().as_bytes())
}

#[cfg(test)]
mod tests;
