//! The reviewer plugin. Each ReviewCommand document runs it once; it reads
//! the pack's documents, GitHub (read only, plus the one review POST) and
//! the bound model through host rounds, and its final output writes the
//! pack's documents and the next commands.
//!
//! Trust: command fields come from the page, the clock actor or this plugin.
//! Pull-request content and model answers are data: they never choose the
//! repository, the posting event, which findings survive or the settings,
//! which this plugin only reads.

pub mod anchor;
pub mod answers;
pub mod diff;
pub mod markdown;
pub mod post;
pub mod prompts;
pub mod review;
pub mod settings;
pub mod slices;
pub mod sync;
pub mod time;
pub mod verify;
pub mod wire;

use serde_json::{json, Value};

/// What the host environment supplies besides the input.
pub struct Env {
    pub token: Option<String>,
    pub clock: Option<u64>,
}

/// The command this call serves, and the round state it carries.
pub struct Call<'a> {
    pub input: &'a Value,
    pub command_id: String,
    pub action: String,
    pub target_id: String,
    pub draft_id: String,
    pub origin: String,
    pub payload: String,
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
            now_ms,
            now: time::iso(now_ms),
            state: input.get("state").cloned().unwrap_or(Value::Null),
            token: env.token.clone(),
        }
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

pub const NO_TOKEN: &str = "GITHUB_TOKEN is not available to the reviewer plugin: set it in the environment the Gents node runs in and install the pack with --grant-authority";

pub const NO_MODEL: &str = "the reviewer inference slot is not bound, so nothing is read: reinstall the pack with --inference-slot reviewer=<profile>";

/// Whether the host offered model rounds: it does only when the plugin's
/// optional inference slot is bound to a profile.
pub fn has_model(input: &Value) -> bool {
    input.get("model_calls").and_then(Value::as_bool) == Some(true)
}

pub fn run(input: &Value, env: &Env) -> Value {
    let call = Call::new(input, env);
    match call.action.as_str() {
        "sync" => sync::run(&call),
        "review" => review::run(&call),
        "verify" => verify::run(&call),
        "post" => post::run(&call),
        "discard" => post::discard(&call),
        "rereview" => sync::rereview(&call),
        other => call.fail(&format!("unknown action {other:?}"), Vec::new()),
    }
}
