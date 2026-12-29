use crate::protocol::CallToolResult;
use crate::tools::Tool;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpecKitCommand {
    Brainstorming,
    DispatchingParallelAgents,
    ExecutingPlans,
    FinishingADevelopmentBranch,
    ReceivingCodeReview,
    RequestingCodeReview,
    SubagentDrivenDevelopment,
    SystematicDebugging,
    TestDrivenDevelopment,
    UsingGitWorktrees,
    UsingSuperpowers,
    VerificationBeforeCompletion,
    WritingPlans,
    WritingSkills,
    Init,
    Specify,
    Plan,
    Execute,
    Verify,
    GitCommit,
}

#[async_trait]
pub trait SpecProvider: Send + Sync {
    async fn invoke(&self, command: SpecKitCommand, args: Vec<String>) -> anyhow::Result<String>;
}

#[derive(Debug, Clone)]
pub struct MockSpecProvider {
    specs_dir: std::path::PathBuf,
    base_dir: std::path::PathBuf,
}

impl MockSpecProvider {
    pub fn new(specs_dir: std::path::PathBuf) -> Self {
        let base_dir = Self::determine_writable_base_dir();
        Self {
            specs_dir,
            base_dir,
        }
    }

    fn determine_writable_base_dir() -> std::path::PathBuf {
        // Check if current directory is writable by attempting to test a temporary file or check permissions
        if let Ok(metadata) = std::fs::metadata(".") {
            if !metadata.permissions().readonly() {
                // Double check by attempting a small test or checking if we can write
                if tokio::runtime::Handle::try_current().is_ok() || true {
                    if let Ok(temp_test) = std::fs::OpenOptions::new()
                        .create(true)
                        .truncate(true)
                        .write(true)
                        .open(".test_write_perm")
                    {
                        drop(temp_test);
                        let _ = std::fs::remove_file(".test_write_perm");
                        return std::path::PathBuf::from(".");
                    }
                }
            }
        }
        // Fall back to /tmp or system temp directory
        let tmp = std::path::PathBuf::from("/tmp");
        if tmp.exists() {
            tmp
        } else {
            std::env::temp_dir()
        }
    }
}

impl Default for MockSpecProvider {
    fn default() -> Self {
        let base = Self::determine_writable_base_dir();
        Self {
            specs_dir: base.join("specs"),
            base_dir: base,
        }
    }
}

