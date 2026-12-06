# Remediation Record (Mission 3.1)

| Finding | Severity | Affected Component | Root Cause | Final Status |
|:---|:---|:---|:---|:---|
| `F001` | `CRITICAL` | `security_review.rs`, `zeroclaw.rs`, `autonomous_mission.rs` | Heuristic-only fallback returned `approved` when LiteLLM was unreachable | `CLOSED` |
| `F002` | `HIGH` | `bridge.rs` | Missing canonicalized root containment and symlink checks | `CLOSED` |
| `F003` | `HIGH` | `git_poller.rs`, `github.rs` | Missing `author_association`, trusted-author, and repo/PR URL consistency checks | `CLOSED` |
| `F004` | `HIGH` | `auditor.rs` | Missing `caller_identity` validation and strict target/mission binding | `CLOSED` |
| `F005` | `HIGH` | `sandbox.rs`, Host `gh` CLI / Ruleset `14971179` | Subprocess env stripped, but workstation owner PAT + `required_approving_review_count: 0` remain external | `OPEN` |
| `F006` | `MEDIUM` | `evidence.rs` | Missing canonicalized root containment and symlink segment checks | `CLOSED` |
| `F007` | `MEDIUM` | `lib.rs` (`McpServer`) | `x-mcp-client-id` trusted for SSE session ownership | `CLOSED` |
| `F008` | `MEDIUM` | `get_factory_status.rs`, `inspect_kafka_topic.rs`, `list_minio_*.rs` | Hardcoded stub telemetry returned `status: "success"` / `"healthy"` | `CLOSED` |
| `WIKI-001` | `HIGH` | `docs-to-wiki.yml`, `prepare_wiki_for_github.py` | Reverse wiki sync lacked symlink/containment guards; `gollum` uses `WIKI_PERSONAL_ACCESS_TOKEN` | `PARTIAL` |
