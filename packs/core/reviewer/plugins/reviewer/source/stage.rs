//! One unit of one reading stage (a slice for the lenses, a candidate for
//! verification, the whole review for writing): load the run, hold a
//! conversation within the stage's budgets, write the unit's pass and start
//! whatever comes next. Each stage runs in its own plugin with its own
//! inference slot; none of them can post.
use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::answers::{self, LensAnswer, Outcome as TriageOutcome, SuggestAnswer, TriageAnswer, Verdict, WriteAnswer, LENSES};
use crate::config::Settings;
use crate::convo::{Conv, Step, Usage};
use crate::flow::{self, Finding, Gathered};
use crate::prompts::{self, header, task};
use crate::run::{self, Output, Pass, Plan, RunDoc};
use crate::tools::Workspace;
use crate::{diff, target, wire, Call};

const EXCERPT_AROUND: u32 = 15;
const EXCERPT_LINES: u32 = 400;
const VERIFY_DIFF_BYTES: usize = 20_000;

pub fn run(call: &Call) -> Value {
    match call.step() {
        "start" => wire::data_round(
            vec![crate::config::query(), run::run_query(&call.payload_field("run_id")), run::passes_query(&call.payload_field("run_id")), target::query(&call.target_id)],
            json!({ "step": "load" }),
        ),
        "load" => load(call),
        "prefetch" => prefetched(call),
        "converse" => converse(call),
        other => call.fail(&format!("no step {other:?}"), Vec::new()),
    }
}

struct Loaded {
    settings: Settings,
    run: RunDoc,
    passes: Vec<Pass>,
    target_doc: String,
}

fn loaded(call: &Call) -> Result<Loaded, Value> {
    let (settings, refused) = Settings::from_input(call.input);
    let run = wire::rows(call.input, "run").ok().and_then(|r| r.into_iter().next()).ok_or_else(|| call.fail("no such run", Vec::new()))?;
    let run = RunDoc::from_row(&run).map_err(|e| call.fail(&e, Vec::new()))?;
    let target = wire::rows(call.input, "target").ok().and_then(|r| r.into_iter().next()).ok_or_else(|| call.fail("no such pull request", Vec::new()))?;
    if let Some(error) = refused {
        return Err(call.fail(&error, Vec::new()));
    }
    if !settings.enabled {
        return Err(call.finish(Vec::new(), "info", "the reviewer is off; the review stops here", Vec::new()));
    }
    if !settings.allows(&run.plan.pr.repo) {
        return Err(call.fail("the repository is no longer allowlisted; the review stops here", Vec::new()));
    }
    if run.status != "running" {
        return Err(call.finish(Vec::new(), "info", &format!("the run is {}; nothing more to do", run.status), Vec::new()));
    }
    if wire::text(&target, "run_id") != run.run_id {
        return Err(call.finish(Vec::new(), "info", "a newer review of this pull request replaced this run", Vec::new()));
    }
    Ok(Loaded { settings, passes: run::passes_from(call.input, "passes"), run, target_doc: wire::text(&target, "_docID").to_owned() })
}

fn stage_limits(settings: &Settings, stage: &str) -> (u32, u32) {
    let key = if stage == "escalate" { "verify" } else { stage };
    match stage {
        "write" => (3, 0),
        _ => (settings.int(&format!("max_turns_{key}")) as u32, settings.int(&format!("max_tool_calls_{key}")) as u32),
    }
}

fn workspace(plan: &Plan) -> Workspace {
    let patches: BTreeMap<String, String> = plan.files.iter().filter_map(|f| f.patch.clone().map(|p| (f.path.clone(), p))).collect();
    let mut ws = Workspace::new(&plan.pr.repo, &plan.pr.head_sha, patches);
    ws.local_root = plan.local.as_ref().map(|l| l.root.clone());
    ws
}

fn slice_index(unit: &str) -> Option<usize> {
    unit.strip_prefix('s')?.parse().ok()
}

