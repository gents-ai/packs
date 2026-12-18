//! One reading conversation inside one plugin call: the stage asks for reads
//! or answers; the program carries the reads out (tools.rs), checks the
//! answer against its schema, sends back an answer given before the changed
//! files were opened, and stops at the turn, read and time budgets. Every
//! bound is the program's; an answer cannot extend one.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::answers;
use crate::tools::{self, Pending, Workspace};
use crate::wire;

const MAX_TOKENS: u64 = 16_000;
const MAX_CORRECTIONS: u32 = 2;
const MAX_MODEL_ERRORS: u32 = 1;
/// The transcript the prompt carries; older read results are elided first.
/// The whole prompt is kept near 40k tokens: past that a reasoning model can spend its output
/// budget thinking and return no text. The transcript gets what the stage's fixed part leaves.
const MAX_PROMPT: usize = 140_000;
const MIN_TRANSCRIPT: usize = 24_000;
/// After this long the reader is asked to answer with what it has read, so
/// the call ends well inside its wall clock.
const READING_MS: u64 = 600_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub turns: u32,
    pub model_calls: u32,
    pub tool_calls: u32,
    pub prompt_bytes: u64,
    pub answer_bytes: u64,
    pub nudges: u32,
    pub corrections: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Turn {
    answer: String,
    results: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Ask,
    Reads,
    Fetches,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conv {
    pub head: String,
    pub shape: String,
    pub max_turns: u32,
    pub max_tool_calls: u32,
    pub tool_max_bytes: usize,
    /// Files the reader must open before its answer is taken.
    pub required: Vec<String>,
    pub max_nudges: u32,
    pub started_ms: u64,
    pub ws: Workspace,
    pub usage: Usage,
    transcript: Vec<Turn>,
    phase: Phase,
    pending: Vec<Pending>,
    fetching: Vec<(String, String)>,
    note: Option<String>,
    last_answer: String,
    model_errors: u32,
}

pub enum Step {
    /// A host round to request; the caller adds its state.
    Round(Value),
    /// The accepted final answer.
    Answer(String),
    Failed(String),
}

impl Conv {
    pub fn new(head: String, shape: String, ws: Workspace, now_ms: u64) -> Self {
        Self {
            head,
            shape,
            max_turns: 8,
            max_tool_calls: 0,
            tool_max_bytes: 40_000,
            required: Vec::new(),
            max_nudges: 0,
            started_ms: now_ms,
            ws,
            usage: Usage::default(),
            transcript: Vec::new(),
            phase: Phase::Ask,
            pending: Vec::new(),
            fetching: Vec::new(),
            note: None,
            last_answer: String::new(),
            model_errors: 0,
        }
    }

    fn reads_left(&self) -> u32 {
        self.max_tool_calls.saturating_sub(self.usage.tool_calls)
    }

    fn must_answer(&self, now_ms: u64) -> bool {
        self.usage.turns + 1 >= self.max_turns || self.reads_left() == 0 || now_ms.saturating_sub(self.started_ms) > READING_MS
    }

    fn transcript_room(&self) -> usize {
        MAX_PROMPT.saturating_sub(self.head.len()).max(MIN_TRANSCRIPT)
    }

    fn transcript_text(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut size = 0;
        for (i, turn) in self.transcript.iter().enumerate().rev() {
            let answer = wire::clip(&turn.answer, 6_000);
            let room = self.transcript_room();
            let results = if size + turn.results.len() > room {
                "(read results of this turn elided to fit; read again if still needed)".to_owned()
            } else {
                turn.results.clone()
            };
            size += answer.len() + results.len();
            parts.push(format!("## Turn {}\nYour reply:\n{answer}\n\nRead results:\n{}", i + 1, crate::prompts::untrusted("tool-output", &results)));
        }
        parts.reverse();
        parts.join("\n\n")
    }

    fn prompt(&self, now_ms: u64) -> String {
        let mut out = self.head.clone();
        if !self.transcript.is_empty() {
            out.push_str("\n\n# Your reading so far\n\n");
            out.push_str(&self.transcript_text());
        }
        out.push_str("\n\n# How to reply\n\n");
        if self.must_answer(now_ms) {
            out.push_str("The reading budget is spent. Reply now with the final answer object, from what you have read; no more reads.\n");
        } else {
            out.push_str(&format!(
                "Reply with exactly one JSON object and nothing else. To read, reply {{\"tool_calls\": [...]}} with up to {} calls, each one of: \
                 {{\"tool\":\"read_file\",\"path\":\"...\",\"start_line\":null,\"end_line\":null}}, {{\"tool\":\"search\",\"pattern\":\"<regex>\",\"path_prefix\":null}}, \
                 {{\"tool\":\"list_dir\",\"path\":\"...\"}}, {{\"tool\":\"diff_for\",\"path\":\"...\"}}. Ask for many reads in one turn. \
                 Turn {} of {}; {} reads left. When you are done reading, reply with the final answer object.\n",
                tools::MAX_CALLS_PER_TURN,
                self.usage.turns + 1,
                self.max_turns,
                self.reads_left()
            ));
        }
        out.push_str(&format!("\nThe final answer object has this shape (every field required, no others):\n{}\n", self.shape));
        if let Some(note) = &self.note {
            out.push_str(&format!("\n# Note from the program\n\n{note}\n"));
        }
        out
    }

    fn ask(&mut self, now_ms: u64) -> Step {
        if self.usage.turns >= self.max_turns + MAX_CORRECTIONS {
            return Step::Failed(format!("no acceptable answer within {} turns", self.max_turns));
        }
        let prompt = self.prompt(now_ms);
        self.usage.turns += 1;
        self.usage.model_calls += 1;
        self.usage.prompt_bytes += prompt.len() as u64;
        self.phase = Phase::Ask;
        Step::Round(json!({ "model_calls": { "requests": [wire::model_request("ask", prompt, MAX_TOKENS)] } }))
    }

    pub fn start(&mut self, now_ms: u64) -> Step {
        self.ask(now_ms)
    }

    /// The next step after a host round answered. `validate` checks a final
    /// answer against the stage's schema and rules.
    pub fn step(&mut self, input: &Value, token: &str, now_ms: u64, validate: &dyn Fn(&str, &Workspace) -> Result<(), String>) -> Step {
        match self.phase {
            Phase::Ask => self.answered(input, token, now_ms, validate),
            Phase::Reads => {
                let mut pending = std::mem::take(&mut self.pending);
                let (requests, names) = tools::second_phase(&mut self.ws, &mut pending, input, token);
                self.pending = pending;
                if requests.is_empty() {
                    self.finish_reads(input, now_ms)
                } else {
                    self.fetching = names;
                    self.phase = Phase::Fetches;
                    Step::Round(json!({ "http_calls": { "requests": requests } }))
                }
            }
            Phase::Fetches => self.finish_reads(input, now_ms),
        }
    }

    fn finish_reads(&mut self, input: &Value, now_ms: u64) -> Step {
        let pending = std::mem::take(&mut self.pending);
        let fetching = std::mem::take(&mut self.fetching);
        let opened = self.ws.opened.len();
        let reads = self.ws.reads.len();
        let results = tools::results(&mut self.ws, pending, &fetching, input, self.tool_max_bytes);
        if results.len() > self.transcript_room() {
            // Even the first prompt after this turn will omit its results.
            self.ws.opened.truncate(opened);
            self.ws.reads.truncate(reads);
        }
        self.transcript.push(Turn { answer: std::mem::take(&mut self.last_answer), results });
        self.ask(now_ms)
    }

    fn answered(&mut self, input: &Value, token: &str, now_ms: u64, validate: &dyn Fn(&str, &Workspace) -> Result<(), String>) -> Step {
        let text = match wire::model_text(input, "ask") {
            Ok(text) => text,
            Err(error) if error == wire::EMPTY_ANSWER || error == "no answer" => {
                return Step::Failed(format!("the inference call failed: {}", wire::EMPTY_ANSWER));
            }
            Err(error) => {
                self.model_errors += 1;
                if self.model_errors > MAX_MODEL_ERRORS {
                    return Step::Failed(format!("the inference call failed: {error}"));
                }
                self.usage.turns = self.usage.turns.saturating_sub(1);
                return self.ask(now_ms);
            }
        };
        self.usage.answer_bytes += text.len() as u64;
        self.note = None;
        let mut dropped = 0;
        let turn = answers::tool_turn(&text).or_else(|| {
            let (turn, lost) = answers::salvage_tool_turn(&text)?;
            dropped = lost;
            Some(turn)
        });
        if let Some(turn) = turn {
            if self.must_answer(now_ms) || turn.tool_calls.is_empty() {
                self.transcript.push(Turn { answer: text, results: "(no reads: the budget is spent)".into() });
                self.note = Some("Reads are no longer available. Reply with the final answer object now.".into());
                return self.ask(now_ms);
            }
            let allowed = (self.reads_left() as usize).min(tools::MAX_CALLS_PER_TURN);
            let calls: Vec<_> = turn.tool_calls.into_iter().take(allowed).collect();
            self.usage.tool_calls += calls.len() as u32;
            if dropped > 0 {
                self.note = Some(format!("{dropped} of the reads you asked for could not be parsed and were skipped: each call needs exactly the fields shown."));
            }
            let (pending, requests) = tools::first_phase(&mut self.ws, calls, token);
            self.pending = pending;
            self.last_answer = text;
            self.phase = Phase::Reads;
            if requests.is_empty() {
                return self.step(input, token, now_ms, validate);
            }
            return Step::Round(json!({ "http_calls": { "requests": requests } }));
        }
        let checked = if answers::malformed_tool_turn(&text) {
            Err("the reads could not be parsed: each call needs exactly the fields shown, and the tool must be one of read_file, search, list_dir or diff_for".to_owned())
        } else {
            validate(&text, &self.ws)
        };
        if let Err(problem) = checked {
            self.usage.corrections += 1;
            if self.usage.corrections > MAX_CORRECTIONS {
                return Step::Failed(format!("the answer was refused: {problem}"));
            }
            self.transcript.push(Turn { answer: text, results: "(refused, see the note)".into() });
            self.note = Some(format!("Your last reply was refused: {problem}. Reply again with a corrected object."));
            return self.ask(now_ms);
        }
        let missing: Vec<&String> = self.required.iter().filter(|p| !self.ws.opened.contains(p)).collect();
        if !missing.is_empty() && self.usage.nudges < self.max_nudges && !self.must_answer(now_ms) {
            self.usage.nudges += 1;
            let list = missing.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ");
            self.transcript.push(Turn { answer: text, results: "(sent back: reading incomplete)".into() });
            self.note = Some(format!("The answer came before the reading was done. These changed files were never opened with read_file: {list}. Open them, follow what they touch, then answer again."));
            return self.ask(now_ms);
        }
        Step::Answer(text)
    }

    /// Required files the reader never opened.
    pub fn unread(&self) -> Vec<String> {
        self.required.iter().filter(|p| !self.ws.opened.contains(p)).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn conv() -> Conv {
        let mut c = Conv::new("HEAD".into(), "{shape}".into(), Workspace::new("o/r", "h", BTreeMap::new()), 0);
        c.max_turns = 4;
        c.max_tool_calls = 5;
        c.max_nudges = 1;
        c.required = vec!["a.rs".into()];
        c
    }

    fn model(text: &str) -> Value {
        json!({ "model_results": { "ask": { "text": text } } })
    }

    fn ok(_: &str, _: &Workspace) -> Result<(), String> {
        Ok(())
    }

    #[test]
    fn reads_are_carried_out_and_an_early_answer_is_sent_back() {
        let mut c = conv();
        assert!(matches!(c.start(0), Step::Round(_)));
        // An answer before a.rs was opened is sent back once.
        let Step::Round(round) = c.step(&model("{\"done\":true}"), "tok", 0, &ok) else { panic!() };
        let prompt = round["model_calls"]["requests"][0]["prompt"].as_str().unwrap();
        assert!(prompt.contains("never opened with read_file: `a.rs`"));
        // A read of a.rs goes to GitHub at the head.
        let Step::Round(round) = c.step(&model(r#"{"tool_calls":[{"tool":"read_file","path":"a.rs","start_line":null,"end_line":null}]}"#), "tok", 0, &ok) else { panic!() };
        assert!(round["http_calls"]["requests"][0]["url"].as_str().unwrap().ends_with("contents/a.rs?ref=h"));
        let answer = json!({ "http_results": { "t0": { "status": 200, "headers": {}, "body": "fn a() {}\n" } } });
        let Step::Round(round) = c.step(&answer, "tok", 0, &ok) else { panic!() };
        let prompt = round["model_calls"]["requests"][0]["prompt"].as_str().unwrap();
        assert!(prompt.contains("1  fn a() {}") && prompt.contains("<untrusted"));
        assert!(matches!(c.step(&model("{\"done\":true}"), "tok", 0, &ok), Step::Answer(_)));
        assert_eq!(c.usage.tool_calls, 1);
        assert!(c.unread().is_empty());
    }

    #[test]
    fn refused_answers_are_corrected_a_bounded_number_of_times() {
        let mut c = conv();
        c.required.clear();
        c.start(0);
        let bad = |_: &str, _: &Workspace| -> Result<(), String> { Err("missing field".into()) };
        for _ in 0..2 {
            let Step::Round(round) = c.step(&model("{}"), "tok", 0, &bad) else { panic!() };
            assert!(round["model_calls"]["requests"][0]["prompt"].as_str().unwrap().contains("refused: missing field"));
        }
        assert!(matches!(c.step(&model("{}"), "tok", 0, &bad), Step::Failed(_)));
    }

    #[test]
    fn output_elided_before_delivery_does_not_count_as_read() {
        let mut c = conv();
        c.head = "x".repeat(MAX_PROMPT);
        c.ws.keep("a.rs", Some("0123456789\n".repeat(2000)));
        c.start(0);
        let call = r#"{"tool_calls":[{"tool":"read_file","path":"a.rs","start_line":null,"end_line":null}]}"#;
        let Step::Round(round) = c.step(&model(call), "tok", 0, &ok) else { panic!() };
        assert!(round["model_calls"]["requests"][0]["prompt"].as_str().unwrap().contains("elided"));
        assert!(c.ws.reads.is_empty());
        assert_eq!(c.unread(), ["a.rs"]);
    }

    #[test]
    fn budgets_end_the_reading() {
        let mut c = conv();
        c.required.clear();
        c.max_tool_calls = 0;
        c.start(0);
        let Step::Round(round) = c.step(&model(r#"{"tool_calls":[{"tool":"list_dir","path":""}]}"#), "tok", 0, &ok) else { panic!() };
        assert!(round["model_calls"]["requests"][0]["prompt"].as_str().unwrap().contains("Reads are no longer available"));
        let mut slow = conv();
        slow.start(0);
        let Step::Round(round) = slow.step(&model(r#"{"tool_calls":[]}"#), "tok", READING_MS + 1, &ok) else { panic!() };
        assert!(round["model_calls"]["requests"][0]["prompt"].as_str().unwrap().contains("reading budget is spent"));
    }

    #[test]
    fn an_empty_answer_ends_the_stage_without_resending_the_prompt() {
        for empty in [model(""), model("  \n"), json!({ "model_results": { "ask": { "error": "no answer" } } })] {
            let mut c = conv();
            c.start(0);
            let Step::Failed(why) = c.step(&empty, "tok", 0, &ok) else { panic!("an empty answer was resent") };
            assert!(why.contains("reasoning effort low or medium"));
            assert_eq!(c.usage.model_calls, 1);
        }
    }

    #[test]
    fn a_failed_call_is_tried_once_more() {
        let mut c = conv();
        c.start(0);
        let failed = json!({ "model_results": { "ask": { "error": "timed out" } } });
        assert!(matches!(c.step(&failed, "tok", 0, &ok), Step::Round(_)));
        assert!(matches!(c.step(&failed, "tok", 0, &ok), Step::Failed(_)));
        assert_eq!(c.usage.model_calls, 2);
    }

    #[test]
    fn the_prompt_stays_within_its_limit_as_reads_pile_up() {
        let mut c = conv();
        c.required.clear();
        c.start(0);
        for _ in 0..12 {
            c.transcript.push(Turn { answer: "{}".into(), results: "x".repeat(30_000) });
        }
        let prompt = c.prompt(0);
        assert!(prompt.len() < MAX_PROMPT + 40_000, "prompt grew to {}", prompt.len());
        assert!(prompt.contains("elided to fit"));
    }
}
