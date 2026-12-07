//! `squeezeat-pricing` — the cost engine.
//!
//! Money is represented with **integer micro-USD** (1 USD = 1_000_000 micros);
//! floating point is never used for accounting. Per-model prices are expressed
//! as micro-USD per **million tokens**, which is the natural unit published by
//! providers (e.g. "$0.15 / 1M input tokens").
//!
//! Pricing data is *data*, not code: the default table lives in [`default_table`]
//! and can be fully overridden from JSON via [`PricingEngine::from_json`], so the
//! gateway never hard-codes pricing logic.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use squeezeat_core::ProviderKind;
use std::collections::HashMap;

/// An amount of money stored as integer micro-USD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Money {
    micros: i64,
}

impl Money {
    pub const ZERO: Money = Money { micros: 0 };

    pub const fn from_micros(micros: i64) -> Self {
        Money { micros }
    }

    pub const fn as_micros(&self) -> i64 {
        self.micros
    }

    /// Saturating addition.
    pub fn saturating_add(self, other: Money) -> Money {
        Money {
            micros: self.micros.saturating_add(other.micros),
        }
    }

    /// Saturating subtraction (never goes negative below `other`).
    pub fn saturating_sub(self, other: Money) -> Money {
        Money {
            micros: self.micros.saturating_sub(other.micros),
        }
    }

    /// Format as a `$X.XX` string using pure integer arithmetic (rounded to the
    /// nearest cent). No floating point is involved.
    pub fn as_usd_string(&self) -> String {
        let negative = self.micros < 0;
        let m = self.micros.unsigned_abs();
        let whole = m / 1_000_000;
        let frac_micros = m % 1_000_000;
        // Round to 2 decimals: 1 cent == 10_000 micros.
        let mut cents = (frac_micros + 5_000) / 10_000;
        let mut whole = whole;
        if cents == 100 {
            cents = 0;
            whole += 1;
        }
        let sign = if negative { "-" } else { "" };
        format!("${}{}.{:02}", sign, whole, cents)
    }
}

/// Per-model price, expressed in micro-USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelPrice {
    /// micro-USD per 1,000,000 input tokens.
    pub input_micros_per_mtok: i64,
    /// micro-USD per 1,000,000 output tokens.
    pub output_micros_per_mtok: i64,
}

impl ModelPrice {
    /// Cost of `input_tokens` + `output_tokens` at this price, in exact
    /// micro-USD (integer division truncates sub-micro fractions).
    pub fn cost(&self, input_tokens: u64, output_tokens: u64) -> Money {
        let input = (input_tokens as i128 * self.input_micros_per_mtok as i128) / 1_000_000;
        let output = (output_tokens as i128 * self.output_micros_per_mtok as i128) / 1_000_000;
        let total = input + output;
        Money::from_micros(total.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
    }
}

/// The pricing engine: a lookup table keyed by `(provider, model)`.
#[derive(Debug, Clone, Default)]
pub struct PricingEngine {
    table: HashMap<(ProviderKind, String), ModelPrice>,
}

impl PricingEngine {
    /// An engine pre-loaded with a reasonable default price list.
    pub fn with_defaults() -> Self {
        let mut engine = PricingEngine::default();
        for (provider, model, price) in default_table() {
            engine.set_price(provider, model, price);
        }
        engine
    }

    /// Build an engine from a JSON document of the shape:
    /// ```json
    /// {
    ///   "openai": {
    ///     "gpt-4o": { "input_micros_per_mtok": 2500000, "output_micros_per_mtok": 10000000 }
    ///   },
    ///   "anthropic": { ... }
    /// }
    /// ```
    pub fn from_json(doc: &Value) -> Self {
        let mut engine = PricingEngine::default();
        if let Some(obj) = doc.as_object() {
            for (provider_key, models) in obj {
                let Some(provider) = ProviderKind::parse(provider_key) else {
                    continue;
                };
                if let Some(models) = models.as_object() {
                    for (model, price) in models {
                        if let Ok(price) = serde_json::from_value::<ModelPrice>(price.clone()) {
                            engine.set_price(provider, model, price);
                        }
                    }
                }
            }
        }
        engine
    }

    /// Insert or replace a model price.
    pub fn set_price(&mut self, provider: ProviderKind, model: impl Into<String>, price: ModelPrice) {
        self.table.insert((provider, model.into()), price);
    }

