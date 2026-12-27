//! Read-only node CRI runtime attestor daemon (`AUD-010`).
//!
//! Queries containerd's CRI `ListPodSandbox` RPC over a read-only Unix domain socket
//! using minimal `prost` protobuf structs and raw HTTP/2 gRPC framing (no `build.rs` or
//! external `.proto` codegen), exposing `GET /healthz` and bearer-authenticated
//! `GET /v1/attest/pod/{pod_uid}`.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use bytes::{BufMut, Bytes, BytesMut};
use http_body_util::{BodyExt, Full};
use hyper::Request;
use hyper_util::rt::{TokioExecutor, TokioIo};
use prost::Message;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::net::UnixStream;

const CRI_V1_LIST_POD_SANDBOX: &str = "/runtime.v1.RuntimeService/ListPodSandbox";
const CRI_V1ALPHA2_LIST_POD_SANDBOX: &str = "/runtime.v1alpha2.RuntimeService/ListPodSandbox";

/// Minimal subset of `runtime.v1.PodSandboxMetadata`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct PodSandboxMetadata {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(string, tag = "2")]
    pub uid: String,
    #[prost(string, tag = "3")]
    pub namespace: String,
}

/// Minimal subset of `runtime.v1.PodSandbox` (field tags match both CRI v1 and v1alpha2).
#[derive(Clone, PartialEq, Eq, Message)]
pub struct PodSandbox {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(message, optional, tag = "2")]
    pub metadata: Option<PodSandboxMetadata>,
    #[prost(int32, tag = "3")]
    pub state: i32,
    #[prost(string, tag = "7")]
    pub runtime_handler: String,
}

/// Minimal `runtime.v1.ListPodSandboxResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct ListPodSandboxResponse {
    #[prost(message, repeated, tag = "1")]
    pub items: Vec<PodSandbox>,
}

/// JSON response returned by `GET /v1/attest/pod/{pod_uid}`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CriAttestationResponse {
    pub pod_uid: String,
    pub pod_sandbox_id: String,
    pub runtime_handler: String,
    pub state: String,
    pub observed_at: String,
}

/// JSON response returned by `GET /v1/attest/sandboxes`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CriSandboxesResponse {
    pub items: Vec<CriAttestationResponse>,
}

#[derive(Clone)]
pub struct AttestorState {
    pub socket_path: String,
    pub auth_token: String,
    pub allowed_namespace: Option<String>,
}

fn sandbox_state_name(state: i32) -> &'static str {
    match state {
        0 => "SANDBOX_READY",
        1 => "SANDBOX_NOTREADY",
        _ => "SANDBOX_UNKNOWN",
    }
}

/// Encodes a protobuf payload into a single uncompressed 5-byte gRPC length-prefixed frame.
pub fn encode_grpc_frame(payload: &[u8]) -> Bytes {
    let mut buf = BytesMut::with_capacity(5 + payload.len());
    buf.put_u8(0); // uncompressed
    buf.put_u32(payload.len() as u32);
    buf.extend_from_slice(payload);
    buf.freeze()
}

/// Decodes a single uncompressed 5-byte gRPC length-prefixed frame.
pub fn decode_grpc_frame(frame: &[u8]) -> anyhow::Result<&[u8]> {
    if frame.len() < 5 {
        anyhow::bail!("gRPC frame too short: {} bytes", frame.len());
    }
    if frame[0] != 0 {
        anyhow::bail!("unsupported compressed gRPC frame flag: {}", frame[0]);
    }
    let len = u32::from_be_bytes([frame[1], frame[2], frame[3], frame[4]]) as usize;
    let end = 5 + len;
    if frame.len() < end {
        anyhow::bail!(
            "truncated gRPC frame: expected {} payload bytes, got {}",
            len,
            frame.len() - 5
        );
    }
    Ok(&frame[5..end])
}

/// Lists all pod sandboxes with non-empty UID and runtime handler, optionally scoped to one namespace.
pub fn list_attestations(
    resp: &ListPodSandboxResponse,
    allowed_namespace: Option<&str>,
) -> Vec<CriAttestationResponse> {
    let observed_at = chrono::Utc::now().to_rfc3339();
    resp.items
        .iter()
        .filter_map(|sb| {
            let meta = sb.metadata.as_ref()?;
            if meta.uid.trim().is_empty() || sb.runtime_handler.trim().is_empty() {
                return None;
            }
            if let Some(ns) = allowed_namespace
                && meta.namespace != ns
            {
                return None;
            }
            Some(CriAttestationResponse {
                pod_uid: meta.uid.clone(),
                pod_sandbox_id: sb.id.clone(),
                runtime_handler: sb.runtime_handler.clone(),
                state: sandbox_state_name(sb.state).to_string(),
                observed_at: observed_at.clone(),
            })
        })
        .collect()
}

