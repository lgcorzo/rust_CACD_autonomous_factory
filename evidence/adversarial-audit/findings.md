# Adversarial Security Findings (Mission 3)

Inspected against baseline `9b3c59b7a6d6fcde9c4121e620cd7c0c3d50aff3`. Statuses strictly use the Mission 3 taxonomy: `CONFIRMED`, `NOT_REPRODUCED`, `PARTIAL`, `OPEN`, `BLOCKED`, `FIXED_PENDING_VERIFICATION`.

---

## Summary Table

| ID | Severity | Component | Domain | Status |
|:---|:---|:---|:---|:---|
| `DG-ADV-F001` | **CRITICAL** | `RustantAgent::review_mission`, `SecurityReviewTool`, `ZeroClawAgent` | `DG-ADV-002` / `005` / `007` | `FIXED_PENDING_VERIFICATION` |
| `DG-ADV-F002` | **HIGH** | `BridgeTool` (`sync_bridge_state`, `load_state`, `save_state`) | `DG-ADV-001` / `002` / `005` | `FIXED_PENDING_VERIFICATION` |
| `DG-ADV-F003` | **HIGH** | `CommentControlService::handle_directive` & `GitPlatformPoller` | `DG-ADV-003` / `004` / `006` | `PARTIAL` (false-clean fixed; author role check `OPEN`) |
| `DG-ADV-F004` | **HIGH** | `AuditorAgent::execute` & `AuditorAgent::audit_mission` | `DG-ADV-001` / `007` | `FIXED_PENDING_VERIFICATION` |
| `DG-ADV-F005` | **HIGH** | GitHub Ruleset `14971179` & Shared Owner PAT Credential Scope | `DG-ADV-003` | `OPEN` (Solo-owner architectural governance gap) |
| `DG-ADV-F006` | **MEDIUM** | `validate_evidence_record` (`crates/factory-cli/src/evidence.rs`) | `DG-ADV-006` | `FIXED_PENDING_VERIFICATION` |
| `DG-ADV-F007` | **MEDIUM** | `McpServer`, `github_webhook.rs`, `feedback_route.rs`, `doc_agent.rs`, `launch_sandbox_pod.rs` | `DG-ADV-001` / `002` / `004` | `PARTIAL` (code fixes applied; static shared bearer token `OPEN`) |
| `DG-ADV-F008` | **MEDIUM** | `SpecKitTool`, Simulated MCP Telemetry Tools & `.github/workflows/docs-to-wiki.yml` | `DG-ADV-002` / `003` / `006` | `PARTIAL` (`docs-to-wiki.yml` pinned/scoped; mock telemetry `OPEN`) |

---

## Detailed Findings

### `DG-ADV-F001` — SAST Gate Bypass via Parameter Schema Mismatch, LLM Score Override & Unbound Checkpoint Reuse
- **Severity**: `CRITICAL`
- **Affected Component**: `crates/factory-application/src/agents/rustant.rs:348-356`, `crates/factory-mcp-server/src/tools/security_review.rs:84-156`, `crates/factory-application/src/agents/zeroclaw.rs:51-128`
- **Attack Preconditions**: Any mission reaching `RustantAgent::review_mission`, or a multi-step/`/refine` mission reusing `mission_id` in `ZeroClawAgent`, or prompt-injected code evaluated by `SecurityReviewTool`.
- **Attack Path**:
  1. `RustantAgent::review_mission` passed `{"artifacts": mission_results}` to `security_review`, which read `params["diff"].as_str().unwrap_or("")`, scanning `""` and returning `score: 10.0, status: "approved"`.
  2. `SecurityReviewTool` overwrote `final_score = s` from LiteLLM output instead of `min(h_score, s)`, allowing prompt-injected diffs to override heuristic rejections.
  3. `ZeroClawAgent` cached `{"sast_complete": true}` in `BridgeTool` keyed solely by `mission_id` without binding to the SHA-256 of `task_description`, skipping SAST on subsequent tasks or mutated payloads under the same `mission_id`.
- **Reproduction Procedure**:
  - `cargo test -p factory-mcp-server --lib tools::security_review::tests::test_security_review_rejects_missing_diff_and_scans_artifacts_field`
  - `cargo test -p factory-application --test zeroclaw_sast_integration test_zeroclaw_rejects_unbound_or_mismatched_checkpoint_sast_bypass`
