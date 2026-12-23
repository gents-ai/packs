//! Reads one structured file (a JSON array, NDJSON, CSV or TSV) from the folder
//! the caller bound, in two operations.
//!
//! `profile` reads every row and works out the dataset's structure: a typed
//! column per field, the key, the DefraDB type, and the pack that declares
//! that type with a plugin to write into it. It records the result as the
//! dataset's `IngestDataset` row.
//!
//! `read` returns the next batch of rows as those typed columns, from the byte
//! offset the previous call's cursor names, for the dataset's writer plugin to
//! insert. Rows carry their position in the file, so a batch read twice is the
//! same batch.
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

use serde_json::{json, Value};

mod pack;
mod rows;
mod shape;

use rows::{Format, Step};
use shape::{Field, Shape};

const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
/// A writer's output carries at most 100 writes.
const MAX_ROWS: u64 = 100;
/// One batch travels through the caller to the writer; it stays small.
const MAX_BATCH_BYTES: usize = 1024 * 1024;
const WINDOW_BYTES: u64 = 8 * 1024 * 1024;
const MAX_WINDOW_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ID_CHARS: usize = 64;
const HEADER: &str = "dataset";

fn failed(error: impl Into<String>) -> Value {
    json!({"status": "failed", "error": error.into()})
}

fn valid_dataset_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id.len() <= MAX_ID_CHARS
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-.:".contains(c))
}

/// `2026-10-29T17:39:08Z` for now (civil-from-days, proleptic Gregorian).
fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// The file's rows, one at a time, read through a window that moves along it.
struct Reader {
    file: File,
    named: String,
    size: u64,
    format: Format,
    /// Where `buffer` starts in the file.
    offset: u64,
    buffer: Vec<u8>,
    used: usize,
    window: u64,
    columns: Option<Vec<String>>,
    seq: u64,
}

impl Reader {
    /// Opens the file the call names: `path` itself, or `file` inside the folder `path` names.
    fn open(input: &Value) -> Result<Self, String> {
        let path = input
            .get("path")
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
            .ok_or("give path, the file to read; ingest_fetch returns it as file.path")?;
        let folder = input.get("path_original").and_then(Value::as_str).unwrap_or(path);
        let (path, named) = match input.get("file").filter(|file| !file.is_null()) {
            None => (path.to_owned(), folder.to_owned()),
            Some(file) => match file.as_str() {
                Some(file)
                    if !file.starts_with('/')
                        && file.split('/').all(|part| !part.is_empty() && part != "." && part != "..") =>
                {
                    (format!("{path}/{file}"), format!("{folder}/{file}"))
                }
                _ => return Err("file must be a relative name inside the folder path names".to_owned()),
            },
        };
        let format = Format::choose(input.get("format").and_then(Value::as_str), &named)?;
        let file = File::open(&path).map_err(|error| format!("{named} could not be opened: {error}"))?;
        let size = match file.metadata() {
            Ok(meta) if meta.is_file() => meta.len(),
            Ok(_) => return Err(format!("{named} is a folder; name the file inside it with file")),
            Err(error) => return Err(format!("{named} could not be read: {error}")),
        };
        Ok(Self {
            file,
            named,
            size,
            format,
            offset: 0,
            buffer: Vec::new(),
            used: 0,
            window: WINDOW_BYTES,
            columns: None,
            seq: 0,
        })
    }

    fn position(&self) -> u64 {
        self.offset + self.used as u64
    }

    fn text_typed(&self) -> bool {
        matches!(self.format, Format::Csv | Format::Tsv)
    }

    fn resume(&mut self, cursor: &Value) -> Result<(), String> {
        const STALE: &str = "cursor must be the next.cursor of the previous read of this file";
        let offset = cursor.get("offset").and_then(Value::as_u64).ok_or(STALE)?;
        let seq = cursor.get("seq").and_then(Value::as_u64).ok_or(STALE)?;
        if cursor.get("size").and_then(Value::as_u64) != Some(self.size) {
            return Err(format!(
                "{} is now {} bytes, not the size this cursor was made for; profile it again under \
                 a new dataset_id",
                self.named, self.size
            ));
        }
        if offset > self.size {
            return Err(STALE.to_owned());
        }
        self.columns = match cursor.get("columns") {
            None | Some(Value::Null) => None,
            Some(Value::Array(names)) => Some(
                names
                    .iter()
                    .map(|name| name.as_str().map(str::to_owned).ok_or(STALE))
                    .collect::<Result<_, _>>()?,
            ),
            Some(_) => return Err(STALE.to_owned()),
        };
        self.offset = offset;
        self.seq = seq;
        Ok(())
    }

