# DG-HARD-003 — Eliminate Simulated Production Results

## Status: **CLOSED**

## Problem

In `crates/factory-application/src/agents/auditor.rs`, `analyze_dag_logs`, `audit_mission`, and `evaluate_prompts` returned hardcoded synthetic mock errors, recommendations, or prompts whenever Hatchet or LiteLLM was unreachable or returned empty/malformed responses.

## Remediation

1. **`analyze_dag_logs`**:
   - Removed synthetic `test_verify_osr_calculation` fallback when `errors.is_empty()` (now returns `Ok(vec![])`).
   - Non-2xx Hatchet responses return `Err("FAILED: Hatchet API returned HTTP ...")`.
   - Unreachable Hatchet requests return `Err("UNAVAILABLE: Hatchet API request failed: ...")`.
2. **`audit_mission`**:
   - Removed synthetic `prompt_adjustment` / `tool_modification` fallback JSON array.
   - Unreachable LiteLLM returns `Err("UNAVAILABLE: LiteLLM API request failed: ...")`.
   - Empty content or malformed JSON returns `Err("FAILED: LiteLLM returned ...")`.
3. **`evaluate_prompts`**:
   - Removed synthetic fallback prompt string.
   - Unreachable LiteLLM or empty content returns `Err("UNAVAILABLE: ...")` / `Err("FAILED: ...")`.

## Verification

`wiremock`-backed unit tests in `crates/factory-application/src/agents/auditor.rs` verify real failure extraction, explicit `FAILED`/`UNAVAILABLE` errors, and pre-HTTP `mission_id` rejection.
