# Repository instructions for coding agents

These instructions apply to the entire SqueezeAT repository.

## Project goals

SqueezeAT is a local-first Rust gateway for OpenAI and Anthropic APIs. Preserve
its core priorities: request fidelity, provider compatibility, privacy,
correctness, and measured cost accounting. Prefer a small, focused change over
a broad refactor.

## Before editing

- Read the relevant crate code and tests before changing behavior.
- Read `README.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, and
  `SECURITY.md`.
- Follow existing module boundaries and provider-neutral abstractions.
- Do not assume that a request field is irrelevant to an upstream response.

## Rust rules

- Use the stable toolchain defined in `rust-toolchain.toml`.
- Keep code formatted and Clippy-clean.
- Avoid `unwrap()`, `expect()`, panics, unused code, and unnecessary
  dependencies, especially in production paths.
- Prefer explicit error propagation and checked conversions.
- Validate untrusted input and fail closed when safety is uncertain.

## Security invariants

- Never expose API keys in logs, errors, telemetry, responses, tests, or commits.
- Never store prompts or source code in telemetry.
- Preserve loopback binding by default and secret redaction.
- Keep raw provider request bodies verbatim when forwarding in safe mode.
- Cache only eligible deterministic requests. Cache identity must account for
  every provider-native request field that can affect the response.
- Never claim savings that have not been measured.

## Required verification

Before proposing a change, run:

```bash
bash scripts/check-format.sh
cargo check --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Report exact results. If the environment prevents a check from running, say so;
never imply that it passed.

## Pull requests

Keep each PR focused, add regression tests, update docs when behavior changes,
and complete the repository pull request template. Do not merge or deploy unless
the user explicitly asks.
