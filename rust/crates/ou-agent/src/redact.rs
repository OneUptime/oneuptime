//! Secret masking, URL redaction, and command output credential redaction.
//!
//! Mirrors `agents/InfrastructureAgent/utils/redact.go` and
//! `agents/ResourceAIAgent/Common/Utils/AiRemediation/Resource/ResourceOutputRedactor.ts`.

use regex_automata::meta::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use url::Url;

/// Placeholder substituted for secret values in logs and error strings.
pub const REDACTED_PLACEHOLDER: &str = "[REDACTED]";

/// Placeholder substituted for redacted values in AI command output.
pub const GENERIC_REDACTED_MARKER: &str = "[redacted]";

/// Masks a secret for safe logging without disclosing any of its characters.
///
/// Empty secrets return `"(not set)"`; non-empty secrets return
/// `"[REDACTED] (N characters)"` using Unicode scalar (`char`) count.
pub fn mask_secret(secret: &str) -> String {
    if secret.is_empty() {
        return "(not set)".to_string();
    }
    format!(
        "{REDACTED_PLACEHOLDER} ({} characters)",
        secret.chars().count()
    )
}

/// Replaces every occurrence of `secret` in `text` with `"[REDACTED]"`.
///
/// An empty `secret` returns `text` unchanged so an unconfigured agent never
/// injects placeholders between every character.
pub fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_string();
    }
    text.replace(secret, REDACTED_PLACEHOLDER)
}

/// Strips userinfo (username/password) and query parameters from a URL for
/// safe display in logs and health snapshots.
pub fn redact_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(mut parsed) = Url::parse(trimmed) else {
        return trimmed.to_string();
    };
    let had_auth = !parsed.username().is_empty() || parsed.password().is_some();
    if had_auth {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
    }
    if parsed.query().is_some() {
        parsed.set_query(None);
    }
    parsed.to_string().trim_end_matches('/').to_string()
}

/// Result of redacting credential-like material from command output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactionResult {
    /// Output text with detected credential values masked.
    pub text: String,
    /// Number of values, blocks, or tokens masked.
    pub redaction_count: usize,
}

fn compile_regex(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

static PEM_PRIVATE_KEY_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile_regex(
        r"(?s)-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----.*?(?:-----END (?:[A-Z0-9]+ )*PRIVATE KEY-----|$)",
    )
});

static JWT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile_regex(r"eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{5,}")
});

static BEARER_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile_regex(r"\b(Bearer)[ \t]+([A-Za-z0-9._~+/-]{8,}=*)"));

static BASIC_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile_regex(r"\b(Basic)[ \t]+([A-Za-z0-9+/]{8,}={0,2})"));

static URL_CRED_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile_regex(r"(?i)([a-z][a-z0-9+.-]*://)([^\s/:@\x22']*):([^\s/@\x22']+)@"));

static CREDENTIAL_KEY_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile_regex(
        r"(?i)passw(?:or)?d|passwd|pwd|passphrase|passcode|(?:^|[-_./])pass(?:$|[-_.])|(?:require|db|user|admin|root|smtp|mail|redis|ldap|bind|sasl|ftp)pass|(?:^|[-_./])(?:pw|creds?)(?:$|[-_.])|secret|token|credential|auth|cert|bearer|cookie|dockerconfig|dockercfg|webhook|(?:api|access|private|priv|encryption|signing|client|ssh|master|license|service|account|session|app|consumer|shared)[-_.]?key|(?:^|[-_./])key[-_.]|[-_./]key$|(?:^|[-_./])(?:dsn|salt|otp)(?:[-_.]|$)|\.(?:crt|cer|pem|p12|pfx|jks)$",
    )
});

static INLINE_PAIR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile_regex(
        r#"(?m)(^|[\s\[,{("'])([A-Za-z0-9_./-]+)([ \t]*[:=][ \t]*)("(?:[^"\\]|\\.)*"|'[^']*'|[^\s,;&\]})"'\\]+)"#,
    )
});

static INLINE_FLAG_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile_regex(
        r#"(^|[\s"'\[(,;&|`])(--?[A-Za-z][A-Za-z0-9_.-]*)([ \t]+)("(?:[^"\\]|\\.)*"|'[^']*'|[^\s"'\[\-,;&|`\])}][^\s"',;&|`\])}]*)"#,
    )
});

