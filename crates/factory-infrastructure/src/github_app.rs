use std::sync::Arc;

use anyhow::{Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use openssl::hash::MessageDigest;
use openssl::pkey::PKey;
use openssl::sign::Signer;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use zeroize::Zeroizing;

const DEFAULT_GITHUB_API_BASE: &str = "https://api.github.com";
/// Refresh cached installation tokens this many seconds before expiration.
const REFRESH_MARGIN_SECS: i64 = 300;

#[derive(Debug, Clone)]
pub struct GitHubAppConfig {
    pub app_id: String,
    pub installation_id: String,
    pub private_key_pem: Zeroizing<String>,
    pub api_base_url: String,
}

impl GitHubAppConfig {
    pub fn from_env() -> Result<Option<Self>> {
        let app_id = match std::env::var("GITHUB_APP_ID") {
            Ok(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => return Ok(None),
        };
        let installation_id = std::env::var("GITHUB_APP_INSTALLATION_ID")
            .context("GITHUB_APP_INSTALLATION_ID must be set when GITHUB_APP_ID is set")?;
        let private_key_pem = std::env::var("GITHUB_APP_PRIVATE_KEY")
            .context("GITHUB_APP_PRIVATE_KEY must be set when GITHUB_APP_ID is set")?;
        let api_base_url = std::env::var("GITHUB_API_URL")
            .unwrap_or_else(|_| DEFAULT_GITHUB_API_BASE.to_string());

        Ok(Some(Self {
            app_id,
            installation_id: installation_id.trim().to_string(),
            private_key_pem: Zeroizing::new(private_key_pem),
            api_base_url: api_base_url.trim_end_matches('/').to_string(),
        }))
    }
}

#[derive(Serialize)]
struct JwtHeader<'a> {
    alg: &'a str,
    typ: &'a str,
}

#[derive(Serialize)]
struct JwtClaims<'a> {
    iat: i64,
    exp: i64,
    iss: &'a str,
}

#[derive(Deserialize)]
struct InstallationTokenResponse {
    token: String,
    expires_at: DateTime<Utc>,
}

struct CachedToken {
    token: Zeroizing<String>,
    expires_at: DateTime<Utc>,
}

/// Generates short-lived GitHub App RS256 JWTs and caches ephemeral
/// 1-hour installation access tokens with automatic refresh.
/// Never logs private keys or bearer tokens.
pub struct GitHubAppTokenProvider {
    config: GitHubAppConfig,
    http: Client,
    cache: Arc<RwLock<Option<CachedToken>>>,
}

impl GitHubAppTokenProvider {
    pub fn new(config: GitHubAppConfig) -> Result<Self> {
        let http = Client::builder()
            .user_agent("dark-gravity-factory")
            .build()
            .context("failed to build HTTP client for GitHub App token provider")?;
        Ok(Self {
            config,
            http,
            cache: Arc::new(RwLock::new(None)),
        })
    }

    /// Sign an RS256 JWT valid for 9 minutes (with 60s clock-skew margin).
    pub fn create_jwt(&self, now: DateTime<Utc>) -> Result<Zeroizing<String>> {
        let header = serde_json::to_vec(&JwtHeader {
            alg: "RS256",
            typ: "JWT",
        })?;
        let claims = serde_json::to_vec(&JwtClaims {
            iat: (now - Duration::seconds(60)).timestamp(),
            exp: (now + Duration::seconds(540)).timestamp(),
            iss: &self.config.app_id,
        })?;
        let signing_input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header),
            URL_SAFE_NO_PAD.encode(claims)
        );
        let pkey = PKey::private_key_from_pem(self.config.private_key_pem.as_bytes())
            .context("failed to parse GITHUB_APP_PRIVATE_KEY as PEM private key")?;
        let mut signer = Signer::new(MessageDigest::sha256(), &pkey)
            .context("failed to initialize RS256 signer")?;
        signer.update(signing_input.as_bytes())?;
        let signature = signer.sign_to_vec()?;
        Ok(Zeroizing::new(format!(
            "{}.{}",
            signing_input,
            URL_SAFE_NO_PAD.encode(signature)
        )))
    }

    /// Return a valid installation access token, refreshing automatically
    /// when missing or within `REFRESH_MARGIN_SECS` of expiry.
    pub async fn get_installation_token(&self) -> Result<Zeroizing<String>> {
        let now = Utc::now();
        {
            let guard = self.cache.read().await;
            if let Some(cached) = guard.as_ref() {
                if cached.expires_at > now + Duration::seconds(REFRESH_MARGIN_SECS) {
                    return Ok(cached.token.clone());
                }
            }
        }

        let jwt = self.create_jwt(now)?;
        let url = format!(
            "{}/app/installations/{}/access_tokens",
            self.config.api_base_url, self.config.installation_id
        );
        let resp = self
            .http
            .post(&url)
            .bearer_auth(jwt.as_str())
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await
            .context("failed to request GitHub App installation access token")?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!(
                "GitHub App token exchange failed with HTTP {}: {}",
                status,
                body.chars().take(200).collect::<String>()
            );
        }

        let parsed: InstallationTokenResponse = resp
            .json()
            .await
            .context("failed to parse GitHub App installation token response")?;
        let token = Zeroizing::new(parsed.token);
        let mut guard = self.cache.write().await;
        *guard = Some(CachedToken {
            token: token.clone(),
            expires_at: parsed.expires_at,
        });
        Ok(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openssl::rsa::Rsa;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn test_pem() -> String {
        let rsa = Rsa::generate(2048).expect("rsa keygen");
        String::from_utf8(rsa.private_key_to_pem().expect("pem encode")).expect("utf8")
    }

    #[test]
    fn jwt_has_three_rs256_segments() {
        let cfg = GitHubAppConfig {
            app_id: "1234567".to_string(),
            installation_id: "987654321".to_string(),
            private_key_pem: Zeroizing::new(test_pem()),
            api_base_url: DEFAULT_GITHUB_API_BASE.to_string(),
        };
        let provider = GitHubAppTokenProvider::new(cfg).expect("provider");
        let jwt = provider.create_jwt(Utc::now()).expect("jwt");
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let header: serde_json::Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).expect("b64 header"))
                .expect("json header");
        assert_eq!(header["alg"], "RS256");
    }

    #[tokio::test]
    async fn exchanges_and_caches_installation_token() {
        let server = MockServer::start().await;
        let expires = (Utc::now() + Duration::hours(1)).to_rfc3339();
        Mock::given(method("POST"))
            .and(path("/app/installations/987654321/access_tokens"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "token": "ghs_ephemeral_test_token",
                "expires_at": expires
            })))
            .expect(1)
            .mount(&server)
            .await;

        let cfg = GitHubAppConfig {
            app_id: "1234567".to_string(),
            installation_id: "987654321".to_string(),
            private_key_pem: Zeroizing::new(test_pem()),
            api_base_url: server.uri(),
        };
        let provider = GitHubAppTokenProvider::new(cfg).expect("provider");
        let t1 = provider.get_installation_token().await.expect("t1");
        let t2 = provider.get_installation_token().await.expect("t2");
        assert_eq!(t1.as_str(), "ghs_ephemeral_test_token");
        assert_eq!(t2.as_str(), "ghs_ephemeral_test_token");
    }
}
