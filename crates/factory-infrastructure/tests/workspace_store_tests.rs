use async_trait::async_trait;
use factory_infrastructure::workspace_store::sha256_hex;
use factory_infrastructure::{
    AstCacheMetadata, DEFAULT_WORKSPACE_BUCKET, S3Storage, WorkspaceKeyLayout, WorkspaceStore,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

fn zstd_payload(body: &[u8]) -> Vec<u8> {
    let mut out = vec![0x28, 0xB5, 0x2F, 0xFD];
    out.extend_from_slice(body);
    out
}

#[derive(Default)]
struct FaultInjectingS3 {
    objects: Mutex<HashMap<(String, String), Vec<u8>>>,
    fail_put_suffix: Mutex<Option<String>>,
    fail_get_suffix: Mutex<Option<String>>,
    truncate_put_suffix: Mutex<Option<(String, usize)>>,
}

impl FaultInjectingS3 {
    fn set_fail_put_suffix(&self, suffix: Option<&str>) {
        *self.fail_put_suffix.lock().unwrap() = suffix.map(str::to_string);
    }

    #[allow(dead_code)]
    fn set_fail_get_suffix(&self, suffix: Option<&str>) {
        *self.fail_get_suffix.lock().unwrap() = suffix.map(str::to_string);
    }

    fn set_truncate_put_suffix(&self, cfg: Option<(&str, usize)>) {
        *self.truncate_put_suffix.lock().unwrap() = cfg.map(|(s, n)| (s.to_string(), n));
    }
}

#[async_trait]
impl S3Storage for FaultInjectingS3 {
    async fn put_object(&self, bucket: &str, key: &str, mut data: Vec<u8>) -> anyhow::Result<()> {
        if let Some(ref suffix) = *self.fail_put_suffix.lock().unwrap() {
            if key.ends_with(suffix) {
                anyhow::bail!("injected put_object interruption for {bucket}/{key}");
            }
        }
        if let Some((ref suffix, keep)) = *self.truncate_put_suffix.lock().unwrap() {
            if key.ends_with(suffix) {
                data.truncate(keep);
            }
        }
        self.objects
            .lock()
            .unwrap()
            .insert((bucket.to_string(), key.to_string()), data);
        Ok(())
    }

    async fn get_object(&self, bucket: &str, key: &str) -> anyhow::Result<Vec<u8>> {
        if let Some(ref suffix) = *self.fail_get_suffix.lock().unwrap() {
            if key.ends_with(suffix) {
                anyhow::bail!("injected get_object failure for {bucket}/{key}");
            }
        }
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
    let s3 = Arc::new(FaultInjectingS3::default());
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
async fn workspace_store_step_output_round_trip_and_missing_key() {
    let s3 = Arc::new(FaultInjectingS3::default());
    let store = WorkspaceStore::new(s3, DEFAULT_WORKSPACE_BUCKET);

    assert_eq!(
        store
            .get_step_output("mission-42", "zeroclaw-execute")
            .await
            .unwrap(),
        None
    );

    let payload = serde_json::json!({
        "status": "completed",
        "artifacts": [["src/lib.rs", "pub fn ok() {}\n"]],
        "touched_files": ["src/lib.rs"]
    });
    let key = store
        .put_step_output("mission-42", "zeroclaw-execute", &payload)
        .await
        .unwrap();
    assert_eq!(key, "missions/mission-42/steps/zeroclaw-execute.json");
    assert_eq!(
        store
            .get_step_output("mission-42", "zeroclaw-execute")
            .await
            .unwrap(),
        Some(payload)
    );
}

#[tokio::test]
async fn f1_interrupted_archive_upload_preserves_parent_pointer() {
    let s3 = Arc::new(FaultInjectingS3::default());
    let store = WorkspaceStore::new(s3.clone(), DEFAULT_WORKSPACE_BUCKET);

    let c0_bytes = zstd_payload(b"graph-c0");
    store
        .put_ast_archive(
            "lgcorzo",
            "demo",
            "c0",
            None,
            c0_bytes.clone(),
            10,
            20,
            "deepwiki-rs",
            "2026-12-25T20:00:00Z",
        )
        .await
        .unwrap();

    // Interrupt C1 archive upload before latest.json can advance.
    s3.set_fail_put_suffix(Some("c1.deepwiki.json.zst"));
    let c1_bytes = zstd_payload(b"graph-c1");
    assert!(
        store
            .put_ast_archive(
                "lgcorzo",
                "demo",
                "c1",
                Some("c0".to_string()),
                c1_bytes.clone(),
                11,
                22,
                "deepwiki-rs",
                "2026-12-25T20:01:00Z",
            )
            .await
            .is_err()
    );

    // Parent pointer c0 remains intact and readable.
    let (meta, bytes) = store
        .get_verified_ast_archive("lgcorzo", "demo")
        .await
        .unwrap()
        .expect("parent archive must remain intact");
    assert_eq!(meta.latest_sha, "c0");
    assert_eq!(bytes, c0_bytes);

    // Retry after interruption clears promotes c1 cleanly.
    s3.set_fail_put_suffix(None);
    store
        .put_ast_archive(
            "lgcorzo",
            "demo",
            "c1",
            Some("c0".to_string()),
            c1_bytes.clone(),
            11,
            22,
            "deepwiki-rs",
            "2026-12-25T20:02:00Z",
        )
        .await
        .unwrap();
    let (meta_after, bytes_after) = store
        .get_verified_ast_archive("lgcorzo", "demo")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(meta_after.latest_sha, "c1");
    assert_eq!(bytes_after, c1_bytes);
}

#[tokio::test]
async fn f2_interrupted_latest_pointer_commit_leaves_consistent_state() {
    let s3 = Arc::new(FaultInjectingS3::default());
    let store = WorkspaceStore::new(s3.clone(), DEFAULT_WORKSPACE_BUCKET);

    let c0_bytes = zstd_payload(b"graph-c0");
    store
        .put_ast_archive(
            "lgcorzo",
            "demo",
            "c0",
            None,
            c0_bytes.clone(),
            4,
            9,
            "deepwiki-rs",
            "2026-12-25T20:00:00Z",
        )
        .await
        .unwrap();

    // Archive upload succeeds, pointer commit fails mid-flight.
    s3.set_fail_put_suffix(Some("ast/latest.json"));
    let c1_bytes = zstd_payload(b"graph-c1");
    assert!(
        store
            .put_ast_archive(
                "lgcorzo",
                "demo",
                "c1",
                Some("c0".to_string()),
                c1_bytes.clone(),
                5,
                12,
                "deepwiki-rs",
                "2026-12-25T20:01:00Z",
            )
            .await
            .is_err()
    );
    assert!(
        store
            .has_object(&WorkspaceKeyLayout::ast_archive("lgcorzo", "demo", "c1"))
            .await
            .unwrap()
    );

    // latest.json still resolves strictly to consistent c0.
    let (meta, bytes) = store
        .get_verified_ast_archive("lgcorzo", "demo")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(meta.latest_sha, "c0");
    assert_eq!(bytes, c0_bytes);

    // Retry commits c1 cleanly.
    s3.set_fail_put_suffix(None);
    store
        .put_ast_archive(
            "lgcorzo",
            "demo",
            "c1",
            Some("c0".to_string()),
            c1_bytes,
            5,
            12,
            "deepwiki-rs",
            "2026-12-25T20:02:00Z",
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .get_verified_ast_archive("lgcorzo", "demo")
            .await
            .unwrap()
            .unwrap()
            .0
            .latest_sha,
        "c1"
    );
}

#[tokio::test]
async fn f3_truncated_latest_json_fails_closed_and_recovers() {
    let s3 = Arc::new(FaultInjectingS3::default());
    let store = WorkspaceStore::new(s3.clone(), DEFAULT_WORKSPACE_BUCKET);

    s3.set_truncate_put_suffix(Some(("ast/latest.json", 18)));
    store
        .put_ast_archive(
            "lgcorzo",
            "demo",
            "deadbeef",
            None,
            zstd_payload(b"valid-ast"),
            8,
            15,
            "deepwiki-rs",
            "2026-12-25T20:00:00Z",
        )
        .await
        .unwrap();

    // Must return Ok(None) rather than propagating a JSON parse error.
    assert_eq!(
        store
            .get_verified_ast_archive("lgcorzo", "demo")
            .await
            .unwrap(),
        None
    );

    // Clean recovery upload restores valid pointer + archive.
    s3.set_truncate_put_suffix(None);
    let recovered = zstd_payload(b"recovered-ast");
    store
        .put_ast_archive(
            "lgcorzo",
            "demo",
            "deadbeef",
            None,
            recovered.clone(),
            8,
            15,
            "deepwiki-rs",
            "2026-12-25T20:01:00Z",
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .get_verified_ast_archive("lgcorzo", "demo")
            .await
            .unwrap()
            .unwrap()
            .1,
        recovered
    );
}

#[tokio::test]
async fn f4_dangling_latest_pointer_fails_closed_and_recovers() {
    let s3 = Arc::new(FaultInjectingS3::default());
    let store = WorkspaceStore::new(s3.clone(), DEFAULT_WORKSPACE_BUCKET);

    let dangling_meta = AstCacheMetadata {
        latest_sha: "missing".to_string(),
        parent_sha: None,
        archive_key: WorkspaceKeyLayout::ast_archive("lgcorzo", "demo", "missing"),
        sha256: sha256_hex(&zstd_payload(b"ghost")),
        file_count: 1,
        symbol_count: 1,
        indexer_version: "deepwiki-rs".to_string(),
        updated_at: "2026-12-25T20:00:00Z".to_string(),
    };
    s3.put_object(
        DEFAULT_WORKSPACE_BUCKET,
        &WorkspaceKeyLayout::ast_latest("lgcorzo", "demo"),
        serde_json::to_vec(&dangling_meta).unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        store
            .get_verified_ast_archive("lgcorzo", "demo")
            .await
            .unwrap(),
        None
    );

    let valid = zstd_payload(b"rebuilt-after-dangling");
    store
        .put_ast_archive(
            "lgcorzo",
            "demo",
            "restored",
            None,
            valid.clone(),
            2,
            3,
            "deepwiki-rs",
            "2026-12-25T20:01:00Z",
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .get_verified_ast_archive("lgcorzo", "demo")
            .await
            .unwrap()
            .unwrap()
            .1,
        valid
    );
}

#[tokio::test]
async fn f5_corrupted_sha256_and_invalid_zstd_are_rejected_and_recover() {
    let s3 = Arc::new(FaultInjectingS3::default());
    let store = WorkspaceStore::new(s3.clone(), DEFAULT_WORKSPACE_BUCKET);

    // (a) put_ast_archive refuses non-zstd bytes before touching S3.
    assert!(
        store
            .put_ast_archive(
                "lgcorzo",
                "fastapi-autogen-team",
                "bad",
                None,
                b"not-zstd".to_vec(),
                1,
                1,
                "deepwiki-rs",
                "2026-12-25T16:00:00Z",
            )
            .await
            .is_err()
    );
    assert!(
        !store
            .has_object(&WorkspaceKeyLayout::ast_archive(
                "lgcorzo",
                "fastapi-autogen-team",
                "bad",
            ))
            .await
            .unwrap()
    );

    // (b) Valid upload tampered with different bytes -> SHA-256 mismatch -> Ok(None).
    let meta = store
        .put_ast_archive(
            "lgcorzo",
            "fastapi-autogen-team",
            "deadbeef",
            None,
            zstd_payload(b"valid-ast"),
            48,
            160,
            "deepwiki-rs",
            "2026-12-25T16:00:00Z",
        )
        .await
        .unwrap();
    assert_eq!(meta.file_count, 48);
    s3.put_object(
        DEFAULT_WORKSPACE_BUCKET,
        &WorkspaceKeyLayout::ast_archive("lgcorzo", "fastapi-autogen-team", "deadbeef"),
        zstd_payload(b"corrupted-ast"),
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

    // (c) Valid SHA-256 pointing to truncated non-zstd bytes -> Ok(None).
    let truncated = b"xy".to_vec();
    let bad_meta = AstCacheMetadata {
        latest_sha: "trunc".to_string(),
        parent_sha: None,
        archive_key: WorkspaceKeyLayout::ast_archive("lgcorzo", "fastapi-autogen-team", "trunc"),
        sha256: sha256_hex(&truncated),
        file_count: 1,
        symbol_count: 1,
        indexer_version: "deepwiki-rs".to_string(),
        updated_at: "2026-12-25T16:05:00Z".to_string(),
    };
    s3.put_object(DEFAULT_WORKSPACE_BUCKET, &bad_meta.archive_key, truncated)
        .await
        .unwrap();
    s3.put_object(
        DEFAULT_WORKSPACE_BUCKET,
        &WorkspaceKeyLayout::ast_latest("lgcorzo", "fastapi-autogen-team"),
        serde_json::to_vec(&bad_meta).unwrap(),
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
    let s3 = Arc::new(FaultInjectingS3::default());
    let store = WorkspaceStore::new(s3, DEFAULT_WORKSPACE_BUCKET);
    assert_eq!(
        store
            .get_verified_ast_archive("lgcorzo", "never-indexed")
            .await
            .unwrap(),
        None
    );
}
