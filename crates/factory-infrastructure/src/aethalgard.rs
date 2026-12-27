use crate::semantica::SemanticaClient;
use async_trait::async_trait;
use serde_json::json;

#[cfg_attr(any(test, feature = "test-utils"), mockall::automock)]
#[async_trait]
pub trait AethalgardClient: Send + Sync {
    async fn notify_remediation(&self, mission_id: &str, error_details: &str)
        -> anyhow::Result<()>;
    async fn verify_causal_provenance(&self, patch_id: &str) -> anyhow::Result<bool>;
}

pub struct HttpAethalgardClient {
    webhook_url: String,
    semantica_endpoint: Option<String>,
    client: reqwest::Client,
}

fn resolve_semantica_endpoint_from(
    endpoint_env: Option<&str>,
    url_env: Option<&str>,
) -> Option<String> {
    endpoint_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| url_env.map(str::trim).filter(|s| !s.is_empty()))
        .map(ToOwned::to_owned)
}

fn resolve_semantica_endpoint() -> Option<String> {
    resolve_semantica_endpoint_from(
        std::env::var("SEMANTICA_ENDPOINT").ok().as_deref(),
        std::env::var("SEMANTICA_URL").ok().as_deref(),
    )
}

impl HttpAethalgardClient {
    pub fn new(webhook_url: String) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            webhook_url,
            semantica_endpoint: resolve_semantica_endpoint(),
            client,
        }
    }

    pub fn with_semantica_endpoint(mut self, endpoint: String) -> Self {
        self.semantica_endpoint = Some(endpoint);
        self
    }
}

#[async_trait]
impl AethalgardClient for HttpAethalgardClient {
    async fn notify_remediation(
        &self,
        mission_id: &str,
        error_details: &str,
    ) -> anyhow::Result<()> {
        if self.webhook_url.trim().is_empty() {
            tracing::info!(
                mission_id = mission_id,
                "Aethalgard webhook URL is unset; skipping external remediation webhook"
            );
            return Ok(());
        }

        let payload = json!({
            "jsonrpc": "2.0",
            "method": "notify_remediation",
            "params": {
                "mission_id": mission_id,
                "error": error_details,
                "source": "dark-gravity-factory"
            },
            "id": uuid::Uuid::new_v4().to_string()
        });

        let res = self
            .client
            .post(&self.webhook_url)
            .json(&payload)
            .send()
            .await?;

        if !res.status().is_success() {
            anyhow::bail!("Aethalgard webhook failed with status: {}", res.status());
        }
        Ok(())
    }

    async fn verify_causal_provenance(&self, patch_id: &str) -> anyhow::Result<bool> {
        let endpoint = match &self.semantica_endpoint {
            Some(ep) => ep,
            None => return Ok(true),
        };
        let semantica_client = crate::HttpSemanticaClient::new(endpoint.clone(), None);
        let report = semantica_client.verify_provenance(patch_id).await?;
        if !report.is_valid || !report.policy_violations.is_empty() {
            tracing::warn!(
                "Causal provenance verification failed for patch {}: violations={:?}",
                patch_id,
                report.policy_violations
            );
            return Ok(false);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn notify_remediation_skips_when_webhook_url_unset() {
        let client = HttpAethalgardClient::new("".to_string());
        client
            .notify_remediation("mission-test", "sample error")
            .await
            .expect("empty webhook URL must skip cleanly without HTTP call");

        let client_ws = HttpAethalgardClient::new("   ".to_string());
        client_ws
            .notify_remediation("mission-test", "sample error")
            .await
            .expect("whitespace webhook URL must skip cleanly");
    }

    #[test]
    fn test_resolve_semantica_endpoint_prefers_endpoint_then_url() {
        assert_eq!(
            resolve_semantica_endpoint_from(
                Some("http://primary:8080"),
                Some("http://fallback:8080")
            ),
            Some("http://primary:8080".to_string())
        );
        assert_eq!(
            resolve_semantica_endpoint_from(None, Some(" http://fallback:8080 ")),
            Some("http://fallback:8080".to_string())
        );
        assert_eq!(
            resolve_semantica_endpoint_from(Some("   "), Some("http://fallback:8080")),
            Some("http://fallback:8080".to_string())
        );
        assert_eq!(resolve_semantica_endpoint_from(Some(""), Some("  ")), None);
    }
}
