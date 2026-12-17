//! The actor's loop over the host's events.
use serde_json::{Value, json};

use crate::{actions, expiry, prune};

/// One `host_call`: a request object in, the host's answer out.
pub trait Host {
    fn call(&mut self, request: &Value) -> Value;
    /// The time now, for work an event without a time of its own starts.
    fn now_ms(&self) -> u64;
}

/// The host's reason when `answer` is not `{"ok": true, ...}`.
pub fn failure(answer: &Value) -> Option<String> {
    (answer["ok"] != json!(true)).then(|| {
        answer["error"]
            .as_str()
            .unwrap_or("the host gave no reason")
            .to_owned()
    })
}

/// Works once at `started_ms`, then on every event until the host shuts the
/// actor down: a tick expires notices, applies pending actions and prunes
/// what closed more than `prune::KEEP_DAYS` ago; a change to `NoticeAction`
/// applies the actions at once. Work that fails is said on stderr
/// and retried on the next event; only an event the host cannot deliver
/// ends the actor, which the node's supervisor then restarts.
pub fn run(host: &mut impl Host, started_ms: u64) -> Result<(), String> {
    report(expiry::sweep(host, started_ms));
    report(actions::apply(host, started_ms));
    report(prune::prune(host, started_ms));
    loop {
        let answer = host.call(&json!({"op": "next_event"}));
        if let Some(reason) = failure(&answer) {
            return Err(format!("next_event failed: {reason}"));
        }
        let event = &answer["event"];
        match event["kind"].as_str() {
            Some("shutdown") => return Ok(()),
            Some("tick") => {
                if let Some(now_ms) = event["now_ms"].as_u64() {
                    report(expiry::sweep(host, now_ms));
                    report(actions::apply(host, now_ms));
                    report(prune::prune(host, now_ms));
                }
            }
            Some("collection_changed") if event["collection"] == "NoticeAction" => {
                report(actions::apply(host, host.now_ms()));
            }
            _ => {}
        }
    }
}

fn report(done: Result<usize, String>) {
    if let Err(reason) = done {
        eprintln!("inbox_actor: {reason}");
    }
}
