//! Streaming passthrough with side-channel telemetry.
//!
//! [`MeteredStream`] wraps a provider's byte stream and forwards every chunk to
//! the client **unchanged** (no buffering, streaming semantics preserved). As
//! bytes flow past, an [`SseAccumulator`] parses provider-specific SSE events to
//! recover token usage — preferring the provider's *actual* usage when it is
//! present in the stream (Anthropic always includes it; OpenAI does when the
//! client sets `stream_options.include_usage`). When the stream ends (or the
//! client disconnects), one telemetry row is recorded.

use crate::SharedState;
use bytes::Bytes;
use futures::Stream;
use serde_json::Value;
use squeezeat_core::{ByteStream, ProviderError, ProviderKind};
use squeezeat_optimizer::TokenEstimator;
use squeezeat_telemetry::RequestRecord;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Instant;

/// Parses SSE chunks to accumulate response text and any actual usage numbers.
pub(crate) struct SseAccumulator {
    provider: ProviderKind,
    buffer: Vec<u8>,
    text: String,
    actual_input: Option<u64>,
    actual_output: Option<u64>,
}

impl SseAccumulator {
    fn new(provider: ProviderKind) -> Self {
        SseAccumulator {
            provider,
            buffer: Vec::new(),
            text: String::new(),
            actual_input: None,
            actual_output: None,
        }
    }

    /// Feed a raw chunk. Splits on newlines (a `\n` byte never occurs inside a
    /// UTF-8 multibyte sequence, so line splitting is safe on raw bytes).
    fn feed(&mut self, chunk: &[u8]) {
        self.buffer.extend_from_slice(chunk);
        while let Some(pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            self.process_line(line.trim());
        }
    }

    /// Process a final SSE line when the upstream closes without a trailing newline.
    fn finish(&mut self) {
        if !self.buffer.is_empty() {
            let line = String::from_utf8_lossy(&self.buffer).into_owned();
            self.process_line(line.trim());
            self.buffer.clear();
        }
    }

    fn process_line(&mut self, line: &str) {
        if line.is_empty() || line.starts_with(':') {
            return; // blank line or SSE comment
        }
        let payload = match line.strip_prefix("data:") {
            Some(rest) => rest.trim(),
            None => return, // `event:` / `id:` lines carry no JSON payload we need
        };
        if payload == "[DONE]" {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(payload) else {
            return;
        };
        match self.provider {
            ProviderKind::OpenAI => self.absorb_openai(&v),
            ProviderKind::Anthropic => self.absorb_anthropic(&v),
        }
    }

    fn absorb_openai(&mut self, v: &Value) {
        if let Some(choices) = v.get("choices").and_then(Value::as_array) {
            for c in choices {
                if let Some(t) = c.get("delta").and_then(|d| d.get("content")).and_then(Value::as_str)
                {
                    self.text.push_str(t);
                }
            }
        }
        if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
            if let Some(p) = u.get("prompt_tokens").and_then(Value::as_u64) {
                self.actual_input = Some(p);
            }
            if let Some(c) = u.get("completion_tokens").and_then(Value::as_u64) {
                self.actual_output = Some(c);
            }
        }
    }

    fn absorb_anthropic(&mut self, v: &Value) {
        match v.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                if let Some(u) = v.get("message").and_then(|m| m.get("usage")) {
                    if let Some(i) = u.get("input_tokens").and_then(Value::as_u64) {
                        self.actual_input = Some(i);
                    }
                    if let Some(o) = u.get("output_tokens").and_then(Value::as_u64) {
                        self.actual_output = Some(o);
                    }
                }
            }
            Some("content_block_delta") => {
                if let Some(t) = v.get("delta").and_then(|d| d.get("text")).and_then(Value::as_str) {
                    self.text.push_str(t);
                }
            }
            Some("message_delta") => {
                if let Some(o) = v
                    .get("usage")
                    .and_then(|u| u.get("output_tokens"))
                    .and_then(Value::as_u64)
                {
                    self.actual_output = Some(o);
                }
            }
            _ => {}
        }
    }
}

