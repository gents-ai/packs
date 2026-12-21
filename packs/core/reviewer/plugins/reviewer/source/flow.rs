//! Which stage units a run needs, in which order, and what the program makes
//! of their answers. Everything here is a pure function of the plan, the
//! passes written so far and the settings, so any unit that finishes can
//! work out the next step, and the same commands come out of every one.
use serde::{Deserialize, Serialize};

use crate::anchor::{self, Status};
use crate::answers::{Candidate, Kind, Verdict};
use crate::config::Settings;
use crate::judge::{self, Judgement, Placement, Thresholds};
use crate::run::{Output, Pass, Plan};

pub const STAGES: &[&str] = &["triage", "find", "cross_check", "second_look", "audit", "verify", "escalate", "write", "suggest", "finish"];
/// Stages whose units read the slices with a lens.
pub const LENS_STAGES: &[&str] = &["find", "cross_check", "second_look", "audit"];

pub fn pass<'a>(passes: &'a [Pass], stage: &str, unit: &str) -> Option<&'a Pass> {
    passes.iter().find(|p| p.stage == stage && p.unit == unit)
}

fn lens_candidates<'a>(passes: &'a [Pass], stage: &str, slice: usize) -> Option<&'a [Candidate]> {
    match pass(passes, stage, &format!("s{slice}")).map(|p| &p.output) {
        Some(Output::Lens { answer, .. }) => Some(&answer.candidates),
        _ => None,
    }
}

fn slice_found_nothing(passes: &[Pass], slice: usize, stages: &[&str]) -> bool {
    stages.iter().all(|s| lens_candidates(passes, s, slice).is_none_or(|c| c.is_empty()))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gathered {
    pub candidate: Candidate,
    pub slice: usize,
    pub stage: String,
    pub anchor: Status,
    pub fingerprint: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GatherStats {
    pub raised: usize,
    pub duplicates: usize,
    pub suppressed: usize,
    pub ungrounded: usize,
    pub outside_slice: usize,
    pub over_limit: usize,
}

/// Every lens candidate, anchored, deduplicated, grounded and capped. A
/// candidate the owner dismissed or one already raised is suppressed; one
/// that claims an interaction with other code but cites none it opened is
/// dropped; anchors the diff does not hold move the point into the body.
pub fn gather(plan: &Plan, passes: &[Pass], settings: &Settings) -> (Vec<Gathered>, GatherStats) {
    let mut stats = GatherStats::default();
    let mut out: Vec<Gathered> = Vec::new();
    for (slice_index, slice) in plan.slices.iter().enumerate() {
        for stage in LENS_STAGES {
            let Some(Output::Lens { answer, opened, .. }) = pass(passes, stage, &format!("s{slice_index}")).map(|p| &p.output) else { continue };
            for raw in &answer.candidates {
                stats.raised += 1;
                if !slice.paths.contains(&raw.path) {
                    stats.outside_slice += 1;
                    continue;
                }
                let others: Vec<&String> = raw.evidence_read.iter().map(|r| &r.path).filter(|p| **p != raw.path).collect();
                if raw.concerns_other_code && !others.iter().any(|p| opened.contains(p)) {
                    stats.ungrounded += 1;
                    continue;
                }
                let hunks = plan.file(&raw.path).map(|f| f.hunks()).unwrap_or_default();
                let anchored = anchor::anchor(&hunks, raw.side, raw.line, raw.start_line, &raw.anchor_text);
                let mut candidate = raw.clone();
                candidate.line = anchored.line;
                candidate.start_line = anchored.start_line;
                let print = judge::fingerprint(&candidate.path, candidate.kind, &candidate.anchor_text, &candidate.title);
                if plan.dismissed.contains(&print) {
                    stats.suppressed += 1;
                    continue;
                }
                let near = |g: &Gathered| g.fingerprint == print || (g.candidate.path == candidate.path && g.candidate.line.abs_diff(candidate.line) <= 2 && g.candidate.kind == candidate.kind);
                if let Some(existing) = out.iter_mut().find(|g| near(g)) {
                    stats.duplicates += 1;
                    existing.candidate.blocking |= candidate.blocking;
                    continue;
                }
                out.push(Gathered { candidate, slice: slice_index, stage: (*stage).to_owned(), anchor: anchored.status, fingerprint: print });
            }
        }
    }
    out.sort_by_key(|g| (!g.candidate.blocking, g.anchor == Status::Unanchored, g.candidate.kind == Kind::Nit));
    let max = settings.usize("max_candidates");
    if out.len() > max {
        stats.over_limit = out.len() - max;
        out.truncate(max);
    }
    (out, stats)
}

fn verdict<'a>(passes: &'a [Pass], stage: &str, index: usize) -> Option<&'a Verdict> {
    match pass(passes, stage, &format!("c{index}")).map(|p| &p.output) {
        Some(Output::Verdict { verdict, .. }) => Some(verdict),
        _ => None,
    }
}

