//! One row at a time out of a window of the file's bytes. Every reader takes
//! the bytes from where the last row ended and says how many it consumed, so
//! the caller's byte offset is all the state a later call needs.
use serde_json::{json, Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Json,
    Ndjson,
    Csv,
    Tsv,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Ndjson => "ndjson",
            Self::Csv => "csv",
            Self::Tsv => "tsv",
        }
    }

    /// The format the caller named, or the one the file's extension names.
    pub fn choose(given: Option<&str>, file: &str) -> Result<Self, String> {
        let by_name = |name: &str| match name {
            "json" => Some(Self::Json),
            "ndjson" | "jsonl" => Some(Self::Ndjson),
            "csv" => Some(Self::Csv),
            "tsv" => Some(Self::Tsv),
            _ => None,
        };
        match given {
            None | Some("auto") => file
                .rsplit_once('.')
                .and_then(|(_, extension)| by_name(&extension.to_ascii_lowercase()))
                .ok_or_else(|| {
                    format!("the name {file} does not say its format; give format json, ndjson, csv or tsv")
                }),
            Some(name) => {
                by_name(name).ok_or_else(|| "format must be auto, json, ndjson, csv or tsv".to_owned())
            }
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Step {
    Row { data: Value, consumed: usize },
    /// Bytes that hold no row: the array's opening bracket, a blank line, a header.
    Skip { consumed: usize },
    End,
    /// The window ends inside a row; nothing was consumed.
    NeedMore,
}

const BOM: &[u8] = b"\xef\xbb\xbf";

/// A row is always an object: any other JSON value is filed under `value`.
fn as_row(value: Value) -> Value {
    match value {
        Value::Object(_) => value,
        other => json!({"value": other}),
    }
}

pub fn next(
    format: Format,
    bytes: &[u8],
    at_end: bool,
    offset: u64,
    columns: &mut Option<Vec<String>>,
) -> Result<Step, String> {
    match format {
        Format::Json => json_element(bytes, at_end, offset),
        Format::Ndjson => json_line(bytes, at_end, offset),
        Format::Csv => delimited(bytes, at_end, offset, b',', columns),
        Format::Tsv => delimited(bytes, at_end, offset, b'\t', columns),
    }
}

fn json_element(bytes: &[u8], at_end: bool, offset: u64) -> Result<Step, String> {
    if offset == 0 && !at_end && bytes.len() < BOM.len() && BOM.starts_with(bytes) {
        return Ok(Step::NeedMore);
    }
    let mut at = if offset == 0 && bytes.starts_with(BOM) { BOM.len() } else { 0 };
    let blank = |b: &u8| b.is_ascii_whitespace() || (offset > 0 && *b == b',');
    while bytes.get(at).is_some_and(blank) {
        at += 1;
    }
    let Some(first) = bytes.get(at) else {
        return match (at_end, offset) {
            (false, _) => Ok(Step::NeedMore),
            (true, 0) => Ok(Step::End),
            (true, _) => Err("the file ends before its array is closed".to_owned()),
        };
    };
    if offset == 0 {
        const NO_ROWS: &str = "the file's top-level JSON value is neither an array of rows nor an \
             object holding one; for one JSON value per line give format ndjson";
        return match first {
            b'[' => Ok(Step::Skip { consumed: at + 1 }),
            b'{' => match member_array(bytes, at + 1) {
                Some(Some(start)) => Ok(Step::Skip { consumed: start }),
                Some(None) => Err(NO_ROWS.to_owned()),
                None if at_end => Err("the file ends inside its top-level object".to_owned()),
                None => Ok(Step::NeedMore),
            },
            _ => Err(NO_ROWS.to_owned()),
        };
    }
    if *first == b']' {
        return Ok(Step::End);
    }
    let mut values = serde_json::Deserializer::from_slice(&bytes[at..]).into_iter::<Value>();
    match values.next() {
        Some(Ok(value)) => {
            let consumed = at + values.byte_offset();
            // A number that ends the window may continue in the next one.
            if consumed == bytes.len() && !at_end {
                return Ok(Step::NeedMore);
            }
            Ok(Step::Row {
                data: as_row(value),
                consumed,
            })
        }
        Some(Err(error)) if error.is_eof() && !at_end => Ok(Step::NeedMore),
        Some(Err(error)) => Err(format!("not valid JSON: {error}")),
        None => Ok(Step::NeedMore),
    }
}

/// Where the rows start in a file whose top-level value is an object wrapping
/// them (`{"value": [...]}`, `{"total": 3, "items": [...]}`): just past the `[`
/// of the object's first member that is an array. `Some(None)` when the object
/// closes without one, `None` when the bytes end first.
fn member_array(bytes: &[u8], mut at: usize) -> Option<Option<usize>> {
    fn string_end(bytes: &[u8], mut at: usize) -> Option<usize> {
        loop {
            match bytes.get(at)? {
                b'\\' => at += 2,
                b'"' => return Some(at + 1),
                _ => at += 1,
            }
        }
    }
    loop {
        while bytes.get(at).is_some_and(|b| b.is_ascii_whitespace() || *b == b',') {
            at += 1;
        }
        match bytes.get(at)? {
            b'}' => return Some(None),
            b'"' => at = string_end(bytes, at + 1)?,
            _ => return Some(None),
        }
        while bytes.get(at).is_some_and(|b| b.is_ascii_whitespace() || *b == b':') {
            at += 1;
        }
        match bytes.get(at)? {
            b'[' => return Some(Some(at + 1)),
            b'"' => at = string_end(bytes, at + 1)?,
            b'{' => {
                let mut depth = 0usize;
                loop {
                    match bytes.get(at)? {
                        b'"' => {
                            at = string_end(bytes, at + 1)?;
                            continue;
                        }
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => depth -= 1,
                        _ => {}
                    }
                    at += 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            _ => {
                while !matches!(bytes.get(at)?, b',' | b'}') {
                    at += 1;
                }
            }
        }
    }
}

fn json_line(bytes: &[u8], at_end: bool, offset: u64) -> Result<Step, String> {
    let (line, consumed) = match bytes.iter().position(|b| *b == b'\n') {
        Some(end) => (&bytes[..end], end + 1),
        None if !at_end => return Ok(Step::NeedMore),
        None if bytes.is_empty() => return Ok(Step::End),
        None => (bytes, bytes.len()),
    };
    let line = if offset == 0 { line.strip_prefix(BOM).unwrap_or(line) } else { line };
    let line = line.trim_ascii();
    if line.is_empty() {
        return Ok(Step::Skip { consumed });
    }
    serde_json::from_slice::<Value>(line)
        .map(|value| Step::Row {
            data: as_row(value),
            consumed,
        })
        .map_err(|error| format!("the line is not valid JSON: {error}"))
}

/// Column names a row object can be keyed by: an empty name becomes
/// `column_<n>` and a repeated one gains `_<k>`.
fn header(record: &csv::ByteRecord) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (index, field) in record.iter().enumerate() {
        let field = if index == 0 { field.strip_prefix(BOM).unwrap_or(field) } else { field };
        let text = String::from_utf8_lossy(field);
        // Catalogue files mark their header line as a comment: `#JCAT<tab>Satcat...`.
        let text = if index == 0 { text.trim_start_matches('#') } else { &text };
        let text = text.trim().to_owned();
        let base = if text.is_empty() { format!("column_{}", index + 1) } else { text };
        let mut name = base.clone();
        let mut repeat = 1;
        while names.contains(&name) {
            repeat += 1;
            name = format!("{base}_{repeat}");
        }
        names.push(name);
    }
    names
}

fn delimited(
    bytes: &[u8],
    at_end: bool,
    _offset: u64,
    delimiter: u8,
    columns: &mut Option<Vec<String>>,
) -> Result<Step, String> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(bytes);
    let mut record = csv::ByteRecord::new();
    let read = reader
        .read_byte_record(&mut record)
        .map_err(|error| format!("not a readable record: {error}"))?;
    let consumed = reader.position().byte() as usize;
    if !read {
        return Ok(if at_end { Step::End } else { Step::NeedMore });
    }
    // A record that ends the window may continue in the next one.
    if consumed >= bytes.len() && !at_end {
        return Ok(Step::NeedMore);
    }
    let Some(names) = columns else {
        *columns = Some(header(&record));
        return Ok(Step::Skip { consumed });
    };
    // A one-field record that opens with `#` is a comment line, not a row.
    if record.len() == 1 && names.len() > 1 && record.get(0).is_some_and(|field| field.starts_with(b"#")) {
        return Ok(Step::Skip { consumed });
    }
    let mut row = Map::new();
    let mut extra = Vec::new();
    for (index, field) in record.iter().enumerate() {
        let value = Value::String(String::from_utf8_lossy(field).trim().to_owned());
        match names.get(index) {
            Some(name) => {
                row.insert(name.clone(), value);
            }
            None => extra.push(value),
        }
    }
    if !extra.is_empty() {
        row.insert("_extra".into(), Value::Array(extra));
    }
    Ok(Step::Row {
        data: Value::Object(row),
        consumed,
    })
}
