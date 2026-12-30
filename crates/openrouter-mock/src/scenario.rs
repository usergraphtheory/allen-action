//! Scenario files: the script a [`crate::MockServer`] replays.
//!
//! A scenario is an ordered list of turns. Each chat completion request the
//! server receives consumes the next turn and is answered with that turn's
//! text, tool calls, usage and (optionally) an error. Scenarios are written in
//! YAML or JSON:
//!
//! ```yaml
//! description: Read the README, then answer.
//! turns:
//!   - tool_calls:
//!       - name: read
//!         arguments: { path: README.md }
//!   - expect:
//!       last_message_contains: ["# Demo"]
//!     text: The README is a one-line demo.
//!     usage: { prompt_tokens: 900, completion_tokens: 12, cost: 0.0031 }
//! ```

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use thiserror::Error;
use yaml_rust2::{Yaml, YamlLoader};

/// Default provider name reported by the mock when a scenario names none.
pub const DEFAULT_PROVIDER: &str = "Mock";

/// Errors from loading or validating a scenario.
#[derive(Debug, Error)]
pub enum ScenarioError {
    /// The scenario file could not be read.
    #[error("cannot read scenario {path}: {source}")]
    Io {
        /// Path that failed to open.
        path: String,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The text is not valid YAML or JSON.
    #[error("scenario is not valid YAML or JSON: {0}")]
    Syntax(String),
    /// The document parsed, but does not match the scenario schema.
    #[error("scenario does not match the expected shape: {0}")]
    Shape(String),
    /// The scenario is well formed but cannot be replayed.
    #[error("invalid scenario: {0}")]
    Invalid(String),
}

/// What the server does with requests that arrive after the last turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WhenExhausted {
    /// Answer with HTTP 400 so the caller fails fast. The default.
    #[default]
    Error,
    /// Replay the last turn again for every further request.
    RepeatLast,
}

/// A complete script for one mock server.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    /// Free-text note about what the scenario exercises.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Model slug echoed in responses. Defaults to the model each request asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Upstream provider reported in responses. Defaults to [`DEFAULT_PROVIDER`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Behaviour once every turn has been served.
    #[serde(default)]
    pub when_exhausted: WhenExhausted,
    /// The turns, replayed in order.
    pub turns: Vec<Turn>,
}

/// One scripted model response.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    /// Assistant text for this turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Tool calls the assistant makes in this turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallSpec>,
    /// Finish reason. Defaults to `tool_calls` when the turn calls tools, else `stop`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    /// Token usage and cost to report. Estimated from the text sizes when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageSpec>,
    /// Overrides the scenario-level provider for this turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Overrides the scenario-level model for this turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Answer with an error instead of a completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorSpec>,
    /// Assertions about the request that consumes this turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expect>,
    /// Milliseconds to wait before the first byte of the response.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub delay_ms: u64,
    /// Milliseconds to wait between streamed chunks.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub chunk_delay_ms: u64,
    /// Characters per streamed text or argument chunk (default 24).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_chars: Option<usize>,
    /// Close a streamed response before `[DONE]`, as a dropped connection would.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncate_stream: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(value: &bool) -> bool {
    !*value
}

/// One tool call inside a [`Turn`].
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallSpec {
    /// Call identifier. Generated as `call_<turn>_<index>` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Tool name, for example `read` or `bash`.
    pub name: String,
    /// Arguments object passed to the tool.
    #[serde(default = "empty_object")]
    pub arguments: Value,
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

/// Usage block reported in the final chunk of a response.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UsageSpec {
    /// Prompt tokens, including cached ones, as OpenRouter reports them.
    #[serde(default)]
    pub prompt_tokens: u64,
    /// Completion tokens.
    #[serde(default)]
    pub completion_tokens: u64,
    /// Prompt tokens served from cache.
    #[serde(default)]
    pub cached_tokens: u64,
    /// Billed cost in US dollars.
    #[serde(default)]
    pub cost: f64,
}

