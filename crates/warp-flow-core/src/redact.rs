//! Heuristic secret redaction for engine records (RSK-02).
//!
//! Gate output tails, harness session transcripts, repairs and the run's notes
//! are committed with the issue folder, so a secret a gate prints or a session
//! echoes must not land on disk verbatim. This module is the one redactor the
//! engine applies before storing such text; the app's Explain action carries
//! its own copy of the same heuristic for the bounded prompt it builds.
//!
//! Redaction is a **heuristic, not a guarantee**. It recognizes the common
//! shapes a person would recognize in a log:
//!
//! - URL credentials (`scheme://user:password@host`) are stripped from the
//!   authority, and secret query values (`?token=…`, `&api_key=…`) are masked;
//! - prefixed tokens (`ghp_…`, `glpat-…`, `sk-…`, `AKIA…`, `AIza…`, …) and
//!   JSON Web Tokens (`eyJ….….…`) are replaced;
//! - `-----BEGIN … PRIVATE KEY-----` blocks are replaced whole;
//! - credential-like key/value pairs (`token=…`, `password: …`,
//!   `"client_secret": "…"`, `Authorization: Bearer …`) are masked, including
//!   JSON-quoted and JSON-escaped values;
//! - bare `Bearer`/`Basic` tokens are masked.
//!
//! Because it is heuristic, a flow must not put secrets in `[env]` or rely on
//! redaction to hide them: the prompt names env keys, and the documentation
//! tells people not to store secrets where the engine records text.
//!
//! Redaction happens before an engine record is written. Existing records on
//! disk are never rewritten (the issue folder is an audit trail).

const REDACTED: &str = "<redacted>";

/// Replace the common secret shapes in `text` with `<redacted>`.
///
/// The function is deterministic and idempotent for already-redacted text, so
/// applying it twice produces the same bytes as applying it once.
pub fn redact(text: &str) -> String {
    let text = strip_url_credentials(text);
    let text = redact_prefixed_secrets(&text);
    let text = redact_sensitive_pairs(&text);
    redact_bearer_words(&text)
}

/// Remove the `user:password@` prefix from every URL authority in `text`.
///
/// Logs are arbitrary text, so this is deliberately a small scanner rather
/// than a claim to parse every URI shape.
fn strip_url_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(scheme) = rest.find("://") {
        let authority_start = scheme + 3;
        out.push_str(&rest[..authority_start]);
        let after = &rest[authority_start..];
        let end = after
            .find(|character: char| {
                character == '/'
                    || character.is_whitespace()
                    || matches!(character, '?' | '#' | ')' | ']' | ',' | ';' | '"' | '\'')
            })
            .unwrap_or(after.len());
        let authority = &after[..end];
        if let Some(at) = authority.rfind('@') {
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn redact_prefixed_secrets(text: &str) -> String {
    const PREFIXES: &[&str] = &[
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "xoxs-",
        "sk-",
        "sk_live_",
        "sk_test_",
        "rk_live_",
        "AKIA",
        "ASIA",
        "AIza",
    ];
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if is_token_boundary(text, i) {
            if text[i..].starts_with("-----BEGIN ")
                && let Some(end) = private_key_block_end(text, i)
            {
                out.push_str(REDACTED);
                i = end;
                continue;
            }
            if let Some(prefix) = PREFIXES
                .iter()
                .find(|prefix| text[i..].starts_with(**prefix))
            {
                let token_start = i + prefix.len();
                let end = token_end(text, token_start);
                if end - token_start >= 8 {
                    out.push_str(REDACTED);
                    i = end;
                    continue;
                }
            }
            if text[i..].starts_with("eyJ") {
                let end = token_end(text, i);
                let token = &text[i..end];
                if token.len() >= 20 && token.matches('.').count() >= 2 {
                    out.push_str(REDACTED);
                    i = end;
                    continue;
                }
            }
        }
        let character = text[i..].chars().next().expect("non-empty slice");
        out.push(character);
        i += character.len_utf8();
    }
    out
}

fn private_key_block_end(text: &str, start: usize) -> Option<usize> {
    let rest = &text[start..];
    let header_end = rest.find("PRIVATE KEY-----")? + "PRIVATE KEY-----".len();
    let after_header = start + header_end;
    let tail = &text[after_header..];
    let Some(end_marker) = tail.find("-----END ") else {
        return Some(text.len());
    };
    let end_start = after_header + end_marker;
    let after_end = &text[end_start..];
    Some(
        end_start
            + after_end
                .find("-----")
                .map_or(after_end.len(), |end| end + 5),
    )
}

fn redact_sensitive_pairs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if is_key_boundary(text, i) {
            let key_end = key_token_end(text, i);
            if key_end > i && is_sensitive_key(&text[i..key_end]) {
                let mut separator = key_end;
                while matches!(
                    text.as_bytes().get(separator),
                    Some(b' ' | b'\t' | b'"' | b'\'' | b'`')
                ) {
                    separator += 1;
                }
                if matches!(text.as_bytes().get(separator), Some(b'=' | b':')) {
                    let mut value_start = separator + 1;
                    while matches!(text.as_bytes().get(value_start), Some(b' ' | b'\t')) {
                        value_start += 1;
                    }
                    // A structured JSON value belongs to the keys inside it
                    // (`{"auth":{"token":"…"}}`), not to the wrapper key.
                    let structured = matches!(text.as_bytes().get(value_start), Some(b'{' | b'['));
                    let value_end = if structured {
                        value_start
                    } else {
                        sensitive_value_end(text, value_start)
                    };
                    if value_end > value_start {
                        out.push_str(&text[i..value_start]);
                        out.push_str(REDACTED);
                        i = value_end;
                        continue;
                    }
                }
            }
        }
        let character = text[i..].chars().next().expect("non-empty slice");
        out.push(character);
        i += character.len_utf8();
    }
    out
}

