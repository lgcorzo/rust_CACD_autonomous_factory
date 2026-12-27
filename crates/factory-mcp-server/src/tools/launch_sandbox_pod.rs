use crate::protocol::{CallToolResult, McpContent};
use crate::tools::Tool;
use async_trait::async_trait;
use factory_core::security_policy::{
    ExecutionEnvironment, ExecutionSecurityPolicy, WorkloadTrustLevel,
};
use k8s_openapi::api::batch::v1::Job;
use kube::api::{Api, DeleteParams, ListParams, PostParams};
use kube::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::time::{sleep, Duration};

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxProfile {
    MicroSandbox,
    CompilationSandbox,
    LargeBuildSandbox,
}

impl SandboxProfile {
    pub fn as_label(&self) -> &'static str {
        match self {
            Self::MicroSandbox => "micro-sandbox",
            Self::CompilationSandbox => "compilation-sandbox",
            Self::LargeBuildSandbox => "large-build-sandbox",
        }
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub struct SandboxJobSpec {
    pub code: String,
    pub language: String,
}

pub fn build_sandbox_job_spec(
    job_name: &str,
    cmd: &str,
    require_gvisor: bool,
    namespace: &str,
    language: &str,
) -> anyhow::Result<serde_json::Value> {
    let mut spec = build_sandbox_job_spec_with_profile(
        job_name,
        cmd,
        require_gvisor,
        namespace,
        language,
        SandboxProfile::CompilationSandbox,
    )?;
    if std::env::var("SANDBOX_ACTIVE_DEADLINE_SECS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .is_none()
    {
        spec["spec"]["activeDeadlineSeconds"] = serde_json::json!(60);
    }
    Ok(spec)
}

pub fn build_sandbox_job_spec_with_profile(
    job_name: &str,
    cmd: &str,
    require_gvisor: bool,
    namespace: &str,
    language: &str,
    profile: SandboxProfile,
) -> anyhow::Result<serde_json::Value> {
    let policy = ExecutionSecurityPolicy::from_env();
    if (policy.environment == ExecutionEnvironment::Production
        || policy.trust_level == WorkloadTrustLevel::Untrusted)
        && !require_gvisor
    {
        anyhow::bail!(
            "Untrusted sandbox execution requires gVisor runtime across all environments. Fallback to standard runc/host is forbidden."
        );
    }
    if job_name.trim().is_empty() {
        anyhow::bail!("Sandbox job_name must not be empty");
    }
    if cmd.trim().is_empty() {
        anyhow::bail!("Sandbox command must not be empty");
    }
    if namespace.trim().is_empty() || namespace == "default" {
        anyhow::bail!(
            "Sandbox Job must target an isolated namespace (e.g. 'factory-sandboxes'), got '{}'",
            namespace
        );
    }

    let image = if let Ok(custom_image) = std::env::var("SANDBOX_IMAGE") {
        custom_image
    } else if language == "rust" {
        std::env::var("SANDBOX_RUST_IMAGE")
            .unwrap_or_else(|_| "docker.io/library/rust@sha256:cf9dd0ec73e75f827fe59123fff9dc65af1a1c8363c3c31ee8d7f8ad0b6a5fb2".to_string())
    } else {
        std::env::var("SANDBOX_PYTHON_IMAGE")
            .unwrap_or_else(|_| "docker.io/library/python@sha256:5e2bdb1b0d542d5039cffb8181c65930093949194a65c365dfb1b0fe13a4fa5b".to_string())
    };

    let (
        default_mem_limit,
        default_mem_request,
        default_cpu_limit,
        default_ephemeral_limit,
        default_tmp_limit,
        ttl_secs,
        default_active_deadline_secs,
    ) = match profile {
        SandboxProfile::MicroSandbox => ("30Mi", "16Mi", "250m", "200Mi", "128Mi", 60, 60),
        SandboxProfile::CompilationSandbox => ("512Mi", "64Mi", "500m", "200Mi", "128Mi", 300, 300),
        SandboxProfile::LargeBuildSandbox => ("8Gi", "4Gi", "4000m", "20Gi", "10Gi", 300, 900),
    };

    let (memory_limit, memory_request, cpu_limit, ephemeral_limit, tmp_limit, active_deadline_secs) =
        if profile == SandboxProfile::MicroSandbox {
            // Never let env vars override strict micro-sandbox VAP ceilings (30Mi/250m/60s).
            (
                default_mem_limit.to_string(),
                default_mem_request.to_string(),
                default_cpu_limit.to_string(),
                default_ephemeral_limit.to_string(),
                default_tmp_limit.to_string(),
                default_active_deadline_secs,
            )
        } else {
            let mem_lim = std::env::var("SANDBOX_MEMORY_LIMIT")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| default_mem_limit.to_string());
            let mem_req = std::env::var("SANDBOX_MEMORY_REQUEST")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| default_mem_request.to_string());
            let cpu_lim = std::env::var("SANDBOX_CPU_LIMIT")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| default_cpu_limit.to_string());
            let eph_lim = std::env::var("SANDBOX_EPHEMERAL_STORAGE_LIMIT")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| default_ephemeral_limit.to_string());
            let tmp_lim = std::env::var("SANDBOX_TMP_SIZE_LIMIT")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| default_tmp_limit.to_string());
            let deadline = std::env::var("SANDBOX_ACTIVE_DEADLINE_SECS")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(default_active_deadline_secs);
            (mem_lim, mem_req, cpu_lim, eph_lim, tmp_lim, deadline)
        };

    let network_mode = std::env::var("SANDBOX_NETWORK_MODE")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "offline".to_string());
    if network_mode != "offline" && network_mode != "cache-warmup" {
        anyhow::bail!(
            "Invalid SANDBOX_NETWORK_MODE '{}'; allowed values are 'offline' or 'cache-warmup'",
            network_mode
        );
    }

    let mut template_spec = serde_json::json!({
        "restartPolicy": "Never",
        "automountServiceAccountToken": false,
        "securityContext": {
            "runAsNonRoot": true,
            "runAsUser": 65534,
            "runAsGroup": 65534,
            "seccompProfile": {
                "type": "RuntimeDefault"
            }
        },
        "volumes": [{
            "name": "sandbox-tmp",
            "emptyDir": {
                "sizeLimit": tmp_limit
            }
        }],
        "containers": [{
            "name": "sandbox",
            "image": image,
            "command": ["/bin/sh", "-c"],
            "args": [cmd],
            "securityContext": {
                "allowPrivilegeEscalation": false,
                "readOnlyRootFilesystem": true,
                "capabilities": {
                    "drop": ["ALL"]
                }
            },
            "volumeMounts": [{
                "name": "sandbox-tmp",
                "mountPath": "/tmp"
            }],
            "resources": {
                "requests": {
                    "memory": memory_request,
                    "cpu": "50m",
                    "ephemeral-storage": "50Mi"
                },
                "limits": {
                    "memory": memory_limit,
                    "cpu": cpu_limit,
                    "ephemeral-storage": ephemeral_limit
                }
            }
        }]
    });

    if require_gvisor {
        template_spec["runtimeClassName"] = serde_json::json!("gvisor");
    }

    let profile_label = profile.as_label();

    Ok(serde_json::json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {
            "name": job_name,
            "namespace": namespace,
            "labels": {
                "darkgravity.io/sandbox-profile": profile_label
            }
        },
        "spec": {
            "ttlSecondsAfterFinished": ttl_secs,
            "activeDeadlineSeconds": active_deadline_secs,
            "backoffLimit": 0,
            "template": {
                "metadata": {
                    "labels": {
                        "job-name": job_name,
                        "app.kubernetes.io/component": "sandbox-workload",
                        "app.kubernetes.io/part-of": "dark-gravity",
                        "darkgravity.io/sandbox-profile": profile_label,
                        "darkgravity.io/network-mode": network_mode
                    }
                },
                "spec": template_spec
            }
        }
    }))
}

