# Documentation Coherence & Assurance Vocabulary (Phase 6)

## Assurance Vocabulary

All technical claims in Dark Gravity documentation and the public portal use the following 5-level vocabulary:

| Level | Meaning |
|:---|:---|
| `DESIGNED` | Documented in architecture specs/ADRs; not yet implemented or only partially wired. |
| `IMPLEMENTED` | Present in source code on the referenced commit. |
| `CI-VERIFIED` | Verified by automated unit/integration tests, linters, or CI checks. |
| `RUNTIME-OBSERVED` | Observed in a live cluster or runtime environment. |
| `INDEPENDENTLY-VERIFIED` | Reproduced by an independent third party (currently **none claimed**). |

## Authoritative Architecture Summary

- **Pipeline**: Kafka `mission-ingestion` -> **5 Hatchet durable workflow steps** (`rustant-plan`, `zeroclaw-execute`, `zeroclaw-validate`, `rustant-review`, `factory-deliver`).
- **Isolation**: `gVisor` (`runsc`) (`FR-008`/`CTRL-02` kept `TESTED` until `AUD-010` closes).
- **Governance**: **Vertex 4 HITL** strictly prohibits autonomous merges into `main`.
- **Compliance Qualification**: Technical controls support traceability and audit readiness; **no third-party certification (EU AI Act, SOC 2 Type II, or ISO/IEC 25059) is claimed**.
- **Portfolio**: `64` public repositories (`22` original + `42` maintained forks under `MAINTAINED_FORK_PROFILE`; `69` historical baseline; `72` Spec `004` inventory including private repos). `lgcorzo/kes` is permanently `FROZEN_READONLY`.
