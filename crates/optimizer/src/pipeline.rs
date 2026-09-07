//! The optimization pipeline configuration and the model-routing abstraction.
//!
//! ```text
//! Request → Auth → Provider Detection → Analysis → Token Estimation
//!         → Cache Lookup → Optimization → Provider → Response → Telemetry
//! ```
//!
//! In v0.1 the "Optimization" stage is a no-op in [`OptimizationMode::Safe`]:
//! the request is forwarded verbatim and only measured. This module defines the
//! *policy* types; the gateway wires them into the actual request flow.

use serde::{Deserialize, Serialize};
use squeezeat_core::{LlmRequest, ProviderKind};

/// How aggressively SqueezeAT may modify requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum OptimizationMode {
    /// Forward requests unchanged; only measure potential savings. (Default.)
    #[default]
    Safe,
    /// Reserved for future transparent-but-active optimizations (dedupe,
    /// context pruning). Not implemented in v0.1 — treated like `Safe`.
    Balanced,
}

impl OptimizationMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "safe" => Some(OptimizationMode::Safe),
            "balanced" => Some(OptimizationMode::Balanced),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            OptimizationMode::Safe => "safe",
            OptimizationMode::Balanced => "balanced",
        }
    }
}

/// The plan produced by the (v0.1, conservative) optimization stage.
///
/// In `Safe` mode `body_changed` is always `false` — SqueezeAT is a transparent
/// proxy that measures rather than mutates.
#[derive(Debug, Clone)]
pub struct OptimizationPlan {
    pub mode: OptimizationMode,
    /// Whether the outgoing body differs from the incoming one.
    pub body_changed: bool,
    /// Human-readable notes about what *could* be optimized (measurement only).
    pub notes: Vec<String>,
}

impl OptimizationPlan {
    /// The safe, no-op plan: forward unchanged.
    pub fn passthrough(mode: OptimizationMode) -> Self {
        OptimizationPlan {
            mode,
            body_changed: false,
            notes: Vec::new(),
        }
    }
}

/// A model-routing decision. Routing is *disabled by default* in v0.1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelDecision {
    /// Keep the model the client requested.
    Keep,
    /// Route to a different model (future feature; never used by default).
    Reroute { provider: ProviderKind, model: String },
}

/// Selects a model for a request. Future implementations may route simple tasks
/// to cheaper models and complex tasks to premium models.
pub trait ModelRouter: Send + Sync {
    fn select_model(&self, request: &LlmRequest) -> ModelDecision;
}

/// The default router: never reroutes. Automatic routing is intentionally
/// opt-in and off in v0.1.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullRouter;

impl ModelRouter for NullRouter {
    fn select_model(&self, _request: &LlmRequest) -> ModelDecision {
        ModelDecision::Keep
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_mode_is_safe() {
        assert_eq!(OptimizationMode::default(), OptimizationMode::Safe);
        assert!(!OptimizationPlan::passthrough(OptimizationMode::Safe).body_changed);
    }

    #[test]
    fn mode_parsing() {
        assert_eq!(OptimizationMode::parse("safe"), Some(OptimizationMode::Safe));
        assert_eq!(
            OptimizationMode::parse("BALANCED"),
            Some(OptimizationMode::Balanced)
        );
        assert_eq!(OptimizationMode::parse("bogus"), None);
    }

    #[test]
    fn null_router_keeps_model() {
        let req = LlmRequest::from_openai_json(json!({
            "model": "gpt-4o", "messages": [{"role":"user","content":"hi"}]
        }))
        .unwrap();
        assert_eq!(NullRouter.select_model(&req), ModelDecision::Keep);
    }
}
