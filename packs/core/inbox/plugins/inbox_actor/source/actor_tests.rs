use std::collections::VecDeque;

use serde_json::{Map, Value, json};

use crate::actor::{Host, run};

const NOW: u64 = 1_797_508_800_000;
const NOW_TEXT: &str = "2026-12-17T12:00:00Z";
const TWO_HOURS: u64 = 2 * 3_600_000;

#[derive(Default)]
pub(crate) struct Node {
    docs: Vec<(String, Map<String, Value>)>,
    events: VecDeque<(Value, Vec<(String, Value)>)>,
    requests: Vec<Value>,
    failing_queries: usize,
    failing_events: bool,
}

fn matches(doc: &Map<String, Value>, filter: &Value) -> bool {
    filter.as_object().unwrap().iter().all(|(field, test)| {
        let value = doc.get(field).unwrap_or(&Value::Null);
        if let Some(want) = test.get("_eq") {
            return value == want;
        }
        if let Some(any) = test.get("_in").and_then(Value::as_array) {
            return any.contains(value);
        }
        if let Some(bound) = test.get("_lt").and_then(Value::as_str) {
            return value.as_str().is_some_and(|v| v < bound);
        }
        panic!("the fake node has no filter {test}")
    })
}

impl Node {
    pub(crate) fn add(&mut self, collection: &str, doc: Value) {
        self.docs
            .push((collection.to_owned(), doc.as_object().unwrap().clone()));
    }

    pub(crate) fn notice(&mut self, id: &str, status: &str, expires_at: Option<&str>) {
        self.add(
            "Notice",
            json!({"_docID": format!("doc-{id}"), "notice_id": id, "status": status, "expires_at": expires_at}),
        );
    }

    pub(crate) fn action(&mut self, id: &str, notice_id: &str, action: &str) {
        self.add(
            "NoticeAction",
            json!({"_docID": format!("doc-{id}"), "action_id": id, "notice_id": notice_id, "action": action, "status": "pending"}),
        );
    }

    fn doc(&self, collection: &str, key: &str, id: &str) -> &Map<String, Value> {
        &self
            .docs
            .iter()
            .find(|(c, d)| c == collection && d[key] == json!(id))
            .unwrap()
            .1
    }

    pub(crate) fn notice_state(&self, id: &str) -> (Value, Value) {
        let doc = self.doc("Notice", "notice_id", id);
        (
            doc["status"].clone(),
            doc.get("updated_at").cloned().unwrap_or(Value::Null),
        )
    }

    pub(crate) fn action_state(&self, id: &str) -> Map<String, Value> {
        let mut doc = self.doc("NoticeAction", "action_id", id).clone();
        for field in ["_docID", "action_id", "notice_id", "action"] {
            doc.remove(field);
        }
        doc
    }

    fn query(&mut self, request: &Value) -> Value {
        if self.failing_queries > 0 {
            self.failing_queries -= 1;
            return json!({"ok": false, "error": "store busy"});
        }
        let collection = request["collection"].as_str().unwrap();
        let limit = request["limit"].as_u64().unwrap() as usize;
        let fields: Vec<&str> = request["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().unwrap())
            .collect();
        let rows: Vec<Value> = self
            .docs
            .iter()
            .filter(|(c, d)| c == collection && matches(d, &request["filter"]))
            .take(limit)
            .map(|(_, d)| {
                Value::Object(
                    fields
                        .iter()
                        .map(|f| ((*f).to_owned(), d.get(*f).cloned().unwrap_or(Value::Null)))
                        .collect(),
                )
            })
            .collect();
        json!({"ok": true, "rows": rows})
    }

    fn mutate(&mut self, request: &Value) -> Value {
        let collection = request["collection"].as_str().unwrap();
        let id = request["doc_id"].as_str().unwrap();
        if request["action"] == json!("delete") {
            assert_eq!(request["fields"], json!({}), "{request}");
            self.docs
                .retain(|(c, d)| !(c == collection && d["_docID"] == json!(id)));
            return json!({"ok": true, "data": {}});
        }
        assert_eq!(request["action"], json!("update"), "{request}");
        let doc = &mut self
            .docs
            .iter_mut()
            .find(|(c, d)| c == collection && d["_docID"] == json!(id))
            .unwrap()
            .1;
        for (field, value) in request["fields"].as_object().unwrap() {
            doc.insert(field.clone(), value.clone());
        }
        json!({"ok": true, "data": {}})
    }

    fn mutations(&self, collection: &str) -> Vec<Value> {
        self.requests
            .iter()
            .filter(|r| r["op"] == "doc_mutate" && r["collection"] == collection)
            .map(|r| r["fields"].clone())
            .collect()
    }
}

impl Host for Node {
    fn call(&mut self, request: &Value) -> Value {
        self.requests.push(request.clone());
        match request["op"].as_str().unwrap() {
            "next_event" if self.failing_events => json!({"ok": false, "error": "inbox closed"}),
            "next_event" => match self.events.pop_front() {
                Some((event, arrivals)) => {
                    for (collection, doc) in arrivals {
                        self.add(&collection, doc);
                    }
                    json!({"ok": true, "event": event})
                }
                None => json!({"ok": true, "event": {"kind": "shutdown"}}),
            },
            "doc_query" => self.query(request),
            "doc_mutate" => self.mutate(request),
            other => panic!("the actor called {other}"),
        }
    }

