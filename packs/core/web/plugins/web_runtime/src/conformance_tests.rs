//! Replays the Lean model of the web tools (`proofs/Packs/Web.lean`) against
//! `validate_url`, `ip_public` and `run`: every case of every family the model
//! emits into `proofs/families.schema.json`, with the expectation taken from
//! the model. No request leaves the process: each round's `http_calls` are
//! answered here.

use serde_json::{Value, json};

use super::{ip_public, run, validate_url};

/// The cases of the family `key`, as `(input, expected)`.
fn cases(key: &str) -> Vec<(Value, Value)> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../../../proofs/families.schema.json"
    );
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let schema: Value = serde_json::from_str(&text).expect("the family schema is JSON");
    let cases = schema["functions"][key]["cases"]
        .as_array()
        .unwrap_or_else(|| panic!("{key} is not a family of {path}; run `make proofs-regen`"));
    assert!(!cases.is_empty(), "{key} has no cases");
    cases
        .iter()
        .map(|case| (case["input"].clone(), case["expected"].clone()))
        .collect()
}

fn flag(input: &Value, name: &str) -> bool {
    input[name]
        .as_bool()
        .unwrap_or_else(|| panic!("{name} is a boolean of {input}"))
}

fn text<'a>(input: &'a Value, name: &str) -> &'a str {
    input[name]
        .as_str()
        .unwrap_or_else(|| panic!("{name} is a string of {input}"))
}

/// Runs `tool` to its result, answering each requested URL with `serve`.
/// Returns the result and the URLs requested, in order.
fn drive(tool: &str, args: &Value, mut serve: impl FnMut(&str) -> Value) -> (Value, Vec<String>) {
    let mut input = json!({"arguments": args, "http_calls": true});
    let mut urls = Vec::new();
    for _ in 0..=super::MAX_ROUNDS {
        let output = run(tool, input);
        let Some(batch) = output.get("http_calls") else {
            return (output, urls);
        };
        let mut responses = serde_json::Map::new();
        for request in batch["requests"].as_array().expect("requests") {
            let url = request["url"].as_str().expect("url");
            urls.push(url.to_owned());
            responses.insert(request["id"].as_str().expect("id").into(), serve(url));
        }
        input = json!({"arguments": args, "http_calls": true,
            "state": batch["state"], "http_results": responses});
    }
    panic!("{tool} passed its round limit");
}

#[test]
fn url_admission_replays_the_model() {
    let cases = cases("packs_web_url_admission");
    assert_eq!(cases.len(), 2 * 3 * 2 * 4, "the whole domain is emitted");
    for (case, expected) in cases {
        let scheme = match text(&case, "scheme") {
            "https" => "https",
            "http" => "http",
            "other" => "ftp",
            other => panic!("unknown scheme {other}"),
        };
        let hosts: &[&str] = match text(&case, "host") {
            "public_name" => &["public.example", "docs.rs", "internal.example"],
            "local_name" => &[
                "localhost",
                "LOCALHOST",
                "app.localhost",
                "printer.local",
                "db.internal",
            ],
            "public_ip" => &["8.8.8.8", "[2606:4700:4700::1111]"],
            "private_ip" => &[
                "10.0.0.7",
                "127.0.0.1",
                "192.168.1.1",
                "169.254.169.254",
                "[::1]",
                "[::ffff:10.0.0.1]",
            ],
            other => panic!("unknown host {other}"),
        };
        for host in hosts {
            let url = format!(
                "{scheme}://{userinfo}{host}{port}/page",
                userinfo = if flag(&case, "has_userinfo") {
                    "user:secret@"
                } else {
                    ""
                },
                // A port over 65535 is the one defect that keeps the rest of the URL readable.
                port = if flag(&case, "parses") {
                    ""
                } else {
                    ":99999999"
                },
            );
            let verdict = match validate_url(&url) {
                Ok(()) => "admitted",
                Err(e) if e.starts_with("invalid URL") => "invalid",
                Err(e) if e == "only HTTPS URLs are supported" => "not_https",
                Err(e) if e == "URL userinfo is forbidden" => "userinfo",
                Err(e) if e == "private or local host is forbidden" => "local_host",
                Err(e) if e == "private or special-use IP literal is forbidden" => "private_ip",
                Err(e) => panic!("{url}: unexpected refusal {e}"),
            };
            assert_eq!(verdict, expected, "{url}");
        }
    }
}

#[test]
fn ipv4_literals_replays_the_model() {
    for (case, expected) in cases("packs_web_ipv4_literals") {
        let octet =
            |name: &str| u8::try_from(case[name].as_u64().expect("octet")).expect("an octet");
        let ip = std::net::Ipv4Addr::new(octet("a"), octet("b"), octet("c"), octet("d"));
        assert_eq!(ip_public(ip.into()), expected, "{ip}");
        // The literal is requested exactly when it is public.
        assert_eq!(
            validate_url(&format!("https://{ip}/")).is_ok(),
            expected,
            "{ip}"
        );
    }
}

