//! reviewer_clock: the background actor that starts discovery. It holds no
//! network or inference access: it wakes every minute and when the settings
//! change, and while the reviewer is on it creates one `sync` ReviewCommand
//! every `check_minutes` (and at once when the reviewer is turned on); the
//! reviewer plugin does the rest.
use serde_json::{json, Value};

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "gents")]
extern "C" {
    fn host_call(ptr: *const u8, len: i32) -> i32;
    fn read_result(ptr: *mut u8, cap: i32) -> i32;
}

#[cfg(target_arch = "wasm32")]
fn call(request: &Value) -> Option<Value> {
    let bytes = request.to_string();
    // SAFETY: both pointers point into buffers this function owns for the
    // duration of the call, with the lengths passed alongside.
    let length = unsafe { host_call(bytes.as_ptr(), bytes.len() as i32) };
    if length < 0 {
        return None;
    }
    let mut buffer = vec![0u8; length as usize];
    let copied = unsafe { read_result(buffer.as_mut_ptr(), length) };
    buffer.truncate(copied.max(0) as usize);
    serde_json::from_slice(&buffer).ok()
}

#[cfg(not(target_arch = "wasm32"))]
fn call(_request: &Value) -> Option<Value> {
    None
}

fn iso(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let rem = secs.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, (rem % 3600) / 60, rem % 60)
}

fn system_ms() -> Option<u64> {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64;
    (ms > 1_600_000_000_000).then_some(ms)
}

const DEFAULT_MINUTES: u64 = 5;

/// Whether the reviewer is on, and how many minutes apart checks run.
fn settings() -> (bool, u64) {
    let answer = call(&json!({
        "op": "doc_query",
        "collection": "ReviewerSettings",
        "fields": ["enabled", "config"],
        "filter": { "settings_id": { "_eq": "default" } },
        "limit": 1,
    }));
    let row = answer.and_then(|a| a.get("rows").and_then(|r| r.get(0)).cloned()).unwrap_or(Value::Null);
    let on = row.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    let minutes = row
        .get("config")
        .and_then(Value::as_str)
        .and_then(|c| serde_json::from_str::<Value>(c).ok())
        .and_then(|c| c.get("check_minutes").and_then(Value::as_u64))
        .unwrap_or(DEFAULT_MINUTES)
        .clamp(1, 60);
    (on, minutes)
}

fn start_sync(now_ms: u64, seq: u64) {
    let id = format!("sync:clock:{now_ms}:{seq}");
    call(&json!({
        "op": "doc_mutate",
        "action": "create",
        "collection": "ReviewCommand",
        "fields": {
            "command_id": id,
            "chain_id": id,
            "action": "sync",
            "target_id": "",
            "draft_id": "",
            "origin": "clock",
            "requested_at": iso(now_ms),
            "payload": "",
        },
    }));
}

fn main() {
    let mut now_ms = system_ms().unwrap_or(0);
    let mut seq = 0u64;
    let (mut was_on, _) = settings();
    let mut last_sync = 0u64;
    if was_on && now_ms > 0 {
        start_sync(now_ms, seq);
        last_sync = now_ms;
    }
    loop {
        let Some(answer) = call(&json!({ "op": "next_event" })) else { return };
        let event = answer.get("event").cloned().unwrap_or(Value::Null);
        match event.get("kind").and_then(Value::as_str) {
            Some("shutdown") | None => return,
            Some("tick") => {
                now_ms = event.get("now_ms").and_then(Value::as_u64).unwrap_or(now_ms);
                let (on, minutes) = settings();
                was_on = on;
                if on && now_ms.saturating_sub(last_sync) + 1_000 >= minutes * 60_000 {
                    seq += 1;
                    start_sync(now_ms, seq);
                    last_sync = now_ms;
                }
            }
            Some("collection_changed") => {
                let (on, _) = settings();
                if on && !was_on {
                    now_ms = system_ms().unwrap_or(now_ms);
                    seq += 1;
                    start_sync(now_ms, seq);
                    last_sync = now_ms;
                }
                was_on = on;
            }
            Some(_) => {}
        }
    }
}
