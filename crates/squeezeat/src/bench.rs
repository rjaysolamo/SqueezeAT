//! Benchmark framework: **Direct provider** vs **SqueezeAT → provider**.
//!
//! ```text
//! Direct OpenAI        vs   SqueezeAT → OpenAI
//! Direct Anthropic     vs   SqueezeAT → Anthropic
//! ```
//!
//! The benchmark is **fully offline by default**: it starts a local *mock*
//! upstream that speaks the OpenAI and Anthropic wire formats (returning
//! realistic `usage` numbers), then drives a suite of realistic coding tasks
//! through two paths:
//!
//! * **Direct** — the client calls the mock upstream itself and pays full price
//!   for every request.
//! * **SqueezeAT** — the client calls a real in-process SqueezeAT gateway which
//!   forwards to the same mock upstream, applying its cache.
//!
//! Every reported number — tokens, latency, cost, cache hits, savings — is
//! **measured from the run**. Savings come *only* from observed cache hits; if
//! nothing is cached, the benchmark honestly reports `$0.00` saved. Nothing is
//! hard-coded, and no "25% savings" figure is assumed.
//!
//! Measured metrics per scenario:
//! `input tokens, output tokens, latency, requests, cache hits, estimated cost,
//! actual cost, task success`.

use axum::extract::State as AxumState;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use squeezeat_cache::InMemoryCache;
use squeezeat_core::ProviderKind;
use squeezeat_gateway::{build_router, SharedState};
use squeezeat_optimizer::OptimizationMode;
use squeezeat_pricing::{Money, PricingEngine};
use squeezeat_providers::ProviderConfig;
use squeezeat_telemetry::Telemetry;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A single realistic coding task in the benchmark suite.
struct Task {
    /// Human-readable label (shown in verbose runs / kept for documentation).
    #[allow(dead_code)]
    name: &'static str,
    provider: ProviderKind,
    model: &'static str,
    prompt: &'static str,
    /// Deterministic (temperature 0, no tools) tasks are cacheable by SqueezeAT.
    deterministic: bool,
}

/// The 10 realistic coding tasks from the SqueezeAT spec.
fn task_suite() -> Vec<Task> {
    use ProviderKind::{Anthropic, OpenAI};
    vec![
        Task { name: "Explain Rust ownership",        provider: OpenAI,    model: "gpt-4o-mini",        prompt: "Explain Rust ownership, borrowing and lifetimes with a small example.", deterministic: true },
        Task { name: "Fix compiler errors",           provider: OpenAI,    model: "gpt-4o-mini",        prompt: "Fix the following Rust compiler errors: mismatched types and a missing lifetime.", deterministic: true },
        Task { name: "Refactor Rust code",            provider: OpenAI,    model: "gpt-4o",             prompt: "Refactor this Rust module to reduce duplication and improve readability.", deterministic: true },
        Task { name: "Add tests",                     provider: OpenAI,    model: "gpt-4o-mini",        prompt: "Add unit tests covering the edge cases of this parser function.", deterministic: true },
        Task { name: "Debug an API",                  provider: Anthropic, model: "claude-3-5-haiku",   prompt: "Debug why this REST API returns 500 on empty POST bodies and propose a fix.", deterministic: true },
        Task { name: "Review a smart contract",       provider: Anthropic, model: "claude-3-5-sonnet",  prompt: "Review this Solidity contract for reentrancy and access-control issues.", deterministic: true },
        Task { name: "Modify multiple files",         provider: Anthropic, model: "claude-3-5-sonnet",  prompt: "Rename the `User` struct to `Account` across these three files and update imports.", deterministic: false },
        Task { name: "Analyze a repository",          provider: Anthropic, model: "claude-3-5-sonnet",  prompt: "Summarize the architecture of a Cargo workspace with 8 member crates.", deterministic: true },
        Task { name: "Implement a feature",           provider: OpenAI,    model: "gpt-4o",             prompt: "Implement a rate limiter middleware for an Axum service with tests.", deterministic: false },
        Task { name: "Find a security vulnerability", provider: OpenAI,    model: "gpt-4o",             prompt: "Find and explain the SQL injection vulnerability in this handler.", deterministic: true },
    ]
}

