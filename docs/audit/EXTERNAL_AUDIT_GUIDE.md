# External Audit Guide — Independent Technical Verification

This guide provides reproducible verification commands for independent external reviewers evaluating `lgcorzo/rust_CACD_autonomous_factory`.

## Prerequisites

- Rust toolchain `1.97.1` (`cargo`, `rustc`, `rustfmt`, `clippy`)
- Python 3 (`python3`)
- GitHub CLI (`gh`) for ruleset & advisory verification (optional, read-only)

## Verification Tests (A–E)

### Test A — Workspace Build & Formatting
```bash
cargo fmt --check
cargo check --workspace
```

### Test B — `mission_id` Security & Adversarial Tests
```bash
cargo test -p factory-core --lib security::mission_id
cargo test -p factory-mcp-server --lib tools::update_mission_status
```

### Test C — Full Workspace Test Suite & Linting
```bash
cargo test --workspace
cargo clippy --workspace --all-targets
```

### Test D — Documentation Consistency Check
```bash
python3 scripts/check_docs_consistency.py
```

### Test E — Governance & Security Configuration (Read-Only)
```bash
gh api repos/lgcorzo/rust_CACD_autonomous_factory/private-vulnerability-reporting
gh api repos/lgcorzo/rust_CACD_autonomous_factory/rulesets/14971179
```
