use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

/// Compute resource tier for isolated sandbox execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceTier {
    Small,
    Medium,
    Large,
}

#[derive(Debug, Deserialize)]
struct ToolchainsConfigFile {
    #[serde(default)]
    toolchains: HashMap<String, ToolchainOverride>,
}

#[derive(Debug, Deserialize)]
struct ToolchainOverride {
    default_tier: Option<ResourceTier>,
    format_cmd: Option<String>,
    format_check_cmd: Option<String>,
    lint_cmd: Option<String>,
    test_cmd: Option<String>,
}

/// Language toolchain profile detected from repository root manifests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolchainProfile {
    pub id: String,
    pub format_cmd: String,
    pub format_check_cmd: String,
    pub lint_cmd: String,
    pub test_cmd: String,
    pub resource_tier: ResourceTier,
}

impl ToolchainProfile {
    pub fn rust() -> Self {
        Self {
            id: "rust".to_string(),
            format_cmd: "rustfmt --edition 2021".to_string(),
            format_check_cmd: "cargo fmt --check".to_string(),
            lint_cmd: "cargo clippy --offline --all-targets -- -D warnings".to_string(),
            test_cmd: "cargo test --offline".to_string(),
            resource_tier: ResourceTier::Medium,
        }
    }

    pub fn python() -> Self {
        Self {
            id: "python".to_string(),
            format_cmd: "ruff format".to_string(),
            format_check_cmd: "ruff format --check".to_string(),
            lint_cmd: "ruff check".to_string(),
            test_cmd: "pytest".to_string(),
            resource_tier: ResourceTier::Small,
        }
    }

    pub fn node() -> Self {
        Self {
            id: "node".to_string(),
            format_cmd: "npx prettier --write".to_string(),
            format_check_cmd: "npx prettier --check .".to_string(),
            lint_cmd: "npm run lint --if-present".to_string(),
            test_cmd: "npm test".to_string(),
            resource_tier: ResourceTier::Small,
        }
    }

    pub fn go() -> Self {
        Self {
            id: "go".to_string(),
            format_cmd: "gofmt -w".to_string(),
            format_check_cmd: "test -z \"$(gofmt -l .)\"".to_string(),
            lint_cmd: "go vet ./...".to_string(),
            test_cmd: "go test ./...".to_string(),
            resource_tier: ResourceTier::Small,
        }
    }

    /// Loads toolchain command/tier overrides from a YAML config (e.g. `/etc/factory/toolchains.yaml`).
    /// Returns an empty map gracefully when the file is missing or unparseable.
    pub fn load_overrides(path: &Path) -> HashMap<String, ToolchainProfile> {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return HashMap::new();
        };
        let Ok(parsed) = serde_yaml::from_str::<ToolchainsConfigFile>(&raw) else {
            tracing::warn!(
                path = %path.display(),
                "Failed to parse toolchains config YAML; using built-in defaults"
            );
            return HashMap::new();
        };
        let mut out = HashMap::new();
        for (id, ov) in parsed.toolchains {
            let mut base = match id.as_str() {
                "rust" => Self::rust(),
                "python" => Self::python(),
                "node" => Self::node(),
                "go" => Self::go(),
                _ => continue,
            };
            if let Some(t) = ov.default_tier {
                base.resource_tier = t;
            }
            if let Some(v) = ov.format_cmd {
                base.format_cmd = v;
            }
            if let Some(v) = ov.format_check_cmd {
                base.format_check_cmd = v;
            }
            if let Some(v) = ov.lint_cmd {
                base.lint_cmd = v;
            }
            if let Some(v) = ov.test_cmd {
                base.test_cmd = v;
            }
            out.insert(id, base);
        }
        out
    }
}

/// Detects the repository toolchain profile by inspecting root manifest filenames.
pub fn detect_toolchain_from_files(root_files: &[&str]) -> Option<ToolchainProfile> {
    if root_files.contains(&"Cargo.toml") {
        return Some(ToolchainProfile::rust());
    }
    if root_files.contains(&"pyproject.toml") || root_files.contains(&"requirements.txt") {
        return Some(ToolchainProfile::python());
    }
    if root_files.contains(&"package.json") {
        return Some(ToolchainProfile::node());
    }
    if root_files.contains(&"go.mod") {
        return Some(ToolchainProfile::go());
    }
    None
}

/// Detects the repository toolchain profile by checking manifest files in `repo_dir`.
pub fn detect_toolchain(repo_dir: &Path) -> Option<ToolchainProfile> {
    detect_toolchain_with_config(repo_dir, None)
}

/// Detects the repository toolchain profile and merges overrides from `config_path` (if provided
/// and readable), falling back gracefully to built-in defaults.
pub fn detect_toolchain_with_config(
    repo_dir: &Path,
    config_path: Option<&Path>,
) -> Option<ToolchainProfile> {
    let candidates = [
        "Cargo.toml",
        "pyproject.toml",
        "requirements.txt",
        "package.json",
        "go.mod",
    ];
    let present: Vec<&str> = candidates
        .iter()
        .copied()
        .filter(|name| repo_dir.join(name).exists())
        .collect();
    let base = detect_toolchain_from_files(&present)?;
    if let Some(cfg_path) = config_path {
        let overrides = ToolchainProfile::load_overrides(cfg_path);
        if let Some(custom) = overrides.get(&base.id) {
            return Some(custom.clone());
        }
    }
    Some(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_supported_languages() {
        assert_eq!(
            detect_toolchain_from_files(&["Cargo.toml"]).unwrap().id,
            "rust"
        );
        assert_eq!(
            detect_toolchain_from_files(&["Cargo.toml"])
                .unwrap()
                .resource_tier,
            ResourceTier::Medium
        );
        assert_eq!(
            detect_toolchain_from_files(&["pyproject.toml"]).unwrap().id,
            "python"
        );
        assert_eq!(
            detect_toolchain_from_files(&["requirements.txt"])
                .unwrap()
                .id,
            "python"
        );
        assert_eq!(
            detect_toolchain_from_files(&["package.json"]).unwrap().id,
            "node"
        );
        assert_eq!(detect_toolchain_from_files(&["go.mod"]).unwrap().id, "go");
        assert!(detect_toolchain_from_files(&["README.md"]).is_none());
    }
}
