# DG-HARD-001 — Validation Before Logging

## Status: **CLOSED**

## Problem

In `crates/factory-application/src/agents/auditor.rs` and `crates/factory-application/src/agents/rustant.rs`, `tracing::info!` / `tracing::warn!` macros formatted raw `mission_id` values before `validate_mission_id(mission_id)` executed (or without calling it at all in `audit_mission`, `evaluate_prompts`, `review_mission`, and `synthesize_swarm_lanes`).

## Remediation

1. **`crates/factory-application/src/agents/auditor.rs`**:
   - Enforced `factory_core::security::mission_id::validate_mission_id(mission_id)` at the entry of `analyze_dag_logs`, `audit_mission`, and `evaluate_prompts` **before** any `tracing::info!` call.
   - Switched logging to structured tracing fields (`mission_id = %mission_id`).
2. **`crates/factory-application/src/agents/rustant.rs`**:
   - Enforced `validate_mission_id(mission_id)` at the entry of `plan_mission`, `review_mission`, and `synthesize_swarm_lanes` **before** any `tracing::info!` or downstream tool/synthesizer call.
   - Switched logging to structured tracing fields (`mission_id = %mission_id`).

## Adversarial Verification

- `crates/factory-core/src/security/mission_id.rs` tests cover newline, carriage return, ANSI escape, Unicode control/bidi, Markdown links, embedded HTML, oversized (`129` bytes), path traversal, and empty identifiers.
- `auditor.rs` unit tests verify invalid `mission_id` values are rejected before any HTTP request is issued.
