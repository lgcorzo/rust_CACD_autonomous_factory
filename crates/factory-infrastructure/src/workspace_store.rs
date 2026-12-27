use crate::S3Storage;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub const DEFAULT_WORKSPACE_BUCKET: &str = "factory-workspaces";
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Returns true iff `bytes` begins with the RFC 8878 zstd frame magic header.
pub fn is_valid_zstd_frame(bytes: &[u8]) -> bool {
    bytes.len() >= ZSTD_MAGIC.len() && bytes[..4] == ZSTD_MAGIC
}

/// Metadata pointer stored at `repos/<owner>/<repo>/ast/latest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AstCacheMetadata {
    pub latest_sha: String,
    pub parent_sha: Option<String>,
    pub archive_key: String,
    pub sha256: String,
    pub file_count: usize,
    pub symbol_count: usize,
    pub indexer_version: String,
    pub updated_at: String,
}

/// Deterministic S3 object key layout per `contracts/s3-workspace-layout.md`.
pub struct WorkspaceKeyLayout;

impl WorkspaceKeyLayout {
    pub fn base_repo_archive(owner: &str, repo: &str, sha: &str) -> String {
        format!("repos/{owner}/{repo}/{sha}.tar.zst")
    }

    pub fn ast_archive(owner: &str, repo: &str, sha: &str) -> String {
        format!("repos/{owner}/{repo}/ast/{sha}.deepwiki.json.zst")
    }

    pub fn ast_latest(owner: &str, repo: &str) -> String {
        format!("repos/{owner}/{repo}/ast/latest.json")
    }

    pub fn mission_workspace(mission_id: &str) -> String {
        format!("missions/{mission_id}/workspace.tar.zst")
    }

    pub fn mission_patch(mission_id: &str) -> String {
        format!("missions/{mission_id}/changes.patch")
    }

    pub fn mission_step_output(mission_id: &str, step: &str) -> String {
        format!("missions/{mission_id}/steps/{step}.json")
    }

    pub fn dependency_cache(lang: &str, repo_hash: &str) -> String {
        format!("caches/{lang}/{repo_hash}.tar.zst")
    }

    pub fn dependency_cache_sha(lang: &str, repo_hash: &str) -> String {
        format!("caches/{lang}/{repo_hash}.sha256")
    }
}

/// Computes lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    hex::encode(digest)
}

/// Verifies that `bytes` match `expected_sha256` (case-insensitive).
pub fn verify_sha256(bytes: &[u8], expected_sha256: &str) -> bool {
    sha256_hex(bytes).eq_ignore_ascii_case(expected_sha256.trim())
}

/// Backend-agnostic workspace, patch, dependency cache, and incremental AST cache store backed by `S3Storage`.
pub struct WorkspaceStore {
    storage: Arc<dyn S3Storage>,
    bucket: String,
}

impl WorkspaceStore {
    pub fn new(storage: Arc<dyn S3Storage>, bucket: impl Into<String>) -> Self {
        Self {
            storage,
            bucket: bucket.into(),
        }
    }

    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    pub async fn has_object(&self, key: &str) -> anyhow::Result<bool> {
        let keys = self
            .storage
            .list_objects(&self.bucket, Some(key.to_string()))
            .await?;
        Ok(keys.iter().any(|k| k == key))
    }

    pub async fn put_mission_patch(
        &self,
        mission_id: &str,
        patch: &[u8],
    ) -> anyhow::Result<String> {
        let key = WorkspaceKeyLayout::mission_patch(mission_id);
        self.storage
            .put_object(&self.bucket, &key, patch.to_vec())
            .await?;
        Ok(key)
    }

    pub async fn get_mission_patch(&self, mission_id: &str) -> anyhow::Result<Vec<u8>> {
        let key = WorkspaceKeyLayout::mission_patch(mission_id);
        self.storage.get_object(&self.bucket, &key).await
    }

    pub async fn put_step_output(
        &self,
        mission_id: &str,
        step: &str,
        payload: &serde_json::Value,
    ) -> anyhow::Result<String> {
        let key = WorkspaceKeyLayout::mission_step_output(mission_id, step);
        let bytes = serde_json::to_vec(payload)?;
        self.storage.put_object(&self.bucket, &key, bytes).await?;
        Ok(key)
    }

    pub async fn get_step_output(
        &self,
        mission_id: &str,
        step: &str,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        let key = WorkspaceKeyLayout::mission_step_output(mission_id, step);
        match self.storage.get_object(&self.bucket, &key).await {
            Ok(bytes) => {
                let value: serde_json::Value = serde_json::from_slice(&bytes)?;
                Ok(Some(value))
            }
            Err(err) => {
                let msg = err.to_string().to_ascii_lowercase();
                if msg.contains("nosuchkey")
                    || msg.contains("not found")
                    || msg.contains("404")
                    || msg.contains("no such key")
                {
                    Ok(None)
                } else {
                    Err(err)
                }
            }
        }
    }

