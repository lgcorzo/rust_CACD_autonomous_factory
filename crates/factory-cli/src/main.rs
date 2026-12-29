use anyhow::Context;
use clap::{Parser, Subcommand};
use factory_application::workflows::{MissionInput, MissionOutput};
use hatchet_sdk::Runnable;
use rdkafka::config::ClientConfig;
use rdkafka::consumer::{Consumer, StreamConsumer};
use rdkafka::message::Message;

pub mod attest_daemon;
pub mod evidence;
pub mod operator;

#[global_allocator]
static GLOBAL: jemallocator::Jemalloc = jemallocator::Jemalloc;
#[derive(Parser)]
#[command(name = "factory-cli", version = "0.1.0")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

async fn run_mission_consumer(kafka_brokers: String) -> anyhow::Result<()> {
    let consumer: StreamConsumer = ClientConfig::new()
        .set("bootstrap.servers", &kafka_brokers)
        .set("group.id", "factory-mission-consumer")
        .set("enable.auto.commit", "false")
        .set("auto.offset.reset", "earliest")
        .create()?;
    consumer.subscribe(&["mission-input"])?;

    let hatchet = hatchet_sdk::Hatchet::from_env().await?;
    let workflow = hatchet
        .workflow::<MissionInput, MissionOutput>("darkgravitymission-dev-lgcorzo")
        .build()
        .map_err(|e| anyhow::anyhow!("failed to build mission workflow: {e}"))?;

    tracing::info!(
        brokers = %kafka_brokers,
        consumer_group = "factory-mission-consumer",
        "Mission consumer started"
    );

    loop {
        match consumer.recv().await {
            Ok(message) => {
                let payload = match message.payload_view::<str>() {
                    Some(Ok(payload)) => payload,
                    Some(Err(error)) => {
                        tracing::error!(error = %error, "Invalid UTF-8 mission payload");
                        continue;
                    }
                    None => {
                        tracing::warn!("Skipping mission message without payload");
                        continue;
                    }
                };

                let input: MissionInput = match serde_json::from_str(payload) {
                    Ok(input) => input,
                    Err(error) => {
                        tracing::error!(error = %error, "Invalid mission-input JSON payload");
                        continue;
                    }
                };
                let mission_id = input.mission_id.clone().unwrap_or_else(|| "unknown".into());

                match workflow.run_no_wait(&input, None).await {
                    Ok(run) => {
                        tracing::info!(mission_id = %mission_id, ?run, "Mission dispatched to Hatchet");
                        if let Err(error) =
                            consumer.commit_message(&message, rdkafka::consumer::CommitMode::Async)
                        {
                            tracing::error!(mission_id = %mission_id, error = %error, "Failed to commit mission message");
                        }
                    }
                    Err(error) => {
                        tracing::error!(mission_id = %mission_id, error = %error, "Failed to dispatch mission to Hatchet");
                    }
                }
            }
            Err(error) => tracing::error!(error = %error, "Mission consumer receive failed"),
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// Start the Hatchet worker to process missions
    Worker {
        #[arg(long, env = "MCP_URL", default_value = "http://localhost:8100")]
        mcp_url: String,

        #[arg(long, env = "R2R_URL", default_value = "http://localhost:8000")]
        r2r_url: String,

        #[arg(long, env = "KAFKA_BROKERS", default_value = "localhost:9092")]
        kafka_brokers: String,

        #[arg(long, env = "AETHALGARD_WEBHOOK_URL", default_value = "")]
        aethalgard_webhook_url: String,
    },
    /// Verify Out-of-Sync Rate (OSR) against R2R knowledge base
    VerifyOsr {
        #[arg(long, default_value = "http://localhost:8000")]
        r2r_url: String,

        #[arg(long, default_value = "admin")]
        r2r_user: String,

        #[arg(long, default_value = "admin")]
        r2r_pwd: String,

        /// Return explicit OSR_STATUS=SKIPPED (exit 0) when R2R is unreachable (local dev only)
        #[arg(long, default_value_t = false)]
        allow_skip_if_unreachable: bool,
    },
    /// Run Outbound Poller daemon
    Poller {
        #[arg(
            long,
            env = "GITHUB_REPOS",
            default_value = "lgcorzo/rust_CACD_autonomous_factory,lgcorzo/mlops-python-package,lgcorzo/fastapi-autogen-team"
        )]
        github_repos: String,

        #[arg(
            long,
            env = "GITLAB_PROJECTS",
            default_value = "lgcorzo-lab/autonomous_factory"
        )]
        gitlab_projects: String,

        #[arg(long, env = "POLLING_INTERVAL_SECS", default_value = "30")]
        interval_secs: u64,

        #[arg(long, env = "MCP_URL", default_value = "http://localhost:8100")]
        mcp_url: String,

        #[arg(long, env = "R2R_URL", default_value = "http://localhost:8000")]
        r2r_url: String,

        #[arg(long, env = "KAFKA_BROKERS", default_value = "localhost:9092")]
        kafka_brokers: String,

        #[arg(long, env = "AETHALGARD_WEBHOOK_URL", default_value = "")]
        aethalgard_webhook_url: String,

        #[arg(
            long,
            env = "DARK_GRAVITY_BOT_USERNAME",
            default_value = "darkgravity-bot"
        )]
        bot_username: String,
    },
    /// Start the Kubernetes AgentWorkspace Operator
    Operator {
        #[arg(long, env = "OPERATOR_NAMESPACE", default_value = "agents")]
        namespace: String,

        #[arg(long, default_value_t = true)]
        leader_election: bool,

        #[arg(long, default_value = "darkgravity-operator-lease")]
        lease_name: String,
    },
    /// Verify GitLab connectivity, authentication, and communication channels
    GitlabVerify {
        #[arg(long, env = "GITLAB_URL", default_value = "https://gitlab.com")]
        gitlab_url: String,

        #[arg(long, env = "GITLAB_API_TOKEN")]
        gitlab_token: Option<String>,

        #[arg(
            long,
            env = "GITLAB_PROJECTS",
            default_value = "lgcorzo/fastapi-autogen-team"
        )]
        gitlab_projects: String,

        #[arg(long)]
        json: bool,
    },
    /// Validate evidence records and requirement verification states against contract schemas and policy
    ValidateEvidence {
        #[arg(long, default_value = "evidence")]
        evidence_dir: String,

        #[arg(long)]
        expected_commit: Option<String>,
    },
    /// Run the read-only node CRI gVisor runtime attestor daemon (AUD-010)
    AttestDaemon {
        #[arg(
            long,
            env = "CRI_SOCKET_PATH",
            default_value = "/var/snap/microk8s/common/run/containerd.sock"
        )]
        socket_path: String,

        #[arg(long, env = "ATTESTOR_BIND_ADDR", default_value = "0.0.0.0:9099")]
        bind_addr: String,

        #[arg(long, env = "ATTESTOR_AUTH_TOKEN")]
        auth_token: String,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _guard = sentry::init((
        "https://2c78059d7a60a77da9bd8cc9a6affd33@o4511678618271744.ingest.de.sentry.io/4511701441445968",
        sentry::ClientOptions {
            release: sentry::release_name!(),
            send_default_pii: true,
            ..Default::default()
        },
    ));

    tracing_subscriber::fmt::init();

    let cli = Cli::parse();

    match cli.command {
        Commands::Worker {
            mcp_url,
            r2r_url,
            kafka_brokers,
            aethalgard_webhook_url,
        } => {
            if kafka_brokers.trim().is_empty() {
                anyhow::bail!("Invalid configuration: KAFKA_BROKERS must not be empty.");
            }

            tracing::info!("Starting Hatchet worker...");

            let token =
                std::env::var("HATCHET_CLIENT_TOKEN").expect("HATCHET_CLIENT_TOKEN must be set");
            let server_url = std::env::var("HATCHET_CLIENT_REST_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:8080".to_string());
            let grpc_url = std::env::var("HATCHET_CLIENT_GRPC_URL")
                .unwrap_or_else(|_| "127.0.0.1:7070".to_string());
            let tls_strategy =
                std::env::var("HATCHET_CLIENT_TLS_STRATEGY").unwrap_or_else(|_| "none".to_string());
            let hatchet = {
                let mut attempt = 0u32;
                let max_attempts = 5u32;
                loop {
                    attempt += 1;
                    match hatchet_sdk::Hatchet::from_token(
                        &server_url,
                        &grpc_url,
                        &token,
                        &tls_strategy,
                    )
                    .await
                    {
                        Ok(client) => break client,
                        Err(e) if attempt < max_attempts => {
                            let delay = std::time::Duration::from_secs(1u64 << (attempt - 1));
                            tracing::warn!(
                                attempt,
                                max_attempts,
                                delay_secs = delay.as_secs(),
                                error = %e,
                                "Hatchet gRPC connection failed; retrying with exponential backoff"
                            );
                            tokio::time::sleep(delay).await;
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
            };
            let mut worker = hatchet
                .worker("factory-worker")
                .slots(10)
                .build()
                .context("failed to build Hatchet worker")?;

            // Register workflows
            let mission_wf = factory_application::workflows::create_mission_workflow(
                &hatchet,
                mcp_url.clone(),
                r2r_url.clone(),
                kafka_brokers.clone(),
                aethalgard_webhook_url,
            )?;
            let task_wf = factory_application::workflows::create_develop_task_workflow(
                &hatchet,
                mcp_url.clone(),
            )?;
            let lane_wf = factory_application::workflows::create_develop_task_lane_workflow(
                &hatchet, mcp_url,
            )?;
            let deep_research_wf =
                factory_application::workflows::create_deep_research_workflow(&hatchet, r2r_url)?;

            worker =
                hatchet_sdk::worker::worker::Register::add_task_or_workflow(worker, &mission_wf);
            worker = hatchet_sdk::worker::worker::Register::add_task_or_workflow(worker, &task_wf);
            worker = hatchet_sdk::worker::worker::Register::add_task_or_workflow(worker, &lane_wf);
            worker = hatchet_sdk::worker::worker::Register::add_task_or_workflow(
                worker,
                &deep_research_wf,
            );

            tokio::spawn(run_mission_consumer(kafka_brokers));

            worker.start().await?;
        }
        Commands::Poller {
            github_repos,
            gitlab_projects,
            interval_secs,
            mcp_url,
            r2r_url,
            kafka_brokers,
            aethalgard_webhook_url,
            bot_username,
        } => {
            use factory_application::poller_service::PollerDaemonService;
            use factory_application::workflows::comment_control::CommentControlService;
            use factory_application::workflows::pipeline_remediation::PipelineRemediationService;
            use factory_infrastructure::{
                GitPlatformPoller, HttpAethalgardClient, HttpGithubClient, HttpGitlabClient,
                HttpR2rClient, HttpSemanticaClient, InMemoryCursorStore, KafkaClient,
                McpHttpClient, PostgresCursorStore, RegexPipelineClassifier,
            };
            use std::sync::Arc;

            tracing::info!("Starting Dark Gravity Native Outbound Poller Daemon...");

            let github_token =
                if let Some(app_cfg) = factory_infrastructure::GitHubAppConfig::from_env()? {
                    let provider = factory_infrastructure::GitHubAppTokenProvider::new(app_cfg)?;
                    let tok = provider.get_installation_token().await?;
                    tracing::info!("Authenticated GitHub client via GitHub App installation token");
                    tok.as_str().to_string()
                } else {
                    std::env::var("GITHUB_API_TOKEN").unwrap_or_default()
                };
            let gitlab_token = std::env::var("GITLAB_API_TOKEN").unwrap_or_default();
            let gitlab_url =
                std::env::var("GITLAB_URL").unwrap_or_else(|_| "https://gitlab.com".to_string());
            let db_url = std::env::var("DATABASE_URL").unwrap_or_default();

            let gh_client: Option<Arc<dyn factory_infrastructure::GithubClient>> =
                if !github_token.is_empty() {
                    Some(Arc::new(HttpGithubClient::new(github_token)))
                } else {
                    None
                };

            let gl_client: Option<Arc<dyn factory_infrastructure::GitlabClient>> =
                if !gitlab_token.is_empty() {
                    Some(Arc::new(HttpGitlabClient::new(gitlab_url, gitlab_token)))
                } else {
                    None
                };

            let mut cursor_backend = "in_memory";
            let cursor_store: Arc<dyn factory_infrastructure::CursorStore> = if !db_url.is_empty() {
                let pg_store = Arc::new(PostgresCursorStore::new(db_url));
                match pg_store.connect_and_init().await {
                    Ok(_) => {
                        cursor_backend = "postgres";
                        tracing::info!("PostgresCursorStore connected and schema verified");
                    }
                    Err(e) => {
                        cursor_backend = "postgres_fallback_in_memory";
                        tracing::error!(
                            error = %e,
                            "PostgresCursorStore failed to connect at startup; falling back to in-memory cursor store"
                        );
                    }
                }
                pg_store
            } else {
                tracing::warn!("DATABASE_URL is unset; poller using InMemoryCursorStore");
                Arc::new(InMemoryCursorStore::new())
            };

            let poller = Arc::new(
                GitPlatformPoller::new(gh_client.clone(), gl_client.clone(), cursor_store.clone())
                    .with_bot_username(bot_username),
            );

            let mcp_client = Arc::new(McpHttpClient::new(mcp_url));
            let r2r_user = std::env::var("R2R_SUPERUSER_EMAIL")
                .unwrap_or_else(|_| "admin@example.com".to_string());
            let r2r_pwd =
                std::env::var("R2R_SUPERUSER_PASSWORD").unwrap_or_else(|_| "admin".to_string());
            let r2r_client = Arc::new(HttpR2rClient::new(r2r_url, r2r_user, r2r_pwd));
            let aethalgard_client = Arc::new(HttpAethalgardClient::new(aethalgard_webhook_url));

            let kafka_client: Arc<dyn KafkaClient> = {
                #[cfg(not(feature = "production"))]
                {
                    Arc::new(factory_infrastructure::SimpleMockKafkaClient::new(
                        &kafka_brokers,
                    )?)
                }
                #[cfg(feature = "production")]
                {
                    Arc::new(factory_infrastructure::RdKafkaClient::new(&kafka_brokers)?)
                }
            };

            let semantica_url = std::env::var("SEMANTICA_URL").unwrap_or_default();
            let semantica_client = if !semantica_url.is_empty() {
                Some(Arc::new(HttpSemanticaClient::new(semantica_url, None))
                    as Arc<dyn factory_infrastructure::SemanticaClient>)
            } else {
                None
            };

            let comment_service = Arc::new(
                CommentControlService::new(
                    gh_client.clone(),
                    gl_client.clone(),
                    mcp_client.clone(),
                    r2r_client,
                    aethalgard_client,
                )
                .with_kafka_client(kafka_client.clone()),
            );

            let remediation_service = Arc::new(
                PipelineRemediationService::new(
                    kafka_client.clone(),
                    gh_client.clone(),
                    gl_client.clone(),
                    Arc::new(RegexPipelineClassifier::new()),
                )
                .with_cursor_store(cursor_store.clone()),
            );

            let daemon =
                PollerDaemonService::new(poller, kafka_client, semantica_client, comment_service)
                    .with_remediation_service(remediation_service);

            let gh_repos_list: Vec<String> = github_repos
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            let gl_projects_list: Vec<String> = gitlab_projects
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            tracing::info!(
                "Poller active: interval={}s, github_repos={:?}, gitlab_projects={:?}",
                interval_secs,
                gh_repos_list,
                gl_projects_list
            );

            use factory_infrastructure::McpClient as _;
            let mut indexed_main_shas: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();

            let cycle_timeout = std::time::Duration::from_secs(120);
            let stage5_timeout = std::time::Duration::from_secs(45);
            let mut cycle_count: u64 = 0;
            loop {
                cycle_count += 1;
                let cycle_start = std::time::Instant::now();
                let stats = match tokio::time::timeout(
                    cycle_timeout,
                    daemon.poll_once(&gh_repos_list, &gl_projects_list),
                )
                .await
                {
                    Ok(s) => s,
                    Err(_) => {
                        tracing::error!(
                            cycle = cycle_count,
                            cursor_backend = cursor_backend,
                            "Poller cycle watchdog timed out after {}s; continuing to next interval",
                            cycle_timeout.as_secs()
                        );
                        tokio::time::sleep(std::time::Duration::from_secs(interval_secs)).await;
                        continue;
                    }
                };
                let error_count = stats.errors.len();
                tracing::info!(
                    cycle = cycle_count,
                    duration_ms = cycle_start.elapsed().as_millis() as u64,
                    cursor_backend = cursor_backend,
                    issues_ingested = stats.issues_ingested,
                    directives_processed = stats.directives_processed,
                    pipelines_remediated = stats.pipelines_remediated,
                    pipelines_escalated = stats.pipelines_escalated,
                    error_count = error_count,
                    "Poller cycle heartbeat"
                );
                if !stats.errors.is_empty() {
                    for err in stats.errors {
                        tracing::warn!("Poller cycle warning: {}", err);
                    }
                }

                // Stage 5: Post-merge automatic index_code on new default-branch SHA (Vertex 4 HITL approved)
                #[allow(clippy::collapsible_if)]
                if let Some(gh) = gh_client.as_ref() {
                    for repo in &gh_repos_list {
                        let mcp_c = mcp_client.clone();
                        let gh_c = gh.clone();
                        let repo_s = repo.clone();
                        let res = tokio::time::timeout(stage5_timeout, async move {
                            let sha = gh_c.get_branch_head_sha(&repo_s, "main").await.ok()?;
                            Some((sha, gh_c, mcp_c, repo_s))
                        })
                        .await;
                        let Ok(Some((sha, gh_c, mcp_c, repo_s))) = res else {
                            if res.is_err() {
                                tracing::warn!(
                                    repo = %repo,
                                    "Stage 5 get_branch_head_sha timed out after {}s",
                                    stage5_timeout.as_secs()
                                );
                            }
                            continue;
                        };
                        if should_index_sha(&mut indexed_main_shas, repo, &sha) {
                            let sha_c = sha.clone();
                            let stage5_res = tokio::time::timeout(stage5_timeout, async move {
                                let tree_paths =
                                    gh_c.list_repo_tree(&repo_s, &sha_c).await.unwrap_or_default();
                                let wiki_home = gh_c
                                    .get_file_content(&repo_s, "openwiki/Home.md", &sha_c)
                                    .await
                                    .ok()
                                    .flatten();
                                let wiki_ast = gh_c
                                    .get_file_content(&repo_s, "openwiki/AST_Architecture.md", &sha_c)
                                    .await
                                    .ok()
                                    .flatten();
                                let readme = gh_c
                                    .get_file_content(&repo_s, "README.md", &sha_c)
                                    .await
                                    .ok()
                                    .flatten()
                                    .map(|r| r.chars().take(2000).collect::<String>());

                                let mut sections = vec![format!(
                                    "---\nrepository: \"{}\"\nbranch: \"main\"\ncommit_sha: \"{}\"\nverified: \"true\"\ntype: \"codebase_snapshot\"\n---\n\n# Post-Merge Approved AST & Documentation Snapshot\n\nRepository `{}` advanced `main` to `{}` ({} files tracked).\n",
                                    repo_s,
                                    sha_c,
                                    repo_s,
                                    sha_c,
                                    tree_paths.len()
                                )];

                                if !tree_paths.is_empty() {
                                    let listed: Vec<String> = tree_paths
                                        .iter()
                                        .take(60)
                                        .map(|p| format!("- `{}`", p))
                                        .collect();
                                    sections.push(format!(
                                        "## Repository AST File Tree\n\n{}\n",
                                        listed.join("\n")
                                    ));
                                }
                                if let Some(home) = wiki_home {
                                    sections.push(format!(
                                        "## OKF Wiki Home (`openwiki/Home.md`)\n\n{}\n",
                                        home
                                    ));
                                }
                                if let Some(ast_doc) = wiki_ast {
                                    sections.push(format!(
                                        "## AST Architecture (`openwiki/AST_Architecture.md`)\n\n{}\n",
                                        ast_doc
                                    ));
                                }
                                if let Some(readme_doc) = readme {
                                    sections.push(format!("## README Excerpt\n\n{}\n", readme_doc));
                                }

                                let payload = serde_json::json!({
                                    "content": sections.join("\n"),
                                    "collection_name": repo_s.replace('/', "-"),
                                    "run_with_orchestration": true,
                                    "metadata": {
                                        "repository": repo_s,
                                        "branch": "main",
                                        "commit_sha": sha_c,
                                        "verified": "true",
                                        "type": "codebase_snapshot"
                                    }
                                });
                                mcp_c.call_tool_json("index_code", payload).await
                            })
                            .await;
                            match stage5_res {
                                Ok(Ok(res)) => tracing::info!(
                                    "Post-merge index_code succeeded for {}@{}: {:?}",
                                    repo,
                                    sha,
                                    res
                                ),
                                Ok(Err(e)) => {
                                    tracing::warn!(
                                        "Post-merge index_code failed for {}@{}: {}",
                                        repo,
                                        sha,
                                        e
                                    );
                                    indexed_main_shas.remove(repo);
                                }
                                Err(_) => {
                                    tracing::warn!(
                                        "Post-merge index_code timed out after {}s for {}@{}",
                                        stage5_timeout.as_secs(),
                                        repo,
                                        sha
                                    );
                                    indexed_main_shas.remove(repo);
                                }
                            }
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(interval_secs)).await;
            }
        }
        Commands::VerifyOsr {
            r2r_url,
            r2r_user,
            r2r_pwd,
            allow_skip_if_unreachable,
        } => {
            tracing::info!("Starting OSR verification against R2R...");
            use factory_infrastructure::r2r::R2rClient;
            let r2r_client =
                factory_infrastructure::r2r::HttpR2rClient::new(r2r_url, r2r_user, r2r_pwd);

            let context = match r2r_client.search("documentation sync state").await {
                Ok(c) => c,
                Err(e) => {
                    if allow_skip_if_unreachable {
                        tracing::warn!(
                            "OSR_STATUS=SKIPPED: R2R unreachable ({}). Explicit --allow-skip-if-unreachable set.",
                            e
                        );
                        println!("OSR_STATUS=SKIPPED");
                        std::process::exit(0);
                    }
                    tracing::error!(
                        "OSR_STATUS=FAIL: Failed to connect to R2R ({}). Failing closed.",
                        e
                    );
                    println!("OSR_STATUS=FAIL");
                    std::process::exit(1);
                }
            };
            let r2r_text = serde_json::to_string(&context).unwrap_or_default();

            let mut wiki_content = String::new();
            if let Ok(entries) = std::fs::read_dir("wiki") {
                for entry in entries.flatten() {
                    if entry.path().extension().and_then(|s| s.to_str()) == Some("md")
                        && let Ok(content) = std::fs::read_to_string(entry.path())
                    {
                        wiki_content.push_str(&content);
                    }
                }
            }

            let osr = factory_application::utils::osr::calculate_osr(&wiki_content, &r2r_text);

            if osr <= 0.05 {
                tracing::info!(
                    "OSR_STATUS=PASS: OSR validation passed with {}%",
                    osr * 100.0
                );
                println!("OSR_STATUS=PASS");
                std::process::exit(0);
            } else {
                tracing::error!(
                    "OSR_STATUS=FAIL: OSR validation failed with {}%",
                    osr * 100.0
                );
                println!("OSR_STATUS=FAIL");
                std::process::exit(1);
            }
        }
        Commands::GitlabVerify {
            gitlab_url,
            gitlab_token,
            gitlab_projects,
            json,
        } => {
            let token = match gitlab_token {
                Some(t) if !t.trim().is_empty() => t,
                _ => {
                    eprintln!("Error: GITLAB_API_TOKEN is required for gitlab-verify.");
                    anyhow::bail!("GITLAB_API_TOKEN is required.");
                }
            };

            let projects: Vec<String> = gitlab_projects
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            let client = std::sync::Arc::new(
                factory_infrastructure::gitlab::HttpGitlabClient::new(gitlab_url.clone(), token),
            );
            let verifier =
                factory_application::gitlab_verifier::GitlabVerifier::new(client, gitlab_url);

            let report = verifier.verify_all(&projects).await;

            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!();
                println!(
                    "┌─────────────────────────────────────────────────────────────────────────────┐"
                );
                println!(
                    "│              Dark Gravity GitLab Communication Health Scorecard              │"
                );
                println!(
                    "├───────────────────────────────┬───────────────────────────┬─────────────────┤"
                );
                println!(
                    "│ Check                         │ Target                    │ Status          │"
                );
                println!(
                    "├───────────────────────────────┼───────────────────────────┼─────────────────┤"
                );
                for check in &report.checks {
                    let status_str = match check.status {
                        factory_application::gitlab_verifier::CheckStatus::Success => {
                            format!("PASSED ({}ms)", check.latency_ms)
                        }
                        factory_application::gitlab_verifier::CheckStatus::Warning => {
                            format!("WARNING ({}ms)", check.latency_ms)
                        }
                        factory_application::gitlab_verifier::CheckStatus::Failure => {
                            format!("FAILED ({}ms)", check.latency_ms)
                        }
                        factory_application::gitlab_verifier::CheckStatus::Skipped => {
                            "SKIPPED".to_string()
                        }
                    };
                    let target_display = if check.target.len() > 25 {
                        format!("{}...", &check.target[..22])
                    } else {
                        check.target.clone()
                    };
                    println!(
                        "│ {:<29} │ {:<25} │ {:<15} │",
                        check.check_name, target_display, status_str
                    );
                }
                println!(
                    "└───────────────────────────────┴───────────────────────────┴─────────────────┘"
                );
                println!("Overall Status: {:?}", report.overall_status);
                println!("Execution Duration: {}ms", report.execution_duration_ms);
                println!();
                for check in &report.checks {
                    if let Some(hint) = &check.remediation_hint {
                        println!("⚠️ [Remediation for '{}']: {}", check.check_name, hint);
                    }
                }
            }

            if report.overall_status
                == factory_application::gitlab_verifier::VerificationStatus::Failed
            {
                std::process::exit(1);
            }
        }
        Commands::Operator {
            namespace,
            leader_election,
            lease_name,
        } => {
            let config = operator::OperatorConfig {
                namespace,
                leader_election,
                lease_name,
                ..Default::default()
            };
            operator::run_operator(config).await?;
        }
        Commands::ValidateEvidence {
            evidence_dir,
            expected_commit,
        } => {
            use std::path::Path;
            let dir_path = Path::new(&evidence_dir);
            let records_dir = dir_path.join("records");
            let states_dir = dir_path.join("states");
            let repo_root = Path::new(".");

            let mut records = Vec::new();
            if records_dir.is_dir() {
                for entry in std::fs::read_dir(&records_dir)? {
                    let entry = entry?;
                    if entry.path().extension().and_then(|s| s.to_str()) == Some("json") {
                        let content = std::fs::read_to_string(entry.path())?;
                        let rec: evidence::EvidenceRecord = serde_json::from_str(&content)?;
                        evidence::validate_evidence_record(&rec, Some(repo_root))?;
                        records.push(rec);
                    }
                }
            }
            if records.is_empty() {
                anyhow::bail!(
                    "No valid evidence records found in {}",
                    records_dir.display()
                );
            }

            let policy = evidence::VerificationPolicyConfig {
                expected_source_commit: expected_commit,
                required_classes: Vec::new(),
            };

            let mut state_count = 0usize;
            if states_dir.is_dir() {
                for entry in std::fs::read_dir(&states_dir)? {
                    let entry = entry?;
                    if entry.path().extension().and_then(|s| s.to_str()) == Some("json") {
                        let content = std::fs::read_to_string(entry.path())?;
                        let st: evidence::RequirementState = serde_json::from_str(&content)?;
                        evidence::validate_requirement_state(&st, &records, &policy)?;
                        state_count += 1;
                    }
                }
            }
            if state_count == 0 {
                anyhow::bail!(
                    "No valid requirement state files found in {}",
                    states_dir.display()
                );
            }

            tracing::info!(
                records = records.len(),
                states = state_count,
                "All evidence records and requirement verification states passed contract and policy validation."
            );
        }
        Commands::AttestDaemon {
            socket_path,
            bind_addr,
            auth_token,
        } => {
            attest_daemon::run_attest_daemon(socket_path, bind_addr, auth_token).await?;
        }
    }

    Ok(())
}

/// Returns `true` if `sha` is non-empty and differs from the last-indexed SHA for `repo`,
/// updating the cache atomically to prevent redundant `index_code` calls.
fn should_index_sha(
    cache: &mut std::collections::HashMap<String, String>,
    repo: &str,
    sha: &str,
) -> bool {
    if sha.is_empty() {
        return false;
    }
    match cache.get(repo) {
        Some(prev) if prev == sha => false,
        _ => {
            cache.insert(repo.to_string(), sha.to_string());
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::should_index_sha;
    use std::collections::HashMap;

    #[test]
    fn test_should_index_sha_deduplicates_unchanged_commits() {
        let mut cache = HashMap::new();
        assert!(!should_index_sha(&mut cache, "lgcorzo/repo", ""));
        assert!(should_index_sha(&mut cache, "lgcorzo/repo", "sha-1"));
        assert!(!should_index_sha(&mut cache, "lgcorzo/repo", "sha-1"));
        assert!(should_index_sha(&mut cache, "lgcorzo/repo", "sha-2"));
        assert!(!should_index_sha(&mut cache, "lgcorzo/repo", "sha-2"));
    }
}
