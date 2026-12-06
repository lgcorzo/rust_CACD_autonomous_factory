# Residual Risk Register (Mission 3.1)

| ID | Risk | Status | Mitigation / Owner Action Required |
|:---|:---|:---|:---|
| `F005` | Workstation coding agent shares owner `gh` `repo` PAT; Ruleset `14971179` has `required_approving_review_count: 0` | `OPEN` | Provision dedicated bot GitHub App + add second human reviewer + set `required_approving_review_count >= 1` |
| `WIKI-001` | `gollum` workflow uses `WIKI_PERSONAL_ACCESS_TOKEN` and `repo-sync/pull-request@v2` | `PARTIAL` | Restrict Wiki editing to collaborators or disable public Wiki edits |
| `LIVE-DEP` | 4 tests in `security_tests.rs` (`#[ignore]`) require live LiteLLM gateway; live `gVisor` node CRI not tested locally | `BLOCKED` | Execute in cluster with live LiteLLM and `runsc` |
