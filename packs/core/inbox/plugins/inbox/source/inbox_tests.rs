use serde_json::{Value, json};

const NOW: u64 = 1_797_508_800_000;
const NOW_TEXT: &str = "2026-12-17T12:00:00Z";
const WEEK_LATER: &str = "2026-12-24T12:00:00Z";

const ASK_REFUSAL: &str = r#"the inbox files notices and asks nothing; to ask a person to decide something, call the ask tool instead: ask {"title":"...","question":{"prompt":"...","options":[{"id":"...","label":"..."}]}}"#;

fn call(input: Value) -> Value {
    serde_json::from_str(&crate::run(&input.to_string(), NOW)).expect("the answer is JSON")
}

fn answered(mut input: Value, results: Value) -> Value {
    input["data_calls"] = json!(true);
    input["data_results"] = results;
    call(input)
}

fn rows(rows: Value) -> Value {
    json!({"result": {"rows": rows}})
}

fn refusal(answer: &Value) -> (&str, &str) {
    assert_eq!(answer["ok"], json!(false), "{answer}");
    (
        answer["refusal"]["code"].as_str().unwrap(),
        answer["refusal"]["message"].as_str().unwrap(),
    )
}

fn filing() -> Value {
    json!({"verb": "file", "key": "nightly-build", "kind": "failed", "title": "Nightly build failed", "summary": "sync tests failed"})
}

fn requests(answer: &Value) -> &Vec<Value> {
    answer["data_calls"]["requests"]
        .as_array()
        .unwrap_or_else(|| panic!("no data_calls in {answer}"))
}

/// A filing that creates, through its last round: the key's highest number is
/// `highest`, this Agent has no open notice, and the new id is free.
fn created(input: Value, highest: Value) -> Value {
    let asked = answered(
        input.clone(),
        json!({"highest": rows(highest), "open": rows(json!([]))}),
    );
    let mut last = input;
    last["state"] = asked["data_calls"]["state"].clone();
    answered(last, json!({"taken": rows(json!([]))}))
}

#[test]
fn filing_first_reads_the_keys_highest_number_and_this_agents_open_notice() {
    let answer = call(filing());
    assert_eq!(
        requests(&answer),
        &vec![
            json!({"id": "highest", "query": {"collection": "Notice", "filter": {"key": {"_eq": "nightly-build"}, "number": {"_geq": 1}}, "order": {"number": "DESC"}, "limit": 1, "fields": ["number"]}}),
            json!({"id": "open", "query": {"collection": "Notice", "filter": {"key": {"_eq": "nightly-build"}, "status": {"_eq": "open"}, "agent_did": {"_eq": "$caller.did"}}, "order": {"created_at": "DESC"}, "limit": 1, "fields": ["_docID", "notice_id", "created_at"]}}),
        ]
    );
    assert!(answer.get("writes").is_none());
}

#[test]
fn the_first_filing_under_a_key_inserts_one_open_notice_and_leaves_the_stamps_to_the_host() {
    let answer = created(filing(), json!([]));
    assert_eq!(answer["ok"], json!(true), "{answer}");
    assert_eq!(answer["filed"], json!("created"));
    assert_eq!(answer["notice_id"], json!("nightly-build#1"));
    assert_eq!(
        answer["writes"],
        json!([{"op": "insert", "collection": "Notice", "on_conflict": "fail", "fields": {
            "notice_id": "nightly-build#1",
            "number": 1,
            "key": "nightly-build",
            "kind": "failed",
            "title": "Nightly build failed",
            "summary": "sync tests failed",
            "payload": "",
            "status": "open",
            "expires_at": WEEK_LATER,
            "created_at": NOW_TEXT,
            "updated_at": NOW_TEXT
        }}])
    );
    assert_eq!(answer["notice"]["status"], json!("open"));
}

