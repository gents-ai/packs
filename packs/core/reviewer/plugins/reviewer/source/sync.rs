//! Discovery: list the open pull requests of the allowlisted repositories,
//! keep one ReviewTarget per pull request current, mark drafts whose head
//! moved stale, and queue reviews within the owner's limit.
use serde_json::{json, Map, Value};

use crate::settings::Settings;
use crate::{wire, Call, NO_TOKEN};

pub const TARGET_FIELDS: &[&str] = &[
    "_docID", "target_id", "repo", "number", "title", "author", "url", "head_sha", "base_ref", "is_draft",
    "pr_state", "pr_updated_at", "stage", "stage_note", "queued_at", "reviewed_sha", "failed_sha", "draft_id",
];
const DRAFT_FIELDS: &[&str] = &["_docID", "draft_id", "target_id", "head_sha", "status"];
const PULLS_PER_REPO: u32 = 50;
const MAX_WRITES: usize = 100;
/// A review that has not finished in this long is given up on.
const STUCK_MS: u64 = 45 * 60 * 1000;

pub fn run(call: &Call) -> Value {
    match call.step() {
        "start" => start(),
        "load" => loaded(call),
        "pulls" => pulls(call),
        other => call.fail(&format!("sync has no step {other:?}"), Vec::new()),
    }
}

fn start() -> Value {
    wire::data_round(
        vec![
            crate::settings::query(),
            wire::data_query("targets", "ReviewTarget", json!({}), TARGET_FIELDS, 256),
            wire::data_query("drafts", "ReviewDraft", json!({ "status": { "_in": ["draft", "approved"] } }), DRAFT_FIELDS, 256),
            wire::data_query("status", "ReviewerStatus", json!({ "status_id": { "_eq": STATUS_ID } }), &["_docID", "status_id"], 1),
        ],
        json!({ "step": "load" }),
    )
}

const STATUS_ID: &str = "github";

/// The one ReviewerStatus row the page reads for "last check": updated in
/// place, so a quiet check leaves no new document behind.
fn status_write(call: &Call, doc: Option<&str>, level: &str, message: &str) -> Value {
    let fields = json!({ "status_id": STATUS_ID, "level": level, "message": wire::clip(message, 1000), "checked_at": call.now });
    match doc {
        Some(doc) if !doc.is_empty() => wire::update("ReviewerStatus", doc, fields),
        _ => wire::insert("ReviewerStatus", fields),
    }
}

fn status_doc(call: &Call) -> Option<String> {
    wire::rows(call.input, "status").ok()?.first().map(|r| wire::text(r, "_docID").to_owned())
}

fn loaded(call: &Call) -> Value {
    let settings = match Settings::from_input(call.input) {
        Ok(settings) => settings,
        Err(error) => return call.fail(&format!("could not read the settings: {error}"), Vec::new()),
    };
    let status = status_doc(call);
    let stop = |level: &str, message: &str| call.finish(Vec::new(), level, message, vec![status_write(call, status.as_deref(), level, message)]);
    if !settings.enabled {
        return stop("warning", "Reviewer is off; turn it on to check pull requests");
    }
    if settings.repos.is_empty() {
        return stop("warning", "No repositories are allowlisted; add owner/name entries in the settings");
    }
    let Some(token) = call.token.as_deref() else {
        return stop("error", NO_TOKEN);
    };
    let targets = wire::rows(call.input, "targets").unwrap_or_default();
    let drafts = wire::rows(call.input, "drafts").unwrap_or_default();
    let requests = settings
        .repos
        .iter()
        .enumerate()
        .map(|(i, repo)| {
            wire::github_get(&format!("repo{i}"), &format!("/repos/{repo}/pulls?state=open&sort=updated&direction=desc&per_page={PULLS_PER_REPO}"), token)
        })
        .collect();
    wire::http_round(
        requests,
        json!({ "step": "pulls", "repos": settings.repos, "settings": settings_state(&settings), "targets": targets, "drafts": drafts, "status_doc": status }),
    )
}

