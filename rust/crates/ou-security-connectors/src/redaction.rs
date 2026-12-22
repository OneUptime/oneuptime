//! What a connector may say of a failure: never a credential
//! (`LogRedaction`, `ConnectorErrorMessage.ts`, `RequestTimeoutMessage.ts`).
//!
//! What a product answers is quoted in a connection's error, its run history and its checks,
//! where people without the right to see its credentials read it, so every quote is redacted by
//! what reads as a secret (`ou_log_redaction`) and then rid of the very credentials in use, which
//! a product may echo in words no rule knows.

use crate::transport::HttpResponse;
use ou_log_redaction::{redact_error_body, redact_log_string, REDACTED};
use ou_security::log_parsers::js::{js_len, js_prefix, js_trim};

/// The longest error kept where its place asks for a short one
/// (`MAX_CONNECTOR_ERROR_MESSAGE_LENGTH`).
pub const MAX_ERROR_MESSAGE_LENGTH: usize = 1000;
const TRUNCATION_MARKER: &str = "... (truncated)";
const UNKNOWN_ERROR_MESSAGE: &str = "Unknown error.";

/// A credential shorter than this is not searched for: taking it out would blank ordinary words.
const SHORTEST_SECRET: usize = 4;

/// `error` as a connection keeps it whole (`toMessage` without truncation): said in some words.
pub fn error_text(error: &str) -> String {
    match js_trim(error) {
        "" => UNKNOWN_ERROR_MESSAGE.to_owned(),
        said => redact_text(said),
    }
}

/// `error` in at most [`MAX_ERROR_MESSAGE_LENGTH`] characters, saying so when it was cut
/// (`toMessage`).
pub fn short_error_text(error: &str) -> String {
    bounded(&error_text(error), MAX_ERROR_MESSAGE_LENGTH)
}

/// `text` without what reads as a credential (`redactLogString`).
pub fn redact_text(text: &str) -> String {
    redact_log_string(text)
}

/// `text` in at most `max` characters, marked when it was cut.
pub fn bounded(text: &str, max: usize) -> String {
    if js_len(text) <= max {
        return text.to_owned();
    }
    let kept = js_prefix(text, max.saturating_sub(TRUNCATION_MARKER.len()));
    format!("{kept}{TRUNCATION_MARKER}")
}

/// `text` without any of `secrets`, wherever one appears.
pub fn scrub(text: &str, secrets: &[&str]) -> String {
    secrets
        .iter()
        .filter(|secret| js_len(secret) >= SHORTEST_SECRET)
        .fold(text.to_owned(), |text, secret| {
            text.replace(secret, REDACTED)
        })
}

/// What an answer's body said, safe to quote: a JSON body redacted by its members, any other by
/// its words, and then `secrets` taken out of it. Empty for no body.
pub fn safe_body(response: &HttpResponse, secrets: &[&str]) -> String {
    scrub(&redact_error_body(&response.body_text), secrets)
}

/// Whether a failed run's message says a request to the product ran out of time
/// (`isRequestTimeoutMessage`): the window it asked for may be too much for it, so the poller
/// asks for half of it next.
pub fn is_request_timeout_message(message: &str) -> bool {
    let said = message.to_lowercase();
    said.contains("timed out")
        || said.contains("timeout error")
        || said.contains("etimedout")
        || names_axios_timeout(&said)
}

/// `timeout of 60000ms exceeded`, whatever the number.
fn names_axios_timeout(said: &str) -> bool {
    said.match_indices("timeout of ").any(|(at, words)| {
        let rest = said.get(at + words.len()..).unwrap_or("");
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0
            && rest
                .get(digits..)
                .is_some_and(|after| after.starts_with("ms exceeded"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timeout_is_told_however_it_is_worded() {
        for said in [
            "Microsoft Sentinel incidents request timed out after 60 seconds",
            "timeout of 60000ms exceeded",
            "Okta System Log events request did not complete: Could not reach data source: Timeout Error.",
            "connect ETIMEDOUT 203.0.113.7:443",
        ] {
            assert!(is_request_timeout_message(said), "{said}");
        }
        for said in [
            "failed (HTTP 504): upstream timeout",
            "a timeout of some kind exceeded",
            "",
        ] {
            assert!(!is_request_timeout_message(said), "{said}");
        }
    }

    #[test]
    fn an_error_is_kept_in_words_without_credentials_and_cut_where_it_must_be() {
        assert_eq!(error_text("  "), "Unknown error.");
        assert_eq!(
            error_text("refused: client_secret=abc123def"),
            "refused: client_secret=[REDACTED]"
        );
        let long = short_error_text(&"x".repeat(1500));
        assert_eq!(long.len(), MAX_ERROR_MESSAGE_LENGTH);
        assert!(long.ends_with("... (truncated)"));
        assert_eq!(
            scrub("token 00Zx9Qk was refused", &["00Zx9Qk", "to"]),
            "token [REDACTED] was refused"
        );
    }
}
