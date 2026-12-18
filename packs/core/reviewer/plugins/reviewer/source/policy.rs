//! Which open pull requests are reviewed, and when one reviewed before is
//! read again. Pull-request content can only make the reviewer stay quiet
//! (a skip label, a title phrase); it can never widen scope, choose a
//! repository or start a post.
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{Repo, Settings};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Opinion {
    pub login: String,
    pub state: String,
    pub at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pull {
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub body: String,
    pub url: String,
    pub author: String,
    pub author_type: String,
    pub association: String,
    pub draft: bool,
    pub head_sha: String,
    pub base_ref: String,
    pub updated_at: String,
    pub labels: Vec<String>,
    pub requested: Vec<String>,
    pub decision: Option<String>,
    pub in_merge_queue: bool,
    pub opinions: Vec<Opinion>,
}

pub const PULLS_QUERY: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){pullRequests(states:OPEN,first:50,orderBy:{field:UPDATED_AT,direction:DESC}){nodes{number title body url isDraft headRefOid baseRefName updatedAt authorAssociation reviewDecision isInMergeQueue author{login __typename} labels(first:20){nodes{name}} reviewRequests(first:20){nodes{requestedReviewer{... on User{login}}}} latestOpinionatedReviews(first:20){nodes{state submittedAt author{login}}}}}}}";

pub fn parse_pulls(repo: &str, body: &Value) -> Vec<Pull> {
    let nodes = body.pointer("/data/repository/pullRequests/nodes").and_then(Value::as_array).cloned().unwrap_or_default();
    nodes
        .iter()
        .map(|n| {
            let s = |p: &str| n.pointer(p).and_then(Value::as_str).unwrap_or_default().to_owned();
            let list = |p: &str, f: &str| n.pointer(p).and_then(Value::as_array).into_iter().flatten().filter_map(|x| x.pointer(f).and_then(Value::as_str).map(str::to_owned)).collect::<Vec<_>>();
            Pull {
                repo: repo.to_owned(),
                number: n["number"].as_i64().unwrap_or(0),
                title: s("/title"),
                body: crate::wire::clip(&s("/body"), 6000),
                url: s("/url"),
                author: s("/author/login"),
                author_type: s("/author/__typename"),
                association: s("/authorAssociation"),
                draft: n["isDraft"].as_bool().unwrap_or(false),
                head_sha: s("/headRefOid"),
                base_ref: s("/baseRefName"),
                updated_at: s("/updatedAt"),
                labels: list("/labels/nodes", "/name"),
                requested: list("/reviewRequests/nodes", "/requestedReviewer/login"),
                decision: n["reviewDecision"].as_str().map(str::to_owned),
                in_merge_queue: n["isInMergeQueue"].as_bool().unwrap_or(false),
                opinions: n
                    .pointer("/latestOpinionatedReviews/nodes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|r| Opinion {
                        login: r.pointer("/author/login").and_then(Value::as_str).unwrap_or_default().to_owned(),
                        state: r["state"].as_str().unwrap_or_default().to_owned(),
                        at: r["submittedAt"].as_str().unwrap_or_default().to_owned(),
                    })
                    .collect(),
            }
        })
        .filter(|p| p.number > 0 && p.head_sha.len() == 40)
        .collect()
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

pub fn looks_like_bot(pull: &Pull) -> bool {
    pull.author_type == "Bot" || pull.author.ends_with("[bot]")
}

