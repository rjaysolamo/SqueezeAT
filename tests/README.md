# Tests

SqueezeAT's tests live close to the code they exercise:

- **Unit tests** are inline (`#[cfg(test)]`) in each crate — pricing, telemetry,
  cache keys, the token estimator, optimization mode/router and the redactor.
- **Integration tests** for the HTTP gateway live in
  [`crates/gateway/tests/`](../crates/gateway/tests/):
  - `gateway.rs`   — health, routing, invalid requests, provider errors, request IDs
  - `openai.rs`    — auth, verbatim forwarding, response forwarding, SSE streaming
  - `anthropic.rs` — auth headers, `system`/`tools` preservation, event streaming
  - `cache.rs`     — hit/miss, deterministic keys, tool/streaming exclusions, isolation
  - `security.rs`  — API keys never appear in responses, streams, headers or telemetry
  - `common/mod.rs` — a mock upstream + in-process gateway harness (no real keys)

Run everything from the workspace root:

```bash
cargo test
```

This root `tests/` directory is intentionally documentation-only: the workspace
manifest is virtual (no root package), so cargo does not compile integration
tests placed here. Add new integration tests under the relevant crate's
`tests/` directory instead.
