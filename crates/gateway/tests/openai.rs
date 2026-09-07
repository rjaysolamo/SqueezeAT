//! OpenAI path integration tests: authentication, request/response forwarding
//! and SSE streaming — all against the mock upstream, so no real key is needed.

mod common;

use common::*;
use serde_json::json;

#[tokio::test]
async fn missing_key_yields_401_and_does_not_call_upstream() {
    let mock = MockUpstream::start().await;
    // No OpenAI key configured.
    let h = harness(&mock, None, None);

    let resp = send(
        &h.state,
        post_json(
            "/v1/chat/completions",
            &json!({ "model": "gpt-4o-mini", "messages": [{ "role": "user", "content": "hi" }] }),
        ),
    )
    .await;

    assert_eq!(resp.status, 401);
    assert_eq!(resp.json()["error"]["type"], "authentication_error");
    assert_eq!(mock.calls(), 0);
}

#[tokio::test]
async fn forwards_bearer_key_upstream_only() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-secret-123456"), None);

    let resp = send(
        &h.state,
        post_json(
            "/v1/chat/completions",
            &json!({ "model": "gpt-4o-mini", "messages": [{ "role": "user", "content": "hi" }] }),
        ),
    )
    .await;
    assert_eq!(resp.status, 200);

    // The upstream received the bearer token …
    assert_eq!(
        mock.last_authorization().as_deref(),
        Some("Bearer sk-openai-secret-123456")
    );
    // … but the key never appears in the client-facing response.
    assert!(!resp.text().contains("sk-openai-secret-123456"));
}

#[tokio::test]
async fn forwards_request_body_verbatim() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-secret-123456"), None);

    let body = json!({
        "model": "gpt-4o",
        "messages": [{ "role": "user", "content": "hello" }],
        "temperature": 0.3,
        "top_p": 0.9,
        "presence_penalty": 0.1
    });
    let resp = send(&h.state, post_json("/v1/chat/completions", &body)).await;
    assert_eq!(resp.status, 200);

    // Safe mode forwards the body unchanged: every field is preserved.
    let seen = mock.last_body().unwrap();
    assert_eq!(seen, body);
}

#[tokio::test]
async fn response_body_is_forwarded_to_client() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-secret-123456"), None);

    let resp = send(
        &h.state,
        post_json(
            "/v1/chat/completions",
            &json!({ "model": "gpt-4o-mini", "messages": [{ "role": "user", "content": "hi" }] }),
        ),
    )
    .await;

    let body = resp.json();
    assert_eq!(body["object"], "chat.completion");
    assert_eq!(body["choices"][0]["message"]["content"], "mock answer");
    assert_eq!(body["usage"]["prompt_tokens"], 11);
}

#[tokio::test]
async fn streaming_is_forwarded_as_sse() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-secret-123456"), None);

    let resp = send(
        &h.state,
        post_json(
            "/v1/chat/completions",
            &json!({
                "model": "gpt-4o-mini",
                "stream": true,
                "messages": [{ "role": "user", "content": "hi" }]
            }),
        ),
    )
    .await;

    assert_eq!(resp.status, 200);
    assert_eq!(resp.content_type().as_deref(), Some("text/event-stream"));

    let text = resp.text();
    // The SSE frames are passed through unmodified, including the DONE sentinel.
    assert!(text.contains("Hello"));
    assert!(text.contains("world"));
    assert!(text.contains("[DONE]"));
}

#[tokio::test]
async fn non_streaming_records_actual_usage_in_telemetry() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-secret-123456"), None);

    let _ = send(
        &h.state,
        post_json(
            "/v1/chat/completions",
            &json!({ "model": "gpt-4o-mini", "messages": [{ "role": "user", "content": "hi" }] }),
        ),
    )
    .await;

    let summary = h.telemetry.summary().unwrap();
    assert_eq!(summary.total_requests, 1);
    // gpt-4o-mini: 11 in @ $0.15/Mtok + 22 out @ $0.60/Mtok
    //            = 1 (truncated) + 13 = 14 micro-USD (actual usage preferred).
    assert_eq!(summary.total_cost.as_micros(), 14);
}
