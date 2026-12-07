# Contributing to SqueezeAT

Thank you for helping improve SqueezeAT. Contributions should keep the gateway
safe, predictable, privacy-preserving, and honest about measured savings.

## Before you start

1. Read the [Code of Conduct](CODE_OF_CONDUCT.md) and [Security Policy](SECURITY.md).
2. Search existing issues and pull requests before starting duplicate work.
3. For substantial changes, open an issue first to agree on the design.
4. Keep pull requests focused. Avoid bundling unrelated refactors.

## Development setup

Requirements:

- Rust stable toolchain (the repository toolchain file installs `rustfmt` and `clippy`).
- Git.
- Optional: Docker / Visual Studio Code Dev Containers.

Clone and enter the repository:

```bash
git clone https://github.com/rjaysolamo/SqueezeAT.git
cd SqueezeAT
```

Fetch dependencies and build:

```bash
cargo fetch --locked
cargo build --workspace --locked
```

A ready-to-use Dev Container is available in `.devcontainer/`.

## Required checks

Run these commands before opening a pull request:

```bash
bash scripts/check-format.sh
cargo check --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

`bash scripts/check-format.sh` checks only changed Rust files against `origin/main`, so legacy formatting elsewhere does not force unrelated changes. Run `cargo fmt --all` to format the complete workspace when intentionally doing a formatting pass.

Equivalent Cargo aliases are available:

```bash
bash scripts/check-format.sh
cargo check-workspace
cargo clippy-workspace
cargo test-workspace
```

For dependency vulnerability checks, install `cargo-audit` and run:

```bash
cargo install cargo-audit --locked
cargo audit --deny warnings
```

Do not claim a check passed unless you ran it and observed a successful exit.

## Rust conventions

- Follow the surrounding code style and keep changes as small as practical.
- Prefer explicit types and provider-neutral abstractions where they fit.
- Return errors instead of panicking in production paths; avoid `unwrap()`,
  `expect()`, and unchecked assumptions.
- Avoid unused code, unnecessary abstractions, and blanket lint suppressions.
- Validate untrusted input and fail closed when correctness or safety is unclear.
- Add focused unit or integration tests for behavior changes.
- Keep dependencies minimal; explain why a new dependency is needed.
- Keep `Cargo.lock` in sync when dependency resolution changes.

## Security and privacy invariants

- Never log, store in telemetry, return, or commit API keys and credentials.
- Never add real API keys, personal data, prompts, or source code to tests,
  fixtures, issue reports, or pull requests.
- Use mock upstreams; tests must not require real provider credentials.
- Preserve verbatim provider request forwarding unless an explicitly documented
  optimization is enabled.
- Cache only requests proven safe to cache. Include every response-affecting
  input in cache identity; uncertain requests must bypass the cache.
- Never report estimated savings as actual savings.

If you discover a vulnerability, do not open a public issue. Follow
[SECURITY.md](SECURITY.md).

## Pull request process

1. Create a focused branch from `main`.
2. Make the smallest complete change that solves the problem.
3. Add or update tests and documentation.
4. Run all required checks above.
5. Complete the pull request template, including actual verification results.
6. Explain compatibility, security, and operational impact.
7. Respond to review feedback with follow-up commits.

Use conventional commit prefixes where practical, for example:

- `fix(cache): include all request parameters in cache keys`
- `feat(providers): add provider implementation`
- `test(gateway): cover upstream timeout handling`
- `docs: clarify local configuration`
- `ci: add workspace quality checks`

## What makes a good contribution?

We especially welcome improvements to cache correctness, provider compatibility,
streaming, privacy-preserving telemetry, configuration validation, test coverage,
documentation, and developer experience.

A contribution must not claim cost or quality improvements without reproducible
measurements. Prefer correctness and reliability over aggressive token reduction.

## License

By submitting a contribution, you agree that it is provided under the
repository's MIT license.
