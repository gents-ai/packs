//! The last step of a run: the program turns the verified points into the
//! draft. It decides which points are inline, which are blockers, the
//! review event and the layout; the written text only words what was
//! verified. An automatic post happens only when every guardrail allows it.
use serde_json::{json, Map, Value};

use crate::answers::{Outcome as TriageOutcome, Side};
use crate::config::Settings;
use crate::flow::{self, Finding, Outcome};
use crate::markdown::{self, Extras, Severity};
use crate::run::{self, Output, Pass, RunDoc};
use crate::{target, time, wire, Call};

pub fn run(call: &Call) -> Value {
    match call.step() {
        "start" => {
            let run_id = call.payload_field("run_id");
            let today = time::iso(time::day_start(call.now_ms));
            wire::data_round(
                vec![
                    crate::config::query(),
                    run::run_query(&run_id),
                    run::passes_query(&run_id),
                    target::query(&call.target_id),
                    wire::data_query("open_drafts", "ReviewDraft", json!({ "target_id": { "_eq": call.target_id }, "status": { "_in": ["draft", "approved"] } }), &["_docID", "draft_id"], 50),
                    wire::data_query("posted_today", "ReviewDraft", json!({ "status": { "_eq": "posted" }, "posted_at": { "_ge": today }, "posted_by": { "_eq": "auto" } }), &["_docID"], 200),
                ],
                json!({ "step": "load" }),
            )
        }
        "load" => load(call),
        other => call.fail(&format!("no step {other:?}"), Vec::new()),
    }
}

fn severity(f: &Finding) -> Severity {
    if f.judgement.blocking {
        Severity::Blocker
    } else if matches!(f.gathered.candidate.kind, crate::answers::Kind::Nit) {
        Severity::Nit
    } else {
        Severity::Issue
    }
}

fn earlier_lines(run: &RunDoc, passes: &[Pass]) -> Vec<String> {
    let Some(Output::Triage { answer }) = flow::pass(passes, "triage", "all").map(|p| &p.output) else { return Vec::new() };
    answer
        .points
        .iter()
        .filter_map(|p| {
            let e = run.plan.earlier.iter().find(|e| e.id == p.id)?;
            let place = format!("`{}:{}` {}", e.path, e.line, e.title);
            Some(match p.status {
                TriageOutcome::Fixed => format!("{place}: fixed in `{}`.", p.commit.as_deref().unwrap_or_default().get(..7).unwrap_or_default()),
                TriageOutcome::Covered => format!("{place}: still applies; `{}` exercises it.", p.test_name.as_deref().unwrap_or("a test")),
                TriageOutcome::NeedsTest => format!("{place}: still applies; worth a test that {}", p.test_suggestion.as_deref().unwrap_or("covers it.")),
                TriageOutcome::NotValid => format!("{place}: on a second read this does not hold. {}", p.reason.as_deref().unwrap_or_default()),
                TriageOutcome::OutOfScope => format!("{place}: better handled outside this pull request. {}", p.reason.as_deref().unwrap_or_default()),
            })
        })
        .collect()
}

pub struct Facts {
    pub own: bool,
    pub bot_author: bool,
    pub commit_mode: bool,
    pub inline: usize,
    pub blockers: usize,
    pub lowest_confidence: f64,
    pub complete: bool,
    pub limitations: usize,
    pub posted_today: usize,
}

