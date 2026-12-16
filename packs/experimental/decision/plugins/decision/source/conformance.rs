//! Replays the Lean decision models of `proofs/Packs/Decision.lean` against
//! this plugin. `proofs/families.schema.json` holds every case the models emit
//! (each function over its whole domain); each test runs production Rust on
//! every case and takes its expectation from the model alone.
use super::*;
use crate::providers::resolve_endpoint;
use crate::schema::check_question;

const SCHEMA: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../../proofs/families.schema.json"
);
const PREFIX: &str = "packs_decision_";
const REPLAYED: [&str; 9] = [
    "packs_decision_answer_fits",
    "packs_decision_host_error_retryable",
    "packs_decision_provider_requires_key",
    "packs_decision_provider_supports_images",
    "packs_decision_question_accepted",
    "packs_decision_refusal_class",
    "packs_decision_refusal_retryable",
    "packs_decision_round",
    "packs_decision_route",
];

fn families() -> Map<String, Value> {
    let text =
        std::fs::read_to_string(SCHEMA).unwrap_or_else(|err| panic!("reading {SCHEMA}: {err}"));
    let schema: Value = serde_json::from_str(&text).expect("families.schema.json is JSON");
    schema["functions"].as_object().expect("functions").clone()
}

fn domain(shape: &Value) -> usize {
    match shape {
        Value::String(name) if name == "bool" => 2,
        shape => shape["values"]
            .as_array()
            .unwrap_or_else(|| panic!("no finite domain: {shape}"))
            .len(),
    }
}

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

fn type_word(question_type: &str) -> &str {
    match question_type {
        "choice" | "noul" | "score" => question_type,
        "unknown" => "ranking",
        other => panic!("unknown question type {other}"),
    }
}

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
        "the families of Packs.Decision and the replays here differ"
    );
}

#[test]
fn provider_requires_key() {
    replay("packs_decision_provider_requires_key", |input| {
        let p = Provider::parse(Some(&json!(word(input, "provider")))).unwrap();
        json!(p.requires_key())
    });
}

#[test]
fn provider_supports_images() {
    replay("packs_decision_provider_supports_images", |input| {
        let p = Provider::parse(Some(&json!(word(input, "provider")))).unwrap();
        json!(p.supports_images())
    });
}

