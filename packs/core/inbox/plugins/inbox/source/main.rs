//! inbox plugin: files, lists, reads and clears notices in the pack's `Notice`
//! collection through the host's data rounds. One JSON value on stdin, one on
//! stdout (see TOOL.md and the help topics in help/).
use std::io::{Read, Write};

#[cfg(test)]
mod case_files_tests;
#[cfg(test)]
mod conformance_tests;
mod help;
#[cfg(test)]
mod help_tests;
mod inbox;
#[cfg(test)]
mod inbox_tests;
mod time;

pub type Res<T> = Result<T, String>;

fn main() {
    let mut raw = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut raw) {
        fail(&format!("reading stdin: {e}"));
    }
    let out = run(&raw, time::now_ms());
    let mut stdout = std::io::stdout().lock();
    if let Err(e) = stdout
        .write_all(out.as_bytes())
        .and_then(|()| stdout.write_all(b"\n"))
    {
        fail(&format!("writing the result: {e}"));
    }
}

fn fail(message: &str) -> ! {
    eprintln!("inbox: {message}");
    std::process::exit(1);
}

/// Runs one call at `now_ms` and returns the JSON text of its answer.
pub fn run(raw: &str, now_ms: u64) -> String {
    inbox::run(raw, now_ms).to_string()
}