fn sensitive_value_end(text: &str, start: usize) -> usize {
    let rest = &text[start..];
    let Some(first) = rest.chars().next() else {
        return start;
    };
    if first == '"' || first == '\'' || first == '`' {
        return quoted_value_end(text, start, first)
            .or_else(|| rest.find('\n').map(|offset| start + offset))
            .unwrap_or(text.len());
    }
    if starts_with_ignore_case(rest, "bearer ") || starts_with_ignore_case(rest, "basic ") {
        let scheme_len = if starts_with_ignore_case(rest, "bearer ") {
            7
        } else {
            6
        };
        let mut token_start = start + scheme_len;
        while matches!(text.as_bytes().get(token_start), Some(b' ' | b'\t')) {
            token_start += 1;
        }
        let end = token_end(text, token_start);
        return if end > token_start {
            end
        } else {
            start + scheme_len
        };
    }
    let mut end = start;
    for (offset, character) in rest.char_indices() {
        if character.is_whitespace()
            || matches!(
                character,
                '&' | '"' | '\'' | '<' | '>' | ')' | ']' | '}' | ',' | ';' | '|'
            )
        {
            break;
        }
        end = start + offset + character.len_utf8();
    }
    end
}

/// The end of a quoted value starting at `start` (the opening quote), after
/// its closing quote. Backslash-escaped quotes (JSON `\"`) do not close it.
fn quoted_value_end(text: &str, start: usize, quote: char) -> Option<usize> {
    let mut i = start + quote.len_utf8();
    while i < text.len() {
        let character = text[i..].chars().next()?;
        if character == '\\' {
            i += 1;
            if i < text.len() {
                let escaped = text[i..].chars().next()?;
                i += escaped.len_utf8();
            }
            continue;
        }
        if character == quote {
            return Some(i + quote.len_utf8());
        }
        if character == '\n' {
            return None;
        }
        i += character.len_utf8();
    }
    None
}

fn redact_bearer_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if is_token_boundary(text, i)
            && let Some((token_start, token_end)) = bearer_span(text, i)
        {
            out.push_str(&text[i..token_start]);
            out.push_str(REDACTED);
            i = token_end;
            continue;
        }
        let character = text[i..].chars().next().expect("non-empty slice");
        out.push(character);
        i += character.len_utf8();
    }
    out
}

fn bearer_span(text: &str, start: usize) -> Option<(usize, usize)> {
    let rest = &text[start..];
    let (word_len, min_token, requires_base64_shape) = if starts_with_ignore_case(rest, "bearer") {
        (6, 8, false)
    } else if starts_with_ignore_case(rest, "basic") {
        (5, 12, true)
    } else {
        return None;
    };
    let after_word = start + word_len;
    if !matches!(text.as_bytes().get(after_word), Some(b' ' | b'\t')) {
        return None;
    }
    let mut token_start = after_word;
    while matches!(text.as_bytes().get(token_start), Some(b' ' | b'\t')) {
        token_start += 1;
    }
    let end = token_end(text, token_start);
    let token = &text[token_start..end];
    if token.len() < min_token || token.starts_with('<') {
        return None;
    }
    if requires_base64_shape
        && !token
            .chars()
            .any(|character| character.is_ascii_digit() || matches!(character, '+' | '/' | '='))
        && !(token.chars().any(char::is_uppercase) && token.chars().any(char::is_lowercase))
    {
        return None;
    }
    Some((token_start, end))
}

fn is_sensitive_key(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace('-', "_");
    matches!(
        normalized.as_str(),
        "token"
            | "access_token"
            | "refresh_token"
            | "id_token"
            | "auth_token"
            | "secret"
            | "client_secret"
            | "api_secret"
            | "password"
            | "passwd"
            | "pwd"
            | "api_key"
            | "apikey"
            | "authorization"
            | "proxy_authorization"
            | "credential"
            | "credentials"
            | "signature"
            | "sig"
            | "x_api_key"
            | "private_key"
            | "cookie"
            | "set_cookie"
            | "auth"
    ) || normalized.ends_with("_token")
        || normalized.ends_with("_secret")
        || normalized.ends_with("_api_key")
        || normalized.ends_with("_apikey")
        || normalized.ends_with("_password")
        || normalized.ends_with("_passwd")
        || normalized.ends_with("_private_key")
        || normalized.ends_with("_access_key")
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.as_bytes()
        .get(..prefix.len())
        .is_some_and(|bytes| bytes.eq_ignore_ascii_case(prefix.as_bytes()))
}