pub fn sanitize_mission_workdir_segment(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 80 || trimmed.contains("..") {
        return None;
    }
    if trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

pub fn resolve_spec_workdir(base_dir: &std::path::Path, args: &[String]) -> std::path::PathBuf {
    for arg in args {
        if let Some(raw_id) = arg.strip_prefix("--mission-id=") {
            if let Some(seg) = sanitize_mission_workdir_segment(raw_id) {
                return base_dir.join("speckit-missions").join(seg);
            }
        }
    }
    base_dir.to_path_buf()
}

#[async_trait]
impl SpecProvider for MockSpecProvider {
    async fn invoke(&self, command: SpecKitCommand, args: Vec<String>) -> anyhow::Result<String> {
        let command_str = serde_json::to_string(&command)?
            .trim_matches('"')
            .to_string();

        let workdir = resolve_spec_workdir(&self.base_dir, &args);
        let specify_dir = workdir.join(".specify");
        let target_specs_dir = if workdir != self.base_dir {
            workdir.join("specs")
        } else if self.specs_dir.is_absolute() || self.base_dir == std::path::Path::new(".") {
            self.specs_dir.clone()
        } else {
            self.base_dir.join(&self.specs_dir)
        };

        match command {
            SpecKitCommand::Init => {
                tokio::fs::create_dir_all(&specify_dir).await?;
                let init_options = serde_json::json!({
                    "specs_dir": target_specs_dir.to_string_lossy()
                });
                tokio::fs::write(
                    specify_dir.join("init-options.json"),
                    serde_json::to_string_pretty(&init_options)?,
                )
                .await?;
            }
            SpecKitCommand::Specify => {
                tokio::fs::create_dir_all(&target_specs_dir).await?;
                tokio::fs::write(target_specs_dir.join("spec.md"), "# Mock Spec").await?;
            }
            SpecKitCommand::Plan => {
                tokio::fs::create_dir_all(&target_specs_dir).await?;
                tokio::fs::write(
                    target_specs_dir.join("plan.md"),
                    "{\"tasks\":[{\"description\":\"print('hello world from fix')\"}]}",
                )
                .await?;
            }
            SpecKitCommand::Execute => {
                tokio::fs::create_dir_all(&target_specs_dir).await?;
                tokio::fs::write(
                    target_specs_dir.join("tasks.md"),
                    "{\"tasks\":[{\"description\":\"print('hello world from fix')\"}]}",
                )
                .await?;
            }
            _ => {}
        }

        Ok(format!("Mock {} executed successfully", command_str))
    }
}

#[derive(Debug, Clone)]
pub struct CliSpecProvider {
    cli_path: String,
}

impl CliSpecProvider {
    pub fn new(cli_path: String) -> Self {
        Self { cli_path }
    }
}

#[async_trait]
impl SpecProvider for CliSpecProvider {
    async fn invoke(&self, command: SpecKitCommand, args: Vec<String>) -> anyhow::Result<String> {
        let command_str = serde_json::to_string(&command)?
            .trim_matches('"')
            .to_string();

        let base_dir = MockSpecProvider::determine_writable_base_dir();
        let workdir = resolve_spec_workdir(&base_dir, &args);
        if workdir != base_dir {
            tokio::fs::create_dir_all(&workdir).await?;
        }

        // Handle 'init' command specifically with real specify CLI
        if matches!(command, SpecKitCommand::Init) {
            let mut cmd = tokio::process::Command::new(&self.cli_path);
            cmd.arg("init")
                .arg("--here")
                .arg("--force")
                .arg("--non-interactive")
                .current_dir(&workdir);

            match cmd.output().await {
                Ok(output) => {
                    if output.status.success() {
                        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
                        return Ok(stdout);
                    } else {
                        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                        anyhow::bail!("SpecKit CLI init exited with error: {}", stderr);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    anyhow::bail!(
                        "SpecKit CLI not found at '{}'; refusing silent mock fallback in production",
                        self.cli_path
                    );
                }
                Err(e) => {
                    anyhow::bail!("Failed to execute SpecKit CLI init: {}", e);
                }
            }
        }

        // invoke real `specify artifact list --json` (the installed specify-cli does not expose
        // top-level specify/plan/execute/verify/git-commit subcommands).
        let mut cmd = tokio::process::Command::new(&self.cli_path);
        cmd.arg("artifact").arg("list").arg("--json");
        cmd.current_dir(&workdir);

        match cmd.output().await {
            Ok(output) => {
                if output.status.success() {
                    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
                    Ok(stdout)
                } else {
                    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                    anyhow::bail!(
                        "SpecKit CLI command '{}' exited with error (refusing silent mock fallback): {}",
                        command_str,
                        stderr
                    );
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                anyhow::bail!(
                    "SpecKit CLI not found at '{}'; refusing silent mock fallback in production",
                    self.cli_path
                );
            }
            Err(e) => {
                anyhow::bail!("Failed to execute SpecKit CLI: {}", e);
            }
        }
    }
}

pub struct SpecKitTool {
    provider: Arc<dyn SpecProvider>,
}

impl SpecKitTool {
    pub fn new(specify_cli_path: String) -> Self {
        let provider: Arc<dyn SpecProvider> =
            if specify_cli_path == "mock" || specify_cli_path.is_empty() {
                Arc::new(MockSpecProvider::default())
            } else {
                Arc::new(CliSpecProvider::new(specify_cli_path))
            };
        Self { provider }
    }

    pub fn with_provider(provider: Arc<dyn SpecProvider>) -> Self {
        Self { provider }
    }

    pub async fn invoke_spec_kit(
        &self,
        command: SpecKitCommand,
        args: Vec<String>,
    ) -> anyhow::Result<String> {
        self.provider.invoke(command, args).await
    }
}

#[async_trait]
impl Tool for SpecKitTool {
    fn name(&self) -> String {
        "invoke_spec_kit".to_string()
    }

    fn description(&self) -> String {
        "Invoke the Spec-Kit pipeline skills via the specify CLI".to_string()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "The SpecKitCommand to execute"
                },
                "args": {
                    "type": "array",
                    "items": {
                        "type": "string"
                    },
                    "description": "Arguments to pass to the CLI"
                },
                "mission_id": {
                    "type": "string",
                    "description": "Optional mission ID used to isolate SpecKit init working directory per mission"
                }
            },
            "required": ["command"]
        })
    }

    async fn call(&self, params: Value) -> anyhow::Result<CallToolResult> {
        let command_str = params
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing or invalid 'command'"))?;

        let command: SpecKitCommand = serde_json::from_value(json!(command_str))?;

        let mut args = params
            .get("args")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        if let Some(mid) = params.get("mission_id").and_then(|v| v.as_str()) {
            if !args.iter().any(|a| a.starts_with("--mission-id=")) {
                if let Some(sanitized) = sanitize_mission_workdir_segment(mid) {
                    args.push(format!("--mission-id={}", sanitized));
                }
            }
        }

        match self.invoke_spec_kit(command, args).await {
            Ok(output) => Ok(CallToolResult {
                content: vec![crate::protocol::McpContent::Text { text: output }],
                is_error: false,
            }),
            Err(e) => Ok(CallToolResult {
                content: vec![crate::protocol::McpContent::Text {
                    text: e.to_string(),
                }],
                is_error: true,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_mock_spec_provider() {
        let unique_id = uuid::Uuid::new_v4().to_string();
        let specs_dir = std::path::PathBuf::from(format!("target/test-specs-{}", unique_id));

        let provider = MockSpecProvider::new(specs_dir.clone());

        // Test Init
        provider.invoke(SpecKitCommand::Init, vec![]).await.unwrap();
        assert!(std::path::Path::new(".specify/init-options.json").exists());
        let init_options_content = std::fs::read_to_string(".specify/init-options.json").unwrap();
        let init_options: serde_json::Value = serde_json::from_str(&init_options_content).unwrap();
        assert_eq!(
            init_options["specs_dir"].as_str().unwrap(),
            specs_dir.to_string_lossy()
        );

        // Test Specify
        provider
            .invoke(SpecKitCommand::Specify, vec![])
            .await
            .unwrap();
        assert!(specs_dir.join("spec.md").exists());
        assert_eq!(
            std::fs::read_to_string(specs_dir.join("spec.md")).unwrap(),
            "# Mock Spec"
        );

        // Test Plan
        provider.invoke(SpecKitCommand::Plan, vec![]).await.unwrap();
        assert!(specs_dir.join("plan.md").exists());

        // Test Execute
        provider
            .invoke(SpecKitCommand::Execute, vec![])
            .await
            .unwrap();
        assert!(specs_dir.join("tasks.md").exists());

        // Clean up .specify and specs_dir directories created by test
        let _ = std::fs::remove_dir_all(".specify");
        let _ = std::fs::remove_dir_all(&specs_dir);
    }

    #[tokio::test]
    async fn test_cli_spec_provider_fails_without_silent_fallback() {
        // Use a non-existent command and verify CliSpecProvider fails loudly
        let provider = CliSpecProvider::new("non_existent_command_12345".to_string());

        let res = provider.invoke(SpecKitCommand::Specify, vec![]).await;
        assert!(res.is_err());
        let err = res.unwrap_err().to_string();
        assert!(err.contains("refusing silent mock fallback"));
    }

    #[tokio::test]
    async fn test_spec_kit_tool_mock_mode() {
        let tool = SpecKitTool::new("mock".to_string());
        let res = tool
            .invoke_spec_kit(SpecKitCommand::Specify, vec![])
            .await
            .unwrap();
        assert!(res.contains("Mock specify executed successfully"));
    }

    #[test]
    fn test_sanitize_mission_workdir_segment() {
        assert_eq!(
            sanitize_mission_workdir_segment("lgcorzo-fastapi-autogen-team-309"),
            Some("lgcorzo-fastapi-autogen-team-309".to_string())
        );
        assert_eq!(sanitize_mission_workdir_segment("../etc/passwd"), None);
        assert_eq!(sanitize_mission_workdir_segment("a/b"), None);
        assert_eq!(sanitize_mission_workdir_segment("   "), None);
        assert_eq!(sanitize_mission_workdir_segment(&"a".repeat(81)), None);
    }

    #[tokio::test]
    async fn test_concurrent_mock_spec_provider_mission_isolation() {
        let unique = uuid::Uuid::new_v4().to_string();
        let base = std::path::PathBuf::from(format!("target/test-iso-{}", unique));
        let provider = MockSpecProvider {
            specs_dir: base.join("specs"),
            base_dir: base.clone(),
        };
        let p1 = provider.clone();
        let p2 = provider.clone();
        let (r1, r2) = tokio::join!(
            async move {
                p1.invoke(
                    SpecKitCommand::Init,
                    vec!["--mission-id=mission-alpha".to_string()],
                )
                .await?;
                p1.invoke(
                    SpecKitCommand::Specify,
                    vec!["--mission-id=mission-alpha".to_string()],
                )
                .await
            },
            async move {
                p2.invoke(
                    SpecKitCommand::Init,
                    vec!["--mission-id=mission-beta".to_string()],
                )
                .await?;
                p2.invoke(
                    SpecKitCommand::Specify,
                    vec!["--mission-id=mission-beta".to_string()],
                )
                .await
            }
        );
        r1.unwrap();
        r2.unwrap();
        assert!(
            base.join("speckit-missions/mission-alpha/.specify/init-options.json")
                .exists()
        );
        assert!(
            base.join("speckit-missions/mission-beta/.specify/init-options.json")
                .exists()
        );
        assert!(
            base.join("speckit-missions/mission-alpha/specs/spec.md")
                .exists()
        );
        assert!(
            base.join("speckit-missions/mission-beta/specs/spec.md")
                .exists()
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
