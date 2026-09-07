//! Token estimation.
//!
//! The v0.1 [`TokenEstimator`] is an **approximate, heuristic** estimator based
//! on a characters-per-token ratio. It is clearly labelled as an estimate and
//! is only ever used when the upstream provider does not return actual usage —
//! actual usage always wins for accounting.
//!
//! The trait is deliberately shaped so a model-specific tokenizer (tiktoken,
//! the Anthropic tokenizer, …) can be dropped in later without changing callers.

use squeezeat_core::LlmRequest;

/// The result of estimating tokens for a request (and optionally a response).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenEstimate {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Always `true` for the heuristic estimator — callers must treat these as
    /// estimates and prefer provider-reported usage when available.
    pub is_estimate: bool,
}

/// Token estimation strategy. Implementors may be model-specific later.
pub trait TokenEstimator: Send + Sync {
    /// Estimate the number of input (prompt) tokens for a request.
    fn estimate_input_tokens(&self, request: &LlmRequest) -> u64;

    /// Estimate the number of output tokens, given the request. Without a real
    /// response this is a coarse guess bounded by `max_tokens`.
    fn estimate_output_tokens(&self, request: &LlmRequest) -> u64;

    /// Estimate output tokens from an actual response text.
    fn estimate_text_tokens(&self, text: &str) -> u64;

    /// Convenience: estimate both sides for a request.
    fn estimate(&self, request: &LlmRequest) -> TokenEstimate {
        TokenEstimate {
            input_tokens: self.estimate_input_tokens(request),
            output_tokens: self.estimate_output_tokens(request),
            is_estimate: true,
        }
    }
}

/// A heuristic estimator using a fixed characters-per-token ratio.
///
/// The default ratio (`4.0` chars/token) is a widely-used rough approximation
/// for English + code across GPT/Claude-family tokenizers. This is intentionally
/// simple; swap in a real tokenizer via the [`TokenEstimator`] trait later.
#[derive(Debug, Clone, Copy)]
pub struct HeuristicEstimator {
    chars_per_token: f64,
}

impl Default for HeuristicEstimator {
    fn default() -> Self {
        HeuristicEstimator {
            chars_per_token: 4.0,
        }
    }
}

impl HeuristicEstimator {
    pub fn new(chars_per_token: f64) -> Self {
        HeuristicEstimator {
            chars_per_token: chars_per_token.max(1.0),
        }
    }

    fn tokens_for(&self, chars: usize) -> u64 {
        (chars as f64 / self.chars_per_token).ceil() as u64
    }
}

impl TokenEstimator for HeuristicEstimator {
    fn estimate_input_tokens(&self, request: &LlmRequest) -> u64 {
        let mut chars = 0usize;
        if let Some(system) = &request.system {
            chars += system.len();
        }
        for m in &request.messages {
            // +role and small per-message framing overhead.
            chars += m.role.len() + m.content.len() + 4;
        }
        for t in &request.tools {
            chars += t.name.len()
                + t.description.as_deref().map(str::len).unwrap_or(0)
                + t.schema.to_string().len();
        }
        self.tokens_for(chars)
    }

    fn estimate_output_tokens(&self, request: &LlmRequest) -> u64 {
        // Without a response we cannot know the true output length. Use a
        // conservative default, capped by the request's max_tokens if present.
        let default_guess = 256;
        match request.max_tokens {
            Some(max) => default_guess.min(max as u64),
            None => default_guess,
        }
    }

    fn estimate_text_tokens(&self, text: &str) -> u64 {
        self.tokens_for(text.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn input_estimate_scales_with_content() {
        let est = HeuristicEstimator::default();
        let small = LlmRequest::from_openai_json(json!({
            "model": "m",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .unwrap();
        let large = LlmRequest::from_openai_json(json!({
            "model": "m",
            "messages": [{ "role": "user", "content": "x".repeat(400) }]
        }))
        .unwrap();
        assert!(est.estimate_input_tokens(&large) > est.estimate_input_tokens(&small));
    }

    #[test]
    fn output_estimate_capped_by_max_tokens() {
        let est = HeuristicEstimator::default();
        let req = LlmRequest::from_openai_json(json!({
            "model": "m",
            "max_tokens": 10,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .unwrap();
        assert_eq!(est.estimate_output_tokens(&req), 10);
    }

    #[test]
    fn text_tokens_are_labelled_estimate() {
        let est = HeuristicEstimator::default();
        assert_eq!(est.estimate_text_tokens(&"a".repeat(8)), 2);
        let req = LlmRequest::from_openai_json(json!({
            "model": "m", "messages": [{"role":"user","content":"hi"}]
        }))
        .unwrap();
        assert!(est.estimate(&req).is_estimate);
    }
}
