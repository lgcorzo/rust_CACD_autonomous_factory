# Dark Gravity — Autonomous Portfolio Engineering (CA/CD Factory)

[![CI/CD Pipeline](https://github.com/lgcorzo/rust_CACD_autonomous_factory/actions/workflows/pipeline.yml/badge.svg)](https://github.com/lgcorzo/rust_CACD_autonomous_factory/actions/workflows/pipeline.yml)
[![Wiki Content Sync](https://github.com/lgcorzo/rust_CACD_autonomous_factory/actions/workflows/docs-to-wiki.yml/badge.svg)](https://github.com/lgcorzo/rust_CACD_autonomous_factory/actions/workflows/docs-to-wiki.yml)
[![License](https://img.shields.io/badge/License-Apache%202.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.85%2B%20%7C%20Edition%202024-orange.svg)](Cargo.toml)
[![Portal](https://img.shields.io/badge/Portal-lgcorzo.github.io-00f0ff.svg)](https://lgcorzo.github.io/start-here)

> **AI agents operate. Sandboxes contain. Evidence proves. Humans govern.**

Kubernetes-native, Continuous Agentic / Continuous Deployment (CA/CD) orchestrator in Rust that replaces ad-hoc *"vibe coding"* with **Spec-Driven Orchestration** (`spec-kit` + `speckit-superpowers-bridge`), **deterministic testing** inside `gVisor` (`runsc`) sandboxes, and strict **Human-in-the-Loop (HITL)** review before a single line of code is merged.

**Status (`checked 2026-12-30`, `main` at `777ffe0c`):** `Live observed` on single-node lab cluster for core Hatchet DAG (latest release `v0.3.7`, tag commit `af839a12`; historical E2E provenance run observed on `v0.3.4`, `0a191808`; `FR-008`/`CTRL-02` gVisor isolation stays `TESTED` while `AUD-010` is open) · No third-party certification (EU AI Act, SOC 2, ISO) or independent verification is claimed.

## What / Why / Status
- **What:** A 5-crate Rust workspace (`factory-core`, `factory-application`, `factory-mcp-server`, `factory-infrastructure`, `factory-cli`) executing **5 durable Hatchet steps after Kafka ingestion (6 stages end to end)** with **Spec-Driven Development (SDD)** task-wave planning (`partition_execution_waves()`).
- **Why:** Prevent machine-speed technical debt by enforcing spec-driven orchestration, deterministic testing and security checkpoints, `gVisor` (`runsc`) execution boundaries, and strict Human-in-the-Loop (HITL) merge gates.
- **Status:** Core 5-step Hatchet DAG is `Live observed`; `FR-008`/`CTRL-02` `gVisor` isolation remains `TESTED` while `AUD-010` is open; portfolio-wide autonomous rollout across 63 public repositories and multi-node chaos/soak drills remain `Designed` / experimental.

## Architecture

```mermaid
flowchart LR
  GH["GitHub / GitLab Issue"] -->|"Poller -> Kafka"| K["mission-input"]
  K --> H1["1. rustant-plan"]
  H1 --> H2["2. zeroclaw-execute (gVisor)"]
  H2 --> H3["3. zeroclaw-validate (gVisor)"]
  H3 --> H4["4. rustant-review"]
  H4 --> H5["5. factory-deliver (PR)"]
  H5 -->|"HITL Gate"| Human["Manual Human Merge"]
```

## Quickstart

**Prerequisites:** Rust `>= 1.85` (`rust-toolchain.toml` pins `1.97.1`, supporting `edition = "2024"`), `cargo`.

```bash
git clone https://github.com/lgcorzo/rust_CACD_autonomous_factory.git
cd rust_CACD_autonomous_factory
cargo check --workspace
cargo test --workspace
```

## Portfolio Execution Model: 5 Sequential Waves (Spec 004)

To avoid dependency drift, cluster contention, and unreviewed parallel churn across **63 public repositories** (`61` active: `21` active non-fork [original + derived mirrors] + `40` active maintained forks, plus `2` archived: `lgcorzo/kes` and `lgcorzo/devops_job_shop_scheduling`), Dark Gravity organizes the portfolio into 5 prioritized rollout waves (`Designed` / experimental portfolio model; task-level SDD execution waves within a mission are implemented in Rust via `partition_execution_waves()`, while end-to-end autonomous management of all 63 public repositories remains experimental):

| Wave | Scope | Role in Portfolio |
| :--- | :--- | :--- |
| **Wave 0 (Canary)** | Core Factory & Internal GitOps Control Plane | Orchestrator core (`rust_CACD_autonomous_factory`) and declarative cluster state |
| **Wave 1 (Owned Apps)** | First-party domain targets | Production MLOps (`mlops-python-package`), LLMOps (`llmops-python-package`), Rust microservices (`fastapi-autogen-team`) & CV pipelines |
| **Wave 2 (Strategic Forks)** | Core ecosystem tooling forks | SDD tooling, GraphRAG engines (`semantica`), AST parsers (`deepwiki-rs`) & LLM gateways |
| **Wave 3 (Infrastructure)** | Sovereign infrastructure forks | Decoupled storage, telemetry & SIMD forks under `MAINTAINED_FORK_PROFILE` |
| **Wave 4 (Public Portal)** | Canonical claims & audit hub | Automated verification of public claims & evidence ([`lgcorzo.github.io`](https://lgcorzo.github.io/start-here)) |

### Knowing When NOT to Act (Safety Guardrails)
- **Frozen Archives:** Repositories such as `lgcorzo/kes` (`FROZEN_READONLY`) remain permanently read-only and excluded from automated mutations.
- **Self-Referential Safety Guard:** Missions targeting the factory's own core repository trigger heightened scrutiny and mandatory manual human merge gates.
- **Non-Intrusive Fork Governance:** Maintained forks (`40` active; `41` total public forks including archived `kes`) preserve upstream directory layouts and `LICENSE` files, omit `upstream` remotes, and avoid intrusive scaffolding (`MAINTAINED_FORK_PROFILE`).

## Sandbox Profiles

| Profile | CPU Limit | Memory Limit | Workload |
| :--- | :--- | :--- | :--- |
| **Micro-sandbox** | `250m` | `30Mi` | Lightweight agent tooling & policy checks |
| **Compilation sandbox** | `500m` baseline (`2000m` Spec 013) | `512Mi` baseline (`4Gi` Spec 013; `8Gi` / `4000m` large-build) | Rust/Python compilation & test execution |

## Evidence Table

| Claim | Assurance Level | Evidence | Reproduce |
| :--- | :--- | :--- | :--- |
| 5-crate Rust workspace compiles | `CI tested` | [`Cargo.toml`](Cargo.toml) | `cargo check --workspace` |
| 5 durable Hatchet steps after Kafka ingestion (6 stages end to end) | `Live observed` | [`autonomous_mission.rs`](crates/factory-application/src/workflows/autonomous_mission.rs) | `grep -n '\.task(' crates/factory-application/src/workflows/autonomous_mission.rs` |
| `gVisor` (`runsc`) sandbox profiles (`30Mi/250m`; `512Mi/500m` baseline, `4Gi/2000m` & `8Gi/4000m` Spec 013) | `CI tested` (`AUD-010` open) | [`evidence/security-tests.md`](evidence/security-tests.md) | `cat evidence/security-tests.md` |
| Interrupted-mission & broken-test recovery | `Live observed` | [`evidence/reliability-tests.md`](evidence/reliability-tests.md) | `cat evidence/reliability-tests.md` |
| Secret-redaction & adversarial corpus | `CI tested` | [`evidence/security/heldout_results.json`](evidence/security/heldout_results.json) | `cat evidence/security/heldout_results.json` |

## Limitations & Non-Goals
- **Single-node lab:** Evidence is from a single-node MicroK8s lab host; multi-node HA is `Designed`.
- **Human-in-the-Loop merge policy & residual risk (`F005` OPEN):** Vertex 4 HITL prohibits autonomous merges into `main` by policy; however, `F005` remains `OPEN` because an agent sharing the owner's personal token retains technical merge capability while the repository ruleset requires `0` additional approvals.
- **Open audit findings:** `F005` (`OPEN`), `WIKI-001` (`PARTIAL` — Wiki workflow write-token dependency), `LIVE-DEP` (`BLOCKED` — live-service runtime checks not executed locally), and `AUD-010` (`OPEN` — host CRI `runsc` shim handler verification). See [`evidence/adversarial-audit/mission-3-1/final-report.md`](evidence/adversarial-audit/mission-3-1/final-report.md).
- **No third-party certifications:** Controls are aligned with / informed by EU AI Act, SOC 2, and ISO/IEC 42010; no formal certification is claimed.
- **Firecracker:** Not implemented; isolation uses `gVisor` (`runsc`).

## Roadmap
- Multi-node chaos and soak testing (`Designed`).
- Automated wiki freshness verification in CI.

## Documentation & Governance
- **Screencast Walkthrough:** [`docs/screencast_walkthrough.md`](docs/screencast_walkthrough.md)
- **Agent Folders:** [`docs/agents.md`](docs/agents.md)
- **Contributing:** [`CONTRIBUTING.md`](CONTRIBUTING.md) · **Security:** [`SECURITY.md`](SECURITY.md) · **Code of Conduct:** [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) · **Changelog:** [`CHANGELOG.md`](CHANGELOG.md)
- **License:** Apache-2.0 ([`LICENSE`](LICENSE)).
