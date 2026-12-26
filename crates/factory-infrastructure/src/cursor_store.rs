use async_trait::async_trait;
use factory_core::PollerSyncCursor;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::RwLock;

const INIT_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS dark_gravity_sync_cursors (
    source_key TEXT PRIMARY KEY,
    last_polled_at TIMESTAMPTZ NOT NULL,
    last_processed_id BIGINT NOT NULL,
    processed_hashes JSONB NOT NULL DEFAULT '[]'::jsonb
);
CREATE TABLE IF NOT EXISTS dark_gravity_processed_events (
    source_key TEXT NOT NULL,
    event_hash TEXT NOT NULL,
    processed_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (source_key, event_hash)
);
CREATE TABLE IF NOT EXISTS dark_gravity_failure_counts (
    fingerprint TEXT PRIMARY KEY,
    count INTEGER NOT NULL DEFAULT 0,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
"#;

#[async_trait]
pub trait CursorStore: Send + Sync {
    async fn get_cursor(&self, source_key: &str) -> anyhow::Result<Option<PollerSyncCursor>>;
    async fn save_cursor(&self, cursor: &PollerSyncCursor) -> anyhow::Result<()>;
    async fn is_event_processed(&self, source_key: &str, event_hash: &str) -> anyhow::Result<bool>;
    async fn mark_event_processed(&self, source_key: &str, event_hash: &str) -> anyhow::Result<()>;

    // ── Pipeline Recurring Failure Tracking (T064) ──

    /// Increment the failure counter for a given error fingerprint and return the new count.
    async fn increment_failure_count(&self, fingerprint: &str) -> anyhow::Result<u32>;

    /// Get the current failure count for a given error fingerprint.
    async fn get_failure_count(&self, fingerprint: &str) -> anyhow::Result<u32>;
}

#[derive(Clone, Default)]
pub struct InMemoryCursorStore {
    cursors: Arc<RwLock<HashMap<String, PollerSyncCursor>>>,
    processed_events: Arc<RwLock<HashMap<String, HashSet<String>>>>,
    /// Recurring failure counter by error fingerprint.
    failure_counts: Arc<RwLock<HashMap<String, u32>>>,
}

impl InMemoryCursorStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl CursorStore for InMemoryCursorStore {
    async fn get_cursor(&self, source_key: &str) -> anyhow::Result<Option<PollerSyncCursor>> {
        let lock = self.cursors.read().await;
        Ok(lock.get(source_key).cloned())
    }

    async fn save_cursor(&self, cursor: &PollerSyncCursor) -> anyhow::Result<()> {
        let mut lock = self.cursors.write().await;
        lock.insert(cursor.source_key.clone(), cursor.clone());
        Ok(())
    }

    async fn is_event_processed(&self, source_key: &str, event_hash: &str) -> anyhow::Result<bool> {
        let lock = self.processed_events.read().await;
        if let Some(set) = lock.get(source_key) {
            Ok(set.contains(event_hash))
        } else {
            Ok(false)
        }
    }

    async fn mark_event_processed(&self, source_key: &str, event_hash: &str) -> anyhow::Result<()> {
        let mut lock = self.processed_events.write().await;
        lock.entry(source_key.to_string())
            .or_default()
            .insert(event_hash.to_string());
        Ok(())
    }

    async fn increment_failure_count(&self, fingerprint: &str) -> anyhow::Result<u32> {
        let mut lock = self.failure_counts.write().await;
        let count = lock.entry(fingerprint.to_string()).or_insert(0);
        *count += 1;
        Ok(*count)
    }

    async fn get_failure_count(&self, fingerprint: &str) -> anyhow::Result<u32> {
        let lock = self.failure_counts.read().await;
        Ok(lock.get(fingerprint).copied().unwrap_or(0))
    }
}

pub struct PostgresCursorStore {
    pub database_url: String,
    client: Arc<RwLock<Option<Arc<tokio_postgres::Client>>>>,
    fallback_store: InMemoryCursorStore,
}

impl PostgresCursorStore {
    pub fn new(database_url: String) -> Self {
        Self {
            database_url,
            client: Arc::new(RwLock::new(None)),
            fallback_store: InMemoryCursorStore::new(),
        }
    }

    /// Connects to PostgreSQL and ensures the cursor/event/failure tables exist.
    pub async fn connect_and_init(&self) -> anyhow::Result<Arc<tokio_postgres::Client>> {
        let (client, connection) =
            tokio_postgres::connect(&self.database_url, tokio_postgres::NoTls).await?;
        let client_slot = self.client.clone();
        tokio::spawn(async move {
            if let Err(err) = connection.await {
                tracing::error!(
                    error = %err,
                    "PostgresCursorStore connection task terminated; clearing cached client"
                );
                let mut guard = client_slot.write().await;
                *guard = None;
            }
        });
        client.batch_execute(INIT_SCHEMA_SQL).await?;
        let client_arc = Arc::new(client);
        {
            let mut guard = self.client.write().await;
            *guard = Some(client_arc.clone());
        }
        Ok(client_arc)
    }

    async fn get_client(&self) -> anyhow::Result<Arc<tokio_postgres::Client>> {
        {
            let guard = self.client.read().await;
            if let Some(existing) = guard.as_ref() {
                if !existing.is_closed() {
                    return Ok(existing.clone());
                }
            }
        }
        self.connect_and_init().await
    }

    async fn clear_client(&self) {
        let mut guard = self.client.write().await;
        *guard = None;
    }

    pub async fn is_connected(&self) -> bool {
        let guard = self.client.read().await;
        match guard.as_ref() {
            Some(c) => !c.is_closed(),
            None => false,
        }
    }
}

#[async_trait]
impl CursorStore for PostgresCursorStore {
    async fn get_cursor(&self, source_key: &str) -> anyhow::Result<Option<PollerSyncCursor>> {
        match self.get_client().await {
            Ok(client) => {
                match client
                    .query_opt(
                        "SELECT source_key, last_polled_at, last_processed_id, processed_hashes \
                         FROM dark_gravity_sync_cursors WHERE source_key = $1",
                        &[&source_key],
                    )
                    .await
                {
                    Ok(Some(row)) => {
                        let hashes_val: serde_json::Value = row.get(3);
                        let processed_hashes: Vec<String> =
                            serde_json::from_value(hashes_val).unwrap_or_default();
                        let last_id: i64 = row.get(2);
                        return Ok(Some(PollerSyncCursor {
                            source_key: row.get(0),
                            last_polled_at: row.get(1),
                            last_processed_id: last_id as u64,
                            processed_hashes,
                        }));
                    }
                    Ok(None) => return Ok(None),
                    Err(err) => {
                        tracing::error!(
                            source_key = %source_key,
                            error = %err,
                            "PostgresCursorStore::get_cursor failed; falling back to in-memory store"
                        );
                        self.clear_client().await;
                    }
                }
            }
            Err(err) => {
                tracing::error!(
                    source_key = %source_key,
                    error = %err,
                    "PostgresCursorStore unavailable on get_cursor; falling back to in-memory store"
                );
            }
        }
        CursorStore::get_cursor(&self.fallback_store, source_key).await
    }

    async fn save_cursor(&self, cursor: &PollerSyncCursor) -> anyhow::Result<()> {
        let hashes_json = serde_json::to_value(&cursor.processed_hashes)
            .unwrap_or_else(|_| serde_json::json!([]));
        let last_id = cursor.last_processed_id.min(i64::MAX as u64) as i64;
        match self.get_client().await {
            Ok(client) => {
                match client
                    .execute(
                        "INSERT INTO dark_gravity_sync_cursors \
                         (source_key, last_polled_at, last_processed_id, processed_hashes) \
                         VALUES ($1, $2, $3, $4) \
                         ON CONFLICT (source_key) DO UPDATE SET \
                             last_polled_at = EXCLUDED.last_polled_at, \
                             last_processed_id = EXCLUDED.last_processed_id, \
                             processed_hashes = EXCLUDED.processed_hashes",
                        &[
                            &cursor.source_key,
                            &cursor.last_polled_at,
                            &last_id,
                            &hashes_json,
                        ],
                    )
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(err) => {
                        tracing::error!(
                            source_key = %cursor.source_key,
                            error = %err,
                            "PostgresCursorStore::save_cursor failed; falling back to in-memory store"
                        );
                        self.clear_client().await;
                    }
                }
            }
            Err(err) => {
                tracing::error!(
                    source_key = %cursor.source_key,
                    error = %err,
                    "PostgresCursorStore unavailable on save_cursor; falling back to in-memory store"
                );
            }
        }
        CursorStore::save_cursor(&self.fallback_store, cursor).await
    }

    async fn is_event_processed(&self, source_key: &str, event_hash: &str) -> anyhow::Result<bool> {
        match self.get_client().await {
            Ok(client) => {
                match client
                    .query_opt(
                        "SELECT 1 FROM dark_gravity_processed_events \
                         WHERE source_key = $1 AND event_hash = $2",
                        &[&source_key, &event_hash],
                    )
                    .await
                {
                    Ok(opt) => return Ok(opt.is_some()),
                    Err(err) => {
                        tracing::error!(
                            source_key = %source_key,
                            event_hash = %event_hash,
                            error = %err,
                            "PostgresCursorStore::is_event_processed failed; falling back to in-memory store"
                        );
                        self.clear_client().await;
                    }
                }
            }
            Err(err) => {
                tracing::error!(
                    source_key = %source_key,
                    event_hash = %event_hash,
                    error = %err,
                    "PostgresCursorStore unavailable on is_event_processed; falling back to in-memory store"
                );
            }
        }
        CursorStore::is_event_processed(&self.fallback_store, source_key, event_hash).await
    }

    async fn mark_event_processed(&self, source_key: &str, event_hash: &str) -> anyhow::Result<()> {
        match self.get_client().await {
            Ok(client) => {
                match client
                    .execute(
                        "INSERT INTO dark_gravity_processed_events (source_key, event_hash) \
                         VALUES ($1, $2) ON CONFLICT (source_key, event_hash) DO NOTHING",
                        &[&source_key, &event_hash],
                    )
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(err) => {
                        tracing::error!(
                            source_key = %source_key,
                            event_hash = %event_hash,
                            error = %err,
                            "PostgresCursorStore::mark_event_processed failed; falling back to in-memory store"
                        );
                        self.clear_client().await;
                    }
                }
            }
            Err(err) => {
                tracing::error!(
                    source_key = %source_key,
                    event_hash = %event_hash,
                    error = %err,
                    "PostgresCursorStore unavailable on mark_event_processed; falling back to in-memory store"
                );
            }
        }
        CursorStore::mark_event_processed(&self.fallback_store, source_key, event_hash).await
    }

    async fn increment_failure_count(&self, fingerprint: &str) -> anyhow::Result<u32> {
        match self.get_client().await {
            Ok(client) => {
                match client
                    .query_one(
                        "INSERT INTO dark_gravity_failure_counts (fingerprint, count, updated_at) \
                         VALUES ($1, 1, NOW()) \
                         ON CONFLICT (fingerprint) DO UPDATE SET \
                             count = dark_gravity_failure_counts.count + 1, \
                             updated_at = NOW() \
                         RETURNING count",
                        &[&fingerprint],
                    )
                    .await
                {
                    Ok(row) => {
                        let count: i32 = row.get(0);
                        return Ok(count.max(0) as u32);
                    }
                    Err(err) => {
                        tracing::error!(
                            fingerprint = %fingerprint,
                            error = %err,
                            "PostgresCursorStore::increment_failure_count failed; falling back to in-memory store"
                        );
                        self.clear_client().await;
                    }
                }
            }
            Err(err) => {
                tracing::error!(
                    fingerprint = %fingerprint,
                    error = %err,
                    "PostgresCursorStore unavailable on increment_failure_count; falling back to in-memory store"
                );
            }
        }
        CursorStore::increment_failure_count(&self.fallback_store, fingerprint).await
    }

    async fn get_failure_count(&self, fingerprint: &str) -> anyhow::Result<u32> {
        match self.get_client().await {
            Ok(client) => {
                match client
                    .query_opt(
                        "SELECT count FROM dark_gravity_failure_counts WHERE fingerprint = $1",
                        &[&fingerprint],
                    )
                    .await
                {
                    Ok(Some(row)) => {
                        let count: i32 = row.get(0);
                        return Ok(count.max(0) as u32);
                    }
                    Ok(None) => return Ok(0),
                    Err(err) => {
                        tracing::error!(
                            fingerprint = %fingerprint,
                            error = %err,
                            "PostgresCursorStore::get_failure_count failed; falling back to in-memory store"
                        );
                        self.clear_client().await;
                    }
                }
            }
            Err(err) => {
                tracing::error!(
                    fingerprint = %fingerprint,
                    error = %err,
                    "PostgresCursorStore unavailable on get_failure_count; falling back to in-memory store"
                );
            }
        }
        CursorStore::get_failure_count(&self.fallback_store, fingerprint).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    #[tokio::test]
    async fn test_in_memory_cursor_store() {
        let store = InMemoryCursorStore::new();
        let key = "github:my-org/my-repo:issues";

        assert!(store.get_cursor(key).await.unwrap().is_none());
        assert!(!store.is_event_processed(key, "hash123").await.unwrap());

        store.mark_event_processed(key, "hash123").await.unwrap();
        assert!(store.is_event_processed(key, "hash123").await.unwrap());

        let cursor = PollerSyncCursor {
            source_key: key.to_string(),
            last_polled_at: Utc::now(),
            last_processed_id: 42,
            processed_hashes: vec!["hash123".to_string()],
        };

        store.save_cursor(&cursor).await.unwrap();
        let fetched = store.get_cursor(key).await.unwrap().unwrap();
        assert_eq!(fetched.last_processed_id, 42);
    }

    // ── T064-T065: Failure count tests ──

    #[tokio::test]
    async fn test_failure_count_increment_and_get() {
        let store = InMemoryCursorStore::new();
        let fingerprint = "a1b2c3d4e5f60001";

        // Initial count should be 0
        assert_eq!(store.get_failure_count(fingerprint).await.unwrap(), 0);

        // Increment 3 times
        let count1 = store.increment_failure_count(fingerprint).await.unwrap();
        assert_eq!(count1, 1);

        let count2 = store.increment_failure_count(fingerprint).await.unwrap();
        assert_eq!(count2, 2);

        let count3 = store.increment_failure_count(fingerprint).await.unwrap();
        assert_eq!(count3, 3);

        // get_failure_count should return 3
        assert_eq!(store.get_failure_count(fingerprint).await.unwrap(), 3);

        // Different fingerprint starts at 0
        let other_fp = "zzzz0000aaaa1111";
        assert_eq!(store.get_failure_count(other_fp).await.unwrap(), 0);
    }

    #[test]
    fn test_postgres_schema_sql_contains_all_required_tables() {
        assert!(INIT_SCHEMA_SQL.contains("CREATE TABLE IF NOT EXISTS dark_gravity_sync_cursors"));
        assert!(
            INIT_SCHEMA_SQL.contains("CREATE TABLE IF NOT EXISTS dark_gravity_processed_events")
        );
        assert!(INIT_SCHEMA_SQL.contains("CREATE TABLE IF NOT EXISTS dark_gravity_failure_counts"));
    }

    #[tokio::test]
    async fn test_postgres_cursor_store_unreachable_reports_error_and_falls_back() {
        let store = PostgresCursorStore::new(
            "postgres://invalid:invalid@127.0.0.1:1/nonexistent".to_string(),
        );
        assert!(store.connect_and_init().await.is_err());
        assert!(!store.is_connected().await);
        // Falls back cleanly to in-memory store when DB is unreachable
        store.mark_event_processed("k", "h1").await.unwrap();
        assert!(store.is_event_processed("k", "h1").await.unwrap());
    }
}
