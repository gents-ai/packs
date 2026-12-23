//! The structure of a dataset, worked out from its rows: one typed column per
//! leaf field, the column that can key the rows, and the DefraDB type that
//! holds them.
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use serde_json::{json, Map, Value};

/// The row's position in its file, written beside every row.
pub const SEQ: &str = "ingest_seq";
/// How many levels of nested objects become columns of their own unless the
/// caller says otherwise: `user.login` does, `head.repo.owner` stays whole, as JSON.
pub const DEFAULT_DEPTH: usize = 2;
pub const MAX_DEPTH: usize = 6;
/// Values a column may hold before its uniqueness stops being tracked.
const MAX_DISTINCT: usize = 4_000_000;
const MAX_KEY_CHARS: usize = 256;
const MAX_NAME_CHARS: usize = 64;
/// What files write where a value is missing. A column that holds numbers or
/// booleans apart from these holds numbers or booleans, and these are its nulls.
const PLACEHOLDERS: &[&str] = &["-", "--", "?", ".", "n/a", "na", "null", "none", "nil", "nan"];

fn placeholder(text: &str) -> Option<&'static str> {
    let text = text.trim();
    PLACEHOLDERS.iter().copied().find(|token| token.eq_ignore_ascii_case(text))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Boolean,
    Int,
    Float,
    DateTime,
    String,
    Json,
}

impl Kind {
    /// The DefraDB scalar of the column, which is also how the field table names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Boolean => "Boolean",
            Self::Int => "Int",
            Self::Float => "Float",
            Self::DateTime => "DateTime",
            Self::String => "String",
            Self::Json => "JSON",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        [Self::Boolean, Self::Int, Self::Float, Self::DateTime, Self::String, Self::Json]
            .into_iter()
            .find(|kind| kind.name() == name)
    }
}

/// What one value is, once a text file's strings are read for what they spell.
#[derive(Clone, Debug, PartialEq)]
pub enum Seen<'a> {
    Null,
    Boolean(bool),
    Int(i64),
    Float(f64),
    Text(&'a str),
    Json(&'a Value),
}

fn canonical_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let plain = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'));
    plain.then(|| text.parse().ok()).flatten()
}

/// A decimal or exponent spelling of a number. A whole number with leading
/// zeros or a plus sign is a code, not a count, and stays text.
fn decimal(text: &str) -> Option<f64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let whole = digits.split(['.', 'e', 'E']).next().unwrap_or_default();
    let spelled = digits.len() > whole.len()
        && digits.bytes().any(|b| b.is_ascii_digit())
        && digits.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b))
        && whole.bytes().all(|b| b.is_ascii_digit())
        && (whole.len() <= 1 || !whole.starts_with('0'));
    spelled
        .then(|| text.parse::<f64>().ok())
        .flatten()
        .filter(|number| number.is_finite())
}

/// `2026-12-22T22:35:14Z`, with optional fraction and a `Z` or `+hh:mm` zone:
/// the instants DefraDB's DateTime takes without guessing a zone.
pub fn is_instant(text: &str) -> bool {
    let b = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| b.get(range).is_some_and(|d| d.iter().all(u8::is_ascii_digit));
    if !(digits(0..4) && b.get(4) == Some(&b'-') && digits(5..7) && b.get(7) == Some(&b'-') && digits(8..10)) {
        return false;
    }
    if !(matches!(b.get(10), Some(b'T' | b't')) && digits(11..13) && b.get(13) == Some(&b':') && digits(14..16)
        && b.get(16) == Some(&b':') && digits(17..19))
    {
        return false;
    }
    let mut at = 19;
    if b.get(at) == Some(&b'.') {
        let fraction = b[at + 1..].iter().take_while(|d| d.is_ascii_digit()).count();
        if fraction == 0 {
            return false;
        }
        at += 1 + fraction;
    }
    match &b[at..] {
        [b'Z' | b'z'] => true,
        [b'+' | b'-', zone @ ..] => {
            zone.len() == 5 && zone[2] == b':' && zone[..2].iter().chain(&zone[3..]).all(u8::is_ascii_digit)
        }
        _ => false,
    }
}

