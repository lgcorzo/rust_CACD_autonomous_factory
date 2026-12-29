//! Shared FinOps virtual-tag (`x-vtags-*`) and LiteLLM metadata helpers for mission attribution.

use serde_json::{Value, json};

pub const FACTORY_USER_ALIAS: &str = "dark-gravity-factory";

/// Returns standardized HTTP header `(name, value)` pairs for LiteLLM proxy FinOps attribution.
pub fn finops_vtag_headers(
    mission_id: &str,
    agent_role: &str,
    repo: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers = vec![
        ("x-vtags-team".to_string(), "dark-gravity-ops".to_string()),
        ("x-vtags-epic".to_string(), "E6.3".to_string()),
        (
            "x-vtags-microservice".to_string(),
            "factory-application".to_string(),
        ),
        (
            "x-vtag-mission-id".to_string(),
            mission_id.trim().to_string(),
        ),
        (
            "x-vtag-agent-role".to_string(),
            agent_role.trim().to_string(),
        ),
    ];
    if let Some(r) = repo.map(str::trim).filter(|s| !s.is_empty()) {
        headers.push(("x-vtag-repo".to_string(), r.to_string()));
    }
    headers
}

/// Inserts `"user"` and `"metadata"` tags into an OpenAI/LiteLLM chat-completions JSON body.
pub fn attach_finops_metadata(
    body: &mut Value,
    mission_id: &str,
    agent_role: &str,
    repo: Option<&str>,
) {
    let mut tags = vec![
        FACTORY_USER_ALIAS.to_string(),
        format!("role:{}", agent_role.trim()),
        format!("mission:{}", mission_id.trim()),
    ];
    if let Some(r) = repo.map(str::trim).filter(|s| !s.is_empty()) {
        tags.push(format!("repo:{r}"));
    }
    if let Some(obj) = body.as_object_mut() {
        obj.insert("user".to_string(), json!(FACTORY_USER_ALIAS));
        obj.insert(
            "metadata".to_string(),
            json!({
                "tags": tags,
                "mission_id": mission_id.trim(),
                "agent_role": agent_role.trim(),
                "repo": repo.map(str::trim).filter(|s| !s.is_empty()),
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_finops_headers_and_metadata_attachment() {
        let headers = finops_vtag_headers("m-123", "zeroclaw", Some("lgcorzo/demo"));
        assert!(
            headers
                .iter()
                .any(|(k, v)| k == "x-vtag-mission-id" && v == "m-123")
        );
        assert!(
            headers
                .iter()
                .any(|(k, v)| k == "x-vtag-agent-role" && v == "zeroclaw")
        );
        assert!(
            headers
                .iter()
                .any(|(k, v)| k == "x-vtag-repo" && v == "lgcorzo/demo")
        );

        let mut body = json!({ "model": "test", "messages": [] });
        attach_finops_metadata(&mut body, "m-123", "zeroclaw", Some("lgcorzo/demo"));
        assert_eq!(body["user"], "dark-gravity-factory");
        assert_eq!(body["metadata"]["mission_id"], "m-123");
        assert_eq!(body["metadata"]["agent_role"], "zeroclaw");
        assert_eq!(
            body["metadata"]["tags"],
            json!([
                "dark-gravity-factory",
                "role:zeroclaw",
                "mission:m-123",
                "repo:lgcorzo/demo"
            ])
        );
    }
}