fn candidate_index(unit: &str) -> Option<usize> {
    unit.strip_prefix('c')?.parse().ok()
}

/// The slice's diff in the prompt is bounded; a file that does not fit is named, and its diff
/// stays one `diff_for` read away, so the prompt never grows past what the model can answer from.
const SLICE_DIFF_BYTES: usize = 60_000;

fn slice_diff(plan: &Plan, index: usize) -> String {
    let mut out = String::new();
    let mut left_out = Vec::new();
    for path in &plan.slices[index].paths {
        if let Some(file) = plan.file(path) {
            let part = format!("diff of `{path}` ({}):\n{}\n", file.status, diff::render(&file.hunks()));
            if out.len() + part.len() > SLICE_DIFF_BYTES {
                left_out.push(format!("`{path}`"));
            } else {
                out.push_str(&part);
            }
        }
    }
    if !left_out.is_empty() {
        out.push_str(&format!("(diff not shown to keep this prompt bounded; read it with diff_for: {})\n", left_out.join(", ")));
    }
    out
}

fn first_reading(passes: &[Pass], index: usize, stages: &[&str]) -> Value {
    let mut out = Vec::new();
    for stage in stages {
        if let Some(Output::Lens { answer, opened, .. }) = flow::pass(passes, stage, &format!("s{index}")).map(|p| &p.output) {
            out.push(json!({
                "pass": stage,
                "candidates": answer.candidates.iter().map(|c| json!({"title": c.title, "path": c.path, "line": c.line, "claim": c.claim})).collect::<Vec<_>>(),
                "lens_notes": answer.lens_notes,
                "checked": answer.checked,
                "files_opened": opened,
            }));
        }
    }
    Value::Array(out)
}

/// The conversation a unit starts with, and the files it must have before
/// its first question.
fn conversation(call: &Call, l: &Loaded, stage: &str, unit: &str) -> Result<(Conv, Vec<String>), String> {
    let plan = &l.run.plan;
    let settings = &l.settings;
    let (max_turns, max_tools) = stage_limits(settings, stage);
    let mut head = header(&plan.pr, &plan.house_rules, &plan.notes);
    let mut required = Vec::new();
    let mut prefetch = Vec::new();
    let shape;
    match stage {
        "find" | "cross_check" | "second_look" | "audit" => {
            let i = slice_index(unit).filter(|i| *i < plan.slices.len()).ok_or("no such slice")?;
            let slice = &plan.slices[i];
            let context = &plan.context.get(i).cloned().unwrap_or_default();
            let mut ctx = json!({
                "slice": slice.name,
                "files_in_this_slice": slice.paths,
                "turns_available": max_turns,
                "max_candidates": settings.int("max_candidates"),
                "risk_markers": slice.reasons,
                "callers_of_changed_functions": context.callers_of_changed_functions,
                "other_users_of_the_same_keys": context.other_users_of_the_same_keys,
                "already_raised_or_dismissed": plan.already_raised,
            });
            if plan.slices.len() > 1 {
                ctx["part"] = json!(format!("slice {} of {}", i + 1, plan.slices.len()));
            }
            let text = match stage {
                "find" => prompts::FIND,
                "cross_check" => {
                    ctx["first_reading"] = first_reading(&l.passes, i, &["find"]);
                    prompts::CROSS_CHECK
                }
                "second_look" => {
                    ctx["lenses"] = json!(LENSES);
                    prompts::SECOND_LOOK
                }
                _ => {
                    ctx["lenses"] = json!(LENSES);
                    ctx["first_reading"] = first_reading(&l.passes, i, &["find", "cross_check", "second_look"]);
                    prompts::AUDIT
                }
            };
            head.push_str(&format!("\n# Diff of this slice\n\n{}\n", prompts::untrusted("diff", &slice_diff(plan, i))));
            head.push_str(&task(text, &ctx));
            if stage == "find" {
                required = slice.paths.iter().filter(|p| plan.file(p).is_some_and(|f| f.status != "removed")).cloned().collect();
            }
            shape = prompts::LENS_SHAPE;
        }
        "verify" | "escalate" => {
            let (gathered, _) = flow::gather(plan, &l.passes, settings);
            let i = candidate_index(unit).ok_or("no such candidate")?;
            let g = gathered.get(i).ok_or("no such candidate")?;
            prefetch.push(g.candidate.path.clone());
            for r in &g.candidate.evidence_read {
                if !prefetch.contains(&r.path) && prefetch.len() < 6 {
                    prefetch.push(r.path.clone());
                }
            }
            shape = prompts::VERDICT_SHAPE;
            let _ = call;
        }
        "write" => {
            head.push_str(&format!("\n{}\n", prompts::VOICE));
            head.push_str(&task(prompts::WRITE, &write_context(plan, &l.passes, settings)));
            shape = prompts::WRITE_SHAPE;
        }
        "suggest" => {
            let outcome = flow::outcome(plan, &l.passes, settings);
            let findings: Vec<Value> = outcome.inline.iter().map(finding_json).collect();
            head.push_str(&task(prompts::SUGGEST, &json!({ "findings": findings })));
            shape = prompts::SUGGEST_SHAPE;
        }
        "triage" => {
            let points: Vec<Value> = plan.earlier.iter().map(|e| json!({"id": e.id, "said": e.said, "title": e.title, "path": e.path, "line": e.line, "raised_at": e.raised_at})).collect();
            head.push_str(&task(prompts::TRIAGE, &json!({ "points": points, "commits_since": plan.commits_since, "diff_since": plan.diffs_since })));
            shape = prompts::TRIAGE_SHAPE;
        }
        other => return Err(format!("no stage {other}")),
    }
    let mut conv = Conv::new(head, shape.to_owned(), workspace(plan), call.now_ms);
    conv.max_turns = max_turns;
    conv.max_tool_calls = max_tools;
    conv.tool_max_bytes = settings.usize("tool_max_bytes");
    conv.required = required;
    conv.max_nudges = settings.int("max_coverage_nudges") as u32;
    Ok((conv, prefetch))
}

