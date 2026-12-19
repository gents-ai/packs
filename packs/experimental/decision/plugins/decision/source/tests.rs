use super::*;

fn input() -> Value {
    json!({
        "context": {"host": "macbook", "action": "press #4", "target": "Send"},
        "questions": {
            "irreversible": {"type": "noul", "instructions": "Is this action irreversible?"},
            "category": {
                "type": "choice",
                "instructions": "Which risk category applies?",
                "criteria": {"send": "Sending a message", "other": null}
            },
            "risk": {
                "type": "score",
                "instructions": "How risky is this action?",
                "criteria": ["Safe", "Low", "Medium", "High", "Critical"]
            }
        },
        "http_calls": true
    })
}

fn schema_input() -> Value {
    json!({
        "context": {"host": "macbook", "action": "press #4", "target": "Send"},
        "schema": {
            "name": "DarwinActionRisk",
            "fields": {
                "irreversible": {"type": "boolean", "instructions": "Is this action irreversible?", "threshold": 0.6},
                "category": {"type": "enum", "instructions": "Which risk category applies?", "options": {"send": "Sending a message", "other": null}},
                "risk": {"type": "score", "instructions": "How risky is this action?", "scale": ["Safe", "Low", "Medium", "High", "Critical"]}
            }
        },
        "http_calls": true
    })
}

fn with_results(mut base: Value, result: Value) -> Value {
    base["http_results"] = json!({ "decision": result });
    base
}

fn ok_body() -> String {
    json!({
        "model": "vllm-sr/d3-mini",
        "answers": {
            "irreversible": {"type": "noul", "noul": 0.96},
            "category": {"type": "choice", "choice": "send", "probabilities": {"send": 0.98, "other": 0.02}},
            "risk": {"type": "score", "score": 3.7, "probabilities": {"0": 0.01, "1": 0.02, "2": 0.05, "3": 0.12, "4": 0.80}}
        },
        "usage": {"input_tokens": 90, "output_tokens": 0}
    })
    .to_string()
}

fn failure(i: &Value) -> Failure {
    run_with_env(i, |_| None).expect_err("expected failure")
}

#[test]
fn defaults_to_d3_mini_local_and_maps_context_to_state() {
    let out = run_with_env(&input(), |_| None).unwrap();
    let request = &out["http_calls"]["requests"][0];
    assert_eq!(request["method"], "POST");
    assert_eq!(request["url"], "http://127.0.0.1:8000/v1/systemone");
    let body: Value = serde_json::from_str(request["body"].as_str().unwrap()).unwrap();
    assert!(
        body.get("model").is_none(),
        "self-hosted defaults omit model so server picks its loaded model"
    );
    assert_eq!(body["state"], input()["context"]);
    assert_eq!(body["questions"], input()["questions"]);

    let mut with_model = input();
    with_model["model"] = json!("vllm-sr/d3");
    let out2 = run_with_env(&with_model, |_| None).unwrap();
    let body2: Value =
        serde_json::from_str(out2["http_calls"]["requests"][0]["body"].as_str().unwrap()).unwrap();
    assert_eq!(body2["model"], "vllm-sr/d3");
}

#[test]
fn routes_named_presets_and_explicit_origins() {
    for (endpoint, expected_url) in [
        ("local", "http://127.0.0.1:8000/v1/systemone"),
        (
            "http://127.0.0.1:9123",
            "http://127.0.0.1:9123/v1/systemone",
        ),
        (
            "https://decision.example.com",
            "https://decision.example.com/v1/systemone",
        ),
    ] {
        let mut i = input();
        i["endpoint"] = json!(endpoint);
        let out = run_with_env(&i, |_| None).unwrap();
        assert_eq!(out["http_calls"]["requests"][0]["url"], expected_url);
    }
}

#[test]
fn rejects_unsafe_or_malformed_endpoints() {
    for bad in [
        json!("spark-3"),
        json!("http://127.0.0.1:8000/v1/systemone"),
        json!("http://127.0.0.1:8000?a=1"),
        json!("http://user:pass@127.0.0.1:8000"),
        json!("ftp://127.0.0.1:8000"),
        json!("http://127.0.0.1:0"),
        json!("http://127.0.0.1:08000"),
        json!("http://foo:bar:8000"),
        json!("http://::1"),
        json!(123),
    ] {
        let mut i = input();
        i["endpoint"] = bad;
        assert!(!failure(&i).retryable);
    }
}

