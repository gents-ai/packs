//! The pack that gives one dataset its collection. A plugin can write only to
//! collections its own pack declares, so a dataset's typed collection comes
//! with a writer of its own: a pack holding the inferred schema and a plugin
//! that inserts rows into it. `gents config pack build` and `install` turn
//! these files into both.
use serde_json::{json, Map, Value};

pub struct Names {
    pub pack: String,
    pub writer: String,
    pub collection: String,
}

fn snake(dataset_id: &str) -> String {
    let mut out: String = dataset_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    while out.contains("__") {
        out = out.replace("__", "_");
    }
    let out = out.trim_matches('_').to_owned();
    if out.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) { out } else { format!("d_{out}") }
}

/// `starlink-gp` files its rows in `StarlinkGp`.
pub fn collection_for(dataset_id: &str) -> String {
    snake(dataset_id)
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |first| first.to_ascii_uppercase().to_string() + chars.as_str())
        })
        .collect()
}

pub fn valid_collection(name: &str) -> bool {
    name.len() <= 64
        && name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && name.chars().all(|c| c.is_ascii_alphanumeric())
}

pub fn names(dataset_id: &str, collection: &str) -> Names {
    let snake = snake(dataset_id);
    Names {
        pack: format!("ingest_{snake}"),
        writer: format!("ingest_write_{snake}"),
        collection: collection.to_owned(),
    }
}

const NAMESPACE: &str = "local";

pub fn writer_coordinate(names: &Names) -> String {
    format!("{NAMESPACE}/{}", names.writer)
}

fn pretty(value: &Value) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_default();
    text.push('\n');
    text
}

/// Every file of the dataset's pack, by its path inside the pack directory.
pub fn files(names: &Names, dataset_id: &str, sdl: &str) -> Map<String, Value> {
    let Names { pack, writer, collection } = names;
    let schema = format!("schemas/{pack}.graphql");
    let source = format!(
        "// Writes rows an ingest_rows read returned into {collection}. A row already stored under\n\
         // the collection's unique key is left as it is, so repeating a batch writes nothing twice.\n\
         const COLLECTION = \"{collection}\";\n\
         \n\
         module.exports = (input) => {{\n\
         \x20 const rows = input && Array.isArray(input.rows) ? input.rows : null;\n\
         \x20 if (!rows) return {{ status: \"failed\", error: \"give rows, the rows array an ingest_rows read returned\" }};\n\
         \x20 if (rows.length > 100) return {{ status: \"failed\", error: \"give at most 100 rows a call\" }};\n\
         \x20 return {{\n\
         \x20   status: \"ok\",\n\
         \x20   rows_written: rows.length,\n\
         \x20   writes: rows.map((fields) => ({{ op: \"insert\", collection: COLLECTION, on_conflict: \"ignore\", fields }})),\n\
         \x20 }};\n\
         }};\n"
    );
    let manifest = json!({
        "manifest_version": 1,
        "name": pack,
        "namespace": NAMESPACE,
        "version": "0.1.0",
        "description": format!("The {collection} collection of ingest dataset {dataset_id}, and the plugin that writes its rows."),
        "authors": ["gents/ingest"],
        "tags": ["data", "ingest"],
        "dependencies": [],
        "config": "pack_config.json",
        "schemas": [schema],
        "assets": [
            "README.md",
            "pack_config.json",
            format!("plugins/{writer}.afb"),
            format!("plugins/{writer}/TOOL.md"),
            schema,
        ],
        "plugins": [{
            "name": writer,
            "description": format!("Writes rows read by ingest_rows for dataset {dataset_id} into {collection}, at most 100 a call."),
            "artifact": format!("plugins/{writer}.afb"),
            "source": format!("plugins/{writer}"),
            "language": "js",
            "instructions": format!("plugins/{writer}/TOOL.md"),
            "input_schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["rows"],
                "properties": {"rows": {
                    "type": "array",
                    "maxItems": 100,
                    "items": {"type": "object"},
                    "description": "The rows array of one ingest_rows read, unchanged.",
                }},
            },
            "data": {"collections": [collection], "ops": ["insert"], "stamped": {}},
        }],
    });
    let config = json!({"tools": [{
        "tools_id": format!("{}-tools", pack.replace('_', "-")),
        "display_name": format!("{collection}: query the dataset and write its rows"),
        "datastore": {"enable_defra_query": true, "defra_query_collections": [collection]},
        "integrations": {"plugins": [{"plugin": writer_coordinate(names)}]},
    }]});
    let test = json!({
        "input": {"rows": [{"ingest_seq": 0}]},
        "expect": {
            "status": "ok",
            "rows_written": 1,
            "writes": [{"op": "insert", "collection": collection, "on_conflict": "ignore", "fields": {"ingest_seq": 0}}],
        },
    });
    let mut files = Map::new();
    files.insert("manifest.json".into(), json!(pretty(&manifest)));
    files.insert("pack_config.json".into(), json!(pretty(&config)));
    files.insert(schema, json!(sdl));
    files.insert(format!("plugins/{writer}/source/main.js"), json!(source));
    files.insert(format!("plugins/{writer}/tests/one_row.json"), json!(pretty(&test)));
    files.insert(
        format!("plugins/{writer}/TOOL.md"),
        json!(format!("Write the rows array of one ingest_rows read for dataset {dataset_id} into {collection}; at most 100 rows a call.\n")),
    );
    files.insert(
        "README.md".into(),
        json!(format!(
            "# {pack}\n\nGenerated by the ingest pack for dataset `{dataset_id}`. It declares the `{collection}` \
             collection with the schema inferred from the dataset's file, and `{}`, the plugin that \
             writes rows into it.\n\n```sh\ngents config pack build .\ngents config pack install <the .pack it wrote> --grant-authority\n```\n",
            writer_coordinate(names)
        )),
    );
    files
}
