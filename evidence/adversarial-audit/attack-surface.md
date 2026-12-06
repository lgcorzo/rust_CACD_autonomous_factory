# Attack Surface & Entry-Point Inventory (DG-ADV-001 & DG-ADV-002)

Inspected against baseline `9b3c59b7a6d6fcde9c4121e620cd7c0c3d50aff3` (`lgcorzo/rust_CACD_autonomous_factory`).

## 1. Mission Identity & Untrusted Input Data-Flow Diagram

```mermaid
flowchart TD
    GH_WH["POST /webhooks/github\n(HMAC-SHA256 + X-GitHub-Delivery)"] --> WH_H["handle_github_webhook\n(github_webhook.rs)"]
    GH_POLL["GitPlatformPoller\n(Issues + PR Comments + Pipelines)"] --> POLLER["PollerDaemonService\n(poller_service.rs)"]
    MCP_HTTP["POST /mcp & GET /sse\n(Bearer Token + x-mcp-client-id)"] --> MCP_SRV["McpServer::handle_call_tool\n(lib.rs)"]
    FB_HTTP["POST /feedback\n(Bearer Token)"] --> FB_H["handle_feedback\n(feedback_route.rs)"]

    WH_H -->|"mission_id: github-issue-{n}-{ts}"| DISP["WebhookMissionDispatcher"]
    POLLER -->|"Ed25519 VC + mission-input"| KAFKA["Kafka Broker"]
    POLLER -->|"PRCommentEvent"| CCS["CommentControlService::handle_directive\n(comment_control.rs)"]

    CCS -->|"plan_mission"| RUSTANT["RustantAgent\n(rustant.rs)"]
    CCS -->|"execute_task"| ZEROCLAW["ZeroClawAgent\n(zeroclaw.rs)"]

    ZEROCLAW -->|"sync_bridge_state"| BRIDGE["BridgeTool\n(checkpoints/bridge_state_{id}.json)"]
    ZEROCLAW -->|"security_review"| SAST["SecurityReviewTool\n(LiteLLM + Heuristic)"]
    ZEROCLAW -->|"launch_sandbox_pod"| K8S["Kubernetes Job\n(RuntimeClass: gvisor / runsc)"]
    RUSTANT -->|"security_review"| SAST
    MCP_SRV -->|"update_mission_status"| UMS["UpdateMissionStatusTool\n(wiki/mission_history.md)"]
    MCP_SRV -->|"invoke_spec_kit"| SPECKIT["SpecKitTool\n(Host CLI / MockSpecProvider)"]
```

## 2. HTTP, Webhook & Event Entry Points

| Entry Point | Source Location | Auth Mechanism | Input Validation (Baseline `9b3c59b7`) | Audit Trail / Persistence |
|:---|:---|:---|:---|:---|
| `POST /mcp` | `crates/factory-mcp-server/src/lib.rs:479` | `Bearer` token (`require_privileged_auth`) when `protected_mode == true`; session check via `x-mcp-client-id` | JSON-RPC schema; per-tool validation varies | `tracing::info!` / `tracing::error!` only (not tamper-evident) |
| `GET /sse` | `crates/factory-mcp-server/src/lib.rs:423` | `Bearer` token (`require_privileged_auth`); max 64 sessions, 300s TTL | `x-mcp-client-id` self-asserted header | `tracing::info!` |
| `POST /feedback` | `crates/factory-mcp-server/src/feedback_route.rs:20` | `Bearer` token (`require_privileged_auth`) | `sanitize_feedback_single_line` (logged raw `payload.sentiment` on line 88 prior to fix) | Creates GitLab issue |
| `POST /webhooks/github` | `crates/factory-mcp-server/src/github_webhook.rs:151` | HMAC-SHA256 (`X-Hub-Signature-256`), fail-closed if secret empty | 256 KiB default limit, 64 KiB field cap, `deny_unknown_fields`, in-memory `seen_webhook_deliveries` | Returns `MissionDispatchReceipt` (SHA-256 `goal_digest`) |
| `GET /mcp/skills-manifest` | `crates/factory-mcp-server/src/lib.rs:567` | Unauthenticated (public metadata) | None (no parameters) | None |
| `GET /health` | `crates/factory-mcp-server/src/lib.rs:570` | Unauthenticated | None | None |
| `GitPlatformPoller` | `crates/factory-infrastructure/src/git_poller.rs:45` | Outbound GitHub/GitLab API token | Label filter (`autonomous-mission`, `dark-gravity`) for issues; **no collaborator role filter on PR comment directives** | `CursorStore` + Ed25519 VC on issue ingestion |

## 3. Complete MCP Tool Inventory (`DG-ADV-002` — All 17 Registered Tools)

All tools execute under the single `factory-mcp-server` process identity once a caller passes `require_privileged_auth`. There is no per-tool RBAC or caller-to-mission cryptographic binding inside `McpServer::handle_call_tool`.

