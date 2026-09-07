//! The provider-neutral response representation.

use crate::ProviderKind;
use serde_json::Value;

/// Token usage as reported by an upstream provider.
///
/// When present this is *actual* usage and is always preferred over SqueezeAT's
/// estimates for cost accounting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Usage {
    /// Extract usage from an OpenAI chat completion body
    /// (`usage.prompt_tokens` / `usage.completion_tokens`).
    pub fn from_openai(body: &Value) -> Option<Usage> {
        let u = body.get("usage")?;
        let input_tokens = u.get("prompt_tokens").and_then(Value::as_u64)?;
        let output_tokens = u
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        Some(Usage {
            input_tokens,
            output_tokens,
        })
    }

    /// Extract usage from an Anthropic messages body
    /// (`usage.input_tokens` / `usage.output_tokens`).
    pub fn from_anthropic(body: &Value) -> Option<Usage> {
        let u = body.get("usage")?;
        let input_tokens = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
        let output_tokens = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
        if input_tokens == 0 && output_tokens == 0 {
            return None;
        }
        Some(Usage {
            input_tokens,
            output_tokens,
        })
    }
}

/// A non-streaming provider response.
#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub provider: ProviderKind,
    pub model: String,
    /// Upstream HTTP status, preserved for transparent proxying.
    pub status: u16,
    /// The verbatim, provider-native response body.
    pub raw: Value,
    /// Actual usage, when the provider reported it.
    pub usage: Option<Usage>,
}