fn finding_json(f: &Finding) -> Value {
    let c = &f.gathered.candidate;
    json!({
        "index": f.index,
        "kind": c.kind,
        "title": c.title,
        "claim": c.claim,
        "path": c.path,
        "line": c.line,
        "start_line": c.start_line,
        "side": c.side,
        "anchor_text": c.anchor_text,
        "confidence": f.judgement.confidence,
        "blocking": f.judgement.blocking,
        "rule_citation": c.rule_citation,
        "evidence": f.verdict.evidence,
        "failure_mode": f.verdict.failure_mode,
        "impact": f.judgement.impact,
        "likelihood": f.judgement.likelihood,
    })
}

fn write_context(plan: &Plan, passes: &[Pass], settings: &Settings) -> Value {
    let outcome = flow::outcome(plan, passes, settings);
    let mut examined = Vec::new();
    for p in passes {
        if let Output::Lens { answer, .. } = &p.output {
            if !answer.impression.trim().is_empty() {
                examined.push(answer.impression.clone());
            }
            examined.extend(answer.checked.iter().take(4).cloned());
        }
    }
    examined.truncate(30);
    let mut preexisting = outcome.preexisting.clone();
    for p in passes {
        if let Output::Lens { answer, .. } = &p.output {
            preexisting.extend(answer.preexisting_notes.iter().cloned());
        }
    }
    preexisting.truncate(6);
    json!({
        "confirmed_findings": outcome.inline.iter().map(finding_json).collect::<Vec<_>>(),
        "examined": examined,
        "nothing_to_raise": outcome.inline.is_empty(),
        "preexisting_notes": preexisting,
    })
}