/// Finds a matching pod sandbox by Kubernetes `pod_uid` inside a decoded CRI response.
pub fn find_attestation_by_uid(
    resp: &ListPodSandboxResponse,
    pod_uid: &str,
) -> Option<CriAttestationResponse> {
    let sb = resp
        .items
        .iter()
        .find(|item| item.metadata.as_ref().is_some_and(|m| m.uid == pod_uid))?;
    Some(CriAttestationResponse {
        pod_uid: pod_uid.to_string(),
        pod_sandbox_id: sb.id.clone(),
        runtime_handler: sb.runtime_handler.clone(),
        state: sandbox_state_name(sb.state).to_string(),
        observed_at: chrono::Utc::now().to_rfc3339(),
    })
}

async fn call_list_pod_sandbox_grpc(
    socket_path: &str,
    rpc_path: &str,
) -> Result<(Option<String>, ListPodSandboxResponse), anyhow::Error> {
    let stream = UnixStream::connect(socket_path).await?;
    let io = TokioIo::new(stream);
    let (mut sender, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), io).await?;
    tokio::spawn(async move {
        if let Err(err) = conn.await {
            tracing::debug!(error = %err, "CRI HTTP/2 connection closed");
        }
    });

    let req = Request::builder()
        .method("POST")
        .uri(format!("http://localhost{rpc_path}"))
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .body(Full::new(encode_grpc_frame(&[])))?;

    let resp = sender.send_request(req).await?;
    let header_status = resp
        .headers()
        .get("grpc-status")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let collected = resp.into_body().collect().await?;
    let trailer_status = collected
        .trailers()
        .and_then(|t| t.get("grpc-status"))
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let grpc_status = trailer_status.or(header_status);
    let bytes = collected.to_bytes();

    if let Some(ref st) = grpc_status
        && st != "0"
    {
        return Ok((Some(st.clone()), ListPodSandboxResponse::default()));
    }
    let payload = decode_grpc_frame(&bytes)?;
    let decoded = ListPodSandboxResponse::decode(payload)?;
    Ok((grpc_status, decoded))
}

async fn query_cri_list_pod_sandbox(socket_path: &str) -> anyhow::Result<ListPodSandboxResponse> {
    let (status, resp) = call_list_pod_sandbox_grpc(socket_path, CRI_V1_LIST_POD_SANDBOX).await?;
    if status.as_deref() == Some("12") {
        let (fallback_status, fallback_resp) =
            call_list_pod_sandbox_grpc(socket_path, CRI_V1ALPHA2_LIST_POD_SANDBOX).await?;
        if let Some(st) = fallback_status
            && st != "0"
        {
            anyhow::bail!("CRI v1alpha2 ListPodSandbox failed with grpc-status={st}");
        }
        return Ok(fallback_resp);
    }
    if let Some(st) = status
        && st != "0"
    {
        anyhow::bail!("CRI v1 ListPodSandbox failed with grpc-status={st}");
    }
    Ok(resp)
}

fn check_bearer_auth(headers: &HeaderMap, expected_token: &str) -> bool {
    if expected_token.is_empty() {
        return false;
    }
    let Some(raw) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some(token) = raw.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(token.as_bytes(), expected_token.as_bytes())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn healthz() -> impl IntoResponse {
    (StatusCode::OK, Json(serde_json::json!({ "status": "ok" })))
}

async fn attest_sandboxes(
    State(state): State<Arc<AttestorState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !check_bearer_auth(&headers, &state.auth_token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "unauthorized" })),
        );
    }
    match query_cri_list_pod_sandbox(&state.socket_path).await {
        Ok(list) => {
            let items = list_attestations(&list, state.allowed_namespace.as_deref());
            match serde_json::to_value(CriSandboxesResponse { items }) {
                Ok(val) => (StatusCode::OK, Json(val)),
                Err(err) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": err.to_string() })),
                ),
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, socket = %state.socket_path, "CRI query failed");
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": "cri query failed" })),
            )
        }
    }
}

async fn attest_pod(
    State(state): State<Arc<AttestorState>>,
    Path(pod_uid): Path<String>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !check_bearer_auth(&headers, &state.auth_token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "unauthorized" })),
        );
    }
    if pod_uid.trim().is_empty() || pod_uid.len() > 128 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid pod_uid" })),
        );
    }
    match query_cri_list_pod_sandbox(&state.socket_path).await {
        Ok(list) => {
            let match_att = list_attestations(&list, state.allowed_namespace.as_deref())
                .into_iter()
                .find(|att| att.pod_uid == pod_uid);
            match match_att {
                Some(att) => match serde_json::to_value(&att) {
                    Ok(val) => (StatusCode::OK, Json(val)),
                    Err(err) => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({ "error": err.to_string() })),
                    ),
                },
                None => (
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({ "error": "pod sandbox not found" })),
                ),
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, socket = %state.socket_path, "CRI query failed");
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": "cri query failed" })),
            )
        }
    }
}

