use crate::protocol::{CallToolResult, McpContent};
use crate::tools::Tool;
use async_trait::async_trait;
use factory_infrastructure::{MemoryQuery, SemanticaClient};
use serde_json::{Value, json};
use std::sync::Arc;

pub struct QuerySemanticaMemoryTool {
    semantica_client: Option<Arc<dyn SemanticaClient>>,
}

impl QuerySemanticaMemoryTool {
    pub fn new(semantica_client: Option<Arc<dyn SemanticaClient>>) -> Self {
        Self { semantica_client }
    }
}

#[async_trait]
impl Tool for QuerySemanticaMemoryTool {
    fn name(&self) -> String {
        "query_semantica_memory".to_string()
    }

    fn description(&self) -> String {
        "Queries Semantica causal provenance and episodic mission memory (prior decisions and failure guardrails) for a repository and target files.".to_string()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "repo": {"type": "string", "description": "Optional repository slug (org/repo)"},
                "files": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Optional target file paths or AST symbols"
                },
                "query": {"type": "string", "description": "Optional keyword query"},
                "outcome": {"type": "string", "description": "Optional outcome filter (ok|failed|warn|blocked)"},
                "limit": {"type": "integer", "description": "Max items (1-20, default 6)"}
            }
        })
    }

    async fn call(&self, params: Value) -> anyhow::Result<CallToolResult> {
        let Some(ref client) = self.semantica_client else {
            return Ok(CallToolResult {
                content: vec![McpContent::Text {
                    text: json!({
                        "items": [],
                        "summary_markdown": "",
                        "total_matched": 0,
                        "note": "SEMANTICA_URL is unset; active memory query skipped."
                    })
                    .to_string(),
                }],
                is_error: false,
            });
        };

        let files = params
            .get("files")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.as_str().map(ToOwned::to_owned))
                    .collect()
            })
            .unwrap_or_default();

        let query = MemoryQuery {
            repo: params
                .get("repo")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned),
            files,
            query: params
                .get("query")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned),
            outcome: params
                .get("outcome")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned),
            limit: params
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize),
        };

        match client.query_memory(&query).await {
            Ok(resp) => Ok(CallToolResult {
                content: vec![McpContent::Text {
                    text: serde_json::to_string(&resp)?,
                }],
                is_error: false,
            }),
            Err(e) => Ok(CallToolResult {
                content: vec![McpContent::Text {
                    text: format!("Semantica memory query unavailable (fail-open): {}", e),
                }],
                is_error: false,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use factory_infrastructure::{
        Conflict, DecisionRecord, MemoryEntry, MemoryQueryResponse, MissionPlan, ProvenanceReport,
    };

    struct FakeSemanticaClient;

    #[async_trait]
    impl SemanticaClient for FakeSemanticaClient {
        async fn record_decision(&self, _record: &DecisionRecord) -> anyhow::Result<()> {
            Ok(())
        }
        async fn detect_conflicts(&self, _plan: &MissionPlan) -> anyhow::Result<Vec<Conflict>> {
            Ok(vec![])
        }
        async fn verify_provenance(&self, patch_id: &str) -> anyhow::Result<ProvenanceReport> {
            Ok(ProvenanceReport {
                patch_id: patch_id.to_string(),
                is_valid: true,
                ..Default::default()
            })
        }
        async fn query_memory(&self, q: &MemoryQuery) -> anyhow::Result<MemoryQueryResponse> {
            assert_eq!(q.repo.as_deref(), Some("lgcorzo/demo"));
            assert_eq!(q.files, vec!["src/lib.rs".to_string()]);
            Ok(MemoryQueryResponse {
                items: vec![MemoryEntry {
                    decision_id: "exec-1".to_string(),
                    mission_id: "lgcorzo-demo-1".to_string(),
                    repo: "lgcorzo/demo".to_string(),
                    agent_id: "zeroclaw".to_string(),
                    phase: "execute".to_string(),
                    outcome: "ok".to_string(),
                    relation: "IMPLEMENTED_FROM".to_string(),
                    ast_node_ids: vec!["src/lib.rs".to_string()],
                    reasoning: "Added helper".to_string(),
                    timestamp: "2026-12-27T00:00:00Z".to_string(),
                    score: 50,
                }],
                summary_markdown: "### Prior Mission Decisions".to_string(),
                total_matched: 1,
            })
        }
    }

    #[tokio::test]
    async fn test_unconfigured_returns_empty_gracefully() {
        let tool = QuerySemanticaMemoryTool::new(None);
        let res = tool.call(json!({"repo": "lgcorzo/demo"})).await.unwrap();
        assert!(!res.is_error);
        let text = match res.content[0] {
            McpContent::Text { ref text } => text,
            _ => panic!("expected text content"),
        };
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["total_matched"], 0);
    }

    #[tokio::test]
    async fn test_configured_fake_queries_semantica() {
        let tool = QuerySemanticaMemoryTool::new(Some(Arc::new(FakeSemanticaClient)));
        let res = tool
            .call(json!({"repo": "lgcorzo/demo", "files": ["src/lib.rs"], "limit": 4}))
            .await
            .unwrap();
        assert!(!res.is_error);
        let text = match res.content[0] {
            McpContent::Text { ref text } => text,
            _ => panic!("expected text content"),
        };
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["total_matched"], 1);
    }
}