/// An error response for a [`Turn`].
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorSpec {
    /// HTTP status of the response, or the error code of a mid-stream error.
    pub status: u16,
    /// Error message.
    pub message: String,
    /// Value of the `Retry-After` header, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
    /// Send HTTP 200, stream the turn's text, then fail with an error chunk.
    #[serde(default, skip_serializing_if = "is_false")]
    pub mid_stream: bool,
}

/// Assertions checked against the request that consumes a [`Turn`].
///
/// A failed expectation is answered with HTTP 400 and recorded, so the caller
/// stops and the test that drives it can report why.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// The request must ask for exactly this model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Role of the last message, for example `user` or `tool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_role: Option<String>,
    /// Substrings that must all appear in the last message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub last_message_contains: Vec<String>,
    /// Substrings that must each appear in at least one message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub any_message_contains: Vec<String>,
    /// Substrings that must not appear in any message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub no_message_contains: Vec<String>,
    /// Substrings that must all appear in the system message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub system_contains: Vec<String>,
    /// Tool names the request must declare.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools_include: Vec<String>,
    /// Tool names the request must not declare.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools_exclude: Vec<String>,
    /// Object that the request body must contain. Nested objects match by
    /// subset; every other value must be equal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
    /// Top-level request fields that must be absent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body_absent: Vec<String>,
}

impl Scenario {
    /// Parses a scenario from YAML or JSON text and validates it.
    ///
    /// # Errors
    ///
    /// Returns [`ScenarioError`] when the text is not valid YAML or JSON, does
    /// not match the schema, or describes a scenario that cannot be replayed.
    pub fn parse(text: &str) -> Result<Self, ScenarioError> {
        let value = parse_document(text)?;
        let scenario: Self =
            serde_json::from_value(value).map_err(|e| ScenarioError::Shape(e.to_string()))?;
        scenario.validate()?;
        Ok(scenario)
    }

    /// Reads and parses a scenario file.
    ///
    /// # Errors
    ///
    /// Returns [`ScenarioError`] when the file cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, ScenarioError> {
        let text = std::fs::read_to_string(path).map_err(|source| ScenarioError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Self::parse(&text)
    }

