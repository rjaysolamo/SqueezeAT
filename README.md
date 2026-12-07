# SqueezeAT

**Make Every Token Count.**

SqueezeAT is a **local-first AI API cost-optimization gateway** for AI coding
agents. It runs on your machine, sits transparently between your agent and the
LLM providers (OpenAI, Anthropic), and works to reduce unnecessary API spend
while preserving coding-task quality.

```text
AI Coding Agent
       │
       ▼
┌─────────────────────┐
│      SqueezeAT      │
│   Local AI Gateway  │
│   127.0.0.1:8080    │
└──────────┬──────────┘
           │
      Optimization
           │
      ┌────┴────┐
      ▼         ▼
   OpenAI    Anthropic
      │         │
      ▼         ▼
   GPT API   Claude API
```

> **Status:** v0.1 MVP — a transparent, measuring proxy. In the default `safe`
> optimization mode SqueezeAT forwards your requests **unchanged** and only
> *measures* potential savings (tokens, cost, cache hits). It never silently
> rewrites your prompts.

---

## Table of Contents

1. [What is SqueezeAT?](#1-what-is-squeezeat)
2. [Why SqueezeAT?](#2-why-squeezeat)
3. [Architecture](#3-architecture)
4. [OpenAI support](#4-openai-support)
5. [Claude / Anthropic support](#5-claude--anthropic-support)
6. [Installation](#6-installation)
7. [Configuration](#7-configuration)
8. [Quick start](#8-quick-start)
9. [API endpoints](#9-api-endpoints)
10. [Security](#10-security)
11. [Optimization engine](#11-optimization-engine)
12. [Cost tracking](#12-cost-tracking)
13. [Benchmarking](#13-benchmarking)
14. [Development](#14-development)
15. [Testing](#15-testing)
16. [Roadmap](#16-roadmap)
17. [Contributing](#17-contributing)
18. [Project policies](#18-project-policies)
19. [License](#19-license)

---

## 1. What is SqueezeAT?

SqueezeAT is a small, fast Rust gateway that you run locally. Your AI coding
agent points at `http://127.0.0.1:8080` instead of `api.openai.com` or
`api.anthropic.com`. SqueezeAT then:

- **authenticates** the outbound request with *your* local API keys,
- **detects** the provider from the endpoint,
- **analyzes and measures** the request (token estimation),
- **checks a local cache** for safely-cacheable requests,
- **forwards** the request verbatim to the correct provider (streaming or not),
- **records** privacy-preserving telemetry (metadata only — never prompts).

It is provider-neutral by design: a small [`Provider`](crates/core/src/provider.rs)
trait plus a provider-neutral request/response vocabulary means new providers
(Google, OpenRouter, Mistral, local models, any OpenAI-compatible endpoint) can
be added without touching the gateway.

The core metric SqueezeAT optimizes for is:

```text
Cost per successful coding task
```

…not merely "tokens saved". A 50% token reduction is worthless if the agent
becomes unreliable.

## 2. Why SqueezeAT?

- **Local-first & private.** Your API keys never leave your machine. There is no
  SqueezeAT cloud service. The MVP works fully offline except for the outbound
  call to the LLM provider you configured.
- **Transparent by default.** `safe` mode forwards requests unchanged. You get
  measurement and caching without any risky prompt rewriting.
- **Honest accounting.** Savings are *measured*, never fabricated. If nothing
  has been optimized yet, SqueezeAT reports `Savings: $0.00`.
- **Coding-agent aware.** SqueezeAT understands that tool calls, tool results,
  file contents and terminal output depend on live external state, so it refuses
  to cache them blindly.
- **Built to grow.** Caching, context reduction, model routing and
  provider-specific optimizations are all first-class future levers — not just
  prompt compression.

## 3. Architecture

A Cargo workspace of small, focused crates:

```text
squeezeat/
├── crates/
│   ├── squeezeat/    # CLI binary: start, stats, health, version, config, bench
│   ├── gateway/      # Axum server, routes, streaming, per-request pipeline
│   ├── core/         # Provider trait + provider-neutral request/response types
│   ├── providers/    # OpenAIProvider, AnthropicProvider, config & registry
│   ├── optimizer/    # Token estimation, optimization mode, model-router trait
│   ├── cache/        # Provider-aware Cache trait + in-memory implementation
│   ├── pricing/      # Integer micro-USD Money + per-model PricingEngine
│   └── telemetry/    # Local SQLite metadata store + stats summary
├── migrations/
├── tests/
├── README.md
├── LICENSE
└── .gitignore
```

The per-request pipeline (implemented in
[`gateway/src/routes.rs`](crates/gateway/src/routes.rs)):

```text
Request
   │
   ▼
Authentication        (resolve provider key; 401 if unset)
   │
   ▼
Provider Detection    (endpoint decides OpenAI vs Anthropic)
   │
   ▼
Request Analysis      (parse to provider-neutral LlmRequest)
   │
   ▼
Token Estimation      (heuristic; clearly labelled as an estimate)
   │
   ▼
Cache Lookup          (only for safely-cacheable requests)
   │
   ▼
Optimization          (no-op in safe mode: forward unchanged)
   │
   ▼
Provider              (verbatim forward; streaming or buffered)
   │
   ▼
Response
   │
   ▼
Telemetry             (metadata only; prefers actual usage)
```

Provider abstraction:

```text
Provider (trait)
├── OpenAIProvider      → POST /v1/chat/completions
└── AnthropicProvider   → POST /v1/messages
```

## 4. OpenAI support

- Endpoint: `POST /v1/chat/completions`.
- Auth: `Authorization: Bearer $OPENAI_API_KEY` (added only on the outbound call).
- The client body is forwarded **verbatim**, so every OpenAI parameter you send
  (`temperature`, `top_p`, `tools`, `response_format`, …) is preserved.
- Because the base URL is configurable (`OPENAI_BASE_URL`), the same provider
  serves any **OpenAI-compatible** endpoint.
- Streaming uses standard SSE and is forwarded chunk-by-chunk (never buffered).
- Actual `usage` (`prompt_tokens` / `completion_tokens`) is preferred over
  estimates for accounting whenever the provider returns it.

## 5. Claude / Anthropic support

Anthropic is a **first-class provider**, not "OpenAI in disguise".

- Endpoint: `POST /v1/messages` (the official Anthropic Messages API shape).
- Auth headers set on the outbound call:

  ```text
  x-api-key: $ANTHROPIC_API_KEY
  anthropic-version: 2023-06-01
  content-type: application/json
  ```

- Anthropic-specific concepts are preserved end-to-end: `system` stays separate
  from `messages`, `max_tokens` is respected, and `tools` keep their
  `input_schema`; `tool_choice` and `stream` pass through untouched.
- Streaming correctly forwards Anthropic's event format (`message_start`,
  `content_block_delta`, `message_delta`, `message_stop`), and usage is read from
  `message_start` / `message_delta` for accounting.

An Anthropic request is **never** converted into an OpenAI request (or vice
versa). The provider-neutral `LlmRequest` is used for *analysis only*; the raw
body is what gets forwarded.

## 6. Installation

Prerequisites: a recent Rust toolchain (Rust 2024 edition).

```bash
git clone https://github.com/squeezeat/squeezeat
cd squeezeat
cargo build --release
```

This produces the CLI binary at `target/release/squeezeat`. That path is **not**
on your `PATH` yet, so typing `squeezeat start` in a fresh shell will fail with
`command not found`. Pick one of the following:

**Option A — install it onto your PATH (recommended):**

```bash
cargo install --path crates/squeezeat
# installs to ~/.cargo/bin/squeezeat
squeezeat version
```

If you still get `command not found`, `~/.cargo/bin` isn't on your `PATH`. Add it
(zsh shown; use your shell's rc file):

```bash
echo 'export PATH="$HOME/.cargo/bin:$PATH"' >> ~/.zshrc
source ~/.zshrc
```

**Option B — run from source without installing:**

```bash
cargo run -- start        # note the `--` before the subcommand
cargo run -- stats
```

**Option C — call the built binary by path:**

```bash
./target/release/squeezeat start
```

## 7. Configuration

All configuration is via environment variables. **Secrets are read from the
environment and never persisted, printed, or exposed.**

| Variable                      | Default                         | Purpose                                             |
| ----------------------------- | ------------------------------- | --------------------------------------------------- |
| `OPENAI_API_KEY`              | *(unset)*                       | OpenAI credential (outbound use only).              |
| `ANTHROPIC_API_KEY`           | *(unset)*                       | Anthropic credential (outbound use only).           |
| `SQUEEZEAT_HOST`              | `127.0.0.1`                     | Bind address. Loopback by default.                  |
| `SQUEEZEAT_PORT`              | `8080`                          | Bind port.                                          |
| `SQUEEZEAT_OPTIMIZATION_MODE` | `safe`                          | `safe` (forward unchanged) or `balanced` (reserved).|
| `SQUEEZEAT_DATABASE`          | `$HOME/.squeezeat/squeezeat.db` | SQLite telemetry path.                              |
| `SQUEEZEAT_LOG`               | `info`                          | Tracing filter (e.g. `debug`, `warn`).              |
| `OPENAI_BASE_URL`             | `https://api.openai.com`        | Override upstream (OpenAI-compatible endpoints).    |
| `ANTHROPIC_BASE_URL`          | `https://api.anthropic.com`     | Override upstream.                                  |

Example:

```bash
export OPENAI_API_KEY="sk-..."
export ANTHROPIC_API_KEY="sk-ant-..."
export SQUEEZEAT_HOST=127.0.0.1
export SQUEEZEAT_PORT=8080
export SQUEEZEAT_OPTIMIZATION_MODE=safe
```

## 8. Quick start

**Step 1 — provide your API keys.** SqueezeAT reads credentials from the
environment. You can either `export` them, or put them in a `.env` file.

Option 1 — export in your shell:

```bash
export OPENAI_API_KEY="sk-..."         # for OpenAI / OpenAI-compatible
export ANTHROPIC_API_KEY="sk-ant-..."  # for Anthropic / Claude
```

Option 2 — use a `.env` file (auto-loaded on startup). Copy the template and
fill in your key(s):

```bash
cp .env.example .env
# edit .env, e.g.  ANTHROPIC_API_KEY=sk-ant-...
```

SqueezeAT looks for `.env` in the current directory, then `~/.squeezeat/.env`.
**Real shell variables always win** over the file, and `.env` is git-ignored so
your keys stay local. You only need the key(s) for the provider(s) you actually
use; a provider with no key is reported as "not configured" and returns `401`
if called.

> **Keys are read once, at startup.** If SqueezeAT is already running and prints
> `Providers configured: OpenAI=false Anthropic=false`, it means no keys were
> exported in that shell. Stop it with **Ctrl-C**, `export` the keys, then start
> again. To make the keys permanent, add the `export` lines to `~/.zshrc` (or
> `~/.bashrc`) and open a new terminal.

Verify they're visible to SqueezeAT (this prints only `<set>` / `<unset>`, never
the secret value):

```bash
squeezeat config
```

**Step 2 — start the gateway:**

```bash
squeezeat start
```

Point an OpenAI-style client at it:

```bash
curl http://127.0.0.1:8080/v1/chat/completions \
  -H "content-type: application/json" \
  -d '{
    "model": "gpt-4o-mini",
    "messages": [{ "role": "user", "content": "Explain Rust ownership." }]
  }'
```

Point an Anthropic-style client at it:

```bash
curl http://127.0.0.1:8080/v1/messages \
  -H "content-type: application/json" \
  -d '{
    "model": "claude-3-5-sonnet",
    "max_tokens": 512,
    "system": "You are a precise coding assistant.",
    "messages": [{ "role": "user", "content": "Review this function." }]
  }'
```

See what it measured:

```bash
squeezeat stats
```

```text
SqueezeAT
Make Every Token Count.

Provider        Requests        Cost
──────────────────────────────────
OpenAI                82       $4.21
Anthropic             64       $5.82

Total                146      $10.03

Estimated savings           $2.87
Savings rate                 28.6%
Cache hit rate               18.2%
```

If nothing has been optimized yet, the numbers are honestly zero:

```text
Estimated savings            $0.00
Savings rate                  0.0%
Cache hit rate                0.0%
```

## 9. API endpoints

| Method | Path                   | Purpose                                            |
| ------ | ---------------------- | -------------------------------------------------- |
| `GET`  | `/health`              | Liveness + which providers are configured (booleans only). |
| `POST` | `/v1/chat/completions` | OpenAI-style requests → `OpenAIProvider`.          |
| `POST` | `/v1/messages`         | Anthropic-style requests → `AnthropicProvider`.    |

Every response carries a correlation header:

```text
X-SqueezeAT-Request-ID: req_<uuid>
```

If the client supplies a clean `X-SqueezeAT-Request-ID`, it is honored;
otherwise SqueezeAT mints one. The ID flows through gateway → optimizer →
provider → telemetry and appears in logs, but never contains secret data.

Errors are returned in a provider-compatible envelope:

```json
{ "error": { "type": "authentication_error", "message": "…", "request_id": "req_…" } }
```

SqueezeAT maps upstream and gateway conditions onto the expected HTTP statuses:
`400, 401, 403, 404, 408, 429, 500, 502, 503`.

## 10. Security

SqueezeAT's security model is simple: **your keys stay on your machine.**

```text
User machine
──────────────────────────────────
API key
   │
   ▼
SqueezeAT ── optimize / cache / measure / forward
   │
   ▼
LLM Provider
```

Guarantees enforced in code (and covered by tests):

- API keys are **never** sent to any SqueezeAT server (there isn't one),
  **never** stored in SQLite, **never** logged, **never** returned through the
  proxy, and **never** placed in telemetry or error messages.
- The server binds to `127.0.0.1` by default; binding to a non-loopback host
  emits a prominent warning.
- A defense-in-depth [`Redactor`](crates/core/src/redact.rs) scrubs known secret
  values from any string before it is logged or returned — and it deliberately
  has no secret-revealing `Debug` output.
- Errors never leak stack traces, environment variables, or filesystem paths.
- Telemetry stores **metadata only** — no prompts, no source code, no bodies.

## 11. Optimization engine

For v0.1 the optimization stage is intentionally **conservative**.

```text
                    SqueezeAT
                        │
        ┌───────────────┼────────────────┐
        ▼               ▼                ▼
   Compression       Caching        Model Routing
        │               │                │
        └───────────────┼────────────────┘
                        ▼
                 Lower API Cost
```

- **`optimization_mode = safe` (default):** the request body is forwarded
  **unchanged**. SqueezeAT only *measures* what could be saved.
- **Caching:** provider-aware and deterministic. A cache key hashes provider,
  model, system prompt, full message history, tools and the generation
  parameters that change meaning. Requests carrying tool traffic or
  non-deterministic sampling (`temperature != 0`) are **never** cached, because
  coding agents depend on live external state.
- **Model routing:** a [`ModelRouter`](crates/optimizer/src/pipeline.rs) trait
  exists for future simple→cheap / complex→premium routing. The default
  `NullRouter` never reroutes — automatic routing is **off** in v0.1.

The guiding rule: optimize for **minimum cost + same-or-better task quality**,
not maximum token reduction.

## 12. Cost tracking

- Money is represented as **integer micro-USD** ([`Money`](crates/pricing/src/lib.rs)).
  No floating point is used for financial accounting.
- Per-model prices live as **data**, not code, in the
  [`PricingEngine`](crates/pricing/src/lib.rs) (micro-USD per million tokens),
  with a longest-prefix fallback so dated snapshots (e.g. `gpt-4o-2024-08-06`)
  resolve to their base model. Unknown models cost `$0.00` rather than guessing.
- Token counts prefer the provider's **actual** reported usage; the heuristic
  [`TokenEstimator`](crates/optimizer/src/estimator.rs) is only a labelled
  fallback and is designed so model-specific tokenizers can be added later.
- Each request records: `request_id, timestamp, provider, model, input_tokens,
  output_tokens, estimated_cost, actual_cost, cache_hit, latency_ms, status`.

## 13. Benchmarking

SqueezeAT ships an offline benchmark framework that compares **Direct** vs
**SqueezeAT → provider**:

```bash
squeezeat bench            # default 2 passes over the suite
squeezeat bench --passes=3
```

It starts a local **mock upstream** (so it needs no real API key), then drives a
suite of 10 realistic coding tasks through two paths and reports measured
tokens, latency, requests, cache hits, and cost:

```text
1. Explain Rust ownership       6. Review a smart contract
2. Fix compiler errors          7. Modify multiple files
3. Refactor Rust code           8. Analyze a repository
4. Add tests                    9. Implement a feature
5. Debug an API                10. Find a security vulnerability
```

The target reference is:

```text
Baseline:   $1.00
SqueezeAT:  $0.75
Savings:      25%
```

…but this is an **experimentally measured** outcome. The benchmark derives
savings *only* from observed cache behavior in the run; nothing is hard-coded and
no "25%" figure is assumed. With caching disabled, it will honestly report
`$0.00` saved.

## 14. Development

```bash
cargo build --workspace --locked
cargo run -- start
cargo run -- stats
cargo run -- bench

# Required quality checks
bash scripts/check-format.sh
cargo check --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The changed-file formatting check is provided by `bash scripts/check-format.sh`.
Cargo aliases are available for workspace checks: `cargo check-workspace`,
`cargo clippy-workspace`, and `cargo test-workspace`. The stable Rust toolchain
file installs `rustfmt` and `clippy` automatically.

For dependency auditing, install `cargo-audit` with
`cargo install cargo-audit --locked`, then run `cargo security-audit`.

A VS Code Dev Container is provided in `.devcontainer/` with Rust tooling and
recommended extensions. Open the repository in a Dev Container to use it.

Workspace crate map (dependency direction flows toward `core`):

```text
squeezeat (bin) ──> gateway ──> providers ──> core
                       │           optimizer ─> core
                       │           cache ─────> core
                       │           pricing ───> core
                       └────────> telemetry ──> pricing, core
```

## 15. Testing

```bash
cargo test --workspace --locked
cargo test -p squeezeat-gateway --locked
```

Coverage today (all passing):

- **Gateway** — `/health`, invalid JSON → 400, missing `model` → 400, upstream
  error propagation, request-ID echo & generation.
- **OpenAI** — missing-key 401 (no upstream call), bearer forwarded upstream
  only, verbatim body forwarding, response forwarding, SSE streaming, actual
  usage recorded.
- **Anthropic** — missing-key 401, `x-api-key` + `anthropic-version` headers,
  `system`/`tools` preserved verbatim, Messages-API response handling, event
  streaming, actual usage recorded.
- **Cache** — hit/miss, deterministic keys, tool & non-deterministic requests
  not cached, provider isolation, measured savings on hits.
- **Security** — API keys never appear in success responses, error responses,
  streamed bodies, response headers, or telemetry; redactor never prints
  secrets.
- **Unit tests** — pricing (integer-exact money), telemetry summaries,
  estimator, optimization mode/router, cache keys, redactor.

All provider behavior is tested against a **mock upstream**, so the suite runs
with **no real API keys**.

## 16. Roadmap

v0.1 is a transparent, measuring proxy. Once the proxy + benchmark foundation is
solid, future work (behind explicit opt-in, measured against the benchmark)
includes:

- Duplicate file / repeated context detection
- Old conversation pruning & tool-output compression
- Irrelevant file removal & Git-aware context selection
- Semantic caching
- Model routing (simple → cheap, complex → premium)
- Additional providers: Google, OpenRouter, Mistral, local models
- Persistent cache backends and richer stats

None of these will ship until they demonstrably lower **cost per successful
coding task** without hurting reliability.

## 17. Contributing

Contributions are welcome. Read the [Contributor Guidelines](CONTRIBUTING.md)
before opening a pull request. Pull requests run automated formatting, workspace
checks, Clippy, tests, dependency review, and security workflows.

## 18. Project policies

- [Code of Conduct](CODE_OF_CONDUCT.md)
- [Security Policy](SECURITY.md) — includes private vulnerability reporting.

## 19. License

Licensed under the [MIT License](LICENSE).
