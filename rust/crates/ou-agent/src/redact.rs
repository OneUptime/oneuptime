//! Secret masking for the agent's own logs, URL redaction, and the credential-key test a job's
//! payload is read with. Mirrors `agents/InfrastructureAgent/utils/redact.go`. What a command
//! printed is redacted by `ou_command_redaction` (Node's output redactors), not here.

use regex_automata::meta::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use url::Url;

/// Placeholder substituted for secret values in logs and error strings.
pub const REDACTED_PLACEHOLDER: &str = "[REDACTED]";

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

fn compile_regex(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

static CREDENTIAL_KEY_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile_regex(
        r"(?i)passw(?:or)?d|passwd|pwd|passphrase|passcode|(?:^|[-_./])pass(?:$|[-_.])|(?:require|db|user|admin|root|smtp|mail|redis|ldap|bind|sasl|ftp)pass|(?:^|[-_./])(?:pw|creds?)(?:$|[-_.])|secret|token|credential|auth|cert|bearer|cookie|dockerconfig|dockercfg|webhook|(?:api|access|private|priv|encryption|signing|client|ssh|master|license|service|account|session|app|consumer|shared)[-_.]?key|(?:^|[-_./])key[-_.]|[-_./]key$|(?:^|[-_./])(?:dsn|salt|otp)(?:[-_.]|$)|\.(?:crt|cer|pem|p12|pfx|jks)$",
    )
});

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
    fn a_credential_key_is_told_from_a_reference_to_one() {
        // A pattern that failed to compile would let every payload key through.
        assert!(CREDENTIAL_KEY_RE.is_some());
        for key in ["DB_PASSWORD", "--api-key", "tls.key", "Authorization"] {
            assert!(is_credential_key(key), "{key}");
        }
        for key in ["secretName", "ssl-passthrough", "image", ""] {
            assert!(!is_credential_key(key), "{key}");
        }
    }
}
