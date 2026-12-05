# `mission_id` Security Review & Remediation (Phase 2)

## Summary

`mission_id` is an external/untrusted identifier that flows into Markdown status tables (`update_mission_status.rs`), Hatchet API URL paths (`auditor.rs`), and mission evidence file paths (`rustant.rs`). Prior to remediation, `update_mission_status.rs` only checked for `/`, `\`, and `..`, leaving it vulnerable to:

- Markdown link/table injection (`[click](...)`, `|`)
- Embedded HTML (`<script>`)
- Newline, carriage-return, and ANSI/control-character log injection
- Unicode/bidi spoofing (`\u{202E}`)
- Unbounded/oversized identifiers
- Missing `mission_id` silently defaulting to `"unknown"`

## Validation Policy

Implemented in `crates/factory-core/src/security/mission_id.rs` (`validate_mission_id`):

1. **Strict Allowlist**: Non-empty, max `128` bytes (`MAX_MISSION_ID_LEN`), must start with an ASCII alphanumeric character (`A-Z`, `a-z`, `0-9`), and remaining bytes must be ASCII alphanumeric, `-`, `_`, or `.`.
2. **Traversal Rejection**: Rejects `..` anywhere in the identifier, as well as `/` and `\` (excluded by the allowlist).
3. **Fail-Closed**: Invalid or missing `mission_id` values are rejected with an explicit error rather than silently transformed or defaulted.
4. **Safe Markdown Rendering**: `sanitize_markdown_table_field` performs a single-pass escape of `&`, `<`, `>`, `|`, `[`, `]`, strips `\r` and control characters, and normalizes `\n`/`\t` to spaces without double-escaping.

## Enforced Trust Boundaries

- `crates/factory-mcp-server/src/tools/update_mission_status.rs`: Rejects missing or invalid `mission_id` via `validate_mission_id` and renders table cells via `sanitize_markdown_table_field`.
- `crates/factory-application/src/agents/auditor.rs`: Validates `mission_id` via `validate_mission_id` before interpolating into the Hatchet workflow runs URL.
- `crates/factory-application/src/agents/rustant.rs`: Validates `mission_id` via `validate_mission_id` before constructing `evidence/missions/{mission_id}.md` target paths.

## Adversarial Test Coverage

Unit tests in `crates/factory-core/src/security/mission_id.rs` verify:

- Valid legacy and standard identifiers (`mission-123`, `M-2026-001`, `dg_mission_42`, `repo.v1.2-fix`, `a`, `001`)
- Empty (`""`) and oversized (`129` bytes) identifiers
- Path traversal (`../etc/passwd`, `..\\windows\\system32`, `mission..123`, `foo/bar`, `.hidden`, `-flag`)
- Markdown/HTML injection (`[click](https://evil.example)`, `<script>alert(1)</script>`, `mission|injected|col`)
- Newlines, control characters, and Unicode (`\n`, `\r\n`, `\0`, `\x1b[31m`, `\u{202E}`, `misión-123`, `mission🚀`)
- Single-pass `sanitize_markdown_table_field` escaping without double-escaping
