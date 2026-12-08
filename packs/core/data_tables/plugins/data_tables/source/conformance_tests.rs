//! Replays the Lean model of the plugin's decisions (`proofs/Packs/DataTables.lean`) against
//! the functions that take them here.
//!
//! `proofs/families.schema.json` lists the model's conformance families with their wire
//! shapes; `tests/fixtures/conformance/cases.json` holds the same families with every case the
//! model emits (`tools/conformance_cases.py` writes it from the contract program). Each family
//! has one replay below, which decodes a case's input, calls the production function and
//! encodes what it answered. A family without a replay, a replay without a family, a shape that
//! differs between the two files and a case whose answer differs all fail.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::catalog::Catalog;
use crate::csv::Options;
use crate::export::{Gate, Publish, publish, publish_method, write_gate};
use crate::input::{Limit, Mode, select_mode};
use crate::query::{
    CursorState, CursorStep, cursor_step, next_offset, page_full, row_len, run_page,
};
use crate::testkit::Dir;

const SCHEMA: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../../proofs/families.schema.json"
);
const CASES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/conformance/cases.json"
);
const PREFIX: &str = "packs_data_tables_";

/// One family's replay: a case's input to the wire form of what production answers.
type Replay = fn(&Value) -> Value;

const REPLAYS: &[(&str, Replay)] = &[
    ("cursor_step", replay_cursor_step),
    ("next_offset_cases", replay_next_offset),
    ("page_full_cases", replay_page_full),
    ("publish_method", replay_publish_method),
    ("read_page_cases", replay_read_page),
    ("resolve_limit_cases", replay_resolve_limit),
    ("save", replay_save),
    ("select_mode", replay_select_mode),
    ("write_gate", replay_write_gate),
];

fn flag(input: &Value, field: &str) -> bool {
    input[field]
        .as_bool()
        .unwrap_or_else(|| panic!("{field} is not a bool in {input}"))
}

fn nat(input: &Value, field: &str) -> u64 {
    input[field]
        .as_u64()
        .unwrap_or_else(|| panic!("{field} is not a natural number in {input}"))
}

fn word<'a>(input: &'a Value, field: &str) -> &'a str {
    input[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} is not a name in {input}"))
}

fn replay_select_mode(input: &Value) -> Value {
    let requested = match word(input, "requested") {
        "absent" => None,
        "tables" => Some(Mode::Tables),
        "describe" => Some(Mode::Describe),
        "query" => Some(Mode::Query),
        other => panic!("unknown requested mode {other}"),
    };
    json!(
        match select_mode(requested, flag(input, "has_sql"), flag(input, "has_output")) {
            Some(Mode::Tables) => "tables",
            Some(Mode::Describe) => "describe",
            Some(Mode::Query) => "query",
            Some(Mode::Export) => "export",
            None => "refused",
        }
    )
}

fn replay_write_gate(input: &Value) -> Value {
    json!(
        match write_gate(flag(input, "target_exists"), flag(input, "overwrite")) {
            Gate::Proceed => "proceed",
            Gate::RefuseExists => "refuse_exists",
        }
    )
}

fn replay_publish_method(input: &Value) -> Value {
    json!(match publish_method(flag(input, "overwrite")) {
        Publish::Replace => "replace",
        Publish::LinkIfFree => "link_if_free",
    })
}

/// A whole save on a real folder: the gate looks at the output name, someone else then takes
/// or frees the name while the result is written, and the finished file is published. Whatever
/// the model says, a file of someone else's is still theirs unless the save replaced it.
fn replay_save(input: &Value) -> Value {
    let overwrite = flag(input, "overwrite");
    let (at_check, at_publish) = (
        flag(input, "exists_at_check"),
        flag(input, "exists_at_publish"),
    );
    let dir = Dir::new();
    let (tmp, target) = (dir.path().join(".t.part"), dir.path().join("out.csv"));
    let theirs = || std::fs::read_to_string(&target).ok().as_deref() == Some("theirs");
    if at_check {
        std::fs::write(&target, "theirs").unwrap();
    }
    if write_gate(target.exists(), overwrite) == Gate::RefuseExists {
        assert!(theirs(), "{input}");
        return json!("refused_before_writing");
    }
    std::fs::write(&tmp, "ours").unwrap();
    if at_publish {
        std::fs::write(&target, "theirs").unwrap();
    } else {
        let _ = std::fs::remove_file(&target);
    }
    match publish(&tmp, &target, overwrite) {
        Err(e) => {
            assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists, "{input}");
            assert!(theirs(), "{input}");
            json!("refused_at_publish")
        }
        Ok(()) => {
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "ours", "{input}");
            json!(if at_publish { "replaced" } else { "created" })
        }
    }
}

fn replay_resolve_limit(input: &Value) -> Value {
    let limit = match word(input, "limit") {
        "max_rows" => Limit::MaxRows,
        "max_bytes" => Limit::MaxBytes,
        "markdown_rows" => Limit::MarkdownRows,
        "sample_rows" => Limit::SampleRows,
        other => panic!("unknown limit {other}"),
    };
    // The model names a limit as the call does.
    assert_eq!(limit.bounds().0, word(input, "limit"));
    let given = match &input["given"] {
        Value::Null => None,
        _ => Some(nat(input, "given")),
    };
    match limit.resolve(given) {
        Ok(value) => json!(value),
        Err(_) => Value::Null,
    }
}

