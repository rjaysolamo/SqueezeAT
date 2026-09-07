//! Security tests. These assert SqueezeAT's core promise: the user's API keys
//! stay local and are used *only* for the outbound provider call.
//!
//! We verify keys never appear in:
//! * client-facing success responses,
//! * client-facing error responses,
//! * the streamed body,
//! * telemetry (the SQLite store keeps only metadata; no body/headers/keys).

mod common;

use common::*;
use serde_json::json;

const OPENAI_KEY: &str = "sk-openai-TOPSECRET-abcdef123456";
const ANTHROPIC_KEY: &str = "sk-ant-TOPSECRET-abcdef123456";

#[tokio::test]
async fn api_key_never_in_success_response() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some(OPENAI_KEY), Some(ANTHROPIC_KEY));

    let resp = send(
        &h.state,
        post_json(
            "/v1/chat/completions",
            &json!({ "model": "gpt-4o-mini", "messages": [{ "role": "user", "content": "hi" }] }),
        ),
    )
    .await;

    assert_eq!(resp.status, 200);
    let text = resp.text();
    assert!(!text.contains(OPENAI_KEY));
    assert!(!text.contains(ANTHROPIC_KEY));

    // And the key is not present in any response header either.
    for (_, value) in resp.headers.iter() {
        let v = value.to_str().unwrap_or("");
        assert!(!v.contains(OPENAI_KEY));
        assert!(!v.contains(ANTHROPIC_KEY));
    }
}

#[tokio::test]
async fn api_key_never_in_error_response() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some(OPENAI_KEY), None);

    // Force an upstream 429 error path.
    let resp = send(
        &h.state,
        post_json(
            "/v1/chat/completions",
            &json!({ "model": "trigger-429", "messages": [{ "role": "user", "content": "hi" }] }),
        ),
    )
    .await;

    assert_eq!(resp.status, 429);
    assert!(!resp.text().contains(OPENAI_KEY));
}

#[tokio::test]
async fn api_key_never_in_streamed_body() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some(OPENAI_KEY), None);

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
    assert!(!resp.text().contains(OPENAI_KEY));
}

#[tokio::test]
async fn api_key_never_enters_telemetry() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some(OPENAI_KEY), Some(ANTHROPIC_KEY));

    // Drive a couple of requests through both providers.
    let _ = send(
        &h.state,
        post_json(
            "/v1/chat/completions",
            &json!({ "model": "gpt-4o-mini", "messages": [{ "role": "user", "content": "hi" }] }),
        ),
    )
    .await;
    let _ = send(
        &h.state,
        post_json(
            "/v1/messages",
            &json!({
                "model": "claude-3-5-sonnet",
                "max_tokens": 64,
                "messages": [{ "role": "user", "content": "hi" }]
            }),
        ),
    )
    .await;

    // The telemetry summary is metadata only; assert nothing serialises a key.
    let summary = h.telemetry.summary().unwrap();
    let rendered = format!("{summary:?}");
    assert!(!rendered.contains(OPENAI_KEY));
    assert!(!rendered.contains(ANTHROPIC_KEY));
    assert!(!rendered.contains("TOPSECRET"));
    assert_eq!(summary.total_requests, 2);
}

#[tokio::test]
async fn redactor_debug_never_prints_secrets() {
    // The Redactor is seeded with the provider keys; even its Debug output
    // must not reveal them.
    let redactor = squeezeat_core::Redactor::new([OPENAI_KEY.to_string()]);
    let dbg = format!("{redactor:?}");
    assert!(!dbg.contains(OPENAI_KEY));
    assert!(dbg.contains("secret"));
}
