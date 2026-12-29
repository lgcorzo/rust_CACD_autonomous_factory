use crate::protocol::{CallToolResult, McpContent};
use crate::tools::Tool;
use async_trait::async_trait;
use serde_json::{Value, json};
use std::env;

pub struct ListMinioObjectsTool;

impl ListMinioObjectsTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ListMinioObjectsTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for ListMinioObjectsTool {
    fn name(&self) -> String {
        "list_minio_objects".to_string()
    }

    fn description(&self) -> String {
        "Lists objects and files stored inside a specific MinIO / S3 bucket with optional prefix filtering.".to_string()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "bucket": {
                    "type": "string",
                    "description": "Name of the MinIO bucket (e.g. 'factory-artifacts')"
                },
                "prefix": {
                    "type": "string",
                    "description": "Optional object key prefix filter"
                }
            },
            "required": ["bucket"]
        })
    }

    async fn call(&self, params: Value) -> anyhow::Result<CallToolResult> {
        let bucket = params["bucket"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'bucket' parameter"))?;
        let prefix = params["prefix"].as_str().unwrap_or("");

        // Security Control: Reject Path Traversal sequences (`..`) in bucket or prefix
        if bucket.contains("..") || prefix.contains("..") || bucket.contains('/') {
            tracing::warn!(
                "Security violation: Path traversal detected in bucket or prefix parameter"
            );
            anyhow::bail!(
                "Security Violation: Path traversal characters '..' or '/' not allowed in bucket name"
            );
        }

        // Security Control: Whitelist authorized buckets to prevent unauthorized S3 bucket scanning
        let allowed_buckets = [
            "factory-artifacts",
            "doc-agent-telemetry",
            "r2r-documents",
            "semantica-provenance",
        ];

        if !allowed_buckets.contains(&bucket) {
            tracing::warn!(
                "Security violation: Access to bucket '{}' is not authorized",
                bucket
            );
            anyhow::bail!(
                "Access Denied: Bucket '{}' is not in authorized whitelist",
                bucket
            );
        }

        let allow_simulated = env::var("FACTORY_ALLOW_SIMULATED_TELEMETRY")
            .map(|v| v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        if !allow_simulated {
            let result = json!({
                "status": "unavailable",
                "provenance": "UNAVAILABLE",
                "bucket": bucket,
                "prefix": prefix,
                "error": "Live MinIO/S3 client is not wired in this MCP server instance."
            });
            return Ok(CallToolResult {
                content: vec![McpContent::Text {
                    text: result.to_string(),
                }],
                is_error: true,
            });
        }

        let endpoint = env::var("MINIO_ENDPOINT")
            .unwrap_or_else(|_| "http://minio.llm-apps.svc.cluster.local:9000".to_string());

        let objects = vec![format!(
            "{}/simulated_object.json",
            prefix.trim_end_matches('/')
        )];

        let result = json!({
            "status": "simulated",
            "provenance": "SIMULATED",
            "endpoint": endpoint,
            "bucket": bucket,
            "prefix": prefix,
            "object_count": objects.len(),
            "objects": objects
        });

        Ok(CallToolResult {
            content: vec![McpContent::Text {
                text: result.to_string(),
            }],
            is_error: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_list_minio_objects_tool_success() {
        let tool = ListMinioObjectsTool::new();
        let params = json!({ "bucket": "factory-artifacts", "prefix": "mission-01" });
        let result = tool.call(params).await.unwrap();
        let text = match &result.content[0] {
            McpContent::Text { text } => text,
            _ => panic!("Expected text content"),
        };
        let val: Value = serde_json::from_str(text).unwrap();
        assert_eq!(val["provenance"], "UNAVAILABLE");
        assert_eq!(val["status"], "unavailable");
        assert_eq!(val["bucket"], "factory-artifacts");
    }

    #[tokio::test]
    async fn test_list_minio_objects_path_traversal_rejected() {
        let tool = ListMinioObjectsTool::new();
        let params = json!({ "bucket": "../etc/passwd", "prefix": "" });
        let err = tool.call(params).await.unwrap_err();
        assert!(err.to_string().contains("Path traversal"));
    }

    #[tokio::test]
    async fn test_list_minio_objects_unauthorized_bucket_rejected() {
        let tool = ListMinioObjectsTool::new();
        let params = json!({ "bucket": "private-customer-vault", "prefix": "" });
        let err = tool.call(params).await.unwrap_err();
        assert!(err.to_string().contains("Access Denied"));
    }
}
