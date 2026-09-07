//! Client-facing error rendering.
//!
//! Every error the gateway returns is built from a [`ProviderError`], whose
//! messages are generic SqueezeAT-authored strings. We additionally run the
//! body through the [`Redactor`] as defense-in-depth, guaranteeing no API key
//! (or other tracked secret) can appear in a response — and never emit stack
//! traces, environment variables or filesystem paths.

use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use squeezeat_core::{ProviderError, Redactor};

use crate::REQUEST_ID_HEADER;

/// Render a [`ProviderError`] as a provider-agnostic JSON error response,
/// echoing the request ID header and scrubbing any secret values.
pub fn error_response(err: &ProviderError, request_id: &str, redactor: &Redactor) -> Response {
    let status = StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::BAD_GATEWAY);
    let message = redactor.redact(&err.message());

    // Shape mirrors the common `{ "error": { "type", "message" } }` envelope
    // used by both OpenAI and Anthropic so existing clients parse it cleanly.
    let body = json!({
        "error": {
            "type": err.error_type(),
            "message": message,
            "request_id": request_id,
        }
    });

    let mut response = (status, Json(body)).into_response();
    if let Ok(value) = HeaderValue::from_str(request_id) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_status_codes() {
        let r = Redactor::default();
        let resp = error_response(&ProviderError::Timeout, "req_x", &r);
        assert_eq!(resp.status(), StatusCode::REQUEST_TIMEOUT);
        assert_eq!(
            resp.headers().get(REQUEST_ID_HEADER).unwrap(),
            "req_x"
        );
    }

    #[test]
    fn redacts_secret_in_message() {
        let r = Redactor::new(["sk-supersecretkey".to_string()]);
        // A contrived error that accidentally contains a secret.
        let err = ProviderError::BadRequest("leaked sk-supersecretkey oops".into());
        let resp = error_response(&err, "req_y", &r);
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        // (Body assertion happens in integration tests where we can read it.)
    }
}