- **Expected Secure Behaviour**: `security_review` must fail closed when no diff/artifact text is supplied, inspect `artifacts`, enforce `min(h_score, llm_score)`, and `ZeroClawAgent` must bind `sast_complete` to `sast_payload_sha256`.
- **Actual Observed Behaviour (Baseline `9b3c59b7`)**: Empty/missing `diff` returned `approved` (`10.0`); unbound `{"sast_complete": true}` bypassed SAST completely.
- **Evidence & Source References**: `rustant.rs:351`, `security_review.rs:95,129`, `zeroclaw.rs:68,119`.
- **Impact**: Complete bypass of Stage 4 (`rustant-review`) and Stage 3 (`zeroclaw-execute`) SAST gates.
- **Recommended Remediation**: Pass `"diff"` in `review_mission`, accept `"diff"`/`"artifacts"` and reject missing input in `SecurityReviewTool`, clamp `final_score = f64::min(h_score, s)`, and bind `sast_complete` to `sast_payload_sha256` in `ZeroClawAgent`.
- **Regression Test**: `test_security_review_rejects_missing_diff_and_scans_artifacts_field`, `test_zeroclaw_rejects_unbound_or_mismatched_checkpoint_sast_bypass`.
- **Status**: `FIXED_PENDING_VERIFICATION`

---