pub struct LaunchSandboxPodTool;

impl LaunchSandboxPodTool {
    pub fn new() -> Self {
        Self
    }
}

/// Builds an ephemeral ReadWriteOnce PVC spec for hydrating mission workspace and cache archives.
pub fn build_workspace_pvc_spec(pvc_name: &str, namespace: &str) -> serde_json::Value {
    let storage_class = std::env::var("SANDBOX_STORAGE_CLASS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "microk8s-hostpath".to_string());
    serde_json::json!({
        "apiVersion": "v1",
        "kind": "PersistentVolumeClaim",
        "metadata": {
            "name": pvc_name,
            "namespace": namespace,
            "labels": {
                "app.kubernetes.io/part-of": "dark-gravity",
                "app.kubernetes.io/component": "sandbox-workspace",
                "dark-gravity.io/managed-by": "factory-mcp-server",
                "dark-gravity.io/sandbox-ephemeral": "true"
            }
        },
        "spec": {
            "accessModes": ["ReadWriteOnce"],
            "storageClassName": storage_class,
            "resources": {
                "requests": {
                    "storage": "10Gi"
                }
            }
        }
    })
}

/// JSON response returned by the read-only node CRI runtime attestor (`AUD-010`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CriAttestationResponse {
    pub pod_uid: String,
    #[serde(default)]
    pub pod_sandbox_id: Option<String>,
    pub runtime_handler: String,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub observed_at: Option<String>,
}

/// Queries the read-only node CRI runtime attestor for a live pod UID.
/// Fails closed (returns `None`) on missing config, non-200 status, timeout, or UID mismatch.
pub async fn fetch_cri_runtime_handler(
    base_url: &str,
    auth_token: Option<&str>,
    pod_uid: &str,
) -> Option<CriAttestationResponse> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() || pod_uid.trim().is_empty() {
        return None;
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(3))
        .build()
        .ok()?;
    let url = format!("{base}/v1/attest/pod/{pod_uid}");
    let mut req = client.get(&url);
    if let Some(tok) = auth_token.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.bearer_auth(tok);
    }
    let resp = match req.send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            tracing::debug!(
                status = %r.status(),
                pod_uid = %pod_uid,
                "CRI attestor returned non-success status"
            );
            return None;
        }
        Err(e) => {
            tracing::debug!(error = %e, pod_uid = %pod_uid, "CRI attestor request failed");
            return None;
        }
    };
    let parsed: CriAttestationResponse = resp.json().await.ok()?;
    if parsed.pod_uid != pod_uid || parsed.runtime_handler.trim().is_empty() {
        tracing::warn!(
            expected_uid = %pod_uid,
            got_uid = %parsed.pod_uid,
            handler = %parsed.runtime_handler,
            "CRI attestor returned mismatched UID or empty runtime_handler"
        );
        return None;
    }
    Some(parsed)
}