#[test]
fn a_filing_after_closed_notices_opens_the_next_one_under_the_key() {
    let answer = created(filing(), json!([{"number": 3}]));
    assert_eq!(answer["notice_id"], json!("nightly-build#4"));
    assert_eq!(answer["writes"][0]["op"], json!("insert"));
    assert_eq!(answer["writes"][0]["fields"]["number"], json!(4));
}

#[test]
fn a_highest_number_read_back_as_a_whole_float_still_counts() {
    let answer = created(filing(), json!([{"number": 9.0}]));
    assert_eq!(answer["notice_id"], json!("nightly-build#10"));
    assert_eq!(answer["writes"][0]["fields"]["number"], json!(10));
}

#[test]
fn a_new_notice_first_reads_whether_its_id_is_already_held() {
    let answer = answered(
        filing(),
        json!({"highest": rows(json!([{"number": 3}])), "open": rows(json!([]))}),
    );
    assert_eq!(
        requests(&answer),
        &vec![
            json!({"id": "taken", "query": {"collection": "Notice", "filter": {"notice_id": {"_eq": "nightly-build#4"}}, "order": {"created_at": "DESC"}, "limit": 1, "fields": ["notice_id", "number"]}})
        ]
    );
    assert_eq!(answer["data_calls"]["state"], json!({"number": 4}));
    assert!(answer.get("writes").is_none());
}

#[test]
fn an_id_held_without_its_number_is_refused_with_what_to_do_instead() {
    let mut input = filing();
    input["state"] = json!({"number": 1});
    let answer = answered(
        input,
        json!({"taken": rows(json!([{"notice_id": "nightly-build#1", "number": null}]))}),
    );
    assert_eq!(
        refusal(&answer),
        (
            "id_taken",
            "notice nightly-build#1 already exists but does not hold number 1, so every filing under key nightly-build would take that id again; dismissing it does not free the id: delete it first (delete works on a notice this Agent filed, and a closed notice is deleted 30 days after it closed) or file under another key"
        )
    );
    assert!(answer.get("writes").is_none());
}

#[test]
fn an_id_another_filing_just_took_says_to_file_again() {
    let mut input = filing();
    input["state"] = json!({"number": 4});
    let answer = answered(
        input,
        json!({"taken": rows(json!([{"notice_id": "nightly-build#4", "number": 4}]))}),
    );
    assert_eq!(
        refusal(&answer),
        (
            "id_taken",
            "another filing took nightly-build#4 a moment ago; file again and this notice takes the next number"
        )
    );
}

#[test]
fn filing_again_with_the_same_key_updates_the_open_notice_instead_of_adding_one() {
    let mut again = filing();
    again["summary"] = json!("sync tests failed again");
    again["expires_in_minutes"] = json!(60);
    let answer = answered(
        again,
        json!({
            "highest": rows(json!([{"number": 2}])),
            "open": rows(json!([{"_docID": "bae-2", "notice_id": "nightly-build#2", "created_at": "2026-12-16T12:00:00Z"}]))
        }),
    );
    assert_eq!(answer["filed"], json!("updated"), "{answer}");
    assert_eq!(answer["notice_id"], json!("nightly-build#2"));
    assert_eq!(
        answer["writes"],
        json!([{"op": "update", "collection": "Notice", "doc_id": "bae-2", "fields": {
            "kind": "failed",
            "title": "Nightly build failed",
            "summary": "sync tests failed again",
            "payload": "",
            "expires_at": "2026-12-17T13:00:00Z",
            "updated_at": NOW_TEXT
        }}])
    );
    assert_eq!(
        answer["notice"]["created_at"],
        json!("2026-12-16T12:00:00Z")
    );
}

#[test]
fn anything_that_asks_is_refused_with_the_ask_tool_named() {
    for input in [
        json!({"verb": "file", "key": "size", "title": "Size", "question": {"prompt": "Which size?"}}),
        json!({"verb": "file", "key": "size", "title": "Size", "kind": "ask"}),
        json!({"verb": "file", "key": "deploy", "title": "Deploy?", "kind": "gate"}),
        json!({"verb": "ask", "title": "Size"}),
        json!({"verb": "update", "notice_id": "size#1", "options": [{"id": "s", "label": "Small"}]}),
        json!({"help": "ask"}),
    ] {
        let answer = call(input.clone());
        assert_eq!(refusal(&answer), ("use_ask", ASK_REFUSAL), "{input}");
        assert!(answer.get("data_calls").is_none() && answer.get("writes").is_none());
    }
}