static DOCKER_ENV_ENTRY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile_regex(r#""([A-Za-z_][A-Za-z0-9_.-]*)=([^"\\]*(?:\\.[^"\\]*)*)""#));

static REFERENCE_ONLY_KEYS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "secretname",
        "secretnamespace",
        "secretproviderclass",
        "secretkeyref",
        "secretref",
        "configmapkeyref",
        "tokenexpirationseconds",
        "expirationseconds",
        "serviceaccounttoken",
        "automountserviceaccounttoken",
        "imagepullsecrets",
        "image pull secrets",
        "mountable secrets",
        "tokens",
        "audience",
        "authorization-mode",
        "anonymous-auth",
        "tls-min-version",
        "tls-cipher-suites",
        "cert-manager.io/cluster-issuer",
        "cert-manager.io/issuer",
    ])
});

static EXEMPT_VALUES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "",
        "\"\"",
        "''",
        "null",
        "~",
        "{}",
        "[]",
        "{",
        "[",
        "<none>",
        "<nil>",
        "<unset>",
        "<invalid>",
        "<empty>",
    ])
});

/// Returns `true` when `key` looks like a credential key rather than a safe reference.
pub fn is_credential_key(key: &str) -> bool {
    let normalized = key.trim().trim_start_matches('-').to_ascii_lowercase();
    if normalized.is_empty()
        || REFERENCE_ONLY_KEYS.contains(normalized.as_str())
        || normalized.contains("pass-through")
        || normalized.contains("passthrough")
    {
        return false;
    }
    CREDENTIAL_KEY_RE
        .as_ref()
        .is_some_and(|re| re.is_match(normalized.as_bytes()))
}

fn is_exempt_value(value: &str) -> bool {
    let trimmed = value.trim().trim_end_matches(',').trim();
    if EXEMPT_VALUES.contains(trimmed) {
        return true;
    }
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed);
    unquoted.starts_with("[redacted")
        || unquoted.starts_with(REDACTED_PLACEHOLDER)
        || unquoted.starts_with("<set to the key ")
}

fn mask_preserving_quotes(raw_value: &str) -> String {
    if raw_value.starts_with('"') && raw_value.ends_with('"') {
        format!("\"{GENERIC_REDACTED_MARKER}\"")
    } else if raw_value.starts_with('\'') && raw_value.ends_with('\'') {
        format!("'{GENERIC_REDACTED_MARKER}'")
    } else {
        GENERIC_REDACTED_MARKER.to_string()
    }
}

type Replacer<'a> =
    dyn FnMut(&regex_automata::util::captures::Captures, &str) -> Option<String> + 'a;

fn replace_all_with(
    input: &str,
    re: Option<&Regex>,
    replacer: &mut Replacer<'_>,
) -> (String, usize) {
    let Some(re) = re else {
        return (input.to_string(), 0);
    };
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    let mut count = 0usize;
    let mut caps = re.create_captures();
    let bytes = input.as_bytes();
    let mut pos = 0usize;
    while pos <= bytes.len() {
        let input_slice = regex_automata::Input::new(bytes).span(pos..bytes.len());
        re.captures(input_slice, &mut caps);
        let Some(m) = caps.get_match() else {
            break;
        };
        if let Some(replacement) = replacer(&caps, input) {
            out.push_str(&input[last..m.start()]);
            out.push_str(&replacement);
            last = m.end();
            count += 1;
        }
        pos = if m.end() > pos { m.end() } else { pos + 1 };
    }
    if count == 0 {
        return (input.to_string(), 0);
    }
    out.push_str(&input[last..]);
    (out, count)
}

fn cap_str<'a>(
    caps: &regex_automata::util::captures::Captures,
    index: usize,
    text: &'a str,
) -> &'a str {
    caps.get_group(index)
        .map(|s| &text[s.start..s.end])
        .unwrap_or("")
}

