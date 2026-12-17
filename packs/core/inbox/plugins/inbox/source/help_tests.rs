use serde_json::{Value, json};

fn call(input: Value) -> Value {
    serde_json::from_str(&crate::run(&input.to_string(), 0)).expect("the answer is JSON")
}

#[test]
fn topics_lists_every_topic_the_schema_offers() {
    assert_eq!(
        call(json!({"help": "topics"})),
        json!({"ok": true, "help": "topics", "text": "Call with {\"help\": \"<topic>\"} for one of these topics:\n- filing: filing a notice, the key that keeps one notice per subject, and what is refused\n- reading: listing and reading notices, and who can read them\n- lifecycle: open, acknowledged, dismissed and expired, and changing a notice\n"})
    );
}

#[test]
fn each_topic_is_its_help_file_and_stands_alone() {
    for (topic, text) in [
        ("filing", include_str!("../help/filing.md")),
        ("reading", include_str!("../help/reading.md")),
        ("lifecycle", include_str!("../help/lifecycle.md")),
    ] {
        assert_eq!(
            call(json!({"help": topic, "verb": "delete"})),
            json!({"ok": true, "help": topic, "text": text})
        );
    }
}

#[test]
fn the_filing_topic_sends_questions_to_ask() {
    let text = include_str!("../help/filing.md");
    assert!(text.contains("A notice never asks."), "{text}");
    assert!(text.contains("call the ask\n  tool"), "{text}");
}

#[test]
fn an_unknown_topic_names_the_topics() {
    assert_eq!(
        call(json!({"help": "sql"})),
        json!({"ok": false, "refusal": {"code": "bad_input", "message": "unknown help topic sql; topics: filing, reading, lifecycle"}})
    );
}
