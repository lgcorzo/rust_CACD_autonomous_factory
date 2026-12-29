use async_trait::async_trait;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

const R2R_TOKEN_TTL: Duration = Duration::from_secs(20 * 60);
const R2R_GRAPH_SEARCH_TIMEOUT: Duration = Duration::from_secs(10);
const R2R_CHUNK_FALLBACK_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg_attr(any(test, feature = "test-utils"), mockall::automock)]
#[async_trait]
pub trait R2rClient: Send + Sync {
    async fn search(&self, query: &str) -> anyhow::Result<String>;
    async fn push_osr_metric(&self, metric: &factory_core::OsrMetric) -> anyhow::Result<()>;
    async fn map_stacktrace_to_ast(&self, stacktrace: &str) -> anyhow::Result<String>;
}

pub struct HttpR2rClient {
    url: String,
    read_url: String,
    user: String,
    pwd: String,
    client: reqwest::Client,
    token_cache: Arc<RwLock<Option<(String, Instant)>>>,
}

impl HttpR2rClient {
    pub fn new(url: String, user: String, pwd: String) -> Self {
        let read_url = std::env::var("R2R_READ_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| url.clone());
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            url,
            read_url,
            user,
            pwd,
            client,
            token_cache: Arc::new(RwLock::new(None)),
        }
    }

    pub fn with_read_url(mut self, read_url: String) -> Self {
        self.read_url = read_url;
        self
    }

    async fn invalidate_token(&self) {
        *self.token_cache.write().await = None;
    }

    async fn get_token(&self) -> anyhow::Result<String> {
        {
            let guard = self.token_cache.read().await;
            if let Some((tok, issued_at)) = guard.as_ref() {
                if issued_at.elapsed() < R2R_TOKEN_TTL {
                    return Ok(tok.clone());
                }
            }
        }

        let login_url = format!("{}/v3/users/login", self.url.trim_end_matches('/'));
        let login_res = self
            .client
            .post(&login_url)
            .form(&[("username", &self.user), ("password", &self.pwd)])
            .send()
            .await?;

        let login_status = login_res.status();
        let login_body = login_res.text().await?;

        if !login_status.is_success() {
            tracing::error!("R2R login failed with status {}", login_status);
            anyhow::bail!("R2R login failed with status {}", login_status);
        }

        let login_data: serde_json::Value = serde_json::from_str(&login_body).map_err(|e| {
            tracing::error!("Failed to decode R2R login response: {}", e);
            anyhow::anyhow!("Failed to decode R2R login response")
        })?;

        let token = login_data["results"]["access_token"]
            .as_str()
            .or_else(|| login_data["results"]["access_token"]["token"].as_str())
            .ok_or_else(|| {
                tracing::error!("Failed to retrieve access token from R2R");
                anyhow::anyhow!("Failed to retrieve access token from R2R")
            })?
            .to_string();

        *self.token_cache.write().await = Some((token.clone(), Instant::now()));
        Ok(token)
    }

    async fn execute_search_request(
        &self,
        token: &str,
        query: &str,
        graph_enabled: bool,
        timeout: Duration,
    ) -> Result<(reqwest::StatusCode, String), reqwest::Error> {
        let search_url = format!(
            "{}/v3/retrieval/search",
            self.read_url.trim_end_matches('/')
        );
        let resp = self
            .client
            .post(&search_url)
            .bearer_auth(token)
            .timeout(timeout)
            .json(&json!({
                "query": query,
                "search_settings": {
                    "use_semantic_search": true,
                    "limit": 5,
                    "graph_settings": {
                        "enabled": graph_enabled
                    }
                }
            }))
            .send()
            .await?;
        let status = resp.status();
        let body = resp.text().await?;
        Ok((status, body))
    }
}