    /// Look up the price for a model. Falls back to a prefix match so that
    /// dated snapshots (e.g. `gpt-4o-2024-08-06`) resolve to the base model.
    pub fn price_for(&self, provider: ProviderKind, model: &str) -> Option<ModelPrice> {
        if let Some(p) = self.table.get(&(provider, model.to_string())) {
            return Some(*p);
        }
        // Longest-prefix fallback for dated / versioned model ids.
        self.table
            .iter()
            .filter(|((p, m), _)| *p == provider && model.starts_with(m.as_str()))
            .max_by_key(|((_, m), _)| m.len())
            .map(|(_, price)| *price)
    }

    /// Compute the cost of a request/response. Returns [`Money::ZERO`] when the
    /// model is unknown (never guesses a price).
    pub fn cost(
        &self,
        provider: ProviderKind,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
    ) -> Money {
        self.price_for(provider, model)
            .map(|p| p.cost(input_tokens, output_tokens))
            .unwrap_or(Money::ZERO)
    }

    /// Whether a price is known for this model.
    pub fn is_known(&self, provider: ProviderKind, model: &str) -> bool {
        self.price_for(provider, model).is_some()
    }
}

/// Default price list (micro-USD per 1M tokens). These are ballpark public list
/// prices for convenience; override with `SQUEEZEAT_PRICING` for accuracy.
fn default_table() -> Vec<(ProviderKind, &'static str, ModelPrice)> {
    use ProviderKind::{Anthropic, OpenAI};
    let p = |i, o| ModelPrice {
        input_micros_per_mtok: i,
        output_micros_per_mtok: o,
    };
    vec![
        // --- OpenAI ---
        (OpenAI, "gpt-4o", p(2_500_000, 10_000_000)),
        (OpenAI, "gpt-4o-mini", p(150_000, 600_000)),
        (OpenAI, "gpt-4.1", p(2_000_000, 8_000_000)),
        (OpenAI, "gpt-4.1-mini", p(400_000, 1_600_000)),
        (OpenAI, "gpt-4-turbo", p(10_000_000, 30_000_000)),
        (OpenAI, "gpt-3.5-turbo", p(500_000, 1_500_000)),
        (OpenAI, "o3-mini", p(1_100_000, 4_400_000)),
        // --- Anthropic ---
        (Anthropic, "claude-3-5-sonnet", p(3_000_000, 15_000_000)),
        (Anthropic, "claude-3-5-haiku", p(800_000, 4_000_000)),
        (Anthropic, "claude-3-opus", p(15_000_000, 75_000_000)),
        (Anthropic, "claude-3-sonnet", p(3_000_000, 15_000_000)),
        (Anthropic, "claude-3-haiku", p(250_000, 1_250_000)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_formats_to_two_decimals() {
        assert_eq!(Money::from_micros(4_210_000).as_usd_string(), "$4.21");
        assert_eq!(Money::from_micros(0).as_usd_string(), "$0.00");
        // rounding: 1.005 -> 1.01 (nearest cent).
        assert_eq!(Money::from_micros(1_005_000).as_usd_string(), "$1.01");
        // carry across the dollar boundary.
        assert_eq!(Money::from_micros(1_999_500).as_usd_string(), "$2.00");
    }

    #[test]
    fn cost_is_integer_exact() {
        // 1000 input tokens @ $0.15/Mtok = 150 micro-USD exactly.
        let price = ModelPrice {
            input_micros_per_mtok: 150_000,
            output_micros_per_mtok: 600_000,
        };
        assert_eq!(price.cost(1000, 0).as_micros(), 150);
        assert_eq!(price.cost(0, 1000).as_micros(), 600);
    }

    #[test]
    fn cost_saturates_when_result_exceeds_money_range() {
        let positive = ModelPrice {
            input_micros_per_mtok: i64::MAX,
            output_micros_per_mtok: i64::MAX,
        };
        assert_eq!(positive.cost(u64::MAX, u64::MAX).as_micros(), i64::MAX);

        let negative = ModelPrice {
            input_micros_per_mtok: i64::MIN,
            output_micros_per_mtok: i64::MIN,
        };
        assert_eq!(negative.cost(u64::MAX, u64::MAX).as_micros(), i64::MIN);
    }

    #[test]
    fn prefix_fallback_resolves_dated_models() {
        let engine = PricingEngine::with_defaults();
        // A dated snapshot should resolve to the base model price.
        let dated = engine.price_for(ProviderKind::OpenAI, "gpt-4o-mini-2024-07-18");
        let base = engine.price_for(ProviderKind::OpenAI, "gpt-4o-mini");
        assert_eq!(dated, base);
        assert!(base.is_some());
    }

    #[test]
    fn unknown_model_costs_zero() {
        let engine = PricingEngine::with_defaults();
        assert_eq!(
            engine.cost(ProviderKind::OpenAI, "totally-unknown", 1000, 1000),
            Money::ZERO
        );
    }
}