pub fn build_router(state: Arc<AttestorState>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/attest/sandboxes", get(attest_sandboxes))
        .route("/v1/attest/pod/{pod_uid}", get(attest_pod))
        .with_state(state)
}

pub async fn run_attest_daemon(
    socket_path: String,
    bind_addr: String,
    auth_token: String,
) -> anyhow::Result<()> {
    if auth_token.trim().is_empty() {
        anyhow::bail!("ATTESTOR_AUTH_TOKEN must be set and non-empty (fail closed)");
    }
    let allowed_namespace = match std::env::var("ATTESTOR_NAMESPACE") {
        Ok(v) if v.trim().is_empty() => None,
        Ok(v) => Some(v.trim().to_string()),
        Err(_) => Some("factory-sandboxes".to_string()),
    };
    let state = Arc::new(AttestorState {
        socket_path: socket_path.clone(),
        auth_token,
        allowed_namespace: allowed_namespace.clone(),
    });
    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    tracing::info!(
        bind_addr = %bind_addr,
        socket_path = %socket_path,
        allowed_namespace = ?allowed_namespace,
        "Starting read-only gVisor CRI attestor daemon"
    );
    axum::serve(listener, build_router(state)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::util::ServiceExt;

    #[test]
    fn test_grpc_frame_and_cri_protobuf_round_trip() {
        let resp = ListPodSandboxResponse {
            items: vec![
                PodSandbox {
                    id: "sandbox-runsc-id".to_string(),
                    metadata: Some(PodSandboxMetadata {
                        name: "sandbox-job-1".to_string(),
                        uid: "uid-runsc".to_string(),
                        namespace: "factory-sandboxes".to_string(),
                    }),
                    state: 0,
                    runtime_handler: "runsc".to_string(),
                },
                PodSandbox {
                    id: "sandbox-runc-id".to_string(),
                    metadata: Some(PodSandboxMetadata {
                        name: "other-pod".to_string(),
                        uid: "uid-runc".to_string(),
                        namespace: "default".to_string(),
                    }),
                    state: 1,
                    runtime_handler: "runc".to_string(),
                },
            ],
        };
        let encoded = resp.encode_to_vec();
        let framed = encode_grpc_frame(&encoded);
        let payload = decode_grpc_frame(&framed).unwrap();
        let decoded = ListPodSandboxResponse::decode(payload).unwrap();

        let runsc = find_attestation_by_uid(&decoded, "uid-runsc").unwrap();
        assert_eq!(runsc.runtime_handler, "runsc");
        assert_eq!(runsc.state, "SANDBOX_READY");
        assert_eq!(runsc.pod_sandbox_id, "sandbox-runsc-id");

        let runc = find_attestation_by_uid(&decoded, "uid-runc").unwrap();
        assert_eq!(runc.runtime_handler, "runc");
        assert_eq!(runc.state, "SANDBOX_NOTREADY");

        assert!(find_attestation_by_uid(&decoded, "missing-uid").is_none());

        let scoped = list_attestations(&decoded, Some("factory-sandboxes"));
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].pod_uid, "uid-runsc");
        assert_eq!(scoped[0].runtime_handler, "runsc");

        let all = list_attestations(&decoded, None);
        assert_eq!(all.len(), 2);
    }

    #[tokio::test]
    async fn test_attest_endpoint_rejects_missing_or_wrong_bearer_token() {
        let app = build_router(Arc::new(AttestorState {
            socket_path: "/nonexistent/containerd.sock".to_string(),
            auth_token: "secret-token".to_string(),
            allowed_namespace: Some("factory-sandboxes".to_string()),
        }));

        let res_no_auth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/attest/pod/abc")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_no_auth.status(), StatusCode::UNAUTHORIZED);

        let res_bad_auth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/attest/pod/abc")
                    .header("authorization", "Bearer wrong")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_bad_auth.status(), StatusCode::UNAUTHORIZED);

        let res_list_no_auth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/attest/sandboxes")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_list_no_auth.status(), StatusCode::UNAUTHORIZED);

        let res_list_auth_no_sock = app
            .oneshot(
                Request::builder()
                    .uri("/v1/attest/sandboxes")
                    .header("authorization", "Bearer secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_list_auth_no_sock.status(), StatusCode::BAD_GATEWAY);
    }
}
