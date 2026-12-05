use crate::protocol::CallToolResult;
use crate::tools::Tool;
use async_trait::async_trait;
use factory_core::security::mission_id::validate_mission_id;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

pub struct BridgeTool;

impl BridgeTool {
    fn determine_writable_base_dir() -> PathBuf {
        if let Ok(metadata) = fs::metadata(".") {
            if !metadata.permissions().readonly() {
                let probe_name = format!(".test_write_perm_bridge_{}", uuid::Uuid::new_v4());
                if let Ok(temp_test) = fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&probe_name)
                {
                    drop(temp_test);
                    let _ = fs::remove_file(&probe_name);
                    return PathBuf::from(".");
                }
            }
        }
        let tmp = PathBuf::from("/tmp");
        if tmp.exists() {
            tmp
        } else {
            std::env::temp_dir()
        }
    }

    fn get_checkpoint_path(mission_id: &str) -> anyhow::Result<PathBuf> {
        let valid_id = validate_mission_id(mission_id).map_err(|e| anyhow::anyhow!(e))?;
        let base = Self::determine_writable_base_dir();
        Ok(base.join(format!("checkpoints/bridge_state_{}.json", valid_id)))
    }

    pub fn load_state(mission_id: &str) -> anyhow::Result<Value> {
        let path = Self::get_checkpoint_path(mission_id)?;
        if !path.exists() {
            return Ok(json!({
                "status": "not_found",
                "message": format!("No checkpoint found for mission {}", mission_id)
            }));
        }

        let content = fs::read_to_string(&path)?;
        let state: Value = serde_json::from_str(&content)?;
        Ok(state)
    }

    pub fn save_state(mission_id: &str, state: Value) -> anyhow::Result<Value> {
        let path = Self::get_checkpoint_path(mission_id)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_string_pretty(&state)?;
        let tmp_path = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        fs::write(&tmp_path, content)?;
        if let Err(err) = fs::rename(&tmp_path, &path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }

        Ok(json!({
            "status": "success",
            "message": format!("Checkpoint saved for mission {}", mission_id)
        }))
    }
}

#[async_trait]
impl Tool for BridgeTool {
    fn name(&self) -> String {
        "sync_bridge_state".to_string()
    }

    fn description(&self) -> String {
        "Sync Spec-Kit and Superpowers state. Use action='load' to read the state or action='save' with a 'state' object to persist it.".to_string()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "mission_id": {
                    "type": "string",
                    "description": "The mission ID to sync state for"
                },
                "action": {
                    "type": "string",
                    "enum": ["load", "save"],
                    "description": "The action to perform: load or save"
                },
                "state": {
                    "type": "object",
                    "description": "The state object to save (only required if action is 'save')"
                }
            },
            "required": ["mission_id", "action"]
        })
    }

    async fn call(&self, params: Value) -> anyhow::Result<CallToolResult> {
        let raw_mission_id = match params.get("mission_id").and_then(|v| v.as_str()) {
            Some(id) => id,
            None => {
                return Ok(CallToolResult {
                    content: vec![crate::protocol::McpContent::Text {
                        text: "Error: Missing or invalid 'mission_id'.".to_string(),
                    }],
                    is_error: true,
                });
            }
        };

        let mission_id = match validate_mission_id(raw_mission_id) {
            Ok(id) => id,
            Err(err) => {
                return Ok(CallToolResult {
                    content: vec![crate::protocol::McpContent::Text {
                        text: format!("Error: {err}"),
                    }],
                    is_error: true,
                });
            }
        };

        let action = params
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing or invalid 'action'"))?;

        let result = match action {
            "load" => Self::load_state(mission_id)?,
            "save" => {
                let state = params
                    .get("state")
                    .filter(|v| v.is_object())
                    .cloned()
                    .ok_or_else(|| {
                        anyhow::anyhow!("Missing or non-object 'state' for save action")
                    })?;
                Self::save_state(mission_id, state)?
            }
            _ => anyhow::bail!("Invalid action. Must be 'load' or 'save'"),
        };

        Ok(CallToolResult {
            content: vec![crate::protocol::McpContent::Text {
                text: serde_json::to_string_pretty(&result)?,
            }],
            is_error: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_bridge_tool_path_traversal_rejected() {
        let tool = BridgeTool;

        for bad in [
            "../malicious_mission",
            "",
            "mission\n123",
            "mission\x1b[31m",
            "mission\u{202E}rtl",
            "-leading-dash",
            ".hidden",
        ] {
            let params = json!({
                "mission_id": bad,
                "action": "load"
            });

            let result = tool.call(params).await.unwrap();
            assert!(result.is_error, "expected rejection for {bad:?}");

            if let crate::protocol::McpContent::Text { text } = &result.content[0] {
                assert!(text.contains("Error: Invalid mission_id:"));
            } else {
                panic!("Expected text content");
            }

            // Lower-level public functions must also enforce validation directly (DG-ADV-002)
            assert!(BridgeTool::load_state(bad).is_err());
            assert!(BridgeTool::save_state(bad, json!({"x": 1})).is_err());
        }
    }

    #[tokio::test]
    async fn test_bridge_tool_valid_mission_id_and_atomic_concurrent_saves() {
        let tool = BridgeTool;
        let test_mission_id = format!("test_mission_valid_{}", uuid::Uuid::new_v4().simple());

        let mut handles = Vec::new();
        for i in 0..8 {
            let mid = test_mission_id.clone();
            handles.push(tokio::spawn(async move {
                BridgeTool::save_state(&mid, json!({ "step": i, "data": "atomic" })).unwrap();
            }));
        }
        for h in handles {
            h.await.unwrap();
        }

        let load_params = json!({
            "mission_id": test_mission_id,
            "action": "load"
        });

        let load_result = tool.call(load_params).await.unwrap();
        assert!(!load_result.is_error);
        if let crate::protocol::McpContent::Text { text } = &load_result.content[0] {
            let parsed: Value = serde_json::from_str(text).unwrap();
            assert_eq!(parsed["data"], "atomic");
        }

        if let Ok(checkpoint_path) = BridgeTool::get_checkpoint_path(&test_mission_id) {
            let _ = std::fs::remove_file(checkpoint_path);
        }
    }
}
