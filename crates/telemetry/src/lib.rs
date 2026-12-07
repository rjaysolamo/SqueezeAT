//! `squeezeat-telemetry` — local, privacy-preserving statistics.
//!
//! Telemetry is stored in a local SQLite database. It records only *metadata*
//! about each request:
//!
//! ```text
//! request_id, timestamp, provider, model,
//! input_tokens, output_tokens,
//! estimated_cost, actual_cost, cache_hit, latency_ms, status
//! ```
//!
//! It never stores raw prompts, source code, response bodies or API keys.

use rusqlite::{params, Connection};
use squeezeat_core::ProviderKind;
use squeezeat_pricing::Money;
use std::path::Path;
use std::sync::Mutex;

/// One telemetry record. Money is carried as integer micro-USD.
#[derive(Debug, Clone)]
pub struct RequestRecord {
    pub request_id: String,
    pub timestamp: i64,
    pub provider: ProviderKind,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// SqueezeAT's estimate (from the token estimator + pricing).
    pub estimated_cost_micros: i64,
    /// Cost derived from the provider's *actual* reported usage, when available.
    pub actual_cost_micros: i64,
    pub cache_hit: bool,
    pub latency_ms: u64,
    pub status: u16,
}

/// Aggregated per-provider stats for the `squeezeat stats` command.
#[derive(Debug, Clone)]
pub struct ProviderStats {
    pub provider: ProviderKind,
    pub requests: u64,
    /// Billed cost (actual where known, else estimated).
    pub cost: Money,
}

/// Overall stats summary.
#[derive(Debug, Clone)]
pub struct StatsSummary {
    pub per_provider: Vec<ProviderStats>,
    pub total_requests: u64,
    pub total_cost: Money,
    /// Measured savings from cache hits (billed cost avoided). Never fabricated.
    pub estimated_savings: Money,
    pub cache_hits: u64,
}

impl StatsSummary {
    /// Savings as a fraction of (billed + saved). 0.0 when nothing was saved.
    pub fn savings_rate(&self) -> f64 {
        let saved = self.estimated_savings.as_micros() as f64;
        let billed = self.total_cost.as_micros() as f64;
        let denom = billed + saved;
        if denom <= 0.0 {
            0.0
        } else {
            saved / denom
        }
    }

    /// Cache hit rate over all recorded requests.
    pub fn cache_hit_rate(&self) -> f64 {
        if self.total_requests == 0 {
            0.0
        } else {
            self.cache_hits as f64 / self.total_requests as f64
        }
    }
}

/// The telemetry store, backed by SQLite.
pub struct Telemetry {
    conn: Mutex<Connection>,
}