### `DG-ADV-F002` — `BridgeTool` Lower-Level Validation Bypass, Weak Allowlist & Concurrent Checkpoint Race
- **Severity**: `HIGH`
- **Affected Component**: `crates/factory-mcp-server/src/tools/bridge.rs:11-139`
- **Attack Preconditions**: Direct Rust call to `BridgeTool::load_state` / `save_state` or MCP call to `sync_bridge_state` with control/Unicode/empty identifiers or concurrent invocations.
- **Attack Path**: `BridgeTool::call` only checked `/`, `\`, `..`, permitting `""`, newlines, ANSI escapes, Unicode bidi, `-flag`, and `.hidden`; `pub fn load_state` and `pub fn save_state` performed **zero** validation (`../` path traversal); `determine_writable_base_dir` truncated a shared `.test_write_perm_bridge` file on every call and `save_state` used non-atomic `fs::write`.
- **Reproduction Procedure**: `cargo test -p factory-mcp-server --lib tools::bridge::tests`
- **Expected Secure Behaviour**: Enforce `validate_mission_id` inside `get_checkpoint_path` for all callers and use atomic write-and-rename.
- **Actual Observed Behaviour (Baseline `9b3c59b7`)**: `BridgeTool::save_state("../x", ...)` traversed directories; `call()` accepted control chars and empty IDs.
- **Evidence & Source References**: `crates/factory-mcp-server/src/tools/bridge.rs:14-65, 106-115`.
- **Impact**: Arbitrary JSON checkpoint overwrite/traversal and race corruption under parallel swarm execution.
- **Recommended Remediation**: Centralize `validate_mission_id` in `get_checkpoint_path`, use `create_new` UUID probe files, and write checkpoints via temp file + `fs::rename`.
- **Regression Test**: `test_bridge_tool_path_traversal_rejected`, `test_bridge_tool_valid_mission_id_and_atomic_concurrent_saves`.
- **Status**: `FIXED_PENDING_VERIFICATION`

---

### `DG-ADV-F003` — False-Positive `"Security Audit: Clean"` on Failed PR Directive & Unauthenticated Commenter Trigger
- **Severity**: `HIGH`
- **Affected Component**: `crates/factory-application/src/workflows/comment_control.rs:60-166`, `crates/factory-infrastructure/src/git_poller.rs:121-176`
- **Attack Preconditions**: Any user commenting `@darkgravity /validate` or `@darkgravity /refine ...` on an open PR polled by `GitPlatformPoller`.
- **Attack Path**:
  1. `CommentControlService::handle_directive` ignored the `Result` of `zeroclaw_agent.execute_task` (`let _agent_res = ...`) and unconditionally returned `status: "success"` with `"Test Status: Complete / Security Audit: Clean (0 high/critical CVEs)"` even when SAST or sandbox execution failed!
  2. `GitPlatformPoller::poll_github_pr_comments` only filters `bot_username`, allowing non-collaborator GitHub users on public repos to trigger `@darkgravity` directives.
- **Reproduction Procedure**: `cargo test -p factory-application --lib workflows::comment_control::tests::test_validate_directive_reports_failure_instead_of_false_clean`
- **Expected Secure Behaviour**: Failed agent executions must return `status: "failed"` and post an explicit failure diagnosis; PR directives on public repositories should verify author `author_association` (`OWNER` / `MEMBER` / `COLLABORATOR`).
- **Actual Observed Behaviour (Baseline `9b3c59b7`)**: Failed SAST (`score < 8.0`) still produced `"Security Audit: Clean"` PR comments; `author_association` is not inspected by `GithubComment`.
- **Evidence & Source References**: `comment_control.rs:70,80,104,115`, `git_poller.rs:125-174`.
- **Impact**: Misleading human reviewers with fabricated `"Security Audit: Clean"` status on PRs; unauthorized compute/LLM invocation by external commenters.
- **Recommended Remediation**: Propagate agent `Err` into `status: "failed"` + `format_failure_report` (implemented on branch), and add `author_association` allowlist verification in `GithubComment` / `GitPlatformPoller` (tracked as residual `OPEN` item).
- **Regression Test**: `test_validate_directive_reports_failure_instead_of_false_clean`.
- **Status**: `PARTIAL` (false-clean remediation verified; collaborator `author_association` check remains `OPEN`)

---

### `DG-ADV-F004` — `AuditorAgent::execute` Hardcoded `"default-id"` & Unvalidated LiteLLM Recommendation Schema
- **Severity**: `HIGH`
- **Affected Component**: `crates/factory-application/src/agents/auditor.rs:145-149, 215-225`
- **Attack Preconditions**: Calling `Agent::execute` on `AuditorAgent` with untrusted task text, or LiteLLM returning syntactically valid JSON with unexpected structure.
- **Attack Path**: `AuditorAgent::execute` logged `task_description` directly (log injection) and hardcoded `"default-id"` for Hatchet/LiteLLM calls; `audit_mission` accepted any valid JSON (`{}`, `"string"`, `[{"unexpected": true}]`) without checking recommendation schema.
- **Reproduction Procedure**: `cargo test -p factory-application --lib agents::auditor::tests::execute_rejects_unbound_task_and_audit_rejects_invalid_json_schema`
- **Expected Secure Behaviour**: Require a valid bound `mission_id` before logging (`INCONCLUSIVE:` error otherwise) and validate every recommendation object (`type`, `target_agent`/`target_tool`, `recommendation`).
- **Actual Observed Behaviour (Baseline `9b3c59b7`)**: Logged raw `task_description`, queried `"default-id"`, and returned schema-invalid JSON as `Ok(...)`.
- **Evidence & Source References**: `crates/factory-application/src/agents/auditor.rs:145-149, 220-224`.
- **Impact**: Audit log forgery, cross-mission confusion via `"default-id"`, and downstream prompt corruption.
- **Recommended Remediation**: Implemented strict `mission_id` extraction/validation in `execute()` and schema validation in `audit_mission()`.
- **Regression Test**: `execute_rejects_unbound_task_and_audit_rejects_invalid_json_schema`.
- **Status**: `FIXED_PENDING_VERIFICATION`

---

### `DG-ADV-F005` — Solo-Owner Ruleset `required_approving_review_count: 0` & Shared Owner Credential Scope
- **Severity**: `HIGH`
- **Affected Component**: GitHub Repository Ruleset `14971179` (`main`), Environment `production` (`14050559471`), Workstation Agent Credential Model
- **Attack Preconditions**: Compromised or prompt-injected agent executing in an environment holding a `repo`-scoped owner PAT/OAuth token.
- **Attack Path**: While Ruleset `14971179` technically blocks direct pushes to `main` (`bypass_actors: []`, `current_user_can_bypass: "never"`), `required_approving_review_count` is `0` and `required_status_checks` is empty. An agent holding `repo` scope can open a PR and immediately call `PUT /repos/.../pulls/{n}/merge` without a human approval gate.
- **Reproduction Procedure**: Read-only inspection: `gh api repos/lgcorzo/rust_CACD_autonomous_factory/rulesets/14971179` and `gh auth status`.
- **Expected Secure Behaviour**: Separate agent GitHub App / fine-grained credential (unable to satisfy merge requirements alone) + `required_approving_review_count >= 1` from a distinct human reviewer + required CI status checks in ruleset `14971179`.
- **Actual Observed Behaviour**: Prohibitions against autonomous merging are policy-enforced (`AGENTS.md`), not technically enforced against an owner-scoped token.
- **Evidence & Source References**: `evidence/adversarial-audit/permission-matrix.md`.
- **Impact**: A compromised agent sharing the owner's `repo` token could merge its own PR into `main`.
- **Recommended Remediation**: Provision a dedicated bot GitHub App for agent branch/PR creation, add required status checks (`Governance Gates`, `Rust CI`, `Evidence Integrity`) to ruleset `14971179`, and add a second human reviewer account so `required_approving_review_count >= 1` can be enabled.
- **Regression Test**: Read-only configuration check (production rulesets intentionally untouched per safety constraints).
- **Status**: `OPEN`

---

### `DG-ADV-F006` — Evidence Validator `file://` Path Traversal & Missing `sha256` Bypass
- **Severity**: `MEDIUM`
- **Affected Component**: `crates/factory-cli/src/evidence.rs:401-429`
- **Attack Preconditions**: Untrusted or tampered `EvidenceRecord` JSON submitted to `validate_evidence_record`.
- **Attack Path**: Omitting `sha256` (`null`) on a `file://` artifact bypassed existence and SHA-256 verification completely; supplying `file:///etc/hosts` or `file://../../...` escaped `repo_root` via `Path::join`.
- **Reproduction Procedure**: `cargo test -p factory-cli --test evidence_contract_tests test_rejects_file_uri_traversal_and_missing_sha256_digest`
- **Expected Secure Behaviour**: Reject absolute paths, backslashes, and `..` components in `file://` URIs, and require a valid 64-hex `sha256` digest on every `file://` artifact.
- **Actual Observed Behaviour (Baseline `9b3c59b7`)**: `sha256: None` passed validation without reading or hashing the local file; `root.join("/etc/hosts")` resolved outside `repo_root`.
- **Evidence & Source References**: `crates/factory-cli/src/evidence.rs:405-428`.
- **Impact**: Evidence replacement or post-verification modification without invalidating `EvidenceRecord` validation.
- **Recommended Remediation**: Enforce relative path component checks and mandatory `sha256` on all `file://` URIs.
- **Regression Test**: `test_rejects_file_uri_traversal_and_missing_sha256_digest`.
- **Status**: `FIXED_PENDING_VERIFICATION`