#[test]
fn hosted_providers_pin_origin_and_require_allow_listed_key() {
    for (provider, expected_url, env_var, header_name, expect_bearer) in [
        (
            "typesafe",
            "https://api.typesafe.ai/v1/systemone",
            "TYPESAFE_API_KEY",
            "authorization",
            true,
        ),
        (
            "openrouter",
            "https://openrouter.ai/api/v1/decisions",
            "OPENROUTER_API_KEY",
            "authorization",
            true,
        ),
        (
            "openai",
            "https://api.openai.com/v1/decisions",
            "OPENAI_API_KEY",
            "authorization",
            true,
        ),
        (
            "google",
            "https://generativelanguage.googleapis.com/v1beta/decisions",
            "GEMINI_API_KEY",
            "x-goog-api-key",
            false,
        ),
    ] {
        let mut i = input();
        i["provider"] = json!(provider);

        // Missing key fails with non-retryable error naming env var, never leaking secrets.
        let err = run_with_env(&i, |_| None).unwrap_err();
        assert!(!err.retryable);
        assert!(err.error.contains(env_var), "{provider}: {}", err.error);

        // Custom endpoint is refused for hosted providers so keys can never be exfiltrated.
        let mut hijacked = i.clone();
        hijacked["endpoint"] = json!("https://evil.example.com");
        assert!(run_with_env(&hijacked, |_| Some("secret-token".into())).is_err());

        // Present key routes to pinned HTTPS origin with proper auth header.
        let out = run_with_env(&i, |k| (k == env_var).then(|| "secret-token".into())).unwrap();
        let req = &out["http_calls"]["requests"][0];
        assert_eq!(req["url"], expected_url);
        let expected_hdr = if expect_bearer {
            "Bearer secret-token"
        } else {
            "secret-token"
        };
        assert_eq!(req["headers"][header_name], expected_hdr);
    }
}

#[test]
fn openai_wire_codec_encodes_predicate_and_normalizes_array_answers() {
    let mut i = schema_input();
    i["provider"] = json!("openai");
    i["images"] = json!([{"mime": "image/jpeg", "data_base64": "AAAA"}]);

    let req_out = run_with_env(&i, |k| (k == "OPENAI_API_KEY").then(|| "sk-test".into())).unwrap();
    let req = &req_out["http_calls"]["requests"][0];
    assert_eq!(req["url"], "https://api.openai.com/v1/decisions");
    let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["model"], "gpt-6-luna");
    assert_eq!(body["input"][0]["content"][0]["type"], "input_json");
    assert_eq!(body["input"][0]["content"][1]["type"], "input_image");
    assert!(
        body["questions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|q| q["type"] == "predicate")
    );

    let openai_resp = json!({
        "model": "gpt-6-luna",
        "answers": [
            {"name": "irreversible", "type": "predicate", "probability": 0.91},
            {"name": "category", "type": "choice", "value": "send"},
            {"name": "risk", "type": "score", "value": 3.5}
        ]
    })
    .to_string();
    let done = run_with_env(
        &with_results(i, json!({"status": 200, "body": openai_resp})),
        |_| None,
    )
    .unwrap();
    assert_eq!(done["ok"], true);
    assert_eq!(done["record"]["irreversible"], true);
    assert_eq!(done["record"]["category"], "send");
    assert_eq!(done["record"]["risk"], 3.5);
    assert_eq!(done["recorded"], true);
    assert_eq!(done["writes"][0]["collection"], "DecisionRecord");
}

