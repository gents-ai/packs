use super::rows::{self, Format, Step};
use super::shape::{self, Kind, Shape};
use super::*;

/// Every row of `text`, read through windows of `width` bytes the way the
/// reader moves along a file: a window that ends inside a row is asked for
/// again, wider.
fn read_rows(format: Format, text: &[u8], width: usize) -> Result<(Vec<Value>, Option<Vec<String>>), String> {
    let mut found = Vec::new();
    let mut columns = None;
    let mut offset = 0usize;
    let mut width_now = width;
    loop {
        let end = (offset + width_now).min(text.len());
        let step = rows::next(format, &text[offset..end], end == text.len(), offset as u64, &mut columns)?;
        match step {
            Step::Row { data, consumed } => {
                found.push(data);
                offset += consumed;
                width_now = width;
            }
            Step::Skip { consumed } => {
                offset += consumed;
                width_now = width;
            }
            Step::End => return Ok((found, columns)),
            Step::NeedMore => {
                assert!(end < text.len(), "asked for more at the end of the file");
                width_now *= 2;
            }
        }
    }
}

fn same_at_every_width(format: Format, text: &str, expected: Value) {
    for width in 1..=text.len() + 1 {
        let (found, _) =
            read_rows(format, text.as_bytes(), width).unwrap_or_else(|why| panic!("width {width}: {why}"));
        assert_eq!(Value::Array(found), expected, "width {width}");
    }
}

#[test]
fn a_json_array_reads_the_same_through_any_window() {
    same_at_every_width(
        Format::Json,
        "\u{feff} [ {\"a\": 1, \"b\": [1, {\"c\": \"x,]\"}]},\n 12, 3.5e2 ,\"s\", null, true,{\"n\":-7} ]\n",
        json!([
            {"a": 1, "b": [1, {"c": "x,]"}]},
            {"value": 12}, {"value": 350.0}, {"value": "s"}, {"value": null}, {"value": true},
            {"n": -7}
        ]),
    );
    same_at_every_width(Format::Json, "[]", json!([]));
    same_at_every_width(Format::Json, "", json!([]));
}

#[test]
fn rows_wrapped_in_an_object_are_found_in_its_first_array() {
    same_at_every_width(
        Format::Json,
        r#"{"@odata.context": "https://x/$metadata#a[b]", "meta": {"n": [1, {"k": "}]"}], "s": "a\"b"}, "count": 2,
            "value": [{"ID": 1}, {"ID": 2}], "after": [9]}"#,
        json!([{"ID": 1}, {"ID": 2}]),
    );
}

#[test]
fn json_that_is_not_a_closed_array_is_refused() {
    assert!(read_rows(Format::Json, b"{\"total\": 3}", 64).unwrap_err().contains("neither an array of rows"));
    assert!(read_rows(Format::Json, b"\"rows\"", 64).unwrap_err().contains("neither an array of rows"));
    assert!(read_rows(Format::Json, b"{\"meta\": {\"a\": ", 64).unwrap_err().contains("ends inside its top-level object"));
    assert!(read_rows(Format::Json, b"[{\"a\": 1}, ", 64).unwrap_err().contains("before its array is closed"));
    assert!(read_rows(Format::Json, b"[{\"a\": 1}, {\"a\": ]", 64).unwrap_err().contains("not valid JSON"));
}

#[test]
fn json_lines_read_the_same_through_any_window() {
    same_at_every_width(
        Format::Ndjson,
        "\u{feff}{\"a\": 1}\r\n\n  {\"a\": 2}  \n[1, 2]\n\"last\"",
        json!([{"a": 1}, {"a": 2}, {"value": [1, 2]}, {"value": "last"}]),
    );
    assert!(read_rows(Format::Ndjson, b"{\"a\": 1}\n{oops}\n", 64).unwrap_err().contains("not valid JSON"));
}

