//! `squeezeat-gateway` — the local Axum server that ties SqueezeAT together.
//!
//! Responsibilities:
//! * bind to `127.0.0.1` by default (never public unless explicitly configured),
//! * assign every request an `X-SqueezeAT-Request-ID`,
//! * run the conservative optimization pipeline (auth → detect → analyze →
//!   estimate → cache → optimize(no-op) → provider → response → telemetry),
//! * forward requests verbatim to the right provider, preserving streaming,
//! * record privacy-preserving telemetry.
//!
//! # Security invariants enforced here
//! * API keys live only in [`squeezeat_providers::ProviderConfig`]; the gateway
//!   never logs, serializes or returns them.
//! * Errors returned to clients are constructed from generic text (see
//!   [`error`]); no stack traces, env vars or filesystem paths leak out.

pub mod error;
pub mod routes;
mod stream;

use squeezeat_cache::{Cache, InMemoryCache};
use squeezeat_core::Redactor;
use squeezeat_optimizer::{HeuristicEstimator, OptimizationMode};
use squeezeat_pricing::PricingEngine;
use squeezeat_providers::{ProviderConfig, ProviderRegistry};
use squeezeat_telemetry::Telemetry;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Default bind address — loopback only. SqueezeAT is local-first and is never
/// exposed publicly unless the operator explicitly overrides `SQUEEZEAT_HOST`.
pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 8080;
/// Header carrying the per-request correlation ID.
pub const REQUEST_ID_HEADER: &str = "X-SqueezeAT-Request-ID";

/// Fully-resolved gateway configuration.
#[derive(Clone)]
pub struct GatewayConfig {
    pub host: String,
    pub port: u16,
    pub optimization_mode: OptimizationMode,
    pub database_path: String,
    pub log_directive: String,
    pub providers: ProviderConfig,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        GatewayConfig {
            host: DEFAULT_HOST.to_string(),
            port: DEFAULT_PORT,
            optimization_mode: OptimizationMode::Safe,
            database_path: default_database_path(),
            log_directive: "info".to_string(),
            providers: ProviderConfig::default(),
        }
    }
}

impl GatewayConfig {
    /// Build configuration from environment variables:
    /// `SQUEEZEAT_HOST`, `SQUEEZEAT_PORT`, `SQUEEZEAT_OPTIMIZATION_MODE`,
    /// `SQUEEZEAT_DATABASE`, `SQUEEZEAT_LOG`, plus the provider keys/URLs.
    pub fn from_env() -> Self {
        let mut cfg = GatewayConfig::default();
        if let Ok(host) = std::env::var("SQUEEZEAT_HOST") {
            if !host.trim().is_empty() {
                cfg.host = host;
            }
        }
        if let Ok(port) = std::env::var("SQUEEZEAT_PORT") {
            if let Ok(p) = port.trim().parse::<u16>() {
                cfg.port = p;
            }
        }
        if let Ok(mode) = std::env::var("SQUEEZEAT_OPTIMIZATION_MODE") {
            if let Some(m) = OptimizationMode::parse(&mode) {
                cfg.optimization_mode = m;
            }
        }
        if let Ok(db) = std::env::var("SQUEEZEAT_DATABASE") {
            if !db.trim().is_empty() {
                cfg.database_path = db;
            }
        }
        if let Ok(log) = std::env::var("SQUEEZEAT_LOG") {
            if !log.trim().is_empty() {
                cfg.log_directive = log;
            }
        }
        cfg.providers = ProviderConfig::from_env();
        cfg
    }

    /// The resolved socket address.
    pub fn socket_addr(&self) -> Result<SocketAddr, String> {
        let ip: IpAddr = self
            .host
            .parse()
            .map_err(|_| format!("invalid SQUEEZEAT_HOST: '{}'", self.host))?;
        Ok(SocketAddr::new(ip, self.port))
    }

