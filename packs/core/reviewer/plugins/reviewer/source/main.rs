//! reviewer plugin entry point: one JSON value on stdin, one on stdout.
use std::io::{Read, Write};

fn main() {
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw).expect("read stdin");
    let token = std::env::var("GITHUB_TOKEN").ok().filter(|t| !t.trim().is_empty());
    let clock = reviewer::time::system_now();
    let out = match serde_json::from_str(&raw) {
        Ok(input) => reviewer::run(&input, &reviewer::Env { token, clock }),
        Err(e) => serde_json::json!({ "log": reviewer::wire::event("", "input", "", "error", &format!("input is not JSON ({e})"), "") }),
    };
    let mut stdout = std::io::stdout();
    serde_json::to_writer(&mut stdout, &out).expect("write stdout");
    stdout.flush().expect("flush stdout");
}