fn thresholds(settings: &Settings) -> Thresholds {
    Thresholds { min_confidence: settings.num("min_confidence"), min_blocking_confidence: settings.num("min_blocking_confidence") }
}

fn escalation_units(gathered: &[Gathered], passes: &[Pass], settings: &Settings) -> Vec<String> {
    if !settings.flag("confirm_findings") {
        return Vec::new();
    }
    let t = thresholds(settings);
    let mut confirmed: Vec<(usize, Judgement)> = gathered
        .iter()
        .enumerate()
        .filter_map(|(i, g)| verdict(passes, "verify", i).map(|v| (i, judge::judge(&g.candidate, v, None, t))))
        .filter(|(_, j)| matches!(j.placement, Placement::Inline | Placement::Observation))
        .collect();
    confirmed.sort_by(|a, b| judge::rank(&a.1, &b.1));
    confirmed.into_iter().take(settings.usize("max_escalations")).map(|(i, _)| format!("c{i}")).collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub index: usize,
    pub gathered: Gathered,
    pub verdict: Verdict,
    pub judgement: Judgement,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub inline: Vec<Finding>,
    pub also_noticed: Vec<Finding>,
    pub preexisting: Vec<String>,
    pub rejected: usize,
    pub unverified: Vec<String>,
    pub gather: GatherStats,
}

/// What the verified candidates become: inline points (blockers first), the
/// points also noticed, and what was turned away.
pub fn outcome(plan: &Plan, passes: &[Pass], settings: &Settings) -> Outcome {
    let (gathered, stats) = gather(plan, passes, settings);
    let t = thresholds(settings);
    let mut out = Outcome { gather: stats, ..Outcome::default() };
    let mut confirmed = Vec::new();
    let mut observations = Vec::new();
    for (index, g) in gathered.into_iter().enumerate() {
        let Some(first) = verdict(passes, "verify", index) else {
            out.unverified.push(format!("{} ({}:{})", g.candidate.title, g.candidate.path, g.candidate.line));
            continue;
        };
        let second = verdict(passes, "escalate", index);
        let mut j = judge::judge(&g.candidate, first, second, t);
        if j.blocking && settings.flag("confirm_findings") && second.is_none() {
            j.blocking = false;
            j.why = "no second verification, kept as a non-blocking point".into();
        }
        let finding = Finding { index, gathered: g, verdict: first.clone(), judgement: j };
        match finding.judgement.placement {
            Placement::Inline if finding.gathered.anchor != Status::Unanchored => confirmed.push(finding),
            Placement::Inline | Placement::Observation => observations.push(finding),
            Placement::Preexisting => out.preexisting.push(format!("{} ({}:{})", finding.gathered.candidate.title, finding.gathered.candidate.path, finding.gathered.candidate.line)),
            Placement::Rejected => out.rejected += 1,
        }
    }
    confirmed.sort_by(|a, b| judge::rank(&a.judgement, &b.judgement));
    observations.sort_by(|a, b| judge::rank(&a.judgement, &b.judgement));
    let max_inline = settings.usize("max_inline_comments");
    let overflow = if confirmed.len() > max_inline { confirmed.split_off(max_inline) } else { Vec::new() };
    out.also_noticed = overflow
        .into_iter()
        .chain(observations)
        .filter(|f| !matches!(f.gathered.candidate.kind, Kind::Nit | Kind::Question))
        .map(|mut f| {
            f.judgement.blocking = false;
            f
        })
        .take(settings.usize("max_also_noticed"))
        .collect();
    out.inline = confirmed;
    out
}