    /// Checks that every turn can be replayed.
    ///
    /// # Errors
    ///
    /// Returns [`ScenarioError::Invalid`] naming the first turn at fault.
    pub fn validate(&self) -> Result<(), ScenarioError> {
        if self.turns.is_empty() {
            return Err(ScenarioError::Invalid(
                "a scenario needs at least one turn".to_owned(),
            ));
        }
        for (index, turn) in self.turns.iter().enumerate() {
            let label = index + 1;
            let has_text = turn.text.as_deref().is_some_and(|t| !t.is_empty());
            if turn.error.is_none() && !has_text && turn.tool_calls.is_empty() {
                return Err(ScenarioError::Invalid(format!(
                    "turn {label} has no text, tool_calls or error"
                )));
            }
            for call in &turn.tool_calls {
                if call.name.trim().is_empty() {
                    return Err(ScenarioError::Invalid(format!(
                        "turn {label} has a tool call with an empty name"
                    )));
                }
                if !call.arguments.is_object() {
                    return Err(ScenarioError::Invalid(format!(
                        "turn {label}: arguments of tool call `{}` must be an object",
                        call.name
                    )));
                }
            }
            if let Some(error) = &turn.error
                && !(400..=599).contains(&error.status)
            {
                return Err(ScenarioError::Invalid(format!(
                    "turn {label}: error status {} is not a 4xx or 5xx code",
                    error.status
                )));
            }
            if turn.chunk_chars == Some(0) {
                return Err(ScenarioError::Invalid(format!(
                    "turn {label}: chunk_chars must be at least 1"
                )));
            }
            if let Some(usage) = &turn.usage {
                if !usage.cost.is_finite() || usage.cost < 0.0 {
                    return Err(ScenarioError::Invalid(format!(
                        "turn {label}: usage.cost must be a non-negative number"
                    )));
                }
                if usage.cached_tokens > usage.prompt_tokens {
                    return Err(ScenarioError::Invalid(format!(
                        "turn {label}: usage.cached_tokens exceeds usage.prompt_tokens"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Parses YAML (a superset of JSON for our purposes) into a JSON value.
fn parse_document(text: &str) -> Result<Value, ScenarioError> {
    let docs = YamlLoader::load_from_str(text).map_err(|e| ScenarioError::Syntax(e.to_string()))?;
    let mut docs = docs.into_iter();
    let Some(doc) = docs.next() else {
        return Err(ScenarioError::Syntax("the document is empty".to_owned()));
    };
    if docs.next().is_some() {
        return Err(ScenarioError::Syntax(
            "expected one YAML document, found several".to_owned(),
        ));
    }
    yaml_to_json(doc)
}

fn yaml_to_json(node: Yaml) -> Result<Value, ScenarioError> {
    Ok(match node {
        Yaml::Null => Value::Null,
        Yaml::Boolean(b) => Value::Bool(b),
        Yaml::Integer(i) => Value::from(i),
        Yaml::Real(raw) => {
            let parsed: f64 = raw
                .parse()
                .map_err(|_| ScenarioError::Syntax(format!("invalid number `{raw}`")))?;
            serde_json::Number::from_f64(parsed)
                .map(Value::Number)
                .ok_or_else(|| ScenarioError::Syntax(format!("number `{raw}` is not finite")))?
        }
        Yaml::String(s) => Value::String(s),
        Yaml::Array(items) => Value::Array(
            items
                .into_iter()
                .map(yaml_to_json)
                .collect::<Result<_, _>>()?,
        ),
        Yaml::Hash(entries) => {
            let mut map = serde_json::Map::with_capacity(entries.len());
            for (key, value) in entries {
                let key = match key {
                    Yaml::String(s) => s,
                    Yaml::Integer(i) => i.to_string(),
                    Yaml::Boolean(b) => b.to_string(),
                    other => {
                        return Err(ScenarioError::Syntax(format!(
                            "unsupported mapping key: {other:?}"
                        )));
                    }
                };
                if map.insert(key.clone(), yaml_to_json(value)?).is_some() {
                    return Err(ScenarioError::Syntax(format!("duplicate key `{key}`")));
                }
            }
            Value::Object(map)
        }
        Yaml::Alias(_) => {
            return Err(ScenarioError::Syntax(
                "YAML aliases are not supported".to_owned(),
            ));
        }
        Yaml::BadValue => {
            return Err(ScenarioError::Syntax("unreadable YAML value".to_owned()));
        }
    })
}

/// Returns `true` when `expected` is contained in `actual`.
///
/// Objects match when every expected key is present with a matching value;
/// all other values, arrays included, must be equal.
#[must_use]
pub fn json_contains(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected.iter().all(|(key, want)| {
            actual
                .get(key)
                .is_some_and(|have| json_contains(have, want))
        }),
        (Value::Number(a), Value::Number(b)) => match (a.as_f64(), b.as_f64()) {
            (Some(a), Some(b)) => (a - b).abs() < f64::EPSILON,
            _ => a == b,
        },
        _ => actual == expected,
    }
}

/// Collects the text of one chat message, whether its `content` is a string
/// or an array of content parts.
#[must_use]
pub fn message_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

impl Expect {
    /// Checks a chat completion request body and returns every failed assertion.
    #[must_use]
    pub fn check(&self, body: &Value) -> Vec<String> {
        let mut failures = Vec::new();
        let empty = Vec::new();
        let messages = body
            .get("messages")
            .and_then(Value::as_array)
            .unwrap_or(&empty);

        if let Some(model) = &self.model {
            let actual = body.get("model").and_then(Value::as_str).unwrap_or("");
            if actual != model {
                failures.push(format!("expected model `{model}`, got `{actual}`"));
            }
        }
        if let Some(role) = &self.last_message_role {
            let actual = messages
                .last()
                .and_then(|m| m.get("role"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if actual != role {
                failures.push(format!(
                    "expected the last message to have role `{role}`, got `{actual}`"
                ));
            }
        }
        let last_text = messages.last().map(message_text).unwrap_or_default();
        for needle in &self.last_message_contains {
            if !last_text.contains(needle.as_str()) {
                failures.push(format!("the last message does not contain {needle:?}"));
            }
        }
        let all_text: Vec<String> = messages.iter().map(message_text).collect();
        for needle in &self.any_message_contains {
            if !all_text.iter().any(|text| text.contains(needle.as_str())) {
                failures.push(format!("no message contains {needle:?}"));
            }
        }
        for needle in &self.no_message_contains {
            if all_text.iter().any(|text| text.contains(needle.as_str())) {
                failures.push(format!("a message contains {needle:?}"));
            }
        }
        if !self.system_contains.is_empty() {
            let system_text: String = messages
                .iter()
                .filter(|m| m.get("role").and_then(Value::as_str) == Some("system"))
                .map(message_text)
                .collect::<Vec<_>>()
                .join("\n");
            for needle in &self.system_contains {
                if !system_text.contains(needle.as_str()) {
                    failures.push(format!("the system message does not contain {needle:?}"));
                }
            }
        }
        let tool_names: Vec<&str> = body
            .get("tools")
            .and_then(Value::as_array)
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(|tool| tool.pointer("/function/name").and_then(Value::as_str))
                    .collect()
            })
            .unwrap_or_default();
        for name in &self.tools_include {
            if !tool_names.contains(&name.as_str()) {
                failures.push(format!(
                    "the request does not declare tool `{name}` (declared: {tool_names:?})"
                ));
            }
        }
        for name in &self.tools_exclude {
            if tool_names.contains(&name.as_str()) {
                failures.push(format!("the request declares tool `{name}`"));
            }
        }
        if let Some(expected) = &self.body
            && !json_contains(body, expected)
        {
            failures.push(format!("the request body does not contain {expected}"));
        }
        for field in &self.body_absent {
            if body.get(field).is_some() {
                failures.push(format!("the request body has the field `{field}`"));
            }
        }
        failures
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_yaml_with_block_text_and_flow_arguments() {
        let scenario = Scenario::parse(
            r"
description: Read then answer
provider: Anthropic
turns:
  - tool_calls:
      - name: read
        arguments: { path: README.md, limit: 20 }
  - text: |
      Line one.
      Line two.
    usage: { prompt_tokens: 100, completion_tokens: 8, cached_tokens: 40, cost: 0.0012 }
",
        )
        .unwrap();
        assert_eq!(scenario.provider.as_deref(), Some("Anthropic"));
        assert_eq!(scenario.turns.len(), 2);
        assert_eq!(
            scenario.turns[0].tool_calls[0].arguments,
            json!({ "path": "README.md", "limit": 20 })
        );
        assert_eq!(
            scenario.turns[1].text.as_deref(),
            Some("Line one.\nLine two.\n")
        );
        let usage = scenario.turns[1].usage.unwrap();
        assert_eq!(usage.cached_tokens, 40);
        assert!((usage.cost - 0.0012).abs() < 1e-12);
    }

    #[test]
    fn parses_json_and_defaults_tool_arguments_to_an_empty_object() {
        let scenario =
            Scenario::parse(r#"{"turns":[{"tool_calls":[{"name":"ls"}]},{"text":"done"}]}"#)
                .unwrap();
        assert_eq!(scenario.turns[0].tool_calls[0].arguments, json!({}));
        assert_eq!(scenario.when_exhausted, WhenExhausted::Error);
    }

    #[test]
    fn rejects_unknown_fields_empty_turns_and_bad_values() {
        assert!(matches!(
            Scenario::parse("turns: [{ text: hi, tpyo: 1 }]"),
            Err(ScenarioError::Shape(_))
        ));
        assert!(matches!(
            Scenario::parse("turns: []"),
            Err(ScenarioError::Invalid(_))
        ));
        assert!(matches!(
            Scenario::parse("turns: [{ delay_ms: 5 }]"),
            Err(ScenarioError::Invalid(_))
        ));
        assert!(matches!(
            Scenario::parse("turns: [{ error: { status: 200, message: ok } }]"),
            Err(ScenarioError::Invalid(_))
        ));
        assert!(matches!(
            Scenario::parse("turns: [{ tool_calls: [{ name: read, arguments: [1] }] }]"),
            Err(ScenarioError::Invalid(_))
        ));
        assert!(matches!(
            Scenario::parse("turns: [{ text: hi, usage: { prompt_tokens: 1, cached_tokens: 2 } }]"),
            Err(ScenarioError::Invalid(_))
        ));
        assert!(matches!(
            Scenario::parse("turns: [ {"),
            Err(ScenarioError::Syntax(_))
        ));
        assert!(matches!(
            Scenario::parse("a: 1\n---\nb: 2\n"),
            Err(ScenarioError::Syntax(_))
        ));
        assert!(matches!(
            Scenario::parse("turns: [{ text: a }]\nturns: [{ text: b }]\n"),
            Err(ScenarioError::Syntax(_))
        ));
    }

    #[test]
    fn json_contains_matches_objects_by_subset_and_arrays_by_equality() {
        let actual = json!({
            "model": "m",
            "provider": { "order": ["a", "b"], "allow_fallbacks": false, "zdr": true },
            "max_tokens": 4096
        });
        assert!(json_contains(
            &actual,
            &json!({ "provider": { "zdr": true } })
        ));
        assert!(json_contains(
            &actual,
            &json!({ "provider": { "order": ["a", "b"] } })
        ));
        assert!(!json_contains(
            &actual,
            &json!({ "provider": { "order": ["a"] } })
        ));
        assert!(!json_contains(
            &actual,
            &json!({ "provider": { "sort": "price" } })
        ));
        assert!(json_contains(&actual, &json!({ "max_tokens": 4096.0 })));
    }

    #[test]
    fn expect_reports_each_failed_assertion() {
        let body = json!({
            "model": "anthropic/claude-sonnet-5.5",
            "messages": [
                { "role": "system", "content": "You are Allen. Available tools: read." },
                { "role": "user", "content": "Summarise the README" },
                { "role": "assistant", "content": "", "tool_calls": [] },
                { "role": "tool", "tool_call_id": "c1", "content": "# Demo\nhello" }
            ],
            "tools": [{ "type": "function", "function": { "name": "read" } }],
            "stream": true
        });
        let passing = Expect {
            model: Some("anthropic/claude-sonnet-5.5".to_owned()),
            last_message_role: Some("tool".to_owned()),
            last_message_contains: vec!["# Demo".to_owned()],
            any_message_contains: vec!["Summarise".to_owned()],
            no_message_contains: vec!["sk-or-".to_owned()],
            system_contains: vec!["Available tools".to_owned()],
            tools_include: vec!["read".to_owned()],
            tools_exclude: vec!["bash".to_owned()],
            body: Some(json!({ "stream": true })),
            body_absent: vec!["provider".to_owned()],
        };
        assert!(passing.check(&body).is_empty());

        let failing = Expect {
            model: Some("other".to_owned()),
            last_message_role: Some("user".to_owned()),
            last_message_contains: vec!["absent".to_owned()],
            any_message_contains: vec!["nowhere".to_owned()],
            no_message_contains: vec!["hello".to_owned()],
            system_contains: vec!["bash".to_owned()],
            tools_include: vec!["bash".to_owned()],
            tools_exclude: vec!["read".to_owned()],
            body: Some(json!({ "stream": false })),
            body_absent: vec!["stream".to_owned()],
        };
        assert_eq!(failing.check(&body).len(), 10);
    }

    #[test]
    fn message_text_reads_string_and_part_array_content() {
        assert_eq!(message_text(&json!({ "content": "plain" })), "plain");
        assert_eq!(
            message_text(&json!({ "content": [
                { "type": "text", "text": "a" },
                { "type": "image_url", "image_url": {} },
                { "type": "text", "text": "b" }
            ] })),
            "a\nb"
        );
        assert_eq!(message_text(&json!({ "content": null })), "");
    }
}
