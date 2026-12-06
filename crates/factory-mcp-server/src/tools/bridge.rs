use crate::protocol::CallToolResult;
use crate::tools::Tool;
use async_trait::async_trait;
use factory_core::security::mission_id::validate_mission_id;
use serde_json::{json, Value};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub struct BridgeTool {
    custom_base_dir: Option<PathBuf>,
}

impl Default for BridgeTool {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeTool {
    pub fn new() -> Self {
        Self {
            custom_base_dir: None,
        }
    }

    pub fn with_base_dir(base_dir: PathBuf) -> Self {
        Self {
            custom_base_dir: Some(base_dir),
        }
    }

    fn determine_writable_base_dir() -> PathBuf {
        if let Ok(metadata) = fs::symlink_metadata(".") {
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

    /// Validates `mission_id` BEFORE any filesystem operation, verifies that neither the
    /// checkpoints directory nor target file is a symlink, and enforces canonical containment.
    fn resolve_safe_checkpoint_path(
        base_override: Option<&Path>,
        mission_id: &str,
    ) -> anyhow::Result<(PathBuf, PathBuf)> {
        let valid_id = validate_mission_id(mission_id).map_err(|e| anyhow::anyhow!(e))?;

        let raw_base = match base_override {
            Some(b) => b.to_path_buf(),
            None => Self::determine_writable_base_dir(),
        };
        if !raw_base.exists() {
            fs::create_dir_all(&raw_base)?;
        }
        let canonical_base = fs::canonicalize(&raw_base)?;
        let checkpoints_dir = canonical_base.join("checkpoints");

        if checkpoints_dir.exists() {
            let meta = fs::symlink_metadata(&checkpoints_dir)?;
            if meta.file_type().is_symlink() {
                anyhow::bail!("Security violation: checkpoints directory must not be a symlink");
            }
        } else {
            fs::create_dir_all(&checkpoints_dir)?;
        }

        let canonical_checkpoints = fs::canonicalize(&checkpoints_dir)?;
        if !canonical_checkpoints.starts_with(&canonical_base) {
            anyhow::bail!("Security violation: checkpoints directory escaped permitted root");
        }

        let target = canonical_checkpoints.join(format!("bridge_state_{}.json", valid_id));
        if target.parent() != Some(canonical_checkpoints.as_path()) {
            anyhow::bail!("Security violation: resolved checkpoint path escaped checkpoints root");
        }

        if let Ok(target_meta) = fs::symlink_metadata(&target) {
            if target_meta.file_type().is_symlink() {
                anyhow::bail!("Security violation: checkpoint target file must not be a symlink");
            }
        }

        Ok((canonical_checkpoints, target))
    }

    pub fn load_state(mission_id: &str) -> anyhow::Result<Value> {
        Self::load_state_in(None, mission_id)
    }

    pub fn load_state_in(base_override: Option<&Path>, mission_id: &str) -> anyhow::Result<Value> {
        let (canonical_checkpoints, path) =
            Self::resolve_safe_checkpoint_path(base_override, mission_id)?;

        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(json!({
                    "status": "not_found",
                    "message": format!("No checkpoint found for mission {}", mission_id)
                }));
            }
            Err(e) => return Err(e.into()),
        };

        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            anyhow::bail!("Security violation: checkpoint target is not a regular file");
        }

        let canonical_file = fs::canonicalize(&path)?;
        if !canonical_file.starts_with(&canonical_checkpoints) {
            anyhow::bail!("Security violation: canonical checkpoint path escaped root");
        }

        let mut file = fs::OpenOptions::new().read(true).open(&canonical_file)?;
        // Re-verify metadata on open handle/path to guard against TOCTOU swap
        let post_open_canon = fs::canonicalize(&path)?;
        if !post_open_canon.starts_with(&canonical_checkpoints)
            || fs::symlink_metadata(&path)?.file_type().is_symlink()
        {
            anyhow::bail!("Security violation: TOCTOU symlink swap detected on checkpoint read");
        }

        let mut content = String::new();
        file.read_to_string(&mut content)?;
        let state: Value = serde_json::from_str(&content)?;
        Ok(state)
    }

    pub fn save_state(mission_id: &str, state: Value) -> anyhow::Result<Value> {
        Self::save_state_in(None, mission_id, state)
    }

    pub fn save_state_in(
        base_override: Option<&Path>,
        mission_id: &str,
        state: Value,
    ) -> anyhow::Result<Value> {
        let (canonical_checkpoints, path) =
            Self::resolve_safe_checkpoint_path(base_override, mission_id)?;

        let content = serde_json::to_string_pretty(&state)?;
        let tmp_path = canonical_checkpoints.join(format!(
            ".bridge_state_{}.{}.tmp",
            mission_id,
            uuid::Uuid::new_v4()
        ));

        {
            use std::io::Write;
            let mut tmp_file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&tmp_path)?;
            tmp_file.write_all(content.as_bytes())?;
            tmp_file.sync_all()?;
        }