fn replay_cursor_step(input: &Value) -> Value {
    let cursor = match word(input, "cursor") {
        "absent" => CursorState::Absent,
        "current" => CursorState::Current,
        "stale" => CursorState::Stale,
        other => panic!("unknown cursor {other}"),
    };
    let settled = flag(input, "settled");
    json!(
        match cursor_step(cursor, flag(input, "settles"), || settled) {
            CursorStep::Start => "start",
            CursorStep::Resume => "resume",
            CursorStep::PlanAgain => "plan_again",
            CursorStep::Refuse => "refuse",
        }
    )
}

fn replay_page_full(input: &Value) -> Value {
    json!(page_full(
        nat(input, "rows") as usize,
        nat(input, "bytes") as usize,
        nat(input, "max_rows") as usize,
        nat(input, "max_bytes") as usize,
    ))
}

fn replay_next_offset(input: &Value) -> Value {
    json!(next_offset(
        nat(input, "offset"),
        nat(input, "rows"),
        flag(input, "more")
    ))
}

/// A page read by the plugin's own page loop, through the SQL engine, from a table whose rows
/// take exactly the bytes the case gives; a later page is asked for with the cursor the plugin
/// makes for that offset.
fn replay_read_page(input: &Value) -> Value {
    let sizes: Vec<usize> = input["sizes"]
        .as_array()
        .unwrap_or_else(|| panic!("sizes is not a list in {input}"))
        .iter()
        .map(|size| size.as_u64().unwrap() as usize)
        .collect();
    // A row of one text of n bytes is `["…"]` and its separator: n + 5 bytes.
    let rows: Vec<Vec<Value>> = sizes
        .iter()
        .map(|size| vec![json!("x".repeat(size - 5))])
        .collect();
    for (row, size) in rows.iter().zip(&sizes) {
        assert_eq!(row_len(row), *size);
    }
    let tables = json!([{"name": "t", "columns": [{"name": "v", "type": "text"}], "rows": rows}]);
    let catalog =
        Arc::new(Catalog::discover(None, None, Some(&tables), Options::default()).unwrap());
    let (offset, max_rows, max_bytes) = (
        nat(input, "offset"),
        nat(input, "max_rows") as usize,
        nat(input, "max_bytes") as usize,
    );
    let sql = "SELECT v FROM t";
    let read = |cursor: Option<&str>| {
        crate::block_on(run_page(
            &catalog, "query", sql, cursor, false, max_rows, max_bytes,
        ))
        .unwrap_or_else(|e| panic!("{input}: {e}"))
    };
    let (page, fp) = if offset == 0 {
        read(None)
    } else {
        let (_, fp) = read(None);
        read(Some(&crate::cursor::encode(fp, offset)))
    };
    assert_eq!(page.offset, offset, "{input}");
    // The rows are the ones the result holds from the offset on, in its order.
    let from = (offset as usize).min(rows.len());
    assert_eq!(page.rows, rows[from..from + page.rows.len()], "{input}");
    // The cursor the caller is given names the offset the page reports.
    let next = next_offset(page.offset, page.rows.len() as u64, page.more);
    let shown = crate::query::page_json(&page, fp, 0, &catalog);
    assert_eq!(
        shown["next"]["cursor"].as_str().map(str::to_string),
        next.map(|offset| crate::cursor::encode(fp, offset)),
        "{input}"
    );
    json!({"rows": page.rows.len(), "more": page.more, "next": next})
}

fn families(path: &str) -> BTreeMap<String, Value> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("reading {path}: {e}"));
    let value: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"));
    // The schema holds its families under "functions"; the cases file is the families.
    let families = value.get("functions").unwrap_or(&value);
    families
        .as_object()
        .unwrap_or_else(|| panic!("{path} holds no families"))
        .iter()
        .filter(|(key, _)| key.starts_with(PREFIX))
        .map(|(key, family)| (key.clone(), family.clone()))
        .collect()
}

#[test]
fn production_answers_every_case_of_the_lean_model() {
    let (schema, cases) = (families(SCHEMA), families(CASES));
    let replays: BTreeMap<String, Replay> = REPLAYS
        .iter()
        .map(|(name, replay)| (format!("{PREFIX}{name}"), *replay))
        .collect();
    let named = |keys: Vec<&String>| keys.into_iter().cloned().collect::<BTreeSet<_>>();
    assert_eq!(
        named(schema.keys().collect()),
        named(replays.keys().collect()),
        "the families of proofs/families.schema.json and the replays here differ"
    );
    assert_eq!(
        named(schema.keys().collect()),
        named(cases.keys().collect()),
        "tests/fixtures/conformance/cases.json is stale; regenerate it with tools/conformance_cases.py"
    );
    let mut replayed = 0;
    for (key, replay) in &replays {
        let family = &cases[key];
        for shape in ["input", "output"] {
            assert_eq!(
                family[shape], schema[key][shape],
                "{key}: the {shape} shape of the cases file is not the schema's; regenerate it with tools/conformance_cases.py"
            );
        }
        let cases = family["cases"].as_array().unwrap();
        assert!(!cases.is_empty(), "{key} has no case");
        for case in cases {
            assert_eq!(
                replay(&case["input"]),
                case["expected"],
                "{key} on {}",
                case["input"]
            );
            replayed += 1;
        }
    }
    println!("replayed {replayed} cases of {} families", replays.len());
}