    /// Whether the resolved bind address is non-loopback (i.e. potentially
    /// exposed to the network). Used to emit a prominent warning.
    pub fn is_public_bind(&self) -> bool {
        match self.host.parse::<IpAddr>() {
            Ok(ip) => !ip.is_loopback(),
            Err(_) => false,
        }
    }
}

/// The default telemetry DB path (`$HOME/.squeezeat/squeezeat.db`, or the CWD
/// as a fallback).
pub fn default_database_path() -> String {
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return format!("{home}/.squeezeat/squeezeat.db");
        }
    }
    "squeezeat.db".to_string()
}

/// Current unix time in seconds (used for telemetry timestamps).
pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Shared, cheaply-cloneable application state passed to every handler.
#[derive(Clone)]
pub struct SharedState(Arc<AppState>);

/// The inner application state.
pub struct AppState {
    pub providers: ProviderRegistry,
    pub cache: Arc<dyn Cache>,
    pub pricing: PricingEngine,
    pub estimator: HeuristicEstimator,
    pub telemetry: Arc<Telemetry>,
    pub redactor: Redactor,
    pub optimization_mode: OptimizationMode,
    pub has_openai: bool,
    pub has_anthropic: bool,
}

impl std::ops::Deref for SharedState {
    type Target = AppState;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl SharedState {
    /// Construct application state from configuration, opening the telemetry DB.
    pub fn new(config: &GatewayConfig) -> Result<Self, String> {
        // Ensure the DB directory exists (best-effort).
        if let Some(parent) = std::path::Path::new(&config.database_path).parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let telemetry = Telemetry::open(&config.database_path)
            .map_err(|_| "failed to open telemetry database".to_string())?;

        Ok(Self::with_parts(
            &config.providers,
            Arc::new(InMemoryCache::new()),
            PricingEngine::with_defaults(),
            Arc::new(telemetry),
            config.optimization_mode,
        ))
    }

    /// Construct state from explicit parts (used by tests to inject an
    /// in-memory telemetry store and custom cache).
    pub fn with_parts(
        providers_cfg: &ProviderConfig,
        cache: Arc<dyn Cache>,
        pricing: PricingEngine,
        telemetry: Arc<Telemetry>,
        optimization_mode: OptimizationMode,
    ) -> Self {
        let registry = ProviderRegistry::from_config(providers_cfg);
        let has_openai = registry.has_openai();
        let has_anthropic = registry.has_anthropic();
        SharedState(Arc::new(AppState {
            providers: registry,
            cache,
            pricing,
            estimator: HeuristicEstimator::default(),
            telemetry,
            redactor: Redactor::new(providers_cfg.secret_values()),
            optimization_mode,
            has_openai,
            has_anthropic,
        }))
    }
}

/// Initialize tracing/logging honoring the `SQUEEZEAT_LOG` directive. Safe to
/// call more than once (subsequent calls are ignored).
pub fn init_tracing(directive: &str) {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_new(directive).unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = fmt().with_env_filter(filter).with_target(false).try_init();
}

/// Build the Axum router with shared state.
pub fn build_router(state: SharedState) -> axum::Router {
    routes::router(state)
}

/// Start the gateway and serve until Ctrl-C.
pub async fn serve(config: GatewayConfig) -> Result<(), String> {
    let addr = config.socket_addr()?;

    if config.is_public_bind() {
        tracing::warn!(
            host = %config.host,
            "SqueezeAT is binding to a NON-LOOPBACK address; the proxy may be reachable from your network"
        );
    }

    let state = SharedState::new(&config)?;

    tracing::info!(
        %addr,
        optimization_mode = config.optimization_mode.as_str(),
        openai = state.has_openai,
        anthropic = state.has_anthropic,
        "SqueezeAT gateway starting"
    );

    let router = build_router(state);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("failed to bind {addr}: {e}"))?;

    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|e| format!("server error: {e}"))?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutdown signal received; stopping gateway");
}

/// Generate a fresh request ID (`req_<uuid-v4-simple>`).
pub fn new_request_id() -> String {
    format!("req_{}", uuid::Uuid::new_v4().simple())
}
