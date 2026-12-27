use crate::workflows::comment_control::{CommentControlInput, CommentControlService};
use crate::workflows::pipeline_remediation::PipelineRemediationService;
use ed25519_dalek::SigningKey;
use factory_core::security::nhi::{AgentSubject, VerifiableCredential};
use factory_core::{PRCommentEvent, PolledIssueEvent};
use factory_infrastructure::git_poller::GitPlatformPoller;
use factory_infrastructure::kafka::KafkaClient;
use factory_infrastructure::semantica::SemanticaClient;
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

type BreakerStateMap = Arc<RwLock<HashMap<String, (u32, Option<chrono::DateTime<chrono::Utc>>)>>>;

const PROVIDER_POLL_TIMEOUT_SECS: u64 = 30;
const BREAKER_FAILURE_THRESHOLD: u32 = 3;
const BREAKER_COOLDOWN_SECS: i64 = 300;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PollerCycleStats {
    pub issues_ingested: usize,
    pub directives_processed: usize,
    /// Number of pipeline failures routed to autonomous remediation missions.
    pub pipelines_remediated: usize,
    /// Number of pipeline failures escalated to human review.
    pub pipelines_escalated: usize,
    pub errors: Vec<String>,
}

pub struct PollerDaemonService {
    poller: Arc<GitPlatformPoller>,
    kafka_client: Arc<dyn KafkaClient>,
    semantica_client: Option<Arc<dyn SemanticaClient>>,
    comment_service: Arc<CommentControlService>,
    /// Optional pipeline remediation service for autonomous CI/CD error fixing.
    remediation_service: Option<Arc<PipelineRemediationService>>,
    signing_key: SigningKey,
    key_id: String,
    /// Per-target consecutive error circuit breaker: key -> (error_count, backoff_until)
    breaker_state: BreakerStateMap,
}

