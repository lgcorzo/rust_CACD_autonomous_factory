use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DecisionRecord {
    pub decision_id: String,
    pub agent_id: String,
    pub mission_id: String,
    pub reasoning: String,
    pub ast_node_ids: Vec<String>,
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MissionPlan {
    pub mission_id: String,
    pub title: String,
    pub spec_content: String,
    pub constitution_rules: Vec<String>,
    pub proposed_tasks: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Conflict {
    pub conflict_id: String,
    pub rule_violated: String,
    pub description: String,
    pub severity: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ProvenanceReport {
    pub patch_id: String,
    pub is_valid: bool,
    pub causal_chain: Vec<String>,
    pub policy_violations: Vec<String>,
    #[serde(default)]
    pub dag_continuous: Option<bool>,
    #[serde(default)]
    pub edge_count: Option<usize>,
    #[serde(default)]
    pub phases_present: Vec<String>,
    #[serde(default)]
    pub missing_phases: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MemoryQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryEntry {
    pub decision_id: String,
    pub mission_id: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub relation: String,
    #[serde(default)]
    pub ast_node_ids: Vec<String>,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub score: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MemoryQueryResponse {
    #[serde(default)]
    pub items: Vec<MemoryEntry>,
    #[serde(default)]
    pub summary_markdown: String,
    #[serde(default)]
    pub total_matched: usize,
}

#[cfg_attr(any(test, feature = "test-utils"), mockall::automock)]
#[async_trait]
pub trait SemanticaClient: Send + Sync {
    async fn record_decision(&self, record: &DecisionRecord) -> anyhow::Result<()>;
    async fn detect_conflicts(&self, plan: &MissionPlan) -> anyhow::Result<Vec<Conflict>>;
    async fn verify_provenance(&self, patch_id: &str) -> anyhow::Result<ProvenanceReport>;
    async fn query_memory(&self, query: &MemoryQuery) -> anyhow::Result<MemoryQueryResponse>;
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct SemanticaHealthStatus {
    pub status: String,
    #[serde(default)]
    pub version: Option<String>,
}

pub struct HttpSemanticaClient {
    endpoint: String,
    nhi_identity: Option<String>,
    client: reqwest::Client,
}

impl HttpSemanticaClient {
    pub fn new(endpoint: String, nhi_identity: Option<String>) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            endpoint,
            nhi_identity,
            client,
        }
    }

    pub async fn health(&self) -> anyhow::Result<SemanticaHealthStatus> {
        let url = format!("{}/health", self.endpoint.trim_end_matches('/'));
        let mut req = self.client.get(&url);
        if let Some(ref nhi) = self.nhi_identity {
            req = req.header("X-NHI-Signature", nhi);
        }
        let res = req.send().await?;
        if !res.status().is_success() {
            anyhow::bail!(
                "Semantica health check failed with status: {}",
                res.status()
            );
        }
        let health: SemanticaHealthStatus = res.json().await?;
        Ok(health)
    }
}

#[async_trait]
impl SemanticaClient for HttpSemanticaClient {
    async fn record_decision(&self, record: &DecisionRecord) -> anyhow::Result<()> {
        let url = format!("{}/v1/decisions", self.endpoint.trim_end_matches('/'));
        let mut req = self.client.post(&url).json(record);

        if let Some(ref nhi) = self.nhi_identity {
            req = req.header("X-NHI-Signature", nhi);
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            anyhow::bail!(
                "Semantica record_decision failed with status: {}",
                res.status()
            );
        }

        Ok(())
    }

    async fn detect_conflicts(&self, plan: &MissionPlan) -> anyhow::Result<Vec<Conflict>> {
        let url = format!(
            "{}/v1/conflicts/detect",
            self.endpoint.trim_end_matches('/')
        );
        let mut req = self.client.post(&url).json(plan);

        if let Some(ref nhi) = self.nhi_identity {
            req = req.header("X-NHI-Signature", nhi);
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            anyhow::bail!(
                "Semantica detect_conflicts failed with status: {}",
                res.status()
            );
        }

        let conflicts: Vec<Conflict> = res.json().await?;
        Ok(conflicts)
    }

    async fn verify_provenance(&self, patch_id: &str) -> anyhow::Result<ProvenanceReport> {
        let url = format!(
            "{}/v1/provenance/verify/{}",
            self.endpoint.trim_end_matches('/'),
            patch_id
        );
        let mut req = self.client.get(&url);

        if let Some(ref nhi) = self.nhi_identity {
            req = req.header("X-NHI-Signature", nhi);
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            anyhow::bail!(
                "Semantica verify_provenance failed with status: {}",
                res.status()
            );
        }

        let report: ProvenanceReport = res.json().await?;
        Ok(report)
    }

    async fn query_memory(&self, query: &MemoryQuery) -> anyhow::Result<MemoryQueryResponse> {
        let url = format!("{}/v1/memory/query", self.endpoint.trim_end_matches('/'));
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(ref repo) = query.repo {
            if !repo.trim().is_empty() {
                params.push(("repo", repo.trim().to_string()));
            }
        }
        if !query.files.is_empty() {
            params.push(("files", query.files.join(",")));
        }
        if let Some(ref q) = query.query {
            if !q.trim().is_empty() {
                params.push(("q", q.trim().to_string()));
            }
        }
        if let Some(ref outcome) = query.outcome {
            if !outcome.trim().is_empty() {
                params.push(("outcome", outcome.trim().to_string()));
            }
        }
        if let Some(limit) = query.limit {
            params.push(("limit", limit.to_string()));
        }

        let mut req = self
            .client
            .get(&url)
            .timeout(std::time::Duration::from_secs(5))
            .query(&params);
        if let Some(ref nhi) = self.nhi_identity {
            req = req.header("X-NHI-Signature", nhi);
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            anyhow::bail!(
                "Semantica query_memory failed with status: {}",
                res.status()
            );
        }
        let body: MemoryQueryResponse = res.json().await?;
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_mock_semantica_client() {
        let mut mock = MockSemanticaClient::new();
        mock.expect_record_decision().times(1).returning(|_| Ok(()));

        let record = DecisionRecord {
            decision_id: "dec-123".to_string(),
            agent_id: "zeroclaw-01".to_string(),
            mission_id: "mis-456".to_string(),
            reasoning: "Refactored module to reduce cyclomatic complexity".to_string(),
            ast_node_ids: vec!["fn_parse_ast".to_string()],
            timestamp: "2026-08-13T17:00:00Z".to_string(),
            parent_id: None,
            lane_id: None,
            relation: None,
            repo: None,
            phase: None,
            outcome: None,
        };

        let val_none = serde_json::to_value(&record).unwrap();
        assert!(val_none.get("parent_id").is_none());
        assert!(val_none.get("lane_id").is_none());
        assert!(val_none.get("relation").is_none());
        assert!(val_none.get("repo").is_none());
        assert!(val_none.get("phase").is_none());
        assert!(val_none.get("outcome").is_none());

        let linked = DecisionRecord {
            parent_id: Some("plan-mis-456".to_string()),
            lane_id: Some("T001".to_string()),
            relation: Some("IMPLEMENTED_FROM".to_string()),
            repo: Some("lgcorzo/demo".to_string()),
            phase: Some("execute".to_string()),
            outcome: Some("ok".to_string()),
            ..record.clone()
        };
        let val_some = serde_json::to_value(&linked).unwrap();
        assert_eq!(val_some["parent_id"], "plan-mis-456");
        assert_eq!(val_some["lane_id"], "T001");
        assert_eq!(val_some["relation"], "IMPLEMENTED_FROM");
        assert_eq!(val_some["repo"], "lgcorzo/demo");
        assert_eq!(val_some["phase"], "execute");
        assert_eq!(val_some["outcome"], "ok");

        // Backward-compat: older ProvenanceReport JSON omits new fields
        let legacy: ProvenanceReport = serde_json::from_value(serde_json::json!({
            "patch_id": "p1",
            "is_valid": true,
            "causal_chain": ["a"],
            "policy_violations": []
        }))
        .unwrap();
        assert!(legacy.dag_continuous.is_none());
        assert!(legacy.edge_count.is_none());
        assert!(legacy.phases_present.is_empty());

        let res = mock.record_decision(&record).await;
        assert!(res.is_ok());
    }

    #[tokio::test]
    async fn test_mock_detect_conflicts() {
        let mut mock = MockSemanticaClient::new();
        mock.expect_detect_conflicts().times(1).returning(|_| {
            Ok(vec![Conflict {
                conflict_id: "conf-1".to_string(),
                rule_violated: "constitution_rule_lat_01".to_string(),
                description: "Proposed design exceeds max response latency".to_string(),
                severity: "HIGH".to_string(),
            }])
        });

        let plan = MissionPlan {
            mission_id: "m-1".to_string(),
            title: "Add Caching Layer".to_string(),
            spec_content: "High performance cache".to_string(),
            constitution_rules: vec!["max_latency_ms=50".to_string()],
            proposed_tasks: vec!["Deploy Redis".to_string()],
        };

        let conflicts = mock.detect_conflicts(&plan).await.unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].severity, "HIGH");
    }

    #[tokio::test]
    async fn test_mock_query_memory() {
        let mut mock = MockSemanticaClient::new();
        mock.expect_query_memory().times(1).returning(|q| {
            assert_eq!(q.repo.as_deref(), Some("lgcorzo/demo"));
            Ok(MemoryQueryResponse {
                items: vec![MemoryEntry {
                    decision_id: "val-fail-1".to_string(),
                    mission_id: "lgcorzo-demo-1".to_string(),
                    repo: "lgcorzo/demo".to_string(),
                    agent_id: "zeroclaw-validator".to_string(),
                    phase: "validate".to_string(),
                    outcome: "failed".to_string(),
                    relation: "VALIDATION_FAILED".to_string(),
                    ast_node_ids: vec!["src/lib.rs".to_string()],
                    reasoning: "clippy failed".to_string(),
                    timestamp: "2026-12-27T00:00:00Z".to_string(),
                    score: 100,
                }],
                summary_markdown: "### Prior Failure Guardrails".to_string(),
                total_matched: 1,
            })
        });
        let resp = mock
            .query_memory(&MemoryQuery {
                repo: Some("lgcorzo/demo".to_string()),
                files: vec!["src/lib.rs".to_string()],
                limit: Some(6),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(resp.total_matched, 1);
        assert_eq!(resp.items[0].outcome, "failed");
    }
}