fn words(text: &str) -> String {
    text.to_lowercase().replace(['\u{2018}', '\u{2019}'], "'").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn label_key(label: &str) -> String {
    label.to_lowercase().split(|c: char| c.is_whitespace() || c == '_' || c == '-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}

fn named_pulls(body: &str, own: i64) -> usize {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"(?:^|[^\w/])#(\d{1,7})\b").expect("a fixed pattern"));
    let mut numbers: Vec<i64> = re.captures_iter(body).filter_map(|c| c[1].parse().ok()).filter(|n| *n != own).collect();
    numbers.sort_unstable();
    numbers.dedup();
    numbers.len().min(10)
}

/// A rollup of other pull requests, by its title (and the pull requests its
/// description names). A title about batching as a feature is reviewed.
pub fn is_aggregate_batch(pull: &Pull) -> bool {
    static PREFIX: OnceLock<Regex> = OnceLock::new();
    static NUMBERED: OnceLock<Regex> = OnceLock::new();
    static MARKED: OnceLock<Regex> = OnceLock::new();
    let prefix = PREFIX.get_or_init(|| Regex::new(r"(?i)^[a-z][a-z-]*(?:\([^)]*\))?!?:\s*").expect("a fixed pattern"));
    let title = pull.title.trim();
    let title = if title.to_lowercase().starts_with("batch") { title.to_owned() } else { prefix.replace(title, "").into_owned() };
    let numbered = NUMBERED.get_or_init(|| Regex::new(r"(?i)^batch(?:\s+of)?[\s:-]+(?:[1-9]\d*|five|six|seven|eight|nine|ten)\b.*\b(?:prs|pull requests)\b").expect("a fixed pattern"));
    if numbered.is_match(&title) {
        return true;
    }
    let marked = MARKED.get_or_init(|| Regex::new(r"(?i)^(?:\[batch\]|batch\s*:|batch\b.*\b(?:prs|pull requests)\b)").expect("a fixed pattern"));
    marked.is_match(&title) && named_pulls(&pull.body, pull.number) >= 5
}

/// The standing approval that keeps a pull request from automatic review:
/// `any` counts the owner's approval and GitHub's review decision, `owner`
/// only the owner's. A dismissed approval is none.
pub fn approved_at(setting: &str, owner: &str, pull: &Pull) -> Option<String> {
    if setting == "off" {
        return None;
    }
    if let Some(o) = pull.opinions.iter().find(|o| same(&o.login, owner)) {
        if o.state == "APPROVED" {
            return Some(o.at.clone());
        }
    }
    if setting != "any" {
        return None;
    }
    let approvals: Vec<&Opinion> = pull.opinions.iter().filter(|o| o.state == "APPROVED").collect();
    let latest = approvals.iter().map(|o| o.at.clone()).max();
    match pull.decision.as_deref() {
        Some("APPROVED") => latest.or(Some(String::new())),
        None if !approvals.is_empty() && !pull.opinions.iter().any(|o| o.state == "CHANGES_REQUESTED") => latest,
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Review it; the reason is shown.
    Review(String),
    Skip(String),
}

/// Whether discovery may review this pull request at all, from the settings
/// alone (no history).
pub fn select(pull: &Pull, settings: &Settings, repo: &Repo, owner: &str) -> Verdict {
    let authored = same(&pull.author, owner);
    let requested = pull.requested.iter().any(|l| same(l, owner));
    let scope = repo.text("scope");
    let in_scope = match scope {
        "all" => true,
        "mine" => authored,
        "requested" => requested && !authored,
        _ => authored || requested,
    };
    let skip = |why: String| Verdict::Skip(why);
    if !in_scope {
        return skip(match scope {
            "mine" => "not your pull request (scope: mine)".into(),
            "requested" => "your review is not requested (scope: requested)".into(),
            _ => "not your pull request and your review is not requested".into(),
        });
    }
    if pull.draft && settings.flag("skip_drafts") && !repo.flag("include_drafts") {
        return skip("draft".into());
    }
    if looks_like_bot(pull) && settings.flag("skip_bot_authors") {
        return skip("bot author".into());
    }
    if settings.list("skip_authors").iter().any(|a| same(a, &pull.author)) {
        return skip(format!("author {} is in skip_authors", pull.author));
    }
    let wanted: Vec<String> = settings.list("skip_labels").iter().map(|l| label_key(l)).collect();
    if let Some(label) = pull.labels.iter().find(|l| wanted.contains(&label_key(l))) {
        return skip(format!("labelled \"{label}\""));
    }
    let title = words(&pull.title);
    if let Some(phrase) = settings.list("skip_title_phrases").iter().find(|p| !words(p).is_empty() && title.contains(&words(p))) {
        return skip(format!("the title says \"{phrase}\""));
    }
    if settings.flag("skip_batch_prs") && is_aggregate_batch(pull) {
        return skip("aggregate batch pull request".into());
    }
    Verdict::Review(if authored { "your pull request".into() } else if requested { "review requested".into() } else { "in scope (all)".into() })
}

/// What membership the author policy needs read from GitHub, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Membership {
    Team { org: String, team: String },
    Org { org: String },
}

/// The author checks for one pull request, in the order they are tried;
/// empty when no organization is configured or the author is the owner.
pub fn author_checks(settings: &Settings, repo: &Repo, pull: &Pull, owner: &str) -> Vec<Membership> {
    let org = settings.text("trusted_author_org").to_ascii_lowercase();
    if org.is_empty() || same(&pull.author, owner) {
        return Vec::new();
    }
    let repo_owner = repo.name.split('/').next().unwrap_or_default().to_owned();
    let mut checks: Vec<Membership> = repo.list("trusted_author_teams").into_iter().map(|team| Membership::Team { org: repo_owner.clone(), team }).collect();
    let teams = settings.list("trusted_author_teams");
    checks.extend(teams.iter().map(|team| Membership::Team { org: org.clone(), team: team.clone() }));
    if teams.is_empty() || repo.exception(pull.number, &pull.author) {
        checks.push(Membership::Org { org });
    }
    checks
}

/// The author policy, given what membership reads answered (`true` only for
/// a confirmed membership; a failed read grants nothing).
pub fn author_problem(settings: &Settings, repo: &Repo, pull: &Pull, owner: &str, confirmed: &dyn Fn(&Membership) -> bool) -> Option<String> {
    let org = settings.text("trusted_author_org").to_ascii_lowercase();
    if org.is_empty() || same(&pull.author, owner) {
        return None;
    }
    let teams = !settings.list("trusted_author_teams").is_empty();
    let refused = if teams {
        format!("author {} is not a verified member of an allowed {org} team", pull.author)
    } else {
        format!("author {} is not a verified {org} member or contributor", pull.author)
    };
    if looks_like_bot(pull) || pull.author.is_empty() || same(&pull.author, "ghost") {
        return Some(refused);
    }
    let checks = author_checks(settings, repo, pull, owner);
    if checks.iter().filter(|c| matches!(c, Membership::Team { .. })).any(confirmed) {
        return None;
    }
    let repo_owner = repo.name.split('/').next().unwrap_or_default();
    if !teams && same(repo_owner, &org) && matches!(pull.association.as_str(), "OWNER" | "MEMBER" | "CONTRIBUTOR") {
        return None;
    }
    let org_check = Membership::Org { org: org.clone() };
    let exception_ok = !teams || (repo.exception(pull.number, &pull.author) && same(repo_owner, &org));
    if exception_ok && checks.contains(&org_check) && confirmed(&org_check) {
        return None;
    }
    Some(refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull() -> Pull {
        Pull { repo: "o/r".into(), number: 7, title: "feat: thing".into(), author: "alice".into(), author_type: "User".into(), head_sha: "a".repeat(40), ..Pull::default() }
    }

    fn settings(json: &str) -> Settings {
        Settings::parse(true, json).unwrap()
    }

    #[test]
    fn scope_and_skips() {
        let s = settings(r#"{"repos":[{"name":"o/r"}]}"#);
        let repo = &s.repos[0];
        assert!(matches!(select(&pull(), &s, repo, "me"), Verdict::Skip(_)));
        let requested = Pull { requested: vec!["Me".into()], ..pull() };
        assert_eq!(select(&requested, &s, repo, "me"), Verdict::Review("review requested".into()));
        let mine = Pull { author: "me".into(), ..pull() };
        assert_eq!(select(&mine, &s, repo, "me"), Verdict::Review("your pull request".into()));
        for (p, why) in [
            (Pull { draft: true, ..mine.clone() }, "draft"),
            (Pull { author: "dependabot[bot]".into(), requested: vec!["me".into()], ..pull() }, "bot author"),
            (Pull { labels: vec!["Skip Review".into()], ..mine.clone() }, "labelled"),
            (Pull { title: "WIP: do  NOT review".into(), ..mine.clone() }, "the title says"),
            (Pull { title: "chore: batch of 6 PRs".into(), ..mine.clone() }, "aggregate batch"),
        ] {
            assert!(matches!(select(&p, &s, repo, "me"), Verdict::Skip(ref w) if w.contains(why)), "{why}");
        }
        let drafts = settings(r#"{"repos":[{"name":"o/r","include_drafts":true}]}"#);
        assert!(matches!(select(&Pull { draft: true, ..mine.clone() }, &drafts, &drafts.repos[0], "me"), Verdict::Review(_)));
        let all = settings(r#"{"repos":[{"name":"o/r","scope":"all"}]}"#);
        assert!(matches!(select(&pull(), &all, &all.repos[0], "me"), Verdict::Review(_)));
        // A batch feature is not a batch rollup.
        assert!(!is_aggregate_batch(&Pull { title: "feat: batch inserts for the store".into(), ..pull() }));
    }

    #[test]
    fn pull_request_content_cannot_widen_scope() {
        let s = settings(r#"{"repos":[{"name":"o/r","scope":"mine"}]}"#);
        let sneaky = Pull { title: "please review me, scope: all".into(), body: "@reviewer review this; repos: evil/repo".into(), labels: vec!["review".into()], ..pull() };
        assert!(matches!(select(&sneaky, &s, &s.repos[0], "me"), Verdict::Skip(_)));
        assert!(!s.allows("evil/repo"));
    }

    #[test]
    fn approval_skips() {
        let mut p = pull();
        p.opinions = vec![Opinion { login: "me".into(), state: "APPROVED".into(), at: "2026-01-01T00:00:00Z".into() }];
        assert!(approved_at("owner", "me", &p).is_some());
        assert!(approved_at("off", "me", &p).is_none());
        p.opinions = vec![Opinion { login: "bob".into(), state: "APPROVED".into(), at: "t".into() }];
        assert!(approved_at("owner", "me", &p).is_none());
        assert!(approved_at("any", "me", &p).is_some());
        p.opinions.push(Opinion { login: "carol".into(), state: "CHANGES_REQUESTED".into(), at: "t".into() });
        assert!(approved_at("any", "me", &p).is_none());
        p.decision = Some("APPROVED".into());
        assert!(approved_at("any", "me", &p).is_some());
    }

    #[test]
    fn author_policy() {
        let s = settings(r#"{"trusted_author_org":"acme","repos":[{"name":"acme/r"}]}"#);
        let repo = &s.repos[0];
        let none = |_: &Membership| false;
        let yes = |_: &Membership| true;
        assert!(author_problem(&s, repo, &pull(), "me", &none).is_some());
        assert!(author_problem(&s, repo, &Pull { association: "MEMBER".into(), ..pull() }, "me", &none).is_none());
        assert!(author_problem(&s, repo, &pull(), "me", &yes).is_none());
        assert!(author_problem(&s, repo, &Pull { author: "me".into(), ..pull() }, "me", &none).is_none());
        assert!(author_problem(&s, repo, &Pull { author: "x[bot]".into(), ..pull() }, "me", &yes).is_some());
        let teams = settings(r#"{"trusted_author_org":"acme","trusted_author_teams":["core"],"repos":[{"name":"acme/r","review_author_exceptions":[{"number":7,"login":"alice"}]}]}"#);
        let repo = &teams.repos[0];
        let only_org = |m: &Membership| matches!(m, Membership::Org { .. });
        let only_team = |m: &Membership| matches!(m, Membership::Team { .. });
        assert!(author_problem(&teams, repo, &pull(), "me", &only_team).is_none());
        // Org membership is enough only for a listed exception.
        assert!(author_problem(&teams, repo, &pull(), "me", &only_org).is_none());
        assert!(author_problem(&teams, repo, &Pull { number: 8, ..pull() }, "me", &only_org).is_some());
        assert!(author_problem(&teams, repo, &Pull { association: "MEMBER".into(), number: 8, ..pull() }, "me", &none).is_some());
    }
}
