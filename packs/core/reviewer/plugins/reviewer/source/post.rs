//! Posting: the one path that writes to GitHub. It posts a draft the owner
//! approved (or auto-post approved within its limits) as a COMMENT or
//! REQUEST_CHANGES review on the exact commit it read, never APPROVE, and
//! only after re-reading the head.
use serde_json::{json, Value};

use crate::answers::Side;
use crate::markdown::Comment;
use crate::settings::Settings;
use crate::{wire, Call, NO_TOKEN};

const DRAFT_FIELDS: &[&str] = &[
    "_docID", "draft_id", "target_id", "repo", "number", "head_sha", "event", "body", "findings", "status", "posted_url",
];
const POSTABLE: &[&str] = &["draft", "approved", "failed"];

/// The review events this pack may send. APPROVE is not among them.
pub const EVENTS: &[&str] = &["COMMENT", "REQUEST_CHANGES"];

fn draft_query(call: &Call) -> Value {
    wire::data_query("draft", "ReviewDraft", json!({ "draft_id": { "_eq": call.draft_id } }), DRAFT_FIELDS, 1)
}

pub fn discard(call: &Call) -> Value {
    if call.input.get("data_results").is_none() {
        return wire::data_round(vec![draft_query(call)], json!({ "step": "load" }));
    }
    let Some(draft) = wire::rows(call.input, "draft").ok().and_then(|r| r.into_iter().next()) else {
        return call.fail("no such draft", Vec::new());
    };
    if !POSTABLE.contains(&wire::text(&draft, "status")) {
        return call.finish(Vec::new(), "info", &format!("the draft is already {}", wire::text(&draft, "status")), Vec::new());
    }
    let writes = vec![wire::update("ReviewDraft", wire::text(&draft, "_docID"), json!({ "status": "discarded", "updated_at": call.now }))];
    call.finish(Vec::new(), "info", "draft discarded", writes)
}

pub fn run(call: &Call) -> Value {
    match call.step() {
        "start" => {
            let today = crate::time::iso(crate::time::day_start(call.now_ms));
            wire::data_round(
                vec![
                    crate::settings::query(),
                    draft_query(call),
                    wire::data_query("posted_today", "ReviewDraft", json!({ "status": { "_eq": "posted" }, "posted_at": { "_ge": today } }), &["_docID"], 100),
                ],
                json!({ "step": "load" }),
            )
        }
        "load" => load(call),
        "head" => head(call),
        "posted" => posted(call),
        other => call.fail(&format!("post has no step {other:?}"), Vec::new()),
    }
}

fn set_draft(doc: &str, status: &str, call: &Call, extra: Value) -> Value {
    let mut fields = json!({ "status": status, "updated_at": call.now });
    if let (Some(fields), Some(extra)) = (fields.as_object_mut(), extra.as_object()) {
        fields.extend(extra.clone());
    }
    wire::update("ReviewDraft", doc, fields)
}

fn load(call: &Call) -> Value {
    let settings = Settings::from_input(call.input).unwrap_or_else(|_| Settings::off());
    let Some(draft) = wire::rows(call.input, "draft").ok().and_then(|r| r.into_iter().next()) else {
        return call.fail("no such draft", Vec::new());
    };
    let status = wire::text(&draft, "status");
    if status == "posted" {
        return call.finish(Vec::new(), "info", &format!("already posted: {}", wire::text(&draft, "posted_url")), Vec::new());
    }
    if !POSTABLE.contains(&status) {
        return call.fail(&format!("a {status} draft is not posted"), Vec::new());
    }
    let repo = wire::text(&draft, "repo");
    if !settings.allows(repo) {
        return call.fail("the repository is not allowlisted", Vec::new());
    }
    if call.origin == "auto" {
        let posted_today = wire::rows(call.input, "posted_today").map(|r| r.len()).unwrap_or(usize::MAX);
        if !settings.enabled || !settings.auto_post || status != "approved" {
            let doc = wire::text(&draft, "_docID");
            return call.finish(Vec::new(), "info", "auto-post is off; the draft waits for the owner", vec![set_draft(doc, "draft", call, json!({}))]);
        }
        if posted_today >= settings.daily_post_limit {
            let doc = wire::text(&draft, "_docID");
            return call.finish(Vec::new(), "warning", "the daily auto-post limit is reached; the draft waits for the owner", vec![set_draft(doc, "draft", call, json!({}))]);
        }
    }
    let Some(token) = call.token.as_deref() else {
        return call.fail(NO_TOKEN, Vec::new());
    };
    let number = wire::int(&draft, "number");
    wire::http_round(
        vec![wire::github_get("pull", &format!("/repos/{repo}/pulls/{number}"), token), wire::github_get("user", "/user", token)],
        json!({ "step": "head", "draft": draft }),
    )
}

