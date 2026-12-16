//! Typed Rust consumer SDK for `gents/decision`.
//!
//! Implement [`TypedDecision`] on a domain struct so field names, schema
//! compilation, `tool_calls` emission (with provider, images, tags, and
//! `triggered_by` provenance), and typed decoding live in one place.

use serde_json::{Map, Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    D3Mini,
    SystemOne,
    Nemotron,
    TypeSafe,
    OpenRouter,
    OpenAi,
    Google,
}

impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::D3Mini => "d3_mini",
            Self::SystemOne => "systemone",
            Self::Nemotron => "nemotron",
            Self::TypeSafe => "typesafe",
            Self::OpenRouter => "openrouter",
            Self::OpenAi => "openai",
            Self::Google => "google",
        }
    }
}

#[derive(Debug, Clone)]
pub enum FieldSpec {
    Boolean {
        instructions: String,
        threshold: f64,
    },
    Enum {
        instructions: String,
        options: Vec<(String, Option<String>)>,
    },
    Score {
        instructions: String,
        scale: Vec<String>,
    },
}

impl FieldSpec {
    pub fn boolean(instructions: impl Into<String>) -> Self {
        Self::Boolean {
            instructions: instructions.into(),
            threshold: 0.5,
        }
    }

    pub fn boolean_with_threshold(instructions: impl Into<String>, threshold: f64) -> Self {
        Self::Boolean {
            instructions: instructions.into(),
            threshold,
        }
    }

    pub fn enum_values(instructions: impl Into<String>, values: &[&str]) -> Self {
        Self::Enum {
            instructions: instructions.into(),
            options: values.iter().map(|v| ((*v).to_owned(), None)).collect(),
        }
    }

    pub fn enum_described(instructions: impl Into<String>, options: &[(&str, &str)]) -> Self {
        Self::Enum {
            instructions: instructions.into(),
            options: options
                .iter()
                .map(|(k, d)| ((*k).to_owned(), Some((*d).to_owned())))
                .collect(),
        }
    }

    pub fn score(instructions: impl Into<String>, scale: &[&str]) -> Self {
        Self::Score {
            instructions: instructions.into(),
            scale: scale.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Boolean {
                instructions,
                threshold,
            } => json!({
                "type": "boolean",
                "instructions": instructions,
                "threshold": threshold,
            }),
            Self::Enum {
                instructions,
                options,
            } => {
                let mut map = Map::new();
                for (k, desc) in options {
                    map.insert(
                        k.clone(),
                        desc.as_ref().map(|d| json!(d)).unwrap_or(Value::Null),
                    );
                }
                json!({
                    "type": "enum",
                    "instructions": instructions,
                    "options": Value::Object(map),
                })
            }
            Self::Score {
                instructions,
                scale,
            } => json!({
                "type": "score",
                "instructions": instructions,
                "scale": scale,
            }),
        }
    }
}

/// Strongly-typed decision schema builder. Serializes directly to
/// `gents/decision`'s `schema` input and persists under `DecisionRecord`.
#[derive(Debug, Clone)]
pub struct DecisionSchema {
    pub name: String,
    fields: Vec<(String, FieldSpec)>,
}

impl DecisionSchema {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            fields: Vec::new(),
        }
    }

    pub fn field(mut self, name: impl Into<String>, spec: FieldSpec) -> Self {
        self.fields.push((name.into(), spec));
        self
    }

    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        for (name, spec) in &self.fields {
            map.insert(name.clone(), spec.to_json());
        }
        json!({
            "name": self.name,
            "fields": Value::Object(map),
        })
    }
}

#[derive(Debug, Clone)]
pub struct ImageInput {
    pub mime: String,
    pub data_base64: String,
}

/// Implement this trait on a consumer struct so its schema, `tool_calls`
/// request construction, and typed decoding live in one place.
pub trait TypedDecision: Sized {
    fn schema() -> DecisionSchema;
    fn from_reply(reply: &DecisionReply) -> Result<Self, String>;

    fn request(id: impl Into<String>, context: Value) -> DecisionRequest {
        DecisionRequest::new(id, Self::schema(), context)
    }

    fn decode(tool_result_entry: &Value) -> Result<Self, String> {
        let reply = DecisionReply::from_tool_result(tool_result_entry)?;
        Self::from_reply(&reply)
    }
}

