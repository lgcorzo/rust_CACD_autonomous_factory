# Security Policy

## Supported Release Policy

Security fixes are applied to the active `main` branch of `lgcorzo/rust_CACD_autonomous_factory`. Prior commits or unmaintained forks are not supported.

## Reporting a Vulnerability

**Do not open a public GitHub issue for security vulnerabilities.**

Private vulnerability reporting is enabled on this repository via **GitHub Security Advisories**:

- **Private Reporting Channel**: <https://github.com/lgcorzo/rust_CACD_autonomous_factory/security/advisories/new>

### Information Expected in a Report

Please include:

1. Affected crate, file path, or component.
2. Clear description of the vulnerability and potential impact.
3. Minimal, reproducible proof-of-concept or reproduction steps.
4. Any suggested remediation or mitigation, if available.

## Response & Triage Process

- **Acknowledgement**: Reports are acknowledged within 72 hours via the GitHub Security Advisory thread.
- **Triage & Remediation**: Confirmed vulnerabilities are triaged by severity, patched on a private advisory branch, and verified with regression tests before disclosure.
- **Coordinated Disclosure**: We follow coordinated disclosure. Public details and advisories are published only after a fix is merged to `main` or a mitigation is available.

## Scope

### In Scope

- Workspace crates (`factory-core`, `factory-domain`, `factory-application`, `factory-infrastructure`, `factory-mcp-server`).
- Kubernetes manifests, RBAC, and sandbox isolation configurations in this repository.
- GitHub Actions workflows and supply-chain configurations in this repository.

### Out of Scope

- Third-party upstream dependencies (report upstream, though dependency impact on this repository is in scope).
- Denial-of-service requiring privileged cluster admin access.
- Social engineering or physical attacks.
