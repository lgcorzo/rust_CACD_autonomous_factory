# DG-HARD-004 — Historical Evidence Integrity & Provenance

## Status: **CLOSED**

All historical evidence artifacts are preserved byte-for-byte on `main` and classified using the 5-level provenance vocabulary:
`HISTORICAL`, `CURRENT-CI-VERIFIED`, `CURRENT-RUNTIME-OBSERVED`, `NOT-REPRODUCIBLE`, `INDEPENDENTLY-VERIFIED` (none claimed).

## Evidence Migration Matrix

| Artifact | SHA-256 | Classification | Reproduction Status |
|:---|:---|:---|:---|
| `docs/audit/DG-RVP-018_REPORT.md` | `6ccae1f2f8d895eb1037b09bd220e23905c61518ed44af6856a147e5d2832e8a` | `HISTORICAL` | Stale PR table (`#768`, `#769`, `#770` now merged); preserved unmodified |
| `evidence/security-tests.md` | `9dfdbcc2e70562893a6aefc1db7feb1fed83ec8cf9f7b937395e3b9d3c245704` | `HISTORICAL` / `NOT-REPRODUCIBLE` | Scenario 3.2 `[REDACTED]` claim not reproducible on `main`; preserved unmodified |
| `evidence/baseline.md` | `745a39654405bf3c911cb548e1d49f5cb207b2b29dd453a328f9d411800c9807` | `HISTORICAL` | Superseded by `evidence/audit-readiness/baseline.md` and `evidence/audit-hardening/baseline.md` |
| `evidence/audit-hardening/dg-hard-001.md` | — | `CURRENT-CI-VERIFIED` | Verified via `factory-core` and `factory-application` unit tests |
| `evidence/audit-hardening/dg-hard-003.md` | — | `CURRENT-CI-VERIFIED` | Verified via `wiremock`-backed `auditor.rs` unit tests |
