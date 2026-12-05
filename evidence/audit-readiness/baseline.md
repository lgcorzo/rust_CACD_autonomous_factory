# Audit Readiness Baseline (Phase 0)

- **Repository**: `lgcorzo/rust_CACD_autonomous_factory`
- **Baseline HEAD SHA**: `762e0bb83e9fe0072920d223b2e74cbd6c44a26e`
- **Branch**: `audit/external-readiness` (branched from `origin/main`)
- **Working Tree Status**: Clean at baseline (`762e0bb83e9fe0072920d223b2e74cbd6c44a26e`)
- **Rust Toolchain**: `rustc 1.97.1 (8bab26f4f 2026-07-14)`, `cargo 1.97.1 (c980f4866 2026-06-30)`

## Workspace Crate Inventory

1. `crates/factory-core` — Core types, configuration, error types, and shared security primitives.
2. `crates/factory-domain` — Domain entities, state machine, mission lifecycle, and invariants.
3. `crates/factory-application` — Use cases, Hatchet 5-step DAG orchestration, agent adapters (`rustant`, `auditor`, `zeroclaw`).
4. `crates/factory-infrastructure` — External integrations (Kafka, Kubernetes/gVisor `SandboxDriver`, Vault, GitHub).
5. `crates/factory-mcp-server` — Runtime MCP server exposing tools including `update_mission_status`.

## Existing Security & Governance Controls

- **GitHub Private Vulnerability Reporting**: Enabled (`{"enabled": true}`).
- **Branch Protection (`main` ruleset `14971179`, `enforcement: active`)**:
  - `deletion` (blocks branch deletion)
  - `non_fast_forward` (blocks force pushes)
  - `pull_request` (`required_approving_review_count: 0`, `bypass_actors: []`)
- **Vertex 4 HITL**: Agents are prohibited from merging PRs to `main`; merges require human action.
- **Isolation**: Untrusted execution routes through `gVisor` (`runsc`) (`FR-008`/`CTRL-02` kept `TESTED` until `AUD-010` closes).

## Existing Evidence References

- `docs/audit/DG-RVP-018_REPORT.md` (SHA-256: `6ccae1f2f8d895eb1037b09bd220e23905c61518ed44af6856a147e5d2832e8a`, commit `6efd233e`)
- `evidence/security-tests.md`
- `evidence/baseline.md`

## Known Discrepancies & Explicit Limitations

1. **`SECURITY.md` Default Template**: Untouched GitHub default template referencing fictional `5.1.x` / `4.0.x` versions.
2. **`mission_id` Validation Gap**: `crates/factory-mcp-server/src/tools/update_mission_status.rs` only rejects `/`, `\`, and `..`, lacking strict allowlist validation, length bounds, and HTML/control-char/Unicode rejection. `auditor.rs` and `rustant.rs` also interpolate `mission_id` into URLs/paths.
3. **Stale `DG-RVP-018_REPORT.md` Status**: Phase A–D table lists PRs `#768`, `#769`, `#770` as `Open`, though all were merged in November 2026.
4. **Non-Reproducible `evidence/security-tests.md` Scenario 3.2**: Claims `sanitize_markdown_table_field` replaces bearer tokens with `[REDACTED]`, which does not match `main` (`sanitize_markdown_table_field` only strips `\r`, `\n`, and escapes `|`).
5. **Solo-Owner Ruleset**: `required_approving_review_count` is `0` on `main` due to solo-maintainer repository structure.
6. **No Third-Party Certification**: No EU AI Act, SOC 2 Type II, or ISO/IEC 25059 certification is claimed.
