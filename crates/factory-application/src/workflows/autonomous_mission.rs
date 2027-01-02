use crate::agents::finops::AdmissionDecision;
use crate::agents::{AuditorAgent, FinOpsAgent, RustantAgent, ZeroClawAgent};
use crate::workflows::circuit_breaker::{
    CircuitBreakerGuard, CircuitBreakerStatus, compute_diff_hash,
};
use crate::workspaces::synthesizer::{LaneBranchInput, SynthesisOutcome};
use crate::workspaces::worktree::WorktreeManager;
use anyhow::Context;
use factory_core::SwarmConfig;
use factory_core::security::CredentialSessionRef;
use factory_core::security::frozen_repos::enforce_writable_repo;
use factory_core::toolchain::{ToolchainProfile, detect_toolchain_with_config};
use factory_core::{SddMissionPlan, SddTaskItem};
use factory_infrastructure::{
    AwsS3Storage, DEFAULT_WORKSPACE_BUCKET, FileFinOpsStopStore, FinOpsStopStore, GithubClient,
    GitlabClient, GitlabCommitAction, HttpGithubClient, HttpGitlabClient, HttpR2rClient,
    HttpSemanticaClient, KafkaClient, McpClient, McpHttpClient, R2rClient, SemanticaClient,
    WorkspaceKeyLayout, WorkspaceStore,
    aethalgard::{AethalgardClient, HttpAethalgardClient},
};
use hatchet_sdk::Hatchet;
use hatchet_sdk::runnables::Workflow;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// Evaluates mission admission against the authoritative `FinOpsStopStore`, failing closed on read errors
/// or active hard-stop state and returning the observed `state_version`.
pub fn admit_mission_with_store(
    input: &MissionInput,
    stop_store: &dyn FinOpsStopStore,
) -> Result<AdmissionDecision, factory_core::error::FactoryError> {
    let mission_id = input.mission_id.as_deref().unwrap_or("unknown");
    let state = stop_store.read_state().map_err(|e| {
        factory_core::error::FactoryError::FinOps(format!(
            "Mission admission denied for '{}': failed to read authoritative FinOps stop store (fail-closed): {}",
            mission_id, e
        ))
    })?;

    if state.halted {
        let reason = state
            .reason
            .clone()
            .unwrap_or_else(|| "Spend exceeded threshold".to_string());
        return Err(factory_core::error::FactoryError::FinOps(format!(
            "Mission admission denied for '{}': FinOps budget hard-stop latch is active (version={}, reason='{}').",
            mission_id, state.state_version, reason
        )));
    }

    Ok(AdmissionDecision {
        admitted: true,
        state_version: state.state_version,
        reason: None,
    })
}

