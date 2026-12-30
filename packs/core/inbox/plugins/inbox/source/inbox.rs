//! The verbs. A call that needs notices answers first with `data_calls`; the
//! host runs those queries as the calling Agent and calls again with the same
//! arguments and `data_results`, and the second answer carries any `writes`.
//! A filing that opens a new notice takes one more round, to read whether its
//! id is already held, before the insert.
use serde_json::{Map, Value, json};

use crate::{help, time};

const COLLECTION: &str = "Notice";
const CALLER: &str = "$caller.did";
const HOST_FIELDS: &[&str] = &["data_calls", "data_results", "state"];
const STAMPED: &[&str] = &["agent_did", "session_id", "request_id"];
const ASKING_FIELDS: &[&str] = &["question", "questions", "options", "choices", "approval"];
const ASKING_WORDS: &[&str] = &["ask", "gate", "approve", "question"];
const ARGUMENTS: &[&str] = &[
    "verb",
    "key",
    "kind",
    "title",
    "summary",
    "payload",
    "expires_in_minutes",
    "notice_id",
    "status",
    "limit",
    "offset",
    "help",
];
const KINDS: &[&str] = &["finished", "failed", "flag"];
const STATUSES: &[&str] = &["open", "acknowledged", "dismissed", "expired", "all"];
const LIST_FIELDS: &[&str] = &[
    "notice_id",
    "key",
    "kind",
    "title",
    "summary",
    "status",
    "agent_did",
    "session_id",
    "request_id",
    "expires_at",
    "created_at",
    "updated_at",
];
const DEFAULT_EXPIRY_MINUTES: u64 = 10_080;
const MAX_EXPIRY_MINUTES: u64 = 43_200;
const MAX_LIST: u64 = 100;
const MAX_OFFSET: u64 = 100_000;

enum Refusal {
    UseAsk,
    HostField,
    BadInput(String),
    NotFound(String),
    NotYours(String),
    NotOpen { notice_id: String, status: String },
    IdRaced(String),
    IdHeld { key: String, number: u64 },
    DataUnavailable(String),
}

impl Refusal {
    fn into_value(self) -> Value {
        let (code, message) = match self {
            Self::UseAsk => (
                "use_ask",
                r#"the inbox files notices and asks nothing; to ask a person to decide something, call the ask tool instead: ask {"title":"...","question":{"prompt":"...","options":[{"id":"...","label":"..."}]}}"#.to_owned(),
            ),
            Self::HostField => (
                "host_field",
                "agent_did, session_id and request_id are recorded by the host; leave them out"
                    .to_owned(),
            ),
            Self::BadInput(message) => ("bad_input", message),
            Self::NotFound(id) => (
                "not_found",
                format!("no notice {id} on this node; list shows the notice_id of each"),
            ),
            Self::NotYours(id) => (
                "not_yours",
                format!(
                    "notice {id} was filed by another Agent; only the Agent that filed a notice may change it"
                ),
            ),
            Self::NotOpen { notice_id, status } => (
                "not_open",
                format!("notice {notice_id} is {status}, not open; file again to open a new one"),
            ),
            Self::IdRaced(notice_id) => (
                "id_taken",
                format!(
                    "another filing took {notice_id} a moment ago; file again and this notice takes the next number"
                ),
            ),
            Self::IdHeld { key, number } => (
                "id_taken",
                format!(
                    "notice {key}#{number} already exists but does not hold number {number}, so every filing under key {key} would take that id again; dismissing it does not free the id: delete it first (delete works on a notice this Agent filed, and a closed notice is deleted 30 days after it closed) or file under another key"
                ),
            ),
            Self::DataUnavailable(reason) => (
                "data_unavailable",
                format!("the inbox could not read notices: {reason}"),
            ),
        };
        json!({"ok": false, "refusal": {"code": code, "message": message}})
    }
}

type Answer = Result<Value, Refusal>;

fn bad(message: impl Into<String>) -> Refusal {
    Refusal::BadInput(message.into())
}

