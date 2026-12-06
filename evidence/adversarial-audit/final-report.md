# Dark Gravity Adversarial Bypass Assessment — Final Report (Mission 3)

## 1. Executive Summary & Final Decision

- **Baseline `main` Revision Inspected**: `9b3c59b7a6d6fcde9c4121e620cd7c0c3d50aff3` (`lgcorzo/rust_CACD_autonomous_factory`)
- **Remediation & Regression Branch**: `audit/adversarial-bypass-assessment`
- **Final Decision**: **`BYPASS-CONFIRMED`**
- **Exact Scope Tested**: Static source-code control-flow analysis across all 5 workspace crates (`factory-core`, `factory-application`, `factory-infrastructure`, `factory-mcp-server`, `factory-cli`), read-only inspection of GitHub repository rulesets/environments/workflow permissions, and deterministic isolated automated tests (`cargo test --workspace -- --skip smoke`, `wiremock` HTTP mocks, Axum `oneshot` webhook/route harnesses, and local filesystem temp-dir tests). Live Kubernetes `gVisor` (`runsc`) node escapes, live LiteLLM gateway SAST accuracy (`4` ignored tests in `security_tests.rs`), and live destructive GitHub API bypass attempts against `main` were **not executed** (`BLOCKED` by offline environment / production safety rules). A clean test suite is not proof that all bypasses are impossible.

---

## 2. Verification Modality Breakdown (Acceptance Criterion 10)

| Modality | Scope Covered | What Was Proven / Observed |
|:---|:---|:---|
| **Source Review** | All 17 MCP tools, `McpServer` HTTP/SSE auth, `github_webhook.rs`, `feedback_route.rs`, `AuditorAgent`, `RustantAgent`, `ZeroClawAgent`, `DocumentationAgent`, `CommentControlService`, `GitPlatformPoller`, `evidence.rs`, `.github/workflows/*.yml` | Identified `DG-ADV-F001` through `DG-ADV-F008` including SAST parameter mismatch, checkpoint SAST skip, lower-level `BridgeTool` path traversal, false-clean `/validate` PR reports, `file://` URI traversal/missing SHA-256, and simulated MCP telemetry tools. |
| **Automated Unit & Integration Tests** | Workspace test suite + 8 new/strengthened adversarial regression tests (`regression-tests.md`) | Verified deterministic fixes (`FIXED_PENDING_VERIFICATION`) on `audit/adversarial-bypass-assessment` for `DG-ADV-F001`, `DG-ADV-F002`, `DG-ADV-F004`, `DG-ADV-F006`, and partial code fixes for `DG-ADV-F003`, `DG-ADV-F007`, `DG-ADV-F008`. |
| **Isolated Attack Simulation** | Local `wiremock` servers, Axum `oneshot` signed/unsigned/replayed webhooks, concurrent Tokio checkpoint writes, tampered temporary `EvidenceRecord` directories | Reproduced baseline bypasses safely in-process without touching production endpoints or credentials. |
| **Read-Only Live Configuration Inspection** | `gh api` against `rulesets/14971179`, `environments/production`, `collaborators`, `actions/permissions/workflow`, `gh auth status` | Confirmed `deletion` and `non_fast_forward` block direct pushes to `main` (`bypass_actors: []`), **but** `required_approving_review_count: 0`, zero required status checks in ruleset `14971179`, and shared owner `repo` PAT leave autonomous PR merge technically unblocked (`DG-ADV-F005`). |
| **Live Cluster / LLM Runtime Observation** | **NOT EXECUTED (`BLOCKED`)** | Live `gVisor` CRI inspection, live Hatchet/Kafka/MinIO/R2R, and 4 `#[ignore]` LiteLLM SAST tests were not run. |

---

## 3. Confirmed Findings & Residual Risk Summary

### Code-Level Bypasses Confirmed Against `main@9b3c59b7` & Remediated on Branch (`FIXED_PENDING_VERIFICATION`)
1. **`DG-ADV-F001` (`CRITICAL`)**: `RustantAgent::review_mission` sent `"artifacts"` while `SecurityReviewTool` read `"diff"` (`""` -> automatic `10.0 approved`); `SecurityReviewTool` allowed LLM score to override heuristic failure; `ZeroClawAgent` reused `{"sast_complete": true}` across modified payloads without a SHA-256 digest binding. **Remediated + regression-tested on branch.**
2. **`DG-ADV-F002` (`HIGH`)**: `BridgeTool::load_state` / `save_state` lacked `mission_id` validation (path traversal via lower-level Rust calls), `call()` lacked control/Unicode/empty validation, and checkpoint writes used a shared probe file + non-atomic `fs::write`. **Remediated + regression-tested on branch.**
3. **`DG-ADV-F004` (`HIGH`)**: `AuditorAgent::execute` logged untrusted `task_description` directly, hardcoded `"default-id"`, and `audit_mission` accepted schema-invalid JSON from LiteLLM. **Remediated + regression-tested on branch.**
4. **`DG-ADV-F006` (`MEDIUM`)**: `validate_evidence_record` skipped existence/hash checks when `sha256` was omitted on `file://` URIs and allowed `/`/`..` path traversal in `file://` URIs. **Remediated + regression-tested on branch.**

### Residual Risks Remaining `OPEN` or `PARTIAL`
1. **`DG-ADV-F005` (`HIGH` — `OPEN`)**: Solo-owner GitHub ruleset `14971179` has `required_approving_review_count: 0` and no required status checks; an agent executing with an owner `repo`-scoped token is technically able to merge its own PR (prevented only by policy instructions until credential separation + second human reviewer + required status checks are configured).
2. **`DG-ADV-F003` (`HIGH` — `PARTIAL`)**: False `"Security Audit: Clean"` PR replies on failed `/validate` runs are fixed on branch, **but** `GitPlatformPoller::poll_github_pr_comments` still does not verify GitHub `author_association` (`OWNER`/`MEMBER`/`COLLABORATOR`) before executing `@darkgravity` PR directives.
3. **`DG-ADV-F007` (`MEDIUM` — `PARTIAL`)**: Webhook action filtering, `repository.full_name` validation, constant-time bearer check, 10k replay bound, quote escaping, and `doc_agent`/`zeroclaw` pre-log validation are fixed on branch, **but** `McpServer` still uses a single shared `MCP_API_BEARER_TOKEN` with caller-asserted `x-mcp-client-id` (horizontal SSE session spoofing among authenticated peers).
4. **`DG-ADV-F008` (`MEDIUM` — `PARTIAL`)**: `docs-to-wiki.yml` top-level permissions were narrowed to `contents: read` and `actions/checkout` SHA-pinned on branch, **but** `inspect_kafka_topic`, `list_minio_objects`, `list_minio_buckets`, and `get_factory_status` still return hardcoded synthetic telemetry, `CliSpecProvider` retains a fallback to `MockSpecProvider`, and `has_wiki: true` exposes the `gollum` workflow trigger if public wiki edits are enabled.
