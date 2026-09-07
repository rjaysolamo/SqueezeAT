# Migrations

SqueezeAT v0.1 keeps its telemetry schema **embedded in the application** and
applies it idempotently on startup (see the `SCHEMA` constant in
[`crates/telemetry/src/lib.rs`](../crates/telemetry/src/lib.rs)). Opening the
telemetry store runs:

```sql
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
CREATE INDEX IF NOT EXISTS idx_requests_ts       ON requests(timestamp);
```

This directory is reserved for **versioned, file-based migrations** once the
schema needs to evolve in a backwards-compatible way (e.g. adding columns or new
tables). Until then, no numbered migration files are required.
