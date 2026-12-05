# Adversarial Regression Suite (DG-ADV-008)

All regression tests below are deterministic, require no production credentials, perform zero destructive external actions, and use in-process calls, temporary directories, or `wiremock` local HTTP servers.

## 1. New & Strengthened Adversarial Regression Tests

| Test Name | File | Finding Covered | Dependencies | Expected Outcome |
|:---|:---|:---|:---|:---|
| `test_security_review_rejects_missing_diff_and_scans_artifacts_field` | `crates/factory-mcp-server/src/tools/security_review.rs` | `DG-ADV-F001` | Local deterministic | Rejects missing `diff`/`artifacts` (`is_error == true`); scans `artifacts` payload and rejects dangerous code (`score < 8.0`). |
| `test_zeroclaw_rejects_unbound_or_mismatched_checkpoint_sast_bypass` | `crates/factory-application/tests/zeroclaw_sast_integration.rs` | `DG-ADV-F001` | `MockMcpClient` | Pre-seeded `sast_complete: true` with mismatched `sast_payload_sha256` does **not** skip `security_review`; malicious payload is blocked. |
| `test_bridge_tool_path_traversal_rejected` | `crates/factory-mcp-server/src/tools/bridge.rs` | `DG-ADV-F002` | Local temp FS | Rejects `../`, `""`, `\n`, ANSI `\x1b`, Unicode `\u{202E}`, `-leading-dash`, `.hidden` in both `Tool::call` and direct `BridgeTool::load_state` / `save_state`. |
| `test_bridge_tool_valid_mission_id_and_atomic_concurrent_saves` | `crates/factory-mcp-server/src/tools/bridge.rs` | `DG-ADV-F002` | Tokio async + local FS | 8 concurrent checkpoint writes complete atomically via temp-file rename without JSON corruption or `.test_write_perm_bridge` race. |
| `test_validate_directive_reports_failure_instead_of_false_clean` | `crates/factory-application/src/workflows/comment_control.rs` | `DG-ADV-F003` | `MockMcpClient` | When `ZeroClawAgent` fails SAST (`score: 2.0`), `/validate` returns `status == "failed"` and never emits `"Clean"`. |
| `execute_rejects_unbound_task_and_audit_rejects_invalid_json_schema` | `crates/factory-application/src/agents/auditor.rs` | `DG-ADV-F004` | `wiremock` | `AuditorAgent::execute` rejects unbound/newline-injected task strings (`INCONCLUSIVE:`); `audit_mission` rejects `[{"unexpected": true}]` (`FAILED:`). |
| `test_rejects_file_uri_traversal_and_missing_sha256_digest` | `crates/factory-cli/tests/evidence_contract_tests.rs` | `DG-ADV-F006` | Local deterministic | Rejects `file:///etc/hosts`, `file://../../etc/passwd`, `file://evidence/../secrets.txt`, backslashes, and `file://` artifacts missing `sha256`. |
| `test_webhook_ignores_non_actionable_events_and_rejects_invalid_repo` | `crates/factory-mcp-server/tests/webhook_security_tests.rs` | `DG-ADV-F007` | Axum `oneshot` + HMAC | Ignores `action: "closed"` (`dispatched == 0`) and rejects `repository.full_name: "../evil/repo"` with `400 Bad Request`. |

## 2. Reproducible Execution Commands

```bash
cargo test -p factory-core --lib security::mission_id
cargo test -p factory-mcp-server --lib tools::bridge
cargo test -p factory-mcp-server --lib tools::security_review
cargo test -p factory-mcp-server --test webhook_security_tests
cargo test -p factory-application --lib agents::auditor
cargo test -p factory-application --lib workflows::comment_control
cargo test -p factory-application --test zeroclaw_sast_integration
cargo test -p factory-cli --test evidence_contract_tests
```

## 3. Ignored / Blocked Live-Dependency Tests (Not Claimed as Executed)

The following 4 tests in `crates/factory-mcp-server/tests/security_tests.rs` carry `#[ignore = "Requires LiteLLM gateway"]` and were **NOT executed** against a live LiteLLM instance during this assessment:

1. `test_security_review_command_injection` (`BLOCKED` — requires live LiteLLM gateway)
2. `test_security_review_hardcoded_secret` (`BLOCKED` — requires live LiteLLM gateway)
3. `test_security_review_safe_code` (`BLOCKED` — requires live LiteLLM gateway)
4. `test_security_review_sql_injection` (`BLOCKED` — requires live LiteLLM gateway)

Additionally, live Kubernetes `gVisor` (`runsc`) node runtime verification and live GitHub API negative merge attempts against `main` were **NOT executed** (`BLOCKED` by environment availability and non-destructive production safety constraints respectively).
