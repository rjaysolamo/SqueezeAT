# SqueezeAT instructions

- Read `AGENTS.md` and `CONTRIBUTING.md` before making changes.
- Keep Rust changes small, provider-neutral, and consistent with surrounding code.
- Preserve raw provider request forwarding and API compatibility.
- Never log or persist API keys, prompts, or source code.
- Cache only deterministic, tool-free, non-streaming requests. Include the full
  provider-native request in cache identity so new parameters cannot collide.
- Add regression tests for behavior changes.
- Avoid `unwrap()`, `expect()`, panics, unused code, and unnecessary dependencies.
- Run formatting, workspace check, Clippy with warnings denied, and workspace
  tests using the exact commands in `AGENTS.md`.
- Do not claim checks passed unless their exit status was successful.