fn excerpts(ws: &Workspace, g: &Gathered) -> String {
    let c = &g.candidate;
    let mut ranges = vec![(c.path.clone(), c.start_line.unwrap_or(c.line).saturating_sub(EXCERPT_AROUND).max(1), c.line.saturating_add(EXCERPT_AROUND))];
    ranges.extend(c.evidence_read.iter().map(|r| (r.path.clone(), r.start_line, r.end_line)));
    let mut out = String::new();
    let mut lines = 0;
    for (path, from, to) in ranges {
        if lines >= EXCERPT_LINES {
            out.push_str("(further excerpts cut short; open them with read_file)\n");
            break;
        }
        let to = to.min(from.saturating_add(EXCERPT_LINES - lines - 1));
        match ws.text(&path) {
            Some(text) => out.push_str(&format!("`{path}` lines {from}-{to} at the head:\n{}\n", diff::numbered(text, from, to))),
            None => out.push_str(&format!("`{path}` could not be read at the head\n")),
        }
        lines += to.saturating_sub(from) + 1;
    }
    out
}

fn verify_head(plan: &Plan, settings: &Settings, passes: &[Pass], unit: &str, ws: &Workspace) -> Result<String, String> {
    let (gathered, _) = flow::gather(plan, passes, settings);
    let g = candidate_index(unit).and_then(|i| gathered.get(i)).ok_or("no such candidate")?;
    let mut candidate = serde_json::to_value(&g.candidate).unwrap_or_default();
    // The verifier judges blocking on its own, without the finder's view.
    if let Some(o) = candidate.as_object_mut() {
        o.remove("blocking");
    }
    let context = plan.context.get(g.slice).cloned().unwrap_or_default();
    let file_diff = plan.file(&g.candidate.path).map(|f| wire::clip(&diff::render(&f.hunks()), VERIFY_DIFF_BYTES)).unwrap_or_default();
    let mut head = header(&plan.pr, &plan.house_rules, &plan.notes);
    head.push_str(&format!("\n# Diff of `{}`\n\n{}\n", g.candidate.path, prompts::untrusted("diff", &file_diff)));
    head.push_str(&format!("\n# Excerpts read by the program at the head\n\n{}\n", prompts::untrusted("code", &excerpts(ws, g))));
    head.push_str(&task(
        prompts::VERIFY,
        &json!({
            "candidate": candidate,
            "callers_of_changed_functions": context.callers_of_changed_functions,
            "other_users_of_the_same_keys": context.other_users_of_the_same_keys,
        }),
    ));
    Ok(head)
}

fn load(call: &Call) -> Value {
    let l = match loaded(call) {
        Ok(l) => l,
        Err(out) => return out,
    };
    let stage = call.action.as_str();
    let unit = call.payload_field("unit");
    if flow::pass(&l.passes, stage, &unit).is_some() {
        return call.finish(Vec::new(), "info", "this unit already ran", Vec::new());
    }
    if !crate::has_model(call.input) {
        let why = format!("the {stage} inference slot is not bound, so this step was not run");
        return complete(call, &l, stage, &unit, "skipped", Output::None { why }, Usage::default());
    }
    let Some(token) = review_token(call, &l) else {
        return complete(call, &l, stage, &unit, "failed", Output::None { why: crate::NO_TOKEN.into() }, Usage::default());
    };
    let (mut conv, prefetch) = match conversation(call, &l, stage, &unit) {
        Ok(c) => c,
        Err(why) => return complete(call, &l, stage, &unit, "failed", Output::None { why }, Usage::default()),
    };
    if !prefetch.is_empty() && conv.ws.local_root.is_some() {
        let root = conv.ws.local_root.clone().unwrap_or_default();
        for path in &prefetch {
            conv.ws.keep(path, crate::local::read_text(&root, path));
        }
        match verify_head(&l.run.plan, &l.settings, &l.passes, &unit, &conv.ws) {
            Ok(head) => conv.head = head,
            Err(why) => return complete(call, &l, stage, &unit, "failed", Output::None { why }, conv.usage.clone()),
        }
    } else if !prefetch.is_empty() {
        let requests: Vec<Value> = prefetch.iter().enumerate().map(|(i, p)| wire::github_raw(&format!("p{i}"), &conv.ws.repo, p, &conv.ws.head, token)).collect();
        return wire::http_round(requests, json!({ "step": "prefetch", "conv": conv, "prefetch": prefetch, "target_doc": l.target_doc, "rows": call.input.get("data_results").cloned().unwrap_or(Value::Null) }));
    }
    let step = conv.start(call.now_ms);
    respond(call, &l, stage, &unit, conv, step)
}