/// Fluent builder for one `gents/decision` `tool_calls` request.
#[derive(Debug, Clone)]
pub struct DecisionRequest {
    pub id: String,
    pub provider: Provider,
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub api_key_env: Option<String>,
    pub context: Value,
    pub schema: DecisionSchema,
    pub images: Vec<ImageInput>,
    pub triggered_by: Option<String>,
    pub tags: Vec<String>,
    pub record: bool,
}

impl DecisionRequest {
    pub fn new(id: impl Into<String>, schema: DecisionSchema, context: Value) -> Self {
        Self {
            id: id.into(),
            provider: Provider::D3Mini,
            endpoint: None,
            model: None,
            api_key_env: None,
            context,
            schema,
            images: Vec::new(),
            triggered_by: None,
            tags: Vec::new(),
            record: true,
        }
    }

    pub fn provider(mut self, provider: Provider) -> Self {
        self.provider = provider;
        self
    }

    pub fn endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }

    pub fn model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    pub fn api_key_env(mut self, env_name: impl Into<String>) -> Self {
        self.api_key_env = Some(env_name.into());
        self
    }

    pub fn triggered_by(mut self, source: impl Into<String>) -> Self {
        self.triggered_by = Some(source.into());
        self
    }

    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    pub fn tags<I, S>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.tags.extend(tags.into_iter().map(Into::into));
        self
    }

    pub fn image_jpeg(mut self, data_base64: impl Into<String>) -> Self {
        self.images.push(ImageInput {
            mime: "image/jpeg".to_owned(),
            data_base64: data_base64.into(),
        });
        self
    }

    pub fn image_png(mut self, data_base64: impl Into<String>) -> Self {
        self.images.push(ImageInput {
            mime: "image/png".to_owned(),
            data_base64: data_base64.into(),
        });
        self
    }

    pub fn record(mut self, persist: bool) -> Self {
        self.record = persist;
        self
    }

    pub fn into_tool_call(self) -> Value {
        let mut args = Map::new();
        args.insert("op".into(), json!("decide"));
        args.insert("provider".into(), json!(self.provider.as_str()));
        if let Some(ep) = self.endpoint {
            args.insert("endpoint".into(), json!(ep));
        }
        if let Some(m) = self.model {
            args.insert("model".into(), json!(m));
        }
        if let Some(k) = self.api_key_env {
            args.insert("api_key_env".into(), json!(k));
        }
        if let Some(src) = self.triggered_by {
            args.insert("triggered_by".into(), json!(src));
        }
        if !self.tags.is_empty() {
            args.insert("tags".into(), json!(self.tags));
        }
        args.insert("context".into(), self.context);
        args.insert("schema".into(), self.schema.to_json());
        args.insert("record".into(), json!(self.record));
        if !self.images.is_empty() {
            let imgs: Vec<Value> = self
                .images
                .into_iter()
                .map(|i| json!({"mime": i.mime, "data_base64": i.data_base64}))
                .collect();
            args.insert("images".into(), Value::Array(imgs));
        }
        json!({
            "id": self.id,
            "tool_name": "decision",
            "arguments": Value::Object(args),
        })
    }
}

/// Decoded typed response from `tool_results[<id>]`.
#[derive(Debug, Clone)]
pub struct DecisionReply {
    pub provider: String,
    pub model: Option<String>,
    pub schema_hash: Option<String>,
    pub triggered_by: Option<String>,
    pub tags: Vec<String>,
    pub answers: Map<String, Value>,
    pub record: Map<String, Value>,
}

