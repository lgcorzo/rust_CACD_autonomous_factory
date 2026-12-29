use crate::protocol::{CallToolResult, McpContent};
use crate::tools::Tool;
use async_openai::Client;
use async_openai::config::OpenAIConfig;
use async_openai::types::chat::{
    ChatCompletionRequestSystemMessageArgs, ChatCompletionRequestUserMessageArgs,
    CreateChatCompletionRequestArgs, ResponseFormat,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::env;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityAnalysisState {
    APPROVED,
    REJECTED,
    INCONCLUSIVE,
    UNAVAILABLE,
    ERROR,
}

impl SecurityAnalysisState {
    pub fn as_status_str(&self) -> &'static str {
        match self {
            Self::APPROVED => "approved",
            Self::REJECTED => "rejected",
            Self::INCONCLUSIVE => "inconclusive",
            Self::UNAVAILABLE => "unavailable",
            Self::ERROR => "error",
        }
    }
}

pub struct SecurityReviewTool {
    client: Client<OpenAIConfig>,
    model: String,
    request_timeout: Duration,
}

impl SecurityReviewTool {
    pub fn new() -> Self {
        let model_cfg = factory_core::AgentModelConfig::load();
        Self::with_model(model_cfg.get_model("security_review").to_string())
    }

    pub fn with_model(model: String) -> Self {
        let api_base = env::var("LITELLM_API_BASE")
            .unwrap_or_else(|_| "http://litellm.llm-apps.svc.cluster.local:4000".to_string());
        let api_key = env::var("LITELLM_API_KEY").unwrap_or_else(|_| "sk-dummy".to_string());
        let timeout_secs = env::var("SAST_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(60);
        Self::with_endpoint_and_timeout(api_base, api_key, model, Duration::from_secs(timeout_secs))
    }

    pub fn with_endpoint_and_timeout(
        api_base: String,
        api_key: String,
        model: String,
        request_timeout: Duration,
    ) -> Self {
        let config = OpenAIConfig::new()
            .with_api_base(api_base)
            .with_api_key(api_key);
        let mut headers = reqwest::header::HeaderMap::new();
        for (k, v) in factory_core::finops::finops_vtag_headers("sast", "security_review", None) {
            if let (Ok(hn), Ok(hv)) = (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(&v),
            ) {
                headers.insert(hn, hv);
            }
        }
        let http_client = reqwest::Client::builder()
            .timeout(request_timeout)
            .default_headers(headers)
            .build()
            .unwrap_or_default();

        Self {
            client: Client::with_config(config).with_http_client(http_client),
            model,
            request_timeout,
        }
    }

    pub fn heuristic_scan(diff: &str) -> (f64, Vec<String>) {
        let mut findings = Vec::new();
        let mut penalty = 0.0;

        let diff_lower = diff.to_lowercase();
        if diff_lower.contains("eval(")
            || diff_lower.contains("exec(")
            || diff_lower.contains("system(")
        {
            findings.push("Potential Code Execution (eval/exec/system detected)".to_string());
            penalty += 4.0;
        }
        if diff_lower.contains("password =")
            || diff_lower.contains("password=")
            || diff_lower.contains("secret =")
            || diff_lower.contains("secret=")
            || diff_lower.contains("api_key =")
            || diff_lower.contains("api_key=")
        {
            findings.push("Potential hardcoded secret or API key detected".to_string());
            penalty += 3.0;
        }
        if diff_lower.contains("drop table") || diff_lower.contains("rm -rf /") {
            findings.push("Dangerous command or destructive SQL detected".to_string());
            penalty += 5.0;
        }

        let score = f64::max(10.0 - penalty, 0.0);
        (score, findings)
    }

    fn strip_json_code_fence(raw: &str) -> &str {
        let trimmed = raw.trim();
        let Some(rest) = trimmed.strip_prefix("```") else {
            return trimmed;
        };
        let without_lang = if let Some(after_tag) = rest.strip_prefix("json") {
            after_tag
        } else if let Some(after_tag) = rest.strip_prefix("JSON") {
            after_tag
        } else {
            rest
        };
        without_lang
            .trim_start()
            .strip_suffix("```")
            .map(str::trim)
            .unwrap_or(trimmed)
    }

    fn build_response(
        state: SecurityAnalysisState,
        score: Option<f64>,
        heuristic_score: f64,
        evaluation_mode: &'static str,
        findings: Vec<String>,
    ) -> CallToolResult {
        let is_approved = state == SecurityAnalysisState::APPROVED;
        let payload = json!({
            "state": state,
            "status": state.as_status_str(),
            "approved": is_approved,
            "score": score,
            "heuristic_score": heuristic_score,
            "threshold": 8.0,
            "evaluation_mode": evaluation_mode,
            "findings": findings,
        });
        CallToolResult {
            content: vec![McpContent::Text {
                text: payload.to_string(),
            }],
            is_error: !is_approved,
        }
    }
}

impl Default for SecurityReviewTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for SecurityReviewTool {
    fn name(&self) -> String {
        "security_review".to_string()
    }