fn review_token<'a>(call: &'a Call, l: &Loaded) -> Option<&'a str> {
    if l.run.plan.local.is_some() { Some("") } else { call.token.as_deref() }
}

fn prefetched(call: &Call) -> Value {
    let mut conv: Conv = match serde_json::from_value(call.state["conv"].clone()) {
        Ok(c) => c,
        Err(e) => return call.fail(&format!("lost the conversation state: {e}"), Vec::new()),
    };
    let paths: Vec<String> = serde_json::from_value(call.state["prefetch"].clone()).unwrap_or_default();
    for (i, path) in paths.iter().enumerate() {
        let text = wire::http(call.input, &format!("p{i}")).ok().filter(|a| a.ok()).map(|a| a.body);
        conv.ws.keep(path, text);
    }
    // The run is read again from the data the first round brought: the
    // state carries only the conversation.
    let l = match reload(call) {
        Ok(l) => l,
        Err(out) => return out,
    };
    let unit = call.payload_field("unit");
    if review_token(call, &l).is_none() {
        return complete(call, &l, &call.action, &unit, "failed", Output::None { why: crate::NO_TOKEN.into() }, conv.usage);
    }
    match verify_head(&l.run.plan, &l.settings, &l.passes, &unit, &conv.ws) {
        Ok(head) => conv.head = head,
        Err(why) => return complete(call, &l, &call.action, &unit, "failed", Output::None { why }, conv.usage.clone()),
    }
    let step = conv.start(call.now_ms);
    respond(call, &l, &call.action, &unit, conv, step)
}

/// Later rounds do not repeat the data round; what they need of the run is
/// carried in the round state as the original rows.
fn reload(call: &Call) -> Result<Loaded, Value> {
    let rows = call.state.get("rows").cloned().unwrap_or(Value::Null);
    let mut input = call.input.clone();
    if !rows.is_null() {
        input["data_results"] = rows;
    }
    let sub = call.with_input(&input);
    loaded(&sub)
}

fn respond(call: &Call, l: &Loaded, stage: &str, unit: &str, conv: Conv, step: Step) -> Value {
    match step {
        Step::Round(mut round) => {
            let rows = call.state.get("rows").cloned().or_else(|| call.input.get("data_results").cloned()).unwrap_or(Value::Null);
            let state = json!({ "step": "converse", "conv": conv, "rows": rows });
            if let Some(kind) = round.as_object_mut().and_then(|o| o.values_mut().next()) {
                kind["state"] = state;
            }
            round
        }
        Step::Answer(text) => match output(stage, &text, &conv, l, unit) {
            Ok(out) => complete(call, l, stage, unit, "done", out, conv.usage),
            Err(why) => complete(call, l, stage, unit, "failed", Output::None { why }, conv.usage),
        },
        Step::Failed(why) => complete(call, l, stage, unit, "failed", Output::None { why }, conv.usage),
    }
}

