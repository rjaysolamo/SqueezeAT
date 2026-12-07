## What and why

<!-- Describe the problem and how this change addresses it. Link related issues. -->

## Changes

- 

## Verification

<!-- List exact commands and results. Do not claim checks that were not run. -->

- [ ] `bash scripts/check-format.sh`
- [ ] `cargo check --workspace --locked`
- [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] `cargo test --workspace --locked`

## Security and compatibility

- [ ] No secrets, credentials, prompts, or private user data are logged or persisted.
- [ ] Provider request/response behavior remains compatible, or breaking changes are documented.
- [ ] New behavior has focused tests.

## Checklist

- [ ] I followed `CONTRIBUTING.md`.
- [ ] I updated documentation where needed.
- [ ] I did not include unrelated changes.