#[test]
fn google_and_typesafe_multimodal_images_and_nemotron_rejection() {
    // Google inlineData
    let mut g = input();
    g["provider"] = json!("google");
    g["images"] = json!([{"mime": "image/png", "data_base64": "BBBB"}]);
    let g_req = run_with_env(&g, |k| (k == "GEMINI_API_KEY").then(|| "gk".into())).unwrap();
    let g_body: Value =
        serde_json::from_str(g_req["http_calls"]["requests"][0]["body"].as_str().unwrap()).unwrap();
    assert_eq!(g_body["model"], "gemini-decision-2");
    assert_eq!(g_body["input"][1]["inlineData"]["mimeType"], "image/png");

    // d3_mini / vLLM /v1/systemone puts data URLs in top-level `images`, keeping `state` clean
    let mut d3 = input();
    d3["provider"] = json!("d3_mini");
    d3["images"] = json!([{"mime": "image/jpeg", "data_base64": "EEEE"}]);
    let d3_req = run_with_env(&d3, |_| None).unwrap();
    let d3_body: Value = serde_json::from_str(
        d3_req["http_calls"]["requests"][0]["body"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(d3_body["state"], d3["context"]);
    assert_eq!(d3_body["images"], json!(["data:image/jpeg;base64,EEEE"]));

    // TypeSafe assets + danger-zone header + frames reference in state
    let mut ts = input();
    ts["provider"] = json!("typesafe");
    ts["images"] = json!([{"mime": "image/jpeg", "data_base64": "CCCC"}]);
    let ts_req = run_with_env(&ts, |k| (k == "TYPESAFE_API_KEY").then(|| "tk".into())).unwrap();
    let req = &ts_req["http_calls"]["requests"][0];
    assert_eq!(req["headers"]["TypeSafe-Danger-Zone-Images"], "true");
    let ts_body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
    assert_eq!(ts_body["assets"]["image_0"]["format"], "jpg");
    assert_eq!(ts_body["state"]["frames"], json!(["image_0"]));

    // Nemotron refuses images
    let mut nem = input();
    nem["provider"] = json!("nemotron");
    nem["images"] = json!([{"mime": "image/jpeg", "data_base64": "DDDD"}]);
    let err = run_with_env(&nem, |_| None).unwrap_err();
    assert!(err.error.contains("text-only"));
}

#[test]
fn schema_decodes_typed_record_and_emits_defra_write_without_stamped_or_secret_fields() {
    let mut i = schema_input();
    i["images"] = json!([{"mime": "image/jpeg", "data_base64": "SUPER_LARGE_IMAGE_B64"}]);
    i["triggered_by"] = json!("trigger:darwin-safety");
    i["tags"] = json!(["darwin", "safety", "darwin"]);
    let done = run_with_env(
        &with_results(i.clone(), json!({"status": 200, "body": ok_body()})),
        |_| None,
    )
    .unwrap();
    assert_eq!(done["ok"], true);
    assert_eq!(done["schema_name"], "DarwinActionRisk");
    let hash1 = done["schema_hash"].as_str().unwrap().to_owned();
    assert!(hash1.starts_with("sha256:") && hash1.len() == 71);
    assert_eq!(done["triggered_by"], "trigger:darwin-safety");
    assert_eq!(done["tags"], json!(["darwin", "safety"]));
    assert_eq!(done["record"]["irreversible"], true);
    assert_eq!(done["record"]["category"], "send");
    assert_eq!(done["record"]["risk"], 3.7);
    assert_eq!(done["recorded"], true);

    let write = &done["writes"][0];
    assert_eq!(write["op"], "insert");
    assert_eq!(write["collection"], "DecisionRecord");
    let fields = write["fields"].as_object().unwrap();
    assert!(
        !fields.contains_key("caller_did"),
        "stamped field must be omitted"
    );
    assert_eq!(fields["schema_name"], "DarwinActionRisk");
    assert_eq!(fields["schema_hash"], hash1);
    assert_eq!(fields["triggered_by"], "trigger:darwin-safety");
    assert_eq!(fields["tags"], json!(["darwin", "safety"]));
    assert_eq!(fields["provider"], "d3_mini");
    assert_eq!(fields["ok"], true);
    assert!(!write.to_string().contains("SUPER_LARGE_IMAGE_B64"));
    // Frame hash is cryptographically bound into both the response and DecisionRecord context_json.
    let img_hashes = done["image_hashes"].as_array().unwrap();
    assert_eq!(img_hashes.len(), 1);
    assert!(img_hashes[0].as_str().unwrap().starts_with("sha256:"));
    let ctx_persisted: Value =
        serde_json::from_str(fields["context_json"].as_str().unwrap()).unwrap();
    assert_eq!(ctx_persisted["_image_hashes"], json!(img_hashes));

    // Changing a schema threshold changes schema_hash; omitting tags omits the field (never emits []).
    let mut i2 = schema_input();
    i2["schema"]["fields"]["irreversible"]["threshold"] = json!(0.8);
    let done2 = run_with_env(
        &with_results(i2, json!({"status": 200, "body": ok_body()})),
        |_| None,
    )
    .unwrap();
    assert_ne!(done2["schema_hash"], hash1);
    let fields2 = done2["writes"][0]["fields"].as_object().unwrap();
    assert!(
        !fields2.contains_key("tags"),
        "empty tags must be omitted, never []"
    );
}

#[test]
fn history_op_requests_caller_scoped_defra_query_and_enriches_rows() {
    let req = run_with_env(
        &json!({
            "op": "history",
            "schema_name": "DarwinActionRisk",
            "schema_hash": "sha256:abc",
            "triggered_by": "tool:darwin/act",
            "limit": 5
        }),
        |_| None,
    )
    .unwrap();
    let q = &req["data_calls"]["requests"][0];
    assert_eq!(q["id"], "history");
    assert_eq!(q["query"]["collection"], "DecisionRecord");
    assert_eq!(q["query"]["filter"]["caller_did"]["_eq"], "$caller.did");
    assert_eq!(
        q["query"]["filter"]["schema_name"]["_eq"],
        "DarwinActionRisk"
    );
    assert_eq!(q["query"]["filter"]["schema_hash"]["_eq"], "sha256:abc");
    assert_eq!(
        q["query"]["filter"]["triggered_by"]["_eq"],
        "tool:darwin/act"
    );
    assert_eq!(q["query"]["order"]["recorded_at"], "DESC");
    assert_eq!(q["query"]["limit"], MAX_HISTORY_LIMIT);

    let done = run_with_env(
        &json!({
            "op": "history",
            "tag": "safety",
            "limit": 2,
            "data_results": {
                "history": {
                    "result": {
                        "rows": [
                            {
                                "_docID": "bae-legacy",
                                "schema_name": "DarwinActionRisk",
                                "tags": ["darwin", "safety"],
                                "provider": "d3_mini",
                                "record_json": "{}",
                                "answers_json": "{}",
                                "recorded_at": null
                            },
                            {
                                "_docID": "bae-456",
                                "schema_name": "DarwinActionRisk",
                                "tags": ["other"],
                                "provider": "d3_mini",
                                "record_json": "{}",
                                "answers_json": "{}",
                                "recorded_at": "2026-12-17T16:00:00.000Z"
                            },
                            {
                                "_docID": "bae-123",
                                "schema_name": "DarwinActionRisk",
                                "tags": ["darwin", "safety"],
                                "provider": "d3_mini",
                                "record_json": "{\"irreversible\":true,\"risk\":3.7}",
                                "answers_json": "{\"irreversible\":{\"type\":\"noul\",\"noul\":0.96}}",
                                "recorded_at": "2026-12-17T14:00:00.000Z"
                            },
                            {
                                "_docID": "bae-123",
                                "schema_name": "DarwinActionRisk",
                                "tags": ["darwin", "safety"],
                                "provider": "d3_mini",
                                "record_json": "{\"irreversible\":true,\"risk\":3.7}",
                                "answers_json": "{\"irreversible\":{\"type\":\"noul\",\"noul\":0.96}}",
                                "recorded_at": "2026-12-17T14:00:00.000Z"
                            },
                            {
                                "_docID": "bae-newest",
                                "schema_name": "DarwinActionRisk",
                                "tags": ["darwin", "safety"],
                                "provider": "d3_mini",
                                "record_json": "{\"irreversible\":false,\"risk\":0.2}",
                                "answers_json": "{}",
                                "recorded_at": "2026-12-17T15:05:00.123Z"
                            }
                        ]
                    }
                }
            }
        }),
        |_| None,
    )
    .unwrap();
    assert_eq!(done["ok"], true);
    assert_eq!(done["order"], "newest_first");
    assert_eq!(done["offset"], 0);
    assert_eq!(done["count"], 2);
    assert_eq!(done["has_more"], true);
    // Newest timestamped row comes first, followed by older timestamped row, ahead of legacy null row.
    assert_eq!(done["records"][0]["_docID"], "bae-newest");
    assert_eq!(done["records"][1]["_docID"], "bae-123");
    assert_eq!(done["records"][1]["record"]["irreversible"], true);

    // `tag` is pushed into the datastore via the list operator `_any`, so a
    // tag-filtered page sees the newest matching rows, not just the newest rows.
    let tag_req = run_with_env(
        &json!({"op": "history", "tag": "visual", "limit": 3}),
        |_| None,
    )
    .unwrap();
    let tq = &tag_req["data_calls"]["requests"][0]["query"];
    assert_eq!(tq["filter"]["tags"]["_any"]["_eq"], "visual");
    assert_eq!(tq["limit"], MAX_HISTORY_LIMIT);
    assert!(
        tq.get("offset").is_none(),
        "tag post-filter still skips in-plugin: {tq}"
    );

    // `tag` and time bounds are post-filters, so `offset` must not be pushed into the
    // DefraDB query (it would skip rows before filtering, repeating some and dropping
    // others across pages); it is applied in-plugin instead.
    let paged_req = run_with_env(
        &json!({
            "op": "history",
            "since": "2026-12-17T14:00:00.000Z",
            "until": "2026-12-17T15:30:00.000Z",
            "offset": 20,
            "limit": 10
        }),
        |_| None,
    )
    .unwrap();
    let pq = &paged_req["data_calls"]["requests"][0]["query"];
    assert!(
        pq.get("offset").is_none(),
        "offset must stay in-plugin: {pq}"
    );
    assert!(
        pq["filter"].get("recorded_at").is_none(),
        "recorded_at bounds must not be sent to DefraDB (no String _geq/_leq): {pq}"
    );
    assert_eq!(pq["limit"], MAX_HISTORY_LIMIT);

    // Without post-filters the datastore can page directly.
    let plain_paged = run_with_env(&json!({"op": "history", "offset": 20, "limit": 10}), |_| {
        None
    })
    .unwrap();
    let plain = &plain_paged["data_calls"]["requests"][0]["query"];
    assert_eq!(plain["offset"], 20);
    assert_eq!(plain["limit"], MAX_HISTORY_LIMIT);

    // Bounds are normalized to millisecond RFC3339 so string comparison is chronological.
    let normalized = run_with_env(
        &json!({"op": "history", "since": "2026-12-17T14:00:00Z", "limit": 5}),
        |_| None,
    )
    .unwrap();
    assert!(
        normalized["data_calls"]["requests"][0]["query"]["filter"]
            .get("recorded_at")
            .is_none()
    );
    let bad = run_with_env(&json!({"op": "history", "since": "yesterday"}), |_| None)
        .expect_err("a non-RFC3339 bound must be refused");
    assert!(bad.error.contains("RFC3339"), "{}", bad.error);
    let inverted = run_with_env(
        &json!({
            "op": "history",
            "since": "2026-12-17T16:00:00.000Z",
            "until": "2026-12-17T14:00:00.000Z"
        }),
        |_| None,
    )
    .expect_err("since after until must be refused");
    assert!(inverted.error.contains("after until"), "{}", inverted.error);

    // `since`/`until` are enforced in-plugin against `recorded_at`.
    let windowed = run_with_env(
        &json!({
            "op": "history",
            "since": "2026-12-17T14:30:00.000Z",
            "until": "2026-12-17T15:30:00.000Z",
            "limit": 10,
            "data_results": {"history": {"result": {"rows": [
                {"_docID": "bae-old", "schema_name": "A", "tags": ["x"], "provider": "d3_mini", "record_json": "{}", "answers_json": "{}", "recorded_at": "2026-12-17T14:00:00.000Z"},
                {"_docID": "bae-in", "schema_name": "A", "tags": ["x"], "provider": "d3_mini", "record_json": "{}", "answers_json": "{}", "recorded_at": "2026-12-17T15:00:00.000Z"},
                {"_docID": "bae-late", "schema_name": "A", "tags": ["x"], "provider": "d3_mini", "record_json": "{}", "answers_json": "{}", "recorded_at": "2026-12-17T16:00:00.000Z"},
                {"_docID": "bae-legacy", "schema_name": "A", "tags": ["x"], "provider": "d3_mini", "record_json": "{}", "answers_json": "{}", "recorded_at": null}
            ]}}},
        }),
        |_| None,
    )
    .unwrap();
    assert_eq!(windowed["count"], 1);
    assert_eq!(windowed["records"][0]["_docID"], "bae-in");
    assert_eq!(windowed["has_more"], false);

    // Paging with a tag filter walks the filtered rows exactly once: no overlap, no gaps.
    let page_rows = json!([
        {"_docID": "d1", "schema_name": "A", "tags": ["keep"], "provider": "d3_mini", "record_json": "{}", "answers_json": "{}", "recorded_at": "2026-12-17T15:05:00.000Z"},
        {"_docID": "d2", "schema_name": "A", "tags": ["drop"], "provider": "d3_mini", "record_json": "{}", "answers_json": "{}", "recorded_at": "2026-12-17T15:04:00.000Z"},
        {"_docID": "d3", "schema_name": "A", "tags": ["keep"], "provider": "d3_mini", "record_json": "{}", "answers_json": "{}", "recorded_at": "2026-12-17T15:03:00.000Z"},
        {"_docID": "d4", "schema_name": "A", "tags": ["keep"], "provider": "d3_mini", "record_json": "{}", "answers_json": "{}", "recorded_at": "2026-12-17T15:02:00.000Z"}
    ]);
    let first = run_with_env(
        &json!({"op": "history", "tag": "keep", "limit": 2, "data_results": {"history": {"result": {"rows": page_rows.clone()}}}}),
        |_| None,
    )
    .unwrap();
    assert_eq!(first["count"], 2);
    assert_eq!(first["has_more"], true);
    assert_eq!(first["next_offset"], 2);
    assert_eq!(first["records"][0]["_docID"], "d1");
    assert_eq!(first["records"][1]["_docID"], "d3");
    let second = run_with_env(
        &json!({"op": "history", "tag": "keep", "limit": 2, "offset": first["next_offset"], "data_results": {"history": {"result": {"rows": page_rows}}}}),
        |_| None,
    )
    .unwrap();
    assert_eq!(second["count"], 1);
    assert_eq!(second["records"][0]["_docID"], "d4");
    assert_eq!(second["has_more"], false);
}

#[test]
fn health_op_hits_health_route_and_decodes_status() {
    let req = run_with_env(
        &json!({"op": "health", "endpoint": "local", "http_calls": true}),
        |_| None,
    )
    .unwrap();
    assert_eq!(req["http_calls"]["requests"][0]["method"], "GET");
    assert_eq!(
        req["http_calls"]["requests"][0]["url"],
        "http://127.0.0.1:8000/health"
    );
    let done = run_with_env(
        &json!({
            "op": "health",
            "endpoint": "local",
            "http_calls": true,
            "http_results": {"decision": {"status": 200, "body": "{\"status\":\"ready\",\"authentication\":false}"}}
        }),
        |_| None,
    )
    .unwrap();
    assert_eq!(done["ok"], true);
    assert_eq!(done["health"]["status"], "ready");
}

#[test]
fn help_op_works_offline_without_http() {
    let out = run_with_env(&json!({"op": "help"}), |_| None).unwrap();
    assert_eq!(out["ok"], true);
    assert_eq!(out["op"], "help");
    assert_eq!(out["default_provider"], "d3_mini");
    assert_eq!(out["presets"]["local"], "http://127.0.0.1:8000");
}

#[test]
fn manifest_origins_and_env_allowlist_match_production_constants() {
    let manifest: Value = serde_json::from_str(include_str!("../../../manifest.json")).unwrap();
    let grant: Vec<&str> = manifest["plugins"][0]["manifold"]["net"]["OutboundHttp"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for expected in [
        "http://127.0.0.1:${GENTS_DECISION_PORT:-8000}",
        "https://api.typesafe.ai",
        "https://openrouter.ai",
        "https://api.openai.com",
        "https://generativelanguage.googleapis.com",
    ] {
        assert!(grant.contains(&expected), "missing origin {expected}");
    }
    let env_list: Vec<&str> = manifest["plugins"][0]["manifold"]["env"]["AllowList"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for key in ALLOW_ENV_KEYS {
        assert!(env_list.contains(&key), "missing env key {key}");
    }
}