/// The review GitHub receives. The event is the program's: REQUEST_CHANGES
/// only for a draft with blockers on someone else's pull request, sent by
/// the owner's own click; everything else is a COMMENT.
pub fn review_request(draft: &serde_json::Map<String, Value>, own_pull: bool, by_owner: bool, inline: bool) -> Value {
    let comments: Vec<Comment> = serde_json::from_str(wire::text(draft, "findings")).unwrap_or_default();
    let wants_changes = wire::text(draft, "event") == "REQUEST_CHANGES";
    let event = if wants_changes && by_owner && !own_pull { "REQUEST_CHANGES" } else { "COMMENT" };
    debug_assert!(EVENTS.contains(&event));
    let mut body = wire::text(draft, "body").to_owned();
    let mut inline_comments = Vec::new();
    for c in &comments {
        if inline {
            let side = match c.side {
                Side::Right => "RIGHT",
                Side::Left => "LEFT",
            };
            let mut comment = json!({ "path": c.path, "line": c.line, "side": side, "body": c.body });
            if let Some(start) = c.start_line {
                comment["start_line"] = json!(start);
                comment["start_side"] = json!(side);
            }
            inline_comments.push(comment);
        } else {
            body.push_str(&format!("\n\n**{}** (`{}:{}`)\n\n{}", c.title, c.path, c.line, c.body));
        }
    }
    json!({
        "commit_id": wire::text(draft, "head_sha"),
        "event": event,
        "body": body,
        "comments": inline_comments,
    })
}

fn head(call: &Call) -> Value {
    let draft = call.state["draft"].as_object().cloned().unwrap_or_default();
    let doc = wire::text(&draft, "_docID").to_owned();
    let pull = match wire::http(call.input, "pull") {
        Ok(answer) if answer.ok() => answer.json().unwrap_or(Value::Null),
        Ok(answer) => return call.fail(&answer.refusal(), vec![set_draft(&doc, "failed", call, json!({ "error": answer.refusal() }))]),
        Err(error) => return call.fail(&error, vec![set_draft(&doc, "failed", call, json!({ "error": error }))]),
    };
    let head_now = pull.pointer("/head/sha").and_then(Value::as_str).unwrap_or_default();
    if pull.get("state").and_then(Value::as_str) != Some("open") {
        return call.finish(Vec::new(), "warning", "the pull request is closed; the draft is stale", vec![set_draft(&doc, "stale", call, json!({}))]);
    }
    if head_now != wire::text(&draft, "head_sha") {
        let message = format!("the head moved to {} since this draft was written; it is stale and was not posted", &head_now[..head_now.len().min(12)]);
        return call.finish(Vec::new(), "warning", &message, vec![set_draft(&doc, "stale", call, json!({ "error": message }))]);
    }
    let login = wire::http(call.input, "user").ok().and_then(|a| a.json()).and_then(|u| u["login"].as_str().map(str::to_ascii_lowercase));
    let author = pull.pointer("/user/login").and_then(Value::as_str).map(str::to_ascii_lowercase);
    // Without knowing who the token is, assume the pull request is its own.
    let own = login.is_none() || login == author;
    let Some(token) = call.token.as_deref() else {
        return call.fail(NO_TOKEN, Vec::new());
    };
    let repo = wire::text(&draft, "repo");
    let number = wire::int(&draft, "number");
    let body = review_request(&draft, own, call.origin == "page", true);
    let path = format!("/repos/{repo}/pulls/{number}/reviews");
    let mut state = call.state.clone();
    state["step"] = json!("posted");
    state["own"] = json!(own);
    state["inline"] = json!(true);
    wire::http_round(vec![wire::github_post("review", &path, token, &body)], state)
}

