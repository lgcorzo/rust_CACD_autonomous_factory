use factory_mcp_server::sandbox::{
    ObservedRuntimeFacts, RequestedSandboxSpec, SandboxAttestation, VerifiedSandboxChecks,
};
use factory_mcp_server::tools::launch_sandbox_pod::build_sandbox_job_spec;

const IMG: &str = "docker.io/library/rust@sha256:9f841bbe9e7d8e37ceb96ed907265a3a0df7f44e3737d0b100e7907a679acb36";

fn fully_observed() -> SandboxAttestation {
    SandboxAttestation {
        cluster_id: Some("microk8s-server.internal.lgcorzo".into()),
        node_name: Some("server.internal.lgcorzo".into()),
        job_name: Some("sandbox-job-a68ab421".into()),
        pod_name: Some("sandbox-job-a68ab421-mmzwz".into()),
        pod_uid: Some("af7316c2-e003-4110-b9f3-1117992cf4e3".into()),
        container_id: Some("containerd://eeaacc79".into()),
        container_sha: Some(IMG.into()),
        runtime_class: "gvisor".into(),
        runtime_type: "unobserved_from_k8s_pod_api".into(),
        seccomp_profile: "RuntimeDefault".into(),
        is_root: false,
        capabilities_dropped: vec!["ALL".into()],
        exit_code: Some(0),
        command_hash: None,
        observed_at: Some(chrono::Utc::now()),
        requested_spec: RequestedSandboxSpec {
            runtime_class_name: Some("gvisor".into()),
            runtime_handler: Some("runsc".into()),
            seccomp_profile: "RuntimeDefault".into(),
            run_as_non_root: true,
            run_as_user: Some(65534),
            read_only_root_filesystem: true,
            capabilities_dropped: vec!["ALL".into()],
            image_digest: Some(IMG.into()),
            ..Default::default()
        },
        observed_runtime: ObservedRuntimeFacts {
            job_name: Some("sandbox-job-a68ab421".into()),
            pod_uid: Some("af7316c2-e003-4110-b9f3-1117992cf4e3".into()),
            pod_phase: Some("Succeeded".into()),
            container_id: Some("containerd://eeaacc79".into()),
            container_image_digest: Some(IMG.into()),
            exit_code: Some(0),
            observed_runtime_class_name: Some("gvisor".into()),
            observed_run_as_non_root: Some(true),
            observed_run_as_user: Some(65534),
            observed_read_only_root_filesystem: Some(true),
            observed_seccomp_profile: Some("RuntimeDefault".into()),
            observed_capabilities_dropped: vec!["ALL".into()],
            host_runtime_handler_observed: Some("runsc".into()),
            ..Default::default()
        },
        verified_checks: VerifiedSandboxChecks::default(),
    }
}

fn eval(a: &SandboxAttestation) -> VerifiedSandboxChecks {
    a.evaluate_verification(Some("sandbox-job-a68ab421"), 600)
}

fn assert_unverified(a: SandboxAttestation, needle: &str) {
    let v = eval(&a);
    assert_eq!(v.verification_status, "UNVERIFIED");
    assert!(
        v.failures.iter().any(|f| f.contains(needle)),
        "expected failure containing '{needle}', got {:?}",
        v.failures
    );
}

#[test]
fn test_attestation_fully_corroborated_is_verified() {
    let v = eval(&fully_observed());
    assert_eq!(v.verification_status, "VERIFIED", "{:?}", v.failures);
    assert!(v.effective_runtime_is_gvisor);
}

#[test]
fn test_sandbox_attestation_distinguishes_requested_spec_from_observed_runtime() {
    let mut a = fully_observed();
    a.observed_runtime.host_runtime_handler_observed = None;
    let json = serde_json::to_value(&a).unwrap();
    assert_eq!(json["requested_spec"]["runtime_handler"], "runsc");
    assert!(json["observed_runtime"]["host_runtime_handler_observed"].is_null());
    // Requesting gVisor must not be enough to verify it.
    assert_unverified(a, "Runtime observation unavailable");
}

