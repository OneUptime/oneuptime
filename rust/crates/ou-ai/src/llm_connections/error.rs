//! The one error a connector ends with (Node's `LlmProviderError`): its message names the step
//! and says what the provider answered, secrets removed, and its kind tells the read loop and
//! the dashboard what to do - a refused key is reported as one, a rate limit waits for the next
//! schedule, a provider that is down is tried again on schedule.

use std::sync::OnceLock;

use regex_automata::meta::Regex;
use serde::Serialize;

/// Why a test or a read failed (`LlmConnectionFailureKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum FailureKind {
    /// The key, secret or token was refused.
    #[serde(rename = "authentication")]
    Authentication,
    /// The credential is valid but may not read this.
    #[serde(rename = "permission")]
    Permission,
    /// The provider asked to slow down.
    #[serde(rename = "rate-limited")]
    RateLimited,
    /// The provider could not be reached, or answered with a server error.
    #[serde(rename = "unavailable")]
    Unavailable,
    /// The settings are wrong.
    #[serde(rename = "settings")]
    Settings,
    /// Anything else.
    #[serde(rename = "other")]
    Other,
}

impl FailureKind {
    /// What a status code means when the provider says nothing more specific
    /// (`kindFromStatus`): 401 the credential, 403 a role or scope, 404 a setting, 429 a rate
    /// limit, 5xx the provider. A 400 is "other": the message carries the provider's reason.
    pub fn from_status(status: u16) -> Self {
        match status {
            401 => Self::Authentication,
            403 => Self::Permission,
            404 => Self::Settings,
            429 => Self::RateLimited,
            status if status >= 500 => Self::Unavailable,
            _ => Self::Other,
        }
    }
}

/// The longest message kept on a connection, the marker included
/// (`MAX_LLM_PROVIDER_ERROR_LENGTH`).
pub const MAX_LLM_PROVIDER_ERROR_LENGTH: usize = 1000;
const TRUNCATION_MARKER: &str = "... (truncated)";
const REDACTED: &str = "[REDACTED]";

/// A failure of a provider call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmProviderError {
    /// What failed, redacted.
    pub message: String,
    /// Why.
    pub kind: FailureKind,
    /// The HTTP status, when the provider answered.
    pub status_code: Option<u16>,
    /// The provider's answer, redacted, for a client that reads an error code out of it.
    pub response_body: Option<String>,
}

impl std::fmt::Display for LlmProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LlmProviderError {}

/// Provider keys: OpenAI's and Anthropic's `sk-`, and Cursor's `crsr_`, each with at least 20
/// characters after the prefix so the guidance's "starts with sk-admin-" stays readable.
fn key_patterns() -> &'static [Regex] {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            r"(?-u:\b)sk-[A-Za-z0-9_-]{20,256}",
            r"(?-u:\b)crsr_[A-Za-z0-9_-]{20,256}",
        ]
        .into_iter()
        .filter_map(|pattern| Regex::new(pattern).ok())
        .collect()
    })
}

/// A message safe to store and show (`LlmProviderError.redact`): the connection's secrets
/// removed wherever they appear, anything shaped like a provider key removed, the shared log
/// redaction applied, and the whole held to the stored length.
pub fn redact(text: &str, secret_values: &[String]) -> String {
    let mut redacted = text.to_string();
    for secret in secret_values {
        if secret.chars().count() < 4 {
            continue;
        }
        redacted = redacted.replace(secret.as_str(), REDACTED);
    }
    for pattern in key_patterns() {
        let mut out = String::with_capacity(redacted.len());
        let mut copied = 0;
        for found in pattern.find_iter(&redacted) {
            out.push_str(&redacted[copied..found.start()]);
            out.push_str(REDACTED);
            copied = found.end();
        }
        out.push_str(&redacted[copied..]);
        redacted = out;
    }
    let redacted = ou_log_redaction::redact_log_string(&redacted);
    if redacted.encode_utf16().count() <= MAX_LLM_PROVIDER_ERROR_LENGTH {
        return redacted;
    }
    let keep = MAX_LLM_PROVIDER_ERROR_LENGTH - TRUNCATION_MARKER.len();
    let mut units = 0;
    let mut end = redacted.len();
    for (at, character) in redacted.char_indices() {
        units += character.len_utf16();
        if units > keep {
            end = at;
            break;
        }
    }
    format!("{}{TRUNCATION_MARKER}", &redacted[..end])
}

impl LlmProviderError {
    /// A failure of `kind`, its message redacted with `secret_values`.
    pub fn new(message: &str, kind: FailureKind, secret_values: &[String]) -> Self {
        Self {
            message: redact(message, secret_values),
            kind,
            status_code: None,
            response_body: None,
        }
    }

    /// A provider's non-2xx answer (`LlmProviderError.from` of a transport HTTP failure):
    /// classified by its status, its body named in the message.
    pub fn from_http(
        provider_title: &str,
        step: &str,
        status: u16,
        body: &str,
        secret_values: &[String],
    ) -> Self {
        Self {
            message: redact(
                &format!("{provider_title} {step} failed with HTTP {status}: {body}"),
                secret_values,
            ),
            kind: FailureKind::from_status(status),
            status_code: Some(status),
            response_body: Some(redact(body, secret_values)),
        }
    }

    /// A request that never got an answer (`LlmProviderError.from` of anything else): the
    /// provider could not be reached.
    pub fn unreachable(
        provider_title: &str,
        step: &str,
        reason: &str,
        secret_values: &[String],
    ) -> Self {
        Self::new(
            &format!("{provider_title} {step} did not complete: {reason}"),
            FailureKind::Unavailable,
            secret_values,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_says_what_failed() {
        assert_eq!(FailureKind::from_status(401), FailureKind::Authentication);
        assert_eq!(FailureKind::from_status(403), FailureKind::Permission);
        assert_eq!(FailureKind::from_status(404), FailureKind::Settings);
        assert_eq!(FailureKind::from_status(429), FailureKind::RateLimited);
        assert_eq!(FailureKind::from_status(503), FailureKind::Unavailable);
        assert_eq!(FailureKind::from_status(400), FailureKind::Other);
    }

    #[test]
    fn secrets_and_keys_never_stay_in_a_message() {
        let secret = "sk-admin-0123456789abcdefghij0123".to_string();
        let error = LlmProviderError::from_http(
            "OpenAI",
            "costs request",
            401,
            &format!("Incorrect API key provided: {secret}; also sk-ant-api03-abcdefghijklmnopqrstuvwxyz"),
            std::slice::from_ref(&secret),
        );
        assert!(!error.message.contains(&secret), "{}", error.message);
        assert!(!error.message.contains("abcdefghijklmnopqrstuvwxyz"));
        assert!(error
            .message
            .starts_with("OpenAI costs request failed with HTTP 401: "));
        assert_eq!(error.kind, FailureKind::Authentication);
        // The guidance's prefixes stay readable.
        assert_eq!(
            redact("A key starts with sk-admin-.", &[]),
            "A key starts with sk-admin-."
        );
        let long = "x".repeat(2000);
        let held = redact(&long, &[]);
        assert_eq!(held.len(), MAX_LLM_PROVIDER_ERROR_LENGTH);
        assert!(held.ends_with(TRUNCATION_MARKER));
    }
}