/// Builds a Kubernetes strategic/merge patch setting a single Job `ownerReference`
/// on an ephemeral sandbox PVC so Job TTL expiry automatically cascades PVC deletion.
pub fn build_pvc_owner_ref_patch(job_name: &str, job_uid: &str) -> serde_json::Value {
    serde_json::json!({
        "metadata": {
            "ownerReferences": [
                {
                    "apiVersion": "batch/v1",
                    "kind": "Job",
                    "name": job_name,
                    "uid": job_uid,
                    "controller": true,
                    "blockOwnerDeletion": false
                }
            ]
        }
    })
}

/// Builds a gVisor hydrator Job (`network-mode: cache-hydrate`) that fetches ONLY presigned
/// workspace/cache objects from MinIO over strict TLS, verifies SHA-256 checksums, and unpacks
/// them onto the shared ephemeral PVC. No MinIO credentials are ever injected.
pub fn build_hydrator_job_spec(
    job_name: &str,
    pvc_name: &str,
    namespace: &str,
    workspace: &crate::sandbox::SandboxWorkspaceSpec,
) -> anyhow::Result<serde_json::Value> {
    if job_name.trim().is_empty() || pvc_name.trim().is_empty() {
        anyhow::bail!("Hydrator job_name and pvc_name must not be empty");
    }
    if namespace.trim().is_empty() || namespace == "default" {
        anyhow::bail!("Hydrator Job must target an isolated sandbox namespace");
    }
    let hydrator_image = std::env::var("SANDBOX_HYDRATOR_IMAGE")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "docker.io/lgcorzo/dark-gravity-factory:latest".to_string());
    let script = r#"
set -eu
echo "[hydrator] downloading mission workspace archive"
curl --fail --silent --show-error --cacert /etc/minio-ca/ca.crt "$WORKSPACE_URL" -o /tmp/ws.tar.zst
echo "${WORKSPACE_SHA256}  /tmp/ws.tar.zst" | sha256sum -c -
rm -rf /workspace/repo
mkdir -p /workspace/repo
tar --zstd -xf /tmp/ws.tar.zst -C /workspace/repo
rm -f /tmp/ws.tar.zst
if [ -n "${CACHE_URL:-}" ] && [ -n "${CACHE_SHA256:-}" ]; then
  echo "[hydrator] downloading warmed dependency cache archive"
  curl --fail --silent --show-error --cacert /etc/minio-ca/ca.crt "$CACHE_URL" -o /tmp/cache.tar.zst
  echo "${CACHE_SHA256}  /tmp/cache.tar.zst" | sha256sum -c -
  rm -rf /workspace/cache
  mkdir -p /workspace/cache
  tar --zstd -xf /tmp/cache.tar.zst -C /workspace/cache
  rm -f /tmp/cache.tar.zst
fi
chmod -R u+rwX /workspace/repo /workspace/cache 2>/dev/null || true
echo "[hydrator] hydration complete"
"#;

    Ok(serde_json::json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": {
            "name": job_name,
            "namespace": namespace,
            "labels": {
                "darkgravity.io/sandbox-profile": "compilation-sandbox",
                "app.kubernetes.io/component": "sandbox-hydrator"
            }
        },
        "spec": {
            "ttlSecondsAfterFinished": 300,
            "activeDeadlineSeconds": 300,
            "backoffLimit": 0,
            "template": {
                "metadata": {
                    "labels": {
                        "job-name": job_name,
                        "app.kubernetes.io/component": "sandbox-workload",
                        "app.kubernetes.io/part-of": "dark-gravity",
                        "darkgravity.io/sandbox-profile": "compilation-sandbox",
                        "darkgravity.io/network-mode": "cache-hydrate"
                    }
                },
                "spec": {
                    "runtimeClassName": "gvisor",
                    "restartPolicy": "Never",
                    "automountServiceAccountToken": false,
                    "securityContext": {
                        "runAsNonRoot": true,
                        "runAsUser": 65534,
                        "runAsGroup": 65534,
                        "fsGroup": 65534,
                        "seccompProfile": {
                            "type": "RuntimeDefault"
                        }
                    },
                    "volumes": [
                        {
                            "name": "sandbox-tmp",
                            "emptyDir": { "sizeLimit": "4Gi" }
                        },
                        {
                            "name": "sandbox-workspace",
                            "persistentVolumeClaim": { "claimName": pvc_name }
                        },
                        {
                            "name": "minio-ca",
                            "configMap": { "name": "factory-minio-ca" }
                        }
                    ],
                    "containers": [{
                        "name": "hydrator",
                        "image": hydrator_image,
                        "command": ["/bin/sh", "-ec"],
                        "args": [script],
                        "env": [
                            { "name": "WORKSPACE_URL", "value": workspace.workspace_url },
                            { "name": "WORKSPACE_SHA256", "value": workspace.workspace_sha256 },
                            { "name": "CACHE_URL", "value": workspace.cache_url.clone().unwrap_or_default() },
                            { "name": "CACHE_SHA256", "value": workspace.cache_sha256.clone().unwrap_or_default() }
                        ],
                        "securityContext": {
                            "allowPrivilegeEscalation": false,
                            "readOnlyRootFilesystem": true,
                            "capabilities": { "drop": ["ALL"] }
                        },
                        "volumeMounts": [
                            { "name": "sandbox-tmp", "mountPath": "/tmp" },
                            { "name": "sandbox-workspace", "mountPath": "/workspace" },
                            { "name": "minio-ca", "mountPath": "/etc/minio-ca", "readOnly": true }
                        ],
                        "resources": {
                            "requests": {
                                "memory": "256Mi",
                                "cpu": "200m",
                                "ephemeral-storage": "256Mi"
                            },
                            "limits": {
                                "memory": "2Gi",
                                "cpu": "1000m",
                                "ephemeral-storage": "5Gi"
                            }
                        }
                    }]
                }
            }
        }
    }))
}

