//! Replays the Lean decision models of `proofs/Packs/D3Decision.lean` against
//! this plugin. `proofs/families.schema.json` holds every case the models
//! emit (each function over its whole domain); each test below runs the
//! plugin's own code on every case of one family and takes its expectation
//! from the model alone.
use super::*;

const SCHEMA: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../../proofs/families.schema.json"
);
const PREFIX: &str = "packs_d3_decision_";
/// The families this file replays, one test each.
const REPLAYED: [&str; 7] = [
    "packs_d3_decision_answer_fits",
    "packs_d3_decision_host_error_retryable",
    "packs_d3_decision_question_accepted",
    "packs_d3_decision_refusal_class",
    "packs_d3_decision_refusal_retryable",
    "packs_d3_decision_round",
    "packs_d3_decision_route",
];

fn families() -> Map<String, Value> {
    let text =
        std::fs::read_to_string(SCHEMA).unwrap_or_else(|err| panic!("reading {SCHEMA}: {err}"));
    let schema: Value = serde_json::from_str(&text).expect("families.schema.json is JSON");
    schema["functions"].as_object().expect("functions").clone()
}

/// The number of values of one input field's wire shape.
fn domain(shape: &Value) -> usize {
    match shape {
        Value::String(name) if name == "bool" => 2,
        shape => shape["values"]
            .as_array()
            .unwrap_or_else(|| panic!("no finite domain: {shape}"))
            .len(),
    }
}

/// Runs `production` on every case of the family `key` and compares its
/// answer with the model's. The cases must be the family's whole domain.
fn replay(key: &str, production: impl Fn(&Value) -> Value) {
    assert!(REPLAYED.contains(&key), "{key} is not listed in REPLAYED");
    let families = families();
    let family = families
        .get(key)
        .unwrap_or_else(|| panic!("no family {key} in {SCHEMA}"));
    let cases = family["cases"]
        .as_array()
        .unwrap_or_else(|| panic!("family {key} has no cases"));
    let whole: usize = family["input"]["fields"]
        .as_array()
        .expect("input fields")
        .iter()
        .map(|field| domain(&field[1]))
        .product();
    assert_eq!(
        cases.len(),
        whole,
        "{key}: the cases are not the whole domain"
    );
    for case in cases {
        let input = &case["input"];
        assert_eq!(production(input), case["expected"], "{key} on {input}");
    }
}

fn flag(input: &Value, field: &str) -> bool {
    input[field]
        .as_bool()
        .unwrap_or_else(|| panic!("{field} is not a bool in {input}"))
}

fn word<'a>(input: &'a Value, field: &str) -> &'a str {
    input[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} is not a string in {input}"))
}

/// The `type` word of a model question type; `unknown` is a word D3 has no
/// question for.
fn type_word(question_type: &str) -> &str {
    match question_type {
        "choice" | "noul" | "score" => question_type,
        "unknown" => "ranking",
        other => panic!("unknown question type {other}"),
    }
}

/// `count` option names, each mapped to a description or null.
fn options(count: usize) -> Value {
    Value::Object(
        (0..count)
            .map(|i| {
                let description = if i % 2 == 0 {
                    json!("described")
                } else {
                    Value::Null
                };
                (format!("option-{i}"), description)
            })
            .collect(),
    )
}

fn labels(count: usize) -> Value {
    Value::Array((0..count).map(|i| json!(format!("label-{i}"))).collect())
}

/// Every criteria value the model's shape stands for, at its bounds.
fn criteria(shape: &str) -> Vec<Option<Value>> {
    match shape {
        "absent" => vec![None],
        "options" => vec![Some(options(2)), Some(options(MAX_CRITERIA))],
        "options_miscounted" => vec![
            Some(options(0)),
            Some(options(1)),
            Some(options(MAX_CRITERIA + 1)),
        ],
        "options_mistyped" => vec![Some(json!({"a": "described", "b": 2}))],
        "labels" => vec![Some(labels(2)), Some(labels(MAX_CRITERIA))],
        "labels_miscounted" => vec![
            Some(labels(0)),
            Some(labels(1)),
            Some(labels(MAX_CRITERIA + 1)),
        ],
        "labels_mistyped" => vec![Some(json!(["low", 2])), Some(json!(["low", null]))],
        "scalar" => vec![Some(json!("low, high")), Some(json!(3)), Some(Value::Null)],
        other => panic!("unknown criteria {other}"),
    }
}

/// The one answer every realization of a case gives.
fn agreed(answers: Vec<Value>, input: &Value) -> Value {
    assert!(
        answers.iter().all(|answer| *answer == answers[0]),
        "realizations disagree on {input}: {answers:?}"
    );
    answers[0].clone()
}

#[test]
fn every_family_of_this_plugin_is_replayed() {
    let mut emitted: Vec<String> = families()
        .keys()
        .filter(|key| key.starts_with(PREFIX))
        .cloned()
        .collect();
    emitted.sort();
    assert_eq!(
        emitted, REPLAYED,
        "the families of Packs.D3Decision and the replays here differ"
    );
}

