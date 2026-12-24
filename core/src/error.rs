//! Stable error codes and removal of credentials from messages.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    InvalidRequest,
    InternalError,
    AuthRequired,
    ExAccessDenied,
    QuotaExceeded,
    CaptchaRequired,
    IpBanned,
    ContentWarning,
    GalleryUnavailable,
    RateLimited,
    ParseError,
    NetworkError,
    RequestTimeout,
    ResponseTooLarge,
    ForbiddenUrl,
    ForbiddenRedirect,
    CommentRejected,
    WriteUncertain,
    IoError,
    LibraryError,
    DatabaseError,
    UnsupportedImage,
}

/// Redacts common credential / cookie tokens from diagnostic strings so stderr and error messages
/// never leak sensitive session values.
pub fn redact_sensitive(input: &str) -> String {
    let sensitive_keys = [
        "ipb_member_id",
        "ipb_pass_hash",
        "igneous",
        "sk",
        "hath_perks",
        "apikey",
        "cookie",
        "set-cookie",
        "authorization",
    ];
    let mut out = input.to_string();
    for key in sensitive_keys {
        let lower = out.to_ascii_lowercase();
        if lower.contains(key) {
            out = redact_key_occurrences(&out, key);
        }
    }
    out
}

fn redact_key_occurrences(input: &str, key: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let lower = input.to_ascii_lowercase();
    let key_lower = key.to_ascii_lowercase();
    let mut cursor = 0;

    while let Some(rel_idx) = lower[cursor..].find(&key_lower) {
        let start = cursor + rel_idx;
        result.push_str(&input[cursor..start]);
        result.push_str(&input[start..start + key.len()]);
        let after_key = start + key.len();
        let rest = &input[after_key..];
        let trimmed_eq = rest.trim_start_matches([' ', '\t']);
        let ws_before_eq = rest.len() - trimmed_eq.len();

        if let Some(after_eq_raw) = trimmed_eq.strip_prefix('=') {
            result.push_str("=[REDACTED]");
            let after_eq = after_eq_raw.trim_start_matches([' ', '\t']);
            let ws_after_eq = after_eq_raw.len() - after_eq.len();
            let end_offset = if let Some(stripped_dq) = after_eq.strip_prefix('"') {
                stripped_dq
                    .find('"')
                    .map(|i| i + 2)
                    .unwrap_or(after_eq.len())
            } else if let Some(stripped_sq) = after_eq.strip_prefix('\'') {
                stripped_sq
                    .find('\'')
                    .map(|i| i + 2)
                    .unwrap_or(after_eq.len())
            } else {
                after_eq
                    .find([';', ' ', ',', '"', '\'', '\n', '\r', '}'])
                    .unwrap_or(after_eq.len())
            };
            cursor = after_key + ws_before_eq + 1 + ws_after_eq + end_offset;
        } else if let Some(idx_colon) = find_json_value_start(rest) {
            result.push_str(&rest[..idx_colon]);
            result.push_str("\"[REDACTED]\"");
            let val_rest = &rest[idx_colon..];
            let end_offset = skip_json_token(val_rest);
            cursor = after_key + idx_colon + end_offset;
        } else {
            cursor = after_key;
        }
    }
    result.push_str(&input[cursor..]);
    result
}

fn find_json_value_start(rest: &str) -> Option<usize> {
    let trimmed_quote = rest.strip_prefix('"')?;
    let ws1 = trimmed_quote.len() - trimmed_quote.trim_start().len();
    let after_ws1 = &trimmed_quote[ws1..];
    let after_colon = after_ws1.strip_prefix(':')?;
    let ws2 = after_colon.len() - after_colon.trim_start().len();
    let total = 1 + ws1 + 1 + ws2;
    Some(total)
}

fn skip_json_token(s: &str) -> usize {
    if let Some(stripped) = s.strip_prefix('"') {
        let mut escaped = false;
        for (i, ch) in stripped.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                return i + 2;
            }
        }
        s.len()
    } else {
        s.find([',', '}', ']', ' ', '\n', '\r']).unwrap_or(s.len())
    }
}

#[cfg(test)]
mod tests {
    use super::redact_sensitive;

    #[test]
    fn redact_sensitive_strips_cookies_and_tokens() {
        let raw = r#"Cookie: ipb_member_id=123456; ipb_pass_hash=abcdef012345; igneous=secretval {"sk":"my_sk","apikey":"json_api_secret"} var apikey = "script_api_secret";"#;
        let redacted = redact_sensitive(raw);
        assert!(!redacted.contains("123456"));
        assert!(!redacted.contains("abcdef012345"));
        assert!(!redacted.contains("secretval"));
        assert!(!redacted.contains("my_sk"));
        assert!(!redacted.contains("json_api_secret"));
        assert!(!redacted.contains("script_api_secret"));
        assert!(redacted.contains("ipb_member_id=[REDACTED]"));
        assert!(redacted.contains("ipb_pass_hash=[REDACTED]"));
        assert!(redacted.contains("igneous=[REDACTED]"));
        assert!(redacted.contains("\"apikey\":\"[REDACTED]\""));
        assert!(redacted.contains("apikey=[REDACTED]"));
    }
}
