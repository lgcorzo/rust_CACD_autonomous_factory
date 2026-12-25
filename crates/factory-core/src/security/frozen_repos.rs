//! Guardrails preventing write operations (branch creation, commits, PR delivery)
//! against permanently frozen read-only repositories such as `lgcorzo/kes`.

/// Repositories that are permanently `FROZEN_READONLY` across the ecosystem.
pub const HARDCODED_FROZEN_READONLY_REPOS: &[&str] = &["lgcorzo/kes"];

/// Returns `true` if `repo` matches a hardcoded `FROZEN_READONLY` repository or
/// an entry in the comma-separated `FROZEN_READONLY_REPOS` environment variable.
pub fn is_frozen_readonly_repo(repo: &str) -> bool {
    let normalized = repo.trim().trim_matches('/').to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }

    if HARDCODED_FROZEN_READONLY_REPOS
        .iter()
        .any(|entry| entry.eq_ignore_ascii_case(&normalized))
    {
        return true;
    }

    if let Ok(extra) = std::env::var("FROZEN_READONLY_REPOS") {
        return extra
            .split(',')
            .map(|item| item.trim().trim_matches('/').to_ascii_lowercase())
            .filter(|item| !item.is_empty())
            .any(|item| item == normalized);
    }

    false
}

/// Fails closed when a mission attempts any write/delivery operation against a
/// `FROZEN_READONLY` repository or a manifest entry marked `frozen: true`.
pub fn enforce_writable_repo(repo: &str, manifest_frozen: bool) -> Result<(), String> {
    if manifest_frozen {
        return Err(format!(
            "Repository '{}' is marked frozen=true in WorkspaceManifest; write and PR delivery operations are forbidden (read-only reference only).",
            repo.trim()
        ));
    }
    if is_frozen_readonly_repo(repo) {
        return Err(format!(
            "Repository '{}' is permanently FROZEN_READONLY; write tokens, branch creation, commits, and PR delivery are blocked.",
            repo.trim()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_hardcoded_kes_repo_case_insensitively() {
        assert!(is_frozen_readonly_repo("lgcorzo/kes"));
        assert!(is_frozen_readonly_repo("  LGCorzo/KES/ "));
        assert!(enforce_writable_repo("lgcorzo/kes", false).is_err());
        assert!(enforce_writable_repo("LGCORZO/KES", false).is_err());
    }

    #[test]
    fn blocks_manifest_frozen_repo() {
        assert!(enforce_writable_repo("lgcorzo/fastapi-autogen-team", true).is_err());
    }

    #[test]
    fn allows_writable_non_frozen_repo() {
        assert!(!is_frozen_readonly_repo("lgcorzo/fastapi-autogen-team"));
        assert!(enforce_writable_repo("lgcorzo/fastapi-autogen-team", false).is_ok());
    }
}