#[test]
fn question_accepted() {
    replay("packs_decision_question_accepted", |input| {
        let answers = criteria(word(input, "criteria"))
            .into_iter()
            .map(|criteria| {
                let mut question = json!({
                    "type": type_word(word(input, "question_type")),
                    "instructions": "Does this action need confirmation?",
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
    replay("packs_decision_route", |input| {
        let value = match word(input, "endpoint") {
            "absent" => None,
            "null" => Some(Value::Null),
            "local_preset" => Some(json!("local")),
            "spark1" => Some(json!("spark-1")),
            "spark2" => Some(json!("spark-2")),
            "explicit_origin" => Some(json!("http://127.0.0.1:8080")),
            "origin_with_path" => Some(json!("http://127.0.0.1:8080/v1/systemone")),
            "origin_with_userinfo" => Some(json!("http://user:pass@127.0.0.1:8080")),
            "unknown_name" => Some(json!("spark-3")),
            "not_text" => Some(json!(1)),
            other => panic!("unknown endpoint {other}"),
        };
        match resolve_endpoint(value.as_ref()) {
            Ok(ep) => match ep.name.as_str() {
                "local" => json!("local_preset"),
                "spark-1" => json!("spark1"),
                "spark-2" => json!("spark2"),
                _ => json!("explicit_origin"),
            },
            Err(_) => json!("rejected"),
        }
    });
}

#[test]
fn round() {
    replay("packs_decision_round", |input| {
        let op = word(input, "op");
        let has_results = flag(input, "has_results");
        let http_offered = flag(input, "http_offered");
        let key_present = flag(input, "key_present");
        let images_allowed = flag(input, "images_allowed");
        let work_fits = flag(input, "work_fits");

        let context = if work_fits {
            "short".to_owned()
        } else {
            "x".repeat(MAX_WORK_BYTES + 1)
        };
        let mut call = json!({
            "op": op,
            "context": context,
            "questions": {
                "q": {"type": "noul", "instructions": "Is this risky?"}
            },
        });
        if op == "decide" {
            if !key_present {
                call["provider"] = json!("typesafe");
            } else if !images_allowed {
                call["provider"] = json!("nemotron");
                call["images"] = json!([{"mime": "image/jpeg", "data_base64": "AAAA"}]);
            } else {
                call["provider"] = json!("d3_mini");
            }
        }
        if http_offered {
            call["http_calls"] = json!(true);
        }
        if has_results {
            if op == "history" {
                call["data_results"] = json!({"history": {"result": {"rows": []}}});
            } else {
                let body = if op == "health" {
                    json!({"status": "ready"}).to_string()
                } else {
                    json!({"answers": {"q": {"type": "noul", "noul": 0.2}}}).to_string()
                };
                call["http_results"] = json!({"decision": {"status": 200, "body": body}});
            }
        }
        let env_lookup = |_: &str| {
            if key_present {
                Some("test-key".to_owned())
            } else {
                None
            }
        };
        match run_with_env(&call, env_lookup) {
            Ok(out) if out.get("op") == Some(&json!("help")) => json!("help"),
            Ok(out) if out.get("http_calls").is_some() => json!("request_http"),
            Ok(out) if out.get("data_calls").is_some() => json!("request_data"),
            Ok(out) if out.get("ok") == Some(&json!(true)) => json!("answer"),
            Ok(other) => panic!("unexpected ok output: {other}"),
            Err(err) if err.error.contains("no HTTP calls") => json!("refuse_no_http"),
            Err(err) if err.error.contains("requires environment variable") => {
                json!("refuse_missing_key")
            }
            Err(err) if err.error.contains("is text-only and does not accept images") => {
                json!("refuse_images")
            }
            Err(err) if err.error.contains("bytes of work") => json!("refuse_work"),
            Err(err) => panic!("unexpected error: {err:?}"),
        }
    });
}

#[test]
fn answer_fits_model() {
    replay("packs_decision_answer_fits", |input| {
        let asked = type_word(word(input, "asked"));
        let answered = type_word(word(input, "answered"));
        let val = match word(input, "value") {
            "number" => json!(0.75),
            "text" => json!("option-a"),
            "absent" => Value::Null,
            other => panic!("unknown answer value {other}"),
        };
        let mut ans = Map::new();
        ans.insert("type".into(), json!(answered));
        if !val.is_null() {
            ans.insert(answered.into(), val);
        }
        json!(answer_fits(asked, &Value::Object(ans)))
    });
}

fn status_code(name: &str) -> u64 {
    match name {
        "unauthorized" => 401,
        "forbidden" => 403,
        "bad_request" => 400,
        "unprocessable" => 422,
        "too_many_requests" => 429,
        "unavailable" => 503,
        "internal" => 500,
        "gateway_timeout" => 504,
        "not_found" => 404,
        "redirect" => 302,
        other => panic!("unknown status {other}"),
    }
}

#[test]
fn refusal_class() {
    replay("packs_decision_refusal_class", |input| {
        let f = refusal("local", status_code(word(input, "status")), "detail");
        if f.error.contains("bearer token") {
            json!("token")
        } else if f.error.contains("rejected the questions") {
            json!("rejected")
        } else if f.error.contains("is busy") {
            json!("busy")
        } else if f.error.contains("failed (HTTP") {
            json!("failed")
        } else {
            json!("other")
        }
    });
}

#[test]
fn refusal_retryable() {
    replay("packs_decision_refusal_retryable", |input| {
        let f = refusal("local", status_code(word(input, "status")), "detail");
        json!(f.retryable)
    });
}

#[test]
fn host_error_retryable() {
    replay("packs_decision_host_error_retryable", |input| {
        let msg = match word(input, "kind") {
            "timed_out" => "the http request timed out after 10000ms",
            "unreachable" => "host could not be reached",
            "dropped" => "the http request to http://127.0.0.1:8000/v1/systemone failed",
            "cut_off" => "response was cut off before EOF",
            "host_refused" => "destination is outside the OutboundHttp grant",
            other => panic!("unknown host error {other}"),
        };
        json!(host_error("local", msg).retryable)
    });
}
