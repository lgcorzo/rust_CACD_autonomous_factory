#[cfg_attr(any(test, feature = "test-utils"), mockall::automock)]
#[async_trait::async_trait]
pub trait S3Storage: Send + Sync {
    async fn put_object(&self, bucket: &str, key: &str, data: Vec<u8>) -> anyhow::Result<()>;
    async fn get_object(&self, bucket: &str, key: &str) -> anyhow::Result<Vec<u8>>;
    async fn list_buckets(&self) -> anyhow::Result<Vec<String>>;
    async fn list_objects(
        &self,
        bucket: &str,
        prefix: Option<String>,
    ) -> anyhow::Result<Vec<String>>;
    async fn presign_get_object(
        &self,
        _bucket: &str,
        _key: &str,
        _expires_secs: u64,
    ) -> anyhow::Result<String> {
        anyhow::bail!("presign_get_object is not implemented for this S3Storage backend")
    }
}

pub mod aethalgard;
pub mod cursor_store;
pub mod finops_stop_store;
pub mod git_poller;
pub mod github;
pub mod github_app;
pub mod gitlab;
pub mod jira;
pub mod kafka;
pub mod mcp_client;
pub mod pipeline_classifier;
pub mod r2r;
pub mod s3;
pub mod security_validator;
pub mod semantica;
pub mod sentry;
pub mod vault;
#[cfg(any(test, feature = "test-utils"))]
pub mod vault_test_fixtures;
pub mod workspace_store;
pub mod ziti;

pub use cursor_store::{CursorStore, InMemoryCursorStore, PostgresCursorStore};
pub use finops_stop_store::{
    FailingFinOpsStopStore, FileFinOpsStopStore, FinOpsStopState, FinOpsStopStore,
};
pub use git_poller::GitPlatformPoller;
pub use workspace_store::{
    AstCacheMetadata, WorkspaceKeyLayout, WorkspaceStore, DEFAULT_WORKSPACE_BUCKET,
};

#[cfg(any(test, feature = "test-utils"))]
pub use github::MockGithubClient;
pub use github::{GithubClient, GithubIssue, HttpGithubClient};
pub use github_app::{GitHubAppConfig, GitHubAppTokenProvider};

#[cfg(any(test, feature = "test-utils"))]
pub use semantica::MockSemanticaClient;

pub use semantica::{
    Conflict, DecisionRecord, HttpSemanticaClient, MemoryEntry, MemoryQuery, MemoryQueryResponse,
    MissionPlan, ProvenanceReport, SemanticaClient,
};

#[cfg(any(test, feature = "test-utils"))]
pub use aethalgard::MockAethalgardClient;

pub use aethalgard::{AethalgardClient, HttpAethalgardClient};

#[cfg(any(test, feature = "test-utils"))]
pub use jira::MockJiraClient;
pub use jira::{HttpJiraClient, JiraClient};

#[cfg(not(feature = "production"))]
pub use kafka::{KafkaClient, RdKafkaClient, SimpleMockKafkaClient};

#[cfg(feature = "production")]
pub use kafka::{KafkaClient, RdKafkaClient};

#[cfg(any(test, feature = "test-utils"))]
pub use mcp_client::MockMcpClient;
pub use mcp_client::{McpClient, McpHttpClient, McpSseClient};

#[cfg(any(test, feature = "test-utils"))]
pub use r2r::MockR2rClient;
pub use r2r::{HttpR2rClient, R2rClient};

pub use s3::AwsS3Storage;

#[cfg(any(test, feature = "test-utils"))]
pub use ziti::MockZitiIdentity;
pub use ziti::{OpenZitiIdentity, ZitiIdentity};

#[cfg(any(test, feature = "test-utils"))]
pub use sentry::MockSentryClient;
pub use sentry::{CrashEvent, HttpSentryClient, SentryClient};

#[cfg(any(test, feature = "test-utils"))]
pub use gitlab::MockGitlabClient;
pub use gitlab::{
    GitDeliveryResult, GitlabClient, GitlabCommitAction, GitlabIssue, HttpGitlabClient,
};

pub use pipeline_classifier::{PipelineClassifier, RegexPipelineClassifier};
