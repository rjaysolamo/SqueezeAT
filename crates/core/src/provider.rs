//! The [`Provider`] abstraction plus the error type shared by all providers.

use crate::{LlmRequest, LlmResponse, ProviderKind};
use async_trait::async_trait;
use bytes::Bytes;
use std::error::Error;
use std::fmt;
use std::pin::Pin;

/// A boxed byte stream used to forward provider responses without buffering.
///
/// Errors mid-stream are surfaced as [`ProviderError`] so the gateway can log
/// (redacted) and terminate the stream gracefully.
pub type ByteStream =
    Pin<Box<dyn futures_core::Stream<Item = Result<Bytes, ProviderError>> + Send>>;

/// A streaming provider response. The gateway forwards [`StreamResponse::stream`]
/// straight to the client while a side-channel accumulates token/usage
/// information for telemetry.
pub struct StreamResponse {
    /// HTTP status returned by the upstream provider.
    pub status: u16,
    /// Upstream `Content-Type` (`text/event-stream` for SSE, or
    /// `application/json` when the provider returned an error body).
    pub content_type: String,
    /// The raw upstream byte stream.
    pub stream: ByteStream,
}

/// Provider abstraction. Every upstream LLM is reachable through this trait so
/// the gateway, optimizer and benchmark harness stay provider-agnostic.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Which provider this implementation talks to.
    fn kind(&self) -> ProviderKind;

    /// Perform a non-streaming chat/completion request.
    ///
    /// Any HTTP response (including 4xx/5xx) is returned as [`LlmResponse`] with
    /// the upstream status and body preserved, so SqueezeAT can transparently
    /// forward provider errors. Only transport-level failures (timeouts, DNS,
    /// connection resets) produce a [`ProviderError`].
    async fn chat(&self, request: LlmRequest) -> Result<LlmResponse, ProviderError>;

    /// Perform a streaming request, returning a [`StreamResponse`] that is
    /// forwarded to the client chunk-by-chunk.
    async fn chat_stream(&self, request: LlmRequest) -> Result<StreamResponse, ProviderError>;
}

/// A transport / gateway error mapped onto an HTTP status code.
///
/// Messages are always constructed by SqueezeAT itself from generic text — they
/// never echo request bodies, URLs or API keys, so they are safe to log and to
/// return to clients.
#[derive(Debug, Clone)]
pub enum ProviderError {
    /// 400 — the client request was malformed.
    BadRequest(String),
    /// 401 — no/invalid credentials (e.g. the relevant env var is unset).
    Unauthorized(String),
    /// 403 — the provider refused the request.
    Forbidden(String),
    /// 404 — unknown route/model.
    NotFound(String),
    /// 408 — the upstream request timed out.
    Timeout,
    /// 429 — rate limited.
    RateLimited(String),
    /// 500 — internal SqueezeAT error.
    Internal(String),
    /// 502 — the upstream returned something unusable / could not be reached.
    BadGateway(String),
    /// 503 — provider temporarily unavailable.
    Unavailable(String),
}

impl ProviderError {
    /// The HTTP status code this error maps to.
    pub fn status_code(&self) -> u16 {
        match self {
            ProviderError::BadRequest(_) => 400,
            ProviderError::Unauthorized(_) => 401,
            ProviderError::Forbidden(_) => 403,
            ProviderError::NotFound(_) => 404,
            ProviderError::Timeout => 408,
            ProviderError::RateLimited(_) => 429,
            ProviderError::Internal(_) => 500,
            ProviderError::BadGateway(_) => 502,
            ProviderError::Unavailable(_) => 503,
        }
    }

    /// A short machine-readable error type, roughly compatible with the OpenAI
    /// / Anthropic error `type` field.
    pub fn error_type(&self) -> &'static str {
        match self {
            ProviderError::BadRequest(_) => "invalid_request_error",
            ProviderError::Unauthorized(_) => "authentication_error",
            ProviderError::Forbidden(_) => "permission_error",
            ProviderError::NotFound(_) => "not_found_error",
            ProviderError::Timeout => "timeout_error",
            ProviderError::RateLimited(_) => "rate_limit_error",
            ProviderError::Internal(_) => "internal_error",
            ProviderError::BadGateway(_) => "upstream_error",
            ProviderError::Unavailable(_) => "service_unavailable_error",
        }
    }

    /// The human-readable message.
    pub fn message(&self) -> String {
        match self {
            ProviderError::BadRequest(m)
            | ProviderError::Unauthorized(m)
            | ProviderError::Forbidden(m)
            | ProviderError::NotFound(m)
            | ProviderError::RateLimited(m)
            | ProviderError::Internal(m)
            | ProviderError::BadGateway(m)
            | ProviderError::Unavailable(m) => m.clone(),
            ProviderError::Timeout => "upstream request timed out".to_string(),
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message(), self.status_code())
    }
}

impl Error for ProviderError {}
