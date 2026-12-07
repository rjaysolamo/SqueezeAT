//! `squeezeat-cache` — a provider-aware response cache abstraction.
//!
//! The MVP ships an in-memory [`InMemoryCache`] behind the [`Cache`] trait so a
//! persistent backend (sqlite, redis, …) can be added later without touching
//! callers.
//!
//! Cache keys hash the complete provider-native request body. This prevents
//! response-affecting parameters unknown to the neutral analysis model from
//! being accidentally omitted. Provider identity is included for isolation.
//!
//! Crucially, [`CacheKey::for_request`] refuses to build a key for requests that
//! carry tool traffic or non-deterministic sampling — coding agents depend on
//! live external state (file contents, terminal output, tool results), so those
//! requests are never served from cache.

use serde_json::{Value, json};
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
            Some(0.0) => {}
            _ => return None,
        }

        // Hash the original provider-native body, not only the subset of fields
        // represented by LlmRequest. New provider parameters must not silently
        // share cache entries with requests that have different semantics.
        // serde_json::Map uses deterministic key ordering by default.
        let canonical = json!({
            "provider": req.provider.as_str(),
            "request": &req.raw,
        });

        let mut hasher = Sha256::new();
        hasher.update(canonical.to_string().as_bytes());
        let digest = hasher.finalize();
        Some(CacheKey(format!("{}:{:x}", req.provider.as_str(), digest)))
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
    fn get(&self, key: &CacheKey) -> Option<CachedResponse>;
    fn set(&self, key: CacheKey, response: CachedResponse);
    fn invalidate(&self, key: &CacheKey);
    fn clear(&self);
    fn len(&self) -> usize;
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
        self.map.lock().ok()?.get(key.as_str()).cloned()
    }

    fn set(&self, key: CacheKey, response: CachedResponse) {
        if let Ok(mut map) = self.map.lock() {
            map.insert(key.0, response);
        }
    }

    fn invalidate(&self, key: &CacheKey) {
        if let Ok(mut map) = self.map.lock() {
            map.remove(key.as_str());
        }
    }

    fn clear(&self) {
        if let Ok(mut map) = self.map.lock() {
            map.clear();
        }
    }

    fn len(&self) -> usize {
        self.map.lock().map_or(0, |map| map.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use squeezeat_core::ProviderKind;
    use std::sync::Arc;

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
    fn response_affecting_parameters_produce_distinct_keys() {
        let base = json!({
            "model": "m",
            "temperature": 0.0,
            "messages": [{ "role": "user", "content": "hello" }]
        });
        let baseline = LlmRequest::from_openai_json(base.clone()).unwrap();
        let baseline_key = CacheKey::for_request(&baseline).unwrap();

        let variants = [
            json!({ "top_p": 0.5 }),
            json!({ "stop": ["END"] }),
            json!({ "presence_penalty": 0.5 }),
            json!({ "frequency_penalty": 0.5 }),
            json!({ "seed": 42 }),
            json!({ "response_format": { "type": "json_object" } }),
            json!({ "logit_bias": { "123": 1 } }),
        ];

        for parameter in variants {
            let mut request = base.clone();
            let request_object = request.as_object_mut().unwrap();
            for (key, value) in parameter.as_object().unwrap() {
                request_object.insert(key.clone(), value.clone());
            }
            let parsed = LlmRequest::from_openai_json(request).unwrap();
            let key = CacheKey::for_request(&parsed).unwrap();
            assert_ne!(
                baseline_key, key,
                "parameter changed cache key: {parameter}"
            );
        }
    }

    #[test]
    fn tool_and_streaming_requests_are_not_cached() {
        let streaming = LlmRequest::from_openai_json(json!({
            "model": "m", "temperature": 0.0, "stream": true,
            "messages": [{ "role": "user", "content": "x" }]
        }))
        .unwrap();
        assert!(CacheKey::for_request(&streaming).is_none());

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
        assert!(cache.get(&key).is_none());

        cache.set(
            key.clone(),
            CachedResponse {
                status: 200,
                body: json!({"ok": true}),
            },
        );
        assert!(cache.get(&key).is_some());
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

    #[test]
    fn poisoned_lock_disables_cache_without_panicking() {
        let cache = Arc::new(InMemoryCache::new());
        let poisoned = Arc::clone(&cache);
        let _ = std::thread::spawn(move || {
            let _guard = poisoned
                .map
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            panic!("poison cache lock for test");
        })
        .join();

        let key = CacheKey::for_request(&deterministic_request(ProviderKind::OpenAI)).unwrap();
        assert!(cache.get(&key).is_none());
        cache.set(
            key.clone(),
            CachedResponse {
                status: 200,
                body: json!({"ok": true}),
            },
        );
        cache.invalidate(&key);
        cache.clear();
        assert_eq!(cache.len(), 0);
        assert!(cache.is_empty());
    }
}
