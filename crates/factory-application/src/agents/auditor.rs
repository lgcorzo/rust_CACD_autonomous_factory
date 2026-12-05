use crate::Agent;
use async_trait::async_trait;
use serde_json::{Value, json};

pub struct AuditorAgent {}

impl Default for AuditorAgent {
    fn default() -> Self {
        Self::new()
    }
}

impl AuditorAgent {
    pub fn new() -> Self {
        Self {}
    }

    /// Queries Hatchet API for recent failed mission DAGs.
    pub async fn analyze_dag_logs(&self, mission_id: &str) -> anyhow::Result<Vec<Value>> {
        let mission_id = factory_core::security::mission_id::validate_mission_id(mission_id)
            .map_err(|e| anyhow::anyhow!(e))?;

        tracing::info!(
            mission_id = %mission_id,
            "Fetching failed DAG logs via Hatchet API"
        );

        let client = reqwest::Client::new();
        let hatchet_url = std::env::var("HATCHET_API_URL")
            .unwrap_or_else(|_| "https://hatchet.orchestrators.svc.cluster.local:8080".to_string());

        let url = format!("{}/api/v1/workflows/{}/runs", hatchet_url, mission_id);

        let resp = client.get(&url).send().await;

        match resp {
            Ok(response) if response.status().is_success() => {
                let runs: Value = response.json().await?;
                let mut errors = vec![];

                if let Some(data) = runs.get("rows").and_then(|r| r.as_array()) {
                    for row in data {
                        if row.get("status").and_then(|s| s.as_str()) == Some("FAILED") {
                            errors.push(json!({
                                "step": row.get("failedStep").unwrap_or(&json!("unknown")),
                                "error": row.get("errorMessage").unwrap_or(&json!("unknown error")),
                                "timestamp": row.get("finishedAt").unwrap_or(&json!(chrono::Utc::now().to_rfc3339()))
                            }));
                        }
                    }
                }

                Ok(errors)
            }
            Ok(response) => Err(anyhow::anyhow!(
                "FAILED: Hatchet API returned HTTP {}",
                response.status()
            )),
            Err(err) => Err(anyhow::anyhow!(
                "UNAVAILABLE: Hatchet API request failed: {}",
                err
            )),
        }
    }

    /// Uses LiteLLM to process failures and output recommendations.
    pub async fn audit_mission(
        &self,
        mission_id: &str,
        failures: &[Value],
    ) -> anyhow::Result<Value> {
        let mission_id = factory_core::security::mission_id::validate_mission_id(mission_id)
            .map_err(|e| anyhow::anyhow!(e))?;

        tracing::info!(
            mission_id = %mission_id,
            "Auditing mission failures using LiteLLM"
        );

        let failures_json = serde_json::to_string(failures)?;

        let api_base = std::env::var("LITELLM_API_BASE")
            .unwrap_or_else(|_| "http://litellm.llm-apps.svc.cluster.local:4000".to_string());

        let config = async_openai::config::OpenAIConfig::new()
            .with_api_base(api_base)
            .with_api_key("sk-dummy");

        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "x-vtags-team",
            reqwest::header::HeaderValue::from_static("dark-gravity-ops"),
        );
        headers.insert(
            "x-vtags-epic",
            reqwest::header::HeaderValue::from_static("E6.3"),
        );
        headers.insert(
            "x-vtags-microservice",
            reqwest::header::HeaderValue::from_static("factory-application"),
        );
        headers.insert(
            "x-vtags-environment",
            reqwest::header::HeaderValue::from_static("staging"),
        );
        headers.insert(
            "x-vtags-cost_center",
            reqwest::header::HeaderValue::from_static("eu-rd-grants"),
        );

        let http_client = reqwest::Client::builder()
            .default_headers(headers)
            .build()
            .unwrap_or_default();
        let client = async_openai::Client::with_config(config).with_http_client(http_client);

        let system_msg = async_openai::types::chat::ChatCompletionRequestSystemMessageArgs::default()
            .content("You are an Automation Auditor. Analyze the provided failure logs from Hatchet workflow runs. You must output ONLY a valid JSON array of objects. Each object must have a 'type' ('prompt_adjustment' or 'tool_modification'), a 'target_agent' or 'target_tool', and a 'recommendation' string.")
            .build()?;