/// The smallest valid arguments of a tool, by its wire name.
fn base_args(tool: &str) -> Value {
    match tool {
        "web_search" => json!({"query": "rust"}),
        "web_fetch" | "web_crawl" => json!({"url": "https://public.example/start"}),
        other => panic!("unknown tool {other}"),
    }
}

/// Whether `run` admits `args`: without the HTTP protocol granted it stops
/// right after validating them, so no request is prepared either way.
fn admitted(tool: &str, args: &Value) -> bool {
    let output = run(tool, json!({"arguments": args}));
    match output["error"]["code"].as_str() {
        Some("http_unavailable") => true,
        Some("invalid_arguments") => false,
        _ => panic!("{tool} {args}: unexpected {output}"),
    }
}

#[test]
fn mode_admitted_replays_the_model() {
    let cases = cases("packs_web_mode_admitted");
    assert_eq!(cases.len(), 3 * 8, "the whole domain is emitted");
    for (case, expected) in cases {
        let tool = text(&case, "tool");
        let mut args = base_args(tool);
        match text(&case, "mode_arg") {
            "absent" => {}
            "unknown" => args["mode"] = json!("turbo"),
            mode => args["mode"] = json!(mode),
        }
        assert_eq!(admitted(tool, &args), expected, "{case}");
    }
}

#[test]
fn limits_replays_the_model() {
    let cases = cases("packs_web_limits");
    for (case, expected) in &cases {
        let tool = text(case, "tool");
        let mut args = base_args(tool);
        args[text(case, "limit")] = case["value"].clone();
        assert_eq!(admitted(tool, &args), *expected, "{case}");
    }
    // Every numeric argument of every tool is replayed at both ends of its range.
    for (tool, limits) in [
        ("web_fetch", &["max_chars", "offset", "deadline_ms"][..]),
        ("web_search", &["max_results", "deadline_ms"]),
        (
            "web_crawl",
            &[
                "max_pages",
                "map_limit",
                "max_depth",
                "max_total_chars",
                "per_page_max",
                "deadline_s",
            ],
        ),
    ] {
        for limit in limits {
            let verdicts: Vec<bool> = cases
                .iter()
                .filter(|(case, _)| text(case, "tool") == tool && text(case, "limit") == *limit)
                .map(|(_, expected)| expected.as_bool().expect("a verdict"))
                .collect();
            assert!(
                verdicts.contains(&true) && verdicts.len() >= 4,
                "{tool} {limit}"
            );
        }
    }
}

#[test]
fn dispatches_replays_the_model() {
    for (case, expected) in cases("packs_web_dispatches") {
        let count = |name: &str| case[name].as_u64().expect("a count");
        let args = json!({"url": "https://public.example/start"});
        let queue: Vec<Value> = (0..count("queued"))
            .map(|n| {
                json!({"id": format!("q{n}"), "url": format!("https://public.example/{n}"),
                "purpose": "fetch", "engine": null, "query": null, "depth": 0, "redirects": 0})
            })
            .collect();
        let state = json!({"tool": "web_fetch", "args": args, "round": count("round"),
            "pending": [], "queue": queue, "done": [], "errors": [],
            "request_count": count("request_count"), "next_id": 1000});
        let output = run(
            "web_fetch",
            json!({"arguments": args, "http_calls": true, "state": state}),
        );
        let got = match output.get("http_calls") {
            Some(batch) => {
                let requests = batch["requests"].as_array().expect("requests").len() as u64;
                assert_eq!(batch["state"]["round"], count("round") + 1, "{case}");
                assert_eq!(
                    batch["state"]["request_count"],
                    count("request_count") + requests,
                    "{case}"
                );
                json!({"verdict": "batch", "batch": requests})
            }
            None if output.to_string().contains("round_limit") => {
                json!({"verdict": "round_limit", "batch": 0})
            }
            None => {
                assert_eq!(output["tool"], "web_fetch", "{case}: {output}");
                json!({"verdict": "finish", "batch": 0})
            }
        };
        assert_eq!(got, expected, "{case}");
    }
}

fn redirect(to: Option<&str>) -> Value {
    match to {
        Some(to) => json!({"status": 302, "headers": {"location": to}, "body": ""}),
        None => json!({"status": 302, "headers": {}, "body": ""}),
    }
}

/// Serves the chain `/start` -> `/hop1` -> `/hop2` ... of one origin.
fn hop(origin: &str, url: &str) -> Option<Value> {
    if url == format!("{origin}/start") {
        return Some(redirect(Some(&format!("{origin}/hop1"))));
    }
    let hop: usize = url.strip_prefix(&format!("{origin}/hop"))?.parse().ok()?;
    Some(redirect(Some(&format!("{origin}/hop{}", hop + 1))))
}

