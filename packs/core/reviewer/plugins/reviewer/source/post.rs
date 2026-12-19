//! Posting: the one path that writes to GitHub. It posts a draft the owner
//! approved (or auto-post approved within its limits) as a COMMENT or
//! REQUEST_CHANGES review on the exact commit it read, never APPROVE, and
//! only after re-reading the head.
use serde_json::{json, Value};

use crate::answers::Side;
use crate::markdown::Comment;
use crate::config::Settings;
use crate::{wire, Call, NO_TOKEN};

const DRAFT_FIELDS: &[&str] = &[
    "_docID", "draft_id", "target_id", "repo", "number", "head_sha", "event", "body", "findings", "coverage", "status", "posted_url",
];
const POSTABLE: &[&str] = &["draft", "approved", "failed"];

/// The review events this pack may send. APPROVE is not among them.
pub const EVENTS: &[&str] = &["COMMENT", "REQUEST_CHANGES"];

fn draft_query(call: &Call) -> Value {
    wire::data_query("draft", "ReviewDraft", json!({ "draft_id": { "_eq": call.draft_id } }), DRAFT_FIELDS, 1)
}

pub fn run(call: &Call) -> Value {
    match call.step() {
        "start" => {
            let today = crate::time::iso(crate::time::day_start(call.now_ms));
            wire::data_round(
                vec![
                    crate::config::query(),
                    draft_query(call),
                    wire::data_query("posted_today", "ReviewDraft", json!({ "status": { "_eq": "posted" }, "posted_at": { "_ge": today }, "posted_by": { "_eq": "auto" } }), &["_docID"], 200),
                    crate::target::query(&call.target_id),
                    crate::record::query(&call.draft_id),
                ],
                json!({ "step": "load" }),
            )
        }
        "load" => load(call),
        "snapshot" => snapshot(call),
        "files" => files(call),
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
    let (settings, refused) = Settings::from_input(call.input);
    if let Some(error) = refused {
        return call.fail(&error, Vec::new());
    }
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
        let mode = settings.repo(repo).map(|r| r.text("autopost").to_owned()).unwrap_or_default();
        let own = crate::wire::rows(call.input, "target").ok().and_then(|r| r.into_iter().next()).is_some_and(|t| wire::flag(&t, "own"));
        if !settings.enabled || !settings.flag("auto_post") || status != "approved" || mode == "off" || (mode == "own" && !own) {
            let doc = wire::text(&draft, "_docID");
            return call.finish(Vec::new(), "info", "automatic posting is off for this pull request; the draft waits for the owner", vec![set_draft(doc, "draft", call, json!({}))]);
        }
        if posted_today >= settings.usize("daily_post_limit") {
            let doc = wire::text(&draft, "_docID");
            return call.finish(Vec::new(), "warning", "the daily auto-post limit is reached; the draft waits for the owner", vec![set_draft(doc, "draft", call, json!({}))]);
        }
    }
    let Some(token) = call.token.as_deref() else {
        return call.fail(NO_TOKEN, Vec::new());
    };
    let mut number = wire::int(&draft, "number");
    if number == 0 {
        // A local review: it goes to the pull request the owner names, and
        // only as what that pull request turns out to be.
        if call.origin != "page" {
            return call.fail("a local review is posted only by the owner", Vec::new());
        }
        let Some(record) = wire::rows(call.input, "record").ok().and_then(|r| r.into_iter().next()) else {
            return call.fail("this draft has no local review record", Vec::new());
        };
        if wire::text(&record, "repo") != repo || wire::text(&record, "draft_id") != call.draft_id
            || wire::text(&record, "target_id") != wire::text(&draft, "target_id")
        {
            return call.fail("the local record belongs to a different draft or repository", Vec::new());
        }
        if !wire::flag(&record, "verified") {
            return call.fail("the local review is not verified; check it again before posting", Vec::new());
        }
        if let Some(problem) = crate::record::integrity(&record) {
            return call.fail(&problem, Vec::new());
        }
        number = call.payload_json()["number"].as_i64().unwrap_or(0);
        if number <= 0 {
            return call.fail("name the pull request to post this local review on", Vec::new());
        }
        let requests = vec![wire::github_get("pull", &format!("/repos/{repo}/pulls/{number}"), token)];
        let mut draft = draft;
        draft.insert("number".into(), json!(number));
        return wire::http_round(requests, json!({ "step": "snapshot", "draft": draft, "record": record, "receipt_requested": call.payload_json()["receipt"] == true, "auto_request_changes": false }));
    }
    wire::http_round(
        vec![wire::github_get("pull", &format!("/repos/{repo}/pulls/{number}"), token), wire::github_get("user", "/user", token)],
        json!({ "step": "head", "draft": draft, "auto_request_changes": settings.flag("autopost_request_changes") }),
    )
}

