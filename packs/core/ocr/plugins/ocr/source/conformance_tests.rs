//! Replays the Lean model of this plugin's decisions (`proofs/Packs/Ocr.lean`)
//! against the functions that make them. The cases come from the contract
//! program (`lake exe contracts` in `proofs/`), so they are the model's own
//! and never a copy; `proofs/families.schema.json` lists the families and
//! their wire shapes, and each must be replayed here exactly once.
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;

use serde_json::{Value, json};

use crate::ctx::{Ctx, Emit};
use crate::input::{Input, OcrMode, Options, PageSel, RemoteOcr};
use crate::model::{Budget, DocAcc};

const PREFIX: &str = "packs_ocr_";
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

fn nat(v: &Value) -> u64 {
    v.as_u64().expect("a natural")
}

fn page(v: &Value) -> u32 {
    u32::try_from(nat(v)).expect("the case fits the plugin's u32")
}

/// The request as the plugin parses it from standard input.
fn request(value: Value) -> Input {
    serde_json::from_value(value).expect("a request the parser accepts")
}

fn wants_ocr(input: &Value) -> Value {
    let mode = match input["ocr_mode"].as_str().expect("ocr_mode") {
        "auto" => OcrMode::Auto,
        "always" => OcrMode::Always,
        "never" => OcrMode::Never,
        other => panic!("unknown mode {other}"),
    };
    // The request field reaches the same value.
    let parsed = request(json!({"path": "/x", "ocr": input["ocr_mode"]}))
        .options()
        .expect("options")
        .ocr;
    assert_eq!(parsed, mode);
    Value::from(parsed.wants(input["scanned"] == true))
}

fn effective_remote_ocr(input: &Value) -> Value {
    let mut value = json!({"path": "/x"});
    if input["offered"] == true {
        value["model_calls"] = Value::from(true);
    }
    if input["requested"] != "unset" {
        value["remote_ocr"] = input["requested"].clone();
    }
    let name = match request(value).options().expect("options").remote_ocr {
        RemoteOcr::Auto => "auto",
        RemoteOcr::Off => "off",
        RemoteOcr::Force => "force",
    };
    Value::from(name)
}

fn options_admission(input: &Value) -> Value {
    let mut value = json!({"path": "/x"});
    for key in ["max_image_px", "min_figure_px", "max_bytes", "max_seconds"] {
        if !input[key].is_null() {
            value[key] = input[key].clone();
        }
    }
    if input["cursor"] == true {
        value["cursor"] = Value::from("ocr1.anything");
    }
    if input["plan"] == true {
        value["mode"] = Value::from("plan");
    }
    let refused = |verdict: &str| json!({"verdict": verdict, "max_image_px": 0, "min_figure_px": 0, "max_bytes": 0, "max_seconds": 0});
    match request(value).options() {
        Ok(o) => json!({
            "verdict": "admitted",
            "max_image_px": o.max_image_px,
            "min_figure_px": o.min_figure_px,
            "max_bytes": o.max_bytes,
            "max_seconds": o.max_seconds,
        }),
        Err(e) if e.starts_with("a plan has no cursor") => refused("plan_cursor"),
        Err(e) => {
            let option = e.split(' ').next().expect("the option's name");
            assert!(
                ["max_image_px", "min_figure_px", "max_bytes", "max_seconds"].contains(&option),
                "an unmodelled refusal: {e}"
            );
            refused(option)
        }
    }
}

/// The `pages` text for a list of ranges, in each spelling the grammar has.
fn pages_text(ranges: &[Value]) -> String {
    ranges
        .iter()
        .map(|r| match (nat(&r["lo"]), nat(&r["hi"])) {
            (lo, hi) if lo == hi => lo.to_string(),
            (lo, 1_000_000) => format!("{lo}-"),
            (lo, hi) => format!("{lo} - {hi}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn page_selection(input: &Value) -> Value {
    let pages = match input["ranges"].as_array() {
        None => None,
        Some(ranges) => match PageSel::parse(&pages_text(ranges)) {
            Ok(sel) => Some(sel),
            Err(_) => return json!({"admitted": false, "next": null}),
        },
    };
    let opts = Options {
        pages,
        ..Options::default()
    };
    let (start, total) = (page(&input["start"]), page(&input["total"]));
    let next = opts.next_selected(start, total);
    if let Some(n) = next {
        assert!(opts.selected(n) && !opts.selects_none(total));
    }
    json!({"admitted": true, "next": next})
}

fn plan_chunks(input: &Value) -> Value {
    crate::plan::ranges(page(&input["count"]), page(&input["per"]))
        .iter()
        .map(|chunk| {
            let (lo, hi) = chunk
                .pages
                .split_once('-')
                .unwrap_or((&chunk.pages, &chunk.pages));
            // What a plan prints is what the pages option reads back.
            assert!(PageSel::parse(&chunk.pages).is_ok(), "{}", chunk.pages);
            json!({
                "lo": lo.parse::<u32>().expect("lo"),
                "hi": hi.parse::<u32>().expect("hi"),
            })
        })
        .collect()
}

fn budget_charge(input: &Value) -> Value {
    let size = |key: &str| usize::try_from(nat(&input[key])).expect("usize");
    let mut budget = Budget::new(size("cap"));
    assert!(
        budget.charge(size("used")),
        "the case starts inside its cap"
    );
    let accepted = budget.charge(size("bytes"));
    assert_eq!(budget.remaining(), size("cap") - budget.used());
    json!({"accepted": accepted, "used": budget.used()})
}

/// Offers one unit to a call of 4096 bytes that has or has not delivered a unit yet.
fn emit_decision(input: &Value) -> Value {
    const CAP: usize = 4096;
    let flag = |key: &str| input[key] == true;
    let mut ctx = Ctx::new(Options {
        max_bytes: CAP,
        ..Options::default()
    });
    let mut acc = DocAcc::default();
    if !flag("first") {
        let mark = ctx.mark(&acc);
        assert!(matches!(
            ctx.emit(&mut acc, &mark, "an earlier unit", 0),
            Emit::Added
        ));
    }
    let long = (0..400)
        .map(|i| format!("line number {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let unit = match (flag("empty"), flag("fits")) {
        (true, _) => "",
        (false, true) => "a short unit",
        (false, false) => long.as_str(),
    };
    let before = acc.md.clone();
    let mark = ctx.mark(&acc);
    let decision = match ctx.emit(&mut acc, &mark, unit, 0) {
        Emit::Added => {
            assert!(acc.md.ends_with(unit));
            "added"
        }
        Emit::Deferred => {
            assert_eq!(acc.md, before, "a deferred unit leaves no trace");
            "deferred"
        }
        Emit::Cut { skip, .. } => {
            assert!(skip > 0 && (skip as usize) < unit.len());
            assert!(
                unit.starts_with(&acc.md),
                "the start of the unit was delivered"
            );
            "cut"
        }
    };
    assert!(ctx.budget.used() <= CAP, "no outcome passes the budget");
    Value::from(decision)
}

#[test]
fn the_lean_model_and_production_agree_on_every_case() {
    let mut families = Families::load();
    families.replay("wants_ocr", wants_ocr);
    families.replay("effective_remote_ocr", effective_remote_ocr);
    families.replay("options_admission", options_admission);
    families.replay("page_selection", page_selection);
    families.replay("plan_chunks", plan_chunks);
    families.replay("budget_charge", budget_charge);
    families.replay("emit_decision", emit_decision);
    families.finish();
}
