//! What becomes of a verified candidate. The verifier grades; the program,
//! not any answer, turns the grade into placement: a blocker needs both the
//! finder and the verifier to say so, high confidence, high impact and a
//! likely failure; an unlikely one goes to the body, never inline.
use serde::{Deserialize, Serialize};

use crate::answers::{Candidate, Decision, Impact, Kind, Likelihood, Verdict};

/// A security blocker needs a shown path from untrusted input at least this long.
const MIN_REACHABILITY: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// Confirmed, introduced, likely enough: an inline comment.
    Inline,
    /// Confirmed but unlikely to bite: listed in the body as also noticed.
    Observation,
    /// True but older than this pull request: a pre-existing note.
    Preexisting,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Judgement {
    pub placement: Placement,
    pub blocking: bool,
    pub confidence: f64,
    pub impact: Impact,
    pub likelihood: Likelihood,
    pub why: String,
}

#[derive(Clone, Copy, Debug)]
pub struct Thresholds {
    pub min_confidence: f64,
    pub min_blocking_confidence: f64,
}

/// The more conservative of two grades, axis by axis.
pub fn conservative(a: (Impact, Likelihood), b: Option<(Impact, Likelihood)>) -> (Impact, Likelihood) {
    match b {
        None => a,
        Some(b) => (a.0.max(b.0), a.1.max(b.1)),
    }
}

pub fn grade_allows_blocking(impact: Impact, likelihood: Likelihood) -> bool {
    matches!(impact, Impact::Critical | Impact::High) && matches!(likelihood, Likelihood::Certain | Likelihood::Likely)
}

/// `second`: the escalation verifier's verdict, when that stage ran.
pub fn judge(candidate: &Candidate, first: &Verdict, second: Option<&Verdict>, t: Thresholds) -> Judgement {
    let grade = conservative((first.impact, first.likelihood), second.map(|v| (v.impact, v.likelihood)));
    let mut j = Judgement { placement: Placement::Rejected, blocking: false, confidence: first.confidence, impact: grade.0, likelihood: grade.1, why: String::new() };
    if first.decision != Decision::Confirm || first.confidence < t.min_confidence {
        j.why = format!("not confirmed (confidence {:.2})", first.confidence);
        return j;
    }
    if !first.introduced_by_this_pr {
        j.placement = Placement::Preexisting;
        j.why = "true, but not introduced by this pull request".into();
        return j;
    }
    if let Some(second) = second {
        let agrees = second.decision == Decision::Confirm && second.confidence >= t.min_confidence && second.introduced_by_this_pr;
        if !agrees {
            j.why = "not confirmed by the second verification".into();
            return j;
        }
        j.confidence = first.confidence.min(second.confidence);
    }
    let verifier_blocks = |v: &Verdict| {
        v.blocking
            && v.blocking_confidence >= t.min_blocking_confidence
            && (candidate.kind != Kind::Security || v.reachability.trim().len() >= MIN_REACHABILITY)
    };
    j.blocking = candidate.blocking
        && verifier_blocks(first)
        && second.is_none_or(verifier_blocks)
        && grade_allows_blocking(grade.0, grade.1)
        && !candidate.kind.never_blocks();
    if grade.1 == Likelihood::Unlikely {
        j.placement = Placement::Observation;
        j.blocking = false;
        j.why = "confirmed but unlikely; listed in the body".into();
        return j;
    }
    j.placement = Placement::Inline;
    j.why = if j.blocking { "confirmed blocker".into() } else { "confirmed".into() };
    j
}

/// Most important first: blockers, then impact, then likelihood, then confidence.
pub fn rank(a: &Judgement, b: &Judgement) -> std::cmp::Ordering {
    b.blocking
        .cmp(&a.blocking)
        .then(a.impact.cmp(&b.impact))
        .then(a.likelihood.cmp(&b.likelihood))
        .then(b.confidence.partial_cmp(&a.confidence).unwrap_or(std::cmp::Ordering::Equal))
}