fn page() -> Value {
    json!({"status": 200, "headers": {"content-type": "text/html; charset=utf-8"},
        "body": "<html><body><main><h1>Arrived</h1><p>The redirect target.</p></main></body></html>"})
}

/// The URL of the request that has followed `followed` redirects of the chain.
fn after(origin: &str, followed: u64) -> String {
    if followed == 0 {
        format!("{origin}/start")
    } else {
        format!("{origin}/hop{followed}")
    }
}

#[test]
fn redirect_budget_replays_the_model() {
    const ORIGIN: &str = "https://public.example";
    let target = format!("{ORIGIN}/open");
    for (case, expected) in cases("packs_web_redirect_budget") {
        let last = after(ORIGIN, case["followed"].as_u64().expect("followed"));
        let (result, urls) = drive(
            "web_fetch",
            &json!({"url": format!("{ORIGIN}/start")}),
            |url| {
                if url == last {
                    redirect(Some(&target))
                } else {
                    hop(ORIGIN, url).unwrap_or_else(page)
                }
            },
        );
        let exhausted = result.to_string().contains("redirect limit exceeded");
        assert_eq!(exhausted, expected, "{case}: {urls:?}");
        assert_eq!(urls.contains(&target), !exhausted, "{case}: {urls:?}");
    }
}

#[test]
fn redirect_decision_replays_the_model() {
    const ORIGIN: &str = "https://public.example";
    let exhausting = cases("packs_web_redirect_budget")
        .iter()
        .filter(|(_, exhausted)| *exhausted == true)
        .map(|(case, _)| case["followed"].as_u64().expect("followed"))
        .min()
        .expect("the model exhausts some request");
    let cases = cases("packs_web_redirect_decision");
    assert_eq!(cases.len(), 2 * 3 * 8, "the whole domain is emitted");
    for (case, expected) in cases {
        let crawl = flag(&case, "crawl");
        let (tool, args) = if crawl {
            (
                "web_crawl",
                json!({"url": format!("{ORIGIN}/start"), "mode": "content"}),
            )
        } else {
            ("web_fetch", json!({"url": format!("{ORIGIN}/start")}))
        };
        // The request under test has followed as many redirects as exhaust it
        // in the model when the case says so, and none otherwise.
        let hops = if flag(&case, "exhausted") {
            exhausting
        } else {
            0
        };
        let last = after(ORIGIN, hops);
        let location = match text(&case, "location") {
            "missing" => None,
            "forbidden" if flag(&case, "same_origin") => {
                Some("http://public.example/plain".to_owned())
            }
            "forbidden" => Some("https://127.0.0.1/admin".to_owned()),
            "safe" => Some(format!(
                "{origin}{path}",
                origin = if flag(&case, "same_origin") {
                    ORIGIN
                } else {
                    "https://other.example"
                },
                path = if flag(&case, "robots_allows") {
                    "/open"
                } else {
                    "/blocked/page"
                },
            )),
            other => panic!("unknown location {other}"),
        };
        let (result, urls) = drive(tool, &args, |url| {
            if url == last {
                redirect(location.as_deref())
            } else if url.ends_with("/robots.txt") {
                json!({"status": 200, "headers": {"content-type": "text/plain"},
                    "body": "User-agent: *\nDisallow: /blocked\n"})
            } else if url.ends_with("/sitemap.xml") {
                json!({"status": 404, "headers": {}, "body": ""})
            } else {
                hop(ORIGIN, url).unwrap_or_else(page)
            }
        });
        let reported = result.to_string();
        let followed = location
            .as_ref()
            .is_some_and(|target| urls.contains(target));
        let refusals = [
            ("redirect limit exceeded", "limit_exceeded"),
            (
                "redirect response has invalid or missing Location",
                "bad_location",
            ),
            ("unsafe redirect", "unsafe_target"),
            ("crawl redirect left the seed origin", "left_origin"),
            ("robots.txt disallows redirect target", "robots_disallowed"),
        ];
        let refused: Vec<&str> = refusals
            .iter()
            .filter(|(sentence, _)| reported.contains(sentence))
            .map(|(_, name)| *name)
            .collect();
        let got = match (followed, refused.as_slice()) {
            (true, []) => "follow",
            (false, [refusal]) => refusal,
            other => panic!("{case}: {other:?} in {reported}"),
        };
        assert_eq!(got, expected, "{case}\nrequested {urls:?}");
        let chain = urls.iter().filter(|url| url.contains("/hop")).count() as u64;
        assert_eq!(chain, hops, "{case}");
    }
}