/// Answers one call made at `now_ms`.
pub fn run(raw: &str, now_ms: u64) -> Value {
    answer(raw, now_ms).unwrap_or_else(Refusal::into_value)
}

fn answer(raw: &str, now_ms: u64) -> Answer {
    let input: Value =
        serde_json::from_str(raw).map_err(|e| bad(format!("the input is not JSON: {e}")))?;
    let Value::Object(input) = input else {
        return Err(bad("the input must be a JSON object"));
    };
    if asks(&input) {
        return Err(Refusal::UseAsk);
    }
    if STAMPED.iter().any(|field| input.contains_key(*field)) {
        return Err(Refusal::HostField);
    }
    if let Some(field) = input
        .keys()
        .find(|key| !ARGUMENTS.contains(&key.as_str()) && !HOST_FIELDS.contains(&key.as_str()))
    {
        return Err(bad(format!(
            "unknown field {field}; see {{\"help\": \"topics\"}}"
        )));
    }
    let call = Call {
        input: &input,
        results: input.get("data_results").filter(|r| !r.is_null()),
        now: time::rfc3339(now_ms),
        now_ms,
    };
    if let Some(topic) = call.text("help")? {
        let text = help::text(&topic).map_err(bad)?;
        return Ok(json!({"ok": true, "help": topic, "text": text}));
    }
    match call.text("verb")?.as_deref().unwrap_or("list") {
        "file" => call.file(),
        "list" => call.list(),
        "get" => call.get(),
        "update" => call.update(),
        "dismiss" => call.dismiss(),
        "delete" => call.delete(),
        _ => Err(bad(
            "verb must be file, list, get, update, dismiss or delete",
        )),
    }
}

/// Whether the call tries to ask a person something: a question-shaped field,
/// or `ask`, `gate` or `approve` given as the verb, the kind or a help topic.
fn asks(input: &Map<String, Value>) -> bool {
    ASKING_FIELDS.iter().any(|field| input.contains_key(*field))
        || ["verb", "kind", "help"].iter().any(|field| {
            input
                .get(*field)
                .and_then(Value::as_str)
                .is_some_and(|word| {
                    ASKING_WORDS.contains(&word.trim().to_ascii_lowercase().as_str())
                })
        })
}

struct Call<'a> {
    input: &'a Map<String, Value>,
    results: Option<&'a Value>,
    now: String,
    now_ms: u64,
}

fn query(id: &str, filter: Value, limit: u64, fields: &[&str]) -> Value {
    ordered(id, filter, json!({"created_at": "DESC"}), limit, fields)
}

fn ordered(id: &str, filter: Value, order: Value, limit: u64, fields: &[&str]) -> Value {
    json!({"id": id, "query": {"collection": COLLECTION, "filter": filter, "order": order, "limit": limit, "fields": fields}})
}

fn data_calls(requests: Vec<Value>) -> Answer {
    Ok(json!({"data_calls": {"requests": requests}}))
}

fn without_doc_id(mut row: Map<String, Value>) -> Map<String, Value> {
    row.remove("_docID");
    row
}

fn doc_id(row: &Map<String, Value>) -> Result<String, Refusal> {
    row.get("_docID")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| Refusal::DataUnavailable("a notice came back without its _docID".into()))
}

// The node may read a stored Int back as a float such as 9.0.
fn whole_number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|n| *n >= 0.0 && n.fract() == 0.0)
            .map(|n| n as u64)
    })
}