/// The units a stage needs, given what earlier stages produced.
pub fn units(stage: &str, plan: &Plan, passes: &[Pass], settings: &Settings) -> Vec<String> {
    let slices = || plan.slices.iter().enumerate();
    match stage {
        "triage" if !plan.earlier.is_empty() => vec!["all".into()],
        "find" => slices().map(|(i, _)| format!("s{i}")).collect(),
        "cross_check" => slices().filter(|(_, s)| s.changed >= settings.usize("cross_check_min_changed_lines")).map(|(i, _)| format!("s{i}")).collect(),
        "second_look" => slices()
            .filter(|(i, s)| s.changed >= settings.usize("second_look_min_changed_lines") && lens_candidates(passes, "find", *i).is_some() && slice_found_nothing(passes, *i, &["find", "cross_check"]))
            .map(|(i, _)| format!("s{i}"))
            .collect(),
        "audit" => {
            let mut risky: Vec<(usize, f64)> = slices()
                .filter(|(i, s)| s.risk >= settings.num("min_risk") && slice_found_nothing(passes, *i, &["find", "cross_check", "second_look"]))
                .map(|(i, s)| (i, s.risk))
                .collect();
            risky.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            risky.into_iter().take(settings.usize("max_audits")).map(|(i, _)| format!("s{i}")).collect()
        }
        "verify" => (0..gather(plan, passes, settings).0.len()).map(|i| format!("c{i}")).collect(),
        "escalate" => escalation_units(&gather(plan, passes, settings).0, passes, settings),
        "write" => vec!["all".into()],
        "suggest" if settings.flag("suggest_changes") && !outcome(plan, passes, settings).inline.is_empty() => vec!["all".into()],
        "finish" => vec!["all".into()],
        _ => Vec::new(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Next {
    pub stage: String,
    pub units: Vec<String>,
    pub done: usize,
    pub total: usize,
}

/// The host requires plugin slots to be optional at install time. When a
/// required unit is skipped, its slot is unbound for the entire stage.
pub fn unbound_required_slot(passes: &[Pass]) -> Option<&str> {
    passes.iter().find(|p| p.status == "skipped" && matches!(p.stage.as_str(), "find" | "verify")).map(|p| p.stage.as_str())
}

/// The first stage with units still to run. On a missing binding, go
/// straight to the main plugin to fail the run without a draft.
pub fn next(plan: &Plan, passes: &[Pass], settings: &Settings) -> Option<Next> {
    let stages = if unbound_required_slot(passes).is_some() { &["finish"][..] } else { STAGES };
    for stage in stages {
        let units = units(stage, plan, passes, settings);
        let missing: Vec<String> = units.iter().filter(|u| pass(passes, stage, u).is_none()).cloned().collect();
        if !missing.is_empty() {
            return Some(Next { stage: (*stage).to_owned(), done: units.len() - missing.len(), total: units.len(), units: missing });
        }
    }
    None
}

/// What the run could not do, for the owner: units that failed or were
/// skipped, slices left unread, files never opened.
pub fn limitations(plan: &Plan, passes: &[Pass]) -> Vec<String> {
    let mut out = plan.limitations.clone();
    for p in passes {
        if let Output::None { why } = &p.output {
            out.push(format!("{} {}: {why}", p.stage.replace('_', " "), unit_name(plan, &p.unit)));
        }
        if let Output::Lens { unread, .. } = &p.output {
            if !unread.is_empty() && p.stage == "find" {
                out.push(format!("{} never opened: {}", unit_name(plan, &p.unit), unread.join(", ")));
            }
        }
    }
    out.dedup();
    out
}

pub fn unit_name(plan: &Plan, unit: &str) -> String {
    match unit.strip_prefix('s').and_then(|i| i.parse::<usize>().ok()).and_then(|i| plan.slices.get(i)) {
        Some(slice) => format!("slice `{}`", slice.name),
        None => unit.to_owned(),
    }
}