impl Telemetry {
    /// Open (and migrate) a telemetry database at `path`. Use `":memory:"` for
    /// an ephemeral store (tests).
    pub fn open(path: impl AsRef<Path>) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        Self::from_connection(conn)
    }

    /// Open an in-memory store.
    pub fn in_memory() -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> rusqlite::Result<Self> {
        conn.execute_batch(SCHEMA)?;
        Ok(Telemetry {
            conn: Mutex::new(conn),
        })
    }

    /// Insert a request record.
    pub fn record(&self, r: &RequestRecord) -> rusqlite::Result<()> {
        let conn = self.conn.lock().map_err(|_| rusqlite::Error::InvalidQuery)?;
        conn.execute(
            "INSERT INTO requests (
                request_id, timestamp, provider, model,
                input_tokens, output_tokens,
                estimated_cost_micros, actual_cost_micros,
                cache_hit, latency_ms, status
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                r.request_id,
                r.timestamp,
                r.provider.as_str(),
                r.model,
                r.input_tokens as i64,
                r.output_tokens as i64,
                r.estimated_cost_micros,
                r.actual_cost_micros,
                r.cache_hit as i64,
                r.latency_ms as i64,
                r.status as i64,
            ],
        )?;
        Ok(())
    }

    /// Compute an aggregated stats summary.
    pub fn summary(&self) -> rusqlite::Result<StatsSummary> {
        let conn = self.conn.lock().map_err(|_| rusqlite::Error::InvalidQuery)?;

        // Billed cost per provider = actual where > 0 else estimated, but only
        // for requests that were actually forwarded (not cache hits).
        let mut stmt = conn.prepare(
            "SELECT provider,
                    COUNT(*) as requests,
                    SUM(CASE WHEN cache_hit = 1 THEN 0
                             WHEN actual_cost_micros > 0 THEN actual_cost_micros
                             ELSE estimated_cost_micros END) as billed
             FROM requests
             GROUP BY provider
             ORDER BY provider",
        )?;
        let rows = stmt.query_map([], |row| {
            let provider: String = row.get(0)?;
            let requests: i64 = row.get(1)?;
            let billed: i64 = row.get(2)?;
            Ok((provider, requests, billed))
        })?;

        let mut per_provider = Vec::new();
        let mut total_requests = 0u64;
        let mut total_cost = Money::ZERO;
        for row in rows {
            let (provider, requests, billed) = row?;
            let Some(provider) = ProviderKind::parse(&provider) else {
                continue;
            };
            let cost = Money::from_micros(billed);
            total_requests += requests as u64;
            total_cost = total_cost.saturating_add(cost);
            per_provider.push(ProviderStats {
                provider,
                requests: requests as u64,
                cost,
            });
        }

        // Measured savings: for cache hits we avoided the estimated cost.
        let (cache_hits, saved): (i64, i64) = conn.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN cache_hit = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN cache_hit = 1
                    THEN (CASE WHEN actual_cost_micros > 0 THEN actual_cost_micros
                               ELSE estimated_cost_micros END)
                    ELSE 0 END), 0)
             FROM requests",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        Ok(StatsSummary {
            per_provider,
            total_requests,
            total_cost,
            estimated_savings: Money::from_micros(saved),
            cache_hits: cache_hits as u64,
        })
    }
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS requests (
    id                    INTEGER PRIMARY KEY AUTOINCREMENT,
    request_id            TEXT NOT NULL,
    timestamp             INTEGER NOT NULL,
    provider              TEXT NOT NULL,
    model                 TEXT NOT NULL,
    input_tokens          INTEGER NOT NULL,
    output_tokens         INTEGER NOT NULL,
    estimated_cost_micros INTEGER NOT NULL,
    actual_cost_micros    INTEGER NOT NULL,
    cache_hit             INTEGER NOT NULL,
    latency_ms            INTEGER NOT NULL,
    status                INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_requests_provider ON requests(provider);
CREATE INDEX IF NOT EXISTS idx_requests_ts ON requests(timestamp);
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(provider: ProviderKind, cache_hit: bool, est: i64, actual: i64) -> RequestRecord {
        RequestRecord {
            request_id: "req-test".into(),
            timestamp: 0,
            provider,
            model: "m".into(),
            input_tokens: 10,
            output_tokens: 20,
            estimated_cost_micros: est,
            actual_cost_micros: actual,
            cache_hit,
            latency_ms: 5,
            status: 200,
        }
    }

    #[test]
    fn poisoned_lock_returns_database_error_without_panicking() {
        use std::sync::Arc;

        let telemetry = Arc::new(Telemetry::in_memory().unwrap());
        let poisoned = Arc::clone(&telemetry);
        assert!(
            std::thread::spawn(move || {
                let _guard = poisoned.conn.lock().unwrap();
                panic!("poison telemetry lock for regression test");
            })
            .join()
            .is_err()
        );

        let record = rec(ProviderKind::OpenAI, false, 1_000, 900);
        assert!(matches!(
            telemetry.record(&record),
            Err(rusqlite::Error::InvalidQuery)
        ));
        assert!(matches!(
            telemetry.summary(),
            Err(rusqlite::Error::InvalidQuery)
        ));
    }

    #[test]
    fn records_and_summarizes() {
        let t = Telemetry::in_memory().unwrap();
        // Two forwarded requests + one cache hit.
        t.record(&rec(ProviderKind::OpenAI, false, 1_000, 900)).unwrap();
        t.record(&rec(ProviderKind::Anthropic, false, 2_000, 0)).unwrap();
        t.record(&rec(ProviderKind::OpenAI, true, 500, 0)).unwrap();

        let s = t.summary().unwrap();
        assert_eq!(s.total_requests, 3);
        // Billed = 900 (openai actual) + 2000 (anthropic est) + 0 (cache hit).
        assert_eq!(s.total_cost.as_micros(), 2_900);
        // Saved = 500 (the estimated cost of the cache hit).
        assert_eq!(s.estimated_savings.as_micros(), 500);
        assert_eq!(s.cache_hits, 1);
    }

    #[test]
    fn empty_store_reports_zero_savings() {
        let t = Telemetry::in_memory().unwrap();
        let s = t.summary().unwrap();
        assert_eq!(s.total_cost.as_usd_string(), "$0.00");
        assert_eq!(s.estimated_savings.as_usd_string(), "$0.00");
        assert_eq!(s.savings_rate(), 0.0);
        assert_eq!(s.cache_hit_rate(), 0.0);
    }
}
