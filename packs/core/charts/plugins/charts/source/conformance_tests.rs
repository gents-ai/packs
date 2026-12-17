//! Replays the Lean model of this plugin (`proofs/Packs/Charts.lean`) against
//! `Request::resolve`, `spec::save_name`, `save::write` and
//! `output::fit_step`: every case of every family the model emits into
//! `proofs/families.schema.json`, with the expectation taken from the model.

use serde_json::{Value, json};

use crate::err::Res;
use crate::output::{FitStep, Shape, fit_step};
use crate::spec::{Output, Request, save_name};
use crate::testutil::TempDir;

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

/// The model's name for what `outcome` is: `accepted` when it is `Ok`, else
/// the verdict whose sentence the error holds.
fn verdict<T>(
    outcome: &Res<T>,
    accepted: &'static str,
    refusals: &[(&str, &'static str)],
) -> &'static str {
    match outcome {
        Ok(_) => accepted,
        Err(e) => refusals
            .iter()
            .find(|(sentence, _)| e.0.contains(sentence))
            .map(|(_, name)| *name)
            .unwrap_or_else(|| panic!("unexpected refusal: {e}")),
    }
}

fn resolve(request: &Value) -> Res<crate::spec::Spec> {
    let text = request.to_string();
    let request: Request = serde_json::from_str(&text).expect("a request");
    request.resolve()
}

#[test]
fn dimensions_replays_the_model() {
    for (case, expected) in cases("packs_charts_dimensions") {
        let mut request = json!({"chart": if flag(&case, "pie") { "pie" } else { "line" }});
        for side in ["width", "height"] {
            if !case[side].is_null() {
                request[side] = case[side].clone();
            }
        }
        if let Some(percent) = case["scale_percent"].as_u64() {
            request["scale"] = json!(percent as f64 / 100.0);
        }
        let got = verdict(
            &resolve(&request),
            "admitted",
            &[
                ("width must be between", "width_out_of_range"),
                ("height must be between", "height_out_of_range"),
                ("scale must be between", "scale_out_of_range"),
                ("the image would be", "too_many_pixels"),
            ],
        );
        assert_eq!(got, expected, "{case}");
    }
}

#[test]
fn series_limit_replays_the_model() {
    for (case, expected) in cases("packs_charts_series_limit") {
        let names = |prefix: &str, count: &Value| -> Vec<String> {
            (0..count.as_u64().expect("a count"))
                .map(|n| format!("{prefix}{n}"))
                .collect()
        };
        let request = json!({
            "chart": "combo",
            "y": names("bar", &case["y"]),
            "line": names("line", &case["line"]),
        });
        let admitted = verdict(
            &resolve(&request),
            "admitted",
            &[("value columns can be drawn", "refused")],
        ) == "admitted";
        assert_eq!(admitted, expected, "{case}");
    }
}

#[test]
fn bins_limit_replays_the_model() {
    for (case, expected) in cases("packs_charts_bins_limit") {
        let bins = case["bins"].as_u64().expect("bins");
        // A count and the same count as text are admitted alike.
        for bins in [json!(bins), json!(bins.to_string())] {
            let request = json!({"chart": "histogram", "bins": bins});
            let admitted = verdict(
                &resolve(&request),
                "admitted",
                &[("bins must be", "refused")],
            ) == "admitted";
            assert_eq!(admitted, expected, "{case}");
        }
    }
}

#[test]
fn save_name_replays_the_model() {
    let cases = cases("packs_charts_save_name");
    assert_eq!(cases.len(), 16, "the whole domain is emitted");
    for (case, expected) in cases {
        let name = format!(
            "{root}{parts}{stem}.{ext}",
            root = if flag(&case, "rooted") { "/" } else { "" },
            parts = if flag(&case, "dot_parts") {
                "a/../"
            } else {
                ""
            },
            stem = if flag(&case, "too_long") {
                "a".repeat(200)
            } else {
                "chart".into()
            },
            ext = if flag(&case, "extension_ok") {
                "svg"
            } else {
                "txt"
            },
        );
        let outcome = save_name(&name, "svg");
        let got = verdict(
            &outcome,
            "accepted",
            &[
                ("needs a name ending in", "wrong_extension"),
                ("must be a relative path inside the folder", "not_relative"),
                ("must stay inside the folder", "leaves_folder"),
                ("limited to 200 characters", "too_long"),
            ],
        );
        assert_eq!(got, expected, "{name}");
        if let Ok(accepted) = outcome {
            assert_eq!(accepted, name, "an accepted name is kept as it is");
        }
    }
}

#[cfg(unix)]
#[test]
fn save_write_replays_the_model() {
    let cases = cases("packs_charts_save_write");
    assert_eq!(cases.len(), 16, "the whole domain is emitted");
    for (case, expected) in cases {
        let (root, outside) = (TempDir::new(), TempDir::new());
        let bound = if flag(&case, "bound_is_folder") {
            std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();
            root.path().to_path_buf()
        } else {
            root.write("bound.csv", b"a\n1\n")
        };
        let through_symlink = flag(&case, "through_symlink");
        let relative = if through_symlink {
            "link/chart.svg"
        } else {
            "chart.svg"
        };
        // Where the name leads: through the link it is a file of the outside folder.
        let target = if through_symlink {
            outside.path().join("chart.svg")
        } else {
            root.path().join("chart.svg")
        };
        if flag(&case, "target_is_folder") {
            std::fs::create_dir(&target).unwrap();
        } else {
            std::fs::write(&target, b"old").unwrap();
        }
        let name = if flag(&case, "rooted") {
            format!("/{relative}")
        } else {
            relative.to_owned()
        };
        let got = verdict(
            &crate::save::write(&bound, &name, b"new"),
            "replaced",
            &[
                ("give the folder in path", "needs_folder"),
                ("is not a path inside the folder", "not_inside"),
                ("symbolic link", "symbolic_link"),
                ("is a folder", "is_folder"),
            ],
        );
        assert_eq!(got, expected, "{case}");
        if got == "replaced" {
            assert_eq!(std::fs::read(&target).unwrap(), b"new", "{case}");
            assert!(!root.path().join(".chart.svg.tmp").exists(), "{case}");
        } else if !flag(&case, "target_is_folder") {
            assert_eq!(
                std::fs::read(&target).unwrap(),
                b"old",
                "a refused write changes nothing: {case}"
            );
        } else {
            assert!(target.is_dir(), "a refused write changes nothing: {case}");
        }
    }
}

#[test]
fn fit_step_replays_the_model() {
    let cases = cases("packs_charts_fit_step");
    assert_eq!(cases.len(), 2 * 3 * 16, "the whole domain is emitted");
    for (case, expected) in cases {
        let shape = match case["shape"].as_str().expect("shape") {
            "tool" => Shape::Tool,
            "record" => Shape::Record,
            other => panic!("unknown shape {other}"),
        };
        let output = match case["output"].as_str().expect("output") {
            "both" => Output::Both,
            "svg" => Output::Svg,
            "png" => Output::Png,
            other => panic!("unknown output {other}"),
        };
        let step = fit_step(
            shape,
            output,
            flag(&case, "with_svg"),
            flag(&case, "response_over"),
            flag(&case, "total_over"),
            flag(&case, "can_shrink"),
        );
        let got = match step {
            FitStep::Deliver => "deliver",
            FitStep::DropSvg => "drop_svg",
            FitStep::ShrinkPng => "shrink_png",
            FitStep::FailDescription => "fail_description",
            FitStep::FailDetail => "fail_detail",
        };
        assert_eq!(got, expected, "{case}");
    }
}
