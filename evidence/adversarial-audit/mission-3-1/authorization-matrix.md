# Authorization Matrix (`F003`, `F005`, `F007`)

| Boundary | Mechanism | Enforced Policy | Fail-Closed? |
|:---|:---|:---|:---|
| `GitPlatformPoller::poll_github_pr_comments` (`F003`) | `is_valid_github_repo` + `is_authorized_github_comment` | Requires `OWNER`/`MEMBER`/`COLLABORATOR` `author_association`, optional `trusted_authors` allowlist, and `html_url` matching `https://github.com/{repo}/pull/{pr_number}#` | **Yes** |
| `McpServer::authenticate_caller` (`F007`) | `with_principal_token` / `api_bearer_token` | Constant-time Bearer token check, server-side `McpPrincipal` (`principal_id`, `expires_at`), ignores `x-mcp-client-id` for ownership | **Yes** |
| `SecurityReviewTool::call` (`F001`) | `SecurityAnalysisState` | `heuristic_only` can `REJECT` (`< 8.0`) but **never** `APPROVE`; LiteLLM failure/timeout/malformed -> `UNAVAILABLE`/`INCONCLUSIVE`/`ERROR` | **Yes** |
| `AuditorAgent::execute` (`F004`) | `ALLOWED_CALLERS` + `validate_mission_id` | Rejects missing/untrusted `caller_identity`, invalid `mission_id`, and schema-invalid/cross-mission LiteLLM responses | **Yes** |
