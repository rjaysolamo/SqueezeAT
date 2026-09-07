//! HTTP routes and the per-request optimization pipeline.
//!
//! ```text
//! Request → Authentication → Provider Detection → Request Analysis
//!         → Token Estimation → Cache Lookup → Optimization (no-op, safe)
//!         → Provider → Response → Telemetry
//! ```
//!
//! Endpoints:
//! * `GET  /health`              — liveness + which providers are configured.
//! * `POST /v1/chat/completions` — OpenAI-style clients → [`OpenAIProvider`].
//! * `POST /v1/messages`         — Anthropic-style clients → [`AnthropicProvider`].
//!
//! The provider is chosen by the *endpoint*, so an Anthropic request is never
//! converted into an OpenAI request (or vice-versa). The client's body is
//! forwarded verbatim; SqueezeAT only measures around it.

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use squeezeat_cache::{CacheKey, CachedResponse};
use squeezeat_core::{LlmRequest, LlmResponse, Provider, ProviderError, ProviderKind};
use squeezeat_optimizer::TokenEstimator;
use squeezeat_telemetry::RequestRecord;
use std::sync::Arc;
use std::time::Instant;

use crate::error::error_response;
use crate::stream::MeteredStream;
use crate::{new_request_id, now_unix, SharedState, REQUEST_ID_HEADER};

/// Build the router with all routes and shared state.
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/chat/completions", post(openai_chat_completions))
        .route("/v1/messages", post(anthropic_messages))
        .with_state(state)
}

/// `GET /health` — reports liveness and which providers are configured. Never
/// reveals key values, only booleans.
async fn health(State(state): State<SharedState>) -> Response {
    let body = json!({
        "status": "ok",
        "service": "squeezeat",
        "version": env!("CARGO_PKG_VERSION"),
        "optimization_mode": state.optimization_mode.as_str(),
        "providers": {
            "openai": state.has_openai,
            "anthropic": state.has_anthropic,
        }
    });
    let request_id = new_request_id();
    let mut resp = (StatusCode::OK, Json(body)).into_response();
    insert_request_id(resp.headers_mut(), &request_id);
    resp
}

/// `POST /v1/chat/completions` — OpenAI path.
async fn openai_chat_completions(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    handle(state, headers, body, ProviderKind::OpenAI).await
}

/// `POST /v1/messages` — Anthropic path.
async fn anthropic_messages(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    handle(state, headers, body, ProviderKind::Anthropic).await
}

/// The shared pipeline for both providers.
async fn handle(
    state: SharedState,
    headers: HeaderMap,
    body: axum::body::Bytes,
    provider_kind: ProviderKind,
) -> Response {
    // --- Request ID (honor an inbound one, else mint a fresh id) -------------
    let request_id = inbound_request_id(&headers).unwrap_or_else(new_request_id);

    // --- Parse + analyze -----------------------------------------------------
    let parsed: Result<LlmRequest, ProviderError> = serde_json::from_slice::<Value>(&body)
        .map_err(|_| ProviderError::BadRequest("request body is not valid JSON".into()))
        .and_then(|json| match provider_kind {
            ProviderKind::OpenAI => LlmRequest::from_openai_json(json),
            ProviderKind::Anthropic => LlmRequest::from_anthropic_json(json),
        });

    let request = match parsed {
        Ok(r) => r,
        Err(e) => return error_response(&e, &request_id, &state.redactor),
    };

    // --- Authentication / provider resolution --------------------------------
    let provider = match state.providers.get(provider_kind) {
        Ok(p) => p,
        Err(e) => return error_response(&e, &request_id, &state.redactor),
    };

    // --- Token estimation (measurement) --------------------------------------
    let est_input = state.estimator.estimate_input_tokens(&request);

    tracing::info!(
        request_id = %request_id,
        provider = %provider_kind,
        model = %request.model,
        stream = request.stream,
        est_input_tokens = est_input,
        optimization_mode = state.optimization_mode.as_str(),
        "request received"
    );

    // --- Streaming vs non-streaming ------------------------------------------
    // NOTE: `optimization_mode = safe` means the body is forwarded unchanged.
    if request.stream {
        stream_path(state, provider, request, request_id, est_input).await
    } else {
        buffered_path(state, provider, request, request_id, est_input).await
    }
}

/// Non-streaming path: cache lookup → forward → record telemetry.
async fn buffered_path(
    state: SharedState,
    provider: Arc<dyn Provider>,
    request: LlmRequest,
    request_id: String,
    est_input: u64,
) -> Response {
    let provider_kind = request.provider;
    let model = request.model.clone();
    let start = Instant::now();

    // --- Cache lookup (only for safely-cacheable requests) -------------------
    let cache_key = CacheKey::for_request(&request);
    if let Some(key) = &cache_key {
        if let Some(hit) = state.cache.get(key) {
            let latency_ms = start.elapsed().as_millis() as u64;
            // A cache hit avoids the estimated cost; record it as savings.
            let est_output = state.estimator.estimate_output_tokens(&request);
            let estimated_cost =
                state
                    .pricing
                    .cost(provider_kind, &model, est_input, est_output);
            record_telemetry(
                &state,
                &request_id,
                provider_kind,
                &model,
                est_input,
                est_output,
                estimated_cost.as_micros(),
                0,
                true,
                latency_ms,
                hit.status,
            );
            tracing::info!(request_id = %request_id, cache_key = key.as_str(), "cache hit");
            return provider_json_response(hit.status, &hit.body, &request_id);
        }
    }

    // --- Forward to provider -------------------------------------------------
    let result = provider.chat(request).await;
    let latency_ms = start.elapsed().as_millis() as u64;

    match result {
        Ok(resp) => {
            finalize_buffered(&state, &request_id, est_input, latency_ms, &resp, cache_key);
            provider_json_response(resp.status, &resp.raw, &request_id)
        }
        Err(e) => {
            // Record the failed attempt (no cost, upstream status).
            record_telemetry(
                &state,
                &request_id,
                provider_kind,
                &model,
                est_input,
                0,
                0,
                0,
                false,
                latency_ms,
                e.status_code(),
            );
            tracing::warn!(
                request_id = %request_id,
                status = e.status_code(),
                error_type = e.error_type(),
                "upstream request failed"
            );
            error_response(&e, &request_id, &state.redactor)
        }
    }
}