#[test]
fn the_agent_session_and_request_are_never_taken_from_the_model() {
    for field in ["agent_did", "session_id", "request_id"] {
        let mut input = filing();
        input[field] = json!("forged");
        assert_eq!(
            refusal(&call(input)),
            (
                "host_field",
                "agent_did, session_id and request_id are recorded by the host; leave them out"
            )
        );
    }
}

#[test]
fn an_unknown_field_or_a_bad_value_is_one_sentence_naming_it() {
    assert_eq!(
        refusal(&call(json!({"verb": "list", "colour": "red"}))),
        (
            "bad_input",
            "unknown field colour; see {\"help\": \"topics\"}"
        )
    );
    assert_eq!(
        refusal(&call(json!({"verb": "file", "title": "No key"}))),
        (
            "bad_input",
            "file needs key, a short stable name for the subject"
        )
    );
    assert_eq!(
        refusal(&call(json!({"verb": "file", "key": "k"}))),
        (
            "bad_input",
            "file needs title, one line a person reads first"
        )
    );
    assert_eq!(
        refusal(&call(json!({"verb": "file", "key": "a#1", "title": "t"}))),
        ("bad_input", "key may not contain #")
    );
    assert_eq!(
        refusal(&call(
            json!({"verb": "file", "key": "k", "title": "t", "kind": "urgent"})
        )),
        ("bad_input", "kind must be finished, failed or flag")
    );
    assert_eq!(
        refusal(&call(json!({"verb": "list", "limit": 0}))),
        ("bad_input", "limit must be a whole number from 1 to 100")
    );
    assert_eq!(
        refusal(&call(json!({"verb": "get"}))),
        (
            "bad_input",
            "get needs notice_id, as a file or list call returned it"
        )
    );
}

#[test]
fn list_reads_one_page_newest_first_and_says_where_the_next_starts() {
    let answer = call(json!({"verb": "list"}));
    assert_eq!(
        requests(&answer),
        &vec![
            json!({"id": "list", "query": {"collection": "Notice", "filter": {"status": {"_eq": "open"}}, "order": {"created_at": "DESC"}, "limit": 21, "offset": 0, "fields": ["notice_id", "key", "kind", "title", "summary", "status", "agent_did", "session_id", "request_id", "expires_at", "created_at", "updated_at"]}})
        ]
    );
    let page: Vec<Value> = (0..3)
        .map(|n| json!({"notice_id": format!("k#{n}"), "status": "open"}))
        .collect();
    let answer = answered(
        json!({"verb": "list", "status": "all", "limit": 2, "offset": 4}),
        json!({"list": rows(json!(page))}),
    );
    assert_eq!(
        answer,
        json!({"ok": true, "notices": [page[0], page[1]], "next_offset": 6})
    );
    let all = call(json!({"verb": "list", "status": "all"}));
    assert_eq!(requests(&all)[0]["query"]["filter"], json!({}));
    let last = answered(
        json!({"verb": "list"}),
        json!({"list": rows(json!([page[0]]))}),
    );
    assert_eq!(last, json!({"ok": true, "notices": [page[0]]}));
}

