//! Replays the Lean model of the actor (`proofs/Packs/Inbox.lean`,
//! `Packs.Inbox.Actor`) against `actions::next_status`, `actions::apply`,
//! `expiry::sweep` and `prune::prune`. The cases are the ones the model emits
//! into `proofs/families.schema.json` (`make proofs` fails when that file is
//! not what the model emits now), so no Lean runs here; each family of the
//! actor in that file must be replayed here exactly once. The node is the
//! fake one of `actor_tests`, which compares times as the text they are
//! written in. Beyond the model, the replay checks that a notice an action
//! moves or the sweep expires gets `updated_at` of that run and any other
//! keeps it: pruning counts an expired notice's 30 days from that stamp.
use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::actor_tests::Node;
use crate::time::rfc3339;
use crate::{actions, expiry, prune};

const PREFIX: &str = "packs_inbox_actor_";
const SCHEMA: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../../proofs/families.schema.json"
);
const NOW: u64 = 1_797_508_800_000;

/// The families of `proofs/families.schema.json`, and the ones replayed so far.
struct Families {
    schema: Value,
    replayed: BTreeSet<String>,
}

impl Families {
    fn load() -> Self {
        let text = std::fs::read_to_string(SCHEMA).unwrap_or_else(|e| panic!("{SCHEMA}: {e}"));
        Self {
            schema: serde_json::from_str::<Value>(&text).expect("the schema is JSON")["functions"]
                .take(),
            replayed: BTreeSet::new(),
        }
    }

    /// Runs `production` on every case of `family` and compares it with the model.
    fn replay(&mut self, family: &str, production: impl Fn(&Value) -> Value) {
        let key = format!("{PREFIX}{family}");
        let cases = self.schema[&key]["cases"].as_array().unwrap_or_else(|| {
            panic!("{key} is not a family of families.schema.json; run make proofs-regen")
        });
        assert!(!cases.is_empty(), "{key} has no cases");
        for case in cases {
            let got = production(&case["input"]);
            assert_eq!(
                got, case["expected"],
                "{key} on {}: production and the model disagree",
                case["input"]
            );
        }
        assert!(
            self.replayed.insert(key.clone()),
            "{key} is replayed more than once"
        );
    }

    /// Every family of the actor in the schema was replayed.
    fn finish(self) {
        let listed: BTreeSet<String> = self
            .schema
            .as_object()
            .expect("functions")
            .keys()
            .filter(|k| k.starts_with(PREFIX))
            .cloned()
            .collect();
        assert_eq!(
            listed, self.replayed,
            "every family is replayed against production"
        );
    }
}

fn text(v: &Value) -> &str {
    v.as_str().expect("a text")
}

fn seconds(v: &Value) -> u64 {
    v.as_u64().expect("whole seconds")
}

/// A time of the model as the actor's clock gives it: late in its second,
/// so the replay also shows that only the second counts.
fn clock(v: &Value) -> u64 {
    seconds(v) * 1000 + 999
}

/// A time of the model as a plugin writes it.
fn written(v: &Value) -> String {
    rfc3339(seconds(v) * 1000)
}

fn next_status(case: &Value) -> Value {
    match actions::next_status(text(&case["action"]), text(&case["status"])) {
        Ok(Some(status)) => json!(status),
        Ok(None) => Value::Null,
        Err(reason) => panic!("{case}: {reason}"),
    }
}

/// One pending action on a node holding its notice or not.
fn settle(case: &Value) -> Value {
    let found = case["found"] == json!(true);
    let before = &case["status"];
    let mut node = Node::default();
    if found {
        node.notice("k#1", text(&case["status"]), None);
    }
    let action = match text(&case["action"]) {
        "other" => "archive",
        known => known,
    };
    node.action("a1", "k#1", action);
    assert_eq!(actions::apply(&mut node, NOW), Ok(1), "{case}");
    let notice = if found {
        let (status, updated_at) = node.notice_state("k#1");
        let stamp = if status == *before {
            Value::Null
        } else {
            json!(rfc3339(NOW))
        };
        assert_eq!(updated_at, stamp, "{case}: updated_at");
        status
    } else {
        Value::Null
    };
    let state = node.action_state("a1");
    assert_eq!(
        state["applied_at"],
        json!(rfc3339(NOW)),
        "{case}: applied_at"
    );
    json!({"action": state["status"], "notice": notice})
}

/// One notice on a node the sweep runs over.
fn expires(case: &Value) -> Value {
    let mut node = Node::default();
    let expires_at = written(&case["expires_at"]);
    node.notice("k#1", text(&case["status"]), Some(expires_at.as_str()));
    let expired = expiry::sweep(&mut node, clock(&case["now"])).expect("the sweep runs");
    let (status, updated_at) = node.notice_state("k#1");
    if expired == 1 {
        assert_eq!(status, json!("expired"), "{case}");
        assert_eq!(
            updated_at,
            json!(written(&case["now"])),
            "{case}: updated_at"
        );
    } else {
        assert_eq!(status, case["status"], "{case}");
        assert_eq!(updated_at, Value::Null, "{case}: updated_at");
    }
    json!(expired == 1)
}

/// One document of `collection`, closed at `closed_at`, on a node the
/// pruning runs over.
fn prunes(collection: &str, closed_at: &str, case: &Value) -> Value {
    let mut node = Node::default();
    node.add(
        collection,
        json!({"_docID": "doc-1", "status": case["status"], closed_at: written(&case[closed_at])}),
    );
    let deleted = prune::prune(&mut node, clock(&case["now"])).expect("the pruning runs");
    json!(deleted == 1)
}

#[test]
fn every_family_of_the_actor_replays_the_model() {
    let mut families = Families::load();
    families.replay("next_status", next_status);
    families.replay("settle", settle);
    families.replay("expiry", expires);
    families.replay("notice_pruning", |case| {
        prunes("Notice", "updated_at", case)
    });
    families.replay("action_pruning", |case| {
        prunes("NoticeAction", "applied_at", case)
    });
    families.finish();
}