/// Why an automatic post must wait for the owner; empty when it may go.
/// `None` when automatic posting does not apply to this pull request.
pub fn hold_reasons(settings: &Settings, repo: &str, f: &Facts) -> Option<Vec<String>> {
    let mode = settings.repo(repo).map(|r| r.text("autopost").to_owned()).unwrap_or_else(|| "off".into());
    if !settings.enabled || !settings.flag("auto_post") || mode == "off" || (mode == "own" && !f.own) {
        return None;
    }
    let mut reasons = Vec::new();
    if f.commit_mode {
        reasons.push("this review read a named commit, not the pull request's head".to_owned());
    }
    if f.bot_author {
        reasons.push("the author is a bot".to_owned());
    }
    if f.blockers > 0 && (!settings.flag("autopost_request_changes") || f.own) {
        reasons.push(format!("it would request changes ({} blocker(s)); automatic posts request changes only when autopost_request_changes is on, and never on your own pull request", f.blockers));
    }
    if f.inline > settings.usize("auto_max_inline_comments") {
        reasons.push(format!("{} inline comments, more than the {} allowed without a look", f.inline, settings.int("auto_max_inline_comments")));
    }
    if f.inline == 0 && !settings.flag("post_clean_reviews") {
        reasons.push("nothing to raise, and post_clean_reviews is off".to_owned());
    }
    if settings.flag("auto_post_quality_holds") {
        if !f.complete && f.inline == 0 {
            reasons.push("the change was not fully read and there is nothing to raise in what was read".to_owned());
        }
        if f.inline > 0 && f.lowest_confidence < settings.num("auto_min_confidence") {
            reasons.push(format!("a finding is below the automatic confidence threshold of {}", settings.num("auto_min_confidence")));
        }
        if f.limitations > 0 {
            reasons.push(format!("the review has {} limitation(s)", f.limitations));
        }
    }
    if f.posted_today >= settings.usize("daily_post_limit") {
        reasons.push(format!("the daily automatic post limit is reached ({} of {})", f.posted_today, settings.int("daily_post_limit")));
    }
    Some(reasons)
}

fn load(call: &Call) -> Value {
    let (settings, refused) = Settings::from_input(call.input);
    if let Some(error) = refused {
        return call.fail(&error, Vec::new());
    }
    let Some(run_row) = wire::rows(call.input, "run").ok().and_then(|r| r.into_iter().next()) else { return call.fail("no such run", Vec::new()) };
    let run = match RunDoc::from_row(&run_row) {
        Ok(r) => r,
        Err(e) => return call.fail(&e, Vec::new()),
    };
    let Some(target) = wire::rows(call.input, "target").ok().and_then(|r| r.into_iter().next()) else { return call.fail("no such pull request", Vec::new()) };
    if run.status != "running" || wire::text(&target, "run_id") != run.run_id {
        return call.finish(Vec::new(), "info", "this run was replaced or stopped; no draft", Vec::new());
    }
    let passes = run::passes_from(call.input, "passes");
    let failure = if let Some(slot) = flow::unbound_required_slot(&passes) {
        Some(format!("The {slot} inference slot is not bound. Bind find and verify to plugin-compatible profiles and review again. Binding reviewer_agent alone does not run the stages."))
    } else if !passes.iter().any(|p| p.status == "done") {
        Some("No review stage returned an answer. Check the stage errors and inference bindings before retrying.".to_owned())
    } else {
        None
    };
    if let Some(why) = failure {
        let failed_sha = run.plan.local.as_ref().map(|l| &l.tree_hash).unwrap_or(&run.head_sha);
        return call.fail(&why, vec![
            wire::update("ReviewRun", &run.doc, json!({ "status": "failed", "stage": "failed", "error": why, "updated_at": call.now })),
            wire::update("ReviewTarget", wire::text(&target, "_docID"), json!({
                "stage": "failed", "stage_note": why, "needs_you": why, "failed_sha": failed_sha, "updated_at": call.now,
            })),
        ]);
    }
    let outcome = flow::outcome(&run.plan, &passes, &settings);
    let (draft, export, facts) = compose(&run, &passes, &outcome, &settings, &target, wire::rows(call.input, "posted_today").map(|r| r.len()).unwrap_or(usize::MAX));
    let mut writes = Vec::new();
    for old in wire::rows(call.input, "open_drafts").unwrap_or_default() {
        writes.push(wire::update("ReviewDraft", wire::text(&old, "_docID"), json!({ "status": "stale", "error": "replaced by a newer review", "updated_at": call.now })));
    }
    // A local change has no pull request yet: it is never posted on its own.
    let holds = if run.plan.local.is_some() { None } else { hold_reasons(&settings, &run.plan.pr.repo, &facts) };
    let (status, note) = match &holds {
        Some(reasons) if reasons.is_empty() => ("approved", "posting automatically".to_owned()),
        Some(reasons) => ("draft", format!("held: {}", reasons.join("; "))),
        None => ("draft", String::new()),
    };
    let draft_id = run.run_id.clone();
    let mut fields = draft;
    fields["draft_id"] = json!(draft_id);
    fields["status"] = json!(status);
    fields["hold_note"] = json!(note);
    fields["export"] = json!(export.to_string());
    fields["created_at"] = json!(call.now);
    fields["updated_at"] = json!(call.now);
    writes.push(wire::insert("ReviewDraft", fields.clone()));
    if let Some(record) = crate::record::build(call, &run, &passes, &outcome, &draft_id) {
        writes.push(record);
    }
    writes.push(wire::update("ReviewRun", &run.doc, json!({ "status": "done", "stage": "done", "updated_at": call.now })));
    let needs_you = if status == "draft" { if note.is_empty() { "draft waiting".to_owned() } else { note.clone() } } else { String::new() };
    writes.push(wire::update(
        "ReviewTarget",
        wire::text(&target, "_docID"),
        json!({
            "stage": "reviewed",
            "stage_note": format!("{} point(s), {} blocker(s)", facts.inline, facts.blockers),
            "reviewed_sha": run.plan.pr.head_sha,
            "failed_sha": "",
            "draft_id": draft_id,
            "review_count": wire::int(&target, "review_count") + 1,
            "last_review_at": call.now,
            "needs_you": needs_you,
            "updated_at": call.now,
        }),
    ));
    let mut commands = Vec::new();
    if status == "approved" {
        commands.push(wire::command(format!("post:{draft_id}"), "post", &run.target_id, &draft_id, "auto", &call.now, String::new()));
    }
    let message = format!("draft ready: {} point(s), {} blocker(s){}", facts.inline, facts.blockers, if note.is_empty() { String::new() } else { format!("; {note}") });
    call.finish(commands, "info", &message, writes)
}

