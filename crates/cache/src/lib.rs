//! `squeezeat-cache` — a provider-aware response cache abstraction.
//!
//! The MVP ships an in-memory [`InMemoryCache`] behind the [`Cache`] trait so a
//! persistent backend (sqlite, redis, …) can be added later without touching
//! callers.
//!
//! # Safety of caching for coding agents
//! Cache keys are *deterministic* and *provider-isolated*: they hash the
//! provider, model, system prompt, full message history, tool definitions and
//! the generation parameters that change meaning (temperature, max_tokens).
//! Two different providers therefore never collide even for byte-identical
//! bodies.
//!
//! Crucially, [`CacheKey::for_request`] refuses to build a key for requests that
//! carry tool traffic or non-deterministic sampling — coding agents depend on
//! live external state (file contents, terminal output, tool results), so those
//! requests are never served from cache.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use squeezeat_core::LlmRequest;
use std::collections::HashMap;
use std::sync::Mutex;

/// A deterministic, provider-scoped cache key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey(String);

impl CacheKey {
    /// Build a cache key from a request, or return `None` if the request must
    /// not be cached.
    ///
    /// Requests are considered non-cacheable when they:
    /// * are streaming (handled separately, and typically unique),
    /// * carry tool definitions or tool results (depend on external state), or
    /// * use non-zero / unset temperature (non-deterministic sampling).
    pub fn for_request(req: &LlmRequest) -> Option<CacheKey> {
        if req.stream || req.has_tool_traffic() || !req.tools.is_empty() {
            return None;
        }
        // Only cache deterministic requests (temperature explicitly 0).
        match req.temperature {
            Some(t) if t == 0.0 => {}
            _ => return None,
        }

        let messages: Vec<Value> = req
            .messages
            .iter()
            .map(|m| json!({ "role": m.role, "content": m.content }))
            .collect();

        // A canonical, order-stable document over everything that changes meaning.
        let canonical = json!({
            "provider": req.provider.as_str(),
            "model": req.model,
            "system": req.system,
            "messages": messages,
            "max_tokens": req.max_tokens,
            "temperature": req.temperature,
        });

        let mut hasher = Sha256::new();
        hasher.update(canonical.to_string().as_bytes());
        let digest = hasher.finalize();
        // Provider prefix guarantees cross-provider isolation even on collision.
        Some(CacheKey(format!(
            "{}:{:x}",
            req.provider.as_str(),
            digest
        )))
    }

    /// The raw key string (safe to log: it is a hash, contains no prompt text).
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A cached provider response body (verbatim JSON) plus the status code.
#[derive(Debug, Clone)]
pub struct CachedResponse {
    pub status: u16,
    pub body: Value,
}

/// Provider-aware cache abstraction.
pub trait Cache: Send + Sync {
    /// Look up a cached response.
    fn get(&self, key: &CacheKey) -> Option<CachedResponse>;
    /// Store a response.
    fn set(&self, key: CacheKey, response: CachedResponse);
    /// Remove a single entry.
    fn invalidate(&self, key: &CacheKey);
    /// Remove every entry.
    fn clear(&self);
    /// Number of live entries (used by tests / stats).
    fn len(&self) -> usize;
    /// Convenience: whether the cache is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A simple thread-safe in-memory cache.
#[derive(Default)]
pub struct InMemoryCache {
    map: Mutex<HashMap<String, CachedResponse>>,
}

impl InMemoryCache {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Cache for InMemoryCache {
    fn get(&self, key: &CacheKey) -> Option<CachedResponse> {
        self.map.lock().unwrap().get(key.as_str()).cloned()
    }

    fn set(&self, key: CacheKey, response: CachedResponse) {
        self.map.lock().unwrap().insert(key.0, response);
    }

    fn invalidate(&self, key: &CacheKey) {
        self.map.lock().unwrap().remove(key.as_str());
    }

    fn clear(&self) {
        self.map.lock().unwrap().clear();
    }

    fn len(&self) -> usize {
        self.map.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use squeezeat_core::ProviderKind;

    fn deterministic_request(provider: ProviderKind) -> LlmRequest {
        let raw = json!({
            "model": "m",
            "temperature": 0.0,
            "messages": [{ "role": "user", "content": "hello" }]
        });
        match provider {
            ProviderKind::OpenAI => LlmRequest::from_openai_json(raw).unwrap(),
            ProviderKind::Anthropic => LlmRequest::from_anthropic_json(raw).unwrap(),
        }
    }

    #[test]
    fn keys_are_deterministic() {
        let a = CacheKey::for_request(&deterministic_request(ProviderKind::OpenAI)).unwrap();
        let b = CacheKey::for_request(&deterministic_request(ProviderKind::OpenAI)).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn providers_are_isolated() {
        let openai = CacheKey::for_request(&deterministic_request(ProviderKind::OpenAI)).unwrap();
        let anthropic =
            CacheKey::for_request(&deterministic_request(ProviderKind::Anthropic)).unwrap();
        assert_ne!(openai, anthropic);
        assert!(openai.as_str().starts_with("openai:"));
        assert!(anthropic.as_str().starts_with("anthropic:"));
    }

    #[test]
    fn tool_and_streaming_requests_are_not_cached() {
        // streaming
        let streaming = LlmRequest::from_openai_json(json!({
            "model": "m", "temperature": 0.0, "stream": true,
            "messages": [{ "role": "user", "content": "x" }]
        }))
        .unwrap();
        assert!(CacheKey::for_request(&streaming).is_none());

        // tool definitions present
        let with_tools = LlmRequest::from_openai_json(json!({
            "model": "m", "temperature": 0.0,
            "messages": [{ "role": "user", "content": "x" }],
            "tools": [{ "type": "function", "function": { "name": "f", "parameters": {} } }]
        }))
        .unwrap();
        assert!(CacheKey::for_request(&with_tools).is_none());
    }

    #[test]
    fn nonzero_temperature_is_not_cached() {
        let req = LlmRequest::from_openai_json(json!({
            "model": "m", "temperature": 0.7,
            "messages": [{ "role": "user", "content": "x" }]
        }))
        .unwrap();
        assert!(CacheKey::for_request(&req).is_none());
    }

    #[test]
    fn hit_miss_invalidate_clear() {
        let cache = InMemoryCache::new();
        let key = CacheKey::for_request(&deterministic_request(ProviderKind::OpenAI)).unwrap();
        assert!(cache.get(&key).is_none()); // miss

        cache.set(
            key.clone(),
            CachedResponse {
                status: 200,
                body: json!({"ok": true}),
            },
        );
        assert!(cache.get(&key).is_some()); // hit
        assert_eq!(cache.len(), 1);

        cache.invalidate(&key);
        assert!(cache.get(&key).is_none());

        cache.set(
            key,
            CachedResponse {
                status: 200,
                body: json!({}),
            },
        );
        cache.clear();
        assert!(cache.is_empty());
    }
}