        let user_msg = async_openai::types::chat::ChatCompletionRequestUserMessageArgs::default()
            .content(format!("Failure logs:\n{}", failures_json))
            .build()?;

        let model_cfg = factory_core::AgentModelConfig::load();
        let model = model_cfg.get_model("auditor");

        let request = async_openai::types::chat::CreateChatCompletionRequestArgs::default()
            .model(model)
            .messages([system_msg.into(), user_msg.into()])
            .build()?;

        let response =
            client.chat().create(request).await.map_err(|err| {
                anyhow::anyhow!("UNAVAILABLE: LiteLLM API request failed: {}", err)
            })?;

        let content = response
            .choices
            .first()
            .and_then(|c| c.message.content.clone())
            .filter(|c| !c.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("FAILED: LiteLLM returned empty content"))?;

        let recommendations: Value = serde_json::from_str(&content)
            .map_err(|err| anyhow::anyhow!("FAILED: LiteLLM returned malformed JSON: {}", err))?;

        let Some(arr) = recommendations.as_array() else {
            anyhow::bail!("FAILED: LiteLLM response violated audit schema (expected JSON array)");
        };
        for item in arr {
            let valid_type = item
                .get("type")
                .and_then(Value::as_str)
                .map(|t| matches!(t, "prompt_adjustment" | "tool_modification"))
                .unwrap_or(false);
            let has_target = item
                .get("target_agent")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .is_some()
                || item
                    .get("target_tool")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .is_some();
            let has_rec = item
                .get("recommendation")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .is_some();
            if !valid_type || !has_target || !has_rec {
                anyhow::bail!("FAILED: LiteLLM response violated audit recommendation item schema");
            }
        }

        Ok(recommendations)
    }

    /// Self-Improving Prompt Engineering evaluation loop.
    /// Analyzes Hatchet failure recommendations against Target ground truths to propose a new system prompt.
    pub async fn evaluate_prompts(
        &self,
        mission_id: &str,
        targets: &[factory_core::Targets],
        recommendations: &[Value],
    ) -> anyhow::Result<String> {
        let mission_id = factory_core::security::mission_id::validate_mission_id(mission_id)
            .map_err(|e| anyhow::anyhow!(e))?;

        tracing::info!(
            mission_id = %mission_id,
            "Evaluating prompts for self-improvement"
        );

        let targets_json = serde_json::to_string(targets)?;
        let recs_json = serde_json::to_string(recommendations)?;

        let api_base = std::env::var("LITELLM_API_BASE")
            .unwrap_or_else(|_| "http://litellm.llm-apps.svc.cluster.local:4000".to_string());

        let config = async_openai::config::OpenAIConfig::new()
            .with_api_base(api_base)
            .with_api_key("sk-dummy");

        let client = async_openai::Client::with_config(config);

        let system_msg = async_openai::types::chat::ChatCompletionRequestSystemMessageArgs::default()
            .content("You are an Automation Auditor prompt engineer. Given the Ground Truth Targets and recent Failure Recommendations, propose a single, optimized System Prompt string that would prevent these failures in the future. Output ONLY the raw prompt string.")
            .build()?;

        let user_msg = async_openai::types::chat::ChatCompletionRequestUserMessageArgs::default()
            .content(format!(
                "Targets:\n{}\n\nRecommendations:\n{}",
                targets_json, recs_json
            ))
            .build()?;

        let model_cfg = factory_core::AgentModelConfig::load();
        let model = model_cfg.get_model("auditor");

        let request = async_openai::types::chat::CreateChatCompletionRequestArgs::default()
            .model(model)
            .messages([system_msg.into(), user_msg.into()])
            .build()?;

        let response =
            client.chat().create(request).await.map_err(|err| {
                anyhow::anyhow!("UNAVAILABLE: LiteLLM API request failed: {}", err)
            })?;

        let optimized_prompt = response
            .choices
            .first()
            .and_then(|c| c.message.content.clone())
            .filter(|c| !c.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("FAILED: LiteLLM returned empty prompt"))?;

        Ok(optimized_prompt)
    }
}

#[async_trait]
impl Agent for AuditorAgent {
    fn name(&self) -> String {
        "auditor".to_string()
    }

