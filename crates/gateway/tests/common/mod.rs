//! Shared test harness for the gateway integration tests.
//!
//! It provides:
//! * [`MockUpstream`] — a local server that speaks the OpenAI and Anthropic wire
//!   formats, records what it received (headers + body) and can emit SSE
//!   streams or error statuses on demand. This lets every test run **without a
//!   real API key** and lets us prove the key is forwarded upstream (only) while
//!   never appearing in client-facing responses.
//! * [`Harness`] — a real in-process gateway ([`build_router`]) wired to the
//!   mock via [`ProviderConfig`] base-URL overrides, using in-memory telemetry
//!   and cache so assertions can inspect measured state.
//! * request helpers built on `tower`'s `oneshot`, so no TCP port is needed for
//!   the gateway itself.

#![allow(dead_code)]

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Request, Response as HttpResponse, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use squeezeat_cache::InMemoryCache;
use squeezeat_gateway::{build_router, SharedState, REQUEST_ID_HEADER};
use squeezeat_optimizer::OptimizationMode;
use squeezeat_pricing::PricingEngine;
use squeezeat_providers::ProviderConfig;
use squeezeat_telemetry::Telemetry;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

/// Everything the mock upstream observed about the last request it received.
#[derive(Default, Clone)]
pub struct Captured {
    pub calls: usize,
    pub last_authorization: Option<String>,
    pub last_api_key: Option<String>,
    pub last_anthropic_version: Option<String>,
    pub last_body: Option<Value>,
}

#[derive(Clone)]
pub struct MockState {
    pub captured: Arc<Mutex<Captured>>,
}

/// A running mock upstream provider.
pub struct MockUpstream {
    pub addr: std::net::SocketAddr,
    pub state: MockState,
    handle: tokio::task::JoinHandle<()>,
}

impl MockUpstream {
    /// Start the mock on an ephemeral loopback port.
    pub async fn start() -> Self {
        let state = MockState {
            captured: Arc::new(Mutex::new(Captured::default())),
        };
        let app = Router::new()
            .route("/v1/chat/completions", post(openai_handler))
            .route("/v1/messages", post(anthropic_handler))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        MockUpstream {
            addr,
            state,
            handle,
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn calls(&self) -> usize {
        self.state.captured.lock().unwrap().calls
    }

    pub fn last_body(&self) -> Option<Value> {
        self.state.captured.lock().unwrap().last_body.clone()
    }

    pub fn last_authorization(&self) -> Option<String> {
        self.state.captured.lock().unwrap().last_authorization.clone()
    }

    pub fn last_api_key(&self) -> Option<String> {
        self.state.captured.lock().unwrap().last_api_key.clone()
    }

    pub fn last_anthropic_version(&self) -> Option<String> {
        self.state
            .captured
            .lock()
            .unwrap()
            .last_anthropic_version
            .clone()
    }
}

impl Drop for MockUpstream {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

async fn openai_handler(State(state): State<MockState>, headers: HeaderMap, body: Bytes) -> Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    {
        let mut c = state.captured.lock().unwrap();
        c.calls += 1;
        c.last_authorization = header_str(&headers, "authorization");
        c.last_body = Some(parsed.clone());
    }
    if parsed.get("model").and_then(Value::as_str) == Some("trigger-429") {
        return json_response(
            429,
            json!({ "error": { "type": "rate_limit_error", "message": "slow down" } }),
        );
    }
    if parsed.get("stream").and_then(Value::as_bool).unwrap_or(false) {
        return sse_response(openai_sse_chunks());
    }
    let model = parsed
        .get("model")
        .cloned()
        .unwrap_or_else(|| json!("gpt-4o-mini"));
    json_response(
        200,
        json!({
            "id": "chatcmpl-mock",
            "object": "chat.completion",
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "mock answer" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 11, "completion_tokens": 22, "total_tokens": 33 }
        }),
    )
}

async fn anthropic_handler(
    State(state): State<MockState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    {
        let mut c = state.captured.lock().unwrap();
        c.calls += 1;
        c.last_api_key = header_str(&headers, "x-api-key");
        c.last_anthropic_version = header_str(&headers, "anthropic-version");
        c.last_body = Some(parsed.clone());
    }
    if parsed.get("model").and_then(Value::as_str) == Some("trigger-429") {
        return json_response(
            429,
            json!({ "type": "error", "error": { "type": "rate_limit_error", "message": "slow down" } }),
        );
    }
    if parsed.get("stream").and_then(Value::as_bool).unwrap_or(false) {
        return sse_response(anthropic_sse_chunks());
    }
    let model = parsed
        .get("model")
        .cloned()
        .unwrap_or_else(|| json!("claude-3-5-sonnet"));
    json_response(
        200,
        json!({
            "id": "msg_mock",
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": [{ "type": "text", "text": "mock answer" }],
            "stop_reason": "end_turn",
            "usage": { "input_tokens": 11, "output_tokens": 22 }
        }),
    )
}

fn json_response(status: u16, body: Value) -> Response {
    let mut resp = (StatusCode::from_u16(status).unwrap(), body.to_string()).into_response();
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    resp
}

fn sse_response(chunks: Vec<String>) -> Response {
    let stream = futures::stream::iter(
        chunks
            .into_iter()
            .map(|c| Ok::<_, std::io::Error>(Bytes::from(c))),
    );
    let mut resp = HttpResponse::builder()
        .status(200)
        .body(Body::from_stream(stream))
        .unwrap();
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/event-stream"),
    );
    resp
}