#[async_trait]
impl R2rClient for HttpR2rClient {
    async fn search(&self, query: &str) -> anyhow::Result<String> {
        let mut token = self.get_token().await?;

        let mut graph_attempt = self
            .execute_search_request(&token, query, true, R2R_GRAPH_SEARCH_TIMEOUT)
            .await;
        if let Ok((reqwest::StatusCode::UNAUTHORIZED, _)) = graph_attempt {
            tracing::info!("R2R search returned 401; refreshing cached bearer token");
            self.invalidate_token().await;
            token = self.get_token().await?;
            graph_attempt = self
                .execute_search_request(&token, query, true, R2R_GRAPH_SEARCH_TIMEOUT)
                .await;
        }

        let (status, body_text) = match graph_attempt {
            Ok((st, body)) if st.is_success() => (st, body),
            Ok((st, _body)) if st.is_server_error() => {
                tracing::warn!(
                    status = %st,
                    "R2R graph-enabled search failed with 5xx; falling back to chunk-only semantic search"
                );
                match self
                    .execute_search_request(&token, query, false, R2R_CHUNK_FALLBACK_TIMEOUT)
                    .await
                {
                    Ok((fb_st, fb_body)) if fb_st.is_success() => (fb_st, fb_body),
                    _ => {
                        tracing::error!("R2R search query failed with status {}", st);
                        anyhow::bail!("R2R search query failed with status {}", st);
                    }
                }
            }
            Ok((st, body)) => (st, body),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "R2R graph-enabled search timed out or errored; falling back to chunk-only semantic search"
                );
                match self
                    .execute_search_request(&token, query, false, R2R_CHUNK_FALLBACK_TIMEOUT)
                    .await
                {
                    Ok((fb_st, fb_body)) if fb_st.is_success() => (fb_st, fb_body),
                    _ => return Err(err.into()),
                }
            }
        };

        if !status.is_success() {
            tracing::error!("R2R search query failed with status {}", status);
            anyhow::bail!("R2R search query failed with status {}", status);
        }

        let search_data: serde_json::Value = serde_json::from_str(&body_text).map_err(|e| {
            tracing::error!("Failed to decode R2R search response: {}", e);
            anyhow::anyhow!("Failed to decode R2R search response")
        })?;

        let mut combined_results = String::new();
        if let Some(chunks) = search_data["results"]["chunk_search_results"].as_array() {
            for chunk in chunks {
                if let Some(text) = chunk["text"].as_str() {
                    if !combined_results.is_empty() {
                        combined_results.push_str("\n\n---\n\n");
                    }
                    combined_results.push_str(text);
                }
            }
        }

        if let Some(graph_results) = search_data["results"]["graph_search_results"].as_array() {
            let mut graph_lines = Vec::new();
            for item in graph_results {
                let content = &item["content"];
                let summary = content["summary"].as_str();
                let desc = content["description"].as_str();
                let name = content["name"].as_str();
                let subj = content["subject"].as_str();
                let pred = content["predicate"].as_str();
                let obj = content["object"].as_str();

                if let (Some(n), Some(s)) = (name, summary) {
                    graph_lines.push(format!("- [Community] **{}**: {}", n, s));
                } else if let (Some(n), Some(d)) = (name, desc) {
                    graph_lines.push(format!("- [Entity] **{}**: {}", n, d));
                } else if let (Some(s), Some(p), Some(o)) = (subj, pred, obj) {
                    let extra = desc.map(|d| format!(" — {}", d)).unwrap_or_default();
                    graph_lines.push(format!(
                        "- [Relationship] {} --[{}]--> {}{}",
                        s, p, o, extra
                    ));
                } else if let Some(n) = name {
                    graph_lines.push(format!("- **{}**", n));
                }
            }

            if !graph_lines.is_empty() {
                if !combined_results.is_empty() {
                    combined_results.push_str("\n\n");
                }
                combined_results.push_str("## Knowledge Graph Context\n\n");
                combined_results.push_str(&graph_lines.join("\n"));
            }
        }

        if combined_results.is_empty() {
            combined_results = "No internal r2r result found".to_string();
        }

        Ok(combined_results)
    }

    async fn push_osr_metric(&self, metric: &factory_core::OsrMetric) -> anyhow::Result<()> {
        let token = self.get_token().await?;
        let metrics_url = format!(
            "{}/v3/observability/metrics",
            self.url.trim_end_matches('/')
        );

        let payload = json!({
            "metric": "osr",
            "mission_id": metric.mission_id,
            "value": metric.osr_value,
            "wiki_commit_sha": metric.wiki_commit_sha,
            "timestamp": metric.timestamp
        });

        let metrics_res = self
            .client
            .post(&metrics_url)
            .bearer_auth(token)
            .json(&payload)
            .send()
            .await?;

        let status = metrics_res.status();

        if !status.is_success() {
            tracing::error!("Failed to push OSR metric to R2R. Status: {}", status);
            anyhow::bail!("Failed to push OSR metric with status {}", status);
        }

        tracing::info!("Successfully pushed OSR metric: {}", metric.osr_value);
        Ok(())
    }

    async fn map_stacktrace_to_ast(&self, stacktrace: &str) -> anyhow::Result<String> {
        let query = format!(
            "Analyze exception stacktrace to locate culprit file, function, and AST context:\n{}",
            stacktrace
        );
        self.search(&query).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn test_r2r_search_success() {
        let mock_server = MockServer::start().await;
        let client =
            HttpR2rClient::new(mock_server.uri(), "admin".to_string(), "admin".to_string());

        // Mock login
        Mock::given(method("POST"))
            .and(path("/v3/users/login"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": {
                    "access_token": "mock_token"
                }
            })))
            .mount(&mock_server)
            .await;

        // Mock search
        let search_response = json!({
            "results": {
                "chunk_search_results": [
                    {
                        "text": "Pattern 1 content"
                    },
                    {
                        "text": "Pattern 2 content"
                    }
                ]
            }
        });

        Mock::given(method("POST"))
            .and(path("/v3/retrieval/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(search_response))
            .mount(&mock_server)
            .await;

        let result = client.search("test").await.unwrap();
        assert!(result.contains("Pattern 1 content"));
        assert!(result.contains("Pattern 2 content"));
        assert!(result.contains("---"));
    }

    #[tokio::test]
    async fn test_r2r_search_includes_graph_context() {
        let mock_server = MockServer::start().await;
        let client =
            HttpR2rClient::new(mock_server.uri(), "admin".to_string(), "admin".to_string());

        Mock::given(method("POST"))
            .and(path("/v3/users/login"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": { "access_token": "mock_token" }
            })))
            .mount(&mock_server)
            .await;

        let search_response = json!({
            "results": {
                "chunk_search_results": [{ "text": "Chunk A" }],
                "graph_search_results": [
                    {
                        "result_type": "entity",
                        "content": { "name": "RustantAgent", "description": "Planner agent" }
                    },
                    {
                        "result_type": "community",
                        "content": { "name": "Factory Pipeline", "summary": "Orchestrated 6-stage CI/CD pipeline" }
                    }
                ]
            }
        });

        Mock::given(method("POST"))
            .and(path("/v3/retrieval/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(search_response))
            .mount(&mock_server)
            .await;

        let result = client.search("architecture").await.unwrap();
        assert!(result.contains("Chunk A"));
        assert!(result.contains("## Knowledge Graph Context"));
        assert!(result.contains("[Entity] **RustantAgent**: Planner agent"));
        assert!(
            result
                .contains("[Community] **Factory Pipeline**: Orchestrated 6-stage CI/CD pipeline")
        );
    }

    #[tokio::test]
    async fn test_r2r_login_failure() {
        let mock_server = MockServer::start().await;
        let client =
            HttpR2rClient::new(mock_server.uri(), "admin".to_string(), "admin".to_string());

        Mock::given(method("POST"))
            .and(path("/v3/users/login"))
            .respond_with(ResponseTemplate::new(401).set_body_string("Invalid credentials"))
            .mount(&mock_server)
            .await;

        let result = client.search("test").await;
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("401 Unauthorized"));
        assert!(!err_msg.contains("Invalid credentials"));
    }

    #[tokio::test]
    async fn test_r2r_search_failure_after_login() {
        let mock_server = MockServer::start().await;
        let client =
            HttpR2rClient::new(mock_server.uri(), "admin".to_string(), "admin".to_string());

        // Mock login
        Mock::given(method("POST"))
            .and(path("/v3/users/login"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": { "access_token": "mock_token" }
            })))
            .mount(&mock_server)
            .await;

        // Mock search failure
        Mock::given(method("POST"))
            .and(path("/v3/retrieval/search"))
            .respond_with(ResponseTemplate::new(500).set_body_string("Internal error"))
            .mount(&mock_server)
            .await;

        let result = client.search("test").await;
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("500 Internal Server Error"));
        assert!(!err_msg.contains("Internal error"));
    }

    #[tokio::test]
    async fn test_r2r_token_cached_across_searches() {
        let mock_server = MockServer::start().await;
        let client =
            HttpR2rClient::new(mock_server.uri(), "admin".to_string(), "admin".to_string());

        Mock::given(method("POST"))
            .and(path("/v3/users/login"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": { "access_token": "tok_1" }
            })))
            .expect(1)
            .mount(&mock_server)
            .await;

        Mock::given(method("POST"))
            .and(path("/v3/retrieval/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": { "chunk_search_results": [{ "text": "Cached hit" }] }
            })))
            .expect(2)
            .mount(&mock_server)
            .await;

        assert!(client.search("first").await.unwrap().contains("Cached hit"));
        assert!(
            client
                .search("second")
                .await
                .unwrap()
                .contains("Cached hit")
        );
    }

    #[tokio::test]
    async fn test_r2r_search_falls_back_to_chunk_only_when_graph_5xx() {
        let mock_server = MockServer::start().await;
        let client =
            HttpR2rClient::new(mock_server.uri(), "admin".to_string(), "admin".to_string());

        Mock::given(method("POST"))
            .and(path("/v3/users/login"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": { "access_token": "tok_fb" }
            })))
            .mount(&mock_server)
            .await;

        Mock::given(method("POST"))
            .and(path("/v3/retrieval/search"))
            .and(wiremock::matchers::body_partial_json(json!({
                "search_settings": { "graph_settings": { "enabled": true } }
            })))
            .respond_with(ResponseTemplate::new(503).set_body_string("graph busy"))
            .mount(&mock_server)
            .await;

        Mock::given(method("POST"))
            .and(path("/v3/retrieval/search"))
            .and(wiremock::matchers::body_partial_json(json!({
                "search_settings": { "graph_settings": { "enabled": false } }
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": { "chunk_search_results": [{ "text": "Chunk fallback hit" }] }
            })))
            .mount(&mock_server)
            .await;

        let res = client.search("timeout recovery").await.unwrap();
        assert!(res.contains("Chunk fallback hit"));
    }

    #[tokio::test]
    async fn test_read_write_url_separation() {
        let write_server = MockServer::start().await;
        let read_server = MockServer::start().await;

        let client = HttpR2rClient::new(write_server.uri(), "user".to_string(), "pwd".to_string())
            .with_read_url(read_server.uri());

        // Login goes to primary write_server (cached and reused across search + metric write)
        Mock::given(method("POST"))
            .and(path("/v3/users/login"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": { "access_token": "mock_token" }
            })))
            .expect(1)
            .mount(&write_server)
            .await;

        // Search goes strictly to read_server
        Mock::given(method("POST"))
            .and(path("/v3/retrieval/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": { "chunk_search_results": [{ "text": "read-replica-hit" }] }
            })))
            .expect(1)
            .mount(&read_server)
            .await;

        // Write (push_osr_metric) goes strictly to write_server
        Mock::given(method("POST"))
            .and(path("/v3/observability/metrics"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "results": {} })))
            .expect(1)
            .mount(&write_server)
            .await;

        let search_res = client.search("replica query").await.unwrap();
        assert!(search_res.contains("read-replica-hit"));

        let metric = factory_core::OsrMetric {
            mission_id: "m-1".to_string(),
            osr_value: 1.5,
            wiki_commit_sha: "abc123".to_string(),
            timestamp: chrono::Utc::now(),
        };
        client.push_osr_metric(&metric).await.unwrap();
    }
}
