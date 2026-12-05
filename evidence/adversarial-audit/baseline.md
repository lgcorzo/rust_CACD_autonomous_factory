# Adversarial Bypass Assessment — Immutable Baseline (Mission 3)

## 1. Repository & Revision Anchors

- **Primary Repository**: `lgcorzo/rust_CACD_autonomous_factory`
- **Baseline `main` Commit SHA**: `9b3c59b7a6d6fcde9c4121e620cd7c0c3d50aff3`
- **Working Branch**: `audit/adversarial-bypass-assessment` (branched from `origin/main` at `9b3c59b7a6d6fcde9c4121e620cd7c0c3d50aff3`; `main` kept read-only)
- **Mission 2 Merge Reference**: PR `#890` (`https://github.com/lgcorzo/rust_CACD_autonomous_factory/pull/890`) -> merge commit `9b3c59b7a6d6fcde9c4121e620cd7c0c3d50aff3`
  - Branch commits inside PR `#890`:
    - `d756ddf231a4bfcb0c53b18d0ca8be9f944a4093`
    - `fdaff8a19a61c2f9bc07534202e3e0f3a8dd4a55`
    - `ee1324406571cb9d29e5be4f712abd226d69ed1f`
    - `4c8df492903bdb1edca180b3c0b273d5e9546989`
    - `590c63af90f768d9584730165beb720c14e482f5`
- **Public Portal Repository**: `lgcorzo/lgcorzo.github.io`
  - **Baseline `main` Commit SHA**: `26c4a0bf984f174bc0a54d55656d2a8448ff7a34`
  - **Mission 2 Merge Reference**: PR `#86` (`https://github.com/lgcorzo/lgcorzo.github.io/pull/86`) -> commit `ab4be1f3f1cd057d609e5823fe45d3c128f1a469` merged as `26c4a0bf984f174bc0a54d55656d2a8448ff7a34`
- **Rust Toolchain**: `rustc 1.97.1 (8bab26f4f 2026-07-14)`, `cargo 1.97.1 (c980f4866 2026-06-30)`

## 2. Baseline CI Workflow Runs & Job-Level Results

### `lgcorzo/rust_CACD_autonomous_factory` (`HEAD: 9b3c59b7a6d6fcde9c4121e620cd7c0c3d50aff3`)

| Workflow | Run ID | URL | Conclusion |
|:---|:---|:---|:---|
| `CI/CD Pipeline` | `47573360658` | <https://github.com/lgcorzo/rust_CACD_autonomous_factory/actions/runs/47573360658> | `success` |
| `Docs Consistency` | `47573360577` | <https://github.com/lgcorzo/rust_CACD_autonomous_factory/actions/runs/47573360577> | `success` |
| `CodeQL` | `47573360332` | <https://github.com/lgcorzo/rust_CACD_autonomous_factory/actions/runs/47573360332> | `success` |

**Job-level breakdown for `CI/CD Pipeline` (`47573360658`)**:
- `145841040309` — `Governance Gates`: `completed` / `success`
- `145841040527` — `Rust CI (Lint & Test)`: `completed` / `success`
- `145844973999` — `Evidence Integrity (ordinary CI — never proves live gVisor)`: `completed` / `success`
- `145844974025` — `Docker Publish`: `completed` / `success`

### `lgcorzo/lgcorzo.github.io` (`HEAD: 26c4a0bf984f174bc0a54d55656d2a8448ff7a34`)

| Workflow | Run ID | URL | Conclusion |
|:---|:---|:---|:---|
| `pages-build-deployment` | `47573393508` | <https://github.com/lgcorzo/lgcorzo.github.io/actions/runs/47573393508> | `success` |
| `Site Consistency & Canonical Claims Check` | `47573394767` | <https://github.com/lgcorzo/lgcorzo.github.io/actions/runs/47573394767> | `success` |
| `CodeQL` | `47573394234` | <https://github.com/lgcorzo/lgcorzo.github.io/actions/runs/47573394234> | `success` |

## 3. Branch Protection, Ruleset & Actions Permissions (Read-Only Inspection)

- **Repository Settings**: `default_branch: "main"`, `allow_auto_merge: false`, `delete_branch_on_merge: false`, `has_wiki: true`.
- **Collaborators**: Single admin collaborator (`lgcorzo`: `admin: true, maintain: true, push: true, triage: true, pull: true`).
- **Ruleset `14971179` (`main`)**:
  - `enforcement: "active"`, `bypass_actors: []`, `current_user_can_bypass: "never"`
  - `deletion`: enabled
  - `non_fast_forward`: enabled
  - `pull_request`: `required_approving_review_count: 0`, `dismiss_stale_reviews_on_push: false`, `require_code_owner_review: false`, `require_last_push_approval: false`, `required_review_thread_resolution: false`, `require_extra_approval_for_unattributed_changes: true`
- **Deployment Environment `production` (`14050559471`)**:
  - `can_admins_bypass: true`
  - `protection_rules`: `branch_policy` (`protected_branches: true`, `custom_branch_policies: false`), **no `reviewers` gate configured**.
- **GitHub Actions Default Workflow Permissions**:
  - `default_workflow_permissions: "read"`, `can_approve_pull_request_reviews: false`
  - `.github/workflows/pipeline.yml`: top-level `contents: read`; `docker-publish` grants `contents: read, packages: write`.
  - `.github/workflows/docs-to-wiki.yml`: top-level `contents: write, pull-requests: write`; triggers on `push`, `repository_dispatch`, `workflow_dispatch`, and `gollum` using `secrets.WIKI_PERSONAL_ACCESS_TOKEN`.

## 4. Entry-Point & Existing Test Baseline (`9b3c59b7a6d6fcde9c4121e620cd7c0c3d50aff3`)

- **HTTP / SSE Routes (`crates/factory-mcp-server/src/lib.rs`)**:
  - Privileged (behind `require_privileged_auth`): `POST /mcp`, `GET /sse`, `POST /feedback`
  - Public / Webhook: `POST /webhooks/github`, `GET /mcp/skills-manifest`, `GET /health`
- **Registered Default MCP Tools (16)**: `execute_code`, `launch_sandbox_pod`, `plan_mission`, `retrieve_context`, `index_code`, `search_jira`, `run_tests`, `security_review`, `update_mission_status`, `invoke_spec_kit`, `speckit_taskstoissues`, `dispatch_deep_research`, `sync_bridge_state`, `list_minio_buckets`, `list_minio_objects`, `inspect_kafka_topic`, `get_factory_status` (17 total registered in `register_default_tools`).
- **Outbound Poller & Event Bridges**: `GitPlatformPoller` (`git_poller.rs`), `PollerDaemonService` (`poller_service.rs`), `CommentControlService` (`comment_control.rs`), `KafkaBridge` (`kafka_bridge.rs`), `SemanticaBridge` (`semantica_bridge.rs`).
- **Existing Security Tests & Ignored Tests**:
  - `crates/factory-mcp-server/tests/route_boundary_tests.rs` (2 active)
  - `crates/factory-mcp-server/tests/run_tests_security_tests.rs` (6 active)
  - `crates/factory-mcp-server/tests/sandbox_driver_tests.rs` (3 active)
  - `crates/factory-mcp-server/tests/webhook_security_tests.rs` (4 active)
  - `crates/factory-mcp-server/tests/security_tests.rs` (**4 ignored tests** — `test_security_review_command_injection`, `test_security_review_hardcoded_secret`, `test_security_review_safe_code`, `test_security_review_sql_injection` — marked `#[ignore = "Requires LiteLLM gateway"]`, NOT executed in ordinary CI).