/// Builds an air-gapped (`network-mode: offline`) gVisor Job mounted on the hydrated workspace PVC.
pub fn build_offline_workspace_job_spec(
    job_name: &str,
    pvc_name: &str,
    cmd: &str,
    require_gvisor: bool,
    namespace: &str,
    language: &str,
) -> anyhow::Result<serde_json::Value> {
    let wrapped_cmd = match language {
        "rust" => format!(
            "export HOME=/tmp; export CARGO_HOME=/workspace/cache/cargo-home; export CARGO_NET_OFFLINE=true; export CARGO_BUILD_JOBS=2; if [ -d /workspace/cache/cargo-target ]; then export CARGO_TARGET_DIR=/workspace/cache/cargo-target; else export CARGO_TARGET_DIR=/tmp/cargo-target; fi; cd /workspace/repo && {}",
            cmd
        ),
        "python" => format!(
            "export HOME=/tmp; export PYTHONDONTWRITEBYTECODE=1; if [ -d /workspace/cache/venv ]; then export VIRTUAL_ENV=/workspace/cache/venv; export PATH=/workspace/cache/venv/bin:/usr/local/bin:/usr/bin:/bin; fi; export PYTHONPATH=/workspace/repo/src:${{PYTHONPATH:-}}; cd /workspace/repo && {}",
            cmd
        ),
        _ => format!("export HOME=/tmp; cd /workspace/repo && {}", cmd),
    };

    let mut spec = build_sandbox_job_spec_with_profile(
        job_name,
        &wrapped_cmd,
        require_gvisor,
        namespace,
        language,
        SandboxProfile::CompilationSandbox,
    )?;
    // Enforce offline network mode regardless of environment variable overrides.
    spec["spec"]["template"]["metadata"]["labels"]["darkgravity.io/network-mode"] =
        serde_json::json!("offline");
    spec["spec"]["template"]["spec"]["securityContext"]["fsGroup"] = serde_json::json!(65534);
    if let Some(vols) = spec["spec"]["template"]["spec"]["volumes"].as_array_mut() {
        vols.push(serde_json::json!({
            "name": "sandbox-workspace",
            "persistentVolumeClaim": { "claimName": pvc_name }
        }));
    }
    if let Some(mounts) =
        spec["spec"]["template"]["spec"]["containers"][0]["volumeMounts"].as_array_mut()
    {
        mounts.push(serde_json::json!({
            "name": "sandbox-workspace",
            "mountPath": "/workspace"
        }));
    }
    if language == "rust" {
        spec["spec"]["template"]["spec"]["containers"][0]["env"] = serde_json::json!([
            { "name": "CARGO_NET_OFFLINE", "value": "true" },
            { "name": "CARGO_HOME", "value": "/workspace/cache/cargo-home" },
            { "name": "CARGO_BUILD_JOBS", "value": "2" }
        ]);
    } else if language == "python" {
        spec["spec"]["template"]["spec"]["containers"][0]["env"] = serde_json::json!([
            { "name": "PYTHONDONTWRITEBYTECODE", "value": "1" },
            { "name": "VIRTUAL_ENV", "value": "/workspace/cache/venv" }
        ]);
    }
    Ok(spec)
}

impl Default for LaunchSandboxPodTool {
    fn default() -> Self {
        Self::new()
    }
}

pub fn sanitize_executable_code(code: &str, language: &str) -> String {
    let mut extracted = code.trim();

    // 1. Strip markdown code fences only when the payload itself is fenced
    if extracted.starts_with("```") {
        let after_fence = &extracted[3..];
        if let Some(nl_idx) = after_fence.find('\n') {
            let inner = &after_fence[nl_idx + 1..];
            if let Some(end) = inner.rfind("```") {
                extracted = inner[..end].trim();
            }
        }
    }

    match language {
        "python" => {
            let is_code = extracted.contains('\n')
                || extracted.contains("import ")
                || extracted.contains("def ")
                || extracted.contains("class ")
                || extracted.contains("print(")
                || extracted.contains("print ")
                || extracted.contains(" = ")
                || extracted.contains("assert ")
                || extracted.contains("return ")
                || extracted.contains("with ")
                || extracted.contains("sys.")
                || extracted.contains("os.");

            if is_code {
                extracted.to_string()
            } else {
                format!(
                    "print('[DarkGravity Sandbox] Task executed: {}')",
                    extracted
                        .replace('\\', "\\\\")
                        .replace('\'', "\\'")
                        .replace('"', "\\\"")
                )
            }
        }
        "rust" => {
            if extracted.contains("fn main") || extracted.contains("println!") {
                let escaped_rust = extracted.replace('\'', "'\\''");
                format!(
                    "echo '{}' > /tmp/runner.rs && rustc /tmp/runner.rs -o /tmp/runner && /tmp/runner",
                    escaped_rust
                )
            } else if extracted.starts_with("cargo test")
                || extracted.starts_with("cargo \"test\"")
                || extracted == "cargo"
            {
                // Fail honestly when no Cargo.toml is present instead of fabricating a dummy sandbox_workspace crate
                format!(
                    "if [ ! -f Cargo.toml ]; then echo 'ERROR: Cargo.toml not found in sandbox workspace; refusing to run dummy sandbox_workspace cargo test' >&2; exit 1; else {}; fi",
                    extracted
                )
            } else {
                // Command line / shell execution for cargo or direct commands
                extracted.to_string()
            }
        }
        _ => extracted.to_string(),
    }
}

