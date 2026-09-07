//! Defense-in-depth secret redaction.
//!
//! SqueezeAT never *puts* API keys into logs, telemetry, responses or error
//! messages in the first place. [`Redactor`] is an extra safety net: it scrubs
//! known secret values out of any string right before it is logged or returned,
//! so an accidental interpolation can never leak a key.

/// Replaces occurrences of known secret values with `***`.
#[derive(Clone, Default)]
pub struct Redactor {
    secrets: Vec<String>,
}

impl Redactor {
    /// Build a redactor from a set of secret values. Very short values (< 6
    /// chars) are ignored to avoid accidentally mangling unrelated text.
    pub fn new<I, S>(secrets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let secrets = secrets
            .into_iter()
            .map(Into::into)
            .filter(|s| s.len() >= 6)
            .collect();
        Redactor { secrets }
    }

    /// Return a copy of `input` with every known secret replaced by `***`.
    pub fn redact(&self, input: &str) -> String {
        let mut out = input.to_string();
        for secret in &self.secrets {
            if out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), "***");
            }
        }
        out
    }

    /// Whether any secret values are being tracked.
    pub fn is_active(&self) -> bool {
        !self.secrets.is_empty()
    }
}

// Intentionally NOT `Debug` — we never want secret values printed by accident.
impl std::fmt::Debug for Redactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Redactor({} secret(s))", self.secrets.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_known_secret() {
        let r = Redactor::new(["sk-ant-supersecretvalue".to_string()]);
        let msg = "failed with key sk-ant-supersecretvalue in header";
        assert_eq!(r.redact(msg), "failed with key *** in header");
    }

    #[test]
    fn ignores_short_values() {
        let r = Redactor::new(["ab".to_string()]);
        assert!(!r.is_active());
        assert_eq!(r.redact("abab"), "abab");
    }
}