#[test]
fn get_returns_one_notice_with_its_payload_or_says_there_is_none() {
    let answer = call(json!({"verb": "get", "notice_id": "k#1"}));
    let query = &requests(&answer)[0]["query"];
    assert_eq!(query["filter"], json!({"notice_id": {"_eq": "k#1"}}));
    assert!(
        query["fields"]
            .as_array()
            .unwrap()
            .contains(&json!("payload"))
    );
    let found = answered(
        json!({"verb": "get", "notice_id": "k#1"}),
        json!({"one": rows(json!([{"_docID": "bae-1", "notice_id": "k#1", "payload": "log"}]))}),
    );
    assert_eq!(
        found,
        json!({"ok": true, "notice": {"notice_id": "k#1", "payload": "log"}})
    );
    let missing = answered(
        json!({"verb": "get", "notice_id": "k#9"}),
        json!({"one": rows(json!([]))}),
    );
    assert_eq!(
        refusal(&missing),
        (
            "not_found",
            "no notice k#9 on this node; list shows the notice_id of each"
        )
    );
}

fn lookup(notice: Value, mine: bool) -> Value {
    json!({
        "one": rows(json!([notice.clone()])),
        "mine": rows(if mine { json!([notice]) } else { json!([]) })
    })
}

#[test]
fn changing_a_notice_reads_it_twice_to_tell_another_agents_notice_from_a_missing_one() {
    let answer = call(json!({"verb": "dismiss", "notice_id": "k#1"}));
    let queries: Vec<(&str, &Value)> = requests(&answer)
        .iter()
        .map(|r| (r["id"].as_str().unwrap(), &r["query"]["filter"]))
        .collect();
    assert_eq!(
        queries,
        vec![
            ("one", &json!({"notice_id": {"_eq": "k#1"}})),
            (
                "mine",
                &json!({"notice_id": {"_eq": "k#1"}, "agent_did": {"_eq": "$caller.did"}})
            ),
        ]
    );
    let theirs = answered(
        json!({"verb": "dismiss", "notice_id": "k#1"}),
        lookup(
            json!({"_docID": "bae-1", "notice_id": "k#1", "status": "open"}),
            false,
        ),
    );
    assert_eq!(
        refusal(&theirs),
        (
            "not_yours",
            "notice k#1 was filed by another Agent; only the Agent that filed a notice may change it"
        )
    );
}

#[test]
fn dismiss_closes_an_open_notice_and_returns_a_closed_one_unchanged() {
    let open = json!({"_docID": "bae-1", "notice_id": "k#1", "status": "open"});
    let answer = answered(
        json!({"verb": "dismiss", "notice_id": "k#1"}),
        lookup(open, true),
    );
    assert_eq!(
        answer["writes"],
        json!([{"op": "update", "collection": "Notice", "doc_id": "bae-1", "fields": {"status": "dismissed", "updated_at": NOW_TEXT}}])
    );
    assert_eq!(answer["dismissed"], json!(true));
    assert_eq!(answer["notice"]["status"], json!("dismissed"));
    assert!(answer["notice"].get("_docID").is_none());
    let closed = json!({"_docID": "bae-1", "notice_id": "k#1", "status": "expired"});
    let unchanged = answered(
        json!({"verb": "dismiss", "notice_id": "k#1"}),
        lookup(closed, true),
    );
    assert_eq!(
        unchanged,
        json!({"ok": true, "dismissed": false, "notice": {"notice_id": "k#1", "status": "expired"}})
    );
}

#[test]
fn update_edits_only_an_open_notice_and_only_what_it_names() {
    let open = json!({"_docID": "bae-1", "notice_id": "k#1", "status": "open", "title": "old"});
    let answer = answered(
        json!({"verb": "update", "notice_id": "k#1", "title": "new", "expires_in_minutes": 60}),
        lookup(open.clone(), true),
    );
    assert_eq!(
        answer["writes"],
        json!([{"op": "update", "collection": "Notice", "doc_id": "bae-1", "fields": {"title": "new", "expires_at": "2026-12-17T13:00:00Z", "updated_at": NOW_TEXT}}])
    );
    assert_eq!(answer["notice"]["title"], json!("new"));
    let closed = answered(
        json!({"verb": "update", "notice_id": "k#1", "title": "new"}),
        lookup(
            json!({"_docID": "bae-1", "notice_id": "k#1", "status": "dismissed"}),
            true,
        ),
    );
    assert_eq!(
        refusal(&closed),
        (
            "not_open",
            "notice k#1 is dismissed, not open; file again to open a new one"
        )
    );
    assert_eq!(
        refusal(&call(json!({"verb": "update", "notice_id": "k#1"}))),
        (
            "bad_input",
            "update needs at least one of kind, title, summary, payload or expires_in_minutes"
        )
    );
}

