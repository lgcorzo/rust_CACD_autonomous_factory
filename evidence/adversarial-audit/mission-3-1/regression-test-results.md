# Regression Test Results (Mission 3.1)

Executed on `audit/adversarial-bypass-assessment`:
- `cargo fmt --all -- --check`
- `cargo check --workspace`
- `cargo clippy --workspace --all-targets --all-features`
- `cargo test --workspace -- --skip smoke` (4 `security_tests.rs` ignored: requires LiteLLM gateway)
- `python3 scripts/test_prepare_wiki_for_github.py`
- `python3 scripts/check_docs_consistency.py`
