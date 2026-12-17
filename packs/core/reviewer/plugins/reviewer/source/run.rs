//! A review run: what the program decided to read (ReviewRun) and what each
//! stage unit answered (ReviewPass). Units write only their own pass
//! document; the run's plan is written once, by the review step.
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::answers::{LensAnswer, SuggestAnswer, TriageAnswer, Verdict, WriteAnswer};
use crate::convo::Usage;
use crate::prompts::PrMeta;
use crate::slices::{ChangedFile, Slice};
use crate::wire;

pub const RUN_FIELDS: &[&str] = &["_docID", "run_id", "target_id", "repo", "number", "head_sha", "mode", "status", "stage", "data", "retries", "error", "created_at", "updated_at"];
pub const PASS_FIELDS: &[&str] = &["_docID", "pass_id", "run_id", "stage", "unit", "status", "result", "error", "at"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SliceContext {
    pub callers_of_changed_functions: Value,
    pub other_users_of_the_same_keys: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Earlier {
    pub id: String,
    pub path: String,
    pub line: u32,
    pub title: String,
    pub said: String,
    pub raised_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub pr: PrMeta,
    /// full, incremental or commit (a review of a named commit).
    pub mode: String,
    pub previous_sha: Option<String>,
    pub origin: String,
    pub house_rules: String,
    pub rule_files_read: Vec<String>,
    pub notes: String,
    pub files: Vec<ChangedFile>,
    pub slices: Vec<Slice>,
    pub context: Vec<SliceContext>,
    pub beyond: Vec<Slice>,
    pub skipped: Vec<(String, String)>,
    pub unchanged: Vec<String>,
    pub dismissed: Vec<String>,
    pub already_raised: Vec<String>,
    pub earlier: Vec<Earlier>,
    pub commits_since: Value,
    pub diffs_since: Value,
    pub limitations: Vec<String>,
    /// Set for a local change: the working tree and the state it was read at.
    #[serde(default)]
    pub local: Option<crate::local::LocalState>,
}

impl Plan {
    pub fn file(&self, path: &str) -> Option<&ChangedFile> {
        self.files.iter().find(|f| f.path == path)
    }
}

#[derive(Clone, Debug)]
pub struct RunDoc {
    pub doc: String,
    pub run_id: String,
    pub target_id: String,
    pub status: String,
    pub head_sha: String,
    pub retries: i64,
    pub updated_at: String,
    pub created_at: String,
    pub plan: Plan,
}

impl RunDoc {
    pub fn from_row(row: &Map<String, Value>) -> Result<Self, String> {
        Ok(Self {
            doc: wire::text(row, "_docID").into(),
            run_id: wire::text(row, "run_id").into(),
            target_id: wire::text(row, "target_id").into(),
            status: wire::text(row, "status").into(),
            head_sha: wire::text(row, "head_sha").into(),
            retries: wire::int(row, "retries"),
            updated_at: wire::text(row, "updated_at").into(),
            created_at: wire::text(row, "created_at").into(),
            plan: serde_json::from_str(wire::text(row, "data")).map_err(|e| format!("the run's plan is unreadable: {e}"))?,
        })
    }
}

/// What one unit of one stage produced.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Output {
    Lens { answer: LensAnswer, opened: Vec<String>, unread: Vec<String> },
    Verdict { verdict: Verdict, opened: Vec<String> },
    Write { answer: WriteAnswer },
    Suggest { answer: SuggestAnswer },
    Triage { answer: TriageAnswer },
    /// The unit did not produce an answer; `why` says what is missing.
    None { why: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pass {
    pub stage: String,
    pub unit: String,
    /// done, skipped or failed.
    pub status: String,
    pub output: Output,
    pub usage: Usage,
    pub ms: u64,
}

pub fn pass_id(run_id: &str, stage: &str, unit: &str) -> String {
    format!("{run_id}:{stage}:{unit}")
}

pub fn passes_from(input: &Value, id: &str) -> Vec<Pass> {
    wire::rows(input, id)
        .unwrap_or_default()
        .iter()
        .filter_map(|row| serde_json::from_str::<Pass>(wire::text(row, "result")).ok())
        .collect()
}

pub fn pass_doc(run_id: &str, target_id: &str, pass: &Pass, at: &str) -> Value {
    let error = match &pass.output {
        Output::None { why } => why.clone(),
        _ => String::new(),
    };
    wire::insert(
        "ReviewPass",
        json!({
            "pass_id": pass_id(run_id, &pass.stage, &pass.unit),
            "run_id": run_id,
            "target_id": target_id,
            "stage": pass.stage,
            "unit": pass.unit,
            "status": pass.status,
            "result": serde_json::to_string(pass).unwrap_or_default(),
            "turns": pass.usage.turns,
            "model_calls": pass.usage.model_calls,
            "tool_calls": pass.usage.tool_calls,
            "prompt_bytes": pass.usage.prompt_bytes as i64,
            "answer_bytes": pass.usage.answer_bytes as i64,
            "ms": pass.ms as i64,
            "error": wire::clip(&error, 500),
            "at": at,
        }),
    )
}

pub fn run_query(run_id: &str) -> Value {
    wire::data_query("run", "ReviewRun", json!({ "run_id": { "_eq": run_id } }), RUN_FIELDS, 1)
}

pub fn passes_query(run_id: &str) -> Value {
    wire::data_query("passes", "ReviewPass", json!({ "run_id": { "_eq": run_id } }), PASS_FIELDS, 1000)
}
