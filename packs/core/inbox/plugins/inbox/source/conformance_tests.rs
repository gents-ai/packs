//! Replays the Lean model of the filing (`proofs/Packs/Inbox.lean`,
//! `Packs.Inbox.Tool`) against the `file` verb. The cases are the ones the
//! model emits into `proofs/families.schema.json` (`make proofs` fails when
//! that file is not what the model emits now), so no Lean runs here; each
//! family of the tool in that file must be replayed here exactly once. The
//! node's side of the data round is played by `answer`: it runs the queries
//! the plugin asks for over the case's notices, which are listed newest first,
//! in the order each query names.
use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

const PREFIX: &str = "packs_inbox_tool_";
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

    /// Every family of the tool in the schema was replayed.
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

fn call(input: &Value) -> Value {
    serde_json::from_str(&crate::run(&input.to_string(), NOW)).expect("the answer is JSON")
}

/// A notice of a case as the node holds it.
fn stored(notice: &Value) -> Map<String, Value> {
    let key = notice["key"].as_str().expect("a key");
    let number = notice["number"].as_u64().expect("a number");
    let doc = json!({
        "_docID": format!("doc-{key}-{number}"),
        "notice_id": format!("{key}#{number}"),
        "number": number,
        "key": key,
        "agent_did": notice["agent"],
        "status": notice["status"],
        "created_at": "2026-12-16T12:00:00Z",
    });
    doc.as_object().expect("a document").clone()
}

/// Whether `doc` passes `filter`, with `$caller.did` read as `caller`.
fn passes(doc: &Map<String, Value>, filter: &Value, caller: &str) -> bool {
    filter
        .as_object()
        .expect("a filter")
        .iter()
        .all(|(field, test)| {
            if let Some(floor) = test.get("_geq").and_then(Value::as_u64) {
                return doc
                    .get(field)
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n >= floor);
            }
            let want = test
                .get("_eq")
                .unwrap_or_else(|| panic!("the replay has no filter {test}"));
            let want = if want.as_str() == Some("$caller.did") {
                json!(caller)
            } else {
                want.clone()
            };
            doc.get(field) == Some(&want)
        })
}

/// `store` (newest first) in the order `query` names: newest first by
/// `created_at`, or highest first by `number`, ties kept newest first.
fn in_order<'a>(store: &'a [Map<String, Value>], query: &Value) -> Vec<&'a Map<String, Value>> {
    let mut docs: Vec<&Map<String, Value>> = store.iter().collect();
    if query["order"] == json!({"number": "DESC"}) {
        docs.sort_by_key(|doc| std::cmp::Reverse(doc["number"].as_u64()));
    } else {
        assert_eq!(query["order"], json!({"created_at": "DESC"}), "{query}");
    }
    docs
}

/// The node's answer to the plugin's `data_calls`: each query over `store`
/// in its order, cut at its limit, with only the fields it names.
fn answer(first: &Value, store: &[Map<String, Value>], caller: &str) -> Value {
    let requests = first["data_calls"]["requests"]
        .as_array()
        .unwrap_or_else(|| panic!("no data_calls in {first}"));
    let mut results = Map::new();
    for request in requests {
        let query = &request["query"];
        assert_eq!(query["collection"], json!("Notice"), "{request}");
        let limit = usize::try_from(query["limit"].as_u64().expect("a limit")).expect("a limit");
        let fields = query["fields"].as_array().expect("fields");
        let rows: Vec<Value> = in_order(store, query)
            .into_iter()
            .filter(|doc| passes(doc, &query["filter"], caller))
            .take(limit)
            .map(|doc| {
                Value::Object(
                    fields
                        .iter()
                        .map(|f| {
                            let f = f.as_str().expect("a field name");
                            (f.to_owned(), doc.get(f).cloned().unwrap_or(Value::Null))
                        })
                        .collect(),
                )
            })
            .collect();
        let id = request["id"].as_str().expect("a request id");
        results.insert(id.to_owned(), json!({"result": {"rows": rows}}));
    }
    Value::Object(results)
}

/// One filing by the case's caller under its key, both rounds.
fn file(case: &Value) -> Value {
    let caller = case["caller"].as_str().expect("a caller");
    let key = case["key"].as_str().expect("a key");
    let store: Vec<Map<String, Value>> = case["store"]
        .as_array()
        .expect("a store")
        .iter()
        .map(stored)
        .collect();
    let mut input = json!({"verb": "file", "key": key, "title": "Nightly build failed"});
    let first = call(&input);
    input["data_calls"] = json!(true);
    input["data_results"] = answer(&first, &store, caller);
    let mut second = call(&input);
    if second.get("data_calls").is_some() {
        input["data_results"] = answer(&second, &store, caller);
        input["state"] = second["data_calls"]["state"].clone();
        second = call(&input);
    }
    assert_eq!(second["ok"], json!(true), "{second}");
    let number = second["notice_id"]
        .as_str()
        .and_then(|id| id.strip_prefix(&format!("{key}#")))
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or_else(|| panic!("no number under {key} in {second}"));
    let write = &second["writes"][0];
    if second["filed"] == "updated" {
        assert_eq!(write["op"], json!("update"), "{second}");
        assert_eq!(
            write["doc_id"],
            json!(format!("doc-{key}-{number}")),
            "{second}"
        );
    } else {
        assert_eq!(write["op"], json!("insert"), "{second}");
        assert_eq!(write["on_conflict"], json!("fail"), "{second}");
        assert_eq!(write["fields"]["number"], json!(number), "{second}");
    }
    json!({"filed": second["filed"], "number": number})
}

#[test]
fn every_family_of_the_tool_replays_the_model() {
    let mut families = Families::load();
    families.replay("filings", file);
    families.finish();
}