impl PollerDaemonService {
    pub fn new(
        poller: Arc<GitPlatformPoller>,
        kafka_client: Arc<dyn KafkaClient>,
        semantica_client: Option<Arc<dyn SemanticaClient>>,
        comment_service: Arc<CommentControlService>,
    ) -> Self {
        let mut csprng = OsRng;
        let signing_key = SigningKey::generate(&mut csprng);

        Self {
            poller,
            kafka_client,
            semantica_client,
            comment_service,
            remediation_service: None,
            signing_key,
            key_id: "did:key:dark-gravity-poller-nhi#1".to_string(),
            breaker_state: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    async fn is_circuit_open(&self, key: &str) -> bool {
        let now = chrono::Utc::now();
        let mut state = self.breaker_state.write().await;
        if let Some((count, Some(until))) = state.get(key).copied() {
            if now < until {
                return true;
            }
            tracing::info!(
                target = %key,
                previous_errors = count,
                "Poller circuit breaker half-open; retrying provider target"
            );
            state.insert(key.to_string(), (count, None));
        }
        false
    }

    async fn record_target_success(&self, key: &str) {
        let mut state = self.breaker_state.write().await;
        state.remove(key);
    }

    async fn record_target_failure(&self, key: &str, err: &str) {
        let mut state = self.breaker_state.write().await;
        let entry = state.entry(key.to_string()).or_insert((0, None));
        entry.0 += 1;
        if entry.0 >= BREAKER_FAILURE_THRESHOLD {
            let until = chrono::Utc::now() + chrono::Duration::seconds(BREAKER_COOLDOWN_SECS);
            entry.1 = Some(until);
            tracing::warn!(
                target = %key,
                consecutive_errors = entry.0,
                backoff_secs = BREAKER_COOLDOWN_SECS,
                error = %err,
                "Poller circuit breaker opened; backing off failing provider target"
            );
        }
    }

    /// Attach a pipeline remediation service to enable autonomous CI/CD error fixing.
    pub fn with_remediation_service(mut self, service: Arc<PipelineRemediationService>) -> Self {
        self.remediation_service = Some(service);
        self
    }

    pub fn with_signing_key(mut self, signing_key: SigningKey, key_id: String) -> Self {
        self.signing_key = signing_key;
        self.key_id = key_id;
        self
    }

    /// Executes a single polling cycle across configured repositories with per-target
    /// timeouts and consecutive-error circuit breaking so one failing provider cannot
    /// block or stall the others.
    pub async fn poll_once(
        &self,
        github_repos: &[String],
        gitlab_projects: &[String],
    ) -> PollerCycleStats {
        let mut stats = PollerCycleStats::default();
        let target_timeout = Duration::from_secs(PROVIDER_POLL_TIMEOUT_SECS);

        // 1. GitHub Issues / PR Comments / Pipeline Runs (isolated per repo)
        for repo in github_repos {
            let key = format!("github:{repo}");
            if self.is_circuit_open(&key).await {
                continue;
            }
            let mut repo_had_err = false;

            match tokio::time::timeout(target_timeout, self.poller.poll_github_issues(repo)).await {
                Ok(Ok(issues)) => {
                    for issue in issues {
                        if let Err(e) = self.ingest_issue(&issue).await {
                            stats
                                .errors
                                .push(format!("GitHub issue ingest error for {}: {}", repo, e));
                        } else {
                            stats.issues_ingested += 1;
                        }
                    }
                }
                Ok(Err(e)) => {
                    repo_had_err = true;
                    let msg = format!("GitHub issue poll error for {}: {}", repo, e);
                    self.record_target_failure(&key, &msg).await;
                    stats.errors.push(msg);
                }
                Err(_) => {
                    repo_had_err = true;
                    let msg = format!(
                        "GitHub issue poll timed out after {}s for {}",
                        PROVIDER_POLL_TIMEOUT_SECS, repo
                    );
                    self.record_target_failure(&key, &msg).await;
                    stats.errors.push(msg);
                }
            }

            // GitHub PR Comments
            match tokio::time::timeout(target_timeout, self.poller.poll_github_pr_comments(repo))
                .await
            {
                Ok(Ok(comments)) => {
                    for comment in comments {
                        if let Err(e) = self.process_comment_directive(&comment).await {
                            stats
                                .errors
                                .push(format!("GitHub comment error for {}: {}", repo, e));
                        } else {
                            stats.directives_processed += 1;
                        }
                    }
                }
                Ok(Err(e)) => {
                    repo_had_err = true;
                    let msg = format!("GitHub comment poll error for {}: {}", repo, e);
                    self.record_target_failure(&key, &msg).await;
                    stats.errors.push(msg);
                }
                Err(_) => {
                    repo_had_err = true;
                    let msg = format!(
                        "GitHub comment poll timed out after {}s for {}",
                        PROVIDER_POLL_TIMEOUT_SECS, repo
                    );
                    self.record_target_failure(&key, &msg).await;
                    stats.errors.push(msg);
                }
            }

            // GitHub Pipeline Runs
            if let Some(remediation) = &self.remediation_service {
                match tokio::time::timeout(
                    target_timeout,
                    self.poller.poll_github_pipeline_runs(repo),
                )
                .await
                {
                    Ok(Ok(pipeline_events)) => {
                        for event in pipeline_events {
                            tracing::info!(
                                repo,
                                run_id = event.run_id,
                                pr_number = ?event.pr_number,
                                head_branch = ?event.head_branch,
                                "Processing GitHub pipeline failure with PR context"
                            );
                            match remediation.handle_pipeline_failure(&event).await {
                                Ok(factory_core::RemediationStatus::Pending) => {
                                    stats.pipelines_remediated += 1;
                                }
                                Ok(factory_core::RemediationStatus::Escalated) => {
                                    stats.pipelines_escalated += 1;
                                }
                                Ok(factory_core::RemediationStatus::Skipped) => {
                                    tracing::debug!(
                                        repo,
                                        run_id = event.run_id,
                                        "Pipeline failure skipped (non-PR or missing context)"
                                    );
                                }
                                Ok(_) => {}
                                Err(e) => stats.errors.push(format!(
                                    "GitHub pipeline remediation error for {}: {}",
                                    repo, e
                                )),
                            }
                        }
                    }
                    Ok(Err(e)) => {
                        repo_had_err = true;
                        let msg = format!("GitHub pipeline poll error for {}: {}", repo, e);
                        self.record_target_failure(&key, &msg).await;
                        stats.errors.push(msg);
                    }
                    Err(_) => {
                        repo_had_err = true;
                        let msg = format!(
                            "GitHub pipeline poll timed out after {}s for {}",
                            PROVIDER_POLL_TIMEOUT_SECS, repo
                        );
                        self.record_target_failure(&key, &msg).await;
                        stats.errors.push(msg);
                    }
                }
            }

            if !repo_had_err {
                self.record_target_success(&key).await;
            }
        }

        // 2. GitLab Issues / MR Notes / Pipeline Runs (isolated per project)
        for project in gitlab_projects {
            let key = format!("gitlab:{project}");
            if self.is_circuit_open(&key).await {
                continue;
            }
            let mut proj_had_err = false;

            match tokio::time::timeout(target_timeout, self.poller.poll_gitlab_issues(project))
                .await
            {
                Ok(Ok(issues)) => {
                    for issue in issues {
                        if let Err(e) = self.ingest_issue(&issue).await {
                            stats
                                .errors
                                .push(format!("GitLab issue ingest error for {}: {}", project, e));
                        } else {
                            stats.issues_ingested += 1;
                        }
                    }
                }
                Ok(Err(e)) => {
                    proj_had_err = true;
                    let msg = format!("GitLab issue poll error for {}: {}", project, e);
                    self.record_target_failure(&key, &msg).await;
                    stats.errors.push(msg);
                }
                Err(_) => {
                    proj_had_err = true;
                    let msg = format!(
                        "GitLab issue poll timed out after {}s for {}",
                        PROVIDER_POLL_TIMEOUT_SECS, project
                    );
                    self.record_target_failure(&key, &msg).await;
                    stats.errors.push(msg);
                }
            }

            if !proj_had_err {
                // GitLab MR Notes
                match tokio::time::timeout(
                    target_timeout,
                    self.poller.poll_gitlab_mr_notes(project),
                )
                .await
                {
                    Ok(Ok(notes)) => {
                        for note in notes {
                            if let Err(e) = self.process_comment_directive(&note).await {
                                stats
                                    .errors
                                    .push(format!("GitLab note error for {}: {}", project, e));
                            } else {
                                stats.directives_processed += 1;
                            }
                        }
                    }
                    Ok(Err(e)) => {
                        proj_had_err = true;
                        let msg = format!("GitLab note poll error for {}: {}", project, e);
                        self.record_target_failure(&key, &msg).await;
                        stats.errors.push(msg);
                    }
                    Err(_) => {
                        proj_had_err = true;
                        let msg = format!(
                            "GitLab note poll timed out after {}s for {}",
                            PROVIDER_POLL_TIMEOUT_SECS, project
                        );
                        self.record_target_failure(&key, &msg).await;
                        stats.errors.push(msg);
                    }
                }
            }

            // 3. GitLab Pipeline Runs
            if !proj_had_err && let Some(remediation) = &self.remediation_service {
                match tokio::time::timeout(
                    target_timeout,
                    self.poller.poll_gitlab_pipeline_runs(project),
                )
                .await
                {
                    Ok(Ok(pipeline_events)) => {
                        for event in pipeline_events {
                            tracing::info!(
                                project,
                                pipeline_id = event.run_id,
                                pr_number = ?event.pr_number,
                                head_branch = ?event.head_branch,
                                "Processing GitLab pipeline failure with MR context"
                            );
                            match remediation.handle_pipeline_failure(&event).await {
                                Ok(factory_core::RemediationStatus::Pending) => {
                                    stats.pipelines_remediated += 1;
                                }
                                Ok(factory_core::RemediationStatus::Escalated) => {
                                    stats.pipelines_escalated += 1;
                                }
                                Ok(factory_core::RemediationStatus::Skipped) => {
                                    tracing::debug!(
                                        project,
                                        pipeline_id = event.run_id,
                                        "Pipeline failure skipped (non-MR or missing context)"
                                    );
                                }
                                Ok(_) => {}
                                Err(e) => stats.errors.push(format!(
                                    "GitLab pipeline remediation error for {}: {}",
                                    project, e
                                )),
                            }
                        }
                    }
                    Ok(Err(e)) => {
                        proj_had_err = true;
                        let msg = format!("GitLab pipeline poll error for {}: {}", project, e);
                        self.record_target_failure(&key, &msg).await;
                        stats.errors.push(msg);
                    }
                    Err(_) => {
                        proj_had_err = true;
                        let msg = format!(
                            "GitLab pipeline poll timed out after {}s for {}",
                            PROVIDER_POLL_TIMEOUT_SECS, project
                        );
                        self.record_target_failure(&key, &msg).await;
                        stats.errors.push(msg);
                    }
                }
            }

            if !proj_had_err {
                self.record_target_success(&key).await;
            }
        }

        stats
    }

    async fn ingest_issue(&self, issue: &PolledIssueEvent) -> anyhow::Result<()> {
        // Create NHI Verifiable Credential signed with Ed25519
        let subject = AgentSubject {
            id: format!("nhi:issue:{}:{}", issue.source_platform, issue.issue_number),
            roles: vec!["mission_initiator".to_string()],
            allowed_namespaces: vec!["agents".to_string(), "production".to_string()],
            caller_skill: None,
        };

        let mut vc = VerifiableCredential::new(
            format!("vc:mission:{}:{}", issue.repository, issue.issue_number),
            "did:factory:dark-gravity-euskadi".to_string(),
            subject,
        );

        vc.sign(&self.signing_key, &self.key_id)
            .map_err(|e| anyhow::anyhow!("NHI Ed25519 signing failed: {}", e))?;

        let payload = serde_json::json!({
            "mission_id": format!("{}-{}", issue.repository.replace('/', "-"), issue.issue_number),
            "goal": format!("Title: {}\nDescription: {}", issue.title, issue.body),
            "repository_path": issue.repository,
            "source_platform": issue.source_platform,
            "repository": issue.repository,
            "issue_id": issue.issue_id,
            "issue_number": issue.issue_number,
            "title": issue.title,
            "body": issue.body,
            "labels": issue.labels,
            "resource_limits": issue.resource_limits,
            "verifiable_credential": vc,
        });

        let payload_bytes = serde_json::to_vec(&payload)?;
        let msg_key = format!("{}:{}", issue.repository, issue.issue_number);
        self.kafka_client
            .publish("mission-input", &msg_key, &payload_bytes)
            .await?;

        // Semantica-AGI Causal Provenance Record
        if let Some(semantica) = &self.semantica_client {
            let record = factory_infrastructure::DecisionRecord {
                decision_id: format!(
                    "dec-{}-{}",
                    issue.repository.replace('/', "-"),
                    issue.issue_number
                ),
                agent_id: "poller-daemon".to_string(),
                mission_id: format!(
                    "{}-{}",
                    issue.repository.replace('/', "-"),
                    issue.issue_number
                ),
                reasoning: format!(
                    "Mission ingested via native outbound polling from {} issue #{}",
                    issue.source_platform, issue.issue_number
                ),
                ast_node_ids: vec![],
                timestamp: chrono::Utc::now().to_rfc3339(),
                parent_id: None,
                lane_id: None,
                relation: Some("INGESTED".to_string()),
                repo: Some(issue.repository.clone()),
                phase: Some("ingest".to_string()),
                outcome: Some("ok".to_string()),
            };
            let _ = semantica.record_decision(&record).await;
        }

        Ok(())
    }

    async fn process_comment_directive(&self, comment: &PRCommentEvent) -> anyhow::Result<()> {
        let input = CommentControlInput {
            event: comment.clone(),
        };
        self.comment_service.handle_directive(&input).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use factory_infrastructure::aethalgard::MockAethalgardClient;
    use factory_infrastructure::cursor_store::InMemoryCursorStore;
    use factory_infrastructure::github::{
        GithubComment, GithubIssue, GithubPullRequest, GithubReaction, GithubUser, MockGithubClient,
    };
    use factory_infrastructure::kafka::SimpleMockKafkaClient;
    use factory_infrastructure::mcp_client::MockMcpClient;
    use factory_infrastructure::r2r::MockR2rClient;

    #[tokio::test]
    async fn test_poller_daemon_full_cycle() {
        let mut mock_gh = MockGithubClient::new();

        mock_gh
            .expect_add_comment_reaction()
            .returning(|_repo, _comment_id, reaction| {
                Ok(GithubReaction {
                    id: 1,
                    content: reaction.to_string(),
                    user: None,
                })
            });

        mock_gh
            .expect_list_issues_updated_since()
            .returning(|_repo, _lbl, _since| {
                Ok(vec![GithubIssue {
                    id: 777,
                    number: 88,
                    title: "Deploy Zero-Trust Service".to_string(),
                    body: Some("Description here [RESOURCE_LIMIT: RAM <= 30Mi]".to_string()),
                    html_url: "https://github.com/my-org/my-repo/issues/88".to_string(),
                    updated_at: Some(Utc::now()),
                }])
            });

        mock_gh
            .expect_list_active_pull_requests()
            .returning(|_repo| {
                Ok(vec![GithubPullRequest {
                    id: 111,
                    number: 22,
                    title: "feat: mission".to_string(),
                    body: Some("body".to_string()),
                    html_url: "https://github.com/my-org/my-repo/pull/22".to_string(),
                    state: "open".to_string(),
                    updated_at: Some(Utc::now()),
                    head: None,
                }])
            });

        mock_gh
            .expect_list_pull_request_comments()
            .returning(|_repo, _pr, _since| {
                Ok(vec![GithubComment {
                    id: 333,
                    body: "@dark-gravity /status".to_string(),
                    user: GithubUser {
                        login: "lead-architect".to_string(),
                    },
                    html_url: "https://github.com/my-org/my-repo/pull/22#issuecomment-333"
                        .to_string(),
                    updated_at: Some(Utc::now()),
                    author_association: Some("COLLABORATOR".to_string()),
                }])
            });

        mock_gh
            .expect_post_pull_request_comment()
            .returning(|_repo, _pr, body| {
                Ok(GithubComment {
                    id: 444,
                    body: body.to_string(),
                    user: GithubUser {
                        login: "dark-gravity-bot".to_string(),
                    },
                    html_url: "https://github.com/my-org/my-repo/pull/22#issuecomment-444"
                        .to_string(),
                    updated_at: Some(Utc::now()),
                    author_association: Some("COLLABORATOR".to_string()),
                })
            });

        let gh_arc = Arc::new(mock_gh);
        let cursor_store = Arc::new(InMemoryCursorStore::new());
        let poller = Arc::new(
            GitPlatformPoller::new(Some(gh_arc.clone()), None, cursor_store)
                .with_labels(vec!["autonomous-mission".to_string()]),
        );

        let kafka = Arc::new(SimpleMockKafkaClient::new("mock").unwrap());
        let mcp = Arc::new(MockMcpClient::new());
        let r2r = Arc::new(MockR2rClient::new());
        let aeth = Arc::new(MockAethalgardClient::new());

        let comment_service = Arc::new(CommentControlService::new(
            Some(gh_arc),
            None,
            mcp,
            r2r,
            aeth,
        ));

        let daemon = PollerDaemonService::new(poller, kafka, None, comment_service);

        let stats = daemon.poll_once(&["my-org/my-repo".to_string()], &[]).await;
        assert_eq!(stats.issues_ingested, 1);
        assert_eq!(stats.directives_processed, 1);
        assert!(stats.errors.is_empty());
    }

    #[tokio::test]
    async fn test_poller_gitlab_errors_do_not_block_github_and_open_circuit_breaker() {
        use factory_infrastructure::gitlab::MockGitlabClient;

        let mut mock_gh = MockGithubClient::new();
        mock_gh
            .expect_list_issues_updated_since()
            .returning(|_repo, _lbl, _since| {
                Ok(vec![GithubIssue {
                    id: 1,
                    number: 101,
                    title: "Healthy GitHub Issue".to_string(),
                    body: Some("Body".to_string()),
                    html_url: "https://github.com/my-org/my-repo/issues/101".to_string(),
                    updated_at: Some(Utc::now()),
                }])
            });
        mock_gh
            .expect_list_active_pull_requests()
            .returning(|_repo| Ok(vec![]));
        mock_gh
            .expect_list_pull_request_comments()
            .returning(|_repo, _num, _since| Ok(vec![]));

        let mut mock_gl = MockGitlabClient::new();
        mock_gl
            .expect_list_issues_updated_since()
            .times(3) // 3 cycles (fails on first label each cycle) -> trips circuit breaker after cycle 3
            .returning(|_proj, _lbl, _since| anyhow::bail!("502 Bad Gateway"));

        let gh_arc = Arc::new(mock_gh);
        let gl_arc = Arc::new(mock_gl);
        let cursor_store = Arc::new(InMemoryCursorStore::new());
        let poller = Arc::new(GitPlatformPoller::new(
            Some(gh_arc.clone()),
            Some(gl_arc),
            cursor_store,
        ));
        let daemon = PollerDaemonService::new(
            poller,
            Arc::new(SimpleMockKafkaClient::new("mock").unwrap()),
            None,
            Arc::new(CommentControlService::new(
                Some(gh_arc),
                None,
                Arc::new(MockMcpClient::new()),
                Arc::new(MockR2rClient::new()),
                Arc::new(MockAethalgardClient::new()),
            )),
        );

        let gh = vec!["my-org/my-repo".to_string()];
        let gl = vec!["lgcorzo-lab/flaky".to_string()];

        // Cycles 1..=3 hit GitLab errors (threshold=3 opens circuit breaker on cycle 3),
        // while GitHub continues unaffected on cycle 1 (and deduplicates on 2-4).
        let s1 = daemon.poll_once(&gh, &gl).await;
        assert_eq!(s1.issues_ingested, 1);
        assert_eq!(s1.errors.len(), 1);
        let s2 = daemon.poll_once(&gh, &gl).await;
        assert_eq!(s2.errors.len(), 1);
        let s3 = daemon.poll_once(&gh, &gl).await;
        assert_eq!(s3.errors.len(), 1);
        // Cycle 4 skips flaky GitLab target due to open circuit breaker!
        let s4 = daemon.poll_once(&gh, &gl).await;
        assert!(s4.errors.is_empty());
    }
}
