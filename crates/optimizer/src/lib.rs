//! `squeezeat-optimizer` — token estimation, the optimization pipeline and the
//! (future) model-routing abstraction.
//!
//! The guiding principle for v0.1 is **safety over savings**. The default
//! [`OptimizationMode::Safe`] forwards requests *unchanged* and only *measures*
//! potential savings. SqueezeAT optimizes for **cost per successful coding
//! task**, not raw token reduction — a request is never silently rewritten.

pub mod estimator;
pub mod pipeline;

pub use estimator::{HeuristicEstimator, TokenEstimate, TokenEstimator};
pub use pipeline::{ModelDecision, ModelRouter, NullRouter, OptimizationMode, OptimizationPlan};