    fn cursor(&self) -> Value {
        json!({"offset": self.position(), "seq": self.seq, "size": self.size, "columns": self.columns})
    }

    fn refill(&mut self) -> Result<(), String> {
        let at = self.position();
        let mut bytes = Vec::new();
        self.file
            .seek(SeekFrom::Start(at))
            .and_then(|_| (&mut self.file).take(self.window).read_to_end(&mut bytes))
            .map_err(|error| format!("{} could not be read: {error}", self.named))?;
        self.offset = at;
        self.buffer = bytes;
        self.used = 0;
        Ok(())
    }

    /// The next row, or `None` at the end of the file.
    fn next(&mut self) -> Result<Option<Value>, String> {
        loop {
            let at_end = self.offset + self.buffer.len() as u64 >= self.size;
            let step = rows::next(
                self.format,
                &self.buffer[self.used..],
                at_end,
                self.position(),
                &mut self.columns,
            )
            .map_err(|why| format!("{}, row {}: {why}", self.named, self.seq))?;
            match step {
                Step::Row { data, consumed } => {
                    self.used += consumed;
                    self.seq += 1;
                    return Ok(Some(data));
                }
                Step::Skip { consumed } => self.used += consumed,
                Step::End => return Ok(None),
                Step::NeedMore => {
                    if self.used == 0 && !self.buffer.is_empty() {
                        if self.window >= MAX_WINDOW_BYTES {
                            return Err(format!(
                                "{}, row {}: the row does not end within {MAX_WINDOW_BYTES} bytes",
                                self.named, self.seq
                            ));
                        }
                        self.window = MAX_WINDOW_BYTES;
                    }
                    self.refill()?;
                }
            }
        }
    }
}

fn dataset_id(input: &Value) -> Result<&str, String> {
    let id = input
        .get("dataset_id")
        .and_then(Value::as_str)
        .ok_or("give dataset_id, the name of the dataset")?;
    if valid_dataset_id(id) {
        Ok(id)
    } else {
        Err(format!(
            "dataset_id must be 1 to {MAX_ID_CHARS} characters of a-z, 0-9, _ - . : and start with \
             a letter or digit"
        ))
    }
}

fn profile(input: &Value) -> Result<Value, String> {
    let dataset_id = dataset_id(input)?;
    let collection = match input.get("collection").filter(|name| !name.is_null()) {
        None => pack::collection_for(dataset_id),
        Some(name) => name.as_str().unwrap_or_default().to_owned(),
    };
    if !pack::valid_collection(&collection) {
        return Err(format!(
            "collection {collection:?} is not a collection name; give collection as letters and \
             digits starting with a capital, such as StarlinkGp"
        ));
    }
    let mut reader = Reader::open(input)?;
    let max_depth = match input.get("max_depth") {
        None | Some(Value::Null) => shape::DEFAULT_DEPTH,
        Some(given) => match given.as_u64() {
            Some(depth) if (1..=shape::MAX_DEPTH as u64).contains(&depth) => depth as usize,
            _ => return Err(format!("max_depth must be a whole number from 1 to {}", shape::MAX_DEPTH)),
        },
    };
    let mut shape = Shape::new(reader.text_typed(), max_depth);
    while let Some(row) = reader.next()? {
        shape.note(&row);
    }
    if shape.rows == 0 {
        return Err(format!("{} holds no rows", reader.named));
    }
    let key = shape.key(input.get("key").and_then(Value::as_str))?;
    let fields = shape.fields();
    let sdl = shape::sdl(&collection, &fields, key.as_deref());
    let names = pack::names(dataset_id, &collection);
    let writer = pack::writer_coordinate(&names);
    let header = json!({
        "dataset_id": dataset_id,
        "collection": collection,
        "format": reader.format.name(),
        "rows": shape.rows,
        "bytes": reader.size,
        "file_sha256": input.get("file_sha256").cloned().unwrap_or(Value::Null),
        "key": key,
        "fields": shape.table(),
        "sdl": sdl,
        "writer": writer,
        "profiled_at": input.get("at").and_then(Value::as_str).map_or_else(now_iso, str::to_owned),
    });
    Ok(json!({
        "status": "ok",
        "dataset": header,
        "pack": {"name": names.pack, "files": pack::files(&names, dataset_id, &sdl)},
        "next": format!(
            "write pack.files into a folder, run `gents config pack build` there and install the \
             .pack it writes with --grant-authority; then repeat: ingest_rows read, pass its rows \
             to {writer}, until done"
        ),
        "writes": [{"op": "insert", "collection": "IngestDataset", "on_conflict": "ignore", "fields": header}],
    }))
}