/// Compute usage/cost from a completed response, store cacheable results, and
/// record telemetry.
fn finalize_buffered(
    state: &SharedState,
    request_id: &str,
    est_input: u64,
    latency_ms: u64,
    resp: &LlmResponse,
    cache_key: Option<CacheKey>,
) {
    let success = (200..300).contains(&resp.status);

    // Prefer actual usage; fall back to the estimate for input tokens.
    let (input_tokens, output_tokens, has_actual) = match resp.usage {
        Some(u) => (u.input_tokens, u.output_tokens, true),
        None => (est_input, 0, false),
    };

    let estimated_cost = state
        .pricing
        .cost(resp.provider, &resp.model, est_input, output_tokens);
    let actual_cost = if has_actual {
        state
            .pricing
            .cost(resp.provider, &resp.model, input_tokens, output_tokens)
    } else {
        squeezeat_pricing::Money::ZERO
    };

    record_telemetry(
        state,
        request_id,
        resp.provider,
        &resp.model,
        input_tokens,
        output_tokens,
        estimated_cost.as_micros(),
        actual_cost.as_micros(),
        false,
        latency_ms,
        resp.status,
    );

    tracing::info!(
        request_id = %request_id,
        provider = %resp.provider,
        model = %resp.model,
        input_tokens,
        output_tokens,
        actual_usage = has_actual,
        status = resp.status,
        latency_ms,
        "request complete"
    );

    // Only cache successful, safely-cacheable responses.
    if success {
        if let Some(key) = cache_key {
            state.cache.set(
                key,
                CachedResponse {
                    status: resp.status,
                    body: resp.raw.clone(),
                },
            );
        }
    }
}

/// Streaming path: forward the provider byte stream verbatim while metering.
async fn stream_path(
    state: SharedState,
    provider: Arc<dyn Provider>,
    request: LlmRequest,
    request_id: String,
    est_input: u64,
) -> Response {
    let provider_kind = request.provider;
    let model = request.model.clone();

    match provider.chat_stream(request).await {
        Ok(stream_resp) => {
            let status = StatusCode::from_u16(stream_resp.status).unwrap_or(StatusCode::OK);
            let content_type = stream_resp.content_type.clone();

            let metered = MeteredStream::new(
                stream_resp.stream,
                state.clone(),
                request_id.clone(),
                provider_kind,
                model,
                est_input,
                stream_resp.status,
            );

            let mut response = Response::builder()
                .status(status)
                .body(Body::from_stream(metered))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());

            let headers = response.headers_mut();
            if let Ok(ct) = HeaderValue::from_str(&content_type) {
                headers.insert(axum::http::header::CONTENT_TYPE, ct);
            }
            insert_request_id(headers, &request_id);
            response
        }
        Err(e) => {
            record_telemetry(
                &state,
                &request_id,
                provider_kind,
                &model,
                est_input,
                0,
                0,
                0,
                false,
                0,
                e.status_code(),
            );
            tracing::warn!(
                request_id = %request_id,
                status = e.status_code(),
                "upstream stream failed to start"
            );
            error_response(&e, &request_id, &state.redactor)
        }
    }
}

// --- helpers ----------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn record_telemetry(
    state: &SharedState,
    request_id: &str,
    provider: ProviderKind,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    estimated_cost_micros: i64,
    actual_cost_micros: i64,
    cache_hit: bool,
    latency_ms: u64,
    status: u16,
) {
    let record = RequestRecord {
        request_id: request_id.to_string(),
        timestamp: now_unix(),
        provider,
        model: model.to_string(),
        input_tokens,
        output_tokens,
        estimated_cost_micros,
        actual_cost_micros,
        cache_hit,
        latency_ms,
        status,
    };
    if let Err(e) = state.telemetry.record(&record) {
        tracing::warn!(request_id = %request_id, error = %e, "failed to record telemetry");
    }
}

/// Build a JSON response preserving the upstream status and echoing the ID.
fn provider_json_response(status: u16, body: &Value, request_id: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut resp = (status, Json(body.clone())).into_response();
    insert_request_id(resp.headers_mut(), request_id);
    resp
}

/// Read an inbound request ID header, if the client supplied one and it is a
/// clean ASCII token (defends against header-injection in logs).
fn inbound_request_id(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(REQUEST_ID_HEADER)?.to_str().ok()?;
    let trimmed = raw.trim();
    let ok = !trimmed.is_empty()
        && trimmed.len() <= 128
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    ok.then(|| trimmed.to_string())
}

fn insert_request_id(headers: &mut HeaderMap, request_id: &str) {
    if let Ok(value) = HeaderValue::from_str(request_id) {
        headers.insert(REQUEST_ID_HEADER, value);
    }
}