/// The review GitHub receives. The event is the program's: REQUEST_CHANGES
/// only for a draft with blockers on someone else's pull request, sent by
/// the owner's own click or by an automatic post the owner allowed to
/// request changes; everything else is a COMMENT. APPROVE is never sent.
pub fn review_request(draft: &serde_json::Map<String, Value>, own_pull: bool, may_request_changes: bool, inline: bool) -> Value {
    let parsed = serde_json::from_str::<Vec<Comment>>(wire::text(draft, "findings"));
    let wants_changes = wire::text(draft, "event") == "REQUEST_CHANGES";
    let event = if wants_changes && may_request_changes && !own_pull { "REQUEST_CHANGES" } else { "COMMENT" };
    debug_assert!(EVENTS.contains(&event));
    let mut body = wire::text(draft, "body").to_owned();
    if let (Ok(comments), Ok(coverage)) = (&parsed, serde_json::from_str(wire::text(draft, "coverage"))) {
        body = format!("{}\n\n{body}", crate::overview::render(comments, &coverage));
    }
    let comments = parsed.unwrap_or_default();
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

// Bracket the paginated file list with reads of both ends of the PR.
// GitHub serves these pages by PR number, not by immutable revision.
fn snapshot(call: &Call) -> Value {
    let Some(token) = call.token.as_deref() else { return call.fail(NO_TOKEN, Vec::new()) };
    let Some(pull) = wire::http(call.input, "pull").ok().filter(|r| r.ok()).and_then(|r| r.json()) else {
        return call.fail("could not read the pull request before checking its files", Vec::new());
    };
    let Some(count @ 1..=300) = pull["changed_files"].as_u64() else {
        return call.fail("local posting requires a complete list of 1 to 300 changed files", Vec::new());
    };
    let draft = &call.state["draft"];
    let repo = draft["repo"].as_str().unwrap_or_default();
    let number = &draft["number"];
    let mut requests: Vec<_> = (1..=count.div_ceil(100)).map(|page| {
        wire::github_get(&format!("files{page}"), &format!("/repos/{repo}/pulls/{number}/files?per_page=100&page={page}"), token)
    }).collect();
    if call.state["receipt_requested"] == true {
        let base = pull["base"]["sha"].as_str().unwrap_or_default();
        let head = pull["head"]["sha"].as_str().unwrap_or_default();
        if !crate::local::is_sha(base) || !crate::local::is_sha(head) {
            return call.fail("the pull request has no valid base or head", Vec::new());
        }
        requests.push(wire::github_get("compare", &format!("/repos/{repo}/compare/{base}...{head}?per_page=1"), token));
    }
    let mut state = call.state.clone();
    state["step"] = json!("files");
    state["snapshot"] = json!([pull["head"]["sha"], pull["base"]["sha"], count]);
    wire::http_round(requests, state)
}

fn files(call: &Call) -> Value {
    let Some(token) = call.token.as_deref() else { return call.fail(NO_TOKEN, Vec::new()) };
    if call.state["receipt_requested"] == true {
        let comparison = wire::http(call.input, "compare").ok().filter(|r| r.ok()).and_then(|r| r.json());
        let base = comparison.as_ref().and_then(|c| c["merge_base_commit"]["sha"].as_str());
        if base.is_none() || base != call.state["record"]["base_sha"].as_str() {
            return call.fail("could not confirm the reviewed merge base; update local history and review again", Vec::new());
        }
    }
    let count = call.state["snapshot"][2].as_u64().unwrap_or_default();
    let mut files = Vec::new();
    for page in 1..=count.div_ceil(100) {
        let rows = wire::http(call.input, &format!("files{page}")).ok().filter(|r| r.ok()).and_then(|r| r.json());
        let Some(rows) = rows.as_ref().and_then(Value::as_array) else {
            return call.fail("could not read the complete pull request file list", Vec::new());
        };
        if rows.len() as u64 != (count - (page - 1) * 100).min(100) {
            return call.fail("the pull request file count changed during verification", Vec::new());
        }
        for row in rows {
            let mut file = json!({"filename": row["filename"], "status": row["status"], "sha": row["sha"]});
            if let Some(previous) = row.get("previous_filename") {
                file["previous_filename"] = previous.clone();
            }
            files.push(file);
        }
    }
    let draft = &call.state["draft"];
    let repo = draft["repo"].as_str().unwrap_or_default();
    let number = &draft["number"];
    let mut state = call.state.clone();
    state["step"] = json!("head");
    state["files"] = Value::Array(files);
    wire::http_round(vec![wire::github_get("pull", &format!("/repos/{repo}/pulls/{number}"), token), wire::github_get("user", "/user", token)], state)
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
    let mut draft = draft;
    let mut inline = true;
    let mut record_writes = Vec::new();
    let mut receipt = None;
    if let Some(record) = call.state["record"].as_object() {
        if !crate::local::is_sha(head_now) || pull["number"] != draft["number"]
            || call.state["snapshot"] != json!([head_now, pull["base"]["sha"], pull["changed_files"]])
        {
            return call.fail("the pull request moved during verification; check it again", Vec::new());
        }
        let files = call.state["files"].as_array().map(Vec::as_slice).unwrap_or_default();
        let local = crate::record::state_of(record);
        let found = crate::local::pull_match(&local, head_now, files);
        if call.state["receipt_requested"] == true {
            if found == "differs" {
                return call.fail("the changed files differ from the local review; review again before sharing a receipt", Vec::new());
            }
            // Inline comments are independently editable. Keep the findings
            // in the review body so one digest covers all submitted text.
            inline = false;
            receipt = Some((local, wire::text(record, "record_hash")));
        }
        record_writes.push(wire::update("LocalReview", wire::text(record, "_docID"), json!({ "pr_number": wire::int(&draft, "number"), "pr_head_sha": head_now, "pr_match": found, "updated_at": call.now })));
        if found == "differs" {
            // The pull request is not what was read: the notes go as
            // commentary in the body, never as comments on its lines.
            inline = false;
            draft.remove("coverage");
            let note = format!(
                "These notes come from a review of a local state of this change that differs from the pull request's head `{}`; line references may not match.\n\n{}",
                &head_now[..head_now.len().min(12)],
                wire::text(&draft, "body")
            );
            draft.insert("body".into(), json!(note));
            draft.insert("event".into(), json!("COMMENT"));
        }
        draft.insert("head_sha".into(), json!(head_now));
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
    let may = call.origin == "page" || (call.origin == "auto" && call.state["auto_request_changes"].as_bool() == Some(true));
    let mut body = review_request(&draft, own, may, inline);
    if let Some((local, digest)) = &receipt {
        if let Err(error) = crate::receipt::attach(&mut body, local, digest) {
            return call.fail(error, Vec::new());
        }
    }
    let path = format!("/repos/{repo}/pulls/{number}/reviews");
    let mut state = call.state.clone();
    state["step"] = json!("posted");
    state["with_receipt"] = json!(receipt.is_some());
    state["own"] = json!(own);
    state["inline"] = json!(inline);
    state["draft"] = Value::Object(draft.clone());
    state["record_writes"] = Value::Array(record_writes);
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
        let note = if call.state["with_receipt"] == true { "posted with a review receipt" } else if inline { "posted" } else { "posted with the comments in the body (GitHub refused their lines)" };
        let mut writes = vec![set_draft(&doc, "posted", call, json!({ "number": wire::int(&draft, "number"), "posted_url": url, "posted_at": call.now, "posted_by": if call.origin == "auto" { "auto" } else { "owner" }, "error": "" }))];
        writes.extend(call.state["record_writes"].as_array().cloned().unwrap_or_default());
        return call.finish(Vec::new(), "info", &format!("{note}: {url}"), writes);
    }
    // GitHub refuses a review whose comment lines it cannot place; the
    // comments then go into the body rather than onto unchecked lines.
    if answer.status == 422 && inline && !serde_json::from_str::<Vec<Value>>(wire::text(&draft, "findings")).unwrap_or_default().is_empty() {
        let Some(token) = call.token.as_deref() else {
            return call.fail(NO_TOKEN, Vec::new());
        };
        let own = call.state["own"].as_bool().unwrap_or(true);
        let may = call.origin == "page" || (call.origin == "auto" && call.state["auto_request_changes"].as_bool() == Some(true));
        let body = review_request(&draft, own, may, false);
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
    fn overview_tracks_kept_comments_and_never_discloses_private_coverage() {
        let mut draft = draft("COMMENT");
        let mut scope = json!({"mode":"local", "complete":true, "skipped":[], "limitations":[], "beyond":[]});
        draft.insert("coverage".into(), json!(scope.to_string()));
        let review = review_request(&draft, false, true, true);
        assert!(review["body"].as_str().unwrap().starts_with("### Review priority · 4/5"));
        assert_eq!(review["event"], "COMMENT");
        let mut comments: Vec<Value> = serde_json::from_str(wire::text(&draft, "findings")).unwrap();
        comments.push(comments[0].clone());
        draft.insert("findings".into(), json!(serde_json::to_string(&comments).unwrap()));
        let folded = review_request(&draft, false, true, false);
        let body = folded["body"].as_str().unwrap();
        assert!(body.contains("5/5 · Multiple blockers"));
        assert!(body.contains("| **2** | 0 | 0 | 1 |"));
        scope["skipped"] = json!(["private/untouched"]);
        draft.insert("coverage".into(), json!(scope.to_string()));
        draft.insert("findings".into(), json!("[]"));
        let partial = review_request(&draft, false, true, true);
        let text = partial["body"].as_str().unwrap();
        assert!(text.contains("Unscored"));
        assert!(!text.contains("private/untouched"));
        draft.remove("coverage");
        assert_eq!(review_request(&draft, false, true, true)["body"], "Summary.");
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
