//! Gateway-level integration tests: health, routing, invalid requests,
//! provider errors and request-ID propagation.

mod common;

use common::*;
use serde_json::json;

#[tokio::test]
async fn health_reports_configured_providers() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-test-key"), None);

    let resp = send(&h.state, get("/health")).await;
    assert_eq!(resp.status, 200);

    let body = resp.json();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["service"], "squeezeat");
    assert_eq!(body["providers"]["openai"], true);
    assert_eq!(body["providers"]["anthropic"], false);
    // Every response carries a request id.
    assert!(resp.request_id().is_some());
}

#[tokio::test]
async fn invalid_json_body_yields_400() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-test-key"), None);

    let resp = send(&h.state, post_raw("/v1/chat/completions", "not json{")).await;
    assert_eq!(resp.status, 400);
    assert_eq!(resp.json()["error"]["type"], "invalid_request_error");
    // The mock upstream must never have been contacted.
    assert_eq!(mock.calls(), 0);
}

#[tokio::test]
async fn missing_model_field_yields_400() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-test-key"), None);

    let body = json!({ "messages": [{ "role": "user", "content": "hi" }] });
    let resp = send(&h.state, post_json("/v1/chat/completions", &body)).await;
    assert_eq!(resp.status, 400);
    assert_eq!(mock.calls(), 0);
}

#[tokio::test]
async fn upstream_error_status_is_propagated() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-test-key"), None);

    // The mock returns 429 for this sentinel model.
    let body = json!({
        "model": "trigger-429",
        "messages": [{ "role": "user", "content": "hi" }]
    });
    let resp = send(&h.state, post_json("/v1/chat/completions", &body)).await;
    assert_eq!(resp.status, 429);
    assert_eq!(mock.calls(), 1);
}

#[tokio::test]
async fn inbound_request_id_is_echoed() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-test-key"), None);

    let mut req = post_json(
        "/v1/chat/completions",
        &json!({ "model": "gpt-4o-mini", "messages": [{ "role": "user", "content": "hi" }] }),
    );
    req.headers_mut().insert(
        squeezeat_gateway::REQUEST_ID_HEADER,
        axum::http::HeaderValue::from_static("req_client_supplied_123"),
    );

    let resp = send(&h.state, req).await;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.request_id().as_deref(), Some("req_client_supplied_123"));
}

#[tokio::test]
async fn generated_request_id_is_present_when_not_supplied() {
    let mock = MockUpstream::start().await;
    let h = harness(&mock, Some("sk-openai-test-key"), None);

    let resp = send(
        &h.state,
        post_json(
            "/v1/chat/completions",
            &json!({ "model": "gpt-4o-mini", "messages": [{ "role": "user", "content": "hi" }] }),
        ),
    )
    .await;
    let id = resp.request_id().expect("request id header present");
    assert!(id.starts_with("req_"));
}