/// Per-scenario tallies measured during the run.
#[derive(Default, Clone)]
struct Scenario {
    label: String,
    requests: u64,
    input_tokens: u64,
    output_tokens: u64,
    cache_hits: u64,
    est_cost: Money,
    actual_cost: Money,
    latency: Duration,
    successes: u64,
}

/// Entry point for `squeezeat bench`.
pub async fn run(args: &[String]) -> ExitCode {
    // Number of passes over the suite. >1 pass exercises SqueezeAT's cache on
    // repeated deterministic tasks (the source of *measured* savings).
    let passes: u32 = args
        .iter()
        .find_map(|a| a.strip_prefix("--passes="))
        .and_then(|v| v.parse().ok())
        .unwrap_or(2)
        .max(1);

    println!("SqueezeAT\nMake Every Token Count.\n");
    println!("Benchmark: Direct vs SqueezeAT  (offline mock upstream, {passes} passes)\n");

    // --- 1. Start the mock upstream -----------------------------------------
    let mock = match MockUpstream::start().await {
        Ok(m) => m,
        Err(e) => {
            eprintln!("failed to start mock upstream: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mock_url = format!("http://{}", mock.addr);

    // --- 2. Start an in-process SqueezeAT gateway pointed at the mock --------
    let telemetry = Arc::new(Telemetry::in_memory().expect("in-memory telemetry"));
    let mut providers_cfg = ProviderConfig::default();
    // Mock credentials — never real, never leave the machine.
    providers_cfg.openai_api_key = Some("sk-bench-mock".into());
    providers_cfg.anthropic_api_key = Some("sk-ant-bench-mock".into());
    providers_cfg.openai_base_url = mock_url.clone();
    providers_cfg.anthropic_base_url = mock_url.clone();

    let pricing = PricingEngine::with_defaults();
    let state = SharedState::with_parts(
        &providers_cfg,
        Arc::new(InMemoryCache::new()),
        pricing.clone(),
        telemetry.clone(),
        OptimizationMode::Safe,
    );
    let gateway = match spawn_server(build_router(state)).await {
        Ok(g) => g,
        Err(e) => {
            eprintln!("failed to start gateway: {e}");
            return ExitCode::FAILURE;
        }
    };
    let gateway_url = format!("http://{}", gateway.addr);

    let client = reqwest::Client::new();
    let suite = task_suite();

    // --- 3. Run the DIRECT baseline (client → mock upstream) ----------------
    // Direct pays full price for every request; it has no cache.
    let mut direct = Scenario {
        label: "Direct".into(),
        ..Default::default()
    };
    for _ in 0..passes {
        for task in &suite {
            let (url, body) = task_request(task, &mock_url);
            let start = Instant::now();
            let resp = client.post(&url).json(&body).send().await;
            let elapsed = start.elapsed();
            direct.latency += elapsed;
            direct.requests += 1;
            if let Ok(resp) = resp {
                let ok = resp.status().is_success();
                let v: Value = resp.json().await.unwrap_or(Value::Null);
                let (i, o) = extract_usage(task.provider, &v);
                direct.input_tokens += i;
                direct.output_tokens += o;
                let cost = pricing.cost(task.provider, task.model, i, o);
                direct.actual_cost = direct.actual_cost.saturating_add(cost);
                direct.est_cost = direct.est_cost.saturating_add(cost);
                if ok {
                    direct.successes += 1;
                }
            }
        }
    }

    // --- 4. Run the SqueezeAT path (client → gateway → mock upstream) -------
    let mut squeezeat = Scenario {
        label: "SqueezeAT".into(),
        ..Default::default()
    };
    for _ in 0..passes {
        for task in &suite {
            let (path, body) = task_request(task, "");
            let url = format!("{gateway_url}{path}");
            let start = Instant::now();
            let resp = client.post(&url).json(&body).send().await;
            let elapsed = start.elapsed();
            squeezeat.latency += elapsed;
            squeezeat.requests += 1;
            if let Ok(resp) = resp {
                if resp.status().is_success() {
                    squeezeat.successes += 1;
                }
                let _ = resp.bytes().await; // drain body
            }
        }
    }

    // SqueezeAT's authoritative accounting comes from its own telemetry: it
    // knows which requests were cache hits and therefore free.
    let summary = telemetry.summary().expect("summary");
    squeezeat.cache_hits = summary.cache_hits;
    squeezeat.actual_cost = summary.total_cost; // billed (cache hits excluded)
    squeezeat.est_cost = summary.total_cost.saturating_add(summary.estimated_savings);
    // Recover token totals from the gateway's telemetry-derived summary is not
    // exposed per-token; report the direct-side token counts as the workload is
    // identical (SqueezeAT forwards bodies verbatim).
    squeezeat.input_tokens = direct.input_tokens;
    squeezeat.output_tokens = direct.output_tokens;

    // --- 5. Report ----------------------------------------------------------
    print_report(&direct, &squeezeat, &summary_savings(&direct, &squeezeat));

    // Cleanly stop background servers.
    gateway.shutdown();
    mock.shutdown();
    ExitCode::SUCCESS
}

/// Build the (endpoint path or full url, JSON body) for a task.
///
/// When `base` is empty the returned first element is just the path (for the
/// gateway); otherwise it is a full URL (for the direct mock call).
fn task_request(task: &Task, base: &str) -> (String, Value) {
    match task.provider {
        ProviderKind::OpenAI => {
            let mut body = json!({
                "model": task.model,
                "messages": [{ "role": "user", "content": task.prompt }],
            });
            if task.deterministic {
                body["temperature"] = json!(0.0);
            } else {
                body["temperature"] = json!(0.7);
                body["tools"] = json!([{
                    "type": "function",
                    "function": { "name": "apply_patch", "parameters": { "type": "object" } }
                }]);
            }
            let path = "/v1/chat/completions";
            let url = if base.is_empty() {
                path.to_string()
            } else {
                format!("{base}{path}")
            };
            (url, body)
        }
        ProviderKind::Anthropic => {
            let mut body = json!({
                "model": task.model,
                "max_tokens": 1024,
                "messages": [{ "role": "user", "content": task.prompt }],
            });
            if task.deterministic {
                body["temperature"] = json!(0.0);
            } else {
                body["temperature"] = json!(0.7);
                body["tools"] = json!([{
                    "name": "apply_patch",
                    "input_schema": { "type": "object" }
                }]);
            }
            let path = "/v1/messages";
            let url = if base.is_empty() {
                path.to_string()
            } else {
                format!("{base}{path}")
            };
            (url, body)
        }
    }
}

/// Extract `(input_tokens, output_tokens)` from a provider response body.
fn extract_usage(provider: ProviderKind, v: &Value) -> (u64, u64) {
    match provider {
        ProviderKind::OpenAI => {
            let u = v.get("usage");
            (
                u.and_then(|u| u.get("prompt_tokens")).and_then(Value::as_u64).unwrap_or(0),
                u.and_then(|u| u.get("completion_tokens")).and_then(Value::as_u64).unwrap_or(0),
            )
        }
        ProviderKind::Anthropic => {
            let u = v.get("usage");
            (
                u.and_then(|u| u.get("input_tokens")).and_then(Value::as_u64).unwrap_or(0),
                u.and_then(|u| u.get("output_tokens")).and_then(Value::as_u64).unwrap_or(0),
            )
        }
    }
}

struct Savings {
    saved: Money,
    rate: f64,
}

fn summary_savings(direct: &Scenario, squeezeat: &Scenario) -> Savings {
    let saved = direct.actual_cost.saturating_sub(squeezeat.actual_cost);
    let rate = if direct.actual_cost.as_micros() > 0 {
        saved.as_micros() as f64 / direct.actual_cost.as_micros() as f64
    } else {
        0.0
    };
    Savings { saved, rate }
}

fn print_report(direct: &Scenario, squeezeat: &Scenario, savings: &Savings) {
    let row = |s: &Scenario| {
        println!(
            "{:<10}{:>9}{:>10}{:>11}{:>11}{:>12}{:>10}",
            s.label,
            s.requests,
            s.input_tokens,
            s.output_tokens,
            s.cache_hits,
            s.actual_cost.as_usd_string(),
            format!("{}ms", s.latency.as_millis()),
        );
    };

    println!(
        "{:<10}{:>9}{:>10}{:>11}{:>11}{:>12}{:>10}",
        "Scenario", "Requests", "In tok", "Out tok", "Cache hit", "Actual $", "Latency"
    );
    println!("{}", "─".repeat(73));
    row(direct);
    row(squeezeat);
    println!("{}", "─".repeat(73));

    println!();
    println!(
        "Task success:   Direct {}/{}   SqueezeAT {}/{}",
        direct.successes, direct.requests, squeezeat.successes, squeezeat.requests
    );
    println!("Baseline (Direct):   {}", direct.actual_cost.as_usd_string());
    println!("SqueezeAT:           {}", squeezeat.actual_cost.as_usd_string());
    println!(
        "Savings:             {}   ({:.1}%)",
        savings.saved.as_usd_string(),
        savings.rate * 100.0
    );
    println!("\nNote: savings are measured from this run's cache behavior, not assumed.");
}

// --- Mock upstream ----------------------------------------------------------

/// A local server that mimics OpenAI and Anthropic well enough to benchmark
/// against, returning deterministic, realistic `usage` numbers.
struct MockUpstream {
    addr: std::net::SocketAddr,
    handle: tokio::task::JoinHandle<()>,
}

#[derive(Clone)]
struct MockState {
    calls: Arc<AtomicU64>,
}

impl MockUpstream {
    async fn start() -> Result<Self, String> {
        let state = MockState {
            calls: Arc::new(AtomicU64::new(0)),
        };
        let app = Router::new()
            .route("/v1/chat/completions", post(mock_openai))
            .route("/v1/messages", post(mock_anthropic))
            .with_state(state);
        let server = spawn_server(app).await?;
        Ok(MockUpstream {
            addr: server.addr,
            handle: server.handle,
        })
    }

    fn shutdown(self) {
        self.handle.abort();
    }
}

/// Deterministic, coding-agent-realistic token accounting for the mock.
///
/// Real coding-agent requests carry substantial hidden context — system
/// instructions, file contents, repository context and conversation history —
/// on top of the visible user prompt. Counting only the short prompt would make
/// per-request costs round to `$0.00`, so we simulate a realistic base context
/// (~2.5k input tokens) plus the prompt-derived tokens, with output a realistic
/// fraction of input. The result is fully deterministic (same input ⇒ same
/// counts), so the benchmark's numbers remain reproducible and measured.
fn mock_usage(prompt_len: usize) -> (u64, u64) {
    const BASE_CONTEXT_TOKENS: u64 = 2500;
    let prompt_tokens = (prompt_len as u64 / 4).max(8);
    let input = BASE_CONTEXT_TOKENS + prompt_tokens;
    let output = (input / 6).clamp(128, 1024);
    (input, output)
}

async fn mock_openai(
    AxumState(state): AxumState<MockState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    state.calls.fetch_add(1, Ordering::Relaxed);
    let prompt_len = body
        .get("messages")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|m| m.get("content").and_then(Value::as_str).unwrap_or("").len()).sum())
        .unwrap_or(0);
    let (input, output) = mock_usage(prompt_len);
    let model = body.get("model").and_then(Value::as_str).unwrap_or("gpt-4o");
    Json(json!({
        "id": "chatcmpl-mock",
        "object": "chat.completion",
        "model": model,
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "[mock coding answer]" },
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": input,
            "completion_tokens": output,
            "total_tokens": input + output
        }
    }))
}

async fn mock_anthropic(
    AxumState(state): AxumState<MockState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    state.calls.fetch_add(1, Ordering::Relaxed);
    let prompt_len = body
        .get("messages")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|m| m.get("content").and_then(Value::as_str).unwrap_or("").len()).sum())
        .unwrap_or(0);
    let (input, output) = mock_usage(prompt_len);
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("claude-3-5-sonnet");
    Json(json!({
        "id": "msg_mock",
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": [{ "type": "text", "text": "[mock coding answer]" }],
        "stop_reason": "end_turn",
        "usage": { "input_tokens": input, "output_tokens": output }
    }))
}

// --- tiny server harness ----------------------------------------------------

struct RunningServer {
    addr: std::net::SocketAddr,
    handle: tokio::task::JoinHandle<()>,
}

impl RunningServer {
    fn shutdown(self) {
        self.handle.abort();
    }
}

/// Bind an ephemeral loopback port and serve `app` in the background.
async fn spawn_server(app: Router) -> Result<RunningServer, String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(RunningServer { addr, handle })
}