/// `text_typed` is set for CSV and TSV, whose every value arrives as a string:
/// an empty one is no value, and one that spells a number or a boolean is one.
pub fn seen(value: &Value, text_typed: bool) -> Seen<'_> {
    match value {
        Value::Null => Seen::Null,
        Value::Bool(flag) => Seen::Boolean(*flag),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => Seen::Int(whole),
            None => Seen::Float(number.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(text) if !text_typed => Seen::Text(text),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Seen::Null
            } else if let Some(whole) = canonical_int(trimmed) {
                Seen::Int(whole)
            } else if let Some(number) = decimal(trimmed) {
                Seen::Float(number)
            } else if trimmed == "true" || trimmed == "false" {
                Seen::Boolean(trimmed == "true")
            } else {
                Seen::Text(text)
            }
        }
        // The store holds no empty list: an empty array is no value.
        Value::Array(items) if items.is_empty() => Seen::Null,
        other => Seen::Json(other),
    }
}

/// Every leaf of a row with its dotted path: nested objects are opened while
/// `opens` says so for their path; arrays and everything else stay whole.
fn leaves_where<'a>(row: &'a Value, opens: &dyn Fn(&str, usize) -> bool) -> Vec<(String, &'a Value)> {
    fn open<'a>(
        prefix: &str,
        value: &'a Value,
        depth: usize,
        opens: &dyn Fn(&str, usize) -> bool,
        out: &mut Vec<(String, &'a Value)>,
    ) {
        match value {
            Value::Object(fields) if !fields.is_empty() && opens(prefix, depth) => {
                for (key, child) in fields {
                    let path = if prefix.is_empty() { key.clone() } else { format!("{prefix}.{key}") };
                    open(&path, child, depth + 1, opens, out);
                }
            }
            _ => out.push((prefix.to_owned(), value)),
        }
    }
    let mut out = Vec::new();
    open("", row, 0, opens, &mut out);
    out
}

/// A row's leaves for profiling: objects are opened down to `max_depth` levels.
pub fn leaves(row: &Value, max_depth: usize) -> Vec<(String, &Value)> {
    leaves_where(row, &|_, depth| depth < max_depth)
}

#[derive(Default)]
struct Column {
    source: String,
    name: String,
    present: u64,
    nulls: u64,
    booleans: u64,
    ints: u64,
    floats: u64,
    texts: u64,
    instants: u64,
    jsons: u64,
    /// Texts that are a placeholder for a missing value, as written.
    placeholders: BTreeMap<String, u64>,
    min: Option<f64>,
    max: Option<f64>,
    max_chars: usize,
    /// The values so far, hashed, while they are all different.
    distinct: Option<HashSet<u64>>,
}

impl Column {
    /// The placeholder texts that stand for null here: all of them, when every
    /// other value of the column is a number or a boolean.
    fn null_values(&self) -> Vec<String> {
        let marked: u64 = self.placeholders.values().sum();
        let typed = self.booleans + self.ints + self.floats;
        if marked > 0 && marked == self.texts && typed > 0 && self.jsons == 0 {
            self.placeholders.keys().cloned().collect()
        } else {
            Vec::new()
        }
    }

    fn kind(&self, text_typed: bool) -> Kind {
        let texts = if self.null_values().is_empty() { self.texts } else { 0 };
        let values = self.booleans + self.ints + self.floats + texts + self.jsons;
        if values == 0 {
            Kind::String
        } else if self.booleans == values {
            Kind::Boolean
        } else if self.ints == values {
            Kind::Int
        } else if self.ints + self.floats == values {
            Kind::Float
        } else if texts == values {
            if self.instants == values { Kind::DateTime } else { Kind::String }
        } else if text_typed && self.jsons == 0 {
            // Every value of a text file is a string; a column that mixes words
            // with numbers keeps them as written.
            Kind::String
        } else {
            Kind::Json
        }
    }

    fn note(&mut self, value: &Seen<'_>) {
        self.present += 1;
        let mut hasher = DefaultHasher::new();
        match value {
            Seen::Null => {
                self.nulls += 1;
                self.distinct = None;
                return;
            }
            Seen::Boolean(flag) => {
                self.booleans += 1;
                (0u8, flag).hash(&mut hasher);
            }
            Seen::Int(whole) => {
                self.ints += 1;
                self.range(*whole as f64);
                (1u8, whole).hash(&mut hasher);
            }
            Seen::Float(number) => {
                self.floats += 1;
                self.range(*number);
                (2u8, number.to_bits()).hash(&mut hasher);
            }
            Seen::Text(text) => {
                self.texts += 1;
                if placeholder(text).is_some() {
                    *self.placeholders.entry(text.trim().to_owned()).or_default() += 1;
                }
                self.instants += u64::from(is_instant(text));
                self.max_chars = self.max_chars.max(text.chars().count());
                (3u8, text).hash(&mut hasher);
            }
            Seen::Json(_) => {
                self.jsons += 1;
                self.distinct = None;
                return;
            }
        }
        if let Some(distinct) = &mut self.distinct {
            if distinct.len() >= MAX_DISTINCT || !distinct.insert(hasher.finish()) {
                self.distinct = None;
            }
        }
    }

