use crate::S3Storage;
use async_trait::async_trait;
use aws_sdk_s3::config::{Credentials, Region};
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::Client;
use std::path::Path;

pub struct AwsS3Storage {
    client: Client,
}

/// Parses `KEY=VALUE` lines from a MinIO `config.env` file (ignoring comments and quotes).
fn parse_minio_env_file(path: &Path) -> Option<(String, String)> {
    let contents = std::fs::read_to_string(path).ok()?;
    let mut user = None;
    let mut pass = None;
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim();
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
        match k.trim() {
            "MINIO_ROOT_USER" | "AWS_ACCESS_KEY_ID" if !val.is_empty() => user = Some(val),
            "MINIO_ROOT_PASSWORD" | "AWS_SECRET_ACCESS_KEY" if !val.is_empty() => pass = Some(val),
            _ => {}
        }
    }
    match (user, pass) {
        (Some(u), Some(p)) => Some((u, p)),
        _ => None,
    }
}

/// Resolves optional S3 credentials from env vars or `/etc/mlflow-minio/config.env`.
fn resolve_minio_credentials() -> Option<(String, String)> {
    if let (Ok(ak), Ok(sk)) = (
        std::env::var("AWS_ACCESS_KEY_ID"),
        std::env::var("AWS_SECRET_ACCESS_KEY"),
    ) {
        if !ak.trim().is_empty() && !sk.trim().is_empty() {
            return Some((ak, sk));
        }
    }
    let env_file = std::env::var("MINIO_CREDENTIALS_FILE")
        .unwrap_or_else(|_| "/etc/mlflow-minio/config.env".to_string());
    parse_minio_env_file(Path::new(&env_file))
}

impl AwsS3Storage {
    pub async fn new() -> Self {
        Self::from_env().await
    }

    /// Builds an S3 client configured for either AWS S3 or a custom S3-compatible endpoint
    /// (such as MinIO) via `WORKSPACE_S3_ENDPOINT` / `S3_ENDPOINT` / `AWS_ENDPOINT_URL`.
    pub async fn from_env() -> Self {
        let mut loader = aws_config::defaults(aws_config::BehaviorVersion::latest());
        let custom_endpoint = std::env::var("WORKSPACE_S3_ENDPOINT")
            .or_else(|_| std::env::var("S3_ENDPOINT"))
            .or_else(|_| std::env::var("AWS_ENDPOINT_URL"))
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        if let Some(ref endpoint) = custom_endpoint {
            loader = loader.endpoint_url(endpoint);
        }

        let region = std::env::var("AWS_REGION")
            .or_else(|_| std::env::var("AWS_DEFAULT_REGION"))
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "us-east-1".to_string());
        loader = loader.region(Region::new(region));

        if let Some((access_key, secret_key)) = resolve_minio_credentials() {
            let creds = Credentials::new(access_key, secret_key, None, None, "dark-gravity-env");
            loader = loader.credentials_provider(creds);
        }

        let shared_config = loader.load().await;
        let mut s3_builder = aws_sdk_s3::config::Builder::from(&shared_config);
        if custom_endpoint.is_some() {
            s3_builder = s3_builder.force_path_style(true);
        }
        let client = Client::from_conf(s3_builder.build());
        Self { client }
    }
}

#[async_trait]
impl S3Storage for AwsS3Storage {
    async fn put_object(&self, bucket: &str, key: &str, data: Vec<u8>) -> anyhow::Result<()> {
        self.client
            .put_object()
            .bucket(bucket)
            .key(key)
            .body(ByteStream::from(data))
            .send()
            .await?;
        Ok(())
    }

    async fn get_object(&self, bucket: &str, key: &str) -> anyhow::Result<Vec<u8>> {
        let response = self
            .client
            .get_object()
            .bucket(bucket)
            .key(key)
            .send()
            .await?;

        let data = response.body.collect().await?.into_bytes();
        Ok(data.to_vec())
    }

    async fn list_buckets(&self) -> anyhow::Result<Vec<String>> {
        let res = self.client.list_buckets().send().await?;
        let names = res
            .buckets()
            .iter()
            .filter_map(|b| b.name().map(|n| n.to_string()))
            .collect();
        Ok(names)
    }

    async fn list_objects(
        &self,
        bucket: &str,
        prefix: Option<String>,
    ) -> anyhow::Result<Vec<String>> {
        let mut req = self.client.list_objects_v2().bucket(bucket);
        if let Some(p) = prefix {
            req = req.prefix(p);
        }
        let res = req.send().await?;
        let keys = res
            .contents()
            .iter()
            .filter_map(|obj| obj.key().map(|k| k.to_string()))
            .collect();
        Ok(keys)
    }

    async fn presign_get_object(
        &self,
        bucket: &str,
        key: &str,
        expires_secs: u64,
    ) -> anyhow::Result<String> {
        let presign_cfg = aws_sdk_s3::presigning::PresigningConfig::expires_in(
            std::time::Duration::from_secs(expires_secs),
        )?;
        let presigned = self
            .client
            .get_object()
            .bucket(bucket)
            .key(key)
            .presigned(presign_cfg)
            .await?;
        Ok(presigned.uri().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minio_config_env_format() {
        let dir = std::env::temp_dir().join(format!("minio-env-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.env");
        std::fs::write(
            &file,
            "# comment\nexport MINIO_ROOT_USER=\"admin\"\nMINIO_ROOT_PASSWORD='secret'\n",
        )
        .unwrap();
        assert_eq!(
            parse_minio_env_file(&file),
            Some(("admin".to_string(), "secret".to_string()))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