#[test]
fn question_accepted() {
    replay("packs_d3_decision_question_accepted", |input| {
        let answers = criteria(word(input, "criteria"))
            .into_iter()
            .map(|criteria| {
                let mut question = json!({
                    "type": type_word(word(input, "question_type")),
                    "instructions": "Does this host need attention now?",
                });
                if let Some(criteria) = criteria {
                    question["criteria"] = criteria;
                }
                json!(check_question(&question).is_ok())
            })
            .collect();
        agreed(answers, input)
    });
}

#[test]
fn route() {
    replay("packs_d3_decision_route", |input| {
        let value = match word(input, "server") {
            "absent" => None,
            "null" => Some(Value::Null),
            "spark1" => Some(json!("spark-1")),
            "spark2" => Some(json!("spark-2")),
            "unknown_name" => Some(json!("spark-3")),
            "not_text" => Some(json!(1)),
            other => panic!("unknown server {other}"),
        };
        match server(value.as_ref()) {
            Ok(routed) => {
                assert!(SERVERS.contains(&routed), "{routed:?} is not a known server");
                json!(routed.0.replace('-', ""))
            }
            Err(_) => json!("rejected"),
        }
    });
}

#[test]
fn round() {
    replay("packs_d3_decision_round", |input| {
        let context = if flag(input, "work_fits") {
            "x".repeat(MAX_WORK_BYTES / 2)
        } else {
            "x".repeat(MAX_WORK_BYTES)
        };
        let mut call = json!({
            "context": context,
            "questions": {"wake": {"type": "noul", "instructions": "Act now?"}},
        });
        if flag(input, "http_offered") {
            call["http_calls"] = json!(true);
        }
        if flag(input, "has_results") {
            let body = json!({"answers": {"wake": {"type": "noul", "noul": 0.9}}}).to_string();
            call["http_results"] = json!({REQUEST_ID: {"status": 200, "body": body}});
        }
        match run(&call) {
            Ok(output) if output["ok"] == true => json!("answer"),
            Ok(output) => {
                let requests = output["http_calls"]["requests"].as_array().expect("requests");
                assert_eq!(requests.len(), 1, "one request per call");
                json!("request")
            }
            Err(failure) if failure.error.contains("no HTTP calls") => json!("refuse_no_http"),
            Err(failure) if failure.error.contains("bytes of work") => json!("refuse_work"),
            Err(failure) => panic!("unexpected failure on {input}: {}", failure.error),
        }
    });
}

#[test]
fn answer_fits_the_question() {
    replay("packs_d3_decision_answer_fits", |input| {
        let asked = type_word(word(input, "asked"));
        let value = match word(input, "value") {
            "number" => Some(json!(0.7)),
            "text" => Some(json!("disk")),
            "absent" => None,
            other => panic!("unknown value {other}"),
        };
        // An answer of no known type names another type, or none.
        let types = match word(input, "answered") {
            "unknown" => vec![Some("ranking"), None],
            answered => vec![Some(answered)],
        };
        let answers = types
            .into_iter()
            .map(|answered| {
                let mut answer = Map::new();
                if let Some(answered) = answered {
                    answer.insert("type".into(), json!(answered));
                }
                if let Some(value) = &value {
                    answer.insert(asked.into(), value.clone());
                }
                json!(answer_fits(asked, &Value::Object(answer)))
            })
            .collect();
        agreed(answers, input)
    });
}

/// The HTTP statuses a model status stands for.
fn statuses(status: &str) -> Vec<u64> {
    match status {
        "unauthorized" => vec![401],
        "forbidden" => vec![403],
        "bad_request" => vec![400],
        "unprocessable" => vec![422],
        "too_many_requests" => vec![429],
        "unavailable" => vec![503],
        "internal" => vec![500, 599],
        "gateway_timeout" => vec![504],
        "not_found" => vec![404],
        "redirect" => vec![302, 0, 600],
        other => panic!("unknown status {other}"),
    }
}

#[test]
fn refusal_class() {
    replay("packs_d3_decision_refusal_class", |input| {
        let answers = statuses(word(input, "status"))
            .into_iter()
            .map(|status| {
                let error = refusal("spark-1", status, "the detail").error;
                let class = [
                    ("token", "requires a bearer token"),
                    ("rejected", "rejected the questions"),
                    ("busy", "is busy"),
                    ("failed", "failed (HTTP"),
                    ("other", "answered HTTP"),
                ]
                .into_iter()
                .find(|(_, said)| error.contains(said))
                .unwrap_or_else(|| panic!("unclassified refusal: {error}"));
                json!(class.0)
            })
            .collect();
        agreed(answers, input)
    });
}

#[test]
fn refusal_retryable() {
    replay("packs_d3_decision_refusal_retryable", |input| {
        let answers = statuses(word(input, "status"))
            .into_iter()
            .map(|status| json!(refusal("spark-1", status, "the detail").retryable))
            .collect();
        agreed(answers, input)
    });
}

#[test]
fn host_error_retryable() {
    replay("packs_d3_decision_host_error_retryable", |input| {
        let error = match word(input, "host_error") {
            "timed_out" => "the http request timed out after 10000 ms",
            "unreachable" => "the host could not be reached",
            "request_failed" => "the http request to http://100.74.68.88:8000/v1/systemone failed",
            "cut_off" => "the response was cut off",
            "refused" => "the url is outside the plugin's network grant",
            other => panic!("unknown host error {other}"),
        };
        json!(host_error("spark-1", error).retryable)
    });
}