/// The dataset's columns: the field table the caller passed, or the one on its
/// `IngestDataset` row, which the first round asks the host for.
fn schema(input: &Value, dataset_id: &str) -> Result<Result<Vec<Field>, Value>, String> {
    if let Some(table) = input.get("schema").filter(|schema| !schema.is_null()) {
        return shape::fields_of(table).map(Ok);
    }
    if let Some(results) = input.get("data_results") {
        let answer = results.get(HEADER).ok_or("the host returned no answer for the dataset's row")?;
        if let Some(error) = answer.get("error") {
            return Err(format!("the dataset's row could not be read: {error}"));
        }
        let row = answer
            .pointer("/result/rows/0")
            .ok_or_else(|| format!("no dataset {dataset_id} is profiled; run ingest_rows profile first"))?;
        return shape::fields_of(&row["fields"]).map(Ok);
    }
    if input.get("data_calls") != Some(&Value::Bool(true)) {
        return Err(
            "the host offers no data access to look the dataset up; pass schema, the fields array \
             the profile returned"
                .to_owned(),
        );
    }
    Ok(Err(json!({"data_calls": {"requests": [{
        "id": HEADER,
        "query": {
            "collection": "IngestDataset",
            "filter": {"dataset_id": {"_eq": dataset_id}},
            "limit": 1,
            "fields": ["dataset_id", "fields"],
        },
    }]}})))
}

fn read(input: &Value) -> Result<Value, String> {
    let dataset_id = dataset_id(input)?;
    let limit = match input.get("limit") {
        None | Some(Value::Null) => MAX_ROWS,
        Some(given) => match given.as_u64() {
            Some(limit) if (1..=MAX_ROWS).contains(&limit) => limit,
            _ => return Err(format!("limit must be a whole number from 1 to {MAX_ROWS}")),
        },
    };
    let mut reader = Reader::open(input)?;
    if let Some(cursor) = input.get("cursor").filter(|cursor| !cursor.is_null()) {
        reader.resume(cursor)?;
    }
    let fields = match schema(input, dataset_id)? {
        Ok(fields) => fields,
        Err(ask) => return Ok(ask),
    };
    let by_source: HashMap<&str, &Field> = fields.iter().map(|field| (field.source.as_str(), field)).collect();
    let text_typed = reader.text_typed();

    let mut batch = Vec::new();
    let mut batch_bytes = 0usize;
    let mut done = false;
    while (batch.len() as u64) < limit {
        let before = (reader.position(), reader.seq);
        let Some(row) = reader.next()? else {
            done = true;
            break;
        };
        let seq = reader.seq - 1;
        let mut typed = shape::typed(&row, &by_source, text_typed)
            .map_err(|why| format!("{}, row {seq}: {why}", reader.named))?;
        typed.insert(shape::SEQ.into(), json!(seq));
        let typed = Value::Object(typed);
        let encoded = typed.to_string().len();
        if encoded > MAX_BATCH_BYTES {
            return Err(format!(
                "{}, row {seq} is {encoded} bytes, more than one batch carries ({MAX_BATCH_BYTES})",
                reader.named
            ));
        }
        if batch_bytes + encoded > MAX_BATCH_BYTES {
            // The row waits for the next call: step back to where it starts.
            reader.offset = before.0;
            reader.buffer.clear();
            reader.used = 0;
            reader.seq = before.1;
            break;
        }
        batch_bytes += encoded;
        batch.push(typed);
    }
    let mut output = json!({
        "status": "ok",
        "dataset_id": dataset_id,
        "rows_read": batch.len(),
        "rows_total": reader.seq,
        "done": done,
        "rows": batch,
    });
    if !done {
        output["next"] = json!({"cursor": reader.cursor()});
    }
    Ok(output)
}

pub fn run(input: &Value) -> Value {
    let done = match input.get("op").and_then(Value::as_str) {
        Some("profile") => profile(input),
        Some("read") => read(input),
        _ => Err("op must be profile, to work out a file's structure, or read, to take its next rows".to_owned()),
    };
    done.unwrap_or_else(failed)
}

fn main() -> std::io::Result<()> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let input = if bytes.len() > MAX_INPUT_BYTES {
        Value::Null
    } else {
        serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null)
    };
    std::io::stdout().write_all(run(&input).to_string().as_bytes())
}

#[cfg(test)]
mod tests;
