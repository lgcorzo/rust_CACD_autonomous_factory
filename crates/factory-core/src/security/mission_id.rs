//! Strict allowlist validation for `mission_id` and safe Markdown table field escaping.

/// Maximum allowed byte length for a `mission_id`.
pub const MAX_MISSION_ID_LEN: usize = 128;

/// Validates a `mission_id` against a strict ASCII allowlist.
///
/// Policy:
/// - Non-empty and at most [`MAX_MISSION_ID_LEN`] bytes.
/// - Must start with an ASCII alphanumeric character (`A-Z`, `a-z`, `0-9`).
/// - Remaining characters must be ASCII alphanumeric, `-`, `_`, or `.`.
/// - Must not contain `..` (path traversal).
/// - Invalid identifiers are rejected with an error rather than silently transformed.
pub fn validate_mission_id(mission_id: &str) -> Result<&str, String> {
    if mission_id.is_empty() {
        return Err("Invalid mission_id: identifier must not be empty.".to_string());
    }
    if mission_id.len() > MAX_MISSION_ID_LEN {
        return Err(format!(
            "Invalid mission_id: length {} exceeds maximum of {} bytes.",
            mission_id.len(),
            MAX_MISSION_ID_LEN
        ));
    }
    if mission_id.contains("..") {
        return Err("Invalid mission_id: path traversal sequence '..' is not allowed.".to_string());
    }

    let bytes = mission_id.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return Err(
            "Invalid mission_id: must start with an ASCII alphanumeric character.".to_string(),
        );
    }

    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(
            "Invalid mission_id: only ASCII alphanumeric characters, '-', '_', and '.' are allowed."
                .to_string(),
        );
    }

    Ok(mission_id)
}

/// Escapes untrusted text for safe rendering inside a Markdown table cell.
///
/// Performs a single-pass escape to prevent Markdown injection, HTML injection,
/// and control-character/log injection without double-escaping.
pub fn sanitize_markdown_table_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\r' => {}
            '\n' | '\t' => out.push(' '),
            c if c.is_control() => {}
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '|' => out.push_str("\\|"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_legacy_and_standard_mission_ids() {
        let valid = [
            "mission-123",
            "M-2026-001",
            "dg_mission_42",
            "repo.v1.2-fix",
            "a",
            "001",
        ];
        for id in valid {
            assert_eq!(validate_mission_id(id), Ok(id), "expected valid: {id}");
        }
    }

    #[test]
    fn rejects_empty_and_oversized_mission_ids() {
        assert!(validate_mission_id("").is_err());
        let max_valid = "a".repeat(MAX_MISSION_ID_LEN);
        assert!(validate_mission_id(&max_valid).is_ok());
        let too_long = "a".repeat(MAX_MISSION_ID_LEN + 1);
        assert!(validate_mission_id(&too_long).is_err());
    }

    #[test]
    fn rejects_path_traversal_patterns() {
        let cases = [
            "../etc/passwd",
            "..\\windows\\system32",
            "mission..123",
            "foo/bar",
            "foo\\bar",
            ".hidden",
            "-flag",
        ];
        for id in cases {
            assert!(validate_mission_id(id).is_err(), "expected rejection: {id}");
        }
    }

    #[test]
    fn rejects_markdown_and_html_injection() {
        let cases = [
            "[click](https://evil.example)",
            "<script>alert(1)</script>",
            "mission|injected|col",
            "mission`whoami`",
            "mission$(id)",
        ];
        for id in cases {
            assert!(validate_mission_id(id).is_err(), "expected rejection: {id}");
        }
    }

    #[test]
    fn rejects_newlines_control_chars_and_unicode() {
        let cases = [
            "mission\n123",
            "mission\r\n123",
            "mission\0null",
            "mission\x1b[31mred",
            "mission\u{202E}rtl",
            "misión-123",
            "mission🚀",
            "mission 123",
        ];
        for id in cases {
            assert!(validate_mission_id(id).is_err(), "expected rejection: {id}");
        }
    }

    #[test]
    fn sanitize_markdown_table_field_escapes_without_double_escaping() {
        let raw = "<script>alert(1)</script> | [link](https://x) & \n\r\x07ok";
        let sanitized = sanitize_markdown_table_field(raw);
        assert_eq!(
            sanitized,
            "&lt;script&gt;alert(1)&lt;/script&gt; \\| \\[link\\](https://x) &amp;  ok"
        );
    }
}