#[test]
fn test_attestation_negative_cases_prevent_verified() {
    let mut a = fully_observed();
    a.observed_runtime.pod_uid = None;
    assert_unverified(a, "Missing observed pod_uid");
    let mut a = fully_observed();
    a.observed_runtime.container_id = None;
    assert_unverified(a, "Missing observed container_id");
    let mut a = fully_observed();
    a.observed_runtime.container_image_digest =
        Some("docker.io/library/rust@sha256:deadbeef".into());
    assert_unverified(a, "Unexpected image digest");
    let mut a = fully_observed();
    a.observed_runtime.observed_runtime_class_name = Some("runc".into());
    assert_unverified(a, "RuntimeClass mismatch");
    let mut a = fully_observed();
    a.observed_runtime.host_runtime_handler_observed = Some("runc".into());
    assert_unverified(a, "Runtime handler mismatch");
    let mut a = fully_observed();
    a.observed_runtime.exit_code = Some(1);
    a.observed_runtime.pod_phase = Some("Failed".into());
    assert_unverified(a, "Container termination failure");
    let mut a = fully_observed();
    a.observed_runtime.host_runtime_handler_observed = None;
    assert_unverified(a, "Runtime observation unavailable");
    let mut a = fully_observed();
    a.observed_at = Some(chrono::Utc::now() - chrono::Duration::hours(2));
    assert_unverified(a, "Stale attestation");
    let mut a = fully_observed();
    a.observed_runtime.job_name = Some("sandbox-job-other".into());
    a.job_name = None;
    assert_unverified(a, "Job correlation mismatch");
    let mut a = fully_observed();
    a.observed_runtime.observed_read_only_root_filesystem = Some(false);
    assert_unverified(a, "Read-only rootfs mismatch");
}

#[test]
fn test_launch_sandbox_pod_requires_gvisor_and_full_hardened_policy() {
    let job_name = "test-sandbox-01";
    let cmd = "python3 -c 'print(1)'";

    let job_spec =
        build_sandbox_job_spec(job_name, cmd, true, "factory-sandboxes", "python").unwrap();

    let spec = job_spec.get("spec").expect("Job spec must exist");
    assert_eq!(spec["ttlSecondsAfterFinished"], 300);
    assert_eq!(spec["activeDeadlineSeconds"], 60);
    assert_eq!(spec["backoffLimit"], 0);

    let template_spec = spec
        .get("template")
        .and_then(|t| t.get("spec"))
        .expect("Pod template spec must exist");

    assert_eq!(template_spec["runtimeClassName"], "gvisor");
    assert_eq!(template_spec["automountServiceAccountToken"], false);
    assert_eq!(template_spec["securityContext"]["runAsNonRoot"], true);
    assert_eq!(template_spec["securityContext"]["runAsUser"], 65534);
    assert_eq!(template_spec["securityContext"]["runAsGroup"], 65534);
    assert_eq!(
        template_spec["securityContext"]["seccompProfile"]["type"],
        "RuntimeDefault"
    );

    let container = &template_spec["containers"][0];
    assert_eq!(
        container["securityContext"]["allowPrivilegeEscalation"],
        false
    );
    assert_eq!(container["securityContext"]["readOnlyRootFilesystem"], true);
    assert_eq!(
        container["securityContext"]["capabilities"]["drop"][0],
        "ALL"
    );
    assert_eq!(container["resources"]["limits"]["memory"], "512Mi");
    assert_eq!(container["resources"]["limits"]["cpu"], "500m");
    assert_eq!(
        container["resources"]["limits"]["ephemeral-storage"],
        "200Mi"
    );

    // Must fail closed when untrusted workload attempts to bypass gVisor
    let non_gvisor_res =
        build_sandbox_job_spec(job_name, cmd, false, "factory-sandboxes", "python");
    assert!(
        non_gvisor_res.is_err(),
        "Untrusted code execution MUST reject disabling gVisor across all environments"
    );
    // Must fail closed if default namespace is used
    assert!(build_sandbox_job_spec(job_name, cmd, true, "default", "python").is_err());
    // Must fail closed on empty command
    assert!(build_sandbox_job_spec(job_name, "   ", true, "factory-sandboxes", "python").is_err());

    // Must use rust image for rust language
    let rust_spec =
        build_sandbox_job_spec(job_name, "cargo test", true, "factory-sandboxes", "rust").unwrap();
    let rust_image = rust_spec["spec"]["template"]["spec"]["containers"][0]["image"]
        .as_str()
        .unwrap();
    assert!(
        rust_image.contains("rust")
            && (rust_image.contains("1.85-slim") || rust_image.contains("sha256:")),
        "Expected rust immutable or versioned image, got: {}",
        rust_image
    );
}