#[test]
fn delete_removes_this_agents_notice() {
    let answer = answered(
        json!({"verb": "delete", "notice_id": "k#1"}),
        lookup(
            json!({"_docID": "bae-1", "notice_id": "k#1", "status": "dismissed"}),
            true,
        ),
    );
    assert_eq!(
        answer,
        json!({"ok": true, "deleted": "k#1", "writes": [{"op": "delete", "collection": "Notice", "doc_id": "bae-1", "fields": {}}]})
    );
}

#[test]
fn a_failed_read_is_one_sentence_with_the_hosts_reason() {
    let answer = answered(
        json!({"verb": "list"}),
        json!({"list": {"error": "collection Notice has no installed schema"}}),
    );
    assert_eq!(
        refusal(&answer),
        (
            "data_unavailable",
            "the inbox could not read notices: collection Notice has no installed schema"
        )
    );
}

#[test]
fn the_host_fields_of_a_round_are_not_arguments() {
    let answer = call(json!({"verb": "list", "data_calls": true, "state": null}));
    assert_eq!(requests(&answer).len(), 1);
}

/// The node's side of a filing round: the `highest` query over `store`,
/// whose notices are `(number, created_at second)`. The node orders by the
/// field the request names, so a test can tell an order by time from one by
/// number.
fn read(store: &[(u64, u64)], request: &Value) -> Value {
    let query = &request["query"];
    assert_eq!(query["filter"]["number"], json!({"_geq": 1}));
    let mut found: Vec<&(u64, u64)> = store.iter().collect();
    match query["order"].as_object().and_then(|o| o.iter().next()) {
        Some((field, direction)) if field == "number" && direction == "DESC" => {
            found.sort_by_key(|notice| std::cmp::Reverse(notice.0));
        }
        Some((field, direction)) if field == "created_at" && direction == "DESC" => {
            found.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        }
        order => panic!("the fake node has no order {order:?}"),
    }
    let limit = query["limit"].as_u64().unwrap() as usize;
    let rows_read: Vec<Value> = found
        .iter()
        .take(limit)
        .map(|(number, _)| json!({"number": number}))
        .collect();
    rows(Value::Array(rows_read))
}

#[test]
fn three_hundred_filings_under_one_key_each_read_one_row_and_ignore_the_clock() {
    let mut store: Vec<(u64, u64)> = Vec::new();
    for n in 1..=300u64 {
        let asked = call(filing());
        let highest = requests(&asked)
            .iter()
            .find(|r| r["id"] == json!("highest"))
            .unwrap();
        assert_eq!(highest["query"]["limit"], json!(1), "filing {n}");
        let checking = answered(
            filing(),
            json!({"highest": read(&store, highest), "open": rows(json!([]))}),
        );
        let taken = &requests(&checking)[0];
        assert_eq!(
            taken["query"]["filter"],
            json!({"notice_id": {"_eq": format!("nightly-build#{n}")}}),
            "filing {n}"
        );
        let mut last = filing();
        last["state"] = checking["data_calls"]["state"].clone();
        let answer = answered(last, json!({"taken": rows(json!([]))}));
        assert_eq!(answer["filed"], json!("created"), "{answer}");
        assert_eq!(answer["notice_id"], json!(format!("nightly-build#{n}")));
        assert_eq!(answer["writes"][0]["fields"]["number"], json!(n));
        // three filings a second, and after the hundredth the clock steps
        // back a day: the later notices are stamped before the earlier ones
        let second = if n <= 100 { 86_400 + n / 3 } else { n / 3 };
        store.push((n, second));
    }
}