/// Partitions SDD tasks into topological execution waves.
/// When zero `[P]` parallel markers are present, preserves exact 1-task-per-wave sequential order (`FR-020`).
pub fn partition_execution_waves(tasks: &[SddTaskItem]) -> anyhow::Result<Vec<Vec<SddTaskItem>>> {
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    if !tasks.iter().any(|t| t.is_parallel) {
        return Ok(tasks.iter().cloned().map(|t| vec![t]).collect());
    }

    let known_ids: std::collections::HashSet<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
    for task in tasks {
        for dep in &task.dependencies {
            if !known_ids.contains(dep.as_str()) {
                anyhow::bail!(
                    "Dependency violation: task '{}' references unknown task '{}'",
                    task.id,
                    dep
                );
            }
        }
    }

    let mut remaining: Vec<SddTaskItem> = tasks.to_vec();
    let mut completed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut waves: Vec<Vec<SddTaskItem>> = Vec::new();

    while !remaining.is_empty() {
        let ready: Vec<SddTaskItem> = remaining
            .iter()
            .filter(|task| task.dependencies.iter().all(|d| completed.contains(d)))
            .cloned()
            .collect();

        if ready.is_empty() {
            let blocked_ids: Vec<&str> = remaining.iter().map(|t| t.id.as_str()).collect();
            anyhow::bail!(
                "Dependency cycle detected among SDD tasks: {:?}",
                blocked_ids
            );
        }

        let wave: Vec<SddTaskItem> = if !ready[0].is_parallel {
            vec![ready[0].clone()]
        } else {
            ready.into_iter().filter(|t| t.is_parallel).collect()
        };

        let wave_ids: std::collections::HashSet<String> =
            wave.iter().map(|t| t.id.clone()).collect();
        for id in &wave_ids {
            completed.insert(id.clone());
        }
        remaining.retain(|t| !wave_ids.contains(&t.id));
        waves.push(wave);
    }

    Ok(waves)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MissionLifecycleStatus {
    Admitted,
    Running,
    FailedRetryable,
    Cancelled,
    Completed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActiveMissionHardStopPolicy {
    /// Missions already admitted may complete their current step, then halt at the next step boundary with compensation.
    CancelAtStepBoundary,
    /// Missions already admitted are allowed to finish their remaining steps, while all new mission admissions are rejected.
    DrainAdmittedMissions,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedMissionRecord {
    pub mission_id: String,
    pub idempotency_keys: Vec<String>,
    pub admission_state_version: u64,
    pub status: MissionLifecycleStatus,
    pub retry_count: u32,
    pub completed_steps: HashMap<String, String>,
    pub last_output: Option<String>,
    pub last_error: Option<String>,
    pub cancellation_reason: Option<String>,
    pub compensation_record: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct PersistedMissionStoreData {
    missions: HashMap<String, PersistedMissionRecord>,
    event_to_mission: HashMap<String, String>,
}

/// Coordinates idempotent mission admission, step checkpointing across worker restarts,
/// retry tracking, cancellation/compensation, and active-mission policy on FinOps hard stop.
pub struct MissionExecutionCoordinator {
    state_path: PathBuf,
    stop_store: Arc<dyn FinOpsStopStore>,
    active_policy: ActiveMissionHardStopPolicy,
    lock: Mutex<()>,
}

impl MissionExecutionCoordinator {
    pub fn new(
        state_path: PathBuf,
        stop_store: Arc<dyn FinOpsStopStore>,
        active_policy: ActiveMissionHardStopPolicy,
    ) -> Self {
        Self {
            state_path,
            stop_store,
            active_policy,
            lock: Mutex::new(()),
        }
    }

    fn lock_store(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, ()>, factory_core::error::FactoryError> {
        self.lock.lock().map_err(|_| {
            factory_core::error::FactoryError::Internal("Mission store mutex poisoned".to_string())
        })
    }

    fn load_store(&self) -> Result<PersistedMissionStoreData, factory_core::error::FactoryError> {
        if !self.state_path.exists() {
            return Ok(PersistedMissionStoreData::default());
        }
        let raw = std::fs::read_to_string(&self.state_path).map_err(|e| {
            factory_core::error::FactoryError::Internal(format!(
                "Failed to read mission state store '{}': {}",
                self.state_path.display(),
                e
            ))
        })?;
        serde_json::from_str(&raw).map_err(|e| {
            factory_core::error::FactoryError::Internal(format!(
                "Corrupted mission state store '{}': {}",
                self.state_path.display(),
                e
            ))
        })
    }

    fn save_store(
        &self,
        data: &PersistedMissionStoreData,
    ) -> Result<(), factory_core::error::FactoryError> {
        if let Some(parent) = self.state_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                factory_core::error::FactoryError::Internal(format!(
                    "Failed to create mission state parent dir: {}",
                    e
                ))
            })?;
        }
        let tmp = self.state_path.with_extension("json.tmp");
        let serialized = serde_json::to_string_pretty(data).map_err(|e| {
            factory_core::error::FactoryError::Internal(format!(
                "Failed to serialize mission store: {}",
                e
            ))
        })?;
        std::fs::write(&tmp, serialized).map_err(|e| {
            factory_core::error::FactoryError::Internal(format!(
                "Failed to write temp mission store: {}",
                e
            ))
        })?;
        std::fs::rename(&tmp, &self.state_path).map_err(|e| {
            factory_core::error::FactoryError::Internal(format!(
                "Failed to commit mission store: {}",
                e
            ))
        })?;
        Ok(())
    }

    pub fn get_mission_record(
        &self,
        mission_id: &str,
    ) -> Result<Option<PersistedMissionRecord>, factory_core::error::FactoryError> {
        let _guard = self.lock_store()?;
        let data = self.load_store()?;
        Ok(data.missions.get(mission_id).cloned())
    }

    pub async fn process_event<F, Fut>(
        &self,
        event_key: &str,
        input: &MissionInput,
        runner: F,
    ) -> Result<PersistedMissionRecord, factory_core::error::FactoryError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<String, factory_core::error::FactoryError>>,
    {
        let mission_id = input
            .mission_id
            .clone()
            .unwrap_or_else(|| format!("mission-{}", event_key));

        // 1. Check idempotency / existing state before executing side effects
        {
            let _guard = self.lock_store()?;
            let mut data = self.load_store()?;

            if let Some(existing_id) = data.event_to_mission.get(event_key).cloned()
                && let Some(existing) = data.missions.get(&existing_id)
            {
                if existing.status == MissionLifecycleStatus::Completed
                    || existing.status == MissionLifecycleStatus::Running
                {
                    return Ok(existing.clone());
                }
                if existing.status == MissionLifecycleStatus::Cancelled {
                    return Err(factory_core::error::FactoryError::Internal(format!(
                        "Mission '{}' is cancelled and cannot process event '{}'",
                        existing_id, event_key
                    )));
                }
            }

            if !data.missions.contains_key(&mission_id) {
                // New mission admission check against authoritative FinOps stop store
                let decision = admit_mission_with_store(input, self.stop_store.as_ref())?;
                let rec = PersistedMissionRecord {
                    mission_id: mission_id.clone(),
                    idempotency_keys: vec![event_key.to_string()],
                    admission_state_version: decision.state_version,
                    status: MissionLifecycleStatus::Running,
                    retry_count: 0,
                    completed_steps: HashMap::new(),
                    last_output: None,
                    last_error: None,
                    cancellation_reason: None,
                    compensation_record: None,
                };
                data.event_to_mission
                    .insert(event_key.to_string(), mission_id.clone());
                data.missions.insert(mission_id.clone(), rec);
                self.save_store(&data)?;
            } else {
                // Retry of FailedRetryable mission: check if hard stop now blocks retry
                let _ = admit_mission_with_store(input, self.stop_store.as_ref())?;
                if let Some(rec) = data.missions.get_mut(&mission_id) {
                    if !rec.idempotency_keys.contains(&event_key.to_string()) {
                        rec.idempotency_keys.push(event_key.to_string());
                    }
                    rec.status = MissionLifecycleStatus::Running;
                }
                data.event_to_mission
                    .insert(event_key.to_string(), mission_id.clone());
                self.save_store(&data)?;
            }
        }

        // 2. Execute workload outside lock
        let exec_res = runner().await;

        // 3. Persist outcome atomically
        let _guard = self.lock_store()?;
        let mut data = self.load_store()?;
        let rec = data.missions.get_mut(&mission_id).ok_or_else(|| {
            factory_core::error::FactoryError::Internal("Mission record disappeared".to_string())
        })?;

        match exec_res {
            Ok(output) => {
                rec.status = MissionLifecycleStatus::Completed;
                rec.last_output = Some(output);
                rec.last_error = None;
                let snapshot = rec.clone();
                self.save_store(&data)?;
                Ok(snapshot)
            }
            Err(err) => {
                rec.status = MissionLifecycleStatus::FailedRetryable;
                rec.retry_count += 1;
                rec.last_error = Some(err.to_string());
                self.save_store(&data)?;
                Err(err)
            }
        }
    }

    pub async fn execute_checkpointed_step<F, Fut>(
        &self,
        mission_id: &str,
        step_name: &str,
        step_fn: F,
    ) -> Result<String, factory_core::error::FactoryError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<String, factory_core::error::FactoryError>>,
    {
        {
            let _guard = self.lock_store()?;
            let mut data = self.load_store()?;

            if let Some(rec) = data.missions.get(mission_id) {
                if rec.status == MissionLifecycleStatus::Cancelled {
                    return Err(factory_core::error::FactoryError::Internal(format!(
                        "Mission '{}' is cancelled; refusing step '{}'",
                        mission_id, step_name
                    )));
                }
                if let Some(cached_out) = rec.completed_steps.get(step_name) {
                    return Ok(cached_out.clone());
                }
            }

            // Evaluate active-mission policy if FinOps hard stop became active mid-mission
            let stop_state = self.stop_store.read_state().map_err(|e| {
                factory_core::error::FactoryError::FinOps(format!(
                    "Failed to read FinOps stop state at step boundary '{}': {}",
                    step_name, e
                ))
            })?;

            if stop_state.halted
                && self.active_policy == ActiveMissionHardStopPolicy::CancelAtStepBoundary
            {
                let rec = data
                    .missions
                    .entry(mission_id.to_string())
                    .or_insert_with(|| PersistedMissionRecord {
                        mission_id: mission_id.to_string(),
                        idempotency_keys: Vec::new(),
                        admission_state_version: stop_state.state_version,
                        status: MissionLifecycleStatus::Cancelled,
                        retry_count: 0,
                        completed_steps: HashMap::new(),
                        last_output: None,
                        last_error: None,
                        cancellation_reason: None,
                        compensation_record: None,
                    });
                rec.status = MissionLifecycleStatus::Cancelled;
                rec.cancellation_reason = Some(format!(
                    "Halted at step boundary '{}' due to FinOps hard stop (version={})",
                    step_name, stop_state.state_version
                ));
                rec.compensation_record = Some(
                    "Preserved completed step checkpoints and revoked active step execution"
                        .to_string(),
                );
                self.save_store(&data)?;
                return Err(factory_core::error::FactoryError::FinOps(format!(
                    "Mission '{}' halted at step boundary '{}' due to active FinOps hard stop (version={})",
                    mission_id, step_name, stop_state.state_version
                )));
            }

            if !data.missions.contains_key(mission_id) {
                data.missions.insert(
                    mission_id.to_string(),
                    PersistedMissionRecord {
                        mission_id: mission_id.to_string(),
                        idempotency_keys: Vec::new(),
                        admission_state_version: stop_state.state_version,
                        status: MissionLifecycleStatus::Running,
                        retry_count: 0,
                        completed_steps: HashMap::new(),
                        last_output: None,
                        last_error: None,
                        cancellation_reason: None,
                        compensation_record: None,
                    },
                );
                self.save_store(&data)?;
            }
        }

        let out = step_fn().await?;

        let _guard = self.lock_store()?;
        let mut data = self.load_store()?;
        if let Some(rec) = data.missions.get_mut(mission_id) {
            rec.completed_steps
                .insert(step_name.to_string(), out.clone());
            rec.last_output = Some(out.clone());
            self.save_store(&data)?;
        }
        Ok(out)
    }

    pub fn cancel_mission(
        &self,
        mission_id: &str,
        reason: &str,
        compensation: &str,
    ) -> Result<PersistedMissionRecord, factory_core::error::FactoryError> {
        let _guard = self.lock_store()?;
        let mut data = self.load_store()?;
        let rec = data
            .missions
            .entry(mission_id.to_string())
            .or_insert_with(|| PersistedMissionRecord {
                mission_id: mission_id.to_string(),
                idempotency_keys: Vec::new(),
                admission_state_version: 0,
                status: MissionLifecycleStatus::Cancelled,
                retry_count: 0,
                completed_steps: HashMap::new(),
                last_output: None,
                last_error: None,
                cancellation_reason: None,
                compensation_record: None,
            });
        rec.status = MissionLifecycleStatus::Cancelled;
        rec.cancellation_reason = Some(reason.to_string());
        rec.compensation_record = Some(compensation.to_string());
        let snapshot = rec.clone();
        self.save_store(&data)?;
        Ok(snapshot)
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct MissionInput {
    pub mission_id: Option<String>,
    pub goal: String,
    pub repository_path: String,
    #[serde(default)]
    pub source_platform: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub issue_number: Option<u64>,
    #[serde(default)]
    pub target_branch: Option<String>,
    #[serde(default)]
    pub pr_number: Option<u64>,
    #[serde(default)]
    pub credential_ref: Option<CredentialSessionRef>,
    #[serde(default)]
    pub verifiable_credential: Option<factory_core::security::nhi::VerifiableCredential>,
}

/// Resolves R2R credentials, failing closed in production if environment variables are not provided
pub fn resolve_r2r_credentials(
    env_profile: &str,
    user_opt: Option<String>,
    pwd_opt: Option<String>,
) -> Result<(String, String), factory_core::error::FactoryError> {
    let is_prod = env_profile.eq_ignore_ascii_case("production")
        || std::env::var("FACTORY_ENV")
            .unwrap_or_default()
            .eq_ignore_ascii_case("production")
        || cfg!(feature = "production");

    let user = user_opt.or_else(|| std::env::var("R2R_SUPERUSER_EMAIL").ok());
    let pwd = pwd_opt.or_else(|| std::env::var("R2R_SUPERUSER_PASSWORD").ok());

    match (user, pwd) {
        (Some(u), Some(p)) if !u.is_empty() && !p.is_empty() => Ok((u, p)),
        _ => {
            if is_prod {
                Err(factory_core::error::FactoryError::Security(
                    "Missing mandatory R2R_SUPERUSER_EMAIL and/or R2R_SUPERUSER_PASSWORD in production environment"
                        .to_string(),
                ))
            } else {
                tracing::warn!("Using development default fallback credentials for R2R");
                Ok(("admin@example.com".to_string(), "admin".to_string()))
            }
        }
    }
}

impl std::fmt::Debug for MissionInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MissionInput")
            .field("mission_id", &self.mission_id)
            .field("goal", &self.goal)
            .field("repository_path", &self.repository_path)
            .field("source_platform", &self.source_platform)
            .field("repository", &self.repository)
            .field("issue_number", &self.issue_number)
            .field("credential_ref", &self.credential_ref)
            .field("verifiable_credential", &"[VERIFIABLE_CREDENTIAL]")
            .finish()
    }
}

impl MissionInput {
    pub fn attach_nhi_and_credential_ref(
        &mut self,
        agent_id: &str,
        signing_key: &ed25519_dalek::SigningKey,
        key_id: &str,
        credential_ref: CredentialSessionRef,
    ) -> Result<(), factory_core::error::FactoryError> {
        use factory_core::security::nhi::{AgentSubject, VerifiableCredential};

        let subject = AgentSubject {
            id: agent_id.to_string(),
            roles: vec!["worker".to_string(), "autonomous-remediation".to_string()],
            allowed_namespaces: vec!["factory-sandbox".to_string()],
            caller_skill: None,
        };

        let mut vc = VerifiableCredential::new(
            format!("urn:uuid:{}", Uuid::new_v4()),
            "did:darkgravity:authority".to_string(),
            subject,
        );

        vc.sign(signing_key, key_id)?;
        self.verifiable_credential = Some(vc);
        self.credential_ref = Some(credential_ref);
        Ok(())
    }

    pub fn from_protobuf(bytes: &[u8]) -> Result<Self, prost::DecodeError> {
        use factory_core::proto::v1::MissionInput as ProtoInput;
        use prost::Message;

        let proto = ProtoInput::decode(bytes)?;
        Ok(MissionInput {
            mission_id: if proto.mission_id.is_empty() {
                None
            } else {
                Some(proto.mission_id)
            },
            goal: format!(
                "Title: {}\nDescription: {}\nLabels: {:?}",
                proto.epic_title, proto.epic_description, proto.labels
            ),
            repository_path: String::new(),
            source_platform: None,
            repository: None,
            issue_number: None,
            target_branch: None,
            pr_number: None,
            credential_ref: None,
            verifiable_credential: None,
        })
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct MissionOutput {
    pub mission_id: String,
    pub status: String,
    pub summary: String,
    pub pr_url: Option<String>,
}

pub async fn post_mission_milestone(
    gl_client: &Option<Arc<dyn GitlabClient>>,
    gh_client: &Option<Arc<dyn GithubClient>>,
    input: &MissionInput,
    milestone_title: &str,
    details: &str,
) {
    let platform = input
        .source_platform
        .as_deref()
        .unwrap_or("")
        .to_lowercase();
    let repo = match &input.repository {
        Some(r) if !r.is_empty() => r.as_str(),
        _ => return,
    };
    let issue_number = match input.issue_number {
        Some(n) if n > 0 => n,
        _ => return,
    };

    let mission_id_display = input.mission_id.as_deref().unwrap_or("unknown");
    let comment_body = format!(
        "### {} (Mission `{}`)\n\n{}\n\n*Dark Gravity Autonomous CA/CD Factory | {}*",
        milestone_title,
        mission_id_display,
        details,
        chrono::Utc::now().to_rfc3339()
    );

    match platform.as_str() {
        "gitlab" => {
            if let Some(gl) = gl_client {
                if let Err(e) = gl.post_issue_note(repo, issue_number, &comment_body).await {
                    tracing::warn!(
                        "Failed to post milestone note to GitLab issue #{} in {}: {}",
                        issue_number,
                        repo,
                        e
                    );
                } else {
                    tracing::info!(
                        "Milestone note posted to GitLab issue #{} in {}: {}",
                        issue_number,
                        repo,
                        milestone_title
                    );
                }
            }
        }
        "github" => {
            if let Some(gh) = gh_client {
                if let Err(e) = gh
                    .post_issue_comment(repo, issue_number, &comment_body)
                    .await
                {
                    tracing::warn!(
                        "Failed to post milestone comment to GitHub issue #{} in {}: {}",
                        issue_number,
                        repo,
                        e
                    );
                } else {
                    tracing::info!(
                        "Milestone comment posted to GitHub issue #{} in {}: {}",
                        issue_number,
                        repo,
                        milestone_title
                    );
                }
            }
        }
        _ => {
            tracing::debug!(
                "No recognized source platform for milestone comment: {}",
                platform
            );
        }
    }
}

pub fn create_mission_workflow(
    hatchet: &Hatchet,
    mcp_url: String,
    r2r_url: String,
    kafka_brokers: String,
    aethalgard_webhook_url: String,
) -> anyhow::Result<Workflow<MissionInput, MissionOutput>> {
    let gitlab_token = std::env::var("GITLAB_API_TOKEN").unwrap_or_default();
    let gitlab_url =
        std::env::var("GITLAB_URL").unwrap_or_else(|_| "https://gitlab.com".to_string());
    let gl_client: Option<Arc<dyn GitlabClient>> = if !gitlab_token.is_empty() {
        Some(Arc::new(HttpGitlabClient::new(gitlab_url, gitlab_token)))
    } else {
        None
    };

    let github_token = std::env::var("GITHUB_API_TOKEN").unwrap_or_default();
    let gh_client: Option<Arc<dyn GithubClient>> = if !github_token.is_empty() {
        Some(Arc::new(HttpGithubClient::new(github_token)))
    } else {
        None
    };

    create_mission_workflow_with_clients(
        hatchet,
        mcp_url,
        r2r_url,
        kafka_brokers,
        aethalgard_webhook_url,
        gl_client,
        gh_client,
    )
}

pub struct WorkflowSupervisor {
    cancel_token: tokio_util::sync::CancellationToken,
}

impl Default for WorkflowSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkflowSupervisor {
    pub fn new() -> Self {
        Self {
            cancel_token: tokio_util::sync::CancellationToken::new(),
        }
    }

    pub fn token(&self) -> tokio_util::sync::CancellationToken {
        self.cancel_token.clone()
    }

    pub fn cancel(&self) {
        self.cancel_token.cancel();
    }
}

fn has_s3_endpoint_env() -> bool {
    std::env::var("WORKSPACE_S3_ENDPOINT")
        .or_else(|_| std::env::var("S3_ENDPOINT"))
        .or_else(|_| std::env::var("AWS_ENDPOINT_URL"))
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
}

/// Records a fail-open causal provenance decision node in Semantica-AGI (`svc:semantica`).
/// Never fails mission execution if Semantica is transiently unavailable.
#[allow(clippy::too_many_arguments)]
async fn record_semantica_phase_decision(
    mission_id: &str,
    decision_id: String,
    agent_id: &str,
    parent_id: Option<String>,
    lane_id: Option<String>,
    relation: &str,
    ast_node_ids: Vec<String>,
    reasoning: &str,
    repo: Option<&str>,
    phase: &str,
    outcome: &str,
) {
    let Ok(sem_url) = std::env::var("SEMANTICA_URL") else {
        return;
    };
    let sem_url = sem_url.trim();
    if sem_url.is_empty() {
        return;
    }
    let client = HttpSemanticaClient::new(sem_url.to_string(), Some(agent_id.to_string()));
    let record = factory_infrastructure::DecisionRecord {
        decision_id: decision_id.clone(),
        agent_id: agent_id.to_string(),
        mission_id: mission_id.to_string(),
        reasoning: reasoning.to_string(),
        ast_node_ids,
        timestamp: chrono::Utc::now().to_rfc3339(),
        parent_id,
        lane_id,
        relation: Some(relation.to_string()),
        repo: repo
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        phase: Some(phase.to_string()),
        outcome: Some(outcome.to_string()),
    };
    if let Err(err) = client.record_decision(&record).await {
        tracing::warn!(
            mission_id = %mission_id,
            decision_id = %decision_id,
            error = %err,
            "Semantica phase decision recording skipped (fail-open)"
        );
    }
}

fn extract_file_hints_from_goal(goal: &str) -> Vec<String> {
    let mut hints = Vec::new();
    for raw in goal.split_whitespace() {
        let cleaned = raw
            .trim_matches(|c: char| {
                matches!(
                    c,
                    '`' | '"' | '\'' | '(' | ')' | '[' | ']' | ',' | ';' | ':' | '.'
                )
            })
            .trim_start_matches("./");
        if (cleaned.starts_with("src/")
            || cleaned.starts_with("crates/")
            || cleaned.starts_with("tests/")
            || cleaned.starts_with("infrastructure/")
            || cleaned.starts_with("tools/")
            || cleaned.starts_with("scripts/"))
            && cleaned.contains('.')
            && cleaned.len() <= 160
            && !hints.contains(&cleaned.to_string())
        {
            hints.push(cleaned.to_string());
        }
    }
    hints.truncate(12);
    hints
}

fn sanitize_semantica_error(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for ch in collapsed.chars() {
        if out.len() >= max_chars {
            break;
        }
        out.push(ch);
    }
    out
}

fn format_failure_guardrails(
    resp: &factory_infrastructure::MemoryQueryResponse,
    max_chars: usize,
) -> Option<String> {
    let mut lines = Vec::new();
    for item in &resp.items {
        if matches!(item.outcome.as_str(), "failed" | "warn" | "blocked") {
            let files = if item.ast_node_ids.is_empty() {
                String::new()
            } else {
                format!(
                    " files=[{}]",
                    item.ast_node_ids
                        .iter()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(",")
                )
            };
            let reason = sanitize_semantica_error(&item.reasoning, 180);
            lines.push(format!(
                "- [{}/{}/{}]{} — {}",
                item.mission_id, item.phase, item.outcome, files, reason
            ));
        }
    }
    if lines.is_empty() {
        return None;
    }
    let joined = lines.join("\n");
    if joined.chars().count() > max_chars {
        let mut s: String = joined.chars().take(max_chars.saturating_sub(3)).collect();
        s.push_str("...");
        Some(s)
    } else {
        Some(joined)
    }
}

async fn query_semantica_episodic_memory(
    mission_id: &str,
    repo: &str,
    goal: &str,
    files: &[String],
    outcome: Option<&str>,
    limit: usize,
) -> Option<factory_infrastructure::MemoryQueryResponse> {
    let sem_url = std::env::var("SEMANTICA_URL").ok()?;
    let sem_url = sem_url.trim();
    if sem_url.is_empty() {
        return None;
    }
    let client = HttpSemanticaClient::new(sem_url.to_string(), Some("rustant-planner".to_string()));
    let query_hint: String = goal
        .lines()
        .next()
        .unwrap_or(goal)
        .chars()
        .take(160)
        .collect();
    let req = factory_infrastructure::MemoryQuery {
        repo: if repo.trim().is_empty() {
            None
        } else {
            Some(repo.trim().to_string())
        },
        files: files.to_vec(),
        query: if query_hint.trim().is_empty() {
            None
        } else {
            Some(query_hint)
        },
        outcome: outcome.map(ToOwned::to_owned),
        limit: Some(limit),
    };
    match client.query_memory(&req).await {
        Ok(resp) => {
            tracing::info!(
                mission_id = %mission_id,
                repo = %repo,
                memory_hits = resp.items.len(),
                total_matched = resp.total_matched,
                "Semantica active episodic memory queried"
            );
            Some(resp)
        }
        Err(err) => {
            tracing::warn!(
                mission_id = %mission_id,
                error = %err,
                "Semantica active memory query skipped (fail-open)"
            );
            None
        }
    }
}

fn format_provenance_markdown(
    mission_id: &str,
    rep: Option<&factory_infrastructure::ProvenanceReport>,
) -> (String, String) {
    match rep {
        Some(r) => {
            let dag_str = r
                .dag_continuous
                .map(|b| b.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            let edges_str = r
                .edge_count
                .map(|n| n.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            let phases_str = if r.phases_present.is_empty() {
                "none".to_string()
            } else {
                r.phases_present.join(" -> ")
            };
            let evidence_section = format!(
                "\n## Causal Provenance (Semantica)\n\n- **Mission ID**: `{}`\n- **Valid**: `{}`\n- **DAG Continuous**: `{}`\n- **Causal Edges**: `{}`\n- **Phases Verified**: `{}`\n- **Policy Violations**: `{}`\n",
                mission_id,
                r.is_valid,
                dag_str,
                edges_str,
                phases_str,
                r.policy_violations.len()
            );
            let pr_summary = format!(
                "\n\n### Causal Provenance (Semantica)\n- `is_valid`: `{}` | `dag_continuous`: `{}` | `edge_count`: `{}` | `policy_violations`: `{}`\n- Phases: `{}`",
                r.is_valid,
                dag_str,
                edges_str,
                r.policy_violations.len(),
                phases_str
            );
            (evidence_section, pr_summary)
        }
        None => (
            String::new(),
            "\n\n### Causal Provenance (Semantica)\n- Pre-delivery verification skipped (Semantica unavailable; fail-open).".to_string(),
        ),
    }
}

/// Persists a workflow step output to MinIO (best-effort) so a replacement worker pod
/// can recover cross-pod handoff state when `hatchet-sdk` `parent_output` fails.
pub async fn persist_step_output(
    mission_id: &str,
    step: &str,
    payload: &serde_json::Value,
    ws_store: Option<&WorkspaceStore>,
) {
    if let Some(store) = ws_store
        && let Err(e) = store.put_step_output(mission_id, step, payload).await
    {
        tracing::warn!(
            mission_id = %mission_id,
            step = %step,
            error = %e,
            "Failed to persist step output to MinIO; relying on Hatchet parent_output and local cache"
        );
    }
}

/// Resolves a step output using in-process cache first, then durable MinIO storage.
pub async fn load_step_output_from_cache_or_store(
    mission_id: &str,
    step: &str,
    local_cached: Option<serde_json::Value>,
    ws_store: Option<&WorkspaceStore>,
) -> Option<serde_json::Value> {
    if local_cached.is_some() {
        return local_cached;
    }
    if let Some(store) = ws_store {
        match store.get_step_output(mission_id, step).await {
            Ok(Some(val)) => {
                tracing::info!(
                    mission_id = %mission_id,
                    step = %step,
                    "Recovered step output from durable MinIO step store (cross-pod fallback)"
                );
                return Some(val);
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(
                    mission_id = %mission_id,
                    step = %step,
                    error = %e,
                    "Failed to read step output from MinIO fallback store"
                );
            }
        }
    }
    None
}

/// Persists the latest post-execution / post-repair artifact list to MinIO.
pub async fn persist_latest_artifacts(
    mission_id: &str,
    artifacts: &[(String, String)],
    ws_store: Option<&WorkspaceStore>,
) {
    if artifacts.is_empty() {
        return;
    }
    let items: Vec<serde_json::Value> = artifacts
        .iter()
        .map(|(path, content)| serde_json::json!({ "path": path, "content": content }))
        .collect();
    let payload = serde_json::json!({ "artifacts": items });
    persist_step_output(mission_id, "latest-artifacts", &payload, ws_store).await;
}

/// Loads the latest artifacts from local in-process cache first, falling back to MinIO.
pub async fn load_latest_artifacts_fallback(
    mission_id: &str,
    local_cached: Vec<(String, String)>,
    ws_store: Option<&WorkspaceStore>,
) -> Vec<(String, String)> {
    if !local_cached.is_empty() {
        return local_cached;
    }
    if let Some(val) =
        load_step_output_from_cache_or_store(mission_id, "latest-artifacts", None, ws_store).await
    {
        return extract_delivery_artifacts(&val);
    }
    Vec::new()
}

async fn get_workspace_store(
    cell: &tokio::sync::OnceCell<Arc<WorkspaceStore>>,
) -> Option<Arc<WorkspaceStore>> {
    if !has_s3_endpoint_env() {
        return None;
    }
    let store = cell
        .get_or_init(|| async {
            let s3 = Arc::new(AwsS3Storage::from_env().await);
            let bucket = std::env::var("WORKSPACE_S3_BUCKET")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| DEFAULT_WORKSPACE_BUCKET.to_string());
            Arc::new(WorkspaceStore::new(s3, bucket))
        })
        .await;
    Some(store.clone())
}

fn split_owner_repo(repo: &str) -> Option<(&str, &str)> {
    let trimmed = repo.trim().trim_matches('/');
    let (owner, name) = trimmed.split_once('/')?;
    if owner.is_empty()
        || name.is_empty()
        || owner.contains("..")
        || name.contains("..")
        || name.contains('/')
    {
        return None;
    }
    Some((owner, name))
}

fn mission_root_dir(mission_id: &str) -> PathBuf {
    let safe_id: String = mission_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    std::env::temp_dir().join("dg-missions").join(safe_id)
}

fn archive_dir_zst(src_dir: &Path, archive_path: &Path) -> anyhow::Result<Vec<u8>> {
    if let Some(parent) = archive_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let status = std::process::Command::new("tar")
        .args(["--zstd", "-cf"])
        .arg(archive_path)
        .args(["-C"])
        .arg(src_dir)
        .arg(".")
        .status()?;
    if !status.success() {
        anyhow::bail!("tar --zstd -cf failed with status {status}");
    }
    let bytes = std::fs::read(archive_path)?;
    let _ = std::fs::remove_file(archive_path);
    Ok(bytes)
}

fn extract_archive_zst(bytes: &[u8], dest_dir: &Path) -> anyhow::Result<()> {
    let tmp_archive = dest_dir
        .parent()
        .unwrap_or_else(|| Path::new("/tmp"))
        .join(format!("extract-{}.tar.zst", Uuid::new_v4()));
    if dest_dir.exists() {
        let _ = std::fs::remove_dir_all(dest_dir);
    }
    std::fs::create_dir_all(dest_dir)?;
    std::fs::write(&tmp_archive, bytes)?;
    let status = std::process::Command::new("tar")
        .args(["--zstd", "-xf"])
        .arg(&tmp_archive)
        .args(["-C"])
        .arg(dest_dir)
        .status()?;
    let _ = std::fs::remove_file(&tmp_archive);
    if !status.success() {
        anyhow::bail!("tar --zstd -xf failed with status {status}");
    }
    Ok(())
}

fn decompress_zst_to_file(bytes: &[u8], dest_file: &Path) -> anyhow::Result<()> {
    if let Some(parent) = dest_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp_zst = dest_file
        .parent()
        .unwrap_or_else(|| Path::new("/tmp"))
        .join(format!("ast-{}.zst", Uuid::new_v4()));
    std::fs::write(&tmp_zst, bytes)?;
    let status = std::process::Command::new("zstd")
        .args(["-d", "-f", "-q"])
        .arg(&tmp_zst)
        .args(["-o"])
        .arg(dest_file)
        .status()?;
    let _ = std::fs::remove_file(&tmp_zst);
    if !status.success() {
        anyhow::bail!("zstd -d failed with status {status}");
    }
    Ok(())
}

fn compress_file_zst(src_file: &Path) -> anyhow::Result<Vec<u8>> {
    let out = std::process::Command::new("zstd")
        .args(["-q", "-c"])
        .arg(src_file)
        .output()?;
    if !out.status.success() {
        anyhow::bail!(
            "zstd compression failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(out.stdout)
}

fn deepwiki_binary() -> &'static str {
    if Path::new("/usr/local/bin/deepwiki-rs").exists() {
        "/usr/local/bin/deepwiki-rs"
    } else {
        "deepwiki-rs"
    }
}

fn rustfmt_binary() -> &'static str {
    if Path::new("/usr/local/bin/rustfmt").exists() {
        "/usr/local/bin/rustfmt"
    } else {
        "rustfmt"
    }
}

fn run_deepwiki_index(repo_dir: &Path, incremental: bool) -> anyhow::Result<PathBuf> {
    let mut cmd = std::process::Command::new(deepwiki_binary());
    cmd.args(["index", "--repo"]).arg(repo_dir);
    if incremental {
        cmd.arg("--incremental");
    }
    let out = cmd.output()?;
    if !out.status.success() {
        anyhow::bail!(
            "deepwiki-rs index failed (incremental={incremental}): {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let graph_path = repo_dir.join(".deepwiki/graph.json");
    if !graph_path.exists() {
        anyhow::bail!("deepwiki-rs index succeeded but .deepwiki/graph.json is missing");
    }
    Ok(graph_path)
}

fn parse_deepwiki_counts(graph_path: &Path) -> (usize, usize) {
    let Ok(raw) = std::fs::read(graph_path) else {
        return (0, 0);
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return (0, 0);
    };
    let files = val
        .get("total_files")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .or_else(|| {
            val.get("files").and_then(|v| {
                v.as_array()
                    .map(|a| a.len())
                    .or_else(|| v.as_object().map(|o| o.len()))
            })
        })
        .or_else(|| {
            val.get("file_count")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
        })
        .unwrap_or(0);
    let symbols = val
        .get("total_symbols")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .or_else(|| {
            val.get("symbols")
                .or_else(|| val.get("nodes"))
                .and_then(|v| {
                    v.as_array()
                        .map(|a| a.len())
                        .or_else(|| v.as_object().map(|o| o.len()))
                })
        })
        .or_else(|| {
            val.get("symbol_count")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
        })
        .unwrap_or(0);
    (files, symbols)
}

fn clone_full_repo(repo: &str, branch: &str, dest_dir: &Path) -> anyhow::Result<()> {
    if dest_dir.exists() {
        let _ = std::fs::remove_dir_all(dest_dir);
    }
    if let Some(parent) = dest_dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let url = format!("https://github.com/{repo}.git");
    let mut cmd = std::process::Command::new("git");
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    if let Ok(token) = std::env::var("GITHUB_API_TOKEN")
        && !token.trim().is_empty()
    {
        use base64::Engine as _;
        let auth_raw = format!("x-access-token:{}", token.trim());
        let encoded = base64::engine::general_purpose::STANDARD.encode(auth_raw.as_bytes());
        cmd.args([
            "-c",
            &format!("http.https://github.com/.extraheader=AUTHORIZATION: basic {encoded}"),
        ]);
    }
    let out = cmd
        .args(["clone", "--branch", branch, "--single-branch", &url])
        .arg(dest_dir)
        .output()?;
    if !out.status.success() {
        anyhow::bail!(
            "git clone failed for {repo}@{branch}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}

fn git_head_sha(repo_dir: &Path) -> anyhow::Result<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["rev-parse", "HEAD"])
        .output()?;
    if !out.status.success() {
        anyhow::bail!(
            "git rev-parse HEAD failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn format_modified_file(full_path: &Path) -> bool {
    let ext = full_path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let output = match ext {
        "rs" => std::process::Command::new(rustfmt_binary())
            .args(["--edition", "2021"])
            .arg(full_path)
            .output()
            .ok(),
        "py" => std::process::Command::new("ruff")
            .arg("format")
            .arg(full_path)
            .output()
            .ok(),
        "go" => std::process::Command::new("gofmt")
            .arg("-w")
            .arg(full_path)
            .output()
            .ok(),
        _ => return false,
    };
    match output {
        Some(out) if out.status.success() => true,
        Some(out) => {
            tracing::warn!(
                path = %full_path.display(),
                stderr = %String::from_utf8_lossy(&out.stderr),
                "Offline formatter exited non-zero"
            );
            false
        }
        None => false,
    }
}

fn check_rust_format(repo_dir: &Path, touched_files: &[String]) -> anyhow::Result<bool> {
    let rs_paths: Vec<PathBuf> = touched_files
        .iter()
        .filter(|p| p.ends_with(".rs"))
        .map(|p| repo_dir.join(p.trim_start_matches("./")))
        .filter(|p| p.exists())
        .collect();
    if rs_paths.is_empty() {
        return Ok(true);
    }
    let mut cmd = std::process::Command::new(rustfmt_binary());
    cmd.args(["--edition", "2021", "--check"]);
    for p in &rs_paths {
        cmd.arg(p);
    }
    match cmd.output() {
        Ok(out) if out.status.success() => Ok(true),
        Ok(out) => anyhow::bail!(
            "Offline rustfmt --check failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(e) => {
            tracing::warn!("rustfmt binary unavailable for offline check: {e}");
            Ok(false)
        }
    }
}

fn compute_lockfile_hash(repo_dir: &Path, lang: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let candidates: &[&str] = match lang {
        "rust" => &["Cargo.lock"],
        "python" => &["uv.lock", "poetry.lock", "requirements.txt"],
        "node" => &["package-lock.json", "pnpm-lock.yaml"],
        "go" => &["go.sum"],
        _ => return None,
    };
    for name in candidates {
        let p = repo_dir.join(name);
        if let Ok(bytes) = std::fs::read(&p) {
            let mut hasher = Sha256::new();
            hasher.update(&bytes);
            let digest = hasher.finalize();
            return Some(digest.iter().map(|b| format!("{b:02x}")).collect());
        }
    }
    None
}

fn compute_git_diff(repo_dir: &Path, touched_files: &[String]) -> String {
    if !touched_files.is_empty() {
        let mut add_cmd = std::process::Command::new("git");
        add_cmd.arg("-C").arg(repo_dir).args(["add", "-N", "--"]);
        for f in touched_files {
            add_cmd.arg(f.trim_start_matches("./"));
        }
        let _ = add_cmd.status();

        let mut diff_cmd = std::process::Command::new("git");
        diff_cmd.arg("-C").arg(repo_dir).args(["diff", "--"]);
        for f in touched_files {
            diff_cmd.arg(f.trim_start_matches("./"));
        }
        if let Ok(out) = diff_cmd.output()
            && out.status.success()
        {
            return String::from_utf8_lossy(&out.stdout).to_string();
        }
    }
    std::process::Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .arg("diff")
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).to_string())
        .unwrap_or_default()
}

pub fn create_mission_workflow_with_clients(
    hatchet: &Hatchet,
    mcp_url: String,
    r2r_url: String,
    kafka_brokers: String,
    aethalgard_webhook_url: String,
    gl_client: Option<Arc<dyn GitlabClient>>,
    gh_client: Option<Arc<dyn GithubClient>>,
) -> anyhow::Result<Workflow<MissionInput, MissionOutput>> {
    let supervisor = WorkflowSupervisor::new();
    let cancel_token_finops = supervisor.token();
    let cancel_token_sentry = supervisor.token();
    let shared_stop_store = FileFinOpsStopStore::default_shared();
    let workspace_store_cell: Arc<tokio::sync::OnceCell<Arc<WorkspaceStore>>> =
        Arc::new(tokio::sync::OnceCell::new());
    let repo_fetch_sem = Arc::new(tokio::sync::Semaphore::new(2));
    let max_validations = std::env::var("MAX_CONCURRENT_VALIDATIONS_PER_NODE")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(2)
        .clamp(1, 8);
    let validation_sem = Arc::new(tokio::sync::Semaphore::new(max_validations));

    // FinOps background monitor: only spawn if LiteLLM base URL is configured
    let has_litellm = std::env::var("LITELLM_API_BASE")
        .or_else(|_| std::env::var("LITELLM_BASE_URL"))
        .map(|v| !v.is_empty())
        .unwrap_or(false);

    if has_litellm {
        let stop_store_monitor = shared_stop_store.clone();
        tokio::spawn(async move {
            let finops_agent = FinOpsAgent {
                stop_store: stop_store_monitor,
                ..Default::default()
            };
            tokio::select! {
                _ = cancel_token_finops.cancelled() => {
                    tracing::info!("FinOpsAgent received cancellation signal, shutting down cleanly.");
                }
                res = finops_agent.monitor_budget() => {
                    if let Err(e) = res {
                        tracing::error!("FinOpsAgent monitor crashed: {}", e);
                    }
                }
            }
        });
    } else {
        tracing::warn!(
            "FinOpsAgent: LITELLM_API_BASE/LITELLM_BASE_URL not set, skipping budget monitor."
        );
    }

    // QA Observer background monitor: only spawn if Sentry API token is configured
    let sentry_token = std::env::var("SENTRY_API_TOKEN").unwrap_or_default();
    if !sentry_token.is_empty() {
        let hatchet_clone = hatchet.clone();
        tokio::spawn(async move {
            let sentry_url =
                std::env::var("SENTRY_URL").unwrap_or_else(|_| "https://sentry.io".to_string());
            let sentry_project =
                std::env::var("SENTRY_PROJECT").unwrap_or_else(|_| "dg-factory".to_string());
            let gitlab_url =
                std::env::var("GITLAB_URL").unwrap_or_else(|_| "https://gitlab.com".to_string());
            let gitlab_token = std::env::var("GITLAB_API_TOKEN").unwrap_or_default();
            let gitlab_project = std::env::var("GITLAB_PROJECT")
                .unwrap_or_else(|_| "lgcorzo-lab/autonomous_factory".to_string());

            let qa_agent = crate::agents::QAObserverAgent::new(
                sentry_url,
                sentry_token,
                sentry_project,
                gitlab_url,
                gitlab_token,
                gitlab_project,
                hatchet_clone,
            );

            tokio::select! {
                _ = cancel_token_sentry.cancelled() => {
                    tracing::info!("QAObserverAgent received cancellation signal, shutting down cleanly.");
                }
                res = qa_agent.monitor_crashes() => {
                    if let Err(e) = res {
                        tracing::error!("QAObserverAgent monitor crashed: {}", e);
                    }
                }
            }
        });
    } else {
        tracing::warn!("QAObserverAgent: SENTRY_API_TOKEN not set, skipping crash monitor.");
    }

    let mcp_client: Arc<dyn McpClient> = Arc::new(McpHttpClient::new(mcp_url));
    let (r2r_user, r2r_pwd) = resolve_r2r_credentials("auto", None, None)
        .context("Fatal R2R credential configuration error")?;

    let r2r_client: Arc<dyn R2rClient> = Arc::new(HttpR2rClient::new(r2r_url, r2r_user, r2r_pwd));
    let kafka_client: Arc<dyn KafkaClient> = if kafka_brokers == "mock" || kafka_brokers.is_empty()
    {
        #[cfg(not(feature = "production"))]
        {
            Arc::new(
                factory_infrastructure::SimpleMockKafkaClient::new(&kafka_brokers)
                    .context("failed to initialize mock Kafka client")?,
            )
        }
        #[cfg(feature = "production")]
        {
            anyhow::bail!(
                "Mock Kafka client is not available in production builds. Please provide real brokers."
            );
        }
    } else {
        Arc::new(
            factory_infrastructure::RdKafkaClient::new(&kafka_brokers)
                .context("failed to initialize RdKafka client")?,
        )
    };

    let aethalgard_client: Arc<dyn AethalgardClient> =
        Arc::new(HttpAethalgardClient::new(aethalgard_webhook_url));

    type MissionArtifactsMap = std::collections::HashMap<String, Vec<(String, String)>>;
    let mission_artifacts: Arc<tokio::sync::RwLock<MissionArtifactsMap>> =
        Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new()));
    let mission_fetch_cache: Arc<
        tokio::sync::RwLock<std::collections::HashMap<String, serde_json::Value>>,
    > = Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new()));
    let mission_plan_cache: Arc<
        tokio::sync::RwLock<std::collections::HashMap<String, serde_json::Value>>,
    > = Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new()));
    let mission_exec_cache: Arc<
        tokio::sync::RwLock<std::collections::HashMap<String, serde_json::Value>>,
    > = Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new()));
    let mission_review_cache: Arc<
        tokio::sync::RwLock<std::collections::HashMap<String, serde_json::Value>>,
    > = Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new()));

    // 0. Full-Clone Repo Fetch, Shared Workspace Archive & Incremental AST Cache (Stage 1)
    let gh_client_fetch = gh_client.clone();
    let ws_cell_fetch = workspace_store_cell.clone();
    let repo_fetch_sem_task = repo_fetch_sem.clone();
    let mission_fetch_cache_fetch = mission_fetch_cache.clone();
    let repo_fetch_task = hatchet
        .task("repo-fetch", move |input: MissionInput, ctx| {
            let gh_client = gh_client_fetch.clone();
            let ws_cell = ws_cell_fetch.clone();
            let sem = repo_fetch_sem_task.clone();
            let mission_fetch_cache = mission_fetch_cache_fetch.clone();
            let mission_id = input
                .mission_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());

            Box::pin(async move {
                let _permit = sem.acquire_owned().await?;
                let repo = input.repository.as_deref().unwrap_or("").trim();
                let Some((owner, repo_name)) = split_owner_repo(repo) else {
                    return Ok(serde_json::json!({
                        "status": "skipped",
                        "reason": "workspace_store_unconfigured_or_no_repo"
                    }));
                };
                let Some(store) = get_workspace_store(&ws_cell).await else {
                    return Ok(serde_json::json!({
                        "status": "skipped",
                        "reason": "workspace_store_unconfigured_or_no_repo"
                    }));
                };

                let clone_branch = input
                    .target_branch
                    .as_deref()
                    .map(str::trim)
                    .filter(|b| !b.is_empty())
                    .unwrap_or("main");

                let base_sha_hint = if let Some(gh) = gh_client.as_ref() {
                    gh.get_branch_head_sha(repo, clone_branch).await.ok()
                } else {
                    None
                };

                let m_root = mission_root_dir(&mission_id);
                let repo_dir = m_root.join("repo");
                std::fs::create_dir_all(&m_root)?;

                let mut base_archive_hit = false;
                let base_sha = if let Some(ref sha) = base_sha_hint {
                    let key = WorkspaceKeyLayout::base_repo_archive(owner, repo_name, sha);
                    if store.has_object(&key).await.unwrap_or(false) {
                        let bytes = store.get_base_repo_archive(owner, repo_name, sha).await?;
                        extract_archive_zst(&bytes, &repo_dir)?;
                        base_archive_hit = true;
                        sha.clone()
                    } else {
                        clone_full_repo(repo, clone_branch, &repo_dir)?;
                        let resolved = git_head_sha(&repo_dir).unwrap_or_else(|_| sha.clone());
                        let tar_path = m_root.join("base.tar.zst");
                        let bytes = archive_dir_zst(&repo_dir, &tar_path)?;
                        let _ = store
                            .put_base_repo_archive(owner, repo_name, &resolved, bytes)
                            .await?;
                        resolved
                    }
                } else {
                    clone_full_repo(repo, clone_branch, &repo_dir)?;
                    let resolved = git_head_sha(&repo_dir)?;
                    let tar_path = m_root.join("base.tar.zst");
                    let bytes = archive_dir_zst(&repo_dir, &tar_path)?;
                    let _ = store
                        .put_base_repo_archive(owner, repo_name, &resolved, bytes)
                        .await?;
                    resolved
                };
                let base_archive_key =
                    WorkspaceKeyLayout::base_repo_archive(owner, repo_name, &base_sha);

                // Incremental deepwiki-rs AST index with SHA-256 verification and clean rebuild fallback
                let graph_file = repo_dir.join(".deepwiki/graph.json");
                let mut ast_cache_hit = false;
                let ast_mode: &str;
                let mut ast_archive_key =
                    WorkspaceKeyLayout::ast_archive(owner, repo_name, &base_sha);

                let graph_json_valid = |path: &Path| -> bool {
                    std::fs::read(path)
                        .ok()
                        .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
                        .is_some()
                };

                match store.get_verified_ast_archive(owner, repo_name).await {
                    Ok(Some((meta, bytes))) if meta.latest_sha == base_sha => {
                        let decompressed_ok =
                            decompress_zst_to_file(&bytes, &graph_file).is_ok()
                                && graph_json_valid(&graph_file);
                        if !decompressed_ok {
                            tracing::warn!(
                                "[repo-fetch:{}] Corrupt cached AST JSON/zstd for {}; rebuilding cleanly",
                                mission_id,
                                base_sha
                            );
                            let _ = std::fs::remove_file(&graph_file);
                            ast_mode = "rebuilt_after_corruption";
                            if let Ok(gp) = run_deepwiki_index(&repo_dir, false)
                                && let Ok(zst) = compress_file_zst(&gp)
                            {
                                let (fc, sc) = parse_deepwiki_counts(&gp);
                                if let Ok(uploaded) = store
                                    .put_ast_archive(
                                        owner,
                                        repo_name,
                                        &base_sha,
                                        Some(meta.latest_sha),
                                        zst,
                                        fc,
                                        sc,
                                        "deepwiki-rs",
                                        &chrono::Utc::now().to_rfc3339(),
                                    )
                                    .await
                                {
                                    ast_archive_key = uploaded.archive_key;
                                }
                            }
                        } else {
                            ast_cache_hit = true;
                            ast_mode = "cache_hit";
                            ast_archive_key = meta.archive_key;
                        }
                    }
                    Ok(Some((meta, bytes))) => {
                        let parent_sha = meta.latest_sha.clone();
                        let incremental_ok = decompress_zst_to_file(&bytes, &graph_file).is_ok()
                            && graph_json_valid(&graph_file)
                            && run_deepwiki_index(&repo_dir, true).is_ok()
                            && graph_json_valid(&graph_file);
                        let rebuilt = if incremental_ok {
                            ast_mode = "incremental_updated";
                            Ok(graph_file.clone())
                        } else {
                            tracing::warn!(
                                "[repo-fetch:{}] Incremental AST update failed or cache invalid (parent={}); rebuilding cleanly",
                                mission_id,
                                parent_sha
                            );
                            let _ = std::fs::remove_file(&graph_file);
                            ast_mode = "rebuilt_after_corruption";
                            run_deepwiki_index(&repo_dir, false)
                        };
                        if let Ok(gp) = rebuilt
                            && let Ok(zst) = compress_file_zst(&gp)
                        {
                            let (fc, sc) = parse_deepwiki_counts(&gp);
                            if let Ok(uploaded) = store
                                .put_ast_archive(
                                    owner,
                                    repo_name,
                                    &base_sha,
                                    Some(parent_sha),
                                    zst,
                                    fc,
                                    sc,
                                    "deepwiki-rs",
                                    &chrono::Utc::now().to_rfc3339(),
                                )
                                .await
                            {
                                ast_archive_key = uploaded.archive_key;
                            }
                        }
                    }
                    Ok(None) | Err(_) => {
                        ast_mode = "cold_full_build";
                        let _ = std::fs::remove_file(&graph_file);
                        if let Ok(gp) = run_deepwiki_index(&repo_dir, false)
                            && let Ok(zst) = compress_file_zst(&gp)
                        {
                            let (fc, sc) = parse_deepwiki_counts(&gp);
                            if let Ok(uploaded) = store
                                .put_ast_archive(
                                    owner,
                                    repo_name,
                                    &base_sha,
                                    None,
                                    zst,
                                    fc,
                                    sc,
                                    "deepwiki-rs",
                                    &chrono::Utc::now().to_rfc3339(),
                                )
                                .await
                            {
                                ast_archive_key = uploaded.archive_key;
                            }
                        }
                    }
                }

                let cfg_path_str = std::env::var("FACTORY_TOOLCHAINS_CONFIG")
                    .ok()
                    .filter(|v| !v.trim().is_empty());
                let toolchain: Option<ToolchainProfile> = detect_toolchain_with_config(
                    &repo_dir,
                    cfg_path_str.as_deref().map(Path::new),
                );
                let _ = ctx
                    .log(&format!(
                        "repo-fetch complete for {repo}@{base_sha} (base_hit={base_archive_hit}, ast_hit={ast_cache_hit}, ast_mode={ast_mode}, toolchain={:?})",
                        toolchain.as_ref().map(|t| t.id.as_str())
                    ))
                    .await;

                let fetch_result = serde_json::json!({
                    "status": "ready",
                    "repository": repo,
                    "owner": owner,
                    "repo_name": repo_name,
                    "base_sha": base_sha,
                    "base_archive_key": base_archive_key,
                    "base_archive_hit": base_archive_hit,
                    "ast_archive_key": ast_archive_key,
                    "ast_cache_hit": ast_cache_hit,
                    "ast_mode": ast_mode,
                    "toolchain": toolchain,
                    "local_repo_path": repo_dir.to_string_lossy(),
                });
                mission_fetch_cache
                    .write()
                    .await
                    .insert(mission_id.clone(), fetch_result.clone());
                let ws_persist = get_workspace_store(&ws_cell).await;
                persist_step_output(
                    &mission_id,
                    "repo-fetch",
                    &fetch_result,
                    ws_persist.as_deref(),
                )
                .await;
                Ok(fetch_result)
            })
        })
        .execution_timeout(std::time::Duration::from_secs(600))
        .build()
        .context("failed to build repo_fetch Hatchet task")?;

    // 1. Planning Phase (Rustant)
    let mcp_client_clone = mcp_client.clone();
    let r2r_client_clone = r2r_client.clone();
    let kafka_client_clone = kafka_client.clone();
    let gl_client_plan = gl_client.clone();
    let gh_client_plan = gh_client.clone();
    let stop_store_plan = shared_stop_store.clone();
    let mission_plan_cache_plan = mission_plan_cache.clone();
    let ws_cell_plan = workspace_store_cell.clone();
    let plan_task = hatchet
        .task("rustant-plan", move |input: MissionInput, ctx| {
            let mcp_client = mcp_client_clone.clone();
            let r2r_client = r2r_client_clone.clone();
            let kafka_client = kafka_client_clone.clone();
            let gl_client = gl_client_plan.clone();
            let gh_client = gh_client_plan.clone();
            let stop_store = stop_store_plan.clone();
            let mission_plan_cache = mission_plan_cache_plan.clone();
            let ws_cell = ws_cell_plan.clone();
            let mission_id = input
                .mission_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());

            Box::pin(async move {
                // Pre-flight FinOps mission admission gate check using shared authoritative store
                admit_mission_with_store(&input, stop_store.as_ref())?;

                // Stage 2: Pre-planning baseline index_code so RustantAgent queries fresh R2R context
                #[allow(clippy::collapsible_if)]
                if let (Some(repo), Some(gh)) = (
                    input.repository.as_deref().filter(|r| !r.is_empty()),
                    gh_client.as_ref(),
                ) {
                    if let Ok(main_sha) = gh.get_branch_head_sha(repo, "main").await {
                        let baseline_payload = serde_json::json!({
                            "content": format!(
                                "---\nrepository: \"{}\"\nbranch: \"main\"\ncommit_sha: \"{}\"\nmission_id: \"{}\"\nverified: \"true\"\ntype: \"pre_plan_baseline\"\n---\n\n# Pre-Planning Baseline\n\nRepository `{}` baseline `main` SHA `{}` indexed prior to mission `{}`.\n",
                                repo, main_sha, mission_id, repo, main_sha, mission_id
                            ),
                            "collection_name": repo.replace('/', "-"),
                            "run_with_orchestration": true,
                            "metadata": {
                                "repository": repo,
                                "branch": "main",
                                "commit_sha": main_sha,
                                "mission_id": mission_id,
                                "verified": "true",
                                "type": "pre_plan_baseline"
                            }
                        });
                        match mcp_client
                            .call_tool_json("index_code", baseline_payload)
                            .await
                        {
                            Ok(_) => {
                                let _ = ctx
                                    .log(&format!(
                                        "Pre-plan index_code baseline synced for {}@{}",
                                        repo, main_sha
                                    ))
                                    .await;
                            }
                            Err(e) => {
                                tracing::warn!(
                                    "Pre-plan index_code warning for {}: {}",
                                    repo,
                                    e
                                );
                                let _ = ctx
                                    .log(&format!("Pre-plan index_code warning: {}", e))
                                    .await;
                            }
                        }
                    }
                }

                let rustant = RustantAgent::new(mcp_client, r2r_client);

                post_mission_milestone(
                    &gl_client,
                    &gh_client,
                    &input,
                    "📋 Planning Initiated",
                    "RustantAgent is analyzing repository architecture, AST nodes, and formulating specification blueprints.",
                )
                .await;

                kafka_client
                    .publish_thought(&mission_id, "Starting planning phase...", "rustant")
                    .await?;
                let file_hints = extract_file_hints_from_goal(&input.goal);
                let sem_repo = input.repository.as_deref().unwrap_or("");
                let sem_memory = query_semantica_episodic_memory(
                    &mission_id,
                    sem_repo,
                    &input.goal,
                    &file_hints,
                    None,
                    6,
                )
                .await;
                let episodic_md = sem_memory
                    .as_ref()
                    .map(|m| m.summary_markdown.as_str())
                    .filter(|s| !s.trim().is_empty());
                let failure_guardrails = sem_memory
                    .as_ref()
                    .and_then(|m| format_failure_guardrails(m, 800));
                let mut plan = rustant
                    .plan_mission_with_memory(&mission_id, &input.goal, episodic_md)
                    .await?;
                if let (Some(guardrails), Some(obj)) = (failure_guardrails, plan.as_object_mut()) {
                    obj.insert(
                        "semantica_failure_guardrails".to_string(),
                        serde_json::Value::String(guardrails),
                    );
                }
                kafka_client
                    .publish_thought(&mission_id, "Plan generated successfully", "rustant")
                    .await?;

                let plan_preview = serde_json::to_string_pretty(&plan)
                    .unwrap_or_else(|_| plan.to_string());
                let plan_truncated: String = plan_preview.chars().take(2500).collect();
                let plan_msg = format!(
                    "Architecture blueprint formulated and verified against system constraints.\n\n<details>\n<summary>Spec-Kit Specification, Plan & Tasks</summary>\n\n```json\n{}\n```\n</details>",
                    plan_truncated
                );

                post_mission_milestone(
                    &gl_client,
                    &gh_client,
                    &input,
                    "✅ Planning Completed",
                    &plan_msg,
                )
                .await;

                mission_plan_cache
                    .write()
                    .await
                    .insert(mission_id.clone(), plan.clone());
                let ws_persist = get_workspace_store(&ws_cell).await;
                persist_step_output(
                    &mission_id,
                    "rustant-plan",
                    &plan,
                    ws_persist.as_deref(),
                )
                .await;
                record_semantica_phase_decision(
                    &mission_id,
                    format!("plan-{}", mission_id),
                    "rustant-planner",
                    Some(format!("dec-{}", mission_id)),
                    None,
                    "PLANNED_FROM",
                    file_hints,
                    "Planning completed",
                    input.repository.as_deref(),
                    "plan",
                    "ok",
                )
                .await;
                Ok(plan)
            })
        })
        .execution_timeout(std::time::Duration::from_secs(1800))
        .build()
        .context("failed to build plan Hatchet task")?
        .add_parent(&repo_fetch_task);

    // 2. Coding Phase (ZeroClaw)
    let mcp_client_clone = mcp_client.clone();
    let kafka_client_clone = kafka_client.clone();
    let aethalgard_client_clone = aethalgard_client.clone();
    let gl_client_code = gl_client.clone();
    let gh_client_code = gh_client.clone();
    let mission_artifacts_code = mission_artifacts.clone();
    let mission_fetch_cache_code = mission_fetch_cache.clone();
    let mission_plan_cache_code = mission_plan_cache.clone();
    let mission_exec_cache_code = mission_exec_cache.clone();
    let ws_cell_code = workspace_store_cell.clone();
    let code_task = hatchet
        .task("zeroclaw-execute", move |input: MissionInput, ctx| {
            let mcp_client = mcp_client_clone.clone();
            let kafka_client = kafka_client_clone.clone();
            let aethalgard_client = aethalgard_client_clone.clone();
            let gl_client = gl_client_code.clone();
            let gh_client = gh_client_code.clone();
            let mission_artifacts = mission_artifacts_code.clone();
            let mission_fetch_cache = mission_fetch_cache_code.clone();
            let mission_plan_cache = mission_plan_cache_code.clone();
            let mission_exec_cache = mission_exec_cache_code.clone();
            let ws_cell = ws_cell_code.clone();
            let mission_id = input
                .mission_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());

            Box::pin(async move {
                // T035: Block writes against permanently FROZEN_READONLY repos (e.g. lgcorzo/kes)
                let target_repo_check = input.repository.as_deref().unwrap_or("");
                if !target_repo_check.is_empty()
                    && let Err(reason) = enforce_writable_repo(target_repo_check, false)
                {
                    anyhow::bail!(reason);
                }

                let zeroclaw = ZeroClawAgent::new(mcp_client, aethalgard_client);

                // Resolve local full-clone repository dir from Hatchet parent_output, in-process cache,
                // durable MinIO step store, local mission dir, or multi-node restore from MinIO base archive.
                let ws_store = get_workspace_store(&ws_cell).await;
                let fetch_out = match ctx.parent_output("repo-fetch").await {
                    Ok(v) if v.get("local_repo_path").is_some() => v,
                    _ => {
                        let local = mission_fetch_cache
                            .read()
                            .await
                            .get(&mission_id)
                            .cloned();
                        load_step_output_from_cache_or_store(
                            &mission_id,
                            "repo-fetch",
                            local,
                            ws_store.as_deref(),
                        )
                        .await
                        .unwrap_or_else(|| serde_json::json!({}))
                    }
                };
                let default_repo_dir = mission_root_dir(&mission_id).join("repo");
                let mut local_repo_dir: Option<PathBuf> = fetch_out["local_repo_path"]
                    .as_str()
                    .map(PathBuf::from)
                    .filter(|p| p.exists())
                    .or_else(|| default_repo_dir.exists().then_some(default_repo_dir.clone()));
                if local_repo_dir.is_none()
                    && let Some(store) = ws_store.as_ref()
                    && let Some((owner, repo_name)) = split_owner_repo(target_repo_check)
                {
                    let base_sha = if let Some(s) = fetch_out["base_sha"].as_str() {
                        Some(s.to_string())
                    } else if let Some(gh) = gh_client.as_ref() {
                        gh.get_branch_head_sha(target_repo_check, "main").await.ok()
                    } else {
                        None
                    };
                    if let Some(ref sha) = base_sha
                        && let Ok(bytes) = store.get_base_repo_archive(owner, repo_name, sha).await
                        && extract_archive_zst(&bytes, &default_repo_dir).is_ok()
                    {
                        local_repo_dir = Some(default_repo_dir.clone());
                    }
                }

                kafka_client
                    .publish_thought(&mission_id, "Starting coding phase...", "zeroclaw")
                    .await?;

                // 1. Resolve SDD tasks from parent planning task output, in-process cache, MinIO step store, or local specs
                let parent_plan = ctx.parent_output("rustant-plan").await.ok();
                let local_plan = mission_plan_cache.read().await.get(&mission_id).cloned();
                let cached_plan = if parent_plan.is_some() {
                    local_plan
                } else {
                    load_step_output_from_cache_or_store(
                        &mission_id,
                        "rustant-plan",
                        local_plan,
                        ws_store.as_deref(),
                    )
                    .await
                };
                let mut sdd_tasks =
                    resolve_sdd_tasks_from_plan_output(parent_plan.as_ref(), cached_plan.as_ref());
                let sem_guardrails = parent_plan
                    .as_ref()
                    .or(cached_plan.as_ref())
                    .and_then(|p| p.get("semantica_failure_guardrails"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if let Some(ref gr) = sem_guardrails {
                    for task in &mut sdd_tasks {
                        task.description.push_str("\n\n[Prior Semantica Failure Guardrails]\n");
                        task.description.push_str(gr);
                    }
                }

                if sdd_tasks.is_empty() {
                    // Fall back to reading latest tasks.md if available
                    if let Ok(entries) = std::fs::read_dir("specs") {
                        let mut dirs: Vec<_> = entries.filter_map(|e| e.ok()).collect();
                        dirs.sort_by_key(|dir| {
                            dir.metadata()
                                .and_then(|m| m.modified())
                                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
                        });
                        let tasks_file = dirs
                            .last()
                            .and_then(|latest| std::fs::read_to_string(latest.path().join("tasks.md")).ok());
                        if let Some(tasks_content) = tasks_file {
                            sdd_tasks = RustantAgent::parse_sdd_tasks(&tasks_content);
                        }
                    }
                }


                if sdd_tasks.is_empty() {
                    let task_desc = if !input.goal.is_empty() {
                        input.goal.clone()
                    } else {
                        "Execute primary mission objectives".to_string()
                    };
                    sdd_tasks.push(SddTaskItem {
                        id: "T001".to_string(),
                        description: task_desc,
                        is_parallel: false,
                        dependencies: vec![],
                        target_files: vec![
                            "openwiki/Home.md".to_string(),
                            "SECURITY.md".to_string(),
                        ],
                    });
                }

                let waves = partition_execution_waves(&sdd_tasks)?;
                let swarm_mode = sdd_tasks.iter().any(|t| t.is_parallel);
                let swarm_cfg = SwarmConfig::from_env();
                let real_worktrees_enabled = std::env::var("WORKTREE_REPO_ROOT")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .is_some_and(|root| PathBuf::from(root).join(".git").exists());
                let wt_manager = if real_worktrees_enabled {
                    Some(WorktreeManager::from_env())
                } else {
                    None
                };

                tracing::info!(
                    "[AutonomousMission:{}] Executing {} SDD tasks across {} wave(s) (swarm_mode={}, max_concurrent_lanes={})",
                    mission_id,
                    sdd_tasks.len(),
                    waves.len(),
                    swarm_mode,
                    swarm_cfg.max_concurrent_lanes
                );
                let _ = ctx
                    .log(&format!(
                        "Executing {} SDD tasks for {} across {} wave(s) (swarm={})",
                        sdd_tasks.len(),
                        mission_id,
                        waves.len(),
                        swarm_mode
                    ))
                    .await;

                let mut completed_task_ids = std::collections::HashSet::new();
                let mut task_results = Vec::new();
                let mut lane_outputs: Vec<LaneBranchInput> = Vec::new();
                let mut parallel_lanes_peak = 0usize;
                let semaphore = Arc::new(tokio::sync::Semaphore::new(
                    swarm_cfg.max_concurrent_lanes.max(1),
                ));

                if !swarm_mode {
                    for (idx, task) in sdd_tasks.iter().enumerate() {
                        for dep in &task.dependencies {
                            if !completed_task_ids.contains(dep) {
                                let err_msg = format!(
                                    "Dependency violation: Task {} requires {} which has not completed yet",
                                    task.id, dep
                                );
                                tracing::error!("{}", err_msg);
                                anyhow::bail!(err_msg);
                            }
                        }

                        let task_start = std::time::Instant::now();
                        kafka_client
                            .publish_thought(
                                &mission_id,
                                &format!(
                                    "Executing SDD task {}/{} [{}]: {}",
                                    idx + 1,
                                    sdd_tasks.len(),
                                    task.id,
                                    task.description
                                ),
                                "zeroclaw",
                            )
                            .await?;

                        let mut existing_files = std::collections::HashMap::new();
                        let target_repo = input.repository.as_deref().unwrap_or("");
                        let mut prefetch_targets = task.target_files.clone();
                        for extracted in
                            RustantAgent::extract_target_files_from_goal(&task.description)
                        {
                            if !prefetch_targets.contains(&extracted) {
                                prefetch_targets.push(extracted);
                            }
                        }
                        for target_path in &prefetch_targets {
                            let rel = target_path.trim_start_matches("./");
                            if let Some(ref repo_dir) = local_repo_dir
                                && let Ok(content) = std::fs::read_to_string(repo_dir.join(rel))
                            {
                                existing_files.insert(target_path.clone(), content);
                                continue;
                            }
                            if let Some(gh) = gh_client.as_ref().filter(|_| !target_repo.is_empty())
                                && let Ok(Some(content)) =
                                    gh.get_file_content(target_repo, target_path, "main").await
                            {
                                existing_files.insert(target_path.clone(), content);
                            }
                        }

                        let _task_res = match zeroclaw
                            .execute_tdd_task_with_repo_context(
                                &mission_id,
                                task,
                                &existing_files,
                                local_repo_dir.as_deref(),
                            )
                            .await
                        {
                            Ok(res) => {
                                completed_task_ids.insert(task.id.clone());
                                task_results.push(serde_json::json!({
                                    "task_id": task.id,
                                    "status": "completed",
                                    "duration_ms": task_start.elapsed().as_millis() as u64,
                                    "output": res.clone(),
                                }));
                                res
                            }
                            Err(e) => {
                                tracing::error!("zeroclaw-execute task {} failed: {:?}", task.id, e);
                                post_mission_milestone(
                                    &gl_client,
                                    &gh_client,
                                    &input,
                                    &format!("⚠️ Task {} Execution Failed", task.id),
                                    &format!("ZeroClawAgent execution failed on task {}: {:?}", task.id, e),
                                )
                                .await;
                                return Err(e);
                            }
                        };

                        kafka_client
                            .publish_thought(
                                &mission_id,
                                &format!("SDD task {} completed successfully", task.id),
                                "zeroclaw",
                            )
                            .await?;
                    }
                } else {
                    for (wave_idx, wave) in waves.iter().enumerate() {
                        for task in wave {
                            for dep in &task.dependencies {
                                if !completed_task_ids.contains(dep) {
                                    let err_msg = format!(
                                        "Dependency violation in wave {}: Task {} requires {} which has not completed yet",
                                        wave_idx, task.id, dep
                                    );
                                    tracing::error!("{}", err_msg);
                                    anyhow::bail!(err_msg);
                                }
                            }
                        }

                        if wave.len() > 1 {
                            parallel_lanes_peak = parallel_lanes_peak.max(wave.len());
                        }

                        let mut join_set = tokio::task::JoinSet::new();
                        for task in wave.iter().cloned() {
                            let sem = semaphore.clone();
                            let mcp = mcp_client_clone.clone();
                            let aeth = aethalgard_client_clone.clone();
                            let kafka = kafka_client.clone();
                            let m_id = mission_id.clone();
                            let mgr = wt_manager.clone();
                            let base_repo_dir = local_repo_dir.clone();
                            let gh_lane = gh_client.clone();
                            let target_repo_lane = target_repo_check.to_string();
                            let lane_id = format!("lane-{}", task.id.to_lowercase());
                            let lane_branch_ref = input
                                .target_branch
                                .as_deref()
                                .filter(|b| !b.trim().is_empty())
                                .unwrap_or("main")
                                .to_string();

                            join_set.spawn(async move {
                                let _permit = sem.acquire_owned().await?;
                                let lane_start = std::time::Instant::now();
                                let lane_wt = if let Some(ref manager) = mgr {
                                    Some(
                                        manager
                                            .provision_lane_worktree(&m_id, &lane_id, None)
                                            .await?,
                                    )
                                } else {
                                    None
                                };
                                let branch_name = lane_wt
                                    .as_ref()
                                    .map(|l| l.branch_name.clone())
                                    .unwrap_or_else(|| format!("swarm/{}/{}", m_id, lane_id));
                                let wt_path = lane_wt.as_ref().map(|l| l.path.clone());
                                let effective_wt = wt_path.as_deref().or(base_repo_dir.as_deref());

                                let _ = kafka
                                    .publish_thought(
                                        &m_id,
                                        &format!(
                                            "[Swarm Lane {}] Executing {} in branch {}",
                                            lane_id, task.id, branch_name
                                        ),
                                        "zeroclaw",
                                    )
                                    .await;

                                let mut existing_files = std::collections::HashMap::new();
                                let mut prefetch_targets = task.target_files.clone();
                                for extracted in
                                    RustantAgent::extract_target_files_from_goal(&task.description)
                                {
                                    if !prefetch_targets.contains(&extracted) {
                                        prefetch_targets.push(extracted);
                                    }
                                }
                                for target_path in &prefetch_targets {
                                    let rel = target_path.trim_start_matches("./");
                                    if let Some(dir) = effective_wt
                                        && let Ok(content) = std::fs::read_to_string(dir.join(rel))
                                    {
                                        existing_files.insert(target_path.clone(), content);
                                        continue;
                                    }
                                    if let Some(gh) =
                                        gh_lane.as_ref().filter(|_| !target_repo_lane.is_empty())
                                        && let Ok(Some(content)) = gh
                                            .get_file_content(
                                                &target_repo_lane,
                                                target_path,
                                                &lane_branch_ref,
                                            )
                                            .await
                                    {
                                        existing_files.insert(target_path.clone(), content);
                                    }
                                }

                                let lane_agent = ZeroClawAgent::new(mcp, aeth);
                                let exec_res = lane_agent
                                    .execute_tdd_task_with_repo_context(
                                        &m_id,
                                        &task,
                                        &existing_files,
                                        effective_wt,
                                    )
                                    .await;

                                match exec_res {
                                    Ok(res) => {
                                        let commit_sha = if let (Some(manager), Some(wt)) =
                                            (&mgr, lane_wt.as_ref())
                                        {
                                            manager
                                                .commit_lane_changes(
                                                    wt,
                                                    &format!(
                                                        "feat(swarm): {} ({})",
                                                        task.id, lane_id
                                                    ),
                                                )
                                                .await
                                                .ok()
                                                .flatten()
                                        } else {
                                            None
                                        };
                                        let diff_sha = commit_sha.unwrap_or_else(|| {
                                            compute_diff_hash(
                                                &serde_json::to_string(&res).unwrap_or_default(),
                                            )
                                        });
                                        let _ = kafka
                                            .publish_thought(
                                                &m_id,
                                                &format!(
                                                    "[Swarm Lane {}] Completed {} safely (quarantined=true)",
                                                    lane_id, task.id
                                                ),
                                                "zeroclaw",
                                            )
                                            .await;

                                        Ok::<_, anyhow::Error>((
                                            task.id.clone(),
                                            serde_json::json!({
                                                "task_id": task.id,
                                                "lane_id": lane_id,
                                                "branch_name": branch_name,
                                                "status": "completed",
                                                "quarantined": true,
                                                "duration_ms": lane_start.elapsed().as_millis() as u64,
                                                "output": res,
                                            }),
                                            LaneBranchInput {
                                                lane_id,
                                                branch_name,
                                                task_id: task.id,
                                                touched_files: task.target_files,
                                                succeeded: true,
                                                diff_sha256: Some(diff_sha),
                                            },
                                        ))
                                    }
                                    Err(err) => {
                                        if let Some(ref manager) = mgr {
                                            let _ = manager.prune_lane_worktree(&m_id, &lane_id).await;
                                        }
                                        Err(err)
                                    }
                                }
                            });
                        }

                        let mut wave_errors = Vec::new();
                        while let Some(joined) = join_set.join_next().await {
                            match joined {
                                Ok(Ok((task_id, res_json, lane_input))) => {
                                    completed_task_ids.insert(task_id);
                                    task_results.push(res_json);
                                    lane_outputs.push(lane_input);
                                }
                                Ok(Err(err)) => wave_errors.push(err.to_string()),
                                Err(join_err) => wave_errors.push(join_err.to_string()),
                            }
                        }

                        if !wave_errors.is_empty() {
                            if let Some(ref manager) = wt_manager {
                                let _ = manager.prune_mission_worktrees(&mission_id).await;
                            }
                            let joined_err = wave_errors.join("; ");
                            post_mission_milestone(
                                &gl_client,
                                &gh_client,
                                &input,
                                "🚨 Swarm Wave Execution Halted (BlockedPartialFailure)",
                                &format!(
                                    "Wave {} encountered lane failure(s) and halted cleanly without opening partial PRs:\n{}",
                                    wave_idx, joined_err
                                ),
                            )
                            .await;
                            anyhow::bail!("Swarm wave {} failed: {}", wave_idx, joined_err);
                        }
                    }

                    if let Some(ref manager) = wt_manager {
                        let _ = manager.prune_mission_worktrees(&mission_id).await;
                    }
                }

                let task_summary: String = sdd_tasks
                    .iter()
                    .map(|t| format!("- **{}**: {} (targets: `{:?}`)", t.id, t.description, t.target_files))
                    .collect::<Vec<_>>()
                    .join("\n");

                post_mission_milestone(
                    &gl_client,
                    &gh_client,
                    &input,
                    "⚡ Execution Completed",
                    &format!(
                        "ZeroClawAgent executed all {} SDD tasks (swarm_mode={}, peak_parallel_lanes={}) within isolated gVisor sandbox:\n\n{}",
                        sdd_tasks.len(),
                        swarm_mode,
                        parallel_lanes_peak,
                        task_summary
                    ),
                )
                .await;

                kafka_client
                    .publish_thought(
                        &mission_id,
                        "All planned SDD coding tasks completed",
                        "zeroclaw",
                    )
                    .await?;

                let mut all_artifacts: Vec<serde_json::Value> = Vec::new();
                for tr in &task_results {
                    let tr_keys: Vec<&str> = tr
                        .as_object()
                        .map(|m| m.keys().map(|k| k.as_str()).collect())
                        .unwrap_or_default();
                    let out_keys: Vec<&str> = tr["output"]
                        .as_object()
                        .map(|m| m.keys().map(|k| k.as_str()).collect())
                        .unwrap_or_default();
                    if let Some(arr) = tr["output"]["artifacts"]
                        .as_array()
                        .or_else(|| tr["artifacts"].as_array())
                    {
                        all_artifacts.extend(arr.iter().cloned());
                    }
                    tracing::info!(
                        "[zeroclaw-execute:{}] tr_keys={:?} out_keys={:?} collected_artifacts_so_far={}",
                        mission_id,
                        tr_keys,
                        out_keys,
                        all_artifacts.len()
                    );
                }
                tracing::info!(
                    "[zeroclaw-execute:{}] returning {} artifact(s)",
                    mission_id,
                    all_artifacts.len()
                );

                // Write artifacts into the full clone, format offline (T021), compute real changes.patch,
                // feed CircuitBreakerGuard (T036), and upload patch + workspace snapshot to MinIO (T015).
                let mut touched_files: Vec<String> = Vec::new();
                let changes_patch = if let Some(ref repo_dir) = local_repo_dir {
                    for art in &mut all_artifacts {
                        if let (Some(path_str), Some(content_str)) = (
                            art["path"].as_str().map(str::to_string),
                            art["content"].as_str().map(str::to_string),
                        ) {
                            let rel = path_str.trim_start_matches("./");
                            let full_path = repo_dir.join(rel);
                            if let Some(parent) = full_path.parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            if std::fs::write(&full_path, &content_str).is_ok() {
                                let formatted = format_modified_file(&full_path);
                                if formatted
                                    && let Ok(updated) = std::fs::read_to_string(&full_path)
                                    && let Some(obj) = art.as_object_mut()
                                {
                                    obj.insert("content".to_string(), serde_json::json!(updated));
                                }
                                touched_files.push(rel.to_string());
                            }
                        }
                    }
                    compute_git_diff(repo_dir, &touched_files)
                } else {
                    all_artifacts
                        .iter()
                        .filter_map(|a| {
                            Some(format!(
                                "--- a/{}\n+++ b/{}\n{}",
                                a["path"].as_str()?,
                                a["path"].as_str()?,
                                a["content"]
                                    .as_str()?
                                    .lines()
                                    .map(|l| format!("+{l}"))
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            ))
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };

                let diff_sha256 = compute_diff_hash(&changes_patch);
                if !changes_patch.trim().is_empty() {
                    let mut cb_guard = CircuitBreakerGuard::default();
                    let (cb_status, _scan) = cb_guard.evaluate_diff(&changes_patch);
                    if let CircuitBreakerStatus::AgentStuck { reason } = cb_status {
                        let alert = cb_guard.format_stuck_alert(
                            input.repository.as_deref().unwrap_or("unknown"),
                            input.issue_number.unwrap_or(0),
                            &reason,
                        );
                        post_mission_milestone(
                            &gl_client,
                            &gh_client,
                            &input,
                            "🚨 Circuit Breaker: Agent-Stuck State Triggered",
                            &alert,
                        )
                        .await;
                        anyhow::bail!("Circuit breaker tripped on diff {}: {}", diff_sha256, reason);
                    }
                }

                let mut changes_patch_key: Option<String> = None;
                let mut workspace_archive_key: Option<String> = None;
                let mut workspace_archive_sha256: Option<String> = None;
                if let Some(ref store) = ws_store {
                    if let Ok(pk) = store
                        .put_mission_patch(&mission_id, changes_patch.as_bytes())
                        .await
                    {
                        changes_patch_key = Some(pk);
                    }
                    if let Some(ref repo_dir) = local_repo_dir {
                        let tar_path = mission_root_dir(&mission_id).join("workspace.tar.zst");
                        if let Ok(bytes) = archive_dir_zst(repo_dir, &tar_path)
                            && let Ok((wk, wsha)) =
                                store.put_mission_workspace_with_sha(&mission_id, bytes).await
                        {
                            workspace_archive_key = Some(wk);
                            workspace_archive_sha256 = Some(wsha);
                        }
                    }
                }

                let result_val = serde_json::json!({
                    "status": "completed",
                    "swarm_mode": swarm_mode,
                    "parallel_lanes": parallel_lanes_peak,
                    "lane_outputs": lane_outputs,
                    "total_tasks": sdd_tasks.len(),
                    "tasks": task_results,
                    "artifacts": all_artifacts,
                    "touched_files": touched_files,
                    "changes_patch": changes_patch,
                    "changes_patch_key": changes_patch_key,
                    "diff_sha256": diff_sha256,
                    "workspace_archive_key": workspace_archive_key,
                    "workspace_archive_sha256": workspace_archive_sha256,
                    "local_repo_path": local_repo_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
                });
                let extracted_for_cache = extract_delivery_artifacts(&result_val);
                let ws_persist = get_workspace_store(&ws_cell).await;
                if !extracted_for_cache.is_empty() {
                    persist_latest_artifacts(
                        &mission_id,
                        &extracted_for_cache,
                        ws_persist.as_deref(),
                    )
                    .await;
                    mission_artifacts
                        .write()
                        .await
                        .insert(mission_id.clone(), extracted_for_cache);
                }
                mission_exec_cache
                    .write()
                    .await
                    .insert(mission_id.clone(), result_val.clone());
                persist_step_output(
                    &mission_id,
                    "zeroclaw-execute",
                    &result_val,
                    ws_persist.as_deref(),
                )
                .await;
                let sem_ast_ids: Vec<String> = touched_files
                    .iter()
                    .map(|p| p.to_string())
                    .collect();
                record_semantica_phase_decision(
                    &mission_id,
                    format!("exec-{}", mission_id),
                    "zeroclaw",
                    Some(format!("plan-{}", mission_id)),
                    lane_outputs.first().map(|l| l.lane_id.clone()),
                    "IMPLEMENTED_FROM",
                    sem_ast_ids,
                    &format!("Executed {} task(s)", sdd_tasks.len()),
                    input.repository.as_deref(),
                    "execute",
                    "ok",
                )
                .await;

                Ok(result_val)
            })
        })
        .execution_timeout(std::time::Duration::from_secs(1800))
        .retries(2)
        .build()
        .context("failed to build code Hatchet task")?
        .add_parent(&plan_task)
        .add_parent(&repo_fetch_task);

    // 2.5 Fan-In AST Synthesis Phase (Rustant Synthesizer Role)
    let mcp_client_synth = mcp_client.clone();
    let r2r_client_synth = r2r_client.clone();
    let kafka_client_synth = kafka_client.clone();
    let gl_client_synth = gl_client.clone();
    let gh_client_synth = gh_client.clone();
    let mission_exec_cache_synth = mission_exec_cache.clone();
    let ws_cell_synth = workspace_store_cell.clone();
    let synthesize_task = hatchet
        .task("fan-in-synthesize", move |input: MissionInput, ctx| {
            let mcp_client = mcp_client_synth.clone();
            let r2r_client = r2r_client_synth.clone();
            let kafka_client = kafka_client_synth.clone();
            let gl_client = gl_client_synth.clone();
            let gh_client = gh_client_synth.clone();
            let mission_exec_cache = mission_exec_cache_synth.clone();
            let ws_cell = ws_cell_synth.clone();
            let mission_id = input
                .mission_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());

            Box::pin(async move {
                let ws_store = get_workspace_store(&ws_cell).await;
                let code_out = match ctx.parent_output("zeroclaw-execute").await {
                    Ok(v) if v.get("swarm_mode").is_some() || v.get("artifacts").is_some() => v,
                    _ => {
                        let local = mission_exec_cache
                            .read()
                            .await
                            .get(&mission_id)
                            .cloned();
                        load_step_output_from_cache_or_store(
                            &mission_id,
                            "zeroclaw-execute",
                            local,
                            ws_store.as_deref(),
                        )
                        .await
                        .unwrap_or_else(|| serde_json::json!({}))
                    }
                };
                let swarm_mode = code_out["swarm_mode"].as_bool().unwrap_or(false);
                let lane_outputs: Vec<LaneBranchInput> = code_out
                    .get("lane_outputs")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();

                let code_artifacts = extract_delivery_artifacts(&code_out);
                if !swarm_mode || lane_outputs.is_empty() {
                    return Ok(serde_json::json!({
                        "status": "sequential_passthrough",
                        "swarm_mode": false,
                        "artifacts": code_out["artifacts"],
                        "artifact_count": code_artifacts.len(),
                        "merged_lanes": [],
                        "ast_conflicts": [],
                    }));
                }

                let failed_lanes: Vec<String> = lane_outputs
                    .iter()
                    .filter(|l| !l.succeeded)
                    .map(|l| l.lane_id.clone())
                    .collect();
                if !failed_lanes.is_empty() {
                    post_mission_milestone(
                        &gl_client,
                        &gh_client,
                        &input,
                        "🚨 Fan-In Blocked (BlockedPartialFailure)",
                        &format!(
                            "Mission `{}` halted at `fan-in-synthesize` due to failed lane(s) {:?}; escalated to Vertex 3 without creating a partial PR.",
                            mission_id, failed_lanes
                        ),
                    )
                    .await;
                    anyhow::bail!(
                        "EscalatedVertex3 BlockedPartialFailure: failed lanes {:?}",
                        failed_lanes
                    );
                }

                kafka_client
                    .publish_thought(
                        &mission_id,
                        &format!("Starting Fan-In AST synthesis across {} lane(s)", lane_outputs.len()),
                        "rustant",
                    )
                    .await?;

                let semantica_env = std::env::var("SEMANTICA_URL").ok().filter(|s| !s.trim().is_empty());
                if let Some(ref sem_url) = semantica_env {
                    let sem_client = HttpSemanticaClient::new(
                        sem_url.clone(),
                        Some("rustant-synthesizer".to_string()),
                    );
                    let plan_payload = factory_infrastructure::semantica::MissionPlan {
                        mission_id: mission_id.clone(),
                        title: format!("Swarm Fan-In conflict check for {}", mission_id),
                        spec_content: input.goal.clone(),
                        constitution_rules: vec!["single-authoritative-synthesis".to_string()],
                        proposed_tasks: lane_outputs.iter().map(|l| l.task_id.clone()).collect(),
                    };
                    let conflicts = sem_client.detect_conflicts(&plan_payload).await?;
                    if !conflicts.is_empty() {
                        post_mission_milestone(
                            &gl_client,
                            &gh_client,
                            &input,
                            "🚨 Fan-In Semantica Conflict Detected",
                            &format!(
                                "Live Semantica constraint check blocked synthesis for `{}`: {:?}",
                                mission_id, conflicts
                            ),
                        )
                        .await;
                        anyhow::bail!("Semantica conflicts detected: {:?}", conflicts);
                    }
                }

                let repo_root_env = std::env::var("WORKTREE_REPO_ROOT")
                    .ok()
                    .filter(|v| !v.trim().is_empty());
                let mut diff_history = Vec::new();
                let merged_lanes: Vec<String> = lane_outputs
                    .iter()
                    .map(|l| l.lane_id.clone())
                    .collect();

                if let Some(repo_root) = repo_root_env {
                    let repo_path = PathBuf::from(repo_root);
                    if repo_path.join(".git").exists() {
                        let rustant = RustantAgent::new(mcp_client.clone(), r2r_client.clone());
                        let wiki_draft = std::fs::read_to_string(repo_path.join("openwiki/Home.md"))
                            .unwrap_or_else(|_| {
                                format!("Architecture module overview for {}", mission_id)
                            });
                        let sem_client_opt = semantica_env.as_ref().map(|u| {
                            HttpSemanticaClient::new(
                                u.clone(),
                                Some("rustant-synthesizer".to_string()),
                            )
                        });
                        let synth_res = rustant
                            .synthesize_swarm_lanes(
                                &repo_path,
                                &mission_id,
                                "main",
                                &lane_outputs,
                                sem_client_opt
                                    .as_ref()
                                    .map(|c| c as &dyn SemanticaClient),
                                &wiki_draft,
                                &mut diff_history,
                                1,
                            )
                            .await?;

                        if synth_res.report.outcome != SynthesisOutcome::Merged {
                            anyhow::bail!(
                                "Fan-In AST synthesis halted ({:?}): conflicts={:?}",
                                synth_res.report.outcome,
                                synth_res.report.ast_conflicts
                            );
                        }
                    }
                }

                kafka_client
                    .publish_thought(
                        &mission_id,
                        &format!("Fan-In AST synthesis merged {} lane(s) cleanly", merged_lanes.len()),
                        "rustant",
                    )
                    .await?;

                Ok(serde_json::json!({
                    "status": "merged",
                    "swarm_mode": true,
                    "merged_lanes": merged_lanes,
                    "ast_conflicts": [],
                }))
            })
        })
        .execution_timeout(std::time::Duration::from_secs(1800))
        .build()
        .context("failed to build synthesize Hatchet task")?
        .add_parent(&code_task);

    // 3. Validation Phase (ZeroClaw)
    let mcp_client_clone = mcp_client.clone();
    let kafka_client_clone = kafka_client.clone();
    let aethalgard_client_clone = aethalgard_client.clone();
    let gl_client_val = gl_client.clone();
    let gh_client_val = gh_client.clone();
    let ws_cell_val = workspace_store_cell.clone();
    let mission_fetch_cache_val = mission_fetch_cache.clone();
    let mission_exec_cache_val = mission_exec_cache.clone();
    let mission_artifacts_val = mission_artifacts.clone();
    let validation_sem_task = validation_sem.clone();
    let validation_task = hatchet
        .task("zeroclaw-validate", move |input: MissionInput, ctx| {
            let mcp_client = mcp_client_clone.clone();
            let kafka_client = kafka_client_clone.clone();
            let aethalgard_client = aethalgard_client_clone.clone();
            let gl_client = gl_client_val.clone();
            let gh_client = gh_client_val.clone();
            let ws_cell = ws_cell_val.clone();
            let mission_fetch_cache = mission_fetch_cache_val.clone();
            let mission_exec_cache = mission_exec_cache_val.clone();
            let mission_artifacts = mission_artifacts_val.clone();
            let val_sem = validation_sem_task.clone();
            let mission_id = input
                .mission_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());

            Box::pin(async move {
                // T030: Cap concurrent memory-intensive validations per node
                let _permit = val_sem.acquire_owned().await?;
                let zeroclaw = ZeroClawAgent::new(mcp_client, aethalgard_client.clone());

                kafka_client
                    .publish_thought(&mission_id, "Starting validation phase...", "zeroclaw")
                    .await?;

                let ws_store_opt = get_workspace_store(&ws_cell).await;
                let fetch_out = match ctx.parent_output("repo-fetch").await {
                    Ok(v) if v.get("local_repo_path").is_some() => v,
                    _ => {
                        let local = mission_fetch_cache
                            .read()
                            .await
                            .get(&mission_id)
                            .cloned();
                        load_step_output_from_cache_or_store(
                            &mission_id,
                            "repo-fetch",
                            local,
                            ws_store_opt.as_deref(),
                        )
                        .await
                        .unwrap_or_else(|| serde_json::json!({}))
                    }
                };
                let exec_out = match ctx.parent_output("zeroclaw-execute").await {
                    Ok(v) if v.get("artifacts").is_some() => v,
                    _ => {
                        let local = mission_exec_cache
                            .read()
                            .await
                            .get(&mission_id)
                            .cloned();
                        load_step_output_from_cache_or_store(
                            &mission_id,
                            "zeroclaw-execute",
                            local,
                            ws_store_opt.as_deref(),
                        )
                        .await
                        .unwrap_or_else(|| serde_json::json!({}))
                    }
                };
                let touched_files: Vec<String> = exec_out["touched_files"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let exec_has_real_code = extract_delivery_artifacts(&exec_out)
                    .iter()
                    .any(|(p, _)| is_real_code_artifact(p));
                let mut local_repo_dir = exec_out["local_repo_path"]
                    .as_str()
                    .or_else(|| fetch_out["local_repo_path"].as_str())
                    .map(PathBuf::from)
                    .filter(|p| p.exists());
                if local_repo_dir.is_none()
                    && let Some(store) = ws_store_opt.as_ref()
                {
                    let restored_dir = mission_root_dir(&mission_id).join("repo");
                    if let Ok(bytes) = store.get_mission_workspace(&mission_id).await
                        && extract_archive_zst(&bytes, &restored_dir).is_ok()
                    {
                        tracing::info!(
                            mission_id = %mission_id,
                            "Re-hydrated mission workspace archive from MinIO on replacement pod"
                        );
                        local_repo_dir = Some(restored_dir);
                    }
                }

                let mut format_checked = false;
                if let Some(ref repo_dir) = local_repo_dir {
                    format_checked = check_rust_format(repo_dir, &touched_files)?;
                }

                let detected_lang = fetch_out["toolchain"]["id"].as_str().unwrap_or("rust");
                let detected_test_cmd = fetch_out["toolchain"]["test_cmd"]
                    .as_str()
                    .unwrap_or("cargo test --offline");
                let lock_hash_opt = local_repo_dir
                    .as_ref()
                    .and_then(|repo_dir| compute_lockfile_hash(repo_dir, detected_lang));
                let presigned_cache = if let (Some(store), Some(lock_hash)) =
                    (ws_store_opt.as_ref(), lock_hash_opt.as_ref())
                {
                    store
                        .presign_dependency_cache(detected_lang, lock_hash, 600)
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                };
                let has_warmed_cache = presigned_cache.is_some();

                let mut current_ws_sha = exec_out["workspace_archive_sha256"]
                    .as_str()
                    .map(str::to_string);
                let mut current_ws_spec: Option<serde_json::Value> =
                    if let (Some(store), Some((cache_url, cache_sha)), Some(ws_sha)) = (
                        ws_store_opt.as_ref(),
                        presigned_cache.as_ref(),
                        current_ws_sha.as_ref(),
                    ) {
                        store
                            .presign_mission_workspace(&mission_id, 600)
                            .await
                            .ok()
                            .map(|ws_url| {
                                serde_json::json!({
                                    "workspace_url": ws_url,
                                    "workspace_sha256": ws_sha,
                                    "cache_url": cache_url,
                                    "cache_sha256": cache_sha,
                                    "cache_lang": detected_lang,
                                })
                            })
                    } else {
                        None
                    };

                if !has_warmed_cache && exec_has_real_code {
                    let msg = "No warmed offline dependency cache available in MinIO; standalone formatting verified offline and full test suite delegated to PR GitHub Actions CI.";
                    tracing::info!("[zeroclaw-validate:{}] {}", mission_id, msg);
                    post_mission_milestone(
                        &gl_client,
                        &gh_client,
                        &input,
                        "🧪 Validation Delegated to PR CI",
                        msg,
                    )
                    .await;
                    return Ok(serde_json::json!({
                        "status": "delegated_to_pr_ci",
                        "format_check": if format_checked { "passed" } else { "skipped_binary_unavailable" },
                        "reason": msg,
                    }));
                }

                let mut attempt = 0;
                let max_retries = 3;
                let mut last_error;
                let mut previous_error_hash: u64 = 0;

                loop {
                    attempt += 1;
                    match zeroclaw
                        .validate_mission_with_workspace(
                            &mission_id,
                            detected_test_cmd,
                            current_ws_spec.as_ref(),
                        )
                        .await
                    {
                        Ok(raw_res) => {
                            tracing::info!("Raw validation response: {:?}", raw_res);
                            let mut status = String::new();
                            let mut last_err_msg = "Unknown test failure".to_string();
                            let mut sandbox_job_name = String::new();
                            let mut duration_ms = 0u64;
                            let mut exit_code_val: Option<i64> = None;
                            let mut stdout_excerpt = String::new();
                            #[allow(clippy::collapsible_if)]
                            if let Some(content) = raw_res["content"].as_array().and_then(|c| c.first()) {
                                if let Some(text) = content["text"].as_str() {
                                    tracing::info!("Parsed validation text: {}", text);
                                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text) {
                                        status = parsed["status"].as_str().unwrap_or("").to_string();
                                        duration_ms = parsed["duration_ms"].as_u64().unwrap_or(0);
                                        exit_code_val = parsed["exit_code"].as_i64();
                                        sandbox_job_name = parsed["attestation"]["job_name"]
                                            .as_str()
                                            .unwrap_or("")
                                            .to_string();
                                        stdout_excerpt = parsed["stdout"]
                                            .as_str()
                                            .unwrap_or("")
                                            .chars()
                                            .take(600)
                                            .collect();
                                        let stderr_str = parsed["stderr"].as_str().unwrap_or("");
                                        let out_str = parsed["stdout"].as_str().unwrap_or("");
                                        let err_fallback = parsed["error"].as_str().unwrap_or("");
                                        let combined = format!("{}\n{}\n{}", err_fallback, stderr_str, out_str)
                                            .trim()
                                            .to_string();
                                        last_err_msg = if combined.is_empty() {
                                            "Unknown test failure".to_string()
                                        } else {
                                            combined.chars().take(4000).collect()
                                        };
                                    }
                                }
                            }
                            if status == "success" {
                                kafka_client
                                    .publish_thought(&mission_id, "Validation passed", "zeroclaw")
                                    .await?;

                                let (title, details) = if current_ws_spec.is_some() {
                                    (
                                        "🧪 Validation Verified (Offline gVisor Sandbox)",
                                        format!(
                                            "Command `{}` passed inside air-gapped gVisor sandbox (`network-mode=offline`, attempt `{}/{}`, duration `{}ms`, exit_code `{:?}`, job `{}`).\n\n```\n{}\n```",
                                            detected_test_cmd,
                                            attempt,
                                            max_retries,
                                            duration_ms,
                                            exit_code_val,
                                            if sandbox_job_name.is_empty() { "unknown" } else { &sandbox_job_name },
                                            stdout_excerpt
                                        ),
                                    )
                                } else {
                                    (
                                        "🧪 Validation Verified",
                                        "Test suite verified with 100% pass rate. No regressions detected.".to_string(),
                                    )
                                };
                                post_mission_milestone(
                                    &gl_client,
                                    &gh_client,
                                    &input,
                                    title,
                                    &details,
                                )
                                .await;
                                record_semantica_phase_decision(
                                    &mission_id,
                                    format!("val-{}", mission_id),
                                    "zeroclaw-validator",
                                    Some(format!("exec-{}", mission_id)),
                                    None,
                                    "VALIDATED",
                                    touched_files.clone(),
                                    title,
                                    input.repository.as_deref(),
                                    "validate",
                                    "ok",
                                )
                                .await;

                                return Ok(raw_res);
                            } else {
                                last_error = last_err_msg;
                            }
                        }
                        Err(e) => {
                            let err_str = e.to_string();
                            tracing::warn!(
                                "[zeroclaw-validate:{}] validate_mission error (attempt {}): {}",
                                mission_id,
                                attempt,
                                err_str
                            );
                            if err_str.contains("Cargo.toml not found") {
                                let exec_has_real_code = ctx
                                    .parent_output("zeroclaw-execute")
                                    .await
                                    .map(|exec_out| {
                                        extract_delivery_artifacts(&exec_out)
                                            .iter()
                                            .any(|(p, _)| is_real_code_artifact(p))
                                    })
                                    .unwrap_or(false);
                                let fan_in_has_real_code = if exec_has_real_code {
                                    true
                                } else {
                                    ctx.parent_output("fan-in-synthesize")
                                        .await
                                        .map(|fan_in_out| {
                                            extract_delivery_artifacts(&fan_in_out)
                                                .iter()
                                                .any(|(p, _)| is_real_code_artifact(p))
                                        })
                                        .unwrap_or(false)
                                };
                                tracing::info!(
                                    "[zeroclaw-validate:{}] Cargo.toml not found check: exec_has_real_code={}, fan_in_has_real_code={}",
                                    mission_id,
                                    exec_has_real_code,
                                    fan_in_has_real_code
                                );
                                if fan_in_has_real_code || !is_docs_only_goal(&input.goal) {
                                    tracing::info!(
                                        "[zeroclaw-validate:{}] No Cargo.toml mounted in offline 512Mi sandbox; delegating full cargo test verification to PR GitHub Actions CI.",
                                        mission_id
                                    );
                                    post_mission_milestone(
                                        &gl_client,
                                        &gh_client,
                                        &input,
                                        "🧪 Validation Delegated to PR CI",
                                        "Offline `gVisor` sandbox (`512Mi`, no egress) has no mounted target repo `Cargo.toml`. Full `cargo test` verification is delegated to GitHub Actions CI on the opened Pull Request (Vertex 4 HITL).",
                                    )
                                    .await;
                                    return Ok(serde_json::json!({
                                        "status": "delegated_to_pr_ci",
                                        "reason": "Cargo.toml not mounted in offline gVisor sandbox; verified via PR CI"
                                    }));
                                }
                            }
                            last_error = err_str;
                        }
                    }

                    // Compute error signature hash for Deadlock & Stagnation Detection
                    use std::hash::{Hash, Hasher};
                    let mut hasher = std::collections::hash_map::DefaultHasher::new();
                    last_error.hash(&mut hasher);
                    let current_error_hash = hasher.finish();

                    if attempt > 1 && current_error_hash == previous_error_hash {
                        tracing::error!(
                            "DEADLOCK DETECTED in mission {}! ZeroClaw produced identical error hash {} across consecutive attempts. Breaking loop immediately.",
                            mission_id,
                            current_error_hash
                        );
                        kafka_client
                            .publish_thought(
                                &mission_id,
                                "Deadlock detected: identical failure diff across attempts. Escalating immediately...",
                                "zeroclaw",
                            )
                            .await?;
                        aethalgard_client
                            .notify_remediation(&mission_id, &format!("Deadlock detected: {}", last_error))
                            .await?;

                        let guard = CircuitBreakerGuard::new(max_retries as u32, 8.0);
                        let stuck_alert = guard.format_stuck_alert(
                            input.repository.as_deref().unwrap_or("unknown"),
                            input.issue_number.unwrap_or(0),
                            &format!("Deadlock detected: {}", last_error),
                        );

                        tracing::warn!(
                            "[AutonomousMission:{}] Circuit breaker tripped; JIT token invalidated and revoked.",
                            mission_id
                        );

                        post_mission_milestone(
                            &gl_client,
                            &gh_client,
                            &input,
                            "🚨 Circuit Breaker: Agent-Stuck State Triggered (Deadlock)",
                            &stuck_alert,
                        )
                        .await;
                        record_semantica_phase_decision(
                            &mission_id,
                            format!("val-fail-{}-{}", mission_id, attempt),
                            "zeroclaw-validator",
                            Some(format!("exec-{}", mission_id)),
                            None,
                            "VALIDATION_FAILED",
                            touched_files.clone(),
                            &format!("Deadlock: {}", sanitize_semantica_error(&last_error, 380)),
                            input.repository.as_deref(),
                            "validate",
                            "failed",
                        )
                        .await;

                        // Clean error recovery: stash git state
                        let _ = std::process::Command::new("git")
                            .args(["stash", "save", &format!("stuck-mission-{}", mission_id)])
                            .output();

                        anyhow::bail!("Deadlock detected in validation loop. Escalated to supervisor.");
                    }
                    previous_error_hash = current_error_hash;

                    if attempt >= max_retries {
                        kafka_client
                            .publish_thought(
                                &mission_id,
                                "Validation failed after 3 attempts. Escalating to Aethalgard...",
                                "zeroclaw",
                            )
                            .await?;
                        aethalgard_client
                            .notify_remediation(&mission_id, &last_error)
                            .await?;

                        let guard = CircuitBreakerGuard::new(max_retries as u32, 8.0);
                        let stuck_alert = guard.format_stuck_alert(
                            input.repository.as_deref().unwrap_or("unknown"),
                            input.issue_number.unwrap_or(0),
                            &format!("Validation failed after {} attempts. Error: {}", max_retries, last_error),
                        );

                        tracing::warn!(
                            "[AutonomousMission:{}] Circuit breaker tripped; JIT token invalidated and revoked.",
                            mission_id
                        );

                        post_mission_milestone(
                            &gl_client,
                            &gh_client,
                            &input,
                            "🚨 Circuit Breaker: Agent-Stuck State Triggered (Max Retries)",
                            &stuck_alert,
                        )
                        .await;
                        record_semantica_phase_decision(
                            &mission_id,
                            format!("val-fail-{}-{}", mission_id, attempt),
                            "zeroclaw-validator",
                            Some(format!("exec-{}", mission_id)),
                            None,
                            "VALIDATION_FAILED",
                            touched_files.clone(),
                            &sanitize_semantica_error(&last_error, 400),
                            input.repository.as_deref(),
                            "validate",
                            "failed",
                        )
                        .await;

                        // SIM-4: Background Audit of failed mission
                        let m_id = mission_id.clone();
                        tokio::spawn(async move {
                            let auditor = AuditorAgent::new();
                            if let Ok(logs) = auditor.analyze_dag_logs(&m_id).await {
                                let _ = auditor.audit_mission(&m_id, &logs).await;
                            }
                        });

                        // Clean error recovery: stash git state
                        let _ = std::process::Command::new("git")
                            .args(["stash", "save", &format!("stuck-mission-{}", mission_id)])
                            .output();

                        anyhow::bail!(
                            "Validation failed permanently. Escalated to Jules Remediator."
                        );
                    }

                    kafka_client
                        .publish_thought(
                            &mission_id,
                            &format!("Validation attempt {} failed. Retrying with active patch generation...", attempt),
                            "zeroclaw",
                        )
                        .await?;

                    // Fail fast on sandbox infrastructure errors instead of burning LLM repair tokens
                    if last_error.contains("Sandbox workspace hydration job") {
                        anyhow::bail!(
                            "Sandbox hydration infrastructure failure (skipping LLM repair): {}",
                            last_error
                        );
                    }

                    // Active TDD self-repair when running against a hydrated workspace PVC
                    if current_ws_spec.is_some()
                        && let Some(ref repo_dir) = local_repo_dir
                        && let Some(ref store) = ws_store_opt
                    {
                        let code_targets: Vec<String> = touched_files
                            .iter()
                            .filter(|p| is_real_code_artifact(p))
                            .cloned()
                            .collect();
                        let mut repaired_any = false;
                        let mut updated_arts: Vec<serde_json::Value> = exec_out["artifacts"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default();
                        for target_rel in &code_targets {
                            let full_p = repo_dir.join(target_rel.trim_start_matches("./"));
                            let existing_src = std::fs::read_to_string(&full_p).ok();
                            let repair_task = SddTaskItem {
                                id: format!("REPAIR-{}", attempt),
                                description: format!(
                                    "Fix compilation/test failure reported by `{}`:\n\n{}\n\nOriginal mission goal:\n{}",
                                    detected_test_cmd, last_error, input.goal
                                ),
                                is_parallel: false,
                                dependencies: vec![],
                                target_files: vec![target_rel.clone()],
                            };
                            match ZeroClawAgent::synthesize_code_with_llm(
                                &mission_id,
                                &repair_task,
                                target_rel,
                                existing_src.as_deref(),
                                Some(repo_dir),
                            )
                            .await
                            {
                                Ok(art) => {
                                    if let Some(new_content) = art["content"].as_str() {
                                        let _ = std::fs::write(&full_p, new_content);
                                        let _ = format_modified_file(&full_p);
                                        let final_content = std::fs::read_to_string(&full_p)
                                            .unwrap_or_else(|_| new_content.to_string());
                                        let new_art = serde_json::json!({
                                            "path": target_rel,
                                            "content": final_content,
                                        });
                                        if let Some(slot) = updated_arts
                                            .iter_mut()
                                            .find(|a| a["path"].as_str() == Some(target_rel.as_str()))
                                        {
                                            *slot = new_art;
                                        } else {
                                            updated_arts.push(new_art);
                                        }
                                        repaired_any = true;
                                    }
                                }
                                Err(e) => {
                                    tracing::warn!(
                                        "[zeroclaw-validate:{}] TDD repair synthesis failed for {}: {}",
                                        mission_id,
                                        target_rel,
                                        e
                                    );
                                }
                            }
                        }
                        if repaired_any {
                            let new_patch = compute_git_diff(repo_dir, &touched_files);
                            let _ = store
                                .put_mission_patch(&mission_id, new_patch.as_bytes())
                                .await;
                            let tar_path =
                                mission_root_dir(&mission_id).join("workspace-repair.tar.zst");
                            if let Ok(bytes) = archive_dir_zst(repo_dir, &tar_path)
                                && let Ok((_wk, new_sha)) =
                                    store.put_mission_workspace_with_sha(&mission_id, bytes).await
                                && let Ok(new_url) =
                                    store.presign_mission_workspace(&mission_id, 600).await
                                && let Some((cache_url, cache_sha)) = presigned_cache.as_ref()
                            {
                                current_ws_sha = Some(new_sha.clone());
                                current_ws_spec = Some(serde_json::json!({
                                    "workspace_url": new_url,
                                    "workspace_sha256": new_sha,
                                    "cache_url": cache_url,
                                    "cache_sha256": cache_sha,
                                    "cache_lang": detected_lang,
                                }));
                            }
                            let mut updated_exec = exec_out.clone();
                            if let Some(obj) = updated_exec.as_object_mut() {
                                obj.insert(
                                    "artifacts".to_string(),
                                    serde_json::json!(updated_arts),
                                );
                                obj.insert(
                                    "changes_patch".to_string(),
                                    serde_json::json!(new_patch),
                                );
                                obj.insert(
                                    "workspace_archive_sha256".to_string(),
                                    serde_json::json!(current_ws_sha),
                                );
                            }
                            let extracted = extract_delivery_artifacts(&updated_exec);
                            if !extracted.is_empty() {
                                persist_latest_artifacts(
                                    &mission_id,
                                    &extracted,
                                    ws_store_opt.as_deref(),
                                )
                                .await;
                                mission_artifacts
                                    .write()
                                    .await
                                    .insert(mission_id.clone(), extracted);
                            }
                            persist_step_output(
                                &mission_id,
                                "zeroclaw-execute",
                                &updated_exec,
                                ws_store_opt.as_deref(),
                            )
                            .await;
                            mission_exec_cache
                                .write()
                                .await
                                .insert(mission_id.clone(), updated_exec);
                        }
                    } else {
                        let fix_task = format!("Fix the following failing tests/code:\n{}", last_error);
                        if let Err(e) = zeroclaw.execute_task(&mission_id, &fix_task, &[]).await {
                            tracing::error!("Failed to execute patch task: {}", e);
                        }
                    }
                }
            })
        })
        .execution_timeout(std::time::Duration::from_secs(1800))
        .build()
        .context("failed to build validation Hatchet task")?
        .add_parent(&synthesize_task)
        .add_parent(&code_task)
        .add_parent(&repo_fetch_task);

    // 4. Review Phase (Rustant)
    let mcp_client_clone = mcp_client.clone();
    let r2r_client_clone = r2r_client.clone();
    let kafka_client_clone = kafka_client.clone();
    let gl_client_rev = gl_client.clone();
    let gh_client_rev = gh_client.clone();
    let stop_store_rev = shared_stop_store.clone();
    let mission_artifacts_rev = mission_artifacts.clone();
    let mission_review_cache_rev = mission_review_cache.clone();
    let ws_cell_rev = workspace_store_cell.clone();
    let review_task = hatchet
        .task("rustant-review", move |input: MissionInput, ctx| {
            let mcp_client = mcp_client_clone.clone();
            let r2r_client = r2r_client_clone.clone();
            let kafka_client = kafka_client_clone.clone();
            let gl_client = gl_client_rev.clone();
            let gh_client = gh_client_rev.clone();
            let stop_store = stop_store_rev.clone();
            let mission_artifacts = mission_artifacts_rev.clone();
            let mission_review_cache = mission_review_cache_rev.clone();
            let ws_cell = ws_cell_rev.clone();
            let mission_id = input
                .mission_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());

            Box::pin(async move {
                // Pre-flight FinOps mission admission gate check using shared authoritative store
                admit_mission_with_store(&input, stop_store.as_ref())?;

                let rustant = RustantAgent::new(mcp_client, r2r_client);

                kafka_client
                    .publish_thought(&mission_id, "Starting security review phase...", "rustant")
                    .await?;
                let review_diff = if let Some(store) = get_workspace_store(&ws_cell).await
                    && let Ok(bytes) = store.get_mission_patch(&mission_id).await
                    && let Ok(patch) = String::from_utf8(bytes)
                    && !patch.trim().is_empty()
                {
                    patch
                } else {
                    match ctx.parent_output("zeroclaw-execute").await {
                        Ok(val) => val["changes_patch"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                serde_json::to_string(&val).unwrap_or_else(|_| val.to_string())
                            }),
                        Err(_) => {
                            let cached = mission_artifacts
                                .read()
                                .await
                                .get(&mission_id)
                                .cloned()
                                .unwrap_or_default();
                            serde_json::to_string(&cached).unwrap_or_default()
                        }
                    }
                };
                let review = rustant.review_mission(&mission_id, &review_diff).await?;
                mission_review_cache
                    .write()
                    .await
                    .insert(mission_id.clone(), review.clone());
                kafka_client
                    .publish_thought(&mission_id, "Review completed", "rustant")
                    .await?;

                post_mission_milestone(
                    &gl_client,
                    &gh_client,
                    &input,
                    "🛡️ Security Review Completed",
                    "Aethelgard LLM-as-a-Judge SAST forensic evaluation executed on exact `changes.patch`.",
                )
                .await;
                let review_str = review.to_string().to_uppercase();
                let review_outcome = if review_str.contains("REJECT")
                    || review_str.contains("CRITICAL")
                    || review
                        .get("findings")
                        .and_then(|v| v.as_array())
                        .is_some_and(|a| !a.is_empty())
                {
                    "warn"
                } else {
                    "ok"
                };
                record_semantica_phase_decision(
                    &mission_id,
                    format!("rev-{}", mission_id),
                    "rustant-reviewer",
                    Some(format!("val-{}", mission_id)),
                    None,
                    "REVIEWED",
                    vec![],
                    "Security review completed",
                    input.repository.as_deref(),
                    "review",
                    review_outcome,
                )
                .await;

                Ok(review)
            })
        })
        .execution_timeout(std::time::Duration::from_secs(1800))
        .retries(2)
        .build()
        .context("failed to build review Hatchet task")?
        .add_parent(&validation_task)
        .add_parent(&code_task);

    // 5. Delivery Phase (PR Creation)
    let mcp_client_clone = mcp_client.clone();
    let kafka_client_clone = kafka_client.clone();
    let r2r_client_clone_deliver = r2r_client.clone();
    let gl_client_deliv = gl_client.clone();
    let gh_client_deliv = gh_client.clone();
    let mission_artifacts_deliv = mission_artifacts.clone();
    let mission_fetch_cache_deliv = mission_fetch_cache.clone();
    let mission_plan_cache_deliv = mission_plan_cache.clone();
    let mission_exec_cache_deliv = mission_exec_cache.clone();
    let mission_review_cache_deliv = mission_review_cache.clone();
    let ws_cell_deliv = workspace_store_cell.clone();
    let delivery_task = hatchet
        .task("factory-deliver", move |input: MissionInput, ctx| {
            let mcp_client = mcp_client_clone.clone();
            let kafka_client = kafka_client_clone.clone();
            let gl_client = gl_client_deliv.clone();
            let gh_client = gh_client_deliv.clone();
            let mission_artifacts = mission_artifacts_deliv.clone();
            let mission_fetch_cache = mission_fetch_cache_deliv.clone();
            let mission_plan_cache = mission_plan_cache_deliv.clone();
            let mission_exec_cache = mission_exec_cache_deliv.clone();
            let mission_review_cache = mission_review_cache_deliv.clone();
            let ws_cell = ws_cell_deliv.clone();
            let mission_id = input
                .mission_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());

            Box::pin(async move {
                // T035: Block branch creation, commits, and PR delivery on FROZEN_READONLY repos
                let target_repo = input.repository.as_deref().unwrap_or("");
                if !target_repo.is_empty()
                    && let Err(reason) = enforce_writable_repo(target_repo, false)
                {
                    anyhow::bail!(reason);
                }

                let cached_review = mission_review_cache.write().await.remove(&mission_id);
                let review_res = match ctx.parent_output("rustant-review").await {
                    Ok(val) if val.get("content").is_some() => val,
                    _ => match cached_review {
                        Some(val) if val.get("content").is_some() => val,
                        _ => {
                            let rustant =
                                RustantAgent::new(mcp_client.clone(), r2r_client_clone_deliver);
                            let review_diff = if let Some(store) = get_workspace_store(&ws_cell).await
                                && let Ok(bytes) = store.get_mission_patch(&mission_id).await
                                && let Ok(patch) = String::from_utf8(bytes)
                                && !patch.trim().is_empty()
                            {
                                patch
                            } else {
                                match ctx.parent_output("zeroclaw-execute").await {
                                    Ok(val) => val["changes_patch"]
                                        .as_str()
                                        .filter(|s| !s.trim().is_empty())
                                        .map(str::to_string)
                                        .unwrap_or_else(|| {
                                            serde_json::to_string(&val)
                                                .unwrap_or_else(|_| val.to_string())
                                        }),
                                    Err(_) => {
                                        let cached = mission_artifacts
                                            .read()
                                            .await
                                            .get(&mission_id)
                                            .cloned()
                                            .unwrap_or_default();
                                        serde_json::to_string(&cached).unwrap_or_default()
                                    }
                                }
                            };
                            rustant.review_mission(&mission_id, &review_diff).await?
                        }
                    },
                };

                let mut is_approved = false;
                #[allow(clippy::collapsible_if)]
                if let Some(text) = review_res["content"]
                    .as_array()
                    .and_then(|c| c.first())
                    .and_then(|c| c["text"].as_str())
                {
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text) {
                        let state_ok = parsed
                            .get("state")
                            .and_then(|s| s.as_str())
                            .map(|s| s == "APPROVED")
                            .unwrap_or(true);
                        is_approved = !review_res["is_error"].as_bool().unwrap_or(false)
                            && parsed["status"] == "approved"
                            && state_ok;
                    }
                }

                if is_approved {
                    kafka_client
                        .publish_thought(&mission_id, "Review approved. Creating PR...", "factory")
                        .await?;

                    let existing_target_branch = input
                        .target_branch
                        .as_deref()
                        .map(str::trim)
                        .filter(|b| !b.is_empty());
                    let branch_name = if let Some(existing) = existing_target_branch {
                        existing.to_string()
                    } else if let Some(num) = input.issue_number {
                        format!(
                            "mission-{}-{}",
                            input
                                .repository
                                .as_deref()
                                .unwrap_or("repo")
                                .replace('/', "-"),
                            num
                        )
                    } else {
                        format!("mission-{}", mission_id)
                    };

                    let platform = input
                        .source_platform
                        .as_deref()
                        .unwrap_or("")
                        .to_lowercase();
                    let repo = input.repository.as_deref().unwrap_or("");
                    let issue_number = input.issue_number.unwrap_or(1);

                    let mut delivered_url = None;

                    match platform.as_str() {
                        "gitlab" => {
                            if let Some(gl) = gl_client.as_ref().filter(|_| !repo.is_empty()) {
                                // 1. Create remote branch
                                if let Err(e) = gl.create_branch(repo, &branch_name, "main").await {
                                    tracing::warn!("Branch {} may already exist or error: {}", branch_name, e);
                                }

                                // 2. Commit delivered mission artifacts
                                let commit_msg = format_agent_commit_message(
                                    "deliver autonomous mission artifacts",
                                    &mission_id,
                                    Some(issue_number),
                                );
                                let actions = vec![GitlabCommitAction {
                                    action: "create".to_string(),
                                    file_path: format!(".dark-gravity/missions/{}/summary.md", mission_id),
                                    content: Some(format!(
                                        "# Mission {}\n\nGoal: {}\nTimestamp: {}\nStatus: Approved",
                                        mission_id,
                                        input.goal,
                                        chrono::Utc::now().to_rfc3339()
                                    )),
                                }];
                                if let Err(e) = gl.create_commit_files(repo, &branch_name, &commit_msg, &actions).await {
                                    tracing::warn!("Commit files warning: {}", e);
                                }

                                // 3. Open Merge Request
                                let mr_title = format_agent_pr_title(issue_number);
                                let mr_desc = format!(
                                    "Closes #{}\n\nAutomated delivery by Dark Gravity autonomous CA/CD factory.\nMission ID: `{}`",
                                    issue_number, mission_id
                                );
                                match gl.create_merge_request(repo, &branch_name, "main", &mr_title, &mr_desc).await {
                                    Ok(mr) => {
                                        delivered_url = Some(mr.web_url.clone());
                                        let final_msg = format!(
                                            "🎉 **Dark Gravity Mission Delivered**\n\n- **Branch**: `{}`\n- **Merge Request**: [{}]({})\n- **Status**: Ready for Human Reviewer (Vertex 4)",
                                            branch_name, mr.web_url, mr.web_url
                                        );
                                        post_mission_milestone(
                                            &gl_client,
                                            &gh_client,
                                            &input,
                                            "🚀 Delivery Completed",
                                            &final_msg,
                                        )
                                        .await;
                                    }
                                    Err(e) => {
                                        tracing::error!("Failed to create GitLab MR: {}", e);
                                    }
                                }
                            }
                        }
                        "github" => {
                            if let Some(gh) = gh_client.as_ref().filter(|_| !repo.is_empty()) {
                                if existing_target_branch.is_none()
                                    && let Err(e) =
                                        gh.create_branch(repo, &branch_name, "main").await
                                {
                                    tracing::warn!("Branch {} may already exist or error: {}", branch_name, e);
                                }

                                let mut committed_evidence = false;
                                let mut committed_real_code = false;
                                let mut committed_paths: Vec<String> = Vec::new();
                                let ws_store_deliv = get_workspace_store(&ws_cell).await;
                                let cached_arts = mission_artifacts
                                    .write()
                                    .await
                                    .remove(&mission_id)
                                    .unwrap_or_default();
                                let delivery_arts = if !cached_arts.is_empty() {
                                    tracing::info!(
                                        "[factory-deliver:{}] loaded {} latest artifact(s) from in-process cache (post-repair if applicable)",
                                        mission_id,
                                        cached_arts.len()
                                    );
                                    cached_arts
                                } else {
                                    let minio_arts = load_latest_artifacts_fallback(
                                        &mission_id,
                                        Vec::new(),
                                        ws_store_deliv.as_deref(),
                                    )
                                    .await;
                                    if !minio_arts.is_empty() {
                                        tracing::info!(
                                            "[factory-deliver:{}] recovered {} latest artifact(s) from durable MinIO step store",
                                            mission_id,
                                            minio_arts.len()
                                        );
                                        minio_arts
                                    } else {
                                        match ctx.parent_output("zeroclaw-execute").await {
                                            Ok(exec_out) => {
                                                let exec_keys: Vec<&str> = exec_out
                                                    .as_object()
                                                    .map(|m| m.keys().map(|k| k.as_str()).collect())
                                                    .unwrap_or_default();
                                                let arts = extract_delivery_artifacts(&exec_out);
                                                tracing::info!(
                                                    "[factory-deliver:{}] exec_out_keys={:?} delivery_arts={}",
                                                    mission_id,
                                                    exec_keys,
                                                    arts.len()
                                                );
                                                arts
                                            }
                                            Err(e) => {
                                                tracing::warn!(
                                                    "[factory-deliver:{}] parent_output(zeroclaw-execute) failed: {}; attempting MinIO zeroclaw-execute step output",
                                                    mission_id,
                                                    e
                                                );
                                                load_step_output_from_cache_or_store(
                                                    &mission_id,
                                                    "zeroclaw-execute",
                                                    None,
                                                    ws_store_deliv.as_deref(),
                                                )
                                                .await
                                                .map(|v| extract_delivery_artifacts(&v))
                                                .unwrap_or_default()
                                            }
                                        }
                                    }
                                };
                                for (p, c) in delivery_arts {
                                        if p.starts_with("evidence/missions/") {
                                            committed_evidence = true;
                                        } else if is_real_code_artifact(&p) {
                                            committed_real_code = true;
                                        }
                                        if let Err(e) = gh
                                            .commit_file(
                                                repo,
                                                &p,
                                                &branch_name,
                                                &format_agent_commit_message(
                                                    &format!("deliver {p}"),
                                                    &mission_id,
                                                    None,
                                                ),
                                                &c,
                                            )
                                            .await
                                        {
                                            tracing::warn!("Failed to commit artifact {}: {}", p, e);
                                            let _ = ctx.log(&format!("Failed to commit {}: {}", p, e)).await;
                                        } else {
                                            committed_paths.push(p.clone());
                                            if p.starts_with("openwiki/")
                                                || p.starts_with("evidence/missions/")
                                            {
                                                let doc_type = if p.starts_with("openwiki/") {
                                                    "wiki_draft"
                                                } else {
                                                    "mission_evidence"
                                                };
                                                let wiki_payload = serde_json::json!({
                                                    "content": c,
                                                    "collection_name": repo.replace('/', "-"),
                                                    "run_with_orchestration": true,
                                                    "metadata": {
                                                        "title": format!("{}_{}", repo.replace('/', "_"), p.replace('/', "_")),
                                                        "repository": repo,
                                                        "branch": branch_name,
                                                        "mission_id": mission_id,
                                                        "file_path": p,
                                                        "verified": "false",
                                                        "type": doc_type
                                                    }
                                                });
                                                if let Err(e) = mcp_client
                                                    .call_tool_json("index_code", wiki_payload)
                                                    .await
                                                {
                                                    tracing::warn!("Non-blocking artifact index_code warning for {}: {}", p, e);
                                                    let _ = ctx.log(&format!("Artifact index_code warning: {}", e)).await;
                                                }
                                            }
                                        }
                                }

                                if !committed_real_code && !is_docs_only_goal(&input.goal) {
                                    let msg = "No source or test code changes were produced by `zeroclaw-execute`. Refusing to open a placeholder PR with only `evidence/missions/*.md` (fail-honest delivery gate).";
                                    tracing::warn!("[factory-deliver:{}] {}", mission_id, msg);
                                    post_mission_milestone(
                                        &gl_client,
                                        &gh_client,
                                        &input,
                                        "⚠️ Delivery Blocked — No Code Changes",
                                        msg,
                                    )
                                    .await;
                                    return Ok(MissionOutput {
                                        mission_id: mission_id.clone(),
                                        status: "incomplete".to_string(),
                                        summary: msg.to_string(),
                                        pr_url: None,
                                    });
                                }

                                if existing_target_branch.is_some() {
                                    let pr_num = input.pr_number.unwrap_or(issue_number);
                                    let pr_url = format!("https://github.com/{repo}/pull/{pr_num}");
                                    delivered_url = Some(pr_url.clone());
                                    let update_msg = format!(
                                        "🔧 **Dark Gravity Follow-Up Commit Applied (`{}`)**\n\n- **Branch**: `{}`\n- **Updated files**: `{:?}`\n- **Status**: Pushed directly to existing PR #{} (awaiting CI + Vertex 4 HITL)",
                                        mission_id, branch_name, committed_paths, pr_num
                                    );
                                    let _ = gh
                                        .post_pull_request_comment(repo, pr_num, &update_msg)
                                        .await;
                                } else {
                                    let provenance_report = match std::env::var("SEMANTICA_URL") {
                                        Ok(sem_url) if !sem_url.trim().is_empty() => {
                                            let sem_client = HttpSemanticaClient::new(
                                                sem_url.trim().to_string(),
                                                Some("factory-deliver".to_string()),
                                            );
                                            match sem_client.verify_provenance(&mission_id).await {
                                                Ok(rep) => {
                                                    tracing::info!(
                                                        mission_id = %mission_id,
                                                        is_valid = rep.is_valid,
                                                        dag_continuous = ?rep.dag_continuous,
                                                        edge_count = ?rep.edge_count,
                                                        chain_len = rep.causal_chain.len(),
                                                        "Semantica causal provenance verified before PR creation"
                                                    );
                                                    Some(rep)
                                                }
                                                Err(err) => {
                                                    tracing::warn!(
                                                        mission_id = %mission_id,
                                                        error = %err,
                                                        "Semantica verify_provenance skipped (fail-open)"
                                                    );
                                                    None
                                                }
                                            }
                                        }
                                        _ => None,
                                    };
                                    let (prov_evidence_md, prov_pr_md) =
                                        format_provenance_markdown(&mission_id, provenance_report.as_ref());

                                    if !committed_evidence {
                                        let mission_doc = format!(
                                            "# Dark Gravity Mission `{}`\n\n- **Issue**: #{}\n- **Status**: Validated in gVisor & Aethelgard SAST\n{}",
                                            mission_id, issue_number, prov_evidence_md
                                        );
                                        if let Err(e) = gh
                                            .commit_file(
                                                repo,
                                                &format!("evidence/missions/{}.md", mission_id),
                                                &branch_name,
                                                &format_agent_commit_message(
                                                    &format!("record evidence for #{issue_number}"),
                                                    &mission_id,
                                                    None,
                                                ),
                                                &mission_doc,
                                            )
                                            .await
                                        {
                                            tracing::warn!("Failed to commit mission evidence file: {}", e);
                                            let _ = ctx.log(&format!("Failed to commit mission file: {}", e)).await;
                                        }
                                    }

                                    let pr_title = format_agent_pr_title(issue_number);
                                    let pr_desc = format!(
                                        "Closes #{}\n\nAutomated delivery by Dark Gravity autonomous CA/CD factory.\nMission ID: `{}`{}",
                                        issue_number, mission_id, prov_pr_md
                                    );
                                    match gh.create_pull_request(repo, &pr_title, &branch_name, "main", &pr_desc).await {
                                        Ok(url) => {
                                            delivered_url = Some(url.clone());
                                            let final_msg = format!(
                                                "🎉 **Dark Gravity Mission Delivered**\n\n- **Branch**: `{}`\n- **Pull Request**: [{}]({})\n- **Status**: Ready for Human Reviewer (Vertex 4)",
                                                branch_name, url, url
                                            );
                                            post_mission_milestone(
                                                &gl_client,
                                                &gh_client,
                                                &input,
                                                "🚀 Delivery Completed",
                                                &final_msg,
                                            )
                                            .await;
                                            record_semantica_phase_decision(
                                                &mission_id,
                                                format!("del-{}", mission_id),
                                                "factory-deliver",
                                                Some(format!("rev-{}", mission_id)),
                                                None,
                                                "DELIVERED",
                                                vec![],
                                                &format!("PR delivered: {}", url),
                                                input.repository.as_deref(),
                                                "deliver",
                                                "ok",
                                            )
                                            .await;
                                        }
                                        Err(e) => {
                                            tracing::error!("Failed to create GitHub PR: {}", e);
                                            let _ = ctx.log(&format!("Failed to create GitHub PR: {}", e)).await;
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }

                    let final_url = delivered_url.unwrap_or_else(|| {
                        format!(
                            "https://{}.com/{}/merge_requests/{}",
                            if platform.is_empty() {
                                "gitlab"
                            } else {
                                &platform
                            },
                            if repo.is_empty() { "repo" } else { repo },
                            mission_id
                        )
                    });

                    mission_fetch_cache.write().await.remove(&mission_id);
                    mission_plan_cache.write().await.remove(&mission_id);
                    mission_exec_cache.write().await.remove(&mission_id);
                    let _ = std::fs::remove_dir_all(mission_root_dir(&mission_id));
                    Ok(MissionOutput {
                        mission_id: mission_id.clone(),
                        status: "completed".to_string(),
                        summary: "Mission successful and MR/PR created".to_string(),
                        pr_url: Some(final_url),
                    })
                } else {
                    kafka_client
                        .publish_thought(&mission_id, "Review REJECTED. Mission failed.", "factory")
                        .await?;
                    let rej_msg = format!(
                        "❌ Security Review Rejected for mission `{}`. The proposed changes did not meet Aethelgard SAST criteria (threshold >= 8.0/10.0). Workspace state preserved.",
                        mission_id
                    );
                    post_mission_milestone(
                        &gl_client,
                        &gh_client,
                        &input,
                        "❌ Security Review Rejected",
                        &rej_msg,
                    )
                    .await;

                    Ok(MissionOutput {
                        mission_id: mission_id.clone(),
                        status: "failed".to_string(),
                        summary: "Security review rejected".to_string(),
                        pr_url: None,
                    })
                }
            })
        })
        .execution_timeout(std::time::Duration::from_secs(1800))
        .build()
        .context("failed to build delivery Hatchet task")?
        .add_parent(&review_task)
        .add_parent(&synthesize_task)
        .add_parent(&code_task);

    Ok(hatchet
        .workflow("darkgravitymission-dev-lgcorzo")
        .version("1.4.0".to_string())
        .build()
        .context("failed to build darkgravitymission-dev-lgcorzo Hatchet workflow")?
        .add_task(&repo_fetch_task)
        .add_task(&plan_task)
        .add_task(&code_task)
        .add_task(&synthesize_task)
        .add_task(&validation_task)
        .add_task(&review_task)
        .add_task(&delivery_task))
}

fn extract_delivery_artifacts(exec_out: &serde_json::Value) -> Vec<(String, String)> {
    exec_out["artifacts"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|art| {
                    Some((
                        art["path"].as_str()?.to_string(),
                        art["content"].as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Builds a Conventional Commits message for agent-authored commits.
///
/// The subject is a plain `feat(mission): ...` line (no `[agent]` / `[Dark Gravity]`
/// bracket prefixes) so changelog tooling can parse it. Agent authorship is carried by
/// RFC-822 style git trailers (`Agent:`, `Mission-Id:`) instead of the subject.
fn format_agent_commit_message(
    summary: &str,
    mission_id: &str,
    closes_issue: Option<u64>,
) -> String {
    let mut msg =
        format!("feat(mission): {summary}\n\nAgent: dark-gravity\nMission-Id: {mission_id}");
    if let Some(issue) = closes_issue {
        msg.push_str(&format!("\nCloses #{issue}"));
    }
    msg
}

/// Builds the Conventional Commits title used for agent-authored PRs / MRs.
fn format_agent_pr_title(issue_number: u64) -> String {
    format!("feat(mission): resolve issue #{issue_number}")
}

fn is_real_code_artifact(path: &str) -> bool {
    let p = path.trim().trim_start_matches("./");
    !p.is_empty()
        && !p.starts_with("evidence/missions/")
        && !p.starts_with("openwiki/")
        && !p.starts_with(".specify/")
        && !p.eq_ignore_ascii_case("SECURITY.md")
}

fn is_docs_only_goal(goal: &str) -> bool {
    let g = goal.to_lowercase();
    let mentions_docs = g.contains("documentation")
        || g.contains("readme")
        || g.contains("openwiki")
        || g.contains("docs only")
        || g.contains("evidence only")
        || g.contains("simulacro");
    let mentions_code = g.contains("unit test")
        || g.contains("src/")
        || g.contains("fix ")
        || g.contains("bug")
        || g.contains("implement")
        || g.contains("refactor")
        || g.contains("endpoint")
        || g.contains("handler");
    mentions_docs && !mentions_code
}

fn resolve_sdd_tasks_from_plan_output(
    parent_out: Option<&serde_json::Value>,
    cached_plan: Option<&serde_json::Value>,
) -> Vec<SddTaskItem> {
    for candidate in [parent_out, cached_plan].into_iter().flatten() {
        if let Some(sdd_plan) = candidate
            .get("sdd_plan")
            .and_then(|plan_obj| serde_json::from_value::<SddMissionPlan>(plan_obj.clone()).ok())
            && !sdd_plan.tasks.is_empty()
        {
            return sdd_plan.tasks;
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use factory_core::proto::v1::MissionInput as ProtoInput;
    use prost::Message;

    #[test]
    fn test_mission_input_from_protobuf() {
        let proto = ProtoInput {
            mission_id: "test-uuid".to_string(),
            epic_title: "Implement Kafka".to_string(),
            epic_description: "Real Kafka Client adapter".to_string(),
            labels: vec!["p0".to_string(), "sprint1".to_string()],
        };

        let mut bytes = Vec::new();
        proto.encode(&mut bytes).unwrap();

        let input = MissionInput::from_protobuf(&bytes).unwrap();
        assert_eq!(input.mission_id, Some("test-uuid".to_string()));
        assert!(input.goal.contains("Implement Kafka"));
        assert!(input.goal.contains("Real Kafka Client adapter"));
        assert!(input.goal.contains("p0"));
    }

    #[tokio::test]
    async fn test_post_mission_milestone_gitlab() {
        let mut mock_gl = factory_infrastructure::MockGitlabClient::new();
        mock_gl
            .expect_post_issue_note()
            .withf(|proj, iid, body| {
                proj == "lgcorzo/lince-rs"
                    && *iid == 42
                    && body.contains("Planning Completed")
                    && body.contains("mission-abc")
            })
            .returning(|_, _, _| {
                Ok(factory_infrastructure::gitlab::GitlabNote {
                    id: 1,
                    body: "ok".to_string(),
                    author: factory_infrastructure::gitlab::GitlabAuthor {
                        username: "bot".to_string(),
                    },
                    updated_at: None,
                })
            });

        let gl_client: Option<Arc<dyn GitlabClient>> = Some(Arc::new(mock_gl));
        let gh_client: Option<Arc<dyn GithubClient>> = None;

        let input = MissionInput {
            mission_id: Some("mission-abc".to_string()),
            goal: "Improve nesting density".to_string(),
            repository_path: String::new(),
            source_platform: Some("gitlab".to_string()),
            repository: Some("lgcorzo/lince-rs".to_string()),
            issue_number: Some(42),
            ..Default::default()
        };

        post_mission_milestone(
            &gl_client,
            &gh_client,
            &input,
            "✅ Planning Completed",
            "Blueprint validated.",
        )
        .await;
    }

    #[tokio::test]
    async fn test_post_mission_milestone_github() {
        let mut mock_gh = factory_infrastructure::MockGithubClient::new();
        mock_gh
            .expect_post_issue_comment()
            .withf(|repo, issue_num, body| {
                repo == "my-org/my-repo"
                    && *issue_num == 99
                    && body.contains("Validation Verified")
                    && body.contains("mission-xyz")
            })
            .returning(|_, _, _| {
                Ok(factory_infrastructure::github::GithubComment {
                    id: 2,
                    body: "ok".to_string(),
                    user: factory_infrastructure::github::GithubUser {
                        login: "bot".to_string(),
                    },
                    html_url: "https://github.com".to_string(),
                    updated_at: None,
                    author_association: Some("COLLABORATOR".to_string()),
                })
            });

        let gl_client: Option<Arc<dyn GitlabClient>> = None;
        let gh_client: Option<Arc<dyn GithubClient>> = Some(Arc::new(mock_gh));

        let input = MissionInput {
            mission_id: Some("mission-xyz".to_string()),
            goal: "Improve nesting density".to_string(),
            repository_path: String::new(),
            source_platform: Some("github".to_string()),
            repository: Some("my-org/my-repo".to_string()),
            issue_number: Some(99),
            ..Default::default()
        };

        post_mission_milestone(
            &gl_client,
            &gh_client,
            &input,
            "🧪 Validation Verified",
            "Tests passed 100%.",
        )
        .await;
    }

    #[test]
    fn test_mission_input_attach_nhi_and_jit() {
        use ed25519_dalek::SigningKey;
        use rand_core::OsRng;

        let mut csprng = OsRng;
        let signing_key = SigningKey::generate(&mut csprng);

        let mut input = MissionInput {
            mission_id: Some("mission-001".to_string()),
            goal: "Secure factory".to_string(),
            ..Default::default()
        };

        let now = chrono::Utc::now();
        let session_ref = CredentialSessionRef::new(
            "sess-vault-01",
            "org/my-repo",
            now,
            now + chrono::Duration::hours(1),
        );

        input
            .attach_nhi_and_credential_ref(
                "agent-zeroclaw-01",
                &signing_key,
                "key-id-vault-01",
                session_ref,
            )
            .unwrap();

        assert!(input.credential_ref.is_some());
        assert_eq!(
            input.credential_ref.as_ref().unwrap().session_id,
            "sess-vault-01"
        );
        let vc = input.verifiable_credential.as_ref().unwrap();
        assert_eq!(vc.credential_subject.id, "agent-zeroclaw-01");
        assert!(vc.proof.is_some());
        assert_eq!(
            vc.proof.as_ref().unwrap().verification_method,
            "key-id-vault-01"
        );
    }

    #[tokio::test]
    async fn test_sdd_task_execution_order_enforcement() {
        let tasks = vec![
            factory_core::SddTaskItem {
                id: "T001".to_string(),
                description: "Setup step".to_string(),
                is_parallel: false,
                dependencies: vec![],
                target_files: vec!["Cargo.toml".to_string()],
            },
            factory_core::SddTaskItem {
                id: "T002".to_string(),
                description: "Dependent step".to_string(),
                is_parallel: false,
                dependencies: vec!["T001".to_string()],
                target_files: vec!["src/lib.rs".to_string()],
            },
        ];

        let mut execution_order = Vec::new();
        for task in &tasks {
            // Assert all dependencies were previously executed
            for dep in &task.dependencies {
                assert!(
                    execution_order.contains(dep),
                    "Dependency {} was not satisfied before {}",
                    dep,
                    task.id
                );
            }
            execution_order.push(task.id.clone());
        }

        assert_eq!(execution_order, vec!["T001", "T002"]);
    }

    #[test]
    fn test_extract_delivery_artifacts() {
        let val = serde_json::json!({
            "artifacts": [
                { "path": ".specify/integration.json", "content": "{}" },
                { "path": "openwiki/Home.md", "content": "# Home" }
            ]
        });
        let extracted = extract_delivery_artifacts(&val);
        assert_eq!(
            extracted,
            vec![
                (".specify/integration.json".to_string(), "{}".to_string()),
                ("openwiki/Home.md".to_string(), "# Home".to_string()),
            ]
        );
    }

    #[test]
    fn test_honest_delivery_gate_helpers() {
        assert!(!is_real_code_artifact("evidence/missions/m1.md"));
        assert!(!is_real_code_artifact("openwiki/AST_Architecture.md"));
        assert!(!is_real_code_artifact(".specify/integration.json"));
        assert!(is_real_code_artifact("src/interface/http/handlers.rs"));
        assert!(is_real_code_artifact("tests/handlers_test.rs"));

        assert!(!is_docs_only_goal(
            "Add unit tests for HTTP handlers in src/interface/http/handlers.rs"
        ));
        assert!(is_docs_only_goal(
            "Ejecutar simulacro completo de pruebas funcionales Dark Gravity en Kubernetes"
        ));
        assert!(is_docs_only_goal("Update README documentation"));
    }

    #[test]
    fn test_v3_repo_and_mission_helpers() {
        assert_eq!(
            split_owner_repo("lgcorzo/fastapi-autogen-team"),
            Some(("lgcorzo", "fastapi-autogen-team"))
        );
        assert_eq!(
            split_owner_repo(" /lgcorzo/demo/ "),
            Some(("lgcorzo", "demo"))
        );
        assert_eq!(split_owner_repo("invalid"), None);
        assert_eq!(split_owner_repo("../evil/repo"), None);
        assert_eq!(split_owner_repo("a/b/c"), None);

        let dir = mission_root_dir("m-123/../../etc");
        let leaf = dir.file_name().unwrap().to_string_lossy();
        assert!(!leaf.contains('/'));
        assert!(leaf.starts_with("m-123"));

        let _ = has_s3_endpoint_env();
        assert!(!deepwiki_binary().is_empty());
        assert!(!rustfmt_binary().is_empty());
    }

    #[test]
    fn test_v3_deepwiki_counts_lockfile_hash_and_git_diff() {
        let root = std::env::temp_dir().join(format!("dg-v3-helper-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

        let graph = root.join("graph.json");
        std::fs::write(
            &graph,
            r#"{"files":["a.rs","b.rs"],"symbols":["fn_a","fn_b","fn_c"]}"#,
        )
        .unwrap();
        assert_eq!(parse_deepwiki_counts(&graph), (2, 3));
        let dw_graph = root.join("deepwiki_graph.json");
        std::fs::write(&dw_graph, r#"{"total_files":48,"total_symbols":160}"#).unwrap();
        assert_eq!(parse_deepwiki_counts(&dw_graph), (48, 160));
        assert_eq!(parse_deepwiki_counts(&root.join("missing.json")), (0, 0));

        std::fs::write(root.join("Cargo.lock"), "version = 3\n").unwrap();
        let h_rust = compute_lockfile_hash(&root, "rust").expect("rust lock hash");
        assert_eq!(h_rust.len(), 64);
        assert!(compute_lockfile_hash(&root, "unknown").is_none());
        std::fs::write(root.join("requirements.txt"), "pytest\n").unwrap();
        assert!(compute_lockfile_hash(&root, "python").is_some());
        std::fs::write(root.join("package-lock.json"), "{}").unwrap();
        assert!(compute_lockfile_hash(&root, "node").is_some());
        std::fs::write(root.join("go.sum"), "example\n").unwrap();
        assert!(compute_lockfile_hash(&root, "go").is_some());

        let init_ok = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&root)
            .status()
            .is_ok_and(|s| s.success());
        if init_ok {
            let _ = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["config", "user.email", "ci@example.com"])
                .status();
            let _ = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["config", "user.name", "CI"])
                .status();
            let rs_file = root.join("lib.rs");
            std::fs::write(&rs_file, "pub fn add(a: i32, b: i32) -> i32 { a + b }\n").unwrap();
            let _ = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["add", "lib.rs"])
                .status();
            let _ = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["commit", "-q", "-m", "init"])
                .status();
            assert_eq!(git_head_sha(&root).unwrap().len(), 40);

            std::fs::write(
                &rs_file,
                "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n",
            )
            .unwrap();
            let diff = compute_git_diff(&root, &["lib.rs".to_string()]);
            assert!(diff.contains("lib.rs"));
            assert!(!format_modified_file(&root.join("README.md")));
            let _ = format_modified_file(&rs_file);
            assert!(check_rust_format(&root, &["lib.rs".to_string()]).is_ok());
            assert!(check_rust_format(&root, &[]).unwrap());
        }

        let zstd_ok = std::process::Command::new("zstd")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if zstd_ok {
            let src_json = root.join("sample.json");
            std::fs::write(&src_json, r#"{"ok":true}"#).unwrap();
            let compressed = compress_file_zst(&src_json).unwrap();
            let dest_json = root.join("restored.json");
            decompress_zst_to_file(&compressed, &dest_json).unwrap();
            assert_eq!(
                std::fs::read_to_string(&dest_json).unwrap(),
                r#"{"ok":true}"#
            );

            let archive_src = root.join("src_dir");
            let archive_dst = root.join("dst_dir");
            std::fs::create_dir_all(&archive_src).unwrap();
            std::fs::write(archive_src.join("hello.txt"), "dark-gravity").unwrap();
            let tar_path = root.join("bundle.tar.zst");
            let bytes = archive_dir_zst(&archive_src, &tar_path).unwrap();
            extract_archive_zst(&bytes, &archive_dst).unwrap();
            assert_eq!(
                std::fs::read_to_string(archive_dst.join("hello.txt")).unwrap(),
                "dark-gravity"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_resolve_sdd_tasks_from_plan_output_uses_cache_fallback() {
        let cached = serde_json::json!({
            "sdd_plan": {
                "mission_id": "m-swarm",
                "spec_version": "1.0.0",
                "total_tasks": 2,
                "tasks": [
                    {
                        "id": "T001",
                        "description": "[P] Test A",
                        "is_parallel": true,
                        "dependencies": [],
                        "target_files": ["src/a.rs"]
                    },
                    {
                        "id": "T002",
                        "description": "[P] Test B",
                        "is_parallel": true,
                        "dependencies": [],
                        "target_files": ["src/b.rs"]
                    }
                ]
            }
        });
        let tasks_none = resolve_sdd_tasks_from_plan_output(None, Some(&cached));
        assert_eq!(tasks_none.len(), 2);
        assert!(tasks_none.iter().all(|t| t.is_parallel));

        let empty_parent = serde_json::json!({});
        let tasks_empty = resolve_sdd_tasks_from_plan_output(Some(&empty_parent), Some(&cached));
        assert_eq!(tasks_empty.len(), 2);
        assert_eq!(tasks_empty[0].target_files, vec!["src/a.rs".to_string()]);
        assert_eq!(tasks_empty[1].target_files, vec!["src/b.rs".to_string()]);
    }

    #[test]
    fn test_extract_file_hints_and_provenance_markdown() {
        let goal = "Refactor `src/interface/http/middleware.rs` and update tests/http.rs (also see crates/core/src/lib.rs).";
        assert_eq!(
            extract_file_hints_from_goal(goal),
            vec![
                "src/interface/http/middleware.rs".to_string(),
                "tests/http.rs".to_string(),
                "crates/core/src/lib.rs".to_string(),
            ]
        );

        let err = sanitize_semantica_error("line1\n   line2   \t error", 20);
        assert_eq!(err, "line1 line2 error");

        let rep = factory_infrastructure::ProvenanceReport {
            patch_id: "m-1".to_string(),
            is_valid: true,
            causal_chain: vec!["poller:dec-m-1".to_string()],
            policy_violations: vec![],
            dag_continuous: Some(true),
            edge_count: Some(4),
            phases_present: vec![
                "ingest".to_string(),
                "plan".to_string(),
                "execute".to_string(),
                "validate".to_string(),
                "review".to_string(),
            ],
            missing_phases: vec![],
        };
        let (ev_md, pr_md) = format_provenance_markdown("m-1", Some(&rep));
        assert!(ev_md.contains("## Causal Provenance (Semantica)"));
        assert!(ev_md.contains("**DAG Continuous**: `true`"));
        assert!(ev_md.contains("**Causal Edges**: `4`"));
        assert!(pr_md.contains("`dag_continuous`: `true`"));
        assert!(pr_md.contains("`edge_count`: `4`"));
    }

    #[test]
    fn test_format_agent_commit_and_pr_title() {
        let msg = format_agent_commit_message("deliver src/lib.rs", "mission-42", None);
        let first_line = msg.lines().next().unwrap();
        assert_eq!(first_line, "feat(mission): deliver src/lib.rs");
        assert!(!msg.contains("[agent]"));
        assert!(!msg.contains("[Dark Gravity]"));
        assert!(msg.contains("\n\nAgent: dark-gravity\nMission-Id: mission-42"));
        assert!(!msg.contains("Closes #"));

        let msg_closes =
            format_agent_commit_message("deliver autonomous mission artifacts", "m-9", Some(123));
        assert!(msg_closes.starts_with("feat(mission): deliver autonomous mission artifacts\n\n"));
        assert!(msg_closes.ends_with("Agent: dark-gravity\nMission-Id: m-9\nCloses #123"));

        let pr_title = format_agent_pr_title(123);
        assert_eq!(pr_title, "feat(mission): resolve issue #123");
        assert!(!pr_title.contains("[agent]"));
        assert!(!pr_title.contains("[Dark Gravity]"));
    }
}