    fn range(&mut self, number: f64) {
        self.min = Some(self.min.map_or(number, |min| min.min(number)));
        self.max = Some(self.max.map_or(number, |max| max.max(number)));
    }
}

/// A GraphQL field name for a leaf path: its letters, digits and underscores,
/// never starting with a digit or an underscore, and unlike every name taken.
fn column_name(source: &str, taken: &HashSet<String>) -> String {
    let mut base: String = source
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(MAX_NAME_CHARS)
        .collect();
    while base.contains("__") {
        base = base.replace("__", "_");
    }
    base = base.trim_matches('_').to_owned();
    if !base.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        base = format!("f_{base}");
    }
    let mut name = base.clone();
    let mut repeat = 1;
    while taken.contains(&name) || name == SEQ {
        repeat += 1;
        name = format!("{base}_{repeat}");
    }
    name
}

#[derive(Default)]
pub struct Shape {
    columns: Vec<Column>,
    by_source: HashMap<String, usize>,
    names: HashSet<String>,
    text_typed: bool,
    max_depth: usize,
    pub rows: u64,
}

/// One column as the field table and the reader share it.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub source: String,
    pub kind: Kind,
    /// Texts of this column that mean no value.
    pub null_values: Vec<String>,
}

impl Shape {
    pub fn new(text_typed: bool, max_depth: usize) -> Self {
        Self {
            text_typed,
            max_depth,
            ..Self::default()
        }
    }

    pub fn note(&mut self, row: &Value) {
        let text_typed = self.text_typed;
        self.rows += 1;
        for (source, value) in leaves(row, self.max_depth) {
            let index = match self.by_source.get(&source) {
                Some(index) => *index,
                None => {
                    let name = column_name(&source, &self.names);
                    self.names.insert(name.clone());
                    self.columns.push(Column {
                        source: source.clone(),
                        name,
                        distinct: Some(HashSet::new()),
                        ..Column::default()
                    });
                    self.by_source.insert(source, self.columns.len() - 1);
                    self.columns.len() - 1
                }
            };
            self.columns[index].note(&seen(value, text_typed));
        }
    }

    fn keyable(&self, column: &Column) -> bool {
        column.distinct.is_some()
            && column.present == self.rows
            && self.rows > 0
            && column.null_values().is_empty()
            && match column.kind(self.text_typed) {
                Kind::Int => true,
                Kind::String => column.max_chars <= MAX_KEY_CHARS,
                _ => false,
            }
    }

    /// The column that identifies a row: one the caller named, or else the
    /// first always-present, never-repeated Int or String column, preferring
    /// one called `id` and then one whose name ends in `id`.
    pub fn key(&self, asked: Option<&str>) -> Result<Option<String>, String> {
        if let Some(asked) = asked {
            let column = self
                .columns
                .iter()
                .find(|column| column.name == asked || column.source == asked)
                .ok_or_else(|| format!("key names {asked}, which is not a field of the file"))?;
            return if self.keyable(column) {
                Ok(Some(column.name.clone()))
            } else {
                Err(format!(
                    "key names {asked}, which cannot key the rows: a key is an Int or String \
                     present in every row and never repeated"
                ))
            };
        }
        let rank = |column: &Column| {
            let name = column.name.to_ascii_lowercase();
            if name == "id" {
                0
            } else if name.ends_with("id") {
                1
            } else {
                2
            }
        };
        Ok(self
            .columns
            .iter()
            .filter(|column| self.keyable(column))
            .min_by_key(|column| rank(column))
            .map(|column| column.name.clone()))
    }

    pub fn fields(&self) -> Vec<Field> {
        self.columns
            .iter()
            .map(|column| Field {
                name: column.name.clone(),
                source: column.source.clone(),
                kind: column.kind(self.text_typed),
                null_values: column.null_values(),
            })
            .collect()
    }