fn posted(call: &Call) -> Value {
    let draft = call.state["draft"].as_object().cloned().unwrap_or_default();
    let doc = wire::text(&draft, "_docID").to_owned();
    let inline = call.state["inline"].as_bool().unwrap_or(true);
    let answer = match wire::http(call.input, "review") {
        Ok(answer) => answer,
        Err(error) => return call.fail(&error, vec![set_draft(&doc, "failed", call, json!({ "error": error }))]),
    };
    if answer.ok() {
        let url = answer.json().and_then(|v| v["html_url"].as_str().map(str::to_owned)).unwrap_or_default();
        let note = if inline { "posted" } else { "posted with the comments in the body (GitHub refused their lines)" };
        return call.finish(Vec::new(), "info", &format!("{note}: {url}"), vec![set_draft(&doc, "posted", call, json!({ "posted_url": url, "posted_at": call.now, "error": "" }))]);
    }
    // GitHub refuses a review whose comment lines it cannot place; the
    // comments then go into the body rather than onto unchecked lines.
    if answer.status == 422 && inline && !serde_json::from_str::<Vec<Value>>(wire::text(&draft, "findings")).unwrap_or_default().is_empty() {
        let Some(token) = call.token.as_deref() else {
            return call.fail(NO_TOKEN, Vec::new());
        };
        let own = call.state["own"].as_bool().unwrap_or(true);
        let body = review_request(&draft, own, call.origin == "page", false);
        let path = format!("/repos/{}/pulls/{}/reviews", wire::text(&draft, "repo"), wire::int(&draft, "number"));
        let mut state = call.state.clone();
        state["inline"] = json!(false);
        return wire::http_round(vec![wire::github_post("review", &path, token, &body)], state);
    }
    let refusal = answer.refusal();
    call.fail(&format!("GitHub did not take the review: {refusal}"), vec![set_draft(&doc, "failed", call, json!({ "error": refusal }))])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(event: &str) -> serde_json::Map<String, Value> {
        json!({
            "head_sha": "a".repeat(40),
            "event": event,
            "body": "Summary.",
            "findings": serde_json::to_string(&json!([{ "path": "src/a.rs", "line": 9, "start_line": 7, "side": "RIGHT", "severity": "blocker", "title": "T", "body": "B" }])).unwrap(),
        })
        .as_object()
        .cloned()
        .unwrap()
    }

    #[test]
    fn never_approves_and_never_requests_changes_on_the_owners_own_pull() {
        for (event, own, by_owner, want) in [
            ("REQUEST_CHANGES", false, true, "REQUEST_CHANGES"),
            ("REQUEST_CHANGES", true, true, "COMMENT"),
            ("REQUEST_CHANGES", false, false, "COMMENT"),
            ("APPROVE", false, true, "COMMENT"),
            ("COMMENT", false, true, "COMMENT"),
        ] {
            assert_eq!(review_request(&draft(event), own, by_owner, true)["event"], want, "{event} own={own} by_owner={by_owner}");
        }
    }

    #[test]
    fn comments_land_on_their_lines_or_in_the_body() {
        let inline = review_request(&draft("COMMENT"), false, true, true);
        assert_eq!(inline["comments"][0]["start_line"], 7);
        assert_eq!(inline["commit_id"], "a".repeat(40));
        let folded = review_request(&draft("COMMENT"), false, true, false);
        assert_eq!(folded["comments"], json!([]));
        assert!(folded["body"].as_str().unwrap().contains("**T** (`src/a.rs:9`)"));
    }
}
