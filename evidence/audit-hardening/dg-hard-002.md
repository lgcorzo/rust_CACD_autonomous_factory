# DG-HARD-002 — HITL Enforcement & Governance Matrix

## Status: **PARTIAL**

## GitHub Ruleset Configuration (`main`)

- **Ruleset ID**: `14971179` (`enforcement: active`)
- **Active Rules**:
  - `deletion`: enabled (blocks branch deletion)
  - `non_fast_forward`: enabled (blocks force pushes)
  - `pull_request`: enabled (`required_approving_review_count: 0`, `bypass_actors: []`)

## Identity & Permission Matrix

| Identity | Create Branch / Push | Open PR | Approve PR | Merge to `main` | Modify Ruleset |
|:---|:---|:---|:---|:---|:---|
| Agent (`audit/*` workflow) | Yes (feature branches) | Yes | No (policy-prohibited) | No (policy-prohibited) | No |
| Repository Owner (`lgcorzo`) | Yes (via PR) | Yes | Self-approval not required (`0`) | Yes (manual HITL) | Yes |

## Explicit Solo-Owner Limitation

Because `lgcorzo/rust_CACD_autonomous_factory` is a solo-owner repository, `required_approving_review_count` is `0`. While `deletion`, `non_fast_forward`, and `pull_request` are enforced with `bypass_actors: []`, independent second-human review cannot be technically enforced without adding a second authorized reviewer identity.
