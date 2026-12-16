//! The shapes a model answer must have. An answer that does not parse into
//! these exactly is refused and asked for once more; it is never repaired
//! into something the program then trusts.
use serde::{de::DeserializeOwned, Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Bug,
    FailurePath,
    Security,
    Concurrency,
    HouseRule,
    Test,
    Simplicity,
    Nit,
    Question,
}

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
    pub evidence_read: Vec<Range>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LensAnswer {
    pub candidates: Vec<Candidate>,
    pub impression: String,
    pub checked: Vec<String>,
    pub not_checked: Vec<String>,
    pub preexisting_notes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Confirm,
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Impact {
    Critical,
    High,
    Medium,
    Low,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
pub struct Written {
    pub index: usize,
    pub title: String,
    pub point: String,
    pub evidence: Option<String>,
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

/// The one JSON object in an answer, which may sit inside a code fence.
fn json_object(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    (end > start).then(|| &text[start..=end])
}

pub fn parse<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    let object = json_object(text).ok_or("the answer holds no JSON object")?;
    serde_json::from_str(object).map_err(|e| format!("the answer does not match the required shape: {e}"))
}

impl Verdict {
    pub fn check(&self) -> Result<(), String> {
        for (name, value) in [("confidence", self.confidence), ("blocking_confidence", self.blocking_confidence)] {
            if !(0.0..=1.0).contains(&value) {
                return Err(format!("{name} must be between 0 and 1"));
            }
        }
        Ok(())
    }
}

impl LensAnswer {
    pub fn check(&self) -> Result<(), String> {
        for c in &self.candidates {
            if c.line == 0 || c.start_line.is_some_and(|s| s == 0 || s > c.line) {
                return Err(format!("candidate {:?} has an impossible line range", c.title));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fenced_answers_parse_and_extra_fields_are_refused() {
        let ok = "```json\n{\"candidates\":[],\"impression\":\"\",\"checked\":[\"a\"],\"not_checked\":[],\"preexisting_notes\":[]}\n```";
        assert!(parse::<LensAnswer>(ok).is_ok());
        let extra = "{\"candidates\":[],\"impression\":\"\",\"checked\":[],\"not_checked\":[],\"preexisting_notes\":[],\"approve\":true}";
        assert!(parse::<LensAnswer>(extra).is_err());
        assert!(parse::<Verdict>("no json here").is_err());
    }
}
