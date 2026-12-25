use async_trait::async_trait;
use factory_infrastructure::{
    S3Storage, WorkspaceKeyLayout, WorkspaceStore, DEFAULT_WORKSPACE_BUCKET,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct InMemoryS3 {
    objects: Mutex<HashMap<(String, String), Vec<u8>>>,
}

#[async_trait]
impl S3Storage for InMemoryS3 {
    async fn put_object(&self, bucket: &str, key: &str, data: Vec<u8>) -> anyhow::Result<()> {
        self.objects
            .lock()
            .unwrap()
            .insert((bucket.to_string(), key.to_string()), data);
        Ok(())
    }

    async fn get_object(&self, bucket: &str, key: &str) -> anyhow::Result<Vec<u8>> {
        self.objects
            .lock()
            .unwrap()
            .get(&(bucket.to_string(), key.to_string()))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("object not found: {bucket}/{key}"))
    }

    async fn list_buckets(&self) -> anyhow::Result<Vec<String>> {
        Ok(vec![DEFAULT_WORKSPACE_BUCKET.to_string()])
    }

    async fn list_objects(
        &self,
        bucket: &str,
        prefix: Option<String>,
    ) -> anyhow::Result<Vec<String>> {
        let pref = prefix.unwrap_or_default();
        Ok(self
            .objects
            .lock()
            .unwrap()
            .keys()
            .filter(|(b, k)| b == bucket && k.starts_with(&pref))
            .map(|(_, k)| k.clone())
            .collect())
    }
}

#[tokio::test]
async fn workspace_store_round_trip_and_cache_hit() {
    let s3 = Arc::new(InMemoryS3::default());
    let store = WorkspaceStore::new(s3, DEFAULT_WORKSPACE_BUCKET);

    let patch_key = store
        .put_mission_patch("mission-1", b"diff --git a/a.rs b/a.rs")
        .await
        .unwrap();
    assert_eq!(patch_key, "missions/mission-1/changes.patch");
    assert_eq!(
        store.get_mission_patch("mission-1").await.unwrap(),
        b"diff --git a/a.rs b/a.rs"
    );

    let base_key = store
        .put_base_repo_archive("lgcorzo", "demo", "abc123", b"tar-zst-bytes".to_vec())
        .await
        .unwrap();
    assert!(store.has_object(&base_key).await.unwrap());
    assert_eq!(
        store
            .get_base_repo_archive("lgcorzo", "demo", "abc123")
            .await
            .unwrap(),
        b"tar-zst-bytes"
    );

    let ws_key = store
        .put_mission_workspace("mission-1", b"ws-archive".to_vec())
        .await
        .unwrap();
    assert_eq!(ws_key, "missions/mission-1/workspace.tar.zst");
    assert_eq!(
        store.get_mission_workspace("mission-1").await.unwrap(),
        b"ws-archive"
    );

    store
        .put_dependency_cache("rust", "hash1", b"cargo-cache".to_vec())
        .await
        .unwrap();
    assert_eq!(
        store
            .get_verified_dependency_cache("rust", "hash1")
            .await
            .unwrap(),
        Some(b"cargo-cache".to_vec())
    );
    assert_eq!(
        store
            .get_verified_dependency_cache("rust", "missing")
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn ast_cache_returns_none_on_sha256_mismatch() {
    let s3 = Arc::new(InMemoryS3::default());
    let store = WorkspaceStore::new(s3.clone(), DEFAULT_WORKSPACE_BUCKET);

    let meta = store
        .put_ast_archive(
            "lgcorzo",
            "fastapi-autogen-team",
            "deadbeef",
            None,
            b"valid-ast".to_vec(),
            48,
            160,
            "deepwiki-rs",
            "2026-12-25T16:00:00Z",
        )
        .await
        .unwrap();
    assert_eq!(meta.file_count, 48);
    assert!(store
        .get_verified_ast_archive("lgcorzo", "fastapi-autogen-team")
        .await
        .unwrap()
        .is_some());

    // Tamper with archive bytes -> must return Ok(None) so caller rebuilds cleanly
    s3.put_object(
        DEFAULT_WORKSPACE_BUCKET,
        &WorkspaceKeyLayout::ast_archive("lgcorzo", "fastapi-autogen-team", "deadbeef"),
        b"corrupted-ast".to_vec(),
    )
    .await
    .unwrap();
    assert_eq!(
        store
            .get_verified_ast_archive("lgcorzo", "fastapi-autogen-team")
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn ast_cache_returns_none_when_cold_repo_missing_latest() {
    let s3 = Arc::new(InMemoryS3::default());
    let store = WorkspaceStore::new(s3, DEFAULT_WORKSPACE_BUCKET);
    assert_eq!(
        store
            .get_verified_ast_archive("lgcorzo", "never-indexed")
            .await
            .unwrap(),
        None
    );
}
