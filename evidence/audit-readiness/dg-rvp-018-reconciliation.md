# DG-RVP-018 Evidence Reconciliation (Phase 3)

## Result: **PARTIAL (Historical Evidence Preserved; Discrepancy Documented)**

## Original Evidence Artifacts

1. **`docs/audit/DG-RVP-018_REPORT.md`**
   - **SHA-256**: `6ccae1f2f8d895eb1037b09bd220e23905c61518ed44af6856a147e5d2832e8a`
   - **Commit**: `6efd233e` (PR `#770`, merged `2026-11-14T10:28:11Z`)
   - **Discrepancy**: The Phase A–D table lists PRs `#768`, `#769`, and `#770` as `Open`, whereas all three PRs (`#762`, `#768`, `#769`, `#770`) are `MERGED` on GitHub.
   - **Root Cause**: **Evidence staleness** — the report was written before the PRs were merged and was not updated post-merge.
   - **Disposition**: Marked **HISTORICAL**; original artifact preserved unmodified.

2. **`evidence/security-tests.md` (Scenario 3.2 — `[REDACTED]` Claim)**
   - **Location**: `evidence/security-tests.md:56-59`
   - **Claim**: Asserts that `sanitize_markdown_table_field` in `crates/factory-mcp-server/src/tools/update_mission_status.rs` replaces bearer tokens with `[REDACTED]`.
   - **Actual `main` (`762e0bb83e9fe0072920d223b2e74cbd6c44a26e`)**: `sanitize_markdown_table_field` only stripped `\r`, replaced `\n` with `" "`, and escaped `|` to `\|`. It did **not** perform bearer-token redaction (`[REDACTED]`).
   - **Root Cause**: **Code evolution / incorrect documentation** — the test evidence described behavior not present in `update_mission_status.rs` on `main`.
   - **Disposition**: Marked **NOT REPRODUCIBLE** against `main`; historical `evidence/security-tests.md` preserved unmodified. Current `mission_id` validation and Markdown/HTML escaping behavior is documented in `evidence/audit-readiness/mission-id-security.md`.