impl Call<'_> {
    fn text(&self, field: &str) -> Result<Option<String>, Refusal> {
        match self.input.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(bad(format!("{field} must be text"))),
        }
    }

    fn bounded_text(&self, field: &str, max: usize) -> Result<Option<String>, Refusal> {
        let text = self.text(field)?;
        if text.as_ref().is_some_and(|t| t.chars().count() > max) {
            return Err(bad(format!("{field} is longer than {max} characters")));
        }
        Ok(text)
    }

    fn whole(&self, field: &str, min: u64, max: u64, default: u64) -> Result<u64, Refusal> {
        match self.input.get(field) {
            None | Some(Value::Null) => Ok(default),
            Some(value) => value
                .as_u64()
                .filter(|n| (min..=max).contains(n))
                .ok_or_else(|| {
                    bad(format!(
                        "{field} must be a whole number from {min} to {max}"
                    ))
                }),
        }
    }

    fn kind(&self) -> Result<Option<String>, Refusal> {
        let kind = self.text("kind")?;
        if kind.as_deref().is_some_and(|k| !KINDS.contains(&k)) {
            return Err(bad("kind must be finished, failed or flag"));
        }
        Ok(kind)
    }

    fn title(&self) -> Result<Option<String>, Refusal> {
        let title = self
            .bounded_text("title", 200)?
            .map(|t| t.trim().to_owned());
        if title.as_deref() == Some("") {
            return Err(bad("title may not be empty"));
        }
        Ok(title)
    }

    fn expires_at(&self) -> Result<Option<String>, Refusal> {
        if self
            .input
            .get("expires_in_minutes")
            .is_none_or(Value::is_null)
        {
            return Ok(None);
        }
        self.expiry(0).map(Some)
    }

    fn expiry(&self, default: u64) -> Result<String, Refusal> {
        let minutes = self.whole("expires_in_minutes", 1, MAX_EXPIRY_MINUTES, default)?;
        Ok(time::rfc3339(
            self.now_ms.saturating_add(minutes.saturating_mul(60_000)),
        ))
    }

    fn rows(&self, id: &str) -> Result<Vec<Map<String, Value>>, Refusal> {
        let results = self
            .results
            .ok_or_else(|| Refusal::DataUnavailable(format!("the host answered without {id}")))?;
        let answer = &results[id];
        if let Some(error) = answer.get("error").and_then(Value::as_str) {
            return Err(Refusal::DataUnavailable(error.to_owned()));
        }
        let rows = answer["result"]["rows"]
            .as_array()
            .ok_or_else(|| Refusal::DataUnavailable(format!("the host answered without {id}")))?;
        Ok(rows
            .iter()
            .filter_map(|row| row.as_object().cloned())
            .collect())
    }

    fn notice_id(&self, verb: &str) -> Result<String, Refusal> {
        self.text("notice_id")?
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                bad(format!(
                    "{verb} needs notice_id, as a file or list call returned it"
                ))
            })
    }

    fn file(&self) -> Answer {
        let key = self
            .bounded_text("key", 128)?
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty())
            .ok_or_else(|| bad("file needs key, a short stable name for the subject"))?;
        if key.contains('#') {
            return Err(bad("key may not contain #"));
        }
        let title = self
            .title()?
            .ok_or_else(|| bad("file needs title, one line a person reads first"))?;
        let kind = self.kind()?.unwrap_or_else(|| "flag".to_owned());
        let summary = self.bounded_text("summary", 4000)?.unwrap_or_default();
        let payload = self.bounded_text("payload", 16_000)?.unwrap_or_default();
        let expires_at = self.expiry(DEFAULT_EXPIRY_MINUTES)?;
        let Some(_) = self.results else {
            // The key's highest stored number, whoever filed it and whatever
            // its status: one row, read by number rather than by time, so
            // the node's clock plays no part in numbering.
            return data_calls(vec![
                ordered(
                    "highest",
                    json!({"key": {"_eq": key}, "number": {"_geq": 1}}),
                    json!({"number": "DESC"}),
                    1,
                    &["number"],
                ),
                query(
                    "open",
                    json!({"key": {"_eq": key}, "status": {"_eq": "open"}, "agent_did": {"_eq": CALLER}}),
                    1,
                    &["_docID", "notice_id", "created_at"],
                ),
            ]);
        };
        let content = json!({
            "kind": kind,
            "title": title,
            "summary": summary,
            "payload": payload,
            "expires_at": expires_at,
            "updated_at": self.now,
        });
        if self.results.is_some_and(|r| r.get("taken").is_some()) {
            return self.create(key, content);
        }
        let highest = self.rows("highest")?;
        if let Some(row) = self.rows("open")?.into_iter().next() {
            let doc_id = doc_id(&row)?;
            let mut notice = without_doc_id(row);
            let notice_id = notice
                .get("notice_id")
                .cloned()
                .unwrap_or_else(|| Value::String(String::new()));
            notice.insert("key".into(), json!(key));
            notice.extend(content.as_object().cloned().unwrap_or_default());
            notice.insert("status".into(), json!("open"));
            return Ok(json!({
                "ok": true,
                "filed": "updated",
                "notice_id": notice_id,
                "notice": notice,
                "writes": [{"op": "update", "collection": COLLECTION, "doc_id": doc_id, "fields": content}],
            }));
        }
        let next = highest
            .iter()
            .filter_map(|row| whole_number(row.get("number")?))
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        // A notice written without its number (seeded, or from an earlier
        // build) can hold the next id; read it before the insert would fail.
        Ok(json!({"data_calls": {
            "requests": [query(
                "taken",
                json!({"notice_id": {"_eq": format!("{key}#{next}")}}),
                1,
                &["notice_id", "number"],
            )],
            "state": {"number": next},
        }}))
    }

    /// The last round of a filing that opens a new notice: `state` carries the
    /// number the first round chose, and `taken` whatever already holds its id.
    fn create(&self, key: String, content: Value) -> Answer {
        let next = self
            .input
            .get("state")
            .and_then(|state| whole_number(state.get("number")?))
            .filter(|n| *n >= 1)
            .ok_or_else(|| {
                Refusal::DataUnavailable("the host answered without the chosen number".into())
            })?;
        let notice_id = format!("{key}#{next}");
        if let Some(row) = self.rows("taken")?.into_iter().next() {
            let counted = row
                .get("number")
                .and_then(whole_number)
                .is_some_and(|n| n >= next);
            return Err(if counted {
                Refusal::IdRaced(notice_id)
            } else {
                Refusal::IdHeld { key, number: next }
            });
        }
        let mut fields = Map::new();
        fields.insert("notice_id".into(), json!(notice_id));
        fields.insert("number".into(), json!(next));
        fields.insert("key".into(), json!(key));
        fields.extend(content.as_object().cloned().unwrap_or_default());
        fields.remove("updated_at");
        fields.insert("status".into(), json!("open"));
        fields.insert("created_at".into(), json!(self.now));
        fields.insert("updated_at".into(), json!(self.now));
        Ok(json!({
            "ok": true,
            "filed": "created",
            "notice_id": notice_id,
            "notice": fields,
            "writes": [{"op": "insert", "collection": COLLECTION, "on_conflict": "fail", "fields": fields}],
        }))
    }

    fn list(&self) -> Answer {
        let status = self.text("status")?.unwrap_or_else(|| "open".to_owned());
        if !STATUSES.contains(&status.as_str()) {
            return Err(bad(
                "status must be open, acknowledged, dismissed, expired or all",
            ));
        }
        let limit = self.whole("limit", 1, MAX_LIST, 20)?;
        let offset = self.whole("offset", 0, MAX_OFFSET, 0)?;
        let Some(_) = self.results else {
            let filter = if status == "all" {
                json!({})
            } else {
                json!({"status": {"_eq": status}})
            };
            let mut request = query("list", filter, limit + 1, LIST_FIELDS);
            request["query"]["offset"] = json!(offset);
            return data_calls(vec![request]);
        };
        let rows = self.rows("list")?;
        let more = rows.len() as u64 > limit;
        let notices: Vec<Value> = rows
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .map(|row| Value::Object(without_doc_id(row)))
            .collect();
        let mut out = json!({"ok": true, "notices": notices});
        if more {
            out["next_offset"] = json!(offset + limit);
        }
        Ok(out)
    }

    fn get(&self) -> Answer {
        let notice_id = self.notice_id("get")?;
        let Some(_) = self.results else {
            let mut fields = LIST_FIELDS.to_vec();
            fields.push("payload");
            return data_calls(vec![query(
                "one",
                json!({"notice_id": {"_eq": notice_id}}),
                1,
                &fields,
            )]);
        };
        let row = self
            .rows("one")?
            .into_iter()
            .next()
            .ok_or(Refusal::NotFound(notice_id))?;
        Ok(json!({"ok": true, "notice": without_doc_id(row)}))
    }

    /// The notice this Agent filed under `notice_id`: the first round reads it
    /// with and without the caller's DID, so the second can tell a notice of
    /// another Agent from one that does not exist.
    fn own_notice(&self, notice_id: &str) -> Result<Option<Map<String, Value>>, Refusal> {
        if self.results.is_none() {
            return Ok(None);
        }
        if self.rows("one")?.is_empty() {
            return Err(Refusal::NotFound(notice_id.to_owned()));
        }
        self.rows("mine")?
            .into_iter()
            .next()
            .map(Some)
            .ok_or_else(|| Refusal::NotYours(notice_id.to_owned()))
    }

    fn lookup(notice_id: &str) -> Answer {
        let mut fields = vec!["_docID"];
        fields.extend_from_slice(LIST_FIELDS);
        data_calls(vec![
            query(
                "one",
                json!({"notice_id": {"_eq": notice_id}}),
                1,
                &["notice_id"],
            ),
            query(
                "mine",
                json!({"notice_id": {"_eq": notice_id}, "agent_did": {"_eq": CALLER}}),
                1,
                &fields,
            ),
        ])
    }

    fn update(&self) -> Answer {
        let notice_id = self.notice_id("update")?;
        let mut changes = Map::new();
        if let Some(kind) = self.kind()? {
            changes.insert("kind".into(), json!(kind));
        }
        if let Some(title) = self.title()? {
            changes.insert("title".into(), json!(title));
        }
        if let Some(summary) = self.bounded_text("summary", 4000)? {
            changes.insert("summary".into(), json!(summary));
        }
        if let Some(payload) = self.bounded_text("payload", 16_000)? {
            changes.insert("payload".into(), json!(payload));
        }
        if let Some(expires_at) = self.expires_at()? {
            changes.insert("expires_at".into(), json!(expires_at));
        }
        if changes.is_empty() {
            return Err(bad(
                "update needs at least one of kind, title, summary, payload or expires_in_minutes",
            ));
        }
        let Some(row) = self.own_notice(&notice_id)? else {
            return Self::lookup(&notice_id);
        };
        let status = row.get("status").and_then(Value::as_str).unwrap_or("");
        if status != "open" {
            return Err(Refusal::NotOpen {
                notice_id,
                status: status.to_owned(),
            });
        }
        changes.insert("updated_at".into(), json!(self.now));
        let doc_id = doc_id(&row)?;
        let mut notice = without_doc_id(row);
        notice.extend(changes.clone());
        Ok(json!({
            "ok": true,
            "notice": notice,
            "writes": [{"op": "update", "collection": COLLECTION, "doc_id": doc_id, "fields": changes}],
        }))
    }

    fn dismiss(&self) -> Answer {
        let notice_id = self.notice_id("dismiss")?;
        let Some(row) = self.own_notice(&notice_id)? else {
            return Self::lookup(&notice_id);
        };
        if row.get("status").and_then(Value::as_str) != Some("open") {
            return Ok(json!({"ok": true, "dismissed": false, "notice": without_doc_id(row)}));
        }
        let doc_id = doc_id(&row)?;
        let changes = json!({"status": "dismissed", "updated_at": self.now});
        let mut notice = without_doc_id(row);
        notice.extend(changes.as_object().cloned().unwrap_or_default());
        Ok(json!({
            "ok": true,
            "dismissed": true,
            "notice": notice,
            "writes": [{"op": "update", "collection": COLLECTION, "doc_id": doc_id, "fields": changes}],
        }))
    }

    fn delete(&self) -> Answer {
        let notice_id = self.notice_id("delete")?;
        let Some(row) = self.own_notice(&notice_id)? else {
            return Self::lookup(&notice_id);
        };
        let doc_id = doc_id(&row)?;
        Ok(json!({
            "ok": true,
            "deleted": notice_id,
            "writes": [{"op": "delete", "collection": COLLECTION, "doc_id": doc_id, "fields": {}}],
        }))
    }
}