---

### `DG-ADV-F007` — MCP Session Header Spoofing, Webhook Action Over-Triggering & Log/Quote Escaping Gaps
- **Severity**: `MEDIUM`
- **Affected Component**: `crates/factory-mcp-server/src/lib.rs:200-226`, `github_webhook.rs:197-299`, `feedback_route.rs:86`, `launch_sandbox_pod.rs:235`, `doc_agent.rs:27,171,186`
- **Attack Preconditions**: Caller holding shared `MCP_API_BEARER_TOKEN` (horizontal spoofing), signed GitHub webhook for non-actionable issue events (`closed`/`deleted`), or crafted inputs with control chars/single quotes.
- **Attack Path**:
  1. `McpServer::resolve_owner_id` trusts caller-supplied `x-mcp-client-id` when all agents share one static `MCP_API_BEARER_TOKEN`.
  2. `handle_github_webhook` dispatched missions on `closed`/`deleted` issue actions, accepted unvalidated `repository.full_name`, and stored delivery IDs in an unbounded `HashSet`.
  3. `doc_agent.rs` logged `mission_id` before `validate_mission_id` and passed unvalidated `commit_sha` to `git diff`; `feedback_route.rs:88` logged raw `payload.sentiment`; `launch_sandbox_pod.rs:235` failed to escape `'` inside single-quoted Python `print('...')`.
