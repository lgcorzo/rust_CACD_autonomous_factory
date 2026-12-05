# Security & Infrastructure Review (Phase 4)

## Findings Summary

| ID | Severity | Component | Status |
|:---|:---|:---|:---|
| `SEC-001` | **HIGH** | `update_mission_status.rs`, `auditor.rs`, `rustant.rs` (`mission_id` validation) | **REMEDIATED** (on `audit/external-readiness`) |
| `SEC-002` | **MEDIUM** | `SECURITY.md` (default GitHub template) | **REMEDIATED** (on `audit/external-readiness`) |
| `SEC-003` | **LOW** | GitHub `main` ruleset `14971179` (`required_approving_review_count: 0`) | **ACCEPTED / DOCUMENTED** (solo-owner repo) |
| `SEC-004` | **INFORMATIONAL** | `gVisor` (`runsc`) isolation (`FR-008` / `CTRL-02`) | **TESTED** (kept `TESTED` until `AUD-010` closes) |

## Detailed Findings

### `SEC-001` — Unvalidated `mission_id` Across Trust Boundaries
- **Severity**: HIGH
- **Affected Component**: `crates/factory-mcp-server/src/tools/update_mission_status.rs`, `crates/factory-application/src/agents/auditor.rs`, `crates/factory-application/src/agents/rustant.rs`
- **Evidence**: `update_mission_status.rs` only rejected `/`, `\`, and `..`, allowing Markdown injection, HTML injection, control characters, Unicode spoofing, and unbounded lengths.
- **Impact**: Markdown/HTML injection in status reports, log injection, and unsafe URL/path interpolation.
- **Remediation**: Implemented strict ASCII allowlist (`validate_mission_id`) and single-pass `sanitize_markdown_table_field` in `crates/factory-core/src/security/mission_id.rs` and enforced at all three boundaries.
- **Verification Status**: **CI-VERIFIED** (unit tests in `factory-core` and `factory-mcp-server`).

### `SEC-002` — Default GitHub `SECURITY.md` Template
- **Severity**: MEDIUM
- **Affected Component**: `SECURITY.md`
- **Evidence**: Contained fictional `5.1.x` / `4.0.x` version table and no private reporting channel.
- **Remediation**: Replaced with project-specific policy pointing to GitHub Security Advisories (`enabled: true`).
- **Verification Status**: **IMPLEMENTED**.

### `SEC-003` — Zero Required Approving Reviews on `main`
- **Severity**: LOW
- **Affected Component**: GitHub Ruleset `14971179` on `main`
- **Evidence**: `required_approving_review_count: 0`, `bypass_actors: []`, `deletion` and `non_fast_forward` enabled.
- **Impact**: A single maintainer can approve/merge a PR without a second reviewer.
- **Remediation**: Documented as an explicit solo-maintainer limitation; Vertex 4 HITL still prohibits autonomous agent merges.
- **Verification Status**: **RUNTIME-OBSERVED** (via GitHub API).

### `SEC-004` — `gVisor` (`runsc`) Isolation Qualification
- **Severity**: INFORMATIONAL
- **Affected Component**: `SandboxDriver` / Kubernetes runtime
- **Evidence**: `FR-008` / `CTRL-02`
- **Verification Status**: Kept `TESTED` until `AUD-010` closes; no third-party compliance certification is claimed.
