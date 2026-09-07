//! The OpenAI provider (`POST /v1/chat/completions`).
//!
//! SqueezeAT forwards the client's request body **verbatim** (`request.raw`),
//! so every OpenAI parameter the client sends is preserved. Because the base
//! URL is configurable, this same provider also serves any OpenAI-compatible
//! endpoint.

use crate::{map_reqwest_error, trim_trailing_slash};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::{json, Value};
use squeezeat_core::{
    LlmRequest, LlmResponse, Provider, ProviderError, ProviderKind, StreamResponse, Usage,
};

/// Talks to OpenAI's Chat Completions API (or an OpenAI-compatible endpoint).
pub struct OpenAIProvider {
    client: reqwest::Client,
    api_key: String,
    base_url: String,
}

impl OpenAIProvider {
    pub fn new(
        api_key: impl Into<String>,
        base_url: impl Into<String>,
        client: reqwest::Client,
    ) -> Self {
        OpenAIProvider {
            client,
            api_key: api_key.into(),
            base_url: trim_trailing_slash(base_url.into()),
        }
    }

    fn endpoint(&self) -> String {
        format!("{}/v1/chat/completions", self.base_url)
    }
}

#[async_trait]
impl Provider for OpenAIProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAI
    }

    async fn chat(&self, request: LlmRequest) -> Result<LlmResponse, ProviderError> {
        let resp = self
            .client
            .post(self.endpoint())
            .bearer_auth(&self.api_key)
            .json(&request.raw)
            .send()
            .await
            .map_err(|e| map_reqwest_error(&e))?;

        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| map_reqwest_error(&e))?;
        let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            json!({
                "error": {
                    "type": "upstream_error",
                    "message": "non-JSON response from upstream provider"
                }
            })
        });

        // Prefer the provider's actual usage; only trust it on success.
        let usage = if (200..300).contains(&status) {
            Usage::from_openai(&body)
        } else {
            None
        };

        Ok(LlmResponse {
            provider: ProviderKind::OpenAI,
            model: request.model,
            status,
            raw: body,
            usage,
        })
    }

    async fn chat_stream(&self, request: LlmRequest) -> Result<StreamResponse, ProviderError> {
        let resp = self
            .client
            .post(self.endpoint())
            .bearer_auth(&self.api_key)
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

        // Forward the SSE byte stream as-is; do not buffer.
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
