//! The provider-neutral request representation and the parsers that build it
//! from provider-native JSON.

use crate::{ProviderError, ProviderKind};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// A single chat message, flattened to plain text for analysis purposes.
///
/// The flattened `content` is used for token estimation and cache keys only.
/// The verbatim request that is forwarded upstream lives in
/// [`LlmRequest::raw`], so no structural fidelity is lost on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: String,
}

/// A tool/function definition exposed to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// JSON schema describing the tool's input.
    pub schema: Value,
}

/// SqueezeAT's internal, provider-neutral request.
#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub provider: ProviderKind,
    pub model: String,
    pub messages: Vec<Message>,
    /// System / developer instructions (Anthropic keeps these separate from
    /// `messages`; for OpenAI they are folded in as a `system` role message).
    pub system: Option<String>,
    pub tools: Vec<Tool>,
    pub temperature: Option<f64>,
    pub max_tokens: Option<u32>,
    pub stream: bool,
    /// The verbatim, provider-native request body as received from the client.
    /// This is what gets forwarded upstream in `safe` optimization mode.
    pub raw: Value,
}

impl LlmRequest {
    /// Parse an OpenAI `POST /v1/chat/completions` body into the neutral form.
    pub fn from_openai_json(body: Value) -> Result<Self, ProviderError> {
        let model = body
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(|| ProviderError::BadRequest("missing required field 'model'".into()))?
            .to_string();

        let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
        let temperature = body.get("temperature").and_then(Value::as_f64);
        let max_tokens = body
            .get("max_tokens")
            .and_then(Value::as_u64)
            .map(|v| v as u32);

        let mut messages = Vec::new();
        let mut system = None;
        if let Some(arr) = body.get("messages").and_then(Value::as_array) {
            for m in arr {
                let role = m
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("user")
                    .to_string();
                let content = flatten_content(m.get("content"));
                if role == "system" && system.is_none() {
                    system = Some(content.clone());
                }
                messages.push(Message { role, content });
            }
        }

        let mut tools = Vec::new();
        if let Some(arr) = body.get("tools").and_then(Value::as_array) {
            for t in arr {
                // OpenAI wraps tools as { "type": "function", "function": { ... } }.
                let f = t.get("function").unwrap_or(t);
                let name = f
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let description = f
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let schema = f.get("parameters").cloned().unwrap_or_else(|| json!({}));
                tools.push(Tool {
                    name,
                    description,
                    schema,
                });
            }
        }

        Ok(LlmRequest {
            provider: ProviderKind::OpenAI,
            model,
            messages,
            system,
            tools,
            temperature,
            max_tokens,
            stream,
            raw: body,
        })
    }

    /// Parse an Anthropic `POST /v1/messages` body into the neutral form.
    ///
    /// Anthropic-specific concepts are preserved: `system` is kept separate
    /// from `messages`, and `max_tokens` is a required field.
    pub fn from_anthropic_json(body: Value) -> Result<Self, ProviderError> {
        let model = body
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(|| ProviderError::BadRequest("missing required field 'model'".into()))?
            .to_string();

        let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
        let temperature = body.get("temperature").and_then(Value::as_f64);
        let max_tokens = body
            .get("max_tokens")
            .and_then(Value::as_u64)
            .map(|v| v as u32);

        let system = match body.get("system") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(v @ Value::Array(_)) => Some(flatten_content(Some(v))),
            _ => None,
        };

        let mut messages = Vec::new();
        if let Some(arr) = body.get("messages").and_then(Value::as_array) {
            for m in arr {
                let role = m
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("user")
                    .to_string();
                let content = flatten_content(m.get("content"));
                messages.push(Message { role, content });
            }
        }

        let mut tools = Vec::new();
        if let Some(arr) = body.get("tools").and_then(Value::as_array) {
            for t in arr {
                let name = t
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let description = t
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                // Anthropic calls the schema `input_schema`.
                let schema = t.get("input_schema").cloned().unwrap_or_else(|| json!({}));
                tools.push(Tool {
                    name,
                    description,
                    schema,
                });
            }
        }

        Ok(LlmRequest {
            provider: ProviderKind::Anthropic,
            model,
            messages,
            system,
            tools,
            temperature,
            max_tokens,
            stream,
            raw: body,
        })
    }

    /// True if the conversation contains tool *results* (role == "tool", or an
    /// Anthropic `tool_result` block). Such requests depend on external, mutable
    /// state and must not be cached blindly.
    pub fn has_tool_traffic(&self) -> bool {
        if self.messages.iter().any(|m| m.role == "tool") {
            return true;
        }
        // Anthropic encodes tool results inside user-message content blocks.
        self.raw
            .get("messages")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter().any(|m| {
                    m.get("content")
                        .and_then(Value::as_array)
                        .map(|blocks| {
                            blocks.iter().any(|b| {
                                matches!(
                                    b.get("type").and_then(Value::as_str),
                                    Some("tool_result") | Some("tool_use")
                                )
                            })
                        })
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false)
    }
}

/// Flatten a message `content` field (string, or array of content blocks) into
/// a single plain-text string for estimation/cache purposes.
pub fn flatten_content(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => {
            let mut parts = Vec::with_capacity(arr.len());
            for el in arr {
                if let Some(t) = el.get("text").and_then(Value::as_str) {
                    parts.push(t.to_string());
                } else if let Some(s) = el.as_str() {
                    parts.push(s.to_string());
                } else {
                    // Non-text blocks (images, tool calls, …) still contribute
                    // to the token estimate; serialize them compactly.
                    parts.push(el.to_string());
                }
            }
            parts.join("\n")
        }
        Some(other) => other.to_string(),
        None => String::new(),
    }
}
