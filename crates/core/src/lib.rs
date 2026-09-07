//! `squeezeat-core` — the provider-neutral vocabulary shared by every SqueezeAT
//! crate.
//!
//! The gateway parses provider-native JSON (OpenAI or Anthropic) into the
//! [`LlmRequest`] representation defined here. That neutral form is used for
//! *analysis only* — token estimation, cache keys and telemetry — while the
//! original request body ([`LlmRequest::raw`]) is what actually gets forwarded
//! upstream. This keeps SqueezeAT a faithful, transparent proxy: an Anthropic
//! request is never silently rewritten into an OpenAI request (or vice-versa).
//!
//! # Security
//! Nothing in this crate stores, logs or serializes API keys. The [`redact`]
//! module provides a small defense-in-depth helper for scrubbing secret values
//! out of strings before they are ever logged.

pub mod provider;
pub mod redact;
pub mod request;
pub mod response;

pub use provider::{ByteStream, Provider, ProviderError, StreamResponse};
pub use redact::Redactor;
pub use request::{Message, Tool, flatten_content, LlmRequest};
pub use response::{LlmResponse, Usage};

use serde::{Deserialize, Serialize};
use std::fmt;

/// The set of upstream providers SqueezeAT can talk to today.
///
/// The proxy is deliberately *not* hard-coupled to OpenAI or Anthropic; adding
/// Google, OpenRouter, Mistral, local models or any OpenAI-compatible endpoint
/// only requires a new [`Provider`] implementation and a new variant here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    OpenAI,
    Anthropic,
}

impl ProviderKind {
    /// Stable machine-readable identifier (used in cache keys and telemetry).
    pub fn as_str(&self) -> &'static str {
        match self {
            ProviderKind::OpenAI => "openai",
            ProviderKind::Anthropic => "anthropic",
        }
    }

    /// Human-friendly label used in the CLI and reports.
    pub fn display_name(&self) -> &'static str {
        match self {
            ProviderKind::OpenAI => "OpenAI",
            ProviderKind::Anthropic => "Anthropic",
        }
    }

    /// Parse a provider identifier, case-insensitively.
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "openai" => Some(ProviderKind::OpenAI),
            "anthropic" => Some(ProviderKind::Anthropic),
            _ => None,
        }
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