/// A stream adapter that forwards bytes verbatim while metering usage for
/// telemetry. Records exactly one telemetry row on completion or drop.
pub(crate) struct MeteredStream {
    inner: ByteStream,
    acc: SseAccumulator,
    state: SharedState,
    request_id: String,
    provider: ProviderKind,
    model: String,
    est_input: u64,
    start: Instant,
    status: u16,
    recorded: bool,
}

impl MeteredStream {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        inner: ByteStream,
        state: SharedState,
        request_id: String,
        provider: ProviderKind,
        model: String,
        est_input: u64,
        status: u16,
    ) -> Self {
        MeteredStream {
            inner,
            acc: SseAccumulator::new(provider),
            state,
            request_id,
            provider,
            model,
            est_input,
            start: Instant::now(),
            status,
            recorded: false,
        }
    }

    fn finalize(&mut self) {
        if self.recorded {
            return;
        }
        self.recorded = true;

        self.acc.finish();
        let est_output = self.state.estimator.estimate_text_tokens(&self.acc.text);
        let input_tokens = self.acc.actual_input.unwrap_or(self.est_input);
        let output_tokens = self.acc.actual_output.unwrap_or(est_output);
        let has_actual = self.acc.actual_output.is_some();

        let estimated_cost = self
            .state
            .pricing
            .cost(self.provider, &self.model, self.est_input, est_output);
        let actual_cost = if has_actual {
            self.state
                .pricing
                .cost(self.provider, &self.model, input_tokens, output_tokens)
        } else {
            squeezeat_pricing::Money::ZERO
        };

        let latency_ms = self.start.elapsed().as_millis() as u64;

        // Structured log: identifiers + metrics only, never prompt text/secrets.
        tracing::info!(
            request_id = %self.request_id,
            provider = %self.provider,
            model = %self.model,
            input_tokens,
            output_tokens,
            stream = true,
            status = self.status,
            latency_ms,
            "request complete"
        );

        let record = RequestRecord {
            request_id: self.request_id.clone(),
            timestamp: crate::now_unix(),
            provider: self.provider,
            model: self.model.clone(),
            input_tokens,
            output_tokens,
            estimated_cost_micros: estimated_cost.as_micros(),
            actual_cost_micros: actual_cost.as_micros(),
            cache_hit: false,
            latency_ms,
            status: self.status,
        };
        if let Err(e) = self.state.telemetry.record(&record) {
            tracing::warn!(request_id = %self.request_id, error = %e, "failed to record telemetry");
        }
    }
}

impl Stream for MeteredStream {
    type Item = Result<Bytes, ProviderError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // All fields are Unpin, so we can safely project through get_mut().
        let this = self.get_mut();
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(bytes))) => {
                this.acc.feed(&bytes);
                Poll::Ready(Some(Ok(bytes)))
            }
            Poll::Ready(Some(Err(e))) => {
                this.finalize();
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                this.finalize();
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for MeteredStream {
    fn drop(&mut self) {
        // Records if the client disconnected before the stream completed.
        self.finalize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_processes_final_openai_event_without_newline() {
        let mut acc = SseAccumulator::new(ProviderKind::OpenAI);
        acc.feed(
            br#"data: {"choices":[{"delta":{"content":"tail"}}],"usage":{"prompt_tokens":7,"completion_tokens":3}}"#,
        );

        assert!(acc.text.is_empty());
        assert_eq!(acc.actual_output, None);

        acc.finish();

        assert_eq!(acc.text, "tail");
        assert_eq!(acc.actual_input, Some(7));
        assert_eq!(acc.actual_output, Some(3));
    }

    #[test]
    fn finish_does_not_reprocess_a_line_terminated_by_newline() {
        let mut acc = SseAccumulator::new(ProviderKind::OpenAI);
        acc.feed(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}],\"usage\":{\"completion_tokens\":2}}\n",
        );

        acc.finish();

        assert_eq!(acc.text, "done");
        assert_eq!(acc.actual_output, Some(2));
    }
}