/// A minimal but valid OpenAI SSE sequence, including a final usage chunk.
pub fn openai_sse_chunks() -> Vec<String> {
    vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n".into(),
        "data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\n\n".into(),
        "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":22}}\n\n".into(),
        "data: [DONE]\n\n".into(),
    ]
}

/// A minimal but valid Anthropic SSE event sequence with usage in
/// `message_start` and `message_delta`.
pub fn anthropic_sse_chunks() -> Vec<String> {
    vec![
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-3-5-sonnet\",\"usage\":{\"input_tokens\":11,\"output_tokens\":1}}}\n\n".into(),
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n".into(),
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" world\"}}\n\n".into(),
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":22}}\n\n".into(),
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
    ]
}

/// A gateway wired to the mock, with inspectable telemetry + cache.
pub struct Harness {
    pub state: SharedState,
    pub telemetry: Arc<Telemetry>,
    pub cache: Arc<InMemoryCache>,
}

/// Build a gateway harness. Pass `None` for a provider key to leave that
/// provider unconfigured (used by the authentication tests).
pub fn harness(mock: &MockUpstream, openai_key: Option<&str>, anthropic_key: Option<&str>) -> Harness {
    let telemetry = Arc::new(Telemetry::in_memory().unwrap());
    let cache = Arc::new(InMemoryCache::new());
    let cfg = ProviderConfig {
        openai_api_key: openai_key.map(str::to_string),
        anthropic_api_key: anthropic_key.map(str::to_string),
        openai_base_url: mock.base_url(),
        anthropic_base_url: mock.base_url(),
        ..ProviderConfig::default()
    };

    let state = SharedState::with_parts(
        &cfg,
        cache.clone(),
        PricingEngine::with_defaults(),
        telemetry.clone(),
        OptimizationMode::Safe,
    );
    Harness {
        state,
        telemetry,
        cache,
    }
}

/// The response of a gateway call: status, headers and the raw body bytes.
pub struct Received {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Received {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
    pub fn request_id(&self) -> Option<String> {
        self.headers
            .get(REQUEST_ID_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    }
    pub fn content_type(&self) -> Option<String> {
        self.headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    }
}

/// Drive one request through the gateway via `oneshot` (no port binding).
pub async fn send(state: &SharedState, req: Request<Body>) -> Received {
    let router = build_router(state.clone());
    let resp = router.oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    Received {
        status,
        headers,
        body,
    }
}

/// Build a `POST <uri>` JSON request.
pub fn post_json(uri: &str, body: &Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// Build a `POST <uri>` request with a raw (possibly invalid) body.
pub fn post_raw(uri: &str, body: &'static str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap()
}

/// Build a `GET <uri>` request.
pub fn get(uri: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}
