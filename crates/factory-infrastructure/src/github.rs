use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GithubIssue {
    pub id: u64,
    pub number: u64,
    pub title: String,
    pub body: Option<String>,
    pub html_url: String,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GithubPullRequest {
    pub id: u64,
    pub number: u64,
    pub title: String,
    pub body: Option<String>,
    pub html_url: String,
    pub state: String,
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub head: Option<GithubWorkflowBranchRef>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct GithubUser {
    pub login: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct GithubReaction {
    pub id: u64,
    pub content: String,
    pub user: Option<GithubUser>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GithubComment {
    pub id: u64,
    pub body: String,
    pub user: GithubUser,
    pub html_url: String,
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub author_association: Option<String>,
}

// ──────────────────────────────────────────────────────────────────────────────
// GitHub Actions Workflow Run API Types
// ──────────────────────────────────────────────────────────────────────────────

/// Git branch and commit reference in GitHub API payloads.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct GithubWorkflowBranchRef {
    #[serde(rename = "ref")]
    pub branch_ref: Option<String>,
    pub sha: Option<String>,
}

/// Pull request linkage within a GitHub Actions workflow run payload.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct GithubWorkflowRunPr {
    pub id: u64,
    pub number: u64,
    #[serde(default)]
    pub head: Option<GithubWorkflowBranchRef>,
    #[serde(default)]
    pub base: Option<GithubWorkflowBranchRef>,
}

/// GitHub Actions workflow run.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GithubWorkflowRun {
    pub id: u64,
    pub name: Option<String>,
    pub status: String,
    pub conclusion: Option<String>,
    pub html_url: String,
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub pull_requests: Vec<GithubWorkflowRunPr>,
    #[serde(default)]
    pub head_branch: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub event: Option<String>,
}

/// GitHub Actions workflow job.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GithubWorkflowJob {
    pub id: u64,
    pub name: String,
    pub conclusion: Option<String>,
    #[serde(default)]
    pub steps: Vec<GithubWorkflowStep>,
}

/// GitHub Actions workflow step within a job.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GithubWorkflowStep {
    pub name: String,
    pub conclusion: Option<String>,
}

/// Wrapper for workflow runs list response.
#[derive(Deserialize, Debug)]
pub struct GithubWorkflowRunsResponse {
    pub workflow_runs: Vec<GithubWorkflowRun>,
}

/// Wrapper for workflow jobs list response.
#[derive(Deserialize, Debug)]
pub struct GithubWorkflowJobsResponse {
    pub jobs: Vec<GithubWorkflowJob>,
}