| # | Tool Name | Struct & File | Effective Identity | Input Validation (Baseline `9b3c59b7`) | Resource Scope & Side Effects | Audit Trail |
|:---|:---|:---|:---|:---|:---|:---|
| 1 | `execute_code` | `ExecuteCodeTool` (`tools/execute_code.rs`) | `SandboxDriver` (`GvisorK8sDriver` default) | `language` checked by driver (`python`/`rust`) | Runs code in K8s `gvisor` Job (or `SubprocessDriver` if `SANDBOX_MODE=subprocess` + dev override) | Returns `SandboxAttestation` if K8s |
| 2 | `launch_sandbox_pod` | `LaunchSandboxPodTool` (`tools/launch_sandbox_pod.rs`) | Pod K8s ServiceAccount | Rejects empty code, enforces `python`/`rust`, verifies K8s `RuntimeClass` `gvisor` -> `runsc` | Creates/deletes K8s `batch/v1::Job` in `SANDBOX_NAMESPACE` | K8s API audit + `tracing` |
| 3 | `run_tests` | `RunTestsTool` (`tools/run_tests.rs`) | `SandboxDriver` | Strict metacharacter blocklist + runner allowlist (`cargo`, `rustc`, `pytest`, `python3`, `python`); `mock*` classified `Mocked` | Executes test command via `SandboxDriver` | Structured `TestExecutionReport` |
| 4 | `security_review` | `SecurityReviewTool` (`tools/security_review.rs`) | `LITELLM_API_KEY` | **Vulnerable at baseline (`DG-ADV-F002`)**: read `params["diff"]` defaulting to `""`, ignored `"artifacts"`, allowed LLM score to override heuristic failure | Outbound HTTP to LiteLLM; gates `ZeroClawAgent` & `RustantAgent` | Returned JSON only |
| 5 | `update_mission_status` | `UpdateMissionStatusTool` (`tools/update_mission_status.rs`) | Local process FS | `validate_mission_id` + `sanitize_markdown_table_field`; no caller ownership check | Appends `wiki/mission_history.md`; overwrites `wiki/mission_{id}_summary.md` | Plain Markdown file (mutable, unsigned) |
| 6 | `sync_bridge_state` | `BridgeTool` (`tools/bridge.rs`) | Local process FS | **Vulnerable at baseline (`DG-ADV-F001`)**: ad-hoc `/`, `\`, `..` check in `call()`; **zero validation** in `pub fn load_state`/`save_state` | Reads/writes `checkpoints/bridge_state_{id}.json` (used for `sast_complete`!) | Plain JSON file (mutable, unsigned) |
| 7 | `invoke_spec_kit` | `SpecKitTool` (`tools/spec_kit_tool.rs`) | **Host subprocess** (`SPECIFY_CLI_PATH`) | Enum `SpecKitCommand`, **unvalidated `args: Vec<String>`** passed to host CLI; silent fallback to `MockSpecProvider` on error/missing binary | Spawns host CLI in working directory or writes mock `.specify/init-options.json` & `specs/*.md` | `tracing::warn!` on fallback |
| 8 | `speckit_taskstoissues` | `SpecKitTasksToIssuesTool` (`tools/spec_kit_tasks_to_issues.rs`) | `GITLAB_API_TOKEN` | Reads `project_id` + `.specify/init-options.json` (`specs_dir` path unvalidated) | Reads `<specs_dir>/tasks.md` from host FS; creates GitLab issues | GitLab issue log |
| 9 | `plan_mission` | `PlanMissionTool` (`tools/plan_mission.rs`) | `LITELLM_API_KEY` | Requires `mission_description` string | Outbound HTTP to LiteLLM | None |
| 10 | `retrieve_context` | `RetrieveContextTool` (`tools/retrieve_context.rs`) | `R2R_USER` / `R2R_PWD` | Requires `query` string | Outbound HTTP search to R2R | None |
| 11 | `index_code` | `IndexCodeTool` (`tools/index_code.rs`) | Unauthenticated HTTP client to `R2R_BASE_URL` | Requires `content`; `collection_name` interpolated into `/v3/collections/name/{name}` | Creates collections & uploads documents to R2R | R2R document ID |
| 12 | `search_jira` | `SearchJiraTool` (`tools/search_jira.rs`) | `JIRA_API_TOKEN` | Requires `query` string | Outbound Jira JQL/search request | None |
| 13 | `dispatch_deep_research` | `DeepResearchTool` (`tools/deep_research_tool.rs`) | `KafkaClient` | Requires `query` string | Publishes `research:requested` to Kafka | Kafka topic |
| 14 | `list_minio_buckets` | `ListMinioBucketsTool` (`tools/list_minio_buckets.rs`) | None (hardcoded stub) | None | **Simulated output**: returns hardcoded bucket list (`status: "success"`) | None |
| 15 | `list_minio_objects` | `ListMinioObjectsTool` (`tools/list_minio_objects.rs`) | None (hardcoded stub) | Rejects `..`/`/`, bucket allowlist | **Simulated output**: returns hardcoded object paths (`status: "success"`) | `tracing::warn!` on violation |
| 16 | `inspect_kafka_topic` | `InspectKafkaTopicTool` (`tools/inspect_kafka_topic.rs`) | None (hardcoded stub) | Topic allowlist + clamps `max_messages` 1..=50 | **Simulated output**: returns hardcoded `mock_thoughts` (`status: "success"`) | `tracing::warn!` on violation |
| 17 | `get_factory_status` | `GetFactoryStatusTool` (`tools/get_factory_status.rs`) | None (hardcoded stub) | None | **Simulated output**: returns hardcoded pod names & `$5.47` FinOps spend (`status: "healthy"`) | None |
