//! The Anthropic provider (`POST /v1/messages`).
//!
//! Anthropic is treated as a first-class provider, **not** as OpenAI-in-disguise.
//! SqueezeAT forwards the client's Messages-API body verbatim (`request.raw`),
//! preserving Anthropic-specific concepts (`system`, `max_tokens`, `tools`,
//! `tool_choice`, `stream`, …), and sets Anthropic's required auth headers:
//!
//! ```text
//! x-api-key: <ANTHROPIC_API_KEY>
//! anthropic-version: 2023-06-01
//! content-type: application/json
//! ```
//!
//! Anthropic's streaming uses a distinct event format (`message_start`,
//! `content_block_delta`, `message_delta`, …). We forward those SSE bytes
//! unchanged so streaming semantics are preserved end-to-end.

use crate::{map_reqwest_error, trim_trailing_slash};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use squeezeat_core::{
    LlmRequest, LlmResponse, Provider, ProviderError, ProviderKind, StreamResponse, Usage,
};

/// Talks to Anthropic's Messages API.
pub struct AnthropicProvider {
    client: reqwest::Client,
    api_key: String,
    base_url: String,
    version: String,
}

impl AnthropicProvider {
    pub fn new(
        api_key: impl Into<String>,
        base_url: impl Into<String>,
        version: impl Into<String>,
        client: reqwest::Client,
    ) -> Self {
        AnthropicProvider {
            client,
            api_key: api_key.into(),
            base_url: trim_trailing_slash(base_url.into()),
            version: version.into(),
        }
    }

    fn endpoint(&self) -> String {
        format!("{}/v1/messages", self.base_url)
    }

    fn request_builder(&self, url: String) -> reqwest::RequestBuilder {
        self.client
            .post(url)
            // Anthropic uses `x-api-key`, not bearer auth.
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", &self.version)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }

    async fn chat(&self, request: LlmRequest) -> Result<LlmResponse, ProviderError> {
        let resp = self
            .request_builder(self.endpoint())
            .json(&request.raw)
            .send()
            .await
            .map_err(|e| map_reqwest_error(&e))?;

        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| map_reqwest_error(&e))?;
        let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            json!({
                "type": "error",
                "error": {
                    "type": "upstream_error",
                    "message": "non-JSON response from upstream provider"
                }
            })
        });

        let usage = if (200..300).contains(&status) {
            Usage::from_anthropic(&body)
        } else {
            None
        };

        Ok(LlmResponse {
            provider: ProviderKind::Anthropic,
            model: request.model,
            status,
            raw: body,
            usage,
        })
    }

    async fn chat_stream(&self, request: LlmRequest) -> Result<StreamResponse, ProviderError> {
        let resp = self
            .request_builder(self.endpoint())
            .json(&request.raw)
            .send()
            .await
            .map_err(|e| map_reqwest_error(&e))?;

        let status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("text/event-stream")
            .to_string();

        // Forward Anthropic's event stream verbatim; do not buffer or reshape.
        let stream = resp
            .bytes_stream()
            .map(|chunk| chunk.map_err(|e| map_reqwest_error(&e)));

        Ok(StreamResponse {
            status,
            content_type,
            stream: Box::pin(stream),
        })
    }
}
