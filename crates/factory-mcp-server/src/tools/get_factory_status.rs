use crate::protocol::{CallToolResult, McpContent};
use crate::tools::Tool;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::env;

pub struct GetFactoryStatusTool;

impl GetFactoryStatusTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for GetFactoryStatusTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for GetFactoryStatusTool {
    fn name(&self) -> String {
        "get_factory_status".to_string()
    }

    fn description(&self) -> String {
        "Returns the operational status of the Dark Gravity Autonomous Factory with explicit provenance (LIVE, MOCK, SIMULATED, or UNAVAILABLE).".to_string()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {},
            "required": []
        })
    }

    async fn call(&self, _params: Value) -> anyhow::Result<CallToolResult> {
        let allow_simulated = env::var("FACTORY_ALLOW_SIMULATED_TELEMETRY")
            .map(|v| v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        if allow_simulated {
            let result = json!({
                "status": "simulated",
                "provenance": "SIMULATED",
                "aethelgard_sast_threshold": 8.0,
                "gvisor_sandbox_ram_limit_mib": 30,
                "note": "Simulated telemetry enabled via FACTORY_ALLOW_SIMULATED_TELEMETRY; not a live cluster observation."
            });
            return Ok(CallToolResult {
                content: vec![McpContent::Text {
                    text: result.to_string(),
                }],
                is_error: false,
            });
        }

        let result = json!({
            "status": "unavailable",
            "provenance": "UNAVAILABLE",
            "error": "Live Kubernetes/Hatchet/Semantica telemetry client is not wired in this MCP server instance."
        });

        Ok(CallToolResult {
            content: vec![McpContent::Text {
                text: result.to_string(),
            }],
            is_error: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_get_factory_status_tool_fails_closed_unavailable_by_default() {
        let tool = GetFactoryStatusTool::new();
        let result = tool.call(json!({})).await.unwrap();
        assert!(result.is_error);
        let text = match &result.content[0] {
            McpContent::Text { text } => text,
            _ => panic!("Expected text content"),
        };
        let val: Value = serde_json::from_str(text).unwrap();
        assert_eq!(val["provenance"], "UNAVAILABLE");
        assert_eq!(val["status"], "unavailable");
    }
}