/// The draft document's fields, the export, and the facts the guardrails read.
pub fn compose(run: &RunDoc, passes: &[Pass], outcome: &Outcome, settings: &Settings, target: &Map<String, Value>, posted_today: usize) -> (Value, Value, Facts) {
    let plan = &run.plan;
    let written = match flow::pass(passes, "write", "all").map(|p| &p.output) {
        Some(Output::Write { answer }) => Some(answer.clone()),
        _ => None,
    };
    let suggested = match flow::pass(passes, "suggest", "all").map(|p| &p.output) {
        Some(Output::Suggest { answer }) => Some(answer.clone()),
        _ => None,
    };
    let findings: Vec<markdown::Finding> = outcome
        .inline
        .iter()
        .map(|f| {
            let c = &f.gathered.candidate;
            let w = written.as_ref().and_then(|w| w.findings.iter().find(|x| x.index == f.index));
            let s = suggested.as_ref().and_then(|s| s.findings.iter().find(|x| x.index == f.index));
            markdown::Finding {
                path: c.path.clone(),
                line: c.line,
                start_line: c.start_line,
                side: c.side,
                inline: true,
                severity: severity(f),
                kind: c.kind,
                title: w.map(|w| w.title.clone()).unwrap_or_else(|| c.title.clone()),
                point: w.map(|w| w.point.clone()).unwrap_or_else(|| c.claim.clone()),
                evidence: Some(f.verdict.evidence.clone()),
                fix_kind: s.map(|s| s.fix_kind).or(w.map(|w| w.fix_kind)).unwrap_or(crate::answers::FixKind::None),
                fix: s.and_then(|s| s.fix.clone()).or_else(|| w.and_then(|w| w.fix.clone())),
                line_count: c.start_line.map_or(1, |s| c.line - s + 1),
                fingerprint: f.gathered.fingerprint.clone(),
                confidence: f.judgement.confidence,
            }
        })
        .collect();
    let mut limitations = flow::limitations(plan, passes);
    if !outcome.unverified.is_empty() {
        limitations.push(format!("not verified: {}", outcome.unverified.join("; ")));
    }
    let also: Vec<String> = outcome.also_noticed.iter().map(|f| format!("`{}:{}` {}", f.gathered.candidate.path, f.gathered.candidate.line, f.gathered.candidate.title)).collect();
    let extras = Extras { also_noticed: also, earlier: earlier_lines(run, passes), limitations: limitations.clone() };
    let mut notes = written.as_ref().map(|w| w.preexisting_notes.clone()).unwrap_or_default();
    if notes.is_empty() {
        notes = outcome.preexisting.clone();
    }
    let lead = written.as_ref().map(|w| w.verdict_paragraph.clone()).unwrap_or_default();
    let files_read = plan.slices.iter().map(|s| s.paths.len()).sum::<usize>() as u64;
    let built = markdown::assemble(&lead, &findings, &notes, &plan.skipped, files_read, &extras);
    let blockers = findings.iter().filter(|f| f.severity == Severity::Blocker).count();
    let event = if blockers > 0 && settings.text("request_changes_when") == "blockers" { "REQUEST_CHANGES" } else { "COMMENT" };
    let complete = plan.beyond.is_empty() && limitations.iter().all(|l| !l.contains("never opened"));
    let export = json!({
        "repo": plan.pr.repo,
        "number": plan.pr.number,
        "head": plan.pr.head_sha,
        "findings": outcome.inline.iter().map(|f| json!({"path": f.gathered.candidate.path, "line": f.gathered.candidate.line, "title": f.gathered.candidate.title, "severity": if f.judgement.blocking { "blocker" } else { "issue" }}))
            .chain(outcome.also_noticed.iter().map(|f| json!({"path": f.gathered.candidate.path, "line": f.gathered.candidate.line, "title": f.gathered.candidate.title, "severity": "observation"})))
            .collect::<Vec<_>>(),
    });
    let author_type = wire::text(target, "author_type");
    let facts = Facts {
        own: plan.pr.own,
        bot_author: author_type == "Bot" || plan.pr.author.ends_with("[bot]"),
        commit_mode: plan.mode == "commit",
        inline: findings.len(),
        blockers,
        lowest_confidence: findings.iter().map(|f| f.confidence).fold(1.0, f64::min),
        complete,
        limitations: limitations.len(),
        posted_today,
    };
    let points: Vec<Value> = outcome
        .inline
        .iter()
        .chain(outcome.also_noticed.iter())
        .map(|f| {
            let c = &f.gathered.candidate;
            json!({
                "path": c.path, "line": c.line, "title": c.title, "kind": c.kind, "inline": outcome.inline.iter().any(|i| i.index == f.index),
                "blocking": f.judgement.blocking, "confidence": f.judgement.confidence, "impact": f.judgement.impact, "likelihood": f.judgement.likelihood,
                "evidence": f.verdict.evidence, "failure_mode": f.verdict.failure_mode, "stage": f.gathered.stage, "anchor": f.gathered.anchor, "fingerprint": f.gathered.fingerprint,
            })
        })
        .collect();
    let coverage = json!({
        "complete": complete,
        "mode": plan.mode,
        "slices": plan.slices.iter().enumerate().map(|(i, s)| {
            let unit = format!("s{i}");
            let stages: Vec<Value> = flow::LENS_STAGES.iter().filter_map(|st| flow::pass(passes, st, &unit).map(|p| json!({"stage": st, "status": p.status}))).collect();
            json!({"name": s.name, "paths": s.paths, "changed": s.changed, "risk": s.risk, "reasons": s.reasons, "passes": stages})
        }).collect::<Vec<_>>(),
        "beyond": plan.beyond.iter().map(|s| &s.name).collect::<Vec<_>>(),
        "skipped": plan.skipped,
        "rule_files": plan.rule_files_read,
        "limitations": limitations,
    });
    let stats = json!({
        "raised": outcome.gather.raised,
        "duplicates": outcome.gather.duplicates,
        "suppressed": outcome.gather.suppressed,
        "ungrounded": outcome.gather.ungrounded,
        "over_limit": outcome.gather.over_limit,
        "rejected": outcome.rejected,
        "preexisting": outcome.preexisting.len(),
        "confirmed": outcome.inline.len(),
        "also_noticed": outcome.also_noticed.len(),
    });
    let draft = json!({
        "target_id": run.target_id,
        "run_id": run.run_id,
        "repo": plan.pr.repo,
        "number": plan.pr.number,
        "head_sha": plan.pr.head_sha,
        "event": event,
        "body": built.body,
        "findings": serde_json::to_string(&built.comments).unwrap_or_default(),
        "points": serde_json::to_string(&points).unwrap_or_default(),
        "findings_count": findings.len(),
        "blockers_count": blockers,
        "coverage": serde_json::to_string(&coverage).unwrap_or_default(),
        "stats": stats.to_string(),
        "edited": false,
        "posted_url": "",
        "posted_at": "",
        "posted_by": "",
        "error": "",
    });
    let _ = Side::Right;
    (draft, export, facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(extra: &str) -> Settings {
        Settings::parse(true, &format!(r#"{{"auto_post":true,"repos":[{{"name":"o/r","autopost":"all"}}]{extra}}}"#)).unwrap()
    }

    fn facts() -> Facts {
        Facts { own: false, bot_author: false, commit_mode: false, inline: 2, blockers: 0, lowest_confidence: 0.9, complete: true, limitations: 0, posted_today: 0 }
    }

    #[test]
    fn every_automatic_posting_guardrail_holds_on_its_own() {
        let s = settings("");
        assert_eq!(hold_reasons(&s, "o/r", &facts()), Some(vec![]));
        // Master switch, repository mode, reviewer off.
        assert_eq!(hold_reasons(&Settings::parse(true, r#"{"repos":[{"name":"o/r","autopost":"all"}]}"#).unwrap(), "o/r", &facts()), None);
        assert_eq!(hold_reasons(&Settings::parse(true, r#"{"auto_post":true,"repos":[{"name":"o/r"}]}"#).unwrap(), "o/r", &facts()), None);
        assert_eq!(hold_reasons(&Settings::parse(true, r#"{"auto_post":true,"repos":[{"name":"o/r","autopost":"own"}]}"#).unwrap(), "o/r", &facts()), None);
        assert_eq!(hold_reasons(&Settings::parse(false, r#"{"auto_post":true,"repos":[{"name":"o/r","autopost":"all"}]}"#).unwrap(), "o/r", &facts()), None);
        let held = |f: Facts, s: &Settings, want: &str| {
            let reasons = hold_reasons(s, "o/r", &f).unwrap();
            assert!(reasons.iter().any(|r| r.contains(want)), "{want}: {reasons:?}");
        };
        held(Facts { blockers: 1, ..facts() }, &s, "would request changes");
        held(Facts { blockers: 1, own: true, ..facts() }, &settings(r#","autopost_request_changes":true"#), "would request changes");
        assert_eq!(hold_reasons(&settings(r#","autopost_request_changes":true"#), "o/r", &Facts { blockers: 1, ..facts() }), Some(vec![]));
        held(Facts { inline: 6, ..facts() }, &s, "more than the 5 allowed");
        held(Facts { lowest_confidence: 0.8, ..facts() }, &s, "automatic confidence threshold");
        held(Facts { inline: 0, ..facts() }, &s, "post_clean_reviews is off");
        held(Facts { inline: 0, complete: false, ..facts() }, &settings(r#","post_clean_reviews":true"#), "not fully read");
        held(Facts { limitations: 2, ..facts() }, &s, "2 limitation(s)");
        held(Facts { posted_today: 10, ..facts() }, &s, "daily automatic post limit");
        held(Facts { bot_author: true, ..facts() }, &s, "author is a bot");
        held(Facts { commit_mode: true, ..facts() }, &s, "named commit");
        // Quality holds can be turned off; the hard caps cannot.
        let lax = settings(r#","auto_post_quality_holds":false"#);
        assert_eq!(hold_reasons(&lax, "o/r", &Facts { lowest_confidence: 0.5, limitations: 3, ..facts() }), Some(vec![]));
        held(Facts { posted_today: 10, ..facts() }, &lax, "daily automatic post limit");
    }
}
