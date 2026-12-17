//! inbox_expiry: the inbox pack's background actor. It runs for as long as the
//! node supervises it, asks the host for its next event over `host_call`, and
//! on every tick marks open notices whose expiry has passed as expired.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

mod expiry;
#[cfg(test)]
mod expiry_tests;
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

    impl crate::expiry::Host for Gents {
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
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    if let Err(reason) = expiry::run(&mut host::Gents, time::now_ms()) {
        eprintln!("inbox_expiry: {reason}");
        std::process::exit(1);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("inbox_expiry runs only as a node's background actor");
    std::process::exit(2);
}
