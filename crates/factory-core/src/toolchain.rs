use serde::{Deserialize, Serialize};
use std::path::Path;

/// Compute resource tier for isolated sandbox execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceTier {
    Small,
    Medium,
    Large,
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
    detect_toolchain_from_files(&present)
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