#[test]
fn test_dual_sandbox_profiles_micro_and_compilation() {
    use factory_mcp_server::tools::launch_sandbox_pod::{
        SandboxProfile, build_sandbox_job_spec_with_profile,
    };

    let micro = build_sandbox_job_spec_with_profile(
        "micro-job",
        "echo ok",
        true,
        "factory-sandboxes",
        "python",
        SandboxProfile::MicroSandbox,
    )
    .expect("micro-sandbox spec should build");

    assert_eq!(
        micro["metadata"]["labels"]["darkgravity.io/sandbox-profile"],
        "micro-sandbox"
    );
    assert_eq!(
        micro["spec"]["template"]["metadata"]["labels"]["darkgravity.io/sandbox-profile"],
        "micro-sandbox"
    );
    assert_eq!(micro["spec"]["ttlSecondsAfterFinished"], 60);
    assert_eq!(micro["spec"]["activeDeadlineSeconds"], 60);
    assert_eq!(
        micro["spec"]["template"]["spec"]["containers"][0]["resources"]["limits"]["memory"],
        "30Mi"
    );
    assert_eq!(
        micro["spec"]["template"]["spec"]["containers"][0]["resources"]["limits"]["cpu"],
        "250m"
    );

    let comp = build_sandbox_job_spec_with_profile(
        "comp-job",
        "cargo test",
        true,
        "factory-sandboxes",
        "rust",
        SandboxProfile::CompilationSandbox,
    )
    .expect("compilation-sandbox spec should build");

    assert_eq!(
        comp["metadata"]["labels"]["darkgravity.io/sandbox-profile"],
        "compilation-sandbox"
    );
    assert_eq!(
        comp["spec"]["template"]["metadata"]["labels"]["darkgravity.io/sandbox-profile"],
        "compilation-sandbox"
    );
    assert_eq!(comp["spec"]["ttlSecondsAfterFinished"], 300);
    assert_eq!(comp["spec"]["activeDeadlineSeconds"], 300);
    assert_eq!(
        comp["spec"]["template"]["spec"]["containers"][0]["resources"]["limits"]["memory"],
        "512Mi"
    );
    assert_eq!(
        comp["spec"]["template"]["spec"]["containers"][0]["resources"]["limits"]["cpu"],
        "500m"
    );
    assert_eq!(
        comp["spec"]["template"]["metadata"]["labels"]["darkgravity.io/network-mode"],
        "offline"
    );
    assert_eq!(
        micro["spec"]["template"]["metadata"]["labels"]["darkgravity.io/network-mode"],
        "offline"
    );

    let large = build_sandbox_job_spec_with_profile(
        "large-job",
        "cargo test --offline",
        true,
        "factory-sandboxes",
        "rust",
        SandboxProfile::LargeBuildSandbox,
    )
    .expect("large-build-sandbox spec should build");

    assert_eq!(
        large["metadata"]["labels"]["darkgravity.io/sandbox-profile"],
        "large-build-sandbox"
    );
    assert_eq!(
        large["spec"]["template"]["metadata"]["labels"]["darkgravity.io/network-mode"],
        "offline"
    );
    assert_eq!(large["spec"]["activeDeadlineSeconds"], 900);
    assert_eq!(
        large["spec"]["template"]["spec"]["containers"][0]["resources"]["limits"]["memory"],
        "8Gi"
    );
    assert_eq!(
        large["spec"]["template"]["spec"]["containers"][0]["resources"]["limits"]["cpu"],
        "4000m"
    );
    assert_eq!(
        large["spec"]["template"]["spec"]["containers"][0]["resources"]["limits"]["ephemeral-storage"],
        "20Gi"
    );
}

