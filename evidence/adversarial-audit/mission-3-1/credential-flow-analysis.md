# Credential Flow Analysis (`F005`)

## 1. Credential Origin & Inheritance Map

| Execution Surface | Credential Source | Scope / Identity | Isolated in Mission 3.1? |
|:---|:---|:---|:---|
| Host Workstation CLI (`gh`) | `~/.config/gh/hosts.yml` (`lgcorzo`) | `gist, project, read:org, repo, workflow` (full owner) | **No** (external host/token custody; cannot be changed by local code) |
| `SubprocessDriver::execute` (`sandbox.rs`) | Inherited process env (`GH_TOKEN`, `GITHUB_TOKEN`, `HOME`, etc.) | Previously inherited parent env | **Yes** — strips `GH_TOKEN`, `GITHUB_TOKEN`, `GITLAB_TOKEN`, `GITLAB_API_TOKEN`, `JIRA_API_TOKEN`, `LITELLM_API_KEY`, `R2R_PWD`, `MCP_API_BEARER_TOKEN` and sets `HOME` to `temp_dir` |
| `GvisorK8sDriver` (`launch_sandbox_pod.rs`) | K8s Job spec | `automountServiceAccountToken: false` | **Yes** (K8s Pod spec) |
| GitHub Actions `pipeline.yml` | `GITHUB_TOKEN` | `contents: read` (PRs); `packages: write` (`docker-publish` on `main`) | **Yes** |
| GitHub Actions `docs-to-wiki.yml` | `WIKI_PERSONAL_ACCESS_TOKEN` | `contents: write, pull-requests: write` on `gollum` | **Partial** — `environment: production` + `prepare_wiki_for_github.py` containment |

## 2. Residual Blocker (`F005` Remains `OPEN`)

While `SubprocessDriver` now strips owner/service tokens from child Python subprocesses, a workstation coding agent running under the owner's `gh` CLI session still shares the owner's `repo`-scoped token, and `lgcorzo/rust_CACD_autonomous_factory` ruleset `14971179` has `required_approving_review_count: 0`. Full `F005` closure requires a dedicated least-privilege bot GitHub App + a second human reviewer identity.