    pub async fn put_mission_workspace(
        &self,
        mission_id: &str,
        archive: Vec<u8>,
    ) -> anyhow::Result<String> {
        let key = WorkspaceKeyLayout::mission_workspace(mission_id);
        self.storage.put_object(&self.bucket, &key, archive).await?;
        Ok(key)
    }

    pub async fn put_mission_workspace_with_sha(
        &self,
        mission_id: &str,
        archive: Vec<u8>,
    ) -> anyhow::Result<(String, String)> {
        let key = WorkspaceKeyLayout::mission_workspace(mission_id);
        let digest = sha256_hex(&archive);
        self.storage.put_object(&self.bucket, &key, archive).await?;
        Ok((key, digest))
    }

    pub async fn presign_mission_workspace(
        &self,
        mission_id: &str,
        expires_secs: u64,
    ) -> anyhow::Result<String> {
        let key = WorkspaceKeyLayout::mission_workspace(mission_id);
        self.storage
            .presign_get_object(&self.bucket, &key, expires_secs)
            .await
    }

    pub async fn presign_dependency_cache(
        &self,
        lang: &str,
        repo_hash: &str,
        expires_secs: u64,
    ) -> anyhow::Result<Option<(String, String)>> {
        let key = WorkspaceKeyLayout::dependency_cache(lang, repo_hash);
        let sha_key = WorkspaceKeyLayout::dependency_cache_sha(lang, repo_hash);
        if !self.has_object(&key).await? || !self.has_object(&sha_key).await? {
            return Ok(None);
        }
        let expected_bytes = self.storage.get_object(&self.bucket, &sha_key).await?;
        let expected_sha = String::from_utf8(expected_bytes)?.trim().to_string();
        if expected_sha.is_empty() {
            return Ok(None);
        }
        let url = self
            .storage
            .presign_get_object(&self.bucket, &key, expires_secs)
            .await?;
        Ok(Some((url, expected_sha)))
    }

    pub async fn get_mission_workspace(&self, mission_id: &str) -> anyhow::Result<Vec<u8>> {
        let key = WorkspaceKeyLayout::mission_workspace(mission_id);
        self.storage.get_object(&self.bucket, &key).await
    }

    pub async fn put_base_repo_archive(
        &self,
        owner: &str,
        repo: &str,
        sha: &str,
        archive: Vec<u8>,
    ) -> anyhow::Result<String> {
        let key = WorkspaceKeyLayout::base_repo_archive(owner, repo, sha);
        self.storage.put_object(&self.bucket, &key, archive).await?;
        Ok(key)
    }

    pub async fn get_base_repo_archive(
        &self,
        owner: &str,
        repo: &str,
        sha: &str,
    ) -> anyhow::Result<Vec<u8>> {
        let key = WorkspaceKeyLayout::base_repo_archive(owner, repo, sha);
        self.storage.get_object(&self.bucket, &key).await
    }

    pub async fn put_dependency_cache(
        &self,
        lang: &str,
        repo_hash: &str,
        archive: Vec<u8>,
    ) -> anyhow::Result<(String, String)> {
        let key = WorkspaceKeyLayout::dependency_cache(lang, repo_hash);
        let sha_key = WorkspaceKeyLayout::dependency_cache_sha(lang, repo_hash);
        let digest = sha256_hex(&archive);
        self.storage.put_object(&self.bucket, &key, archive).await?;
        self.storage
            .put_object(&self.bucket, &sha_key, digest.as_bytes().to_vec())
            .await?;
        Ok((key, digest))
    }