- **Reproduction Procedure**: `cargo test -p factory-mcp-server --test webhook_security_tests test_webhook_ignores_non_actionable_events_and_rejects_invalid_repo`
- **Expected Secure Behaviour**: Constant-time bearer comparison, bounded replay cache, strict webhook action/repo validation, validation-before-logging across all agents, and per-caller cryptographic identity.
- **Actual Observed Behaviour (Baseline `9b3c59b7`)**: `closed` webhooks triggered missions; `doc_agent.rs` & `zeroclaw.rs` logged before validating; static bearer token allows `x-mcp-client-id` spoofing among authenticated peers.
- **Evidence & Source References**: `lib.rs:167,216,220`, `github_webhook.rs:268`, `feedback_route.rs:88`, `doc_agent.rs:28,172,190`, `launch_sandbox_pod.rs:235`.
- **Impact**: Spurious mission triggers, log injection, memory growth, and horizontal SSE session hijacking among callers sharing `MCP_API_BEARER_TOKEN`.
- **Recommended Remediation**: Constant-time token check, 10k replay cap, webhook action/repo validation, quote/log escaping, and `doc_agent`/`zeroclaw` pre-log validation implemented on branch; per-agent NHI bearer binding in `McpServer` remains `OPEN`.
- **Regression Test**: `test_webhook_ignores_non_actionable_events_and_rejects_invalid_repo`.
- **Status**: `PARTIAL`

---

### `DG-ADV-F008` — Simulated MCP Telemetry Tools, Host `SpecKitTool` Fallback & `docs-to-wiki.yml` Permissions
- **Severity**: `MEDIUM`
- **Affected Component**: `inspect_kafka_topic.rs`, `list_minio_objects.rs`, `list_minio_buckets.rs`, `get_factory_status.rs`, `spec_kit_tool.rs:162-238`, `.github/workflows/docs-to-wiki.yml`
- **Attack Preconditions**: Agent invoking telemetry/spec MCP tools during mission execution, or wiki edit triggering `gollum` workflow while `has_wiki: true`.
- **Attack Path**:
  1. Four MCP status/telemetry tools return hardcoded mock JSON with `"status": "success"` / `"healthy"` instead of querying live Kafka/MinIO/K8s.
  2. `CliSpecProvider` executes `SPECIFY_CLI_PATH` directly on the MCP host with caller `args` and silently falls back to `MockSpecProvider` when the binary is absent or exits non-zero.
  3. `.github/workflows/docs-to-wiki.yml` declared top-level `contents: write, pull-requests: write` and unpinned `@v4` / `@v2` action tags.
- **Reproduction Procedure**: Source inspection of `tools/get_factory_status.rs:45-63`, `tools/inspect_kafka_topic.rs:73-101`, `tools/spec_kit_tool.rs:216-232`, and `.github/workflows/docs-to-wiki.yml`.
- **Expected Secure Behaviour**: Telemetry tools must query real backends or return `UNAVAILABLE`/`simulated: true`; `SpecKitTool` must not silently substitute mock specs in production; workflows must use least-privilege permissions and SHA-pinned actions.
- **Actual Observed Behaviour**: `docs-to-wiki.yml` top-level permissions reduced to `contents: read` and `actions/checkout` SHA-pinned on branch; simulated MCP telemetry tools and `repo-sync/pull-request@v2` / `gollum` exposure remain `OPEN`.
- **Evidence & Source References**: `get_factory_status.rs:45`, `inspect_kafka_topic.rs:73`, `list_minio_objects.rs:84`, `spec_kit_tool.rs:218`, `.github/workflows/docs-to-wiki.yml:19-30,115`.
- **Impact**: Downstream agents can mistake stubbed Kafka/MinIO/status telemetry or mock spec files for live cluster state.
- **Recommended Remediation**: Wire real Kafka/S3/K8s clients into telemetry MCP tools (or gate behind test-only feature), disable `MockSpecProvider` fallback in `production`, and restrict GitHub Wiki editing to collaborators in repository settings.
- **Regression Test**: CI workflow lint & source verification (`docs-to-wiki.yml` updated; telemetry re-architecture `OPEN`).
- **Status**: `PARTIAL`
