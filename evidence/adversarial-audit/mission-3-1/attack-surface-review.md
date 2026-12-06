# Attack Surface Review (Mission 3.1)

Reviewed across:
- `crates/factory-mcp-server/src/tools/security_review.rs` (`F001`)
- `crates/factory-mcp-server/src/tools/bridge.rs` (`F002`)
- `crates/factory-infrastructure/src/git_poller.rs` & `github.rs` (`F003`)
- `crates/factory-application/src/agents/auditor.rs` (`F004`)
- `crates/factory-mcp-server/src/sandbox.rs` (`F005`)
- `crates/factory-cli/src/evidence.rs` (`F006`)
- `crates/factory-mcp-server/src/lib.rs` (`F007`)
- `crates/factory-mcp-server/src/tools/{get_factory_status,inspect_kafka_topic,list_minio_buckets,list_minio_objects}.rs` (`F008`)
- `.github/workflows/docs-to-wiki.yml` & `scripts/prepare_wiki_for_github.py` (`WIKI-001`)