        if let Ok(existing_meta) = fs::symlink_metadata(&path) {
            if existing_meta.file_type().is_symlink() {
                let _ = fs::remove_file(&tmp_path);
                anyhow::bail!("Security violation: refusing to overwrite symlink checkpoint");
            }
        }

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

        let base_ref = self.custom_base_dir.as_deref();
        let result = match action {
            "load" => Self::load_state_in(base_ref, mission_id)?,
            "save" => {
                let state = params
                    .get("state")
                    .filter(|v| v.is_object())
                    .cloned()
                    .ok_or_else(|| {
                        anyhow::anyhow!("Missing or non-object 'state' for save action")
                    })?;
                Self::save_state_in(base_ref, mission_id, state)?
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
    async fn test_bridge_tool_path_traversal_and_symlink_escape_rejected() {
        let tmp_root = std::env::temp_dir().join(format!("bridge_f002_{}", uuid::Uuid::new_v4()));
        let outside_dir =
            std::env::temp_dir().join(format!("bridge_outside_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp_root).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_secret = outside_dir.join("secret.json");
        fs::write(&outside_secret, "{\"secret\": \"do-not-read\"}").unwrap();

        let tool = BridgeTool::with_base_dir(tmp_root.clone());

        // 1. Exhaustive traversal, Windows drive, encoded, repeated separators, Unicode normalization
        for bad in [
            "../malicious_mission",
            "..\\malicious_mission",
            "/etc/passwd",
            "C:\\Windows\\System32",
            "C:/secret",
            "%2e%2e%2fsecret",
            "%252e%252e%252fsecret",
            "mission//nested",
            "mission\\\\nested",
            "sub/nested",
            "\u{FF0E}\u{FF0E}",
            "m\u{0301}ission",
            "",
            "mission\n123",
            "mission\x1b[31m",
            "-leading-dash",
            ".hidden",
        ] {
            let res = tool
                .call(json!({ "mission_id": bad, "action": "load" }))
                .await
                .unwrap();
            assert!(res.is_error, "expected rejection for {bad:?}");
            assert!(BridgeTool::load_state_in(Some(&tmp_root), bad).is_err());
            assert!(BridgeTool::save_state_in(Some(&tmp_root), bad, json!({"x": 1})).is_err());
        }

        // 2. Symlink escape on individual checkpoint file
        #[cfg(unix)]
        {
            let ckpt_dir = tmp_root.join("checkpoints");
            fs::create_dir_all(&ckpt_dir).unwrap();
            let symlink_file = ckpt_dir.join("bridge_state_symlinked.json");
            std::os::unix::fs::symlink(&outside_secret, &symlink_file).unwrap();

            let load_err = BridgeTool::load_state_in(Some(&tmp_root), "symlinked").unwrap_err();
            assert!(load_err.to_string().contains("symlink"));

            let save_err =
                BridgeTool::save_state_in(Some(&tmp_root), "symlinked", json!({"overwrite": true}))
                    .unwrap_err();
            assert!(save_err.to_string().contains("symlink"));
            assert_eq!(
                fs::read_to_string(&outside_secret).unwrap(),
                "{\"secret\": \"do-not-read\"}"
            );

            // 3. Symlink escape on checkpoints directory itself
            let tmp_root_dir_link =
                std::env::temp_dir().join(format!("bridge_dirlink_{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&tmp_root_dir_link).unwrap();
            std::os::unix::fs::symlink(&outside_dir, tmp_root_dir_link.join("checkpoints"))
                .unwrap();
            assert!(BridgeTool::save_state_in(Some(&tmp_root_dir_link), "m1", json!({})).is_err());
            let _ = fs::remove_dir_all(&tmp_root_dir_link);
        }

        let _ = fs::remove_dir_all(&tmp_root);
        let _ = fs::remove_dir_all(&outside_dir);
    }

    #[tokio::test]
    async fn test_bridge_tool_valid_mission_id_and_atomic_concurrent_saves() {
        let tmp_root = std::env::temp_dir().join(format!("bridge_conc_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp_root).unwrap();
        let tool = BridgeTool::with_base_dir(tmp_root.clone());
        let test_mission_id = format!("test_mission_valid_{}", uuid::Uuid::new_v4().simple());

        let mut handles = Vec::new();
        for i in 0..8 {
            let mid = test_mission_id.clone();
            let root = tmp_root.clone();
            handles.push(tokio::spawn(async move {
                BridgeTool::save_state_in(
                    Some(&root),
                    &mid,
                    json!({ "step": i, "data": "atomic" }),
                )
                .unwrap();
            }));
        }
        for h in handles {
            h.await.unwrap();
        }

        let load_result = tool
            .call(json!({ "mission_id": test_mission_id, "action": "load" }))
            .await
            .unwrap();
        assert!(!load_result.is_error);
        if let crate::protocol::McpContent::Text { text } = &load_result.content[0] {
            let parsed: Value = serde_json::from_str(text).unwrap();
            assert_eq!(parsed["data"], "atomic");
        }

        let _ = fs::remove_dir_all(&tmp_root);
    }
}