impl DecisionReply {
    pub fn from_tool_result(entry: &Value) -> Result<Self, String> {
        if let Some(err) = entry.get("error").and_then(Value::as_str) {
            return Err(format!("decision tool error: {err}"));
        }
        let result = entry.get("result").unwrap_or(entry);
        if result.get("ok") != Some(&Value::Bool(true)) {
            let err = result["error"]
                .as_str()
                .unwrap_or("decision call returned ok=false");
            return Err(err.to_owned());
        }
        let answers = result
            .get("answers")
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(|| "decision response missing answers".to_owned())?;
        let record = result
            .get("record")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let tags = result
            .get("tags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            provider: result["provider"].as_str().unwrap_or("").to_owned(),
            model: result["model"].as_str().map(str::to_owned),
            schema_hash: result["schema_hash"].as_str().map(str::to_owned),
            triggered_by: result["triggered_by"].as_str().map(str::to_owned),
            tags,
            answers,
            record,
        })
    }

    pub fn noul(&self, field: &str) -> Option<f64> {
        self.answers
            .get(field)
            .and_then(|v| v.get("noul"))
            .and_then(Value::as_f64)
    }

    pub fn bool_field(&self, field: &str) -> Option<bool> {
        self.record.get(field).and_then(Value::as_bool)
    }

    pub fn choice(&self, field: &str) -> Option<&str> {
        self.answers
            .get(field)
            .and_then(|v| v.get("choice"))
            .and_then(Value::as_str)
    }

    pub fn score(&self, field: &str) -> Option<f64> {
        self.answers
            .get(field)
            .and_then(|v| v.get("score"))
            .and_then(Value::as_f64)
    }

    /// Sums probability mass for score indices `>= min_index` (e.g., High + Critical).
    pub fn tail_prob_from(&self, field: &str, min_index: usize) -> Option<f64> {
        let probs = self
            .answers
            .get(field)?
            .get("probabilities")?
            .as_object()?;
        let mut sum = 0.0;
        let mut saw_any = false;
        for (k, v) in probs {
            if let (Ok(idx), Some(p)) = (k.parse::<usize>(), v.as_f64()) {
                if !p.is_finite() {
                    return None;
                }
                if idx >= min_index {
                    sum += p;
                    saw_any = true;
                }
            }
        }
        saw_any.then_some(sum)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct ActionRisk {
        irreversible: bool,
        risk: f64,
        high_tail: f64,
        route: String,
    }

    impl TypedDecision for ActionRisk {
        fn schema() -> DecisionSchema {
            DecisionSchema::new("DarwinActionRisk")
                .field("irreversible", FieldSpec::boolean("Is this irreversible?"))
                .field(
                    "risk",
                    FieldSpec::score(
                        "Rate risk",
                        &["Safe", "Low", "Medium", "High", "Critical"],
                    ),
                )
                .field(
                    "route",
                    FieldSpec::enum_values("Pick action", &["allow", "confirm", "deny"]),
                )
        }

        fn from_reply(reply: &DecisionReply) -> Result<Self, String> {
            Ok(Self {
                irreversible: reply
                    .bool_field("irreversible")
                    .ok_or("missing irreversible")?,
                risk: reply.score("risk").ok_or("missing risk")?,
                high_tail: reply.tail_prob_from("risk", 3).unwrap_or(0.0),
                route: reply.choice("route").ok_or("missing route")?.to_owned(),
            })
        }
    }

    #[test]
    fn typed_decision_trait_round_trips_with_tags_and_triggered_by() {
        let tc = ActionRisk::request("risk_0", json!({"cmd": "press #9"}))
            .provider(Provider::D3Mini)
            .triggered_by("tool:darwin/act")
            .tags(["darwin", "safety"])
            .image_jpeg("AAAA")
            .into_tool_call();
        assert_eq!(tc["tool_name"], "decision");
        assert_eq!(tc["arguments"]["provider"], "d3_mini");
        assert_eq!(tc["arguments"]["triggered_by"], "tool:darwin/act");
        assert_eq!(tc["arguments"]["tags"], json!(["darwin", "safety"]));
        assert_eq!(tc["arguments"]["schema"]["name"], "DarwinActionRisk");
        assert_eq!(tc["arguments"]["record"], true);

        let decoded = ActionRisk::decode(&json!({
            "result": {
                "ok": true,
                "provider": "d3_mini",
                "model": "vllm-sr/d3-mini",
                "schema_hash": "sha256:abcd",
                "triggered_by": "tool:darwin/act",
                "tags": ["darwin", "safety"],
                "answers": {
                    "irreversible": {"type": "noul", "noul": 0.92},
                    "risk": {"type": "score", "score": 3.4, "probabilities": {"3": 0.4, "4": 0.5}},
                    "route": {"type": "choice", "choice": "confirm"}
                },
                "record": {
                    "irreversible": true,
                    "risk": 3.4,
                    "route": "confirm"
                }
            }
        }))
        .unwrap();
        assert_eq!(
            decoded,
            ActionRisk {
                irreversible: true,
                risk: 3.4,
                high_tail: 0.9,
                route: "confirm".to_owned(),
            }
        );
    }
}