    /// The field table: what each column is and what was seen in it.
    pub fn table(&self) -> Value {
        Value::Array(
            self.columns
                .iter()
                .map(|column| {
                    let mut row = Map::new();
                    row.insert("name".into(), json!(column.name));
                    row.insert("source".into(), json!(column.source));
                    row.insert("type".into(), json!(column.kind(self.text_typed).name()));
                    row.insert("present".into(), json!(column.present));
                    let null_values = column.null_values();
                    let marked: u64 = if null_values.is_empty() { 0 } else { column.placeholders.values().sum() };
                    row.insert("nulls".into(), json!(column.nulls + marked));
                    if !null_values.is_empty() {
                        row.insert("null_values".into(), json!(null_values));
                    }
                    row.insert("unique".into(), json!(column.distinct.is_some() && column.present == self.rows && column.null_values().is_empty()));
                    if let (Some(min), Some(max)) = (column.min, column.max) {
                        row.insert("min".into(), json!(min));
                        row.insert("max".into(), json!(max));
                    }
                    if column.texts > marked {
                        row.insert("max_chars".into(), json!(column.max_chars));
                    }
                    Value::Object(row)
                })
                .collect(),
        )
    }
}

/// The DefraDB type for the dataset. The key column carries the collection's
/// one unique index; without a key, the row's position does.
pub fn sdl(collection: &str, fields: &[Field], key: Option<&str>) -> String {
    let mut out = format!("type {collection} {{\n");
    for field in fields {
        let index = if key == Some(field.name.as_str()) { " @index(unique: true)" } else { "" };
        out.push_str(&format!("  {}: {}{index}\n", field.name, field.kind.name()));
    }
    let index = if key.is_some() { "@index" } else { "@index(unique: true)" };
    out.push_str(&format!("  {SEQ}: Int {index}\n}}\n"));
    out
}

/// The field table read back as the columns a reader needs.
pub fn fields_of(table: &Value) -> Result<Vec<Field>, String> {
    const SHAPE: &str = "schema must be the fields array an ingest_rows profile returned";
    table
        .as_array()
        .ok_or(SHAPE)?
        .iter()
        .map(|field| -> Result<Field, String> {
            let text = |name: &str| field.get(name).and_then(Value::as_str).ok_or(SHAPE);
            Ok(Field {
                name: text("name")?.to_owned(),
                source: text("source")?.to_owned(),
                kind: Kind::named(text("type")?).ok_or(SHAPE)?,
                null_values: match field.get("null_values") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(texts)) => texts
                        .iter()
                        .map(|text| text.as_str().map(str::to_owned).ok_or(SHAPE))
                        .collect::<Result<_, _>>()?,
                    Some(_) => return Err(SHAPE.to_owned()),
                },
            })
        })
        .collect()
}

/// One row as its typed columns, or why a value no longer fits the schema.
pub fn typed(row: &Value, fields: &HashMap<&str, &Field>, text_typed: bool) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    // An object is opened exactly where the schema has columns beneath it, so
    // a row reads the same whatever depth its dataset was profiled at.
    let opens = |path: &str, _: usize| {
        path.is_empty()
            || (!fields.contains_key(path)
                && fields.keys().any(|source| {
                    source.len() > path.len() && source.starts_with(path) && source.as_bytes()[path.len()] == b'.'
                }))
    };
    for (source, value) in leaves_where(row, &opens) {
        let found = seen(value, text_typed);
        if found == Seen::Null {
            continue;
        }
        let field = fields.get(source.as_str()).ok_or_else(|| {
            format!("field {source} is not in the dataset's schema; profile the file again under a new dataset_id")
        })?;
        if let Seen::Text(text) = &found {
            if field.null_values.iter().any(|token| token == text.trim()) {
                continue;
            }
        }
        let fitted = match (field.kind, &found) {
            (Kind::Json, _) => Some(value.clone()),
            (Kind::Boolean, Seen::Boolean(flag)) => Some(json!(flag)),
            (Kind::Int, Seen::Int(whole)) => Some(json!(whole)),
            (Kind::Float, Seen::Int(whole)) => Some(json!(*whole as f64)),
            (Kind::Float, Seen::Float(number)) => Some(json!(number)),
            (Kind::DateTime, Seen::Text(text)) if is_instant(text) => Some(json!(text)),
            (Kind::String, Seen::Text(text)) => Some(json!(text)),
            // A text file's column that mixes words with numbers is a String column.
            (Kind::String, Seen::Int(_) | Seen::Float(_) | Seen::Boolean(_)) if text_typed => {
                value.as_str().map(|text| json!(text))
            }
            _ => None,
        };
        let fitted = fitted.ok_or_else(|| {
            format!(
                "field {source} holds {value}, which is not {}; profile the file again under a new dataset_id",
                field.kind.name()
            )
        })?;
        out.insert(field.name.clone(), fitted);
    }
    Ok(out)
}
