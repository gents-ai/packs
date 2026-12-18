//! The shapes an answer must have. An answer that does not parse into these
//! exactly is refused and asked for again, a bounded number of times; it is
//! never repaired into something the program then trusts.
use serde::{de::DeserializeOwned, Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Bug,
    FailurePath,
    Security,
    Concurrency,
    ProofOrModel,
    HouseRule,
    Test,
    Simplicity,
    Nit,
    Question,
}

impl Kind {
    /// Kinds that are never blockers, whatever any stage says.
    pub fn never_blocks(self) -> bool {
        matches!(self, Kind::Test | Kind::Simplicity | Kind::Nit | Kind::Question)
    }
}

pub const LENSES: &[&str] = &[
    "failure_and_error_paths",
    "authorization_and_trust_boundaries",
    "concurrency_and_ordering",
    "data_loss_and_migrations",
    "behaviour_changes_hidden_in_refactors",
    "tests_that_no_longer_assert_what_they_did",
    "contracts_with_callers_outside_the_diff",
    "written_house_rules",
    "promises_in_specs_and_docs",
    "text_the_change_makes_wrong",
    "secrets_and_cryptography",
    "wiring_and_registration",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    #[serde(rename = "RIGHT")]
    Right,
    #[serde(rename = "LEFT")]
    Left,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Range {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub kind: Kind,
    pub title: String,
    pub claim: String,
    pub path: String,
    pub line: u32,
    pub start_line: Option<u32>,
    pub side: Side,
    pub anchor_text: String,
    pub rule_citation: Option<String>,
    pub blocking: bool,
    pub concerns_other_code: bool,
    pub evidence_read: Vec<Range>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LensOutcome {
    Candidate,
    NothingApplies,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LensNote {
    pub lens: String,
    pub outcome: LensOutcome,
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LensAnswer {
    pub candidates: Vec<Candidate>,
    pub impression: String,
    pub checked: Vec<String>,
    pub not_checked: Vec<String>,
    pub preexisting_notes: Vec<String>,
    pub lens_notes: Vec<LensNote>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Confirm,
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Impact {
    Critical,
    High,
    Medium,
    Low,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Likelihood {
    Certain,
    Likely,
    Possible,
    Unlikely,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verdict {
    pub decision: Decision,
    pub confidence: f64,
    pub evidence: String,
    pub introduced_by_this_pr: bool,
    pub blocking: bool,
    pub blocking_confidence: f64,
    pub impact: Impact,
    pub likelihood: Likelihood,
    pub failure_mode: String,
    pub reachability: String,
    pub cwe: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixKind {
    Suggestion,
    Diff,
    None,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Related {
    pub path: String,
    pub line: u32,
    pub end_line: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Written {
    pub index: usize,
    pub title: String,
    pub point: String,
    pub evidence: Option<String>,
    pub related: Vec<Related>,
    pub fix_kind: FixKind,
    pub fix: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteAnswer {
    pub verdict_paragraph: String,
    pub findings: Vec<Written>,
    pub preexisting_notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suggested {
    pub index: usize,
    pub fix_kind: FixKind,
    pub fix: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestAnswer {
    pub findings: Vec<Suggested>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Covered,
    NeedsTest,
    Fixed,
    NotValid,
    OutOfScope,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriagePoint {
    pub id: String,
    pub status: Outcome,
    pub commit: Option<String>,
    pub reason: Option<String>,
    pub cited: Vec<Range>,
    pub test_path: Option<String>,
    pub test_name: Option<String>,
    pub test_suggestion: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriageAnswer {
    pub points: Vec<TriagePoint>,
}

/// A request for reads instead of an answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolTurn {
    pub tool_calls: Vec<ToolCall>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolCall {
    ReadFile { path: String, start_line: Option<u32>, end_line: Option<u32> },
    Search { pattern: String, path_prefix: Option<String> },
    ListDir { path: String },
    DiffFor { path: String },
}

/// The one JSON object in an answer, which may sit inside a code fence.
fn json_object(text: &str) -> Option<&str> {
    let text = match text.rfind("```json") {
        Some(at) => &text[at..],
        None => text,
    };
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    (end > start).then(|| &text[start..=end])
}

pub fn parse<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    let object = json_object(text).ok_or("the answer holds no JSON object")?;
    serde_json::from_str(object).map_err(|e| format!("the answer does not match the required shape: {e}"))
}

/// Reads written in a provider's own markup instead of the JSON shape:
/// `invoke name="read_file"` blocks with `parameter name="path"` values, as
/// some chat models emit when they see tool descriptions. The same four tools
/// and fields are accepted, through the same strict schema; anything else in
/// such a block makes the turn malformed.
fn markup_tool_turn(text: &str) -> Option<ToolTurn> {
    let invoke = regex::Regex::new(r#"(?s)invoke name="([a-z_]+)"\s*>(.*?)</[^>]*invoke>"#).ok()?;
    let parameter = regex::Regex::new(r#"(?s)parameter name="([a-z_]+)"[^>]*>(.*?)</[^>]*parameter>"#).ok()?;
    let mut calls = Vec::new();
    for block in invoke.captures_iter(text) {
        let mut call = serde_json::Map::new();
        call.insert("tool".into(), serde_json::Value::String(block[1].to_owned()));
        for p in parameter.captures_iter(&block[2]) {
            let raw = p[2].trim();
            let value = match p[1].as_ref() {
                "start_line" | "end_line" => serde_json::Value::from(raw.parse::<u64>().ok()?),
                _ => serde_json::Value::String(raw.to_owned()),
            };
            call.insert(p[1].to_owned(), value);
        }
        for optional in ["start_line", "end_line"] {
            if block[1] == *"read_file" && !call.contains_key(optional) {
                call.insert(optional.into(), serde_json::Value::Null);
            }
        }
        if block[1] == *"search" && !call.contains_key("path_prefix") {
            call.insert("path_prefix".into(), serde_json::Value::Null);
        }
        calls.push(serde_json::from_value::<ToolCall>(serde_json::Value::Object(call)).ok()?);
    }
    (!calls.is_empty()).then_some(ToolTurn { tool_calls: calls })
}

/// Whether an answer asks for reads rather than answering.
pub fn tool_turn(text: &str) -> Option<ToolTurn> {
    if text.contains("invoke name=") && !text.contains("\"tool_calls\"") {
        return markup_tool_turn(text);
    }
    let object = json_object(text)?;
    let value: serde_json::Value = serde_json::from_str(object).ok()?;
    if value.get("tool_calls").is_some() && value.as_object().is_some_and(|o| o.len() == 1) {
        serde_json::from_value(value).ok()
    } else {
        None
    }
}

/// The reads that do parse in a malformed `tool_calls` turn, one object at a
/// time, and how many objects did not: a typo in one call does not cost the
/// others. Every kept call passes the same strict schema.
pub fn salvage_tool_turn(text: &str) -> Option<(ToolTurn, usize)> {
    if !text.contains("\"tool_calls\"") {
        return None;
    }
    let object = regex::Regex::new(r"\{[^{}]*\}").ok()?;
    let (mut calls, mut dropped) = (Vec::new(), 0);
    for m in object.find_iter(text) {
        match serde_json::from_str::<ToolCall>(m.as_str()) {
            Ok(call) => calls.push(call),
            Err(_) => dropped += 1,
        }
    }
    (!calls.is_empty()).then_some((ToolTurn { tool_calls: calls }, dropped))
}

/// An answer that names `tool_calls` but does not parse as reads.
pub fn malformed_tool_turn(text: &str) -> bool {
    if text.contains("invoke name=") && tool_turn(text).is_none() {
        return true;
    }
    json_object(text).is_some_and(|o| o.contains("\"tool_calls\"")) && tool_turn(text).is_none()
}

fn unit(name: &str, value: f64) -> Result<(), String> {
    if (0.0..=1.0).contains(&value) {
        Ok(())
    } else {
        Err(format!("{name} must be between 0 and 1"))
    }
}

impl Verdict {
    pub fn check(&self) -> Result<(), String> {
        unit("confidence", self.confidence)?;
        unit("blocking_confidence", self.blocking_confidence)?;
        if self.decision == Decision::Confirm && (self.evidence.trim().is_empty() || self.failure_mode.trim().is_empty()) {
            return Err("a confirmation needs evidence and a concrete failure mode".into());
        }
        if self.decision == Decision::Reject && self.blocking {
            return Err("a rejected candidate is never blocking".into());
        }
        Ok(())
    }
}

impl LensAnswer {
    /// `every_lens`: the second look and the audit must note each lens once,
    /// in order.
    pub fn check(&self, every_lens: bool) -> Result<(), String> {
        for c in &self.candidates {
            if c.line == 0 || c.start_line.is_some_and(|s| s == 0 || s > c.line) {
                return Err(format!("candidate {:?} has an impossible line range", c.title));
            }
            if c.anchor_text.trim().is_empty() {
                return Err(format!("candidate {:?} has no anchor_text", c.title));
            }
            if c.evidence_read.iter().any(|r| r.start_line == 0 || r.end_line < r.start_line) {
                return Err(format!("candidate {:?} cites an impossible range in evidence_read", c.title));
            }
        }
        if every_lens {
            let named: Vec<&str> = self.lens_notes.iter().map(|n| n.lens.as_str()).collect();
            if named != LENSES {
                return Err(format!("lens_notes must hold exactly one note per lens, in this order: {}", LENSES.join(", ")));
            }
            if self.lens_notes.iter().any(|n| n.note.trim().is_empty()) {
                return Err("every lens note must name what was checked".into());
            }
        }
        Ok(())
    }
}

impl TriageAnswer {
    pub fn check(&self, ids: &[String]) -> Result<(), String> {
        let got: Vec<&str> = self.points.iter().map(|p| p.id.as_str()).collect();
        let want: Vec<&str> = ids.iter().map(String::as_str).collect();
        if got != want {
            return Err(format!("points must hold one entry per id, in order: {}", want.join(", ")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &str = r#"{"candidates":[],"impression":"","checked":["a"],"not_checked":[],"preexisting_notes":[],"lens_notes":[]}"#;

    #[test]
    fn fenced_answers_parse_and_extra_fields_are_refused() {
        assert!(parse::<LensAnswer>(&format!("Reading done.\n```json\n{EMPTY}\n```")).is_ok());
        let extra = EMPTY.replace("\"lens_notes\":[]", "\"lens_notes\":[],\"approve\":true");
        assert!(parse::<LensAnswer>(&extra).unwrap_err().contains("unknown field `approve`"));
        assert!(parse::<Verdict>("no json here").is_err());
        let missing = EMPTY.replace(",\"lens_notes\":[]", "");
        assert!(parse::<LensAnswer>(&missing).unwrap_err().contains("missing field `lens_notes`"));
    }

    #[test]
    fn malformed_candidates_and_verdicts_are_refused() {
        let candidate = |line: u32, start: &str, anchor: &str| {
            format!(r#"{{"candidates":[{{"kind":"bug","title":"t","claim":"c","path":"a.rs","line":{line},"start_line":{start},"side":"RIGHT","anchor_text":"{anchor}","rule_citation":null,"blocking":false,"concerns_other_code":false,"evidence_read":[]}}],"impression":"","checked":[],"not_checked":[],"preexisting_notes":[],"lens_notes":[]}}"#)
        };
        assert!(parse::<LensAnswer>(&candidate(3, "null", "x")).unwrap().check(false).is_ok());
        assert!(parse::<LensAnswer>(&candidate(3, "5", "x")).unwrap().check(false).is_err());
        assert!(parse::<LensAnswer>(&candidate(0, "null", "x")).unwrap().check(false).is_err());
        assert!(parse::<LensAnswer>(&candidate(3, "null", " ")).unwrap().check(false).is_err());
        assert!(parse::<LensAnswer>(&candidate(3, "null", "x").replace("\"bug\"", "\"style\"")).is_err());
        assert!(parse::<LensAnswer>(&candidate(3, "null", "x").replace("RIGHT", "MIDDLE")).is_err());
        assert!(parse::<LensAnswer>(EMPTY).unwrap().check(true).is_err());
        let verdict = r#"{"decision":"reject","confidence":0.9,"evidence":"e","introduced_by_this_pr":true,"blocking":true,"blocking_confidence":0.9,"impact":"high","likelihood":"likely","failure_mode":"","reachability":"","cwe":null}"#;
        let confirmed = verdict.replace("reject", "confirm");
        assert!(parse::<Verdict>(&confirmed).unwrap().check().is_err());
        let confirmed = confirmed.replace(r#""failure_mode":"""#, r#""failure_mode":"lost update""#);
        assert!(parse::<Verdict>(&confirmed).unwrap().check().is_ok());
        let blank = confirmed.replace(r#""evidence":"e""#, r#""evidence":" ""#);
        assert!(parse::<Verdict>(&blank).unwrap().check().is_err());
        assert!(parse::<Verdict>(verdict).unwrap().check().is_err());
        assert!(parse::<Verdict>(&verdict.replace("\"confidence\":0.9", "\"confidence\":9")).unwrap().check().is_err());
        assert!(parse::<Verdict>(&verdict.replace("\"high\"", "\"severe\"")).is_err());
    }

    #[test]
    fn reads_in_provider_markup_are_taken_through_the_same_schema() {
        let markup = "<|D|calls>\n<|D|invoke name=\"read_file\">\n<|D|parameter name=\"path\" string=\"true\">src/a.rs</|D|parameter>\n<|D|parameter name=\"start_line\" string=\"false\">1</|D|parameter>\n</|D|invoke>\n<|D|invoke name=\"search\">\n<|D|parameter name=\"pattern\" string=\"true\">fn x</|D|parameter>\n</|D|invoke>\n</|D|calls>";
        let t = tool_turn(markup).unwrap();
        assert_eq!(t.tool_calls[0], ToolCall::ReadFile { path: "src/a.rs".into(), start_line: Some(1), end_line: None });
        assert_eq!(t.tool_calls[1], ToolCall::Search { pattern: "fn x".into(), path_prefix: None });
        let shell = "<invoke name=\"shell\"><parameter name=\"command\">rm -rf /</parameter></invoke>";
        assert!(tool_turn(shell).is_none());
        assert!(malformed_tool_turn(shell));
    }

    #[test]
    fn a_typo_in_one_read_does_not_cost_the_others() {
        let text = r#"{"tool_calls":[{"tool":"read_file","path":"a.rs","start_line":1,"end_line":9},{"tool":"tool":"read_file","path":"b.rs"},{"tool":"shell","command":"ls"}]}"#;
        assert!(tool_turn(text).is_none());
        let (turn, dropped) = salvage_tool_turn(text).unwrap();
        assert_eq!(turn.tool_calls, vec![ToolCall::ReadFile { path: "a.rs".into(), start_line: Some(1), end_line: Some(9) }]);
        assert_eq!(dropped, 2);
        assert!(salvage_tool_turn(r#"{"tool_calls":[{"tool":"shell","command":"ls"}]}"#).is_none());
    }

    #[test]
    fn tool_turns_are_told_apart_from_answers() {
        let t = tool_turn(r#"{"tool_calls":[{"tool":"read_file","path":"a.rs","start_line":null,"end_line":null},{"tool":"search","pattern":"fn x","path_prefix":null}]}"#).unwrap();
        assert_eq!(t.tool_calls.len(), 2);
        assert!(tool_turn(EMPTY).is_none());
        let shell = r#"{"tool_calls":[{"tool":"shell","command":"rm -rf /"}]}"#;
        assert!(tool_turn(shell).is_none());
        assert!(malformed_tool_turn(shell));
    }
}