#[async_trait]
impl Tool for LaunchSandboxPodTool {
    fn name(&self) -> String {
        "launch_sandbox_pod".to_string()
    }

    fn description(&self) -> String {
        "Launches a Kubernetes Job in a gVisor sandbox to execute code".to_string()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "task_id": {"type": "string"},
                "task_description": {"type": "string"},
                "code": {"type": "string"},
                "language": {"type": "string", "enum": ["python", "rust"]},
                "workspace_url": {"type": "string"},
                "workspace_sha256": {"type": "string"},
                "cache_url": {"type": "string"},
                "cache_sha256": {"type": "string"},
                "cache_lang": {"type": "string"}
            },
            "required": ["code", "language"]
        })
    }

    async fn call(&self, params: Value) -> anyhow::Result<CallToolResult> {
        let raw_code = params["code"].as_str().unwrap_or("");
        let language = params["language"].as_str().unwrap_or("python");
        if raw_code.trim().is_empty() {
            anyhow::bail!("Sandbox code payload must not be empty");
        }
        if language != "python" && language != "rust" {
            anyhow::bail!(
                "Unsupported sandbox container runtime language '{}': only 'python' and 'rust' runtimes are supported",
                language
            );
        }

        let code = sanitize_executable_code(raw_code, language);

        // Evaluate unified fail-closed ExecutionSecurityPolicy before untrusted code execution
        let policy = ExecutionSecurityPolicy::from_env();
        let require_gvisor = policy.environment == ExecutionEnvironment::Production
            || policy.trust_level == WorkloadTrustLevel::Untrusted;

        let namespace =
            std::env::var("SANDBOX_NAMESPACE").unwrap_or_else(|_| "factory-sandboxes".to_string());

        let short_id: String = uuid::Uuid::new_v4().to_string().chars().take(8).collect();
        let job_name = format!("sandbox-job-{}", short_id);

        let workspace_spec = match (
            params["workspace_url"]
                .as_str()
                .filter(|s| !s.trim().is_empty()),
            params["workspace_sha256"]
                .as_str()
                .filter(|s| !s.trim().is_empty()),
        ) {
            (Some(url), Some(sha)) => Some(crate::sandbox::SandboxWorkspaceSpec {
                workspace_url: url.to_string(),
                workspace_sha256: sha.to_string(),
                cache_url: params["cache_url"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string),
                cache_sha256: params["cache_sha256"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string),
                cache_lang: params["cache_lang"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string),
            }),
            _ => None,
        };

        let pvc_name = workspace_spec
            .as_ref()
            .map(|_| format!("sandbox-ws-{}", short_id));
        let hydrator_job_name = workspace_spec
            .as_ref()
            .map(|_| format!("sandbox-hydrate-{}", short_id));

        let cmd = if language == "rust" {
            format!("sh -c '{}'", code.replace('\'', "'\\''"))
        } else {
            format!("python3 -c '{}'", code.replace('\'', "'\\''"))
        };
        let job_json = if let Some(ref pvc) = pvc_name {
            build_offline_workspace_job_spec(
                &job_name,
                pvc,
                &cmd,
                require_gvisor,
                &namespace,
                language,
            )?
        } else {
            build_sandbox_job_spec(&job_name, &cmd, require_gvisor, &namespace, language)?
        };
        let job: Job = serde_json::from_value(job_json)?;

        let client = Client::try_default().await.map_err(|e| {
            anyhow::anyhow!(
                "Kubernetes sandbox isolation unavailable (failed to initialize K8s client): {}",
                e
            )
        })?;

        // Verify RuntimeClass 'gvisor' exists on the cluster before scheduling untrusted work if required
        if require_gvisor {
            let rc_api: Api<k8s_openapi::api::node::v1::RuntimeClass> = Api::all(client.clone());
            match rc_api.get_opt("gvisor").await {
                Ok(Some(rc)) => {
                    if rc.handler != "runsc" {
                        anyhow::bail!(
                            "Cluster RuntimeClass 'gvisor' has unexpected handler '{}' (expected 'runsc')",
                            rc.handler
                        );
                    }
                }
                Ok(None) => {
                    anyhow::bail!(
                        "Cluster is missing required RuntimeClass 'gvisor'; refusing untrusted execution"
                    );
                }
                Err(e) => {
                    anyhow::bail!(
                        "Failed to verify cluster RuntimeClass 'gvisor' availability: {}",
                        e
                    );
                }
            }
        }

        let jobs: Api<Job> = Api::namespaced(client.clone(), &namespace);
        let pvcs: Api<k8s_openapi::api::core::v1::PersistentVolumeClaim> =
            Api::namespaced(client.clone(), &namespace);
        let pods: Api<k8s_openapi::api::core::v1::Pod> =
            Api::namespaced(client.clone(), &namespace);

        // Optional Stage 0: Hydrate workspace + warmed dependency cache onto ephemeral PVC
        let mut hydrator_to_cleanup: Option<String> = None;
        if let (Some(ws), Some(pvc), Some(hjob_name)) = (
            workspace_spec.as_ref(),
            pvc_name.as_ref(),
            hydrator_job_name.as_ref(),
        ) {
            let pvc_obj: k8s_openapi::api::core::v1::PersistentVolumeClaim =
                serde_json::from_value(build_workspace_pvc_spec(pvc, &namespace))?;
            pvcs.create(&PostParams::default(), &pvc_obj).await?;

            let hjob_json = build_hydrator_job_spec(hjob_name, pvc, &namespace, ws)?;
            let hjob: Job = serde_json::from_value(hjob_json)?;
            let created_hjob = match jobs.create(&PostParams::default(), &hjob).await {
                Ok(j) => j,
                Err(e) => {
                    let _ = pvcs.delete(pvc, &DeleteParams::background()).await;
                    return Err(e.into());
                }
            };
            if let Some(hjob_uid) = created_hjob.metadata.uid.as_deref() {
                let patch = build_pvc_owner_ref_patch(hjob_name, hjob_uid);
                if let Err(e) = pvcs
                    .patch(
                        pvc,
                        &kube::api::PatchParams::default(),
                        &kube::api::Patch::Merge(&patch),
                    )
                    .await
                {
                    tracing::warn!(
                        pvc = %pvc,
                        job = %hjob_name,
                        error = %e,
                        "Failed to attach hydrator Job ownerReference to sandbox PVC"
                    );
                }
            }

            let mut hydrate_ok = false;
            for _ in 0..300 {
                sleep(Duration::from_secs(1)).await;
                if let Ok(Some(j)) = jobs.get_opt(hjob_name).await {
                    if let Some(status) = j.status {
                        if status.succeeded.unwrap_or(0) > 0 {
                            hydrate_ok = true;
                            break;
                        }
                        if status.failed.unwrap_or(0) > 0 {
                            break;
                        }
                    }
                }
            }

            let mut hydrate_logs = String::new();
            if !hydrate_ok {
                let hlp = ListParams::default().labels(&format!("job-name={}", hjob_name));
                if let Ok(plist) = pods.list(&hlp).await {
                    if let Some(p) = plist.items.first() {
                        if let Some(pname) = &p.metadata.name {
                            hydrate_logs = pods
                                .logs(pname, &kube::api::LogParams::default())
                                .await
                                .unwrap_or_default();
                        }
                    }
                }
                let _ = jobs.delete(hjob_name, &DeleteParams::background()).await;
                let _ = pvcs.delete(pvc, &DeleteParams::background()).await;
                anyhow::bail!(
                    "Sandbox workspace hydration job '{}' did not succeed. Logs:\n{}",
                    hjob_name,
                    hydrate_logs
                );
            }
            // Defer deleting hydrator Job until PVC ownerReference is transferred to main test Job
            hydrator_to_cleanup = Some(hjob_name.clone());
        }

        // Create Test Job (cleanup PVC unconditionally even if creation fails)
        let created_job = match jobs.create(&PostParams::default(), &job).await {
            Ok(j) => j,
            Err(e) => {
                if let Some(ref hjob_name) = hydrator_to_cleanup {
                    let _ = jobs.delete(hjob_name, &DeleteParams::background()).await;
                }
                if let Some(ref pvc) = pvc_name {
                    let _ = pvcs.delete(pvc, &DeleteParams::background()).await;
                }
                return Err(e.into());
            }
        };
        if let (Some(pvc), Some(job_uid)) = (pvc_name.as_ref(), created_job.metadata.uid.as_deref())
        {
            let patch = build_pvc_owner_ref_patch(&job_name, job_uid);
            if let Err(e) = pvcs
                .patch(
                    pvc,
                    &kube::api::PatchParams::default(),
                    &kube::api::Patch::Merge(&patch),
                )
                .await
            {
                tracing::warn!(
                    pvc = %pvc,
                    job = %job_name,
                    error = %e,
                    "Failed to transfer sandbox PVC ownerReference to main test Job"
                );
            }
        }
        if let Some(ref hjob_name) = hydrator_to_cleanup {
            let _ = jobs.delete(hjob_name, &DeleteParams::background()).await;
        }

        // Wait for Job completion while opportunistically observing live CRI runtime_handler
        let mut success = false;
        let mut logs = String::new();
        let attestor_url = std::env::var("GVISOR_ATTESTOR_URL")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let attestor_token = std::env::var("GVISOR_ATTESTOR_TOKEN")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let mut observed_cri_handler: Option<CriAttestationResponse> = None;
        let lp = ListParams::default().labels(&format!("job-name={}", job_name));

        let timeout_secs: u64 = std::env::var("SANDBOX_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(600);

        for _ in 0..timeout_secs {
            sleep(Duration::from_secs(1)).await;
            if observed_cri_handler.is_none() {
                if let Some(ref base_url) = attestor_url {
                    if let Ok(plist) = pods.list(&lp).await {
                        if let Some(uid) =
                            plist.items.first().and_then(|p| p.metadata.uid.as_deref())
                        {
                            observed_cri_handler =
                                fetch_cri_runtime_handler(base_url, attestor_token.as_deref(), uid)
                                    .await;
                        }
                    }
                }
            }
            if let Ok(Some(j)) = jobs.get_opt(&job_name).await {
                if let Some(status) = j.status {
                    if status.succeeded.unwrap_or(0) > 0 {
                        success = true;
                        break;
                    }
                    if status.failed.unwrap_or(0) > 0 {
                        break;
                    }
                }
            }
        }

        // Fetch logs and extract truthful observed pod facts (separating requested spec from observed runtime status)
        let requested_image = job
            .spec
            .as_ref()
            .and_then(|s| s.template.spec.as_ref())
            .and_then(|s| s.containers.first())
            .and_then(|c| c.image.clone());
        let requested_spec = crate::sandbox::RequestedSandboxSpec {
            runtime_class_name: if require_gvisor {
                Some("gvisor".to_string())
            } else {
                None
            },
            runtime_handler: if require_gvisor {
                Some("runsc".to_string())
            } else {
                None
            },
            seccomp_profile: "RuntimeDefault".to_string(),
            run_as_non_root: true,
            run_as_user: Some(65534),
            run_as_group: Some(65534),
            read_only_root_filesystem: true,
            allow_privilege_escalation: false,
            capabilities_dropped: vec!["ALL".to_string()],
            image_digest: requested_image,
            memory_limit: std::env::var("SANDBOX_MEMORY_LIMIT")
                .ok()
                .or_else(|| Some("512Mi".to_string())),
            cpu_limit: std::env::var("SANDBOX_CPU_LIMIT")
                .ok()
                .or_else(|| Some("500m".to_string())),
        };
        let mut observed_runtime = crate::sandbox::ObservedRuntimeFacts {
            job_name: Some(job_name.clone()),
            ..Default::default()
        };
        if let Ok(Some(j)) = jobs.get_opt(&job_name).await {
            observed_runtime.job_uid = j.metadata.uid.clone();
        }
        let mut observed_attestation = crate::sandbox::SandboxAttestation {
            cluster_id: std::env::var("CLUSTER_ID")
                .ok()
                .or_else(|| Some("unconfigured-cluster".to_string())),
            node_name: None,
            job_name: Some(job_name.clone()),
            pod_name: None,
            pod_uid: None,
            container_id: None,
            container_sha: None,
            runtime_class: if require_gvisor {
                "gvisor".to_string()
            } else {
                "runc".to_string()
            },
            runtime_type: "unobserved_from_k8s_pod_api".to_string(),
            seccomp_profile: "RuntimeDefault".to_string(),
            is_root: false,
            capabilities_dropped: vec!["ALL".to_string()],
            // Only set from observed container termination state below; never inferred.
            exit_code: None,
            command_hash: {
                use sha2::Digest;
                let hash = sha2::Sha256::digest(cmd.as_bytes());
                Some(hash.iter().map(|b| format!("{:02x}", b)).collect())
            },
            observed_at: Some(chrono::Utc::now()),
            requested_spec,
            observed_runtime: observed_runtime.clone(),
            verified_checks: Default::default(),
        };

        if let Ok(pod_list) = pods.list(&lp).await {
            if let Some(pod) = pod_list.items.first() {
                let node_name = pod.spec.as_ref().and_then(|s| s.node_name.clone());
                let pod_uid = pod.metadata.uid.clone();
                observed_attestation.node_name = node_name.clone();
                observed_attestation.pod_uid = pod_uid.clone();
                observed_runtime.node_name = node_name;
                observed_runtime.pod_uid = pod_uid;

                // Observed (admitted) Pod spec as persisted by the API server — never copied from requested values.
                if let Some(spec) = &pod.spec {
                    observed_runtime.observed_runtime_class_name = spec.runtime_class_name.clone();
                    if let Some(psc) = &spec.security_context {
                        observed_runtime.observed_run_as_non_root = psc.run_as_non_root;
                        observed_runtime.observed_run_as_user = psc.run_as_user;
                        observed_runtime.observed_seccomp_profile =
                            psc.seccomp_profile.as_ref().map(|s| s.type_.clone());
                    }
                    if let Some(csc) = spec
                        .containers
                        .first()
                        .and_then(|c| c.security_context.as_ref())
                    {
                        observed_runtime.observed_read_only_root_filesystem =
                            csc.read_only_root_filesystem;
                        observed_runtime.observed_capabilities_dropped = csc
                            .capabilities
                            .as_ref()
                            .and_then(|caps| caps.drop.clone())
                            .unwrap_or_default();
                    }
                }

                if let Some(pod_name) = &pod.metadata.name {
                    observed_attestation.pod_name = Some(pod_name.clone());
                    observed_runtime.pod_name = Some(pod_name.clone());
                    let log_params = kube::api::LogParams::default();
                    if let Ok(pod_logs) = pods.logs(pod_name, &log_params).await {
                        logs = pod_logs;
                    }
                }
                if let Some(status) = &pod.status {
                    observed_runtime.pod_phase = status.phase.clone();
                    if let Some(container_statuses) = &status.container_statuses {
                        if let Some(first_cs) = container_statuses.first() {
                            observed_attestation.container_id = first_cs.container_id.clone();
                            observed_attestation.container_sha = Some(first_cs.image_id.clone());
                            observed_runtime.container_id = first_cs.container_id.clone();
                            observed_runtime.container_image_digest =
                                Some(first_cs.image_id.clone());
                            if let Some(state) = &first_cs.state {
                                if let Some(terminated) = &state.terminated {
                                    observed_attestation.exit_code = Some(terminated.exit_code);
                                    observed_runtime.exit_code = Some(terminated.exit_code);
                                    observed_runtime.termination_reason = terminated.reason.clone();
                                }
                            }
                        }
                    }
                }
            }
        }
        // Final CRI attestor attempt if pod exited before the poll loop observed it
        if observed_cri_handler.is_none() {
            if let (Some(base_url), Some(uid)) =
                (attestor_url.as_deref(), observed_runtime.pod_uid.as_deref())
            {
                observed_cri_handler =
                    fetch_cri_runtime_handler(base_url, attestor_token.as_deref(), uid).await;
            }
        }
        if let Some(ref cri) = observed_cri_handler {
            observed_runtime.host_runtime_handler_observed = Some(cri.runtime_handler.clone());
            observed_attestation.runtime_type = format!("cri_observed:{}", cri.runtime_handler);
        }
        observed_attestation.observed_runtime = observed_runtime;
        // Host runtime handler is only populated when an independent node-level CRI probe
        // corroborated the pod UID; otherwise evaluation strictly records UNVERIFIED.
        observed_attestation.verified_checks =
            observed_attestation.evaluate_verification(Some(&job_name), 600);

        // Cleanup job and ephemeral workspace PVC
        let _ = jobs.delete(&job_name, &DeleteParams::background()).await;
        if let Some(ref pvc) = pvc_name {
            let _ = pvcs.delete(pvc, &DeleteParams::background()).await;
        }

        let attestation_json = serde_json::to_string(&observed_attestation).unwrap_or_default();

        if success {
            Ok(CallToolResult {
                content: vec![
                    McpContent::Text { text: logs },
                    McpContent::Text {
                        text: format!("\n[Attestation]\n{}", attestation_json),
                    },
                ],
                is_error: false,
            })
        } else {
            Ok(CallToolResult {
                content: vec![
                    McpContent::Text {
                        text: format!("Execution failed or timed out.\nLogs:\n{}", logs),
                    },
                    McpContent::Text {
                        text: format!("\n[Attestation]\n{}", attestation_json),
                    },
                ],
                is_error: true,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_executable_code_natural_language() {
        let text = "Execute primary mission objectives";
        let sanitized = sanitize_executable_code(text, "python");
        assert!(sanitized.starts_with("print('[DarkGravity Sandbox] Task executed: "));
        assert!(sanitized.contains("Execute primary mission objectives"));
    }

    #[test]
    fn test_sanitize_executable_code_python_code_preserved() {
        let code = "import sys\nprint('hello from code')";
        let sanitized = sanitize_executable_code(code, "python");
        assert_eq!(sanitized, code);
    }

    #[test]
    fn test_sanitize_executable_code_markdown_fence_extracted() {
        let md = "```python\nprint('inside fence')\n```";
        let sanitized = sanitize_executable_code(md, "python");
        assert_eq!(sanitized, "print('inside fence')");
    }

    #[test]
    fn test_sanitize_executable_code_preserves_python_with_embedded_markdown_fence() {
        let wrapped = r#"import sys
print("[ZeroClawAgent] Executing SDD task: Fix CodeCompilation error in lgcorzo/fastapi-autogen-team (PR #297, branch `mission-296`): E0308 in `src/infrastructure/tools/jira.rs` (line 160)\n\nError log excerpt:\n```\nerror[E0308]: mismatched types\n``` | target_files: [src/infrastructure/tools/jira.rs]")"#;
        let sanitized = sanitize_executable_code(wrapped, "python");
        assert_eq!(sanitized, wrapped);
    }

    #[test]
    fn test_sanitize_rust_cargo_test_refuses_dummy_workspace() {
        let sanitized = sanitize_executable_code("cargo test", "rust");
        assert!(!sanitized.contains("cargo init"));
        assert!(sanitized.contains("Cargo.toml not found"));
        assert!(sanitized.contains("exit 1"));
    }

    #[test]
    fn test_workspace_pvc_ephemeral_labels_and_owner_ref_patch() {
        let pvc = build_workspace_pvc_spec("sandbox-ws-abc", "factory-sandboxes");
        assert_eq!(
            pvc["metadata"]["labels"]["dark-gravity.io/managed-by"],
            "factory-mcp-server"
        );
        assert_eq!(
            pvc["metadata"]["labels"]["dark-gravity.io/sandbox-ephemeral"],
            "true"
        );

        let patch =
            build_pvc_owner_ref_patch("sandbox-job-abc", "11111111-2222-3333-4444-555555555555");
        let refs = patch["metadata"]["ownerReferences"].as_array().unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0]["apiVersion"], "batch/v1");
        assert_eq!(refs[0]["kind"], "Job");
        assert_eq!(refs[0]["name"], "sandbox-job-abc");
        assert_eq!(refs[0]["uid"], "11111111-2222-3333-4444-555555555555");
        assert_eq!(refs[0]["controller"], true);
        assert_eq!(refs[0]["blockOwnerDeletion"], false);
    }
}
