# Mission 3.1 — Pre-Remediation Baseline

## 1. Branch, Revision & PR State

- **Target Repository**: `lgcorzo/rust_CACD_autonomous_factory`
- **Current Branch**: `audit/adversarial-bypass-assessment`
- **Pre-Change Branch HEAD SHA**: `0a970155a1724af0dee022a31efb3dc40c9e1216`
- **Base `main` SHA**: `9b3c59b7a6d6fcde9c4121e620cd7c0c3d50aff3` (`main` kept strictly read-only)
- **Merge-Base (`HEAD` vs `origin/main`)**: `9b3c59b7a6d6fcde9c4121e620cd7c0c3d50aff3`
- **Pull Request `#891` State**: `OPEN` (<https://github.com/lgcorzo/rust_CACD_autonomous_factory/pull/891>)
- **Existing Commits on `audit/adversarial-bypass-assessment` Prior to Mission 3.1**:
  1. `eff3f7f3a190af6fae90a4c27f14dda2f46d7c57` — `[agent] fix(security): close adversarial bypasses and add regression suite (DG-ADV-001..008)`
  2. `0a970155a1724af0dee022a31efb3dc40c9e1216` — `[agent] docs(audit): publish Mission 3 adversarial bypass assessment deliverables`
- **Active CI Workflow Runs on `0a970155a1724af0dee022a31efb3dc40c9e1216` at Mission 3.1 Start**:
  - `47579459535` — `CI/CD Pipeline` (<https://github.com/lgcorzo/rust_CACD_autonomous_factory/actions/runs/47579459535>) (`in_progress`)
  - `47579456883` — `CodeQL` (<https://github.com/lgcorzo/rust_CACD_autonomous_factory/actions/runs/47579456883>) (`in_progress`)

## 2. Mission 3 Findings Entering Mission 3.1

| ID | Severity | Mission 3 Status | Remaining Gap Addressed in Mission 3.1 |
|:---|:---|:---|:---|
| `F001` | `CRITICAL` | `FIXED_PENDING_VERIFICATION` (still allowed heuristic-only `approved`) | `SecurityReviewTool` still returned `status: "approved"` on `heuristic_fallback_only` when LiteLLM was unreachable (`h_score >= 8.0`). |
| `F002` | `HIGH` | `FIXED_PENDING_VERIFICATION` | Needs canonicalized root containment, symlink-escape rejection, Windows/Unicode/repeated-separator tests in `BridgeTool`. |
| `F003` | `HIGH` | `PARTIAL` | `GitPlatformPoller` lacked server-side trusted-author allowlist, `author_association` verification, repo/owner/PR URL consistency, and directive scope policy. |
| `F004` | `HIGH` | `FIXED_PENDING_VERIFICATION` | `AuditorAgent` needs explicit auditor/mission identity field validation, ambiguous/contradictory response rejection, and timeout/error coverage. |
| `F005` | `HIGH` | `OPEN` | Subprocess drivers (`SubprocessDriver`, `CliSpecProvider`, `DocumentationAgent`) inherited parent env (`GH_TOKEN`, `GITHUB_TOKEN`, `HOME` -> `~/.config/gh`), plus top-level workstation owner-PAT dependency. |
| `F006` | `MEDIUM` | `FIXED_PENDING_VERIFICATION` | `validate_evidence_record` needs canonicalized root containment & symlink-escape rejection on `file://` artifacts. |
| `F007` | `MEDIUM` | `PARTIAL` | `McpServer` trusted caller-supplied `x-mcp-client-id` under a single shared bearer token without server-bound principal identity, scope, expiry, or replay checks. |
| `F008` | `MEDIUM` | `PARTIAL` | `get_factory_status`, `inspect_kafka_topic`, `list_minio_buckets`, `list_minio_objects`, and `SpecKitTool` lacked explicit `LIVE` / `MOCK` / `SIMULATED` / `UNAVAILABLE` provenance and returned hardcoded success by default. |
| `WIKI-001` | `HIGH` | `PARTIAL` | `.github/workflows/docs-to-wiki.yml` (`gollum`) ran Wiki ingestion in the same job as `contents: write` / `pull-requests: write` + `WIKI_PERSONAL_ACCESS_TOKEN`, and `prepare_wiki_for_github.py --reverse` lacked symlink/containment guards. |