#[cfg_attr(any(test, feature = "test-utils"), mockall::automock)]
#[async_trait]
pub trait GithubClient: Send + Sync {
    async fn create_issue(
        &self,
        repo: &str,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> anyhow::Result<GithubIssue>;

    async fn list_open_issues(
        &self,
        repo: &str,
        labels: Option<String>,
    ) -> anyhow::Result<Vec<GithubIssue>>;

    async fn list_issues_updated_since(
        &self,
        repo: &str,
        labels: Option<String>,
        since: Option<DateTime<Utc>>,
    ) -> anyhow::Result<Vec<GithubIssue>>;

    async fn list_active_pull_requests(&self, repo: &str)
        -> anyhow::Result<Vec<GithubPullRequest>>;

    async fn list_pull_request_comments(
        &self,
        repo: &str,
        pr_number: u64,
        since: Option<DateTime<Utc>>,
    ) -> anyhow::Result<Vec<GithubComment>>;

    async fn post_pull_request_comment(
        &self,
        repo: &str,
        pr_number: u64,
        body: &str,
    ) -> anyhow::Result<GithubComment>;

    async fn create_pull_request(
        &self,
        repo: &str,
        title: &str,
        head: &str,
        base: &str,
        body: &str,
    ) -> anyhow::Result<String>;

    async fn post_issue_comment(
        &self,
        repo: &str,
        issue_number: u64,
        body: &str,
    ) -> anyhow::Result<GithubComment>;

    async fn create_branch(
        &self,
        repo: &str,
        branch: &str,
        base_branch: &str,
    ) -> anyhow::Result<String>;

    async fn add_comment_reaction(
        &self,
        repo: &str,
        comment_id: u64,
        reaction: &str,
    ) -> anyhow::Result<GithubReaction>;

    // ── Pipeline Error Remediation Methods ──

    /// List failed workflow runs for a repository.
    async fn list_failed_workflow_runs(
        &self,
        repo: &str,
        since: Option<DateTime<Utc>>,
    ) -> anyhow::Result<Vec<GithubWorkflowRun>>;

    /// Get jobs for a specific workflow run.
    async fn get_workflow_run_jobs(
        &self,
        repo: &str,
        run_id: u64,
    ) -> anyhow::Result<Vec<GithubWorkflowJob>>;

    /// Download the log for a specific job (truncated to 10KB).
    async fn get_job_log(&self, repo: &str, job_id: u64) -> anyhow::Result<String>;
    async fn commit_file(
        &self,
        _repo: &str,
        _path: &str,
        _branch: &str,
        _message: &str,
        _content: &str,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    async fn get_branch_head_sha(&self, _repo: &str, _branch: &str) -> anyhow::Result<String> {
        Ok(String::new())
    }
    async fn get_file_content(
        &self,
        _repo: &str,
        _path: &str,
        _git_ref: &str,
    ) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
    async fn list_repo_tree(&self, _repo: &str, _git_ref: &str) -> anyhow::Result<Vec<String>> {
        Ok(Vec::new())
    }
}

pub struct HttpGithubClient {
    api_url: String,
    api_token: String,
    client: reqwest::Client,
}

impl HttpGithubClient {
    pub fn new(api_token: String) -> Self {
        Self::with_url("https://api.github.com".to_string(), api_token)
    }

    pub fn with_url(api_url: String, api_token: String) -> Self {
        Self {
            api_url,
            api_token,
            client: reqwest::Client::builder()
                .user_agent("dark-gravity-factory/1.0")
                .connect_timeout(std::time::Duration::from_secs(10))
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
        }
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.api_token.is_empty() {
            req
        } else {
            req.header("Authorization", format!("Bearer {}", self.api_token))
                .header("Accept", "application/vnd.github.v3+json")
        }
    }
}

#[async_trait]
impl GithubClient for HttpGithubClient {
    async fn commit_file(
        &self,
        repo: &str,
        path: &str,
        branch: &str,
        message: &str,
        content: &str,
    ) -> anyhow::Result<()> {
        use base64::Engine as _;
        let url = format!(
            "{}/repos/{}/contents/{}",
            self.api_url.trim_end_matches('/'),
            repo,
            path
        );

        let mut get_req = self.client.get(format!("{}?ref={}", url, branch));
        if !self.api_token.is_empty() {
            get_req = get_req.header("Authorization", format!("Bearer {}", self.api_token));
            get_req = get_req.header("Accept", "application/vnd.github.v3+json");
        }
        let existing_sha = match get_req.send().await {
            Ok(resp) if resp.status().is_success() => resp
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| v["sha"].as_str().map(str::to_string)),
            _ => None,
        };

        let encoded = base64::engine::general_purpose::STANDARD.encode(content.as_bytes());
        let mut payload = serde_json::json!({
            "message": message,
            "content": encoded,
            "branch": branch,
        });
        if let Some(sha) = existing_sha {
            payload["sha"] = serde_json::Value::String(sha);
        }
        let mut req = self.client.put(&url).json(&payload);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }
        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            let text = res.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!(
                "GitHub commit_file failed ({}): {}",
                status,
                text
            ));
        }
        Ok(())
    }

    async fn get_branch_head_sha(&self, repo: &str, branch: &str) -> anyhow::Result<String> {
        let url = format!(
            "{}/repos/{}/git/ref/heads/{}",
            self.api_url.trim_end_matches('/'),
            repo,
            branch
        );
        let mut req = self.client.get(url);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }
        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            let text = res.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!(
                "GitHub get_branch_head_sha failed ({}): {}",
                status,
                text
            ));
        }
        let body: serde_json::Value = res.json().await?;
        body["object"]["sha"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("Missing object.sha in GitHub ref response"))
    }

    async fn get_file_content(
        &self,
        repo: &str,
        path: &str,
        git_ref: &str,
    ) -> anyhow::Result<Option<String>> {
        use base64::Engine as _;
        let url = format!(
            "{}/repos/{}/contents/{}?ref={}",
            self.api_url.trim_end_matches('/'),
            repo,
            path,
            urlencoding::encode(git_ref)
        );
        let res = self.apply_auth(self.client.get(url)).send().await?;
        if res.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !res.status().is_success() {
            anyhow::bail!("GitHub get_file_content failed ({})", res.status());
        }
        let body: serde_json::Value = res.json().await?;
        let encoded = match body["content"].as_str() {
            Some(s) => s.replace(['\n', '\r'], ""),
            None => return Ok(None),
        };
        let bytes = base64::engine::general_purpose::STANDARD.decode(encoded)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    async fn list_repo_tree(&self, repo: &str, git_ref: &str) -> anyhow::Result<Vec<String>> {
        let url = format!(
            "{}/repos/{}/git/trees/{}?recursive=1",
            self.api_url.trim_end_matches('/'),
            repo,
            urlencoding::encode(git_ref)
        );
        let res = self.apply_auth(self.client.get(url)).send().await?;
        if !res.status().is_success() {
            anyhow::bail!("GitHub list_repo_tree failed ({})", res.status());
        }
        let body: serde_json::Value = res.json().await?;
        let paths = body["tree"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter(|entry| entry["type"].as_str() == Some("blob"))
                    .filter_map(|entry| entry["path"].as_str().map(str::to_string))
                    .take(200)
                    .collect()
            })
            .unwrap_or_default();
        Ok(paths)
    }

    async fn create_issue(
        &self,
        repo: &str,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> anyhow::Result<GithubIssue> {
        let url = format!(
            "{}/repos/{}/issues",
            self.api_url.trim_end_matches('/'),
            repo
        );
        let mut payload = serde_json::json!({
            "title": title,
            "body": body
        });
        if !labels.is_empty() {
            payload["labels"] = serde_json::json!(labels);
        }

        let mut req = self.client.post(&url).json(&payload);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!("GitHub create issue failed with status {}", status);
            anyhow::bail!("GitHub create issue failed with status {}", status);
        }

        let issue: GithubIssue = res.json().await?;
        Ok(issue)
    }

    async fn list_open_issues(
        &self,
        repo: &str,
        labels: Option<String>,
    ) -> anyhow::Result<Vec<GithubIssue>> {
        self.list_issues_updated_since(repo, labels, None).await
    }

    async fn list_issues_updated_since(
        &self,
        repo: &str,
        labels: Option<String>,
        since: Option<DateTime<Utc>>,
    ) -> anyhow::Result<Vec<GithubIssue>> {
        let mut url = format!(
            "{}/repos/{}/issues?state=open&sort=updated&direction=desc",
            self.api_url.trim_end_matches('/'),
            repo
        );
        if let Some(lbl) = labels {
            url.push_str("&labels=");
            url.push_str(&urlencoding::encode(&lbl));
        }
        if let Some(s) = since {
            url.push_str("&since=");
            url.push_str(&urlencoding::encode(&s.to_rfc3339()));
        }

        let mut req = self.client.get(&url);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!("GitHub list issues failed with status {}", status);
            anyhow::bail!("GitHub list issues failed with status {}", status);
        }

        let issues: Vec<GithubIssue> = res.json().await?;
        Ok(issues)
    }

    async fn list_active_pull_requests(
        &self,
        repo: &str,
    ) -> anyhow::Result<Vec<GithubPullRequest>> {
        let url = format!(
            "{}/repos/{}/pulls?state=open&sort=updated&direction=desc",
            self.api_url.trim_end_matches('/'),
            repo
        );

        let mut req = self.client.get(&url);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!("GitHub list PRs failed with status {}", status);
            anyhow::bail!("GitHub list PRs failed with status {}", status);
        }

        let prs: Vec<GithubPullRequest> = res.json().await?;
        Ok(prs)
    }

    async fn list_pull_request_comments(
        &self,
        repo: &str,
        pr_number: u64,
        since: Option<DateTime<Utc>>,
    ) -> anyhow::Result<Vec<GithubComment>> {
        let mut url = format!(
            "{}/repos/{}/issues/{}/comments?sort=updated&direction=desc",
            self.api_url.trim_end_matches('/'),
            repo,
            pr_number
        );
        if let Some(s) = since {
            url.push_str("&since=");
            url.push_str(&urlencoding::encode(&s.to_rfc3339()));
        }

        let mut req = self.client.get(&url);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!("GitHub list PR comments failed with status {}", status);
            anyhow::bail!("GitHub list PR comments failed with status {}", status);
        }

        let comments: Vec<GithubComment> = res.json().await?;
        Ok(comments)
    }

    async fn post_pull_request_comment(
        &self,
        repo: &str,
        pr_number: u64,
        body: &str,
    ) -> anyhow::Result<GithubComment> {
        let url = format!(
            "{}/repos/{}/issues/{}/comments",
            self.api_url.trim_end_matches('/'),
            repo,
            pr_number
        );
        let payload = serde_json::json!({ "body": body });

        let mut req = self.client.post(&url).json(&payload);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!("GitHub post PR comment failed with status {}", status);
            anyhow::bail!("GitHub post PR comment failed with status {}", status);
        }

        let comment: GithubComment = res.json().await?;
        Ok(comment)
    }

    async fn create_pull_request(
        &self,
        repo: &str,
        title: &str,
        head: &str,
        base: &str,
        body: &str,
    ) -> anyhow::Result<String> {
        let url = format!(
            "{}/repos/{}/pulls",
            self.api_url.trim_end_matches('/'),
            repo
        );
        let payload = serde_json::json!({
            "title": title,
            "head": head,
            "base": base,
            "body": body
        });

        let mut req = self.client.post(&url).json(&payload);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!("GitHub create PR failed with status {}", status);
            anyhow::bail!("GitHub create PR failed with status {}", status);
        }

        let body_val: serde_json::Value = res.json().await?;
        let html_url = body_val["html_url"].as_str().unwrap_or("").to_string();
        Ok(html_url)
    }

    async fn post_issue_comment(
        &self,
        repo: &str,
        issue_number: u64,
        body: &str,
    ) -> anyhow::Result<GithubComment> {
        let url = format!(
            "{}/repos/{}/issues/{}/comments",
            self.api_url.trim_end_matches('/'),
            repo,
            issue_number
        );
        let payload = serde_json::json!({
            "body": body
        });

        let mut req = self.client.post(&url).json(&payload);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!("GitHub post issue comment failed with status {}", status);
            anyhow::bail!("GitHub post issue comment failed with status {}", status);
        }

        let comment: GithubComment = res.json().await?;
        Ok(comment)
    }

    async fn create_branch(
        &self,
        repo: &str,
        branch: &str,
        base_branch: &str,
    ) -> anyhow::Result<String> {
        let ref_url = format!(
            "{}/repos/{}/git/ref/heads/{}",
            self.api_url.trim_end_matches('/'),
            repo,
            base_branch
        );
        let mut req = self.client.get(&ref_url);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!("GitHub get base branch ref failed with status {}", status);
            anyhow::bail!("GitHub get base branch ref failed with status {}", status);
        }

        let ref_data: serde_json::Value = res.json().await?;
        let sha = ref_data["object"]["sha"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing commit SHA in base ref"))?;

        let create_url = format!(
            "{}/repos/{}/git/refs",
            self.api_url.trim_end_matches('/'),
            repo
        );
        let payload = serde_json::json!({
            "ref": format!("refs/heads/{}", branch),
            "sha": sha
        });

        let mut create_req = self.client.post(&create_url).json(&payload);
        if !self.api_token.is_empty() {
            create_req = create_req.header("Authorization", format!("Bearer {}", self.api_token));
            create_req = create_req.header("Accept", "application/vnd.github.v3+json");
        }

        let create_res = create_req.send().await?;
        if !create_res.status().is_success() {
            let status = create_res.status();
            tracing::error!("GitHub create branch failed with status {}", status);
            anyhow::bail!("GitHub create branch failed with status {}", status);
        }

        Ok(branch.to_string())
    }

    async fn add_comment_reaction(
        &self,
        repo: &str,
        comment_id: u64,
        reaction: &str,
    ) -> anyhow::Result<GithubReaction> {
        let url = format!(
            "{}/repos/{}/issues/comments/{}/reactions",
            self.api_url.trim_end_matches('/'),
            repo,
            comment_id
        );
        let payload = serde_json::json!({ "content": reaction });

        let mut req = self.client.post(&url).json(&payload);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
        }
        req = req.header("Accept", "application/vnd.github+json");
        req = req.header("User-Agent", "DarkGravity-Factory");

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!("GitHub add comment reaction failed with status {}", status);
            anyhow::bail!("GitHub add comment reaction failed with status {}", status);
        }

        let reaction_obj: GithubReaction = res.json().await?;
        Ok(reaction_obj)
    }

    // ── Pipeline Error Remediation Methods ──

    async fn list_failed_workflow_runs(
        &self,
        repo: &str,
        since: Option<DateTime<Utc>>,
    ) -> anyhow::Result<Vec<GithubWorkflowRun>> {
        let mut url = format!(
            "{}/repos/{}/actions/runs?status=failure",
            self.api_url.trim_end_matches('/'),
            repo
        );
        if let Some(s) = since {
            url.push_str(&format!(
                "&created=>={}",
                urlencoding::encode(&s.to_rfc3339())
            ));
        }

        let mut req = self.client.get(&url);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!(
                "GitHub list failed workflow runs failed with status {}",
                status
            );
            anyhow::bail!(
                "GitHub list failed workflow runs failed with status {}",
                status
            );
        }

        let response: GithubWorkflowRunsResponse = res.json().await?;
        Ok(response.workflow_runs)
    }

    async fn get_workflow_run_jobs(
        &self,
        repo: &str,
        run_id: u64,
    ) -> anyhow::Result<Vec<GithubWorkflowJob>> {
        let url = format!(
            "{}/repos/{}/actions/runs/{}/jobs",
            self.api_url.trim_end_matches('/'),
            repo,
            run_id
        );

        let mut req = self.client.get(&url);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!("GitHub get workflow run jobs failed with status {}", status);
            anyhow::bail!("GitHub get workflow run jobs failed with status {}", status);
        }

        let response: GithubWorkflowJobsResponse = res.json().await?;
        Ok(response.jobs)
    }

    async fn get_job_log(&self, repo: &str, job_id: u64) -> anyhow::Result<String> {
        let url = format!(
            "{}/repos/{}/actions/jobs/{}/logs",
            self.api_url.trim_end_matches('/'),
            repo,
            job_id
        );

        let mut req = self.client.get(&url);
        if !self.api_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.api_token));
            req = req.header("Accept", "application/vnd.github.v3+json");
        }

        let res = req.send().await?;
        if !res.status().is_success() {
            let status = res.status();
            tracing::error!("GitHub get job log failed with status {}", status);
            anyhow::bail!("GitHub get job log failed with status {}", status);
        }

        let log_text = crate::pipeline_classifier::strip_ansi_codes(&res.text().await?);
        // Truncate to the last 10KB (tail) so failure diagnostics are preserved
        let max_len = 10 * 1024;
        if log_text.len() > max_len {
            let mut start = log_text.len() - max_len;
            while !log_text.is_char_boundary(start) {
                start += 1;
            }
            Ok(log_text[start..].to_string())
        } else {
            Ok(log_text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn test_github_create_issue_success() {
        let mock_server = MockServer::start().await;

        let response = ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "id": 101,
            "number": 42,
            "title": "Bug in production",
            "body": "Detailed crash report",
            "html_url": "https://github.com/my-org/my-repo/issues/42"
        }));

        Mock::given(method("POST"))
            .and(path("/repos/my-org/my-repo/issues"))
            .and(header("Authorization", "Bearer test-token"))
            .respond_with(response)
            .mount(&mock_server)
            .await;

        let client = HttpGithubClient::with_url(mock_server.uri(), "test-token".to_string());
        let issue = client
            .create_issue(
                "my-org/my-repo",
                "Bug in production",
                "Detailed crash report",
                &[],
            )
            .await
            .unwrap();

        assert_eq!(issue.number, 42);
        assert_eq!(
            issue.html_url,
            "https://github.com/my-org/my-repo/issues/42"
        );
    }

    #[tokio::test]
    async fn test_github_list_issues_and_comments() {
        let mock_server = MockServer::start().await;

        let issues_resp = ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "id": 101,
                "number": 42,
                "title": "feat: mission issue",
                "body": "Autonomous mission [RESOURCE_LIMIT: RAM <= 30Mi]",
                "html_url": "https://github.com/my-org/my-repo/issues/42",
                "updated_at": "2026-08-15T20:00:00Z"
            }
        ]));

        Mock::given(method("GET"))
            .and(path("/repos/my-org/my-repo/issues"))
            .respond_with(issues_resp)
            .mount(&mock_server)
            .await;

        let comments_resp = ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "id": 501,
                "body": "@dark-gravity /refine optimize memory",
                "user": { "login": "engineer-1" },
                "html_url": "https://github.com/my-org/my-repo/issues/42#issuecomment-501",
                "updated_at": "2026-08-15T20:05:00Z"
            }
        ]));

        Mock::given(method("GET"))
            .and(path("/repos/my-org/my-repo/issues/42/comments"))
            .respond_with(comments_resp)
            .mount(&mock_server)
            .await;

        let client = HttpGithubClient::with_url(mock_server.uri(), "test-token".to_string());
        let issues = client
            .list_issues_updated_since(
                "my-org/my-repo",
                Some("autonomous-mission".to_string()),
                None,
            )
            .await
            .unwrap();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].number, 42);

        let comments = client
            .list_pull_request_comments("my-org/my-repo", 42, None)
            .await
            .unwrap();
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].user.login, "engineer-1");
        assert_eq!(comments[0].body, "@dark-gravity /refine optimize memory");
    }

    #[tokio::test]
    async fn test_github_post_pr_comment() {
        let mock_server = MockServer::start().await;

        let comment_resp = ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "id": 502,
            "body": "Aethelgard status: DAG healthy, 0 errors.",
            "user": { "login": "dark-gravity-bot" },
            "html_url": "https://github.com/my-org/my-repo/issues/42#issuecomment-502",
            "updated_at": "2026-08-15T20:10:00Z"
        }));

        Mock::given(method("POST"))
            .and(path("/repos/my-org/my-repo/issues/42/comments"))
            .respond_with(comment_resp)
            .mount(&mock_server)
            .await;

        let client = HttpGithubClient::with_url(mock_server.uri(), "test-token".to_string());
        let comment = client
            .post_pull_request_comment(
                "my-org/my-repo",
                42,
                "Aethelgard status: DAG healthy, 0 errors.",
            )
            .await
            .unwrap();

        assert_eq!(comment.id, 502);
        assert_eq!(comment.body, "Aethelgard status: DAG healthy, 0 errors.");
    }

    #[tokio::test]
    async fn test_github_post_issue_comment() {
        let mock_server = MockServer::start().await;

        let comment_resp = ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "id": 601,
            "body": "🚀 **Dark Gravity Mission Ingested**",
            "user": { "login": "dark-gravity-bot" },
            "html_url": "https://github.com/my-org/my-repo/issues/42#issuecomment-601",
            "updated_at": "2026-09-18T20:00:00Z"
        }));

        Mock::given(method("POST"))
            .and(path("/repos/my-org/my-repo/issues/42/comments"))
            .respond_with(comment_resp)
            .mount(&mock_server)
            .await;

        let client = HttpGithubClient::with_url(mock_server.uri(), "test-token".to_string());
        let comment = client
            .post_issue_comment("my-org/my-repo", 42, "🚀 **Dark Gravity Mission Ingested**")
            .await
            .unwrap();

        assert_eq!(comment.id, 601);
        assert_eq!(comment.body, "🚀 **Dark Gravity Mission Ingested**");
    }

    #[tokio::test]
    async fn test_github_create_branch() {
        let mock_server = MockServer::start().await;

        let ref_resp = ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ref": "refs/heads/main",
            "object": {
                "sha": "aa218f56b14c9653891f9e74264a383fa43fefbd",
                "type": "commit"
            }
        }));

        Mock::given(method("GET"))
            .and(path("/repos/my-org/my-repo/git/ref/heads/main"))
            .respond_with(ref_resp)
            .mount(&mock_server)
            .await;

        let create_resp = ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "ref": "refs/heads/mission-1234",
            "object": {
                "sha": "aa218f56b14c9653891f9e74264a383fa43fefbd"
            }
        }));

        Mock::given(method("POST"))
            .and(path("/repos/my-org/my-repo/git/refs"))
            .respond_with(create_resp)
            .mount(&mock_server)
            .await;

        let client = HttpGithubClient::with_url(mock_server.uri(), "test-token".to_string());
        let branch = client
            .create_branch("my-org/my-repo", "mission-1234", "main")
            .await
            .unwrap();

        assert_eq!(branch, "mission-1234");
    }

    // ── Pipeline Error Remediation Tests (T015–T016) ──

    #[tokio::test]
    async fn test_list_failed_github_workflow_runs() {
        let mock_server = MockServer::start().await;

        let runs_resp = ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "workflow_runs": [
                {
                    "id": 9001,
                    "name": "CI/CD Pipeline",
                    "status": "completed",
                    "conclusion": "failure",
                    "html_url": "https://github.com/my-org/my-repo/actions/runs/9001",
                    "updated_at": "2026-09-20T12:00:00Z"
                }
            ]
        }));

        Mock::given(method("GET"))
            .and(path("/repos/my-org/my-repo/actions/runs"))
            .and(header("Authorization", "Bearer test-token"))
            .respond_with(runs_resp)
            .mount(&mock_server)
            .await;

        let client = HttpGithubClient::with_url(mock_server.uri(), "test-token".to_string());
        let runs = client
            .list_failed_workflow_runs("my-org/my-repo", None)
            .await
            .unwrap();

        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id, 9001);
        assert_eq!(runs[0].conclusion.as_deref(), Some("failure"));
    }

    #[tokio::test]
    async fn test_get_github_job_log() {
        let mock_server = MockServer::start().await;

        // Test normal log
        let log_content = "error[E0308]: mismatched types\n  --> src/lib.rs:15:5";
        Mock::given(method("GET"))
            .and(path("/repos/my-org/my-repo/actions/jobs/42/logs"))
            .and(header("Authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_string(log_content))
            .mount(&mock_server)
            .await;

        let client = HttpGithubClient::with_url(mock_server.uri(), "test-token".to_string());
        let log = client.get_job_log("my-org/my-repo", 42).await.unwrap();

        assert_eq!(log, log_content);
        assert!(log.len() <= 10 * 1024);

        // Test 10KB truncation
        let mock_server2 = MockServer::start().await;
        let client2 = HttpGithubClient::with_url(mock_server2.uri(), "test-token".to_string());
        let large_log = format!(
            "{}error[E0308]: mismatched types\ntest foo ... FAILED\n",
            "y".repeat(20 * 1024)
        );

        Mock::given(method("GET"))
            .and(path("/repos/my-org/my-repo/actions/jobs/99/logs"))
            .and(header("Authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_string(large_log))
            .mount(&mock_server2)
            .await;

        let truncated = client2.get_job_log("my-org/my-repo", 99).await.unwrap();
        assert_eq!(truncated.len(), 10 * 1024);
        assert!(truncated.contains("FAILED"));
    }

    #[tokio::test]
    async fn test_commit_file_creates_and_updates_with_sha() {
        use wiremock::matchers::body_json;

        let mock_server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/repos/my-org/my-repo/contents/SECURITY.md"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sha": "existing-blob-sha-123"
            })))
            .mount(&mock_server)
            .await;

        Mock::given(method("PUT"))
            .and(path("/repos/my-org/my-repo/contents/SECURITY.md"))
            .and(body_json(serde_json::json!({
                "message": "update security",
                "content": "IyBTZWN1cml0eQo=",
                "branch": "mission-1",
                "sha": "existing-blob-sha-123"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "content": { "name": "SECURITY.md" }
            })))
            .mount(&mock_server)
            .await;

        let client = HttpGithubClient::with_url(mock_server.uri(), "test-token".to_string());
        client
            .commit_file(
                "my-org/my-repo",
                "SECURITY.md",
                "mission-1",
                "update security",
                "# Security\n",
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn test_get_branch_head_sha() {
        let mock_server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/repos/my-org/my-repo/git/ref/heads/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": { "sha": "abc123def456" }
            })))
            .mount(&mock_server)
            .await;

        let client = HttpGithubClient::with_url(mock_server.uri(), "test-token".to_string());
        let sha = client
            .get_branch_head_sha("my-org/my-repo", "main")
            .await
            .unwrap();
        assert_eq!(sha, "abc123def456");
    }

    #[tokio::test]
    async fn test_get_file_content_found_and_not_found() {
        let mock_server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/repos/my-org/my-repo/contents/README.md"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "content": "IyBIZWxsbwo="
            })))
            .mount(&mock_server)
            .await;

        Mock::given(method("GET"))
            .and(path("/repos/my-org/my-repo/contents/missing.md"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&mock_server)
            .await;

        let client = HttpGithubClient::with_url(mock_server.uri(), "test-token".to_string());
        let found = client
            .get_file_content("my-org/my-repo", "README.md", "main")
            .await
            .unwrap();
        assert_eq!(found.as_deref(), Some("# Hello\n"));

        let missing = client
            .get_file_content("my-org/my-repo", "missing.md", "main")
            .await
            .unwrap();
        assert!(missing.is_none());
    }

    #[tokio::test]
    async fn test_list_repo_tree() {
        let mock_server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/repos/my-org/my-repo/git/trees/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "tree": [
                    { "path": "src", "type": "tree" },
                    { "path": "src/main.rs", "type": "blob" },
                    { "path": "openwiki/Home.md", "type": "blob" }
                ]
            })))
            .mount(&mock_server)
            .await;

        let client = HttpGithubClient::with_url(mock_server.uri(), "test-token".to_string());
        let paths = client
            .list_repo_tree("my-org/my-repo", "main")
            .await
            .unwrap();
        assert_eq!(paths, vec!["src/main.rs", "openwiki/Home.md"]);
    }
}