#[test]
fn test_hydrator_and_offline_workspace_job_specs() {
    use factory_mcp_server::sandbox::SandboxWorkspaceSpec;
    use factory_mcp_server::tools::launch_sandbox_pod::{
        build_hydrator_job_spec, build_offline_workspace_job_spec, build_workspace_pvc_spec,
    };

    let pvc = build_workspace_pvc_spec("sandbox-ws-1234", "factory-sandboxes");
    assert_eq!(pvc["kind"], "PersistentVolumeClaim");
    assert_eq!(pvc["metadata"]["namespace"], "factory-sandboxes");

    let ws = SandboxWorkspaceSpec {
        workspace_url: "https://minio.local/ws.tar.zst?sig=abc".to_string(),
        workspace_sha256: "deadbeef".to_string(),
        cache_url: Some("https://minio.local/cache.tar.zst?sig=xyz".to_string()),
        cache_sha256: Some("cafebabe".to_string()),
        cache_lang: Some("rust".to_string()),
    };
    let hydrator = build_hydrator_job_spec(
        "sandbox-hydrate-1234",
        "sandbox-ws-1234",
        "factory-sandboxes",
        &ws,
    )
    .expect("hydrator spec should build");
    assert_eq!(
        hydrator["spec"]["template"]["metadata"]["labels"]["darkgravity.io/network-mode"],
        "cache-hydrate"
    );
    assert_eq!(
        hydrator["spec"]["template"]["spec"]["runtimeClassName"],
        "gvisor"
    );
    assert_eq!(
        hydrator["spec"]["template"]["spec"]["automountServiceAccountToken"],
        false
    );
    let h_mounts = hydrator["spec"]["template"]["spec"]["containers"][0]["volumeMounts"]
        .as_array()
        .unwrap();
    assert!(h_mounts.iter().any(|m| m["mountPath"] == "/workspace"));
    assert!(h_mounts.iter().any(|m| m["mountPath"] == "/etc/minio-ca"));

    let offline = build_offline_workspace_job_spec(
        "sandbox-job-1234",
        "sandbox-ws-1234",
        "cargo test --offline",
        true,
        "factory-sandboxes",
        "rust",
    )
    .expect("offline workspace job spec should build");
    assert_eq!(
        offline["spec"]["template"]["metadata"]["labels"]["darkgravity.io/network-mode"],
        "offline"
    );
    assert_eq!(
        offline["spec"]["template"]["spec"]["runtimeClassName"],
        "gvisor"
    );
    assert_eq!(
        offline["spec"]["template"]["spec"]["securityContext"]["fsGroup"],
        65534
    );
    let env = offline["spec"]["template"]["spec"]["containers"][0]["env"]
        .as_array()
        .unwrap();
    assert!(
        env.iter()
            .any(|e| e["name"] == "CARGO_NET_OFFLINE" && e["value"] == "true")
    );
    let args = offline["spec"]["template"]["spec"]["containers"][0]["args"][0]
        .as_str()
        .unwrap();
    assert!(args.contains("CARGO_HOME=/workspace/cache/cargo-home"));
    assert!(args.contains("cd /workspace/repo"));
}

#[tokio::test]
async fn test_cri_attestor_client_runsc_verified_and_runc_or_error_unverified() {
    use factory_mcp_server::tools::launch_sandbox_pod::fetch_cri_runtime_handler;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;

    let uid_runsc = "11111111-1111-1111-1111-111111111111";
    let uid_runc = "22222222-2222-2222-2222-222222222222";
    let uid_missing = "33333333-3333-3333-3333-333333333333";

    Mock::given(method("GET"))
        .and(path("/v1/attest/sandboxes"))
        .and(header("authorization", "Bearer tok-123"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": [
                {
                    "pod_uid": uid_runsc,
                    "pod_sandbox_id": "sb-runsc",
                    "runtime_handler": "runsc",
                    "state": "SANDBOX_READY"
                },
                {
                    "pod_uid": uid_runc,
                    "runtime_handler": "runc"
                }
            ]
        })))
        .mount(&server)
        .await;

    let ok_runsc = fetch_cri_runtime_handler(&server.uri(), Some("tok-123"), uid_runsc)
        .await
        .expect("runsc response should parse");
    let mut a = fully_observed();
    a.observed_runtime.host_runtime_handler_observed = Some(ok_runsc.runtime_handler);
    let checks = eval(&a);
    assert_eq!(checks.verification_status, "VERIFIED");
    assert!(checks.effective_runtime_is_gvisor);

    let ok_runc = fetch_cri_runtime_handler(&server.uri(), Some("tok-123"), uid_runc)
        .await
        .expect("runc response should parse");
    let mut b = fully_observed();
    b.observed_runtime.host_runtime_handler_observed = Some(ok_runc.runtime_handler);
    assert_unverified(b, "Runtime handler mismatch");

    assert!(
        fetch_cri_runtime_handler(&server.uri(), Some("tok-123"), uid_missing)
            .await
            .is_none()
    );
    assert!(
        fetch_cri_runtime_handler(&server.uri(), Some("wrong-token"), uid_runsc)
            .await
            .is_none()
    );
    assert!(
        fetch_cri_runtime_handler(&server.uri(), None, uid_runsc)
            .await
            .is_none()
    );
    assert!(
        fetch_cri_runtime_handler("", Some("tok-123"), uid_runsc)
            .await
            .is_none()
    );
    assert!(
        fetch_cri_runtime_handler(&server.uri(), Some("tok-123"), "   ")
            .await
            .is_none()
    );
    let mut c = fully_observed();
    c.observed_runtime.host_runtime_handler_observed = None;
    assert_unverified(c, "Runtime observation unavailable");
}