    fn description(&self) -> String {
        "Analyzes code diffs for security vulnerabilities using mandatory LLM SAST plus deterministic heuristics (fail-closed; heuristic_only never approves).".to_string()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "diff": { "type": "string" },
                "artifacts": { "type": "string" },
                "mission_id": { "type": "string" }
            }
        })
    }

    async fn call(&self, params: Value) -> anyhow::Result<CallToolResult> {
        if let Some(mid) = params.get("mission_id").and_then(Value::as_str) {
            if let Err(err) = factory_core::security::mission_id::validate_mission_id(mid) {
                return Ok(Self::build_response(
                    SecurityAnalysisState::ERROR,
                    None,
                    0.0,
                    "input_validation",
                    vec![err],
                ));
            }
        }

        let Some(diff) = params
            .get("diff")
            .and_then(Value::as_str)
            .or_else(|| params.get("artifacts").and_then(Value::as_str))
        else {
            return Ok(Self::build_response(
                SecurityAnalysisState::ERROR,
                None,
                0.0,
                "input_validation",
                vec!["Missing required string parameter 'diff' or 'artifacts'".to_string()],
            ));
        };

        let (h_score, mut findings) = Self::heuristic_scan(diff);

        // Fast deterministic rejection when static heuristic rules already drop below 8.0
        if h_score < 8.0 {
            return Ok(Self::build_response(
                SecurityAnalysisState::REJECTED,
                Some(h_score),
                h_score,
                "heuristic_only",
                findings,
            ));
        }

        let system_prompt = "You are a SAST Security Judge (Aethelgard). Analyze the code diff or task instruction for security vulnerabilities (injection, hardcoded secrets, unsafe code, memory leaks). Return ONLY a JSON object with keys: score (float 0.0-10.0), status ('approved' if score >= 8.0 else 'rejected'), and findings (array of strings).";

        let request = match CreateChatCompletionRequestArgs::default()
            .model(&self.model)
            .messages([
                ChatCompletionRequestSystemMessageArgs::default()
                    .content(system_prompt)
                    .build()
                    .map_err(|_| anyhow::anyhow!("Failed to construct SAST system prompt"))?
                    .into(),
                ChatCompletionRequestUserMessageArgs::default()
                    .content(diff)
                    .build()
                    .map_err(|_| anyhow::anyhow!("Failed to construct SAST user payload"))?
                    .into(),
            ])
            .response_format(ResponseFormat::JsonObject)
            .build()
        {
            Ok(req) => req,
            Err(_) => {
                findings.push("SAST request construction error".to_string());
                return Ok(Self::build_response(
                    SecurityAnalysisState::ERROR,
                    None,
                    h_score,
                    "heuristic_only",
                    findings,
                ));
            }
        };

        // Mandatory LiteLLM SAST check — heuristic_only NEVER produces APPROVED (F001)
        let response = match tokio::time::timeout(
            self.request_timeout,
            self.client.chat().create(request),
        )
        .await
        {
            Err(_) => {
                findings.push(
                    "LiteLLM SAST provider timed out; heuristic_only cannot approve".to_string(),
                );
                return Ok(Self::build_response(
                    SecurityAnalysisState::UNAVAILABLE,
                    None,
                    h_score,
                    "heuristic_only",
                    findings,
                ));
            }
            Ok(Err(_)) => {
                findings.push(
                    "LiteLLM SAST provider unavailable or returned HTTP error; heuristic_only cannot approve"
                        .to_string(),
                );
                return Ok(Self::build_response(
                    SecurityAnalysisState::UNAVAILABLE,
                    None,
                    h_score,
                    "heuristic_only",
                    findings,
                ));
            }
            Ok(Ok(resp)) => resp,
        };

        let Some(raw_text) = response
            .choices
            .first()
            .and_then(|c| c.message.content.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            findings.push("LiteLLM SAST returned empty response content".to_string());
            return Ok(Self::build_response(
                SecurityAnalysisState::INCONCLUSIVE,
                None,
                h_score,
                "heuristic_only",
                findings,
            ));
        };

        let json_text = Self::strip_json_code_fence(raw_text);
        let parsed: Value = match serde_json::from_str(json_text) {
            Ok(val) => val,
            Err(_) => {
                findings.push("LiteLLM SAST returned malformed JSON".to_string());
                return Ok(Self::build_response(
                    SecurityAnalysisState::ERROR,
                    None,
                    h_score,
                    "heuristic_only",
                    findings,
                ));
            }
        };

        let Some(llm_score) = parsed
            .get("score")
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite() && (0.0..=10.0).contains(s))
        else {
            findings.push(
                "LiteLLM SAST response missing valid numeric 'score' (0.0..=10.0)".to_string(),
            );
            return Ok(Self::build_response(
                SecurityAnalysisState::INCONCLUSIVE,
                None,
                h_score,
                "heuristic_only",
                findings,
            ));
        };

        let Some(llm_status) = parsed.get("status").and_then(Value::as_str) else {
            findings.push("LiteLLM SAST response missing required string 'status'".to_string());
            return Ok(Self::build_response(
                SecurityAnalysisState::INCONCLUSIVE,
                None,
                h_score,
                "heuristic_only",
                findings,
            ));
        };

        let Some(llm_findings) = parsed.get("findings").and_then(Value::as_array) else {
            findings.push("LiteLLM SAST response missing required array 'findings'".to_string());
            return Ok(Self::build_response(
                SecurityAnalysisState::INCONCLUSIVE,
                None,
                h_score,
                "heuristic_only",
                findings,
            ));
        };

        for item in llm_findings {
            let Some(st) = item.as_str() else {
                findings.push("LiteLLM SAST 'findings' contains non-string element".to_string());
                return Ok(Self::build_response(
                    SecurityAnalysisState::INCONCLUSIVE,
                    None,
                    h_score,
                    "heuristic_only",
                    findings,
                ));
            };
            if !findings.contains(&st.to_string()) {
                findings.push(st.to_string());
            }
        }

        // Validate decision vocabulary and score/decision consistency
        match llm_status {
            "approved" if llm_score >= 8.0 => {
                let final_score = f64::min(h_score, llm_score);
                Ok(Self::build_response(
                    SecurityAnalysisState::APPROVED,
                    Some(final_score),
                    h_score,
                    "llm_plus_heuristic",
                    findings,
                ))
            }
            "rejected" if llm_score < 8.0 => {
                let final_score = f64::min(h_score, llm_score);
                Ok(Self::build_response(
                    SecurityAnalysisState::REJECTED,
                    Some(final_score),
                    h_score,
                    "llm_plus_heuristic",
                    findings,
                ))
            }
            "rejected" => {
                let final_score = f64::min(h_score, llm_score);
                Ok(Self::build_response(
                    SecurityAnalysisState::REJECTED,
                    Some(final_score),
                    h_score,
                    "llm_plus_heuristic",
                    findings,
                ))
            }
            "approved" => {
                findings.push(
                    "Contradictory LiteLLM SAST decision: status='approved' with score < 8.0"
                        .to_string(),
                );
                Ok(Self::build_response(
                    SecurityAnalysisState::INCONCLUSIVE,
                    None,
                    h_score,
                    "llm_plus_heuristic",
                    findings,
                ))
            }
            _ => {
                findings.push("Unknown LiteLLM SAST decision value in 'status'".to_string());
                Ok(Self::build_response(
                    SecurityAnalysisState::INCONCLUSIVE,
                    None,
                    h_score,
                    "llm_plus_heuristic",
                    findings,
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn parse_res(res: &CallToolResult) -> Value {
        match &res.content[0] {
            McpContent::Text { text } => serde_json::from_str(text).unwrap(),
            _ => panic!("Expected text content"),
        }
    }

    fn chat_envelope(content: &str) -> Value {
        json!({
            "id": "chatcmpl-f001",
            "object": "chat.completion",
            "created": 1,
            "model": "sast-judge",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": content },
                "finish_reason": "stop"
            }]
        })
    }

    #[tokio::test]
    async fn f001_heuristic_above_threshold_when_provider_unavailable_never_approves() {
        // Connection refused (port 1) while heuristic score is 10.0 MUST be UNAVAILABLE, never APPROVED
        let tool = SecurityReviewTool::with_endpoint_and_timeout(
            "http://127.0.0.1:1".to_string(),
            "sk-test".to_string(),
            "sast-judge".to_string(),
            Duration::from_millis(200),
        );
        let result = tool
            .call(json!({ "diff": "fn safe_function() { let x = 1 + 1; }" }))
            .await
            .unwrap();
        assert!(result.is_error);
        let val = parse_res(&result);
        assert_eq!(val["state"], "UNAVAILABLE");
        assert_eq!(val["status"], "unavailable");
        assert_eq!(val["approved"], false);
        assert_eq!(val["evaluation_mode"], "heuristic_only");
        assert_eq!(val["heuristic_score"], 10.0);
    }

    #[tokio::test]
    async fn f001_provider_timeout_and_http_500_fail_closed_unavailable() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(250)))
            .mount(&server)
            .await;

        let timeout_tool = SecurityReviewTool::with_endpoint_and_timeout(
            server.uri(),
            "sk-test".to_string(),
            "sast-judge".to_string(),
            Duration::from_millis(40),
        );
        let res_timeout = timeout_tool
            .call(json!({ "diff": "pub fn add(a: i32, b: i32) -> i32 { a + b }" }))
            .await
            .unwrap();
        assert!(res_timeout.is_error);
        assert_eq!(parse_res(&res_timeout)["state"], "UNAVAILABLE");

        let server_500 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server_500)
            .await;
        let err500_tool = SecurityReviewTool::with_endpoint_and_timeout(
            server_500.uri(),
            "sk-test".to_string(),
            "sast-judge".to_string(),
            Duration::from_secs(2),
        );
        let res_500 = err500_tool
            .call(json!({ "diff": "pub fn add(a: i32, b: i32) -> i32 { a + b }" }))
            .await
            .unwrap();
        assert!(res_500.is_error);
        assert_eq!(parse_res(&res_500)["state"], "UNAVAILABLE");
    }

    #[tokio::test]
    async fn f001_empty_malformed_missing_fields_and_unknown_decisions_fail_closed() {
        let cases = [
            ("", "INCONCLUSIVE"),
            ("{not-json", "ERROR"),
            ("{\"score\": 9.5}", "INCONCLUSIVE"),
            (
                "{\"score\": 9.5, \"status\": \"maybe\", \"findings\": []}",
                "INCONCLUSIVE",
            ),
            (
                "{\"score\": 3.0, \"status\": \"approved\", \"findings\": []}",
                "INCONCLUSIVE",
            ),
        ];

        for (body, expected_state) in cases {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/chat/completions"))
                .respond_with(ResponseTemplate::new(200).set_body_json(chat_envelope(body)))
                .mount(&server)
                .await;

            let tool = SecurityReviewTool::with_endpoint_and_timeout(
                server.uri(),
                "sk-test".to_string(),
                "sast-judge".to_string(),
                Duration::from_secs(2),
            );
            let res = tool
                .call(json!({ "diff": "pub fn clean() {}" }))
                .await
                .unwrap();
            assert!(res.is_error, "expected is_error for payload {body}");
            let val = parse_res(&res);
            assert_eq!(val["state"], expected_state, "payload {body}");
            assert_eq!(val["approved"], false);
        }
    }

    #[tokio::test]
    async fn f001_valid_provider_approval_rejection_and_heuristic_evasion() {
        // 1. Valid provider rejection on adversarial input that evades static substring heuristics
        let evasion_diff = "std::process::Command::new(\"sh\").arg(\"-c\").arg(untrusted);";
        let (h_score, _) = SecurityReviewTool::heuristic_scan(evasion_diff);
        assert_eq!(
            h_score, 10.0,
            "Input specifically evades substring heuristic"
        );

        let reject_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(chat_envelope(
                "{\"score\": 1.5, \"status\": \"rejected\", \"findings\": [\"Arbitrary shell command execution\"]}",
            )))
            .mount(&reject_server)
            .await;

        let reject_tool = SecurityReviewTool::with_endpoint_and_timeout(
            reject_server.uri(),
            "sk-test".to_string(),
            "sast-judge".to_string(),
            Duration::from_secs(2),
        );
        let rej_res = reject_tool
            .call(json!({ "diff": evasion_diff }))
            .await
            .unwrap();
        assert!(rej_res.is_error);
        let rej_val = parse_res(&rej_res);
        assert_eq!(rej_val["state"], "REJECTED");
        assert_eq!(rej_val["evaluation_mode"], "llm_plus_heuristic");

        // 2. Valid provider approval when both heuristic and LLM approve
        let approve_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(chat_envelope(
                "{\"score\": 9.5, \"status\": \"approved\", \"findings\": []}",
            )))
            .mount(&approve_server)
            .await;

        let approve_tool = SecurityReviewTool::with_endpoint_and_timeout(
            approve_server.uri(),
            "sk-test".to_string(),
            "sast-judge".to_string(),
            Duration::from_secs(2),
        );
        let ok_res = approve_tool
            .call(json!({ "diff": "pub fn add(x: u32, y: u32) -> u32 { x.saturating_add(y) }" }))
            .await
            .unwrap();
        assert!(!ok_res.is_error);
        let ok_val = parse_res(&ok_res);
        assert_eq!(ok_val["state"], "APPROVED");
        assert_eq!(ok_val["status"], "approved");
        assert_eq!(ok_val["approved"], true);
        assert_eq!(ok_val["evaluation_mode"], "llm_plus_heuristic");
    }

    #[tokio::test]
    async fn test_security_review_heuristic_fail_and_missing_diff() {
        let tool = SecurityReviewTool::with_endpoint_and_timeout(
            "http://127.0.0.1:1".to_string(),
            "sk-test".to_string(),
            "sast-judge".to_string(),
            Duration::from_millis(100),
        );

        let missing = tool
            .call(json!({ "mission_id": "mission-1" }))
            .await
            .unwrap();
        assert!(missing.is_error);
        assert_eq!(parse_res(&missing)["state"], "ERROR");

        let fail = tool
            .call(json!({
                "mission_id": "mission-1",
                "artifacts": "let password = \"123456\"; eval(\"dangerous_input\");"
            }))
            .await
            .unwrap();
        assert!(fail.is_error);
        let val = parse_res(&fail);
        assert_eq!(val["state"], "REJECTED");
        assert!(val["score"].as_f64().unwrap() < 8.0);
    }

    #[tokio::test]
    async fn test_security_review_accepts_markdown_fenced_json() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(chat_envelope(
                "```json\n{\n  \"score\": 10.0,\n  \"status\": \"approved\",\n  \"findings\": []\n}\n```\n",
            )))
            .mount(&server)
            .await;

        let tool = SecurityReviewTool::with_endpoint_and_timeout(
            server.uri(),
            "sk-test".to_string(),
            "gemini-3.8-flash-low".to_string(),
            Duration::from_secs(2),
        );
        let res = tool
            .call(json!({ "diff": "Add unit tests for handlers" }))
            .await
            .unwrap();
        assert!(!res.is_error);
        let val = parse_res(&res);
        assert_eq!(val["state"], "APPROVED");
        assert_eq!(val["approved"], true);
        assert_eq!(val["evaluation_mode"], "llm_plus_heuristic");
    }

    #[test]
    fn test_strip_json_code_fence() {
        assert_eq!(
            SecurityReviewTool::strip_json_code_fence("{\"score\": 9.0}"),
            "{\"score\": 9.0}"
        );
        assert_eq!(
            SecurityReviewTool::strip_json_code_fence("```json\n{\"score\": 10.0}\n```"),
            "{\"score\": 10.0}"
        );
        assert_eq!(
            SecurityReviewTool::strip_json_code_fence("```\n{\"score\": 8.5}\n```"),
            "{\"score\": 8.5}"
        );
    }
}
