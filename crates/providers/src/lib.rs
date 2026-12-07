//! `squeezeat-providers` — concrete [`Provider`] implementations plus the
//! configuration and registry the gateway uses to reach them.
//!
//! Two providers ship in v0.1:
//! * [`openai::OpenAIProvider`] — OpenAI `/v1/chat/completions` (and any
//!   OpenAI-compatible endpoint via `OPENAI_BASE_URL`).
//! * [`anthropic::AnthropicProvider`] — Anthropic Messages API `/v1/messages`.
//!
//! # Key handling
//! API keys are read from the environment ([`ProviderConfig::from_env`]) and are
//! used *only* to authenticate the outbound request to the provider. They are
//! never logged, persisted, or returned through the proxy. [`ProviderConfig::secret_values`]
//! exists solely to seed the log redactor with values to scrub — it is never
//! itself logged.

pub mod anthropic;
pub mod openai;

use anthropic::AnthropicProvider;
use openai::OpenAIProvider;
use squeezeat_core::{Provider, ProviderError, ProviderKind};
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com";
const DEFAULT_ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
const DEFAULT_ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_TIMEOUT_SECS: u64 = 120;

/// Configuration for the outbound providers.
#[derive(Clone)]
pub struct ProviderConfig {
    pub openai_api_key: Option<String>,
    pub anthropic_api_key: Option<String>,
    pub openai_base_url: String,
    pub anthropic_base_url: String,
    pub anthropic_version: String,
    pub timeout: Duration,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        ProviderConfig {
            openai_api_key: None,
            anthropic_api_key: None,
            openai_base_url: DEFAULT_OPENAI_BASE_URL.to_string(),
            anthropic_base_url: DEFAULT_ANTHROPIC_BASE_URL.to_string(),
            anthropic_version: DEFAULT_ANTHROPIC_VERSION.to_string(),
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        }
    }
}

impl ProviderConfig {
    /// Read configuration from the environment.
    ///
    /// * `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` — credentials (optional; a
    ///   provider is simply "not configured" if its key is absent).
    /// * `OPENAI_BASE_URL`, `ANTHROPIC_BASE_URL` — override the upstream host
    ///   (used for OpenAI-compatible endpoints and tests).
    /// * `ANTHROPIC_VERSION` — override the `anthropic-version` header.
    pub fn from_env() -> Self {
        fn non_empty(var: &str) -> Option<String> {
            std::env::var(var).ok().filter(|s| !s.trim().is_empty())
        }
        let mut cfg = ProviderConfig {
            openai_api_key: non_empty("OPENAI_API_KEY"),
            anthropic_api_key: non_empty("ANTHROPIC_API_KEY"),
            ..ProviderConfig::default()
        };
        if let Some(url) = non_empty("OPENAI_BASE_URL") {
            cfg.openai_base_url = url;
        }
        if let Some(url) = non_empty("ANTHROPIC_BASE_URL") {
            cfg.anthropic_base_url = url;
        }
        if let Some(v) = non_empty("ANTHROPIC_VERSION") {
            cfg.anthropic_version = v;
        }
        cfg
    }

    /// The set of secret values that must be scrubbed from any log output.
    /// Consumed only by the redactor; never logged directly.
    pub fn secret_values(&self) -> Vec<String> {
        [self.openai_api_key.clone(), self.anthropic_api_key.clone()]
            .into_iter()
            .flatten()
            .collect()
    }
}

/// Holds the constructed providers and resolves a [`ProviderKind`] to a live
/// [`Provider`], returning a clean `401` when the relevant key is unset.
#[derive(Clone)]
pub struct ProviderRegistry {
    openai: Option<Arc<dyn Provider>>,
    anthropic: Option<Arc<dyn Provider>>,
}

impl ProviderRegistry {
    /// Build the registry from configuration, sharing one pooled HTTP client.
    pub fn from_config(cfg: &ProviderConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(cfg.timeout)
            .build()
            .unwrap_or_default();

        let openai = cfg.openai_api_key.as_ref().map(|key| {
            Arc::new(OpenAIProvider::new(
                key.clone(),
                cfg.openai_base_url.clone(),
                client.clone(),
            )) as Arc<dyn Provider>
        });

        let anthropic = cfg.anthropic_api_key.as_ref().map(|key| {
            Arc::new(AnthropicProvider::new(
                key.clone(),
                cfg.anthropic_base_url.clone(),
                cfg.anthropic_version.clone(),
                client.clone(),
            )) as Arc<dyn Provider>
        });

        ProviderRegistry { openai, anthropic }
    }

    /// Resolve a provider, or return a 401 describing which key is missing.
    pub fn get(&self, kind: ProviderKind) -> Result<Arc<dyn Provider>, ProviderError> {
        match kind {
            ProviderKind::OpenAI => self.openai.clone().ok_or_else(|| {
                ProviderError::Unauthorized(
                    "OPENAI_API_KEY is not set; export it to use OpenAI".into(),
                )
            }),
            ProviderKind::Anthropic => self.anthropic.clone().ok_or_else(|| {
                ProviderError::Unauthorized(
                    "ANTHROPIC_API_KEY is not set; export it to use Anthropic".into(),
                )
            }),
        }
    }

    /// Whether OpenAI is configured (a key was present).
    pub fn has_openai(&self) -> bool {
        self.openai.is_some()
    }

    /// Whether Anthropic is configured (a key was present).
    pub fn has_anthropic(&self) -> bool {
        self.anthropic.is_some()
    }
}

/// Normalize a base URL by trimming a trailing slash so endpoint concatenation
/// is predictable.
pub(crate) fn trim_trailing_slash(mut s: String) -> String {
    while s.ends_with('/') {
        s.pop();
    }
    s
}

/// Map a transport-level `reqwest` error onto a [`ProviderError`].
///
/// Deliberately uses *generic* messages: reqwest's own error `Display` can
/// include the request URL, and we never want provider hostnames (let alone
/// anything sensitive) leaking into client-facing errors or logs.
pub(crate) fn map_reqwest_error(e: &reqwest::Error) -> ProviderError {
    if e.is_timeout() {
        ProviderError::Timeout
    } else if e.is_connect() {
        ProviderError::Unavailable("could not connect to upstream provider".into())
    } else {
        ProviderError::BadGateway("error communicating with upstream provider".into())
    }
}