#[test]
fn delimited_rows_read_the_same_through_any_window() {
    let expected = json!([
        {"id": "1", "name": "plain", "column_3": "", "name_2": "x"},
        {"id": "2", "name": "quoted, with \"marks\"\nand a line", "column_3": "y", "name_2": "z", "_extra": ["more"]},
        {"id": "3"}
    ]);
    same_at_every_width(
        Format::Csv,
        "\u{feff}id,name,,name\r\n1,plain,,x\r\n\r\n2,\"quoted, with \"\"marks\"\"\nand a line\",y,z,more\n3",
        expected.clone(),
    );
    same_at_every_width(
        Format::Tsv,
        "#JCAT\tName\tMass\n# Updated 2026 Aug 22\nS00001    \t 8K71PS \t    7790 \n",
        json!([{"JCAT": "S00001", "Name": "8K71PS", "Mass": "7790"}]),
    );
    same_at_every_width(
        Format::Tsv,
        "id\tname\t\tname\n1\tplain\t\tx\n2\t\"quoted, with \"\"marks\"\"\nand a line\"\ty\tz\tmore\n3\n",
        expected,
    );
}

#[test]
fn the_format_comes_from_the_caller_or_the_file_name() {
    assert_eq!(Format::choose(None, "/spool/ab12.JSON"), Ok(Format::Json));
    assert_eq!(Format::choose(Some("auto"), "rows.jsonl"), Ok(Format::Ndjson));
    assert_eq!(Format::choose(Some("tsv"), "rows.bin"), Ok(Format::Tsv));
    assert!(Format::choose(None, "rows.bin").unwrap_err().contains("does not say its format"));
    assert!(Format::choose(Some("xml"), "rows.json").is_err());
}

fn shape_of(rows: &Value, text_typed: bool) -> Shape {
    let mut shape = Shape::new(text_typed, shape::DEFAULT_DEPTH);
    for row in rows.as_array().unwrap() {
        shape.note(row);
    }
    shape
}

fn kinds(shape: &Shape) -> Vec<(String, Kind)> {
    shape.fields().into_iter().map(|field| (field.name, field.kind)).collect()
}

#[test]
fn json_rows_give_each_leaf_a_typed_column() {
    let shape = shape_of(
        &json!([
            {"id": 7, "name": "a", "ok": true, "at": "2026-12-22T22:35:14Z", "ratio": 1, "orbit": {"incl": 53.1, "tags": ["x"]}, "note": null, "code": "007"},
            {"id": 8, "name": "b", "ok": false, "at": "2026-12-23T01:00:00.5+02:00", "ratio": 0.5, "orbit": {"incl": 54}, "mixed": 1, "code": "12"},
            {"id": 9, "name": "c", "ok": true, "at": "2026-12-23T01:00:00Z", "ratio": 2, "orbit": {"incl": 55.5, "tags": []}, "mixed": "one", "code": "x"},
        ]),
        false,
    );
    assert_eq!(
        kinds(&shape),
        [
            ("id", Kind::Int), ("name", Kind::String), ("ok", Kind::Boolean), ("at", Kind::DateTime),
            ("ratio", Kind::Float), ("orbit_incl", Kind::Float), ("orbit_tags", Kind::Json),
            ("note", Kind::String), ("code", Kind::String), ("mixed", Kind::Json),
        ]
        .map(|(name, kind)| (name.to_owned(), kind))
    );
    assert_eq!(shape.key(None), Ok(Some("id".to_owned())));
    assert_eq!(shape.key(Some("name")), Ok(Some("name".to_owned())));
    assert!(shape.key(Some("ok")).unwrap_err().contains("cannot key the rows"));
    assert!(shape.key(Some("nope")).unwrap_err().contains("not a field of the file"));
    let table = shape.table();
    assert_eq!(table[0], json!({"name": "id", "source": "id", "type": "Int", "present": 3, "nulls": 0, "unique": true, "min": 7.0, "max": 9.0}));
    assert_eq!(table[5]["source"], "orbit.incl");
    assert_eq!(table[7], json!({"name": "note", "source": "note", "type": "String", "present": 1, "nulls": 1, "unique": false}));
    assert_eq!(shape::fields_of(&table).unwrap(), shape.fields());
}