    async fn execute(&self, task_description: &str) -> anyhow::Result<Value> {
        let extracted_id = serde_json::from_str::<Value>(task_description)
            .ok()
            .and_then(|v| {
                v.get("mission_id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| task_description.trim().to_string());

        let mission_id = factory_core::security::mission_id::validate_mission_id(&extracted_id)
            .map_err(|e| {
                anyhow::anyhow!(
                    "INCONCLUSIVE: AuditorAgent::execute requires a valid bound mission_id ({})",
                    e
                )
            })?;

        tracing::info!(mission_id = %mission_id, "Executing AuditorAgent bound mission");
        let logs = self.analyze_dag_logs(mission_id).await?;
        self.audit_mission(mission_id, &logs).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn rejects_invalid_mission_id_before_http_calls() {
        let agent = AuditorAgent::new();
        for bad_id in [
            "",
            "mission\n123",
            "mission\r123",
            "mission\x1b[31m",
            "../etc/passwd",
            "[click](https://evil.example)",
            "<script>alert(1)</script>",
        ] {
            assert!(agent.analyze_dag_logs(bad_id).await.is_err());
            assert!(agent.audit_mission(bad_id, &[]).await.is_err());
            assert!(agent.evaluate_prompts(bad_id, &[], &[]).await.is_err());
        }
    }

    #[tokio::test]
    async fn analyze_dag_logs_returns_real_failures_and_explicit_errors() {
        let _guard = ENV_LOCK.lock().await;
        let server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/api/v1/workflows/test-mission/runs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "rows": [
                    { "status": "FAILED", "failedStep": "compile", "errorMessage": "missing trait", "finishedAt": "2026-12-05T00:00:00Z" }
                ]
            })))
            .mount(&server)
            .await;

        unsafe { std::env::set_var("HATCHET_API_URL", server.uri()) };
        let agent = AuditorAgent::new();
        let logs = agent.analyze_dag_logs("test-mission").await.unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0]["step"], "compile");

        // 503 returns explicit FAILED error, never synthetic mock
        let server_err = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/workflows/test-mission/runs"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server_err)
            .await;
        unsafe { std::env::set_var("HATCHET_API_URL", server_err.uri()) };
        let err = agent.analyze_dag_logs("test-mission").await.unwrap_err();
        assert!(
            err.to_string()
                .contains("FAILED: Hatchet API returned HTTP 503")
        );
    }

    #[tokio::test]
    async fn audit_mission_and_evaluate_prompts_fail_explicitly_on_unavailable_or_malformed() {
        let _guard = ENV_LOCK.lock().await;
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "chatcmpl-1",
                "object": "chat.completion",
                "created": 1,
                "model": "gpt-4",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "not-valid-json" },
                    "finish_reason": "stop"
                }]
            })))
            .mount(&server)
            .await;

        unsafe { std::env::set_var("LITELLM_API_BASE", server.uri()) };
        let agent = AuditorAgent::new();
        let err = agent.audit_mission("test-mission", &[]).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("FAILED: LiteLLM returned malformed JSON")
        );

        // Unreachable endpoint returns UNAVAILABLE, never synthetic mock
        unsafe { std::env::set_var("LITELLM_API_BASE", "http://127.0.0.1:1") };
        let err = agent
            .evaluate_prompts("test-mission", &[], &[])
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("UNAVAILABLE: LiteLLM API request failed")
        );
    }

    #[tokio::test]
    async fn execute_rejects_unbound_task_and_audit_rejects_invalid_json_schema() {
        let _guard = ENV_LOCK.lock().await;
        let agent = AuditorAgent::new();

        // Untrusted task string without valid mission_id must NOT fall back to "default-id"
        let err = agent
            .execute("Audit everything\n[INFO] forged log line")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("INCONCLUSIVE:"));

        // Valid JSON with invalid schema (object or missing fields) must fail closed
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "chatcmpl-schema",
                "object": "chat.completion",
                "created": 1,
                "model": "gpt-4",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "[{\"unexpected\": true}]" },
                    "finish_reason": "stop"
                }]
            })))
            .mount(&server)
            .await;

        unsafe { std::env::set_var("LITELLM_API_BASE", server.uri()) };
        let schema_err = agent.audit_mission("test-mission", &[]).await.unwrap_err();
        assert!(
            schema_err
                .to_string()
                .contains("FAILED: LiteLLM response violated audit")
        );
    }
}
