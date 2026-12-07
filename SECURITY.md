# Security Policy

## Supported versions

Security fixes are currently targeted at the latest version on the `main`
branch. Until a stable release policy is published, users should run the latest
available release and review release notes for security-related changes.

## Reporting a vulnerability

Please do **not** report security vulnerabilities in public issues or pull
requests.

Use GitHub's
[private vulnerability reporting](https://github.com/rjaysolamo/SqueezeAT/security/advisories/new)
to contact the maintainers privately. Include:

- A description of the vulnerability and its potential impact.
- Affected versions, components, and configuration.
- Reproduction steps or a proof of concept that does not expose real secrets.
- Any suggested mitigation, if known.

Do not include live API keys, credentials, private prompts, or personal data.

## Response

The maintainers will acknowledge reports as soon as practical, investigate
reproducibility and impact, and coordinate a fix and disclosure timeline with
the reporter. Please allow maintainers reasonable time to investigate before
public disclosure.

## Security expectations

SqueezeAT is local-first. Contributions must preserve secret redaction,
loopback-by-default binding, metadata-only telemetry, safe provider forwarding,
and conservative cache eligibility. Security checks in CI are automated
defense-in-depth and do not replace careful review.