fn fnv(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn normalise(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// A line-number-free identity of a point: its file, its kind and the code
/// it quotes (or its title when it quotes none). The same point raised again
/// after a push, or by another pass, has the same fingerprint.
pub fn fingerprint(path: &str, kind: Kind, anchor_text: &str, title: &str) -> String {
    let snippet = normalise(anchor_text);
    let basis = if snippet.len() >= 8 { snippet } else { normalise(title) };
    fnv(&format!("{path}\n{kind:?}\n{basis}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::answers::Side;

    fn candidate(kind: Kind, blocking: bool) -> Candidate {
        Candidate {
            kind,
            title: "t".into(),
            claim: "c".into(),
            path: "a.rs".into(),
            line: 3,
            start_line: None,
            side: Side::Right,
            anchor_text: "let x = 1;".into(),
            rule_citation: None,
            blocking,
            concerns_other_code: false,
            evidence_read: vec![],
        }
    }

    fn verdict(confidence: f64, blocking: bool, impact: Impact, likelihood: Likelihood) -> Verdict {
        Verdict {
            decision: Decision::Confirm,
            confidence,
            evidence: "e".into(),
            introduced_by_this_pr: true,
            blocking,
            blocking_confidence: if blocking { 0.95 } else { 0.0 },
            impact,
            likelihood,
            failure_mode: "f".into(),
            reachability: String::new(),
            cwe: None,
        }
    }

    const T: Thresholds = Thresholds { min_confidence: 0.7, min_blocking_confidence: 0.9 };

    #[test]
    fn grading_rules() {
        let bug = candidate(Kind::Bug, true);
        let strong = verdict(0.9, true, Impact::High, Likelihood::Likely);
        let j = judge(&bug, &strong, None, T);
        assert_eq!((j.placement, j.blocking), (Placement::Inline, true));
        // The finder alone cannot make a blocker; neither can the verifier alone.
        assert!(!judge(&candidate(Kind::Bug, false), &strong, None, T).blocking);
        assert!(!judge(&bug, &verdict(0.9, false, Impact::High, Likelihood::Likely), None, T).blocking);
        // Medium impact or a merely possible failure is never a blocker.
        assert!(!judge(&bug, &verdict(0.9, true, Impact::Medium, Likelihood::Likely), None, T).blocking);
        assert!(!judge(&bug, &verdict(0.9, true, Impact::High, Likelihood::Possible), None, T).blocking);
        // Unlikely goes to the body.
        let j = judge(&bug, &verdict(0.9, true, Impact::Critical, Likelihood::Unlikely), None, T);
        assert_eq!((j.placement, j.blocking), (Placement::Observation, false));
        // Low confidence and pre-existing.
        assert_eq!(judge(&bug, &verdict(0.6, true, Impact::High, Likelihood::Likely), None, T).placement, Placement::Rejected);
        let mut old = strong.clone();
        old.introduced_by_this_pr = false;
        assert_eq!(judge(&bug, &old, None, T).placement, Placement::Preexisting);
        // Tests, nits and questions never block.
        assert!(!judge(&candidate(Kind::Test, true), &strong, None, T).blocking);
        // Security needs a shown path.
        assert!(!judge(&candidate(Kind::Security, true), &strong, None, T).blocking);
        let mut reached = strong.clone();
        reached.reachability = "a request body enters at api.rs:10 and reaches parse() at lib.rs:40 unchecked".into();
        let security = candidate(Kind::Security, true);
        assert!(judge(&security, &reached, Some(&reached), T).blocking);
        assert!(!judge(&security, &reached, Some(&strong), T).blocking);
        assert!(!judge(&security, &strong, Some(&reached), T).blocking);
    }

    #[test]
    fn the_second_verification_can_only_lower() {
        let bug = candidate(Kind::Bug, true);
        let strong = verdict(0.9, true, Impact::High, Likelihood::Likely);
        let mut no = strong.clone();
        no.decision = Decision::Reject;
        no.blocking = false;
        assert_eq!(judge(&bug, &strong, Some(&no), T).placement, Placement::Rejected);
        let weaker = verdict(0.8, true, Impact::High, Likelihood::Unlikely);
        let j = judge(&bug, &strong, Some(&weaker), T);
        assert_eq!((j.placement, j.confidence), (Placement::Observation, 0.8));
        let not_blocking = verdict(0.95, false, Impact::High, Likelihood::Likely);
        assert!(!judge(&bug, &strong, Some(&not_blocking), T).blocking);
    }

    #[test]
    fn fingerprints_ignore_line_numbers_and_spacing() {
        let a = fingerprint("a.rs", Kind::Bug, "let  x = 1;", "One");
        assert_eq!(a, fingerprint("a.rs", Kind::Bug, "let x = 1;", "Two"));
        assert_ne!(a, fingerprint("b.rs", Kind::Bug, "let x = 1;", "One"));
        assert_eq!(fingerprint("a.rs", Kind::Nit, "x", "Same Title"), fingerprint("a.rs", Kind::Nit, "", "same  title"));
    }
}