fn is_token_boundary(text: &str, index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let previous = text[..index].chars().next_back().expect("non-empty prefix");
    !(previous.is_alphanumeric() || matches!(previous, '_' | '-' | '.' | '/' | '\\' | '~'))
}

fn is_key_boundary(text: &str, index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let previous = text[..index].chars().next_back().expect("non-empty prefix");
    !(previous.is_alphanumeric() || matches!(previous, '_' | '-'))
}

fn key_token_end(text: &str, start: usize) -> usize {
    let mut end = start;
    for (offset, character) in text[start..].char_indices() {
        if character.is_ascii_alphanumeric() || matches!(character, '_' | '-') {
            end = start + offset + character.len_utf8();
        } else {
            break;
        }
    }
    end
}

fn token_end(text: &str, start: usize) -> usize {
    let mut end = start;
    for (offset, character) in text[start..].char_indices() {
        if character.is_ascii_alphanumeric()
            || matches!(character, '_' | '-' | '.' | '+' | '/' | '=' | '~')
        {
            end = start + offset + character.len_utf8();
        } else {
            break;
        }
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixed_tokens_jwts_and_private_keys_are_redacted() {
        let text = "\
ghp_SENTINEL_GITHUB_TOKEN_123456
glpat-SENTINEL_GITLAB_TOKEN
sk-SENTINEL_OPENAI_KEY
AKIAIOSFODNN7EXAMPLE
xoxb-SENTINEL-SLACK
eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJTRU5USU5FTF9KV1QifQ.signature123456
-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEA_SENTINEL_PRIVATE_KEY_BODY
-----END RSA PRIVATE KEY-----
";
        let redacted = redact(text);
        for secret in [
            "SENTINEL_GITHUB_TOKEN",
            "SENTINEL_GITLAB_TOKEN",
            "SENTINEL_OPENAI_KEY",
            "AKIAIOSFODNN7EXAMPLE",
            "SENTINEL-SLACK",
            "SENTINEL_JWT",
            "SENTINEL_PRIVATE_KEY_BODY",
        ] {
            assert!(!redacted.contains(secret), "{secret} leaked: {redacted}");
        }
        assert!(redacted.contains("<redacted>"), "{redacted}");
        assert_eq!(redact(&redacted), redacted, "redaction is idempotent");
    }

    #[test]
    fn credential_pairs_are_masked_in_plain_query_json_and_headers() {
        let text = "\
token=SENTINEL_QUERY_TOKEN&page=2
password: SENTINEL_PASSWORD
Authorization: Bearer SENTINEL_BEARER_TOKEN
{\"auth\":{\"refresh_token\":\"SENTINEL_NESTED_TOKEN\",\"client_secret\":\"SENTINEL_ESCAPED\\\"SECRET\"}}
`api_key`: `SENTINEL_BACKTICK_KEY`
";
        let redacted = redact(text);
        for secret in [
            "SENTINEL_QUERY_TOKEN",
            "SENTINEL_PASSWORD",
            "SENTINEL_BEARER_TOKEN",
            "SENTINEL_NESTED_TOKEN",
            "SENTINEL_ESCAPED",
            "SENTINEL_BACKTICK_KEY",
        ] {
            assert!(!redacted.contains(secret), "{secret} leaked: {redacted}");
        }
        assert!(redacted.contains("page=2"), "non-secrets stay: {redacted}");
    }

    #[test]
    fn url_credentials_are_stripped_and_secret_query_values_masked() {
        let redacted = redact(
            "clone https://person:SENTINEL_URL_PASS@example.com/repo?token=SENTINEL_QUERY&ok=1",
        );
        assert!(
            !redacted.contains("SENTINEL_URL_PASS") && !redacted.contains("SENTINEL_QUERY"),
            "{redacted}"
        );
        assert!(
            redacted.contains("https://example.com/repo?token=<redacted>&ok=1"),
            "{redacted}"
        );
    }

    #[test]
    fn ordinary_output_and_relative_paths_stay_readable() {
        let text =
            "cargo test --locked passed\nsrc/store/reads.rs: token_count = 3\nstep code finished";
        assert_eq!(redact(text), text);
        assert_eq!(redact(""), "");
    }

    #[test]
    fn the_literal_redaction_marker_is_not_redacted_again() {
        let once = redact("token=SENTINEL_VALUE");
        assert_eq!(once, "token=<redacted>");
        assert_eq!(redact(&once), once);
    }
}