fn converse(call: &Call) -> Value {
    let mut conv: Conv = match serde_json::from_value(call.state["conv"].clone()) {
        Ok(c) => c,
        Err(e) => return call.fail(&format!("lost the conversation state: {e}"), Vec::new()),
    };
    let l = match reload(call) {
        Ok(l) => l,
        Err(out) => return out,
    };
    let stage = call.action.clone();
    let unit = call.payload_field("unit");
    let Some(token) = review_token(call, &l) else {
        return complete(call, &l, &stage, &unit, "failed", Output::None { why: crate::NO_TOKEN.into() }, conv.usage);
    };
    let plan = l.run.plan.clone();
    let settings = l.settings.clone();
    let passes = l.passes.clone();
    let validate = |text: &str, ws: &Workspace| validate(&stage, &unit, text, ws, &plan, &passes, &settings).map(|_| ());
    let step = conv.step(call.input, token, call.now_ms, &validate);
    respond(call, &l, &stage, &unit, conv, step)
}

/// The stage's schema and the program's rules for an acceptable answer.
fn validate(stage: &str, unit: &str, text: &str, ws: &Workspace, plan: &Plan, passes: &[Pass], settings: &Settings) -> Result<Output, String> {
    match stage {
        "find" | "cross_check" | "second_look" | "audit" => {
            let answer: LensAnswer = answers::parse(text)?;
            answer.check(matches!(stage, "second_look" | "audit"))?;
            let slice = slice_index(unit).and_then(|i| plan.slices.get(i)).ok_or("no such slice")?;
            for c in &answer.candidates {
                if !slice.paths.contains(&c.path) {
                    return Err(format!("candidate {:?} is anchored in {}, which is not a file of this slice; anchor every candidate in a file of this slice", c.title, c.path));
                }
                if let Some(r) = c.evidence_read.iter().find(|r| !ws.read_covers(r)) {
                    return Err(format!("candidate {:?} cites {}:{}-{} without reading every line; use read_file for that range or remove the citation", c.title, r.path, r.start_line, r.end_line));
                }
            }
            if answer.candidates.len() > settings.usize("max_candidates") {
                return Err(format!("at most {} candidates", settings.usize("max_candidates")));
            }
            Ok(Output::Lens { answer, opened: ws.opened.clone(), unread: Vec::new() })
        }
        "verify" | "escalate" => {
            let verdict: Verdict = answers::parse(text)?;
            verdict.check()?;
            Ok(Output::Verdict { verdict, opened: ws.opened.clone() })
        }
        "write" => {
            let answer: WriteAnswer = answers::parse(text)?;
            let want: Vec<usize> = flow::outcome(plan, passes, settings).inline.iter().map(|f| f.index).collect();
            let got: Vec<usize> = answer.findings.iter().map(|w| w.index).collect();
            if got != want {
                return Err(format!("findings must hold exactly one entry per confirmed finding, with these indexes in order: {want:?}"));
            }
            Ok(Output::Write { answer })
        }
        "suggest" => {
            let answer: SuggestAnswer = answers::parse(text)?;
            let want: Vec<usize> = flow::outcome(plan, passes, settings).inline.iter().map(|f| f.index).collect();
            let got: Vec<usize> = answer.findings.iter().map(|w| w.index).collect();
            if got != want {
                return Err(format!("findings must hold exactly one entry per finding, with these indexes in order: {want:?}"));
            }
            Ok(Output::Suggest { answer })
        }
        "triage" => {
            let answer: TriageAnswer = answers::parse(text)?;
            let ids: Vec<String> = plan.earlier.iter().map(|e| e.id.clone()).collect();
            answer.check(&ids)?;
            let commits: Vec<&str> = plan.commits_since.as_array().into_iter().flatten().filter_map(|c| c["sha"].as_str()).collect();
            for p in &answer.points {
                if p.status == TriageOutcome::Fixed && !p.commit.as_deref().is_some_and(|c| c.len() >= 7 && commits.iter().any(|s| s.starts_with(c))) {
                    return Err(format!("point {} is fixed by a commit not listed in commits_since", p.id));
                }
                if p.status == TriageOutcome::NotValid && p.cited.is_empty() {
                    return Err(format!("point {} is not_valid but cites no lines", p.id));
                }
            }
            Ok(Output::Triage { answer })
        }
        other => Err(format!("no stage {other}")),
    }
}

