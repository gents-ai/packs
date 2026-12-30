//! inbox_actor: the inbox pack's background actor. It runs for as long as the
//! node supervises it, asks the host for its next event over `host_call`,
//! marks open notices whose expiry has passed as expired, applies the
//! acknowledge and dismiss actions people create on the Inbox page, and
//! deletes notices and actions that closed more than 30 days ago.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

mod actions;
mod actor;
#[cfg(test)]
mod actor_tests;
#[cfg(test)]
mod conformance_tests;
mod expiry;
mod prune;
mod time;

#[cfg(target_arch = "wasm32")]
mod host {
    use serde_json::{Value, json};

    #[link(wasm_import_module = "gents")]
    unsafe extern "C" {
        fn host_call(ptr: *const u8, len: i32) -> i32;
        fn read_result(ptr: *mut u8, cap: i32) -> i32;
    }

    pub struct Gents;

    impl crate::actor::Host for Gents {
        fn call(&mut self, request: &Value) -> Value {
            let bytes = request.to_string().into_bytes();
            let Ok(len) = i32::try_from(bytes.len()) else {
                return json!({"ok": false, "error": "the request is too large"});
            };
            // SAFETY: the host reads `len` bytes of guest memory from `ptr`.
            let size = unsafe { host_call(bytes.as_ptr(), len) };
            let Ok(size) = usize::try_from(size) else {
                return json!({"ok": false, "error": format!("host_call failed with code {size}")});
            };
            let mut answer = vec![0u8; size];
            // SAFETY: the host writes at most `size` bytes into `answer`.
            let read = unsafe { read_result(answer.as_mut_ptr(), size as i32) };
            answer.truncate(usize::try_from(read).unwrap_or(0));
            serde_json::from_slice(&answer).unwrap_or_else(
                |e| json!({"ok": false, "error": format!("the host's answer is not JSON: {e}")}),
            )
        }

        fn now_ms(&self) -> u64 {
            crate::time::now_ms()
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    if let Err(reason) = actor::run(&mut host::Gents, time::now_ms()) {
        eprintln!("inbox_actor: {reason}");
        std::process::exit(1);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("inbox_actor runs only as a node's background actor");
    std::process::exit(2);
}
