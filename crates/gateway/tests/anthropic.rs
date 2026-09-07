//! Anthropic path integration tests: authentication headers, Messages-API
//! semantics (system + tools preserved), streaming event forwarding and
//! response handling — against the mock upstream, no real key required.

mod common;

use common::*;
use serde_json::json;

#[tokio::test]
async fn missing_key_yields_401() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, None, None);

    let resp = send(
        &h.state,
        post_json(
            "/v1/messages",
            &json!({
                "model": "claude-3-5-sonnet",
                "max_tokens": 256,
                "messages": [{ "role": "user", "content": "hi" }]
            }),
        ),
    )
    .await;

    assert_eq!(resp.status, 401);
    assert_eq!(resp.json()["error"]["type"], "authentication_error");
    assert_eq!(mock.calls(), 0);
}

#[tokio::test]
async fn sets_anthropic_auth_headers_upstream() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, None, Some("sk-ant-secret-abcdef"));

    let resp = send(
        &h.state,
        post_json(
            "/v1/messages",
            &json!({
                "model": "claude-3-5-sonnet",
                "max_tokens": 256,
                "messages": [{ "role": "user", "content": "hi" }]
            }),
        ),
    )
    .await;
    assert_eq!(resp.status, 200);

    // Anthropic uses x-api-key + anthropic-version (NOT bearer auth).
    assert_eq!(mock.last_api_key().as_deref(), Some("sk-ant-secret-abcdef"));
    assert_eq!(mock.last_anthropic_version().as_deref(), Some("2023-06-01"));
    // The key never leaks back to the client.
    assert!(!resp.text().contains("sk-ant-secret-abcdef"));
}

#[tokio::test]
async fn preserves_system_and_tools_verbatim() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, None, Some("sk-ant-secret-abcdef"));

    // Anthropic keeps `system` separate from messages and uses `input_schema`.
    let body = json!({
        "model": "claude-3-5-sonnet",
        "max_tokens": 512,
        "system": "You are a precise coding assistant.",
        "messages": [{ "role": "user", "content": "Refactor this." }],
        "tools": [{
            "name": "apply_patch",
            "description": "Apply a unified diff",
            "input_schema": { "type": "object", "properties": {} }
        }],
        "tool_choice": { "type": "auto" }
    });
    let resp = send(&h.state, post_json("/v1/messages", &body)).await;
    assert_eq!(resp.status, 200);

    // The whole Messages-API body is forwarded unchanged (not converted to
    // OpenAI shape): system stays top-level, tools keep `input_schema`.
    let seen = mock.last_body().unwrap();
    assert_eq!(seen, body);
    assert_eq!(seen["system"], "You are a precise coding assistant.");
    assert!(seen["tools"][0]["input_schema"].is_object());
    assert_eq!(seen["tool_choice"]["type"], "auto");
}

#[tokio::test]
async fn response_handling_returns_message_body() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, None, Some("sk-ant-secret-abcdef"));

    let resp = send(
        &h.state,
        post_json(
            "/v1/messages",
            &json!({
                "model": "claude-3-5-sonnet",
                "max_tokens": 256,
                "messages": [{ "role": "user", "content": "hi" }]
            }),
        ),
    )
    .await;

    let body = resp.json();
    assert_eq!(body["type"], "message");
    assert_eq!(body["content"][0]["text"], "mock answer");
    assert_eq!(body["usage"]["input_tokens"], 11);
}

#[tokio::test]
async fn streaming_events_are_forwarded() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, None, Some("sk-ant-secret-abcdef"));

    let resp = send(
        &h.state,
        post_json(
            "/v1/messages",
            &json!({
                "model": "claude-3-5-sonnet",
                "max_tokens": 256,
                "stream": true,
                "messages": [{ "role": "user", "content": "hi" }]
            }),
        ),
    )
    .await;

    assert_eq!(resp.status, 200);
    assert_eq!(resp.content_type().as_deref(), Some("text/event-stream"));

    let text = resp.text();
    // Anthropic's event names are preserved end-to-end.
    assert!(text.contains("event: message_start"));
    assert!(text.contains("content_block_delta"));
    assert!(text.contains("message_stop"));
}

#[tokio::test]
async fn actual_usage_is_recorded_for_anthropic() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, None, Some("sk-ant-secret-abcdef"));

    let _ = send(
        &h.state,
        post_json(
            "/v1/messages",
            &json!({
                "model": "claude-3-5-sonnet",
                "max_tokens": 256,
                "messages": [{ "role": "user", "content": "hi" }]
            }),
        ),
    )
    .await;

    let summary = h.telemetry.summary().unwrap();
    assert_eq!(summary.total_requests, 1);
    // claude-3-5-sonnet: 11 in @ $3/Mtok + 22 out @ $15/Mtok
    //                  = 33 + 330 = 363 micro-USD.
    assert_eq!(summary.total_cost.as_micros(), 363);
}