    fn now_ms(&self) -> u64 {
        NOW
    }
}

fn tick(now_ms: u64) -> Value {
    json!({"kind": "tick", "now_ms": now_ms})
}

#[test]
fn a_tick_expires_open_notices_past_their_expiry_and_touches_nothing_else() {
    let mut node = Node::default();
    node.notice("past", "open", Some("2026-12-17T11:00:00Z"));
    node.notice("future", "open", Some("2026-12-17T13:00:00Z"));
    node.notice("dismissed", "dismissed", Some("2026-12-17T09:00:00Z"));
    node.notice("never", "open", None);
    node.events.push_back((tick(NOW), vec![]));
    run(&mut node, NOW - TWO_HOURS).unwrap();
    assert_eq!(
        node.notice_state("past"),
        (json!("expired"), json!(NOW_TEXT))
    );
    assert_eq!(node.notice_state("future"), (json!("open"), Value::Null));
    assert_eq!(
        node.notice_state("dismissed"),
        (json!("dismissed"), Value::Null)
    );
    assert_eq!(node.notice_state("never"), (json!("open"), Value::Null));
    assert!(node.requests.contains(&json!({
        "op": "doc_query", "collection": "Notice", "fields": ["_docID"],
        "filter": {"status": {"_eq": "open"}, "expires_at": {"_lt": NOW_TEXT}}, "limit": 256
    })));
    assert_eq!(
        node.mutations("Notice"),
        vec![json!({"status": "expired", "updated_at": NOW_TEXT})]
    );
}

#[test]
fn the_actor_works_once_when_it_starts_and_stops_on_shutdown() {
    let mut node = Node::default();
    node.notice("past", "open", Some("2026-12-17T11:00:00Z"));
    node.notice("k#1", "open", None);
    node.action("a1", "k#1", "dismiss");
    run(&mut node, NOW).unwrap();
    assert_eq!(
        node.notice_state("past"),
        (json!("expired"), json!(NOW_TEXT))
    );
    assert_eq!(
        node.notice_state("k#1"),
        (json!("dismissed"), json!(NOW_TEXT))
    );
    assert_eq!(node.requests.last().unwrap()["op"], json!("next_event"));
}

#[test]
fn a_failed_sweep_is_retried_on_the_next_tick() {
    let mut node = Node::default();
    node.notice("past", "open", Some("2026-12-17T11:00:00Z"));
    node.failing_queries = 4;
    node.events.push_back((tick(NOW), vec![]));
    node.events.push_back((tick(NOW + 60_000), vec![]));
    run(&mut node, NOW).unwrap();
    assert_eq!(
        node.notice_state("past"),
        (json!("expired"), json!("2026-12-17T12:01:00Z"))
    );
}

#[test]
fn every_expired_notice_is_marked_however_many_there_are() {
    let mut node = Node::default();
    for n in 0..600 {
        node.notice(&format!("n{n}"), "open", Some("2026-12-17T11:00:00Z"));
    }
    run(&mut node, NOW).unwrap();
    assert!(
        node.docs
            .iter()
            .all(|(_, d)| d["status"] == json!("expired"))
    );
}

#[test]
fn the_actor_ends_when_the_host_stops_answering_events() {
    let mut node = Node {
        failing_events: true,
        ..Node::default()
    };
    assert_eq!(
        run(&mut node, NOW),
        Err("next_event failed: inbox closed".to_owned())
    );
}

#[test]
fn an_action_a_person_creates_is_applied_as_soon_as_the_collection_changes() {
    let mut node = Node::default();
    node.notice("k#1", "open", None);
    node.events.push_back((
        json!({"kind": "collection_changed", "collection": "NoticeAction"}),
        vec![(
            "NoticeAction".to_owned(),
            json!({"_docID": "doc-a1", "action_id": "a1", "notice_id": "k#1", "action": "acknowledge", "status": "pending"}),
        )],
    ));
    run(&mut node, NOW).unwrap();
    assert_eq!(
        node.notice_state("k#1"),
        (json!("acknowledged"), json!(NOW_TEXT))
    );
    assert_eq!(
        Value::Object(node.action_state("a1")),
        json!({"status": "applied", "applied_at": NOW_TEXT})
    );
    assert!(node.requests.contains(&json!({
        "op": "doc_query", "collection": "NoticeAction", "fields": ["_docID", "notice_id", "action"],
        "filter": {"status": {"_eq": "pending"}}, "limit": 256
    })));
}

#[test]
fn acknowledge_and_dismiss_move_a_notice_only_forward() {
    let mut node = Node::default();
    for (id, status) in [
        ("open-ack", "open"),
        ("open-dismiss", "open"),
        ("seen-dismiss", "acknowledged"),
        ("seen-ack", "acknowledged"),
        ("gone-ack", "dismissed"),
        ("old-dismiss", "expired"),
    ] {
        node.notice(id, status, None);
    }
    node.action("a1", "open-ack", "acknowledge");
    node.action("a2", "open-dismiss", "dismiss");
    node.action("a3", "seen-dismiss", "dismiss");
    node.action("a4", "seen-ack", "acknowledge");
    node.action("a5", "gone-ack", "acknowledge");
    node.action("a6", "old-dismiss", "dismiss");
    run(&mut node, NOW).unwrap();
    let states: Vec<Value> = [
        "open-ack",
        "open-dismiss",
        "seen-dismiss",
        "seen-ack",
        "gone-ack",
        "old-dismiss",
    ]
    .iter()
    .map(|id| node.notice_state(id).0)
    .collect();
    assert_eq!(
        states,
        vec![
            json!("acknowledged"),
            json!("dismissed"),
            json!("dismissed"),
            json!("acknowledged"),
            json!("dismissed"),
            json!("expired"),
        ]
    );
    for id in ["a1", "a2", "a3", "a4", "a5", "a6"] {
        assert_eq!(node.action_state(id)["status"], json!("applied"), "{id}");
    }
    assert_eq!(
        node.mutations("Notice"),
        vec![
            json!({"status": "acknowledged", "updated_at": NOW_TEXT}),
            json!({"status": "dismissed", "updated_at": NOW_TEXT}),
            json!({"status": "dismissed", "updated_at": NOW_TEXT}),
        ]
    );
}

#[test]
fn an_action_that_cannot_apply_is_refused_with_its_reason() {
    let mut node = Node::default();
    node.notice("k#1", "open", None);
    node.action("a1", "k#1", "archive");
    node.action("a2", "k#9", "dismiss");
    run(&mut node, NOW).unwrap();
    assert_eq!(node.notice_state("k#1"), (json!("open"), Value::Null));
    assert_eq!(
        Value::Object(node.action_state("a1")),
        json!({"status": "refused", "applied_at": NOW_TEXT, "reason": "unknown action archive; use acknowledge or dismiss"})
    );
    assert_eq!(
        Value::Object(node.action_state("a2")),
        json!({"status": "refused", "applied_at": NOW_TEXT, "reason": "no notice k#9 on this node"})
    );
}

#[test]
fn other_events_are_ignored() {
    let mut node = Node::default();
    node.notice("past", "open", Some("2026-12-17T11:00:00Z"));
    node.failing_queries = 2;
    node.events.push_back((
        json!({"kind": "call", "call_id": "c1", "caller_did": "did:x", "payload_b64": ""}),
        vec![],
    ));
    run(&mut node, NOW).unwrap();
    assert_eq!(node.notice_state("past"), (json!("open"), Value::Null));
}

#[test]
fn closed_notices_and_settled_actions_are_deleted_thirty_days_on_and_the_rest_kept() {
    let mut node = Node::default();
    let old = "2026-11-16T12:00:00Z";
    let recent = "2026-11-18T12:00:00Z";
    for (id, status, updated_at) in [
        ("old-dismissed", "dismissed", old),
        ("old-expired", "expired", old),
        ("new-dismissed", "dismissed", recent),
        ("old-acknowledged", "acknowledged", old),
        ("old-open", "open", old),
    ] {
        node.add(
            "Notice",
            json!({"_docID": format!("doc-{id}"), "notice_id": id, "status": status, "updated_at": updated_at}),
        );
    }
    for (id, status, applied_at) in [
        ("old-applied", "applied", Some(old)),
        ("old-refused", "refused", Some(old)),
        ("new-applied", "applied", Some(recent)),
        ("waiting", "pending", None),
    ] {
        node.add(
            "NoticeAction",
            json!({"_docID": format!("doc-{id}"), "action_id": id, "notice_id": "elsewhere", "action": "dismiss", "status": status, "applied_at": applied_at}),
        );
    }
    node.failing_queries = 2;
    node.events.push_back((tick(NOW), vec![]));
    run(&mut node, NOW).unwrap();
    let mut kept: Vec<String> = node
        .docs
        .iter()
        .map(|(c, d)| {
            format!(
                "{c} {}",
                d.get("notice_id")
                    .filter(|_| c == "Notice")
                    .or(d.get("action_id"))
                    .unwrap()
                    .as_str()
                    .unwrap()
            )
        })
        .collect();
    kept.sort();
    assert_eq!(
        kept,
        vec![
            "Notice new-dismissed",
            "Notice old-acknowledged",
            "Notice old-open",
            "NoticeAction new-applied",
            "NoticeAction waiting",
        ]
    );
    assert!(node.requests.contains(&json!({
        "op": "doc_query", "collection": "Notice", "fields": ["_docID"],
        "filter": {"status": {"_in": ["dismissed", "expired"]}, "updated_at": {"_lt": "2026-11-17T12:00:00Z"}}, "limit": 256
    })));
    assert!(node.requests.contains(&json!({
        "op": "doc_query", "collection": "NoticeAction", "fields": ["_docID"],
        "filter": {"status": {"_in": ["applied", "refused"]}, "applied_at": {"_lt": "2026-11-17T12:00:00Z"}}, "limit": 256
    })));
}