fn settings_state(s: &Settings) -> Value {
    json!({ "max_reviews": s.max_reviews })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pull {
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub author: String,
    pub url: String,
    pub head_sha: String,
    pub base_ref: String,
    pub is_draft: bool,
    pub updated_at: String,
}

pub fn parse_pull(repo: &str, value: &Value) -> Option<Pull> {
    let text = |pointer: &str| value.pointer(pointer).and_then(Value::as_str).unwrap_or_default().to_owned();
    let head_sha = text("/head/sha");
    let number = value.get("number").and_then(Value::as_i64)?;
    if head_sha.len() != 40 || !head_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // A pull request whose base lives in another repository is not this one's.
    let base_repo = text("/base/repo/full_name").to_ascii_lowercase();
    if !base_repo.is_empty() && base_repo != repo {
        return None;
    }
    Some(Pull {
        repo: repo.to_owned(),
        number,
        title: wire::clip(&text("/title"), 300),
        author: text("/user/login"),
        url: text("/html_url"),
        head_sha,
        base_ref: text("/base/ref"),
        is_draft: value.get("draft").and_then(Value::as_bool).unwrap_or(false),
        updated_at: text("/updated_at"),
    })
}

pub fn target_id(repo: &str, number: i64) -> String {
    format!("{repo}#{number}")
}

fn pulls(call: &Call) -> Value {
    let state = &call.state;
    let repos: Vec<String> = serde_json::from_value(state["repos"].clone()).unwrap_or_default();
    let max_reviews = state.pointer("/settings/max_reviews").and_then(Value::as_u64).unwrap_or(2) as usize;
    let targets: Vec<Map<String, Value>> = serde_json::from_value(state["targets"].clone()).unwrap_or_default();
    let drafts: Vec<Map<String, Value>> = serde_json::from_value(state["drafts"].clone()).unwrap_or_default();
    let status: Option<String> = state["status_doc"].as_str().map(str::to_owned);

    let mut open: Vec<Pull> = Vec::new();
    let mut listed: Vec<&str> = Vec::new();
    let mut problems: Vec<String> = Vec::new();
    for (i, repo) in repos.iter().enumerate() {
        match wire::http(call.input, &format!("repo{i}")) {
            Ok(answer) if answer.ok() => match answer.json() {
                Some(Value::Array(items)) => {
                    listed.push(repo);
                    open.extend(items.iter().filter_map(|item| parse_pull(repo, item)));
                }
                _ => problems.push(format!("{repo}: GitHub's answer was not a list")),
            },
            Ok(answer) => problems.push(format!("{repo}: {}", answer.refusal())),
            Err(error) => problems.push(format!("{repo}: {error}")),
        }
    }

    let plan = plan(&targets, &drafts, &open, &listed, max_reviews, call);
    let mut writes = plan.writes;
    writes.truncate(MAX_WRITES - 1);
    let mut message = format!(
        "Checked {} of {} repositories: {} open pull requests, {} queued for review",
        listed.len(),
        repos.len(),
        open.len(),
        plan.commands.len()
    );
    if !problems.is_empty() {
        message.push_str(&format!(". {}", problems.join("; ")));
    }
    let level = if problems.is_empty() { "info" } else if listed.is_empty() { "error" } else { "warning" };
    writes.push(status_write(call, status.as_deref(), level, &message));
    let quiet = level == "info" && plan.commands.is_empty() && call.origin == "clock";
    let mut out = call.finish(plan.commands, level, &message, writes);
    if quiet {
        // A routine check that changed nothing adds no activity row.
        out["log"] = Value::Null;
    }
    out
}

pub struct Plan {
    pub writes: Vec<Value>,
    pub commands: Vec<Value>,
}

fn in_flight(stage: &str) -> bool {
    matches!(stage, "queued" | "verifying")
}

/// The writes and review commands one listing implies. Pure, so the rules
/// are testable: drafts of a moved head go stale before anything else, and
/// no more reviews run at once than the owner allows.
pub fn plan(targets: &[Map<String, Value>], drafts: &[Map<String, Value>], open: &[Pull], listed: &[&str], max_reviews: usize, call: &Call) -> Plan {
    let mut first = Vec::new();
    let mut rest = Vec::new();
    let mut commands = Vec::new();
    let by_id = |id: &str| targets.iter().find(|t| wire::text(t, "target_id") == id);

    let stale_drafts = |target_id: &str, head: Option<&str>, out: &mut Vec<Value>| {
        for draft in drafts.iter().filter(|d| wire::text(d, "target_id") == target_id) {
            if head != Some(wire::text(draft, "head_sha")) {
                out.push(wire::update("ReviewDraft", wire::text(draft, "_docID"), json!({ "status": "stale", "updated_at": call.now })));
            }
        }
    };

    let mut running = targets
        .iter()
        .filter(|t| in_flight(wire::text(t, "stage")))
        .filter(|t| {
            let queued = crate::time::parse(wire::text(t, "queued_at")).unwrap_or(0);
            call.now_ms.saturating_sub(queued) < STUCK_MS
        })
        .count();

    for target in targets.iter() {
        let id = wire::text(target, "target_id");
        let repo = wire::text(target, "repo");
        let doc = wire::text(target, "_docID");
        let stage = wire::text(target, "stage");
        if in_flight(stage) {
            let queued = crate::time::parse(wire::text(target, "queued_at")).unwrap_or(0);
            if call.now_ms.saturating_sub(queued) >= STUCK_MS {
                first.push(wire::update(
                    "ReviewTarget",
                    doc,
                    json!({ "stage": "failed", "stage_note": "the review did not finish", "failed_sha": wire::text(target, "head_sha"), "updated_at": call.now }),
                ));
            }
        }
        if wire::text(target, "pr_state") == "open" && listed.contains(&repo) && !open.iter().any(|p| target_id(&p.repo, p.number) == id) {
            stale_drafts(id, None, &mut first);
            first.push(wire::update("ReviewTarget", doc, json!({ "pr_state": "closed", "stage": "closed", "stage_note": "closed or merged", "updated_at": call.now })));
        }
    }

    let mut queue: Vec<(&Pull, Option<&Map<String, Value>>)> = Vec::new();
    for pull in open {
        let id = target_id(&pull.repo, pull.number);
        let fields = json!({
            "target_id": id,
            "repo": pull.repo,
            "number": pull.number,
            "title": pull.title,
            "author": pull.author,
            "url": pull.url,
            "head_sha": pull.head_sha,
            "base_ref": pull.base_ref,
            "is_draft": pull.is_draft,
            "pr_state": "open",
            "pr_updated_at": pull.updated_at,
        });
        match by_id(&id) {
            None => {
                let mut fields = fields;
                fields["stage"] = json!("idle");
                fields["updated_at"] = json!(call.now);
                rest.push(wire::insert("ReviewTarget", fields));
                queue.push((pull, None));
            }
            Some(target) => {
                let moved = wire::text(target, "head_sha") != pull.head_sha;
                if moved {
                    stale_drafts(&id, Some(&pull.head_sha), &mut first);
                }
                let changed = moved
                    || wire::text(target, "title") != pull.title
                    || wire::text(target, "pr_state") != "open"
                    || wire::flag(target, "is_draft") != pull.is_draft
                    || wire::text(target, "base_ref") != pull.base_ref;
                if changed {
                    let mut fields = fields;
                    fields["updated_at"] = json!(call.now);
                    let stage = wire::text(target, "stage");
                    if stage == "closed" || (moved && !in_flight(stage)) {
                        fields["stage"] = json!("idle");
                        fields["stage_note"] = json!(if moved { "new commits" } else { "reopened" });
                    }
                    rest.push(wire::update("ReviewTarget", wire::text(target, "_docID"), fields));
                }
                queue.push((pull, Some(target)));
            }
        }
    }

    for (pull, target) in queue {
        if running >= max_reviews {
            break;
        }
        if pull.is_draft {
            continue;
        }
        let eligible = match target {
            None => true,
            Some(t) => {
                !in_flight(wire::text(t, "stage"))
                    && wire::text(t, "reviewed_sha") != pull.head_sha
                    && wire::text(t, "failed_sha") != pull.head_sha
            }
        };
        if !eligible {
            continue;
        }
        let id = target_id(&pull.repo, pull.number);
        if let Some(t) = target {
            rest.push(wire::update(
                "ReviewTarget",
                wire::text(t, "_docID"),
                json!({ "stage": "queued", "stage_note": "waiting to be read", "queued_at": call.now, "head_sha": pull.head_sha, "updated_at": call.now }),
            ));
        } else if let Some(Value::Object(insert)) = rest.iter_mut().rev().find(|w| w["fields"]["target_id"] == json!(id)).map(|w| &mut w["fields"]) {
            insert.insert("stage".into(), json!("queued"));
            insert.insert("stage_note".into(), json!("waiting to be read"));
            insert.insert("queued_at".into(), json!(call.now));
        }
        commands.push(wire::command(call.child_id("review", &format!("{id}@{}", &pull.head_sha[..12])), "review", &id, "", "sync", &call.now, String::new()));
        running += 1;
    }

    first.extend(rest);
    Plan { writes: first, commands }
}

/// Re-review: the owner asks for the current head to be read again.
pub fn rereview(call: &Call) -> Value {
    if call.input.get("data_results").is_none() {
        return wire::data_round(
            vec![
                crate::settings::query(),
                wire::data_query("target", "ReviewTarget", json!({ "target_id": { "_eq": call.target_id } }), TARGET_FIELDS, 1),
            ],
            json!({ "step": "load" }),
        );
    }
    let settings = Settings::from_input(call.input).unwrap_or_else(|_| Settings::off());
    if !settings.enabled {
        return call.finish(Vec::new(), "warning", "Reviewer is off; turn it on to review", Vec::new());
    }
    let Some(target) = wire::rows(call.input, "target").ok().and_then(|rows| rows.into_iter().next()) else {
        return call.fail("no such pull request", Vec::new());
    };
    if !settings.allows(wire::text(&target, "repo")) {
        return call.fail("the repository is not allowlisted", Vec::new());
    }
    if wire::text(&target, "pr_state") != "open" {
        return call.fail("the pull request is not open", Vec::new());
    }
    if in_flight(wire::text(&target, "stage")) {
        return call.finish(Vec::new(), "info", "a review is already running", Vec::new());
    }
    let head = wire::text(&target, "head_sha");
    let writes = vec![wire::update(
        "ReviewTarget",
        wire::text(&target, "_docID"),
        json!({ "stage": "queued", "stage_note": "waiting to be read", "queued_at": call.now, "failed_sha": "", "updated_at": call.now }),
    )];
    let id = call.child_id("review", &format!("{}@{}", call.target_id, &head[..head.len().min(12)]));
    let command = wire::command(id, "review", &call.target_id, "", "page", &call.now, String::new());
    call.finish(vec![command], "info", "queued for review", writes)
}
