use std::collections::VecDeque;

use serde_json::{Value, json};

use crate::expiry::{Host, run};

const NOW: u64 = 1_797_508_800_000;
const NOW_TEXT: &str = "2026-12-17T12:00:00Z";
const TWO_HOURS: u64 = 2 * 3_600_000;

struct Notice {
    doc_id: String,
    status: String,
    expires_at: Option<String>,
    updated_at: Option<String>,
}

#[derive(Default)]
struct Node {
    notices: Vec<Notice>,
    events: VecDeque<Value>,
    requests: Vec<Value>,
    failing_queries: usize,
    failing_events: bool,
}

impl Node {
    fn with(notices: &[(&str, &str, Option<&str>)]) -> Self {
        Self {
            notices: notices
                .iter()
                .map(|(id, status, expires_at)| Notice {
                    doc_id: (*id).to_owned(),
                    status: (*status).to_owned(),
                    expires_at: expires_at.map(str::to_owned),
                    updated_at: None,
                })
                .collect(),
            ..Self::default()
        }
    }

    fn status(&self, id: &str) -> (&str, Option<&str>) {
        let notice = self.notices.iter().find(|n| n.doc_id == id).unwrap();
        (notice.status.as_str(), notice.updated_at.as_deref())
    }

    fn query(&mut self, request: &Value) -> Value {
        if self.failing_queries > 0 {
            self.failing_queries -= 1;
            return json!({"ok": false, "error": "store busy"});
        }
        let filter = &request["filter"];
        let status = filter["status"]["_eq"].as_str().unwrap();
        let before = filter["expires_at"]["_lt"].as_str().unwrap();
        let limit = request["limit"].as_u64().unwrap() as usize;
        let rows: Vec<Value> = self
            .notices
            .iter()
            .filter(|n| n.status == status && n.expires_at.as_deref().is_some_and(|e| e < before))
            .take(limit)
            .map(|n| json!({"_docID": n.doc_id}))
            .collect();
        json!({"ok": true, "rows": rows})
    }

    fn mutate(&mut self, request: &Value) -> Value {
        let id = request["doc_id"].as_str().unwrap();
        let notice = self.notices.iter_mut().find(|n| n.doc_id == id).unwrap();
        notice.status = request["fields"]["status"].as_str().unwrap().to_owned();
        notice.updated_at = request["fields"]["updated_at"].as_str().map(str::to_owned);
        json!({"ok": true, "data": {}})
    }
}

impl Host for Node {
    fn call(&mut self, request: &Value) -> Value {
        self.requests.push(request.clone());
        match request["op"].as_str().unwrap() {
            "next_event" if self.failing_events => json!({"ok": false, "error": "inbox closed"}),
            "next_event" => {
                json!({"ok": true, "event": self.events.pop_front().unwrap_or(json!({"kind": "shutdown"}))})
            }
            "doc_query" => self.query(request),
            "doc_mutate" => self.mutate(request),
            other => panic!("the actor called {other}"),
        }
    }
}

fn tick(now_ms: u64) -> Value {
    json!({"kind": "tick", "now_ms": now_ms})
}

#[test]
fn a_tick_expires_open_notices_past_their_expiry_and_touches_nothing_else() {
    let mut node = Node::with(&[
        ("past", "open", Some("2026-12-17T11:00:00Z")),
        ("future", "open", Some("2026-12-17T13:00:00Z")),
        ("dismissed", "dismissed", Some("2026-12-17T09:00:00Z")),
        ("never", "open", None),
    ]);
    node.events.push_back(tick(NOW));
    run(&mut node, NOW - TWO_HOURS).unwrap();
    assert_eq!(node.status("past"), ("expired", Some(NOW_TEXT)));
    assert_eq!(node.status("future"), ("open", None));
    assert_eq!(node.status("dismissed"), ("dismissed", None));
    assert_eq!(node.status("never"), ("open", None));
    assert!(node.requests.contains(&json!({
        "op": "doc_query", "collection": "Notice", "fields": ["_docID"],
        "filter": {"status": {"_eq": "open"}, "expires_at": {"_lt": NOW_TEXT}}, "limit": 256
    })));
    let mutations: Vec<&Value> = node
        .requests
        .iter()
        .filter(|r| r["op"] == "doc_mutate")
        .collect();
    assert_eq!(
        mutations,
        vec![
            &json!({"op": "doc_mutate", "action": "update", "collection": "Notice", "doc_id": "past", "fields": {"status": "expired", "updated_at": NOW_TEXT}})
        ]
    );
}

#[test]
fn the_actor_sweeps_once_when_it_starts_and_stops_on_shutdown() {
    let mut node = Node::with(&[("past", "open", Some("2026-12-17T11:00:00Z"))]);
    run(&mut node, NOW).unwrap();
    assert_eq!(node.status("past"), ("expired", Some(NOW_TEXT)));
    assert_eq!(node.requests.last().unwrap()["op"], json!("next_event"));
}

#[test]
fn a_failed_sweep_is_retried_on_the_next_tick() {
    let mut node = Node::with(&[("past", "open", Some("2026-12-17T11:00:00Z"))]);
    node.failing_queries = 2;
    node.events.push_back(tick(NOW));
    node.events.push_back(tick(NOW + 60_000));
    run(&mut node, NOW).unwrap();
    assert_eq!(
        node.status("past"),
        ("expired", Some("2026-12-17T12:01:00Z"))
    );
}

#[test]
fn every_expired_notice_is_marked_however_many_there_are() {
    let ids: Vec<String> = (0..600).map(|n| format!("n{n}")).collect();
    let notices: Vec<(&str, &str, Option<&str>)> = ids
        .iter()
        .map(|id| (id.as_str(), "open", Some("2026-12-17T11:00:00Z")))
        .collect();
    let mut node = Node::with(&notices);
    run(&mut node, NOW).unwrap();
    assert!(node.notices.iter().all(|n| n.status == "expired"));
}

#[test]
fn the_actor_ends_when_the_host_stops_answering_events() {
    let mut node = Node::with(&[]);
    node.failing_events = true;
    assert_eq!(
        run(&mut node, NOW),
        Err("next_event failed: inbox closed".to_owned())
    );
}

#[test]
fn other_events_are_ignored() {
    let mut node = Node::with(&[("past", "open", Some("2026-12-17T11:00:00Z"))]);
    node.failing_queries = 1;
    node.events
        .push_back(json!({"kind": "collection_changed", "collection": "Notice"}));
    run(&mut node, NOW).unwrap();
    assert_eq!(node.status("past"), ("open", None));
}
