//! Cache behavior through the gateway: a deterministic request is served from
//! upstream once, then from cache; tool/streaming requests are never cached.

mod common;

use common::*;
use serde_json::json;
use squeezeat_cache::Cache; // brings `len()` / `is_empty()` into scope

/// A deterministic (temperature 0, no tools) request should hit the upstream
/// only once; the second identical call is served from cache.
#[tokio::test]
async fn deterministic_request_is_cached() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-secret-123456"), None);

    let body = json!({
        "model": "gpt-4o-mini",
        "temperature": 0.0,
        "messages": [{ "role": "user", "content": "explain ownership" }]
    });

    let first = send(&h.state, post_json("/v1/chat/completions", &body)).await;
    assert_eq!(first.status, 200);
    let second = send(&h.state, post_json("/v1/chat/completions", &body)).await;
    assert_eq!(second.status, 200);

    // Upstream was called exactly once; the cache served the second request.
    assert_eq!(mock.calls(), 1);
    assert_eq!(h.cache.len(), 1);

    // Both responses are byte-identical.
    assert_eq!(first.json(), second.json());

    // Telemetry recorded one forwarded request and one cache hit.
    let summary = h.telemetry.summary().unwrap();
    assert_eq!(summary.total_requests, 2);
    assert_eq!(summary.cache_hits, 1);
    // The cache hit produced measured savings (> 0) but was not billed.
    assert!(summary.estimated_savings.as_micros() > 0);
}

/// Non-deterministic requests (temperature > 0) must never be cached.
#[tokio::test]
async fn nondeterministic_request_is_not_cached() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-secret-123456"), None);

    let body = json!({
        "model": "gpt-4o-mini",
        "temperature": 0.7,
        "messages": [{ "role": "user", "content": "brainstorm" }]
    });

    let _ = send(&h.state, post_json("/v1/chat/completions", &body)).await;
    let _ = send(&h.state, post_json("/v1/chat/completions", &body)).await;

    assert_eq!(mock.calls(), 2);
    assert!(h.cache.is_empty());
}

/// Tool-bearing requests are never served from cache (they depend on external
/// state), even at temperature 0.
#[tokio::test]
async fn tool_requests_are_not_cached() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-secret-123456"), None);

    let body = json!({
        "model": "gpt-4o-mini",
        "temperature": 0.0,
        "messages": [{ "role": "user", "content": "use a tool" }],
        "tools": [{ "type": "function", "function": { "name": "run", "parameters": {} } }]
    });

    let _ = send(&h.state, post_json("/v1/chat/completions", &body)).await;
    let _ = send(&h.state, post_json("/v1/chat/completions", &body)).await;

    assert_eq!(mock.calls(), 2);
    assert!(h.cache.is_empty());
}

/// The same deterministic body on different provider endpoints stays isolated:
/// each provider is called and cached independently.
#[tokio::test]
async fn providers_are_isolated_in_cache() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-secret-123456"), Some("sk-ant-secret-abcdef"));

    let openai_body = json!({
        "model": "gpt-4o-mini",
        "temperature": 0.0,
        "messages": [{ "role": "user", "content": "same text" }]
    });
    let anthropic_body = json!({
        "model": "claude-3-5-sonnet",
        "max_tokens": 128,
        "temperature": 0.0,
        "messages": [{ "role": "user", "content": "same text" }]
    });

    let _ = send(&h.state, post_json("/v1/chat/completions", &openai_body)).await;
    let _ = send(&h.state, post_json("/v1/messages", &anthropic_body)).await;

    // Two distinct upstream calls, two distinct cache entries.
    assert_eq!(mock.calls(), 2);
    assert_eq!(h.cache.len(), 2);
}
