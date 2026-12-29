# Changelog

All notable changes to this project will be documented in this file.

## [v0.3.7] - 2026-12-29
- Migrated all 5 workspace crates to Rust Edition `2024` (`#972`).
- Eliminated all `56` non-test `.unwrap()` calls across `crates/` (hoisted static `Regex` via `std::sync::LazyLock`, added `lock_store()` mutex recovery, propagated `anyhow::Result` from workflow constructors and CLI binaries, handled JSON serialization errors gracefully, and removed unused `crates/factory-mcp-server/src/scratch.rs`).
- Pinned all `19/19` GitHub Actions references to immutable 40-char commit SHAs (`#976`).
- Hardened `Dockerfile` with pinned `specify-cli==1.5.1` (`--no-cache-dir`) and non-root `USER 10001:10001` (`#976`).
- Wired CycloneDX SBOM generation and keyless Cosign OIDC signing into `docker-publish` (`#973`; observed succeeding on `main` run `52532267264`).
- Enforced 3-state fail-closed `VerifyOsr` (`#969`), added Hatchet gRPC exponential backoff and refreshed `FR-008.json` SHA-256 (`#971`), restored full Apache-2.0 `LICENSE` (`#968`), removed stray `mlops-python-package/README.md` (`#967`), and sanitized `evidence/security/live-gvisor-isolation*.json` per `DOC-011` (`#970`).
- Reconciled `README.md` portfolio counts (`63` public / `41` active maintained forks). Note: `FR-008` / `CTRL-02` remains `TESTED` while `AUD-010` is open.

## [v0.3.6] - 2026-12-20
- Dependency updates (`aws-config`, `aws-sdk-s3`, `chrono`, `rand`, `rustls`, `tokio`, `tracing`, `tracing-subscriber`) and `.gitignore` updates for local analysis artifacts.

## [v0.3.5] - 2026-12-09
- Maintenance release on `main` between `v0.3.4` and `v0.3.6` (historical E2E provenance remains anchored to `v0.3.4`, commit `0a191808`).

## [v0.3.4] - 2026-11-25
- Verified 5 durable Hatchet steps after Kafka ingestion (6 stages end to end) on lab cluster.
- Added `gVisor` (`runsc`) micro-sandbox (`30Mi/250m`) and compilation (`512Mi/500m`) resource profiles.
- Published empirical evidence artifacts under `evidence/`.
