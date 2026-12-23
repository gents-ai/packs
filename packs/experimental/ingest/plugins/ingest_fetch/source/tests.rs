use super::*;

fn service() -> Value {
    json!({"endpoint": "http://127.0.0.1:18769", "token": "t0ken", "spool": "/spool"})
}

fn first(extra: Value) -> Value {
    let mut input = json!({"service": service(), "http_calls": true});
    input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    input
}

fn answer(status: u64, body: Value, waits: u64) -> Value {
    json!({
        "service": service(),
        "url": "https://example.org/rows.json",
        "state": {"waits": waits},
        "http_results": {"worker": {"status": status, "headers": {}, "body": body.to_string()}},
    })
}

fn error(output: &Value) -> &str {
    assert_eq!(output["status"], "failed", "{output}");
    output["error"].as_str().unwrap()
}

#[test]
fn the_first_round_asks_the_worker_to_start_the_download() {
    let out = run(&first(json!({"url": "https://example.org/rows.json", "max_mib": 8})));
    assert_eq!(
        out,
        json!({"http_calls": {
            "requests": [{
                "method": "POST",
                "url": "http://127.0.0.1:18769/fetch",
                "body": "{\"url\":\"https://example.org/rows.json\",\"max_bytes\":8388608}",
                "id": "worker",
                "headers": {"authorization": "Bearer t0ken", "content-type": "application/json"},
            }],
            "state": {"waits": 0},
        }})
    );
}

#[test]
fn a_running_download_is_waited_on_and_then_handed_back() {
    let running = json!({"id": "ab12", "state": "fetching", "url": "https://example.org/rows.json",
        "bytes": 10, "expected_bytes": 40});
    let out = run(&answer(200, running.clone(), 3));
    assert_eq!(out["http_calls"]["requests"][0]["url"], "http://127.0.0.1:18769/fetch/ab12?wait=15");
    assert_eq!(out["http_calls"]["state"], json!({"waits": 4}));

    let out = run(&answer(200, running, MAX_WAITS));
    assert_eq!(out["status"], "fetching");
    assert_eq!((out["fetch_id"].clone(), out["bytes"].clone()), (json!("ab12"), json!(10)));
    assert!(out.get("writes").is_none());

    let out = run(&first(json!({"fetch_id": "ab12"})));
    assert_eq!(out["http_calls"]["requests"][0]["url"], "http://127.0.0.1:18769/fetch/ab12?wait=15");
    assert!(error(&run(&first(json!({"fetch_id": "../x"})))).contains("fetch_id must be"));
}

#[test]
fn a_finished_download_becomes_one_ingest_file_row() {
    let file = json!({
        "name": "9f2c.json", "path": "/spool/9f2c.json", "bytes": 40, "sha256": "9f2c", "pages": 3,
        "fetched_at": "2026-12-23T12:00:00Z", "final_url": "https://example.org/rows.json",
        "http_status": 200, "content_type": "application/json", "etag": "\"v1\"", "last_modified": null,
    });
    let out = run(&answer(
        200,
        json!({"id": "ab12", "state": "done", "url": "https://example.org/r", "bytes": 40, "file": file}),
        1,
    ));
    let row = json!({
        "sha256": "9f2c", "url": "https://example.org/r", "final_url": "https://example.org/rows.json",
        "name": "9f2c.json", "path": "/spool/9f2c.json", "bytes": 40, "pages": 3,
        "content_type": "application/json", "etag": "\"v1\"", "last_modified": null,
        "fetched_at": "2026-12-23T12:00:00Z",
    });
    assert_eq!(out["status"], "ok");
    assert_eq!(out["file"], row);
    assert_eq!(
        out["writes"],
        json!([{"op": "insert", "collection": "IngestFile", "on_conflict": "ignore", "fields": row}])
    );
}

#[test]
fn every_failure_says_why() {
    assert!(error(&run(&json!({"url": "https://example.org/"}))).contains("started no download worker"));
    let unavailable = json!({"service": {"status": "unavailable", "error": "python3 not found"}});
    assert!(error(&run(&unavailable)).contains("did not start: python3 not found"));
    let elsewhere = json!({"service": {"endpoint": "http://example.org:80", "token": "t"}, "http_calls": true});
    assert!(error(&run(&elsewhere)).contains("no loopback endpoint"));
    assert!(error(&run(&json!({"service": service(), "url": "https://example.org/"}))).contains("no HTTP"));
    assert!(error(&run(&first(json!({})))).contains("give the url"));
    assert!(error(&run(&first(json!({"url": "https://example.org/", "max_mib": 0})))).contains("max_mib must be"));

    let refused = answer(422, json!({"error": "url must be http or https"}), 0);
    assert_eq!(error(&run(&refused)), "the download worker answered HTTP 422: url must be http or https");
    let failed = answer(200, json!({"id": "a", "state": "failed", "error": "the server answered HTTP 404"}), 2);
    assert_eq!(error(&run(&failed)), "the server answered HTTP 404");
    let unreachable = json!({"service": service(), "http_results": {"worker": {"error": "127.0.0.1 could not be reached"}}});
    assert!(error(&run(&unreachable)).contains("could not be asked: 127.0.0.1 could not be reached"));
}
