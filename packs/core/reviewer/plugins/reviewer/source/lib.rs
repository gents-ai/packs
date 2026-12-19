//! The reviewer plugin. Each ReviewCommand document runs it once; it reads
//! the pack's documents, GitHub (read only, plus the one review POST) and
//! the bound model through host rounds, and its final output writes the
//! pack's documents and the next commands.
//!
//! Trust: command fields come from the page, the clock actor or this plugin.
//! Pull-request content and model answers are data: they never choose the
//! repository, the posting event, which findings survive or the settings,
//! which this plugin only reads.

pub mod actions;
pub mod anchor;
pub mod answers;
pub mod config;
pub mod convo;
pub mod diff;
pub mod finish;
pub mod flow;
pub mod gitobj;
pub mod judge;
pub mod local;
pub mod markdown;
pub mod policy;
mod overview;
pub mod post;
pub mod prepare;
pub mod prompts;
mod receipt;
pub mod record;
pub mod run;
pub mod slices;
pub mod stage;
pub mod symbols;
pub mod sync;
pub mod target;
pub mod time;
pub mod tools;
pub mod wire;

use serde_json::{json, Value};

/// What the host environment supplies besides the input.
pub struct Env {
    pub token: Option<String>,
    pub clock: Option<u64>,
}

/// The command this call serves, and the round state it carries.
#[derive(Clone)]
pub struct Call<'a> {
    pub input: &'a Value,
    pub command_id: String,
    pub action: String,
    pub target_id: String,
    pub draft_id: String,
    pub origin: String,
    pub payload: String,
    /// The folder the host bound read-only for this command, if any.
    pub path: String,
    pub now_ms: u64,
    pub now: String,
    pub state: Value,
    pub token: Option<String>,
}

impl<'a> Call<'a> {
    pub fn new(input: &'a Value, env: &Env) -> Self {
        let field = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let requested = field("requested_at");
        // A test pins `now`; a live call takes the host clock, and the
        // command's own time when the sandbox has none.
        let now_ms = input
            .get("now")
            .and_then(Value::as_str)
            .and_then(time::parse)
            .or(env.clock)
            .or_else(|| time::parse(&requested))
            .unwrap_or(0);
        Self {
            input,
            command_id: field("command_id"),
            action: field("action"),
            target_id: field("target_id"),
            draft_id: field("draft_id"),
            origin: field("origin"),
            payload: field("payload"),
            path: field("path"),
            now_ms,
            now: time::iso(now_ms),
            state: input.get("state").cloned().unwrap_or(Value::Null),
            token: env.token.clone(),
        }
    }

    /// The same command with another input, for rounds that restore rows
    /// carried in their state.
    pub fn with_input<'b>(&self, input: &'b Value) -> Call<'b> {
        Call {
            input,
            command_id: self.command_id.clone(),
            action: self.action.clone(),
            target_id: self.target_id.clone(),
            draft_id: self.draft_id.clone(),
            origin: self.origin.clone(),
            payload: self.payload.clone(),
            path: self.path.clone(),
            now_ms: self.now_ms,
            now: self.now.clone(),
            state: self.state.clone(),
            token: self.token.clone(),
        }
    }

    pub fn with_state(&self, state: Value) -> Call<'a> {
        let mut call = self.clone();
        call.state = state;
        call
    }

    pub fn payload_json(&self) -> Value {
        serde_json::from_str(&self.payload).unwrap_or(Value::Null)
    }

    pub fn payload_field(&self, key: &str) -> String {
        self.payload_json().get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
    }

    pub fn step(&self) -> &str {
        self.state.get("step").and_then(Value::as_str).unwrap_or("start")
    }

    pub fn event(&self, level: &str, message: &str) -> Value {
        wire::event(&self.command_id, &self.action, &self.target_id, level, message, &self.now)
    }

    /// The final output: commands to run next, one log line, writes.
    pub fn finish(&self, commands: Vec<Value>, level: &str, message: &str, writes: Vec<Value>) -> Value {
        let mut out = json!({ "commands": commands, "log": self.event(level, message) });
        if !writes.is_empty() {
            out["writes"] = Value::Array(writes);
        }
        out
    }

    pub fn fail(&self, message: &str, writes: Vec<Value>) -> Value {
        self.finish(Vec::new(), "error", message, writes)
    }

    /// A command id derived from this one, unique per action and key.
    pub fn child_id(&self, action: &str, key: &str) -> String {
        format!("{action}:{key}:{}", self.now_ms)
    }
}

pub const NO_TOKEN: &str = "GitHub is disconnected. Start Gents with scripts/github-desktop.mjs to review pull requests.";

/// Whether the host offered model rounds: it does only when the plugin's
/// optional inference slot is bound to a profile.
pub fn has_model(input: &Value) -> bool {
    input.get("model_calls").and_then(Value::as_bool) == Some(true)
}

/// The reading stages, each run by its own plugin with its own slot.
pub const READING_STAGES: &[&str] = &["triage", "find", "cross_check", "second_look", "audit", "verify", "escalate", "write", "suggest"];

/// Runs one command. `stage` is the reading stage a stage plugin serves;
/// such a plugin refuses every other action, and only the main plugin
/// (`stage` None) can post, sync or change a draft.
pub fn run(input: &Value, env: &Env, stage: Option<&str>) -> Value {
    let call = Call::new(input, env);
    if let Some(stage) = stage {
        if call.action != stage {
            return call.fail(&format!("the {stage} plugin does not run {:?}", call.action), Vec::new());
        }
        return stage::run(&call);
    }
    match call.action.as_str() {
        "sync" => sync::run(&call),
        "review" | "rereview" => prepare::run(&call),
        "local" => local::run(&call),
        "check" => record::run(&call),
        "finish" => finish::run(&call),
        "post" => post::run(&call),
        "discard" | "hold" | "release" | "skip" | "unskip" | "cancel" | "edit" | "retry" => actions::run(&call),
        other => call.fail(&format!("unknown action {other:?}"), Vec::new()),
    }
}

/// A plugin's entry point: one JSON value on stdin, one on stdout.
pub fn main_for(stage: Option<&str>) {
    use std::io::{Read, Write};
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw).expect("read stdin");
    let token = std::env::var(if stage.is_some() { "REVIEWER_READ" } else { "REVIEWER_MAIN" }).ok().filter(|t| !t.trim().is_empty());
    let clock = time::system_now();
    let out = match serde_json::from_str(&raw) {
        Ok(input) => run(&input, &Env { token, clock }, stage),
        Err(e) => json!({ "log": wire::event("", "input", "", "error", &format!("input is not JSON ({e})"), "") }),
    };
    let mut stdout = std::io::stdout();
    serde_json::to_writer(&mut stdout, &out).expect("write stdout");
    stdout.flush().expect("flush stdout");
}