#[test]
fn nested_objects_open_only_as_deep_as_asked_and_rows_follow_the_schema() {
    let (dir, path) = file_of(
        "prs.ndjson",
        "{\"number\": 1, \"user\": {\"login\": \"a\"}, \"head\": {\"ref\": \"x\", \"repo\": {\"name\": \"r\", \"owner\": {\"login\": \"o\"}}}}\n",
    );
    let columns = |depth: Value| -> Vec<String> {
        let out = run(&json!({"op": "profile", "path": path, "dataset_id": "prs", "max_depth": depth}));
        assert_eq!(out["status"], "ok", "{out}");
        out["dataset"]["fields"].as_array().unwrap().iter().map(|f| format!("{}:{}", f["name"].as_str().unwrap(), f["type"].as_str().unwrap())).collect()
    };
    assert_eq!(columns(json!(1)), ["number:Int", "user:JSON", "head:JSON"]);
    assert_eq!(columns(Value::Null), ["number:Int", "user_login:String", "head_ref:String", "head_repo:JSON"]);
    assert_eq!(columns(json!(4)), ["number:Int", "user_login:String", "head_ref:String", "head_repo_name:String", "head_repo_owner_login:String"]);
    assert!(run(&json!({"op": "profile", "path": path, "dataset_id": "prs", "max_depth": 7}))["error"].as_str().unwrap().contains("max_depth must be"));

    for depth in [1, 2, 4] {
        let schema = run(&json!({"op": "profile", "path": path, "dataset_id": "prs", "max_depth": depth}))["dataset"]["fields"].clone();
        let rows = run(&json!({"op": "read", "path": path, "dataset_id": "prs", "schema": schema}));
        let row = rows["rows"][0].as_object().unwrap_or_else(|| panic!("{rows}"));
        assert_eq!(row.len(), schema.as_array().unwrap().len() + 1, "depth {depth}: {row:?}");
    }
    let shallow = run(&json!({"op": "profile", "path": path, "dataset_id": "prs"}))["dataset"]["fields"].clone();
    let row = run(&json!({"op": "read", "path": path, "dataset_id": "prs", "schema": shallow}))["rows"][0].clone();
    assert_eq!(row["head_repo"], json!({"name": "r", "owner": {"login": "o"}}));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn text_rows_are_typed_by_what_their_strings_spell() {
    let shape = shape_of(
        &json!([
            {"n": "1", "x": "1.5", "flag": "true", "zip": "00123", "word": "12", "gap": "", "when": "2026-01-02T03:04:05Z", "sci": "1e3", "plus": "+5"},
            {"n": "-20", "x": "3", "flag": "false", "zip": "90210", "word": "twelve", "gap": "", "when": "2026-01-03T03:04:05Z", "sci": "-.5", "plus": "+6"},
        ]),
        true,
    );
    assert_eq!(
        kinds(&shape),
        [("n", Kind::Int), ("x", Kind::Float), ("flag", Kind::Boolean), ("zip", Kind::String),
         ("word", Kind::String), ("gap", Kind::String), ("when", Kind::DateTime), ("sci", Kind::Float),
         ("plus", Kind::String)]
        .map(|(name, kind)| (name.to_owned(), kind))
    );
    assert_eq!(shape.key(None), Ok(Some("n".to_owned())));
}

#[test]
fn placeholders_in_a_number_column_are_its_nulls() {
    let rows = json!([
        {"id": "a", "gain": "3", "erp": "-", "flag": "true", "name": "-", "mixed": "x"},
        {"id": "b", "gain": "-", "erp": "N/A", "flag": "n/a", "name": "Dean", "mixed": "-"},
        {"id": "c", "gain": "4.5", "erp": "-", "flag": "false", "name": "-", "mixed": "7"},
    ]);
    let shape = shape_of(&rows, true);
    assert_eq!(
        kinds(&shape),
        [("id", Kind::String), ("gain", Kind::Float), ("erp", Kind::String), ("flag", Kind::Boolean),
         ("name", Kind::String), ("mixed", Kind::String)]
        .map(|(name, kind)| (name.to_owned(), kind))
    );
    let table = shape.table();
    assert_eq!(table[1], json!({"name": "gain", "source": "gain", "type": "Float", "present": 3, "nulls": 1,
        "null_values": ["-"], "unique": false, "min": 3.0, "max": 4.5}));
    assert!(table[2].get("null_values").is_none());
    let fields = shape::fields_of(&table).unwrap();
    assert_eq!(fields, shape.fields());
    let by_source: std::collections::HashMap<&str, &shape::Field> =
        fields.iter().map(|field| (field.source.as_str(), field)).collect();
    let typed = shape::typed(&rows[1], &by_source, true).unwrap();
    assert_eq!(Value::Object(typed), json!({"id": "b", "erp": "N/A", "name": "Dean", "mixed": "-"}));
    let numbers = shape_of(&json!([{"n": "1"}, {"n": "-"}, {"n": "2"}]), true);
    assert_eq!(numbers.key(None), Ok(None));
}

#[test]
fn a_key_is_never_repeated_and_always_present() {
    let repeated = shape_of(&json!([{"id": 1, "serial": "a"}, {"id": 1, "serial": "b"}, {"serial": "c"}]), false);
    assert_eq!(repeated.key(None), Ok(Some("serial".to_owned())));
    let none = shape_of(&json!([{"a": 1}, {"a": 1}]), false);
    assert_eq!(none.key(None), Ok(None));
    let preferred = shape_of(&json!([{"name": "a", "object_id": "x"}, {"name": "b", "object_id": "y"}]), false);
    assert_eq!(preferred.key(None), Ok(Some("object_id".to_owned())));
}

#[test]
fn field_names_become_distinct_column_names() {
    let shape = shape_of(
        &json!([{"a b": 1, "a-b": 2, "9lives": 3, "_x": 4, "ingest_seq": 5, "é": 6, "Frequency (Hz)": 7}]),
        false,
    );
    let names: Vec<String> = shape.fields().into_iter().map(|field| field.name).collect();
    assert_eq!(names, ["a_b", "a_b_2", "f_9lives", "x", "ingest_seq_2", "f_", "Frequency_Hz"]);
}

#[test]
fn only_instants_with_a_zone_are_datetimes() {
    for text in ["2026-12-22T22:35:14Z", "2026-12-22t22:35:14.953920z", "2026-12-22T22:35:14+05:30"] {
        assert!(shape::is_instant(text), "{text}");
    }
    for text in ["2026-12-22T22:35:14.953920", "2026-12-22", "2026-12-22 22:35:14Z", "2026-12-22T22:35:14.Z",
                 "2026-12-22T22:35:14+0530", ""] {
        assert!(!shape::is_instant(text), "{text}");
    }
}

#[test]
fn the_type_keys_on_the_key_or_else_on_the_row_position() {
    let fields = shape_of(&json!([{"id": 1, "v": 1.5}]), false).fields();
    assert_eq!(
        shape::sdl("Probe", &fields, Some("id")),
        "type Probe {\n  id: Int @index(unique: true)\n  v: Float\n  ingest_seq: Int @index\n}\n"
    );
    assert_eq!(
        shape::sdl("Probe", &fields, None),
        "type Probe {\n  id: Int\n  v: Float\n  ingest_seq: Int @index(unique: true)\n}\n"
    );
}

fn file_of(name: &str, text: &str) -> (std::path::PathBuf, String) {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("ingest_rows_{}_{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    let text = path.to_string_lossy().into_owned();
    (dir, text)
}

#[test]
fn a_profile_names_the_collection_its_pack_and_the_dataset_row() {
    let (dir, path) = file_of("sats.json", r#"[{"NORAD_CAT_ID": 1, "OBJECT_NAME": "A", "orbit": {"incl": 53.1}}, {"NORAD_CAT_ID": 2, "OBJECT_NAME": "B", "orbit": {"incl": 54}}]"#);
    let out = run(&json!({"op": "profile", "path": path, "dataset_id": "starlink-gp", "file_sha256": "ab12", "at": "2026-12-23T12:00:00Z"}));
    assert_eq!(out["status"], "ok", "{out}");
    let sdl = "type StarlinkGp {\n  NORAD_CAT_ID: Int @index(unique: true)\n  OBJECT_NAME: String\n  orbit_incl: Float\n  ingest_seq: Int @index\n}\n";
    let dataset = &out["dataset"];
    assert_eq!(dataset["collection"], "StarlinkGp");
    assert_eq!(dataset["key"], "NORAD_CAT_ID");
    assert_eq!(dataset["rows"], 2);
    assert_eq!(dataset["sdl"], sdl);
    assert_eq!(dataset["writer"], "local/ingest_write_starlink_gp");
    assert_eq!(dataset["file_sha256"], "ab12");
    assert_eq!(dataset["profiled_at"], "2026-12-23T12:00:00Z");
    assert_eq!(out["writes"], json!([{"op": "insert", "collection": "IngestDataset", "on_conflict": "ignore", "fields": dataset}]));

    let files = out["pack"]["files"].as_object().unwrap();
    assert_eq!(out["pack"]["name"], "ingest_starlink_gp");
    assert_eq!(files["schemas/ingest_starlink_gp.graphql"], sdl);
    let manifest: Value = serde_json::from_str(files["manifest.json"].as_str().unwrap()).unwrap();
    assert_eq!(manifest["plugins"][0]["data"], json!({"collections": ["StarlinkGp"], "ops": ["insert"], "stamped": {}}));
    assert!(files["plugins/ingest_write_starlink_gp/source/main.js"].as_str().unwrap().contains("const COLLECTION = \"StarlinkGp\";"));
    for asset in manifest["assets"].as_array().unwrap() {
        let asset = asset.as_str().unwrap();
        assert!(files.contains_key(asset) || asset.ends_with(".afb"), "{asset}");
    }

    let named = run(&json!({"op": "profile", "path": path, "dataset_id": "d", "collection": "Sats", "key": "OBJECT_NAME"}));
    assert!(named["dataset"]["sdl"].as_str().unwrap().starts_with("type Sats {\n  NORAD_CAT_ID: Int\n  OBJECT_NAME: String @index(unique: true)\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rows_are_read_in_batches_as_the_profiled_columns() {
    let source: Vec<Value> = (0..250)
        .map(|n| json!({"id": n, "name": format!("row {n}"), "orbit": {"incl": 50.5 + f64::from(n)}, "gone": null}))
        .collect();
    let (dir, path) = file_of("rows.json", &Value::Array(source).to_string());
    let profiled = run(&json!({"op": "profile", "path": path, "dataset_id": "probe"}));
    let schema = profiled["dataset"]["fields"].clone();

    let mut cursor = Value::Null;
    let mut found = Vec::new();
    let mut calls = 0;
    loop {
        calls += 1;
        let out = run(&json!({"op": "read", "path": path, "dataset_id": "probe", "schema": schema, "cursor": cursor}));
        assert_eq!(out["status"], "ok", "{out}");
        assert!(out.get("writes").is_none());
        found.extend(out["rows"].as_array().unwrap().iter().cloned());
        assert_eq!(out["rows_total"], found.len());
        if out["done"] == true {
            break;
        }
        cursor = out["next"]["cursor"].clone();
    }
    assert_eq!(calls, 3);
    assert_eq!(found.len(), 250);
    assert_eq!(found[249], json!({"id": 249, "name": "row 249", "orbit_incl": 299.5, "ingest_seq": 249}));
    let (empty_dir, empty) = file_of("lists.ndjson", "{\"id\": 1, \"urls\": [\"a\"]}\n{\"id\": 2, \"urls\": []}\n");
    let lists = run(&json!({"op": "profile", "path": empty, "dataset_id": "lists"}));
    let rows = run(&json!({"op": "read", "path": empty, "dataset_id": "lists", "schema": lists["dataset"]["fields"]}));
    assert_eq!(rows["rows"], json!([{"id": 1, "urls": ["a"], "ingest_seq": 0}, {"id": 2, "ingest_seq": 1}]));
    std::fs::remove_dir_all(empty_dir).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_batch_stops_at_the_row_that_would_outgrow_it_and_resumes_there() {
    let pad = "x".repeat(300 * 1024);
    let lines: String = (0..7).map(|n| format!("{}\n", json!({"n": n, "pad": pad}))).collect();
    let (dir, path) = file_of("big.ndjson", &lines);
    let schema = run(&json!({"op": "profile", "path": path, "dataset_id": "big"}))["dataset"]["fields"].clone();
    let first = run(&json!({"op": "read", "path": path, "dataset_id": "big", "schema": schema}));
    assert_eq!((first["rows_read"].clone(), first["done"].clone()), (json!(3), json!(false)));
    let second = run(&json!({"op": "read", "path": path, "dataset_id": "big", "schema": schema, "cursor": first["next"]["cursor"]}));
    assert_eq!(second["rows"][0]["n"], 3);
    assert_eq!(second["rows"][0]["ingest_seq"], 3);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_read_finds_its_schema_on_the_dataset_row_when_none_is_passed() {
    let (dir, path) = file_of("rows.csv", "id,price,label\n1,2.50,a\n2,3,\n");
    let call = json!({"op": "read", "path": path, "dataset_id": "prices"});
    assert!(run(&call)["error"].as_str().unwrap().contains("pass schema"));

    let mut offered = call.clone();
    offered["data_calls"] = json!(true);
    assert_eq!(
        run(&offered),
        json!({"data_calls": {"requests": [{"id": "dataset", "query": {
            "collection": "IngestDataset", "filter": {"dataset_id": {"_eq": "prices"}},
            "limit": 1, "fields": ["dataset_id", "fields"],
        }}]}})
    );

    let fields = run(&json!({"op": "profile", "path": path, "dataset_id": "prices"}))["dataset"]["fields"].clone();
    let mut answered = call.clone();
    answered["data_results"] = json!({"dataset": {"result": {"rows": [{"dataset_id": "prices", "fields": fields}]}}});
    let out = run(&answered);
    assert_eq!(
        out["rows"],
        json!([
            {"id": 1, "price": 2.5, "label": "a", "ingest_seq": 0},
            {"id": 2, "price": 3.0, "ingest_seq": 1},
        ])
    );
    assert_eq!(out["done"], true);

    let mut missing = call;
    missing["data_results"] = json!({"dataset": {"result": {"rows": []}}});
    assert!(run(&missing)["error"].as_str().unwrap().contains("run ingest_rows profile first"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rows_that_no_longer_fit_the_schema_are_refused() {
    let (dir, path) = file_of("rows.ndjson", "{\"id\": 1}\n{\"id\": 2}\n");
    let schema = run(&json!({"op": "profile", "path": path, "dataset_id": "d"}))["dataset"]["fields"].clone();
    let error = |text: &str| {
        std::fs::write(&path, text).unwrap();
        run(&json!({"op": "read", "path": path, "dataset_id": "d", "schema": schema}))["error"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    assert!(error("{\"id\": \"one\"}\n").contains("row 0: field id holds \"one\", which is not Int"));
    assert!(error("{\"id\": 1, \"extra\": true}\n").contains("field extra is not in the dataset's schema"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn bad_calls_are_refused_with_what_to_change() {
    let (dir, path) = file_of("rows.csv", "a,b\n1,2\n3,4\n");
    let error = |input: Value| run(&input)["error"].as_str().unwrap_or_default().to_owned();
    assert!(error(json!({"path": path, "dataset_id": "d"})).contains("op must be profile"));
    assert!(error(json!({"op": "profile", "path": path})).contains("give dataset_id"));
    assert!(error(json!({"op": "profile", "path": path, "dataset_id": "Bad Id"})).contains("dataset_id must be"));
    assert!(error(json!({"op": "profile", "dataset_id": "d"})).contains("give path"));
    assert!(error(json!({"op": "profile", "path": path, "dataset_id": "d", "collection": "lower"})).contains("not a collection name"));
    assert!(error(json!({"op": "read", "path": path, "dataset_id": "d", "limit": 101})).contains("limit must be"));
    assert!(error(json!({"op": "profile", "path": format!("{path}.missing"), "dataset_id": "d", "format": "csv"}))
        .contains("could not be opened"));
    let folder = dir.to_string_lossy();
    assert!(error(json!({"op": "profile", "path": folder, "dataset_id": "d", "format": "csv"})).contains("is a folder"));
    for file in ["../rows.csv", "/etc/passwd", "a//b", ""] {
        assert!(error(json!({"op": "profile", "path": folder, "file": file, "dataset_id": "d"}))
            .contains("file must be a relative name"));
    }
    let in_folder = run(&json!({"op": "profile", "path": folder, "file": "rows.csv", "dataset_id": "d"}));
    assert_eq!(in_folder["dataset"]["rows"], 2);
    let schema = in_folder["dataset"]["fields"].clone();
    let first = run(&json!({"op": "read", "path": path, "dataset_id": "d", "schema": schema, "limit": 1}));
    assert_eq!(first["next"]["cursor"]["columns"], json!(["a", "b"]));
    std::fs::write(&path, "a,b\n1,2\n3,4\n5,6\n").unwrap();
    assert!(error(json!({"op": "read", "path": path, "dataset_id": "d", "schema": schema, "cursor": first["next"]["cursor"]}))
        .contains("profile it again"));
    let (empty_dir, empty) = file_of("none.json", "[]");
    assert!(error(json!({"op": "profile", "path": empty, "dataset_id": "d"})).contains("holds no rows"));
    std::fs::remove_dir_all(dir).unwrap();
    std::fs::remove_dir_all(empty_dir).unwrap();
}
