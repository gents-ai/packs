//! Replays the Lean model of this plugin's decisions (`proofs/Packs/ImageTools.lean`)
//! against the functions that make them. The cases come from the contract
//! program (`lake exe contracts` in `proofs/`), so they are the model's own
//! and never a copy; `proofs/families.schema.json` lists the families and
//! their wire shapes, and each must be replayed here exactly once.
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;

use serde_json::{Value, json};

use crate::input::Input;
use crate::model::{Format, check_size};
use crate::resize::{Filter, Mode, Spec};

const PREFIX: &str = "packs_image_tools_";
const BEGIN: &str = "---BEGIN GENTS LEAN CONTRACT JSON---";
const END: &str = "---END GENTS LEAN CONTRACT JSON---";

fn proofs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../../proofs")
}

/// The families the Lean contract program emits, with their cases.
fn contract() -> Value {
    let mut lake = Command::new("lake");
    lake.args(["exe", "contracts"]).current_dir(proofs_dir());
    if cfg!(target_os = "macos") && std::env::var_os("LEAN_CC").is_none() {
        // macOS links Lean executables with the system compiler (see the Makefile).
        lake.env("LEAN_CC", "/usr/bin/clang");
    }
    let out = lake
        .output()
        .expect("`lake exe contracts` must run in proofs/: install elan (https://lean-lang.org)");
    assert!(
        out.status.success(),
        "lake exe contracts failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("the contract is UTF-8");
    let body = text
        .split_once(BEGIN)
        .and_then(|(_, rest)| rest.split_once(END))
        .expect("the contract JSON markers")
        .0;
    serde_json::from_str::<Value>(body).expect("the contract is JSON")["families"].take()
}

/// One family's cases, after checking that the checked-in schema lists the family with the
/// shape the model has now.
struct Families {
    contract: Value,
    schema: Value,
    replayed: BTreeSet<String>,
}

impl Families {
    fn load() -> Self {
        let path = proofs_dir().join("families.schema.json");
        let text =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        Self {
            contract: contract(),
            schema: serde_json::from_str::<Value>(&text).expect("the schema is JSON")["functions"]
                .take(),
            replayed: BTreeSet::new(),
        }
    }

    /// Runs `production` on every case of `family` and compares it with the model.
    fn replay(&mut self, family: &str, production: impl Fn(&Value) -> Value) {
        let key = format!("{PREFIX}{family}");
        let model = &self.contract[&key];
        let listed = &self.schema[&key];
        assert!(
            listed.is_object(),
            "{key} is not in families.schema.json; run make proofs-regen"
        );
        for side in ["input", "output"] {
            assert_eq!(
                listed[side], model[side],
                "{key} changed its {side} shape; run make proofs-regen"
            );
        }
        let cases = model["cases"].as_array().expect("cases");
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

    /// Every family of this plugin in the schema was replayed.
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

fn nat(v: &Value) -> u32 {
    u32::try_from(v.as_u64().expect("a natural")).expect("the case fits the plugin's u32")
}

fn opt(v: &Value) -> Option<u32> {
    (!v.is_null()).then(|| nat(v))
}

fn size((width, height): (u32, u32)) -> Value {
    json!({"width": width, "height": height})
}

/// A valid step for the operation `name`, with the fewest options it accepts.
fn step(name: &str) -> Value {
    let mut step = match name {
        "resize" => json!({"width": 4}),
        "crop" => json!({"x": 0, "y": 0, "width": 1, "height": 1}),
        "rotate" => json!({"degrees": 90}),
        "flip" => json!({"axis": "horizontal"}),
        "convert" => json!({"format": "png"}),
        "annotate" => json!({"shapes": [{"type": "line", "from": [0, 0], "to": [1, 1]}]}),
        "diff" => json!({"against": "other.png"}),
        _ => json!({}),
    };
    step["op"] = Value::from(name);
    step
}

/// The request as the plugin parses it from standard input.
fn request(value: Value) -> Input {
    crate::typed::from_value(value, "the request", &[]).expect("a request the parser accepts")
}

fn op_role(input: &Value) -> Value {
    let name = input["op"].as_str().expect("op");
    let mut value = step(name);
    value["path"] = Value::from("a.png");
    let plan = request(value)
        .plan()
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let op = &plan.ops[0];
    assert_eq!(op.name(), name);
    let role = match (op.terminal(), op.transforms()) {
        (true, false) => "terminal",
        (false, true) => "transform",
        (false, false) => "analysis",
        (true, true) => panic!("{name} both ends the chain and transforms"),
    };
    assert_eq!(plan.emits_image(), role != "analysis");
    Value::from(role)
}

fn chain_admission(input: &Value) -> Value {
    let ops: Vec<Value> = input["ops"]
        .as_array()
        .expect("ops")
        .iter()
        .map(|op| step(op.as_str().expect("op")))
        .collect();
    let mut value = json!({"path": "a.png", "ops": ops});
    if input["save"] == true {
        value["save"] = json!({"file": "out.png"});
    }
    let verdict = match request(value).plan() {
        Ok(_) => "admitted",
        Err(e) if e.contains("ops must hold between 1 and 16 steps") => "step_count",
        Err(e) if e.contains("so it must be the last step") => "terminal_not_last",
        Err(e) if e.contains("cannot be chained") => "montage_chained",
        Err(e) if e.contains("nothing is produced to write") => "nothing_to_write",
        Err(e) => panic!("an unmodelled refusal: {e}"),
    };
    Value::from(verdict)
}

fn resize_planning(input: &Value) -> Value {
    let spec = Spec {
        mode: match input["mode"].as_str().expect("mode") {
            "fit" => Mode::Fit,
            "fill" => Mode::Fill,
            "exact" => Mode::Exact,
            other => panic!("unknown mode {other}"),
        },
        width: opt(&input["width"]),
        height: opt(&input["height"]),
        filter: Filter::Lanczos3,
        upscale: input["upscale"] == true,
    };
    let plan = crate::resize::plan(
        nat(&input["source_width"]),
        nat(&input["source_height"]),
        &spec,
    );
    match plan {
        Ok(None) => json!({"kind": "unchanged", "width": 0, "height": 0}),
        Ok(Some(((width, height), window))) => {
            assert!(check_size(width, height).is_ok());
            assert_eq!(window.is_some(), spec.mode == Mode::Fill);
            if let Some((x, y, w, h)) = window {
                assert!(x + w <= width && y + h <= height, "the window is inside");
            }
            json!({"kind": "resample", "width": width, "height": height})
        }
        Err(_) => json!({"kind": "refused", "width": 0, "height": 0}),
    }
}

/// Saves into a fresh folder that does or does not hold the target already.
fn save_outcome(input: &Value) -> Value {
    let (present, overwrite) = (input["present"] == true, input["overwrite"] == true);
    let root = std::env::temp_dir().join(format!(
        "image_tools_conformance_{}_{present}_{overwrite}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch folder");
    let target = root.join("out.png");
    if present {
        std::fs::write(&target, b"old").expect("the existing file");
    }
    let wrote = crate::src::write_file(&root, "out.png", b"new", overwrite);
    let held = std::fs::read(&target).expect("the target exists after every outcome");
    let names: Vec<_> = std::fs::read_dir(&root)
        .expect("listing")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(names, ["out.png"], "no temporary file is left behind");
    std::fs::remove_dir_all(&root).expect("removing the scratch folder");
    let outcome = match (wrote.is_ok(), held.as_slice()) {
        (true, b"new") if present => "replaced",
        (true, b"new") => "created",
        (false, b"old") => "refused",
        other => panic!("an unmodelled outcome: {other:?}"),
    };
    Value::from(outcome)
}

#[test]
fn the_lean_model_and_production_agree_on_every_case() {
    let mut families = Families::load();
    families.replay("size_admission", |i| {
        Value::from(check_size(nat(&i["width"]), nat(&i["height"])).is_ok())
    });
    families.replay("fit_size", |i| {
        size(crate::geom::fit_dims(
            nat(&i["source_width"]),
            nat(&i["source_height"]),
            opt(&i["width"]),
            opt(&i["height"]),
        ))
    });
    families.replay("view_size", |i| {
        size(crate::decode::view_target(
            nat(&i["width"]),
            nat(&i["height"]),
            nat(&i["side"]),
        ))
    });
    families.replay("resize_planning", resize_planning);
    families.replay("op_role", op_role);
    families.replay("chain_admission", chain_admission);
    families.replay("format_name", |i| {
        Format::parse(i.as_str().expect("name")).map_or(Value::Null, |f| Value::from(f.name()))
    });
    families.replay("save_outcome", save_outcome);
    families.finish();
}