    /// Loads and verifies a dependency cache archive; returns `Ok(None)` if absent or checksum fails.
    pub async fn get_verified_dependency_cache(
        &self,
        lang: &str,
        repo_hash: &str,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let key = WorkspaceKeyLayout::dependency_cache(lang, repo_hash);
        let sha_key = WorkspaceKeyLayout::dependency_cache_sha(lang, repo_hash);
        if !self.has_object(&key).await? || !self.has_object(&sha_key).await? {
            return Ok(None);
        }
        let expected_bytes = self.storage.get_object(&self.bucket, &sha_key).await?;
        let expected = String::from_utf8(expected_bytes)?;
        let archive = self.storage.get_object(&self.bucket, &key).await?;
        if !verify_sha256(&archive, &expected) {
            tracing::warn!(
                lang = lang,
                repo_hash = repo_hash,
                key = %key,
                "Dependency cache SHA-256 mismatch; ignoring cached archive"
            );
            return Ok(None);
        }
        Ok(Some(archive))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn put_ast_archive(
        &self,
        owner: &str,
        repo: &str,
        sha: &str,
        parent_sha: Option<String>,
        archive: Vec<u8>,
        file_count: usize,
        symbol_count: usize,
        indexer_version: &str,
        updated_at: &str,
    ) -> anyhow::Result<AstCacheMetadata> {
        if !is_valid_zstd_frame(&archive) {
            anyhow::bail!("AST archive is empty or missing zstd magic header");
        }
        let archive_key = WorkspaceKeyLayout::ast_archive(owner, repo, sha);
        let digest = sha256_hex(&archive);
        // Write-ahead ordering: upload immutable archive before advancing latest.json pointer.
        self.storage
            .put_object(&self.bucket, &archive_key, archive)
            .await?;
        let meta = AstCacheMetadata {
            latest_sha: sha.to_string(),
            parent_sha,
            archive_key,
            sha256: digest,
            file_count,
            symbol_count,
            indexer_version: indexer_version.to_string(),
            updated_at: updated_at.to_string(),
        };
        let meta_key = WorkspaceKeyLayout::ast_latest(owner, repo);
        let meta_bytes = serde_json::to_vec_pretty(&meta)?;
        self.storage
            .put_object(&self.bucket, &meta_key, meta_bytes)
            .await?;
        Ok(meta)
    }

    /// Loads `ast/latest.json` and verifies metadata validity, archive existence,
    /// zstd magic header, and SHA-256 digest before returning bytes.
    /// Fails closed to `Ok(None)` on any interruption/corruption state so callers
    /// cleanly rebuild from source.
    pub async fn get_verified_ast_archive(
        &self,
        owner: &str,
        repo: &str,
    ) -> anyhow::Result<Option<(AstCacheMetadata, Vec<u8>)>> {
        let meta_key = WorkspaceKeyLayout::ast_latest(owner, repo);
        if !self.has_object(&meta_key).await? {
            return Ok(None);
        }
        let meta_bytes = match self.storage.get_object(&self.bucket, &meta_key).await {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!(
                    owner = owner,
                    repo = repo,
                    key = %meta_key,
                    error = %err,
                    "Failed to read ast/latest.json; invalidating cached index"
                );
                return Ok(None);
            }
        };
        let meta: AstCacheMetadata = match serde_json::from_slice(&meta_bytes) {
            Ok(m) => m,
            Err(err) => {
                tracing::warn!(
                    owner = owner,
                    repo = repo,
                    key = %meta_key,
                    error = %err,
                    "Malformed or truncated ast/latest.json; invalidating cached index"
                );
                return Ok(None);
            }
        };
        if meta.archive_key.trim().is_empty() || !self.has_object(&meta.archive_key).await? {
            tracing::warn!(
                owner = owner,
                repo = repo,
                key = %meta.archive_key,
                "Dangling ast/latest.json pointing to missing archive; invalidating cached index"
            );
            return Ok(None);
        }
        let archive = match self
            .storage
            .get_object(&self.bucket, &meta.archive_key)
            .await
        {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!(
                    owner = owner,
                    repo = repo,
                    key = %meta.archive_key,
                    error = %err,
                    "Failed to read AST archive object; invalidating cached index"
                );
                return Ok(None);
            }
        };
        if !is_valid_zstd_frame(&archive) {
            tracing::warn!(
                owner = owner,
                repo = repo,
                key = %meta.archive_key,
                "AST archive is empty or missing zstd magic header; invalidating cached index"
            );
            return Ok(None);
        }
        if !verify_sha256(&archive, &meta.sha256) {
            tracing::warn!(
                owner = owner,
                repo = repo,
                key = %meta.archive_key,
                "AST cache SHA-256 mismatch; invalidating cached index"
            );
            return Ok(None);
        }
        Ok(Some((meta, archive)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_layout_matches_contract() {
        assert_eq!(
            WorkspaceKeyLayout::base_repo_archive("lgcorzo", "fastapi-autogen-team", "abc123"),
            "repos/lgcorzo/fastapi-autogen-team/abc123.tar.zst"
        );
        assert_eq!(
            WorkspaceKeyLayout::ast_archive("lgcorzo", "fastapi-autogen-team", "abc123"),
            "repos/lgcorzo/fastapi-autogen-team/ast/abc123.deepwiki.json.zst"
        );
        assert_eq!(
            WorkspaceKeyLayout::mission_patch("m-1"),
            "missions/m-1/changes.patch"
        );
        assert_eq!(
            WorkspaceKeyLayout::mission_step_output("m-1", "zeroclaw-execute"),
            "missions/m-1/steps/zeroclaw-execute.json"
        );
        assert_eq!(
            WorkspaceKeyLayout::dependency_cache("rust", "deadbeef"),
            "caches/rust/deadbeef.tar.zst"
        );
    }

    #[test]
    fn verifies_sha256_digest() {
        let data = b"dark-gravity-ast";
        let digest = sha256_hex(data);
        assert!(verify_sha256(data, &digest));
        assert!(!verify_sha256(b"tampered", &digest));
    }
}
