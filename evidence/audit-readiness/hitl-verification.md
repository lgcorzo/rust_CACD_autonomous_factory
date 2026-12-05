# Human-in-the-Loop (HITL) Governance Verification (Phase 5)

## Verification Summary

Dark Gravity enforces **Vertex 4 HITL**: autonomous agents may create branches, commit code, and open Pull Requests, but **must never merge into `main`**.

## Enforcement Evidence

1. **GitHub Branch Protection (`main` Ruleset `14971179`)**:
   - `enforcement`: `active`
   - `deletion`: enabled (blocks branch deletion)
   - `non_fast_forward`: enabled (blocks force pushes)
   - `pull_request`: enabled (`required_approving_review_count: 0`, `bypass_actors: []`)
   - Verified via `gh api repos/lgcorzo/rust_CACD_autonomous_factory/rulesets/14971179`.
2. **Application & Agent Policy**:
   - `AGENTS.md` and repository instructions explicitly forbid autonomous merges to `main`.
   - `audit/external-readiness` workflow operates strictly on a feature branch and opens a PR for manual human review and merge.
3. **Explicit Limitation**:
   - `required_approving_review_count` is `0` because `lgcorzo/rust_CACD_autonomous_factory` is a solo-owner repository.