fn output(stage: &str, text: &str, conv: &Conv, l: &Loaded, unit: &str) -> Result<Output, String> {
    let mut out = validate(stage, unit, text, &conv.ws, &l.run.plan, &l.passes, &l.settings)?;
    if let Output::Lens { unread, .. } = &mut out {
        *unread = conv.unread();
    }
    Ok(out)
}

/// Writes the unit's pass and starts what comes next.
fn complete(call: &Call, l: &Loaded, stage: &str, unit: &str, status: &str, output: Output, usage: Usage) -> Value {
    let started = call.state.get("conv").and_then(|c| c.get("started_ms")).and_then(Value::as_u64).unwrap_or(call.now_ms);
    let pass = Pass { stage: stage.into(), unit: unit.into(), status: status.into(), output, usage, ms: call.now_ms.saturating_sub(started) };
    let mut writes = vec![run::pass_doc(&l.run.run_id, &l.run.target_id, &pass, &call.now)];
    let mut passes = l.passes.clone();
    passes.push(pass.clone());
    let commands = advance(call, &l.run, &passes, &l.settings, &mut writes, &l.target_doc);
    let label = format!("{} {}", stage.replace('_', " "), flow::unit_name(&l.run.plan, unit));
    let (level, message) = match &pass.output {
        Output::None { why } => (if status == "skipped" { "warning" } else { "error" }, format!("{label}: {why}")),
        Output::Lens { answer, .. } => ("info", format!("{label}: {} candidate(s)", answer.candidates.len())),
        Output::Verdict { verdict, .. } => ("info", format!("{label}: {:?} at {:.2}", verdict.decision, verdict.confidence).to_lowercase()),
        _ => ("info", format!("{label}: done")),
    };
    call.finish(commands, level, &message, writes)
}

/// The commands for whatever the run needs next, and the target's progress.
pub fn advance(call: &Call, run: &RunDoc, passes: &[Pass], settings: &Settings, writes: &mut Vec<Value>, target_doc: &str) -> Vec<Value> {
    let Some(next) = flow::next(&run.plan, passes, settings) else { return Vec::new() };
    let note = format!("{} {}/{}", next.stage.replace('_', " "), next.done, next.total);
    if !target_doc.is_empty() {
        writes.push(wire::update("ReviewTarget", target_doc, json!({ "stage": "reviewing", "stage_note": note, "updated_at": call.now })));
    }
    let folder = run.plan.local.as_ref().map(|l| l.root.clone()).unwrap_or_default();
    next.units
        .iter()
        .map(|unit| {
            let mut command = wire::command(
                run::pass_id(&run.run_id, &next.stage, unit),
                &next.stage,
                &run.target_id,
                "",
                "run",
                &call.now,
                json!({ "run_id": run.run_id, "unit": unit }).to_string(),
            );
            if !folder.is_empty() {
                command["path"] = json!(folder);
            }
            command
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slices::{ChangedFile, Slice};

    #[test]
    fn a_large_slice_diff_is_bounded_and_names_what_it_left_out() {
        let patch = |n: usize| format!("@@ -1,1 +1,{n} @@\n{}", "+let x = 1;\n".repeat(n));
        let files: Vec<ChangedFile> = (0..6)
            .map(|i| ChangedFile { path: format!("f{i}.rs"), previous: None, status: "modified".into(), patch: Some(patch(1_500)) })
            .collect();
        let slice = Slice { name: "all".into(), paths: files.iter().map(|f| f.path.clone()).collect(), changed: 9_000, risk: 0.0, reasons: vec![] };
        let plan = Plan { files, slices: vec![slice], ..Plan::default() };
        let text = slice_diff(&plan, 0);
        assert!(text.len() <= SLICE_DIFF_BYTES + 200, "diff grew to {}", text.len());
        assert!(text.contains("read it with diff_for: `f"));
        assert!(text.contains("diff of `f0.rs`"));
    }
}