/// Redacts credential material from command output (PEM keys, JWTs, Bearer/Basic
/// headers, URL passwords, Docker `Env` entries, credential `key=value` / `key: value`
/// pairs, and CLI credential flags).
pub fn redact_command_output(input: &str, program: Option<&str>) -> RedactionResult {
    let mut text = input.to_string();
    let mut total = 0usize;

    // 1. PEM private keys.
    let (next, c) = replace_all_with(&text, PEM_PRIVATE_KEY_RE.as_ref(), &mut |_, _| {
        Some(GENERIC_REDACTED_MARKER.to_string())
    });
    text = next;
    total += c;

    // 2. Program-specific Docker Env array redaction (`"KEY=VALUE"` inside docker inspect).
    if matches!(program, Some("docker" | "podman")) && text.contains("\"Env\"") {
        let (next, c) = replace_all_with(&text, DOCKER_ENV_ENTRY_RE.as_ref(), &mut |caps, src| {
            let k = cap_str(caps, 1, src);
            let v = cap_str(caps, 2, src);
            if is_exempt_value(v) {
                return None;
            }
            Some(format!("\"{k}={GENERIC_REDACTED_MARKER}\""))
        });
        text = next;
        total += c;
    }

    // 3. URL credentials: scheme://user:pass@host -> scheme://user:[redacted]@host
    let (next, c) = replace_all_with(&text, URL_CRED_RE.as_ref(), &mut |caps, src| {
        let scheme = cap_str(caps, 1, src);
        let user = cap_str(caps, 2, src);
        let pass = cap_str(caps, 3, src);
        if is_exempt_value(pass) {
            return None;
        }
        Some(format!("{scheme}{user}:{GENERIC_REDACTED_MARKER}@"))
    });
    text = next;
    total += c;

    // 4. JWTs.
    let (next, c) = replace_all_with(&text, JWT_RE.as_ref(), &mut |_, _| {
        Some("[redacted-jwt]".to_string())
    });
    text = next;
    total += c;

    // 5. Bearer & Basic auth headers (skip prose lowercase words).
    for re in [BEARER_RE.as_ref(), BASIC_RE.as_ref()] {
        let (next, c) = replace_all_with(&text, re, &mut |caps, src| {
            let scheme = cap_str(caps, 1, src);
            let tok = cap_str(caps, 2, src);
            if tok.chars().all(|ch| ch.is_ascii_lowercase()) || is_exempt_value(tok) {
                return None;
            }
            Some(format!("{scheme} {GENERIC_REDACTED_MARKER}"))
        });
        text = next;
        total += c;
    }

    // 6. Inline key=value / key: value credential pairs.
    let (next, c) = replace_all_with(&text, INLINE_PAIR_RE.as_ref(), &mut |caps, src| {
        let lead = cap_str(caps, 1, src);
        let key = cap_str(caps, 2, src);
        let sep = cap_str(caps, 3, src);
        let val = cap_str(caps, 4, src);
        // Keep container image tags like registry.example.com/auth:1.2.3 untouched.
        if key.contains('/') && sep == ":" {
            return None;
        }
        if !is_credential_key(key) || is_exempt_value(val) {
            return None;
        }
        Some(format!("{lead}{key}{sep}{}", mask_preserving_quotes(val)))
    });
    text = next;
    total += c;

    // 7. Inline CLI credential flags (`--password secret`, `--api-token xyz`).
    let (next, c) = replace_all_with(&text, INLINE_FLAG_RE.as_ref(), &mut |caps, src| {
        let lead = cap_str(caps, 1, src);
        let flag = cap_str(caps, 2, src);
        let space = cap_str(caps, 3, src);
        let val = cap_str(caps, 4, src);
        if !is_credential_key(flag) || is_exempt_value(val) {
            return None;
        }
        Some(format!(
            "{lead}{flag}{space}{}",
            mask_preserving_quotes(val)
        ))
    });
    text = next;
    total += c;

    RedactionResult {
        text,
        redaction_count: total,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_secret_handles_empty_ascii_and_unicode() {
        assert_eq!(mask_secret(""), "(not set)");
        assert_eq!(mask_secret("abc123"), "[REDACTED] (6 characters)");
        assert_eq!(mask_secret("é🔑!"), "[REDACTED] (3 characters)");
    }

    #[test]
    fn redact_secret_replaces_all_occurrences_and_skips_empty() {
        assert_eq!(
            redact_secret(
                "POST https://ou.test/ingest/my-key failed: my-key",
                "my-key"
            ),
            "POST https://ou.test/ingest/[REDACTED] failed: [REDACTED]"
        );
        assert_eq!(redact_secret("unchanged", ""), "unchanged");
    }

    #[test]
    fn redact_url_strips_userinfo_and_query() {
        assert_eq!(
            redact_url("https://user:secret@prom.internal:9090/api/v1?token=abc"),
            "https://prom.internal:9090/api/v1"
        );
        assert_eq!(redact_url("not a url"), "not a url");
    }

    #[test]
    fn redact_url_keeps_a_url_without_userinfo_or_query_unchanged() {
        assert_eq!(
            redact_url(" https://prom.internal:9090/api/v1/ "),
            "https://prom.internal:9090/api/v1"
        );
    }

    #[test]
    fn every_redaction_pattern_compiles() {
        // A pattern that failed to compile would silently disable its redaction pass.
        for (name, re) in [
            ("PEM", &PEM_PRIVATE_KEY_RE),
            ("JWT", &JWT_RE),
            ("Bearer", &BEARER_RE),
            ("Basic", &BASIC_RE),
            ("URL credentials", &URL_CRED_RE),
            ("credential key", &CREDENTIAL_KEY_RE),
            ("inline pair", &INLINE_PAIR_RE),
            ("inline flag", &INLINE_FLAG_RE),
            ("docker env", &DOCKER_ENV_ENTRY_RE),
        ] {
            assert!(re.is_some(), "{name} pattern failed to compile");
        }
    }

    #[test]
    fn replace_all_with_counts_replacements_and_skips_a_missing_regex(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let re = Regex::new("b")?;
        let mut calls = 0;
        let mut mask = |_: &regex_automata::util::captures::Captures, _: &str| {
            calls += 1;
            Some("*".to_string())
        };
        assert_eq!(
            replace_all_with("abcb", Some(&re), &mut mask),
            ("a*c*".to_string(), 2)
        );
        assert_eq!(
            replace_all_with("abcb", None, &mut mask),
            ("abcb".to_string(), 0)
        );
        assert_eq!(calls, 2);
        Ok(())
    }

    #[test]
    fn already_redacted_url_password_is_left_as_is() {
        let input = "dsn postgres://admin:[redacted]@db.local:5432/app";
        let result = redact_command_output(input, None);
        assert_eq!(result.text, input);
        assert_eq!(result.redaction_count, 0);
    }

    #[test]
    fn image_reference_with_a_credential_like_path_is_not_redacted() {
        // `ghcr.io/org/auth:1.2.3` looks like an `auth: value` pair, but a key with a
        // `/` followed by `:` is a container image tag.
        let input = "docker pull ghcr.io/org/auth:1.2.3";
        let result = redact_command_output(input, Some("docker"));
        assert_eq!(result.text, input);
        assert_eq!(result.redaction_count, 0);
    }

    #[test]
    fn redact_command_output_masks_all_secret_categories() {
        let input = concat!(
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----\n",
            "Authorization: Bearer abcdefgh12345678\n",
            "Authorization: Basic dXNlcjpwYXNzMTIz\n",
            "using Bearer authentication for requests\n",
            "url=postgres://app:hunter2@db.local:5432/prod\n",
            "jwt=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c\n",
            "DB_PASSWORD=\"s3cr3t\"\n",
            "secretName: my-secret\n",
            "image: ghcr.io/org/auth:1.2.3\n",
            "cmd --db-password 'topsecret' --port 5432\n",
            "ssl-passthrough: true\n",
        );
        let result = redact_command_output(input, None);
        assert!(result.redaction_count >= 7);
        assert!(!result.text.contains("MIIEowIBAAKCAQEA"));
        assert!(!result.text.contains("abcdefgh12345678"));
        assert!(!result.text.contains("dXNlcjpwYXNzMTIz"));
        assert!(result.text.contains("Bearer authentication"));
        assert!(!result.text.contains("hunter2"));
        assert!(result.text.contains("postgres://app:[redacted]@db.local"));
        assert!(result.text.contains("[redacted-jwt]"));
        assert!(result.text.contains("DB_PASSWORD=\"[redacted]\""));
        assert!(result.text.contains("secretName: my-secret"));
        assert!(result.text.contains("ghcr.io/org/auth:1.2.3"));
        assert!(result.text.contains("--db-password '[redacted]'"));
        assert!(result.text.contains("ssl-passthrough: true"));
    }

    #[test]
    fn redact_docker_env_array_masks_env_values() {
        let input = r#"{"Config":{"Env":["PATH=/usr/bin","API_KEY=supersecret","EMPTY="]}}"#;
        let result = redact_command_output(input, Some("docker"));
        assert!(!result.text.contains("supersecret"));
        assert!(result.text.contains("\"API_KEY=[redacted]\""));
        assert!(result.text.contains("\"EMPTY=\""));
    }
}
