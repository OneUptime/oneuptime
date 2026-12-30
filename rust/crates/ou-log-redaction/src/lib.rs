//! What Node keeps out of a log (`Common/Server/Utils/LogRedaction.ts`): credentials found by
//! the key that names them, in any spelling (`client_secret`, `clientSecret`, `x-api-key`), and
//! by their shape in text (`Bearer ...`, `password=...`, JWTs, provider tokens, PEM private
//! keys, a URL's password). Each rule reads a text in time in line with its length.
//!
//! - [`redact_log_string`]: Node's `redactLogString`.
//! - [`redact_log_value`]: Node's `redactLogValue`, of a JSON value.
//! - [`redact_error_body`]: what a connector client writes of a body a provider answered
//!   with (`redactErrorBody`): the JSON body read as JavaScript reads it, redacted, and
//!   written again as `JSON.stringify` writes it; any other body as text.
//! - [`is_sensitive_log_key`], [`normalize_log_key`]: Node's key rules.
//! - [`scrub_secrets_from_text`], [`scrub_secrets_from_message`], [`redact_default_expression`],
//!   [`is_secret_setting_name`]: what every support bundle hides.
//! - [`HiddenSecretValues`]: values known beforehand, such as a monitor's secrets, however a text
//!   writes them.
//!
//! `fixtures/node_log_redaction.json`, made by
//! `Scripts/RustCodegen/GenerateLogRedactionFixtures.js` from Node's own functions, holds what
//! Node makes of every case the tests check.

mod escapes;
mod json;
pub mod private_key_blocks;
mod secret_values;
mod support_bundle;
mod text;

use serde_json::{Map, Value};

pub use secret_values::HiddenSecretValues;
pub use support_bundle::{
    is_secret_setting_name, redact_default_expression, scrub_secrets_from_message,
    scrub_secrets_from_text,
};
pub use text::{redact_log_string, redact_strict_text};

/// What a redacted value is replaced with (`REDACTED`).
pub const REDACTED: &str = "[REDACTED]";

/// What a value nested deeper than [`MAX_DEPTH`] is replaced with.
pub const TRUNCATED: &str = "[Truncated]";

/// How deep a value is walked (`MAX_DEPTH`): an object or array this deep is [`TRUNCATED`].
pub const MAX_DEPTH: usize = 12;

/// Default character limit for a single-line redacted error summary (`ScheduledJobRuns.ERROR_MAX_LENGTH`).
pub const DEFAULT_ERROR_SUMMARY_MAX_LENGTH: usize = 300;

/// Default message used when an error has no non-blank text (`ScheduledJobRuns.describeRunError`).
pub const DEFAULT_EMPTY_ERROR_MESSAGE: &str = "An error with no message";

/// A key is sensitive when its normalized form contains one of these (`SENSITIVE_KEY_FRAGMENTS`).
const SENSITIVE_KEY_FRAGMENTS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "credential",
    "authorization",
    "cookie",
    "apikey",
    "privatekey",
    "accesskey",
    "secretkey",
    "signingkey",
    "encryptionkey",
    "assertion",
    "attestation",
    "signature",
    "salt",
    "otp",
    "jwt",
    "bearer",
    "sessionid",
    "authcode",
    "authorizationcode",
    "verificationcode",
    "backupcode",
    "recoverycode",
    "onetimecode",
    "logincode",
    "resetcode",
    "codeverifier",
    "connectionstring",
    "connectionuri",
    "dsn",
    "sslkey",
    "clusterkey",
    "agentkey",
    "runnerkey",
    "probekey",
    "ingestionkey",
    "licensekey",
];

/// Keys that hold a fragment but never the secret itself (`NON_SENSITIVE_KEYS`).
const NON_SENSITIVE_KEYS: &[&str] = &[
    "tokencount",
    "tokencounts",
    "tokensused",
    "totaltokens",
    "inputtokens",
    "outputtokens",
    "prompttokens",
    "completiontokens",
    "cachedtokens",
    "reasoningtokens",
    "maxtokens",
    "tokenlimit",
    "tokenusage",
    "tokentype",
    "hastoken",
    "hasaccesstoken",
    "hasrefreshtoken",
    "tokenexpiresat",
    "tokenexpiry",
    "accesstokenexpiresat",
    "refreshtokenexpiresat",
    "expirestokenat",
    "isauthorized",
    "authorizationurl",
    "authorizationendpoint",
    "signatureversion",
    "signaturemethod",
    "ingestionkeyid",
    "telemetryingestionkeyid",
    "registeredwithingestionkeyid",
];

/// Keys whose sensitivity depends on their value (`VALUE_DEPENDENT_KEYS`).
const VALUE_DEPENDENT_KEYS: &[&str] = &["code", "codes"];

/// Keys that are always secret but hold no fragment (`SENSITIVE_EXACT_KEYS`).
const SENSITIVE_EXACT_KEYS: &[&str] = &[
    "pin",
    "totp",
    "mfa",
    "rawid",
    "clientdatajson",
    "authenticatordata",
    "userhandle",
    "challenge",
    "twofactorsecret",
    "parameters",
    "parametervalues",
    "bindparameters",
    "bindvalues",
];

/// A key as the rules compare it (`normalizeLogKey`): lower case, with everything but ASCII
/// letters and digits taken out.
pub fn normalize_log_key(key: &str) -> String {
    key.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect()
}

/// What a key says of its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyClass {
    /// Never a secret.
    Plain,
    /// Always a secret.
    Secret,
    /// A secret when its value looks like one (`code`).
    ByValue,
}

fn classify(key: &str) -> KeyClass {
    let normalized = normalize_log_key(key);
    if normalized.is_empty() || NON_SENSITIVE_KEYS.contains(&normalized.as_str()) {
        KeyClass::Plain
    } else if SENSITIVE_EXACT_KEYS.contains(&normalized.as_str()) {
        KeyClass::Secret
    } else if VALUE_DEPENDENT_KEYS.contains(&normalized.as_str()) {
        KeyClass::ByValue
    } else if SENSITIVE_KEY_FRAGMENTS
        .iter()
        .any(|fragment| normalized.contains(fragment))
    {
        KeyClass::Secret
    } else {
        KeyClass::Plain
    }
}

/// Whether a `code`'s text is a secret rather than an identifier (`looksLikeSecretCode`):
/// anything but a letter followed by letters and digits, shorter than 32 characters.
pub(crate) fn looks_like_secret_code_text(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let mut chars = text.chars();
    let identifier = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric());
    !(identifier && text.len() < 32)
}

/// A key's value as `looksLikeSecretCode` reads it: only a number or text decides anything.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CodeValue<'a> {
    Number(f64),
    Text(&'a str),
    Other,
}

impl<'a> CodeValue<'a> {
    fn of(value: Option<&'a Value>) -> Self {
        match value {
            Some(Value::Number(number)) => number.as_f64().map_or(Self::Other, Self::Number),
            Some(Value::String(text)) => Self::Text(text),
            _ => Self::Other,
        }
    }
}

/// `looksLikeSecretCode`: a number of four digits or more (an HTTP status or an exit code
/// is smaller; a one-time code is not), or text [`looks_like_secret_code_text`] says is one.
fn looks_like_secret_code(value: CodeValue<'_>) -> bool {
    match value {
        CodeValue::Number(n) => n.abs() >= 1000.0,
        CodeValue::Text(text) => looks_like_secret_code_text(text),
        CodeValue::Other => false,
    }
}

/// Whether a value under `key` is kept out of logs (`isSensitiveLogKey`). `value` is the value
/// the key holds, when there is one: a `code` is a secret only when it looks like one.
pub fn is_sensitive_log_key(key: &str, value: Option<&Value>) -> bool {
    is_sensitive_key_for(key, CodeValue::of(value))
}

/// [`is_sensitive_log_key`] of a value as `looksLikeSecretCode` reads it.
pub(crate) fn is_sensitive_key_for(key: &str, value: CodeValue<'_>) -> bool {
    match classify(key) {
        KeyClass::Plain => false,
        KeyClass::Secret => true,
        KeyClass::ByValue => looks_like_secret_code(value),
    }
}

/// A redacted copy of a JSON value (`redactLogValue`): text through [`redact_log_string`],
/// a member whose key [`is_sensitive_log_key`] says so replaced with [`REDACTED`], an object
/// or array nested [`MAX_DEPTH`] deep replaced with [`TRUNCATED`]. A `__proto__` member is
/// left out, as the object Node copies into drops it.
pub fn redact_log_value(value: &Value) -> Value {
    redact_value(value, 0)
}

fn redact_value(value: &Value, depth: usize) -> Value {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(text) => Value::String(redact_log_string(text)),
        Value::Array(_) | Value::Object(_) if depth >= MAX_DEPTH => {
            Value::String(TRUNCATED.to_string())
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_value(item, depth + 1))
                .collect(),
        ),
        Value::Object(members) => {
            let mut redacted = Map::new();
            for (key, member) in members {
                if key == json::PROTO_KEY {
                    continue;
                }
                let kept = if is_sensitive_log_key(key, Some(member)) {
                    Value::String(REDACTED.to_string())
                } else {
                    redact_value(member, depth + 1)
                };
                redacted.insert(key.clone(), kept);
            }
            Value::Object(redacted)
        }
    }
}

/// What a connector client writes of a body a provider answered with (`redactErrorBody`):
/// `JSON.stringify(redactLogValue(JSON.parse(body)))`, the body read and written as
/// JavaScript reads and writes it (members in its order, numbers as its numbers); or
/// [`redact_log_string`] of the body, when it is not JSON.
pub fn redact_error_body(body: &str) -> String {
    match json::parse(body) {
        Some(parsed) => json::stringify(&json::redact(&parsed, 0)),
        None => redact_log_string(body),
    }
}

/// Redacts a possibly multi-line error text with all of Node's [`redact_log_string`]
/// rules BEFORE taking its first non-blank trimmed line and truncating to `max_length`
/// Unicode scalar values (appending `"..."` when truncated).
///
/// Redacting prior to line-splitting ensures multi-line secrets such as PEM private key
/// blocks are completely stripped instead of leaking their opening header line.
pub fn redact_error_summary(error: Option<&str>, max_length: usize, fallback: &str) -> String {
    let Some(raw) = error.filter(|text| !text.trim().is_empty()) else {
        return fallback.to_string();
    };
    let redacted = redact_log_string(raw);
    let first_line = redacted
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(fallback);
    if first_line.chars().count() > max_length {
        let kept: String = first_line.chars().take(max_length).collect();
        format!("{kept}...")
    } else {
        first_line.to_string()
    }
}

/// Produces a redacted single-line summary of a scheduled job error matching Node's
/// `ScheduledJobRuns.describeRunError` (all [`redact_log_string`] rules applied before
/// extracting the first non-blank line, capped at [`DEFAULT_ERROR_SUMMARY_MAX_LENGTH`]).
pub fn describe_run_error(error: Option<&str>) -> String {
    redact_error_summary(
        error,
        DEFAULT_ERROR_SUMMARY_MAX_LENGTH,
        DEFAULT_EMPTY_ERROR_MESSAGE,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_are_compared_without_case_or_separators() {
        assert_eq!(normalize_log_key("X-Api_Key"), "xapikey");
        // JavaScript's toLowerCase: the Kelvin sign is a k, a dotted I an i and a dot.
        assert_eq!(normalize_log_key("to\u{212a}en"), "token");
        assert_eq!(normalize_log_key("\u{130}d"), "id");
    }

    #[test]
    fn a_code_is_secret_by_its_value() {
        assert!(is_sensitive_log_key("code", Some(&json!(123_456))));
        assert!(!is_sensitive_log_key("code", Some(&json!(500))));
        assert!(!is_sensitive_log_key("code", Some(&json!("ECONNREFUSED"))));
        assert!(is_sensitive_log_key("code", Some(&json!("4/0AY0e-g7"))));
        assert!(!is_sensitive_log_key("code", Some(&json!(null))));
        assert!(!is_sensitive_log_key("code", None));
    }

    #[test]
    fn values_are_walked_as_node_walks_them() {
        let value = json!({
            "password": "hunter2",
            "message": "Bearer abcdefgh1",
            "count": 3,
            "ok": true,
            "none": null,
            "__proto__": {"a": 1},
            "list": [{"code": "123456"}, {"code": "ECONNREFUSED"}],
        });
        assert_eq!(
            redact_log_value(&value),
            json!({
                "password": REDACTED,
                "message": "Bearer [REDACTED]",
                "count": 3,
                "ok": true,
                "none": null,
                "list": [{"code": REDACTED}, {"code": "ECONNREFUSED"}],
            })
        );
    }

    #[test]
    fn a_value_too_deep_is_truncated() {
        let mut value = json!("x");
        for _ in 0..=MAX_DEPTH {
            value = json!([value]);
        }
        let mut expected = json!(TRUNCATED);
        for _ in 0..MAX_DEPTH {
            expected = json!([expected]);
        }
        assert_eq!(redact_log_value(&value), expected);
    }

    #[test]
    fn describe_run_error_strips_multiline_pem_and_all_node_rules() {
        // Empty / blank fallback.
        assert_eq!(describe_run_error(None), DEFAULT_EMPTY_ERROR_MESSAGE);
        assert_eq!(describe_run_error(Some("")), DEFAULT_EMPTY_ERROR_MESSAGE);
        assert_eq!(
            describe_run_error(Some(" \n\t\r\n ")),
            DEFAULT_EMPTY_ERROR_MESSAGE
        );

        // Multi-line PEM private key block must be stripped BEFORE line-splitting.
        let pem_begin = concat!("-----BEGIN ", "RSA PRIVATE KEY-----");
        let pem_end = concat!("-----END ", "RSA PRIVATE KEY-----");
        let pem_error = format!("bad key:\n{pem_begin}\nMIIEpAIBAAKCAQEAsecret\n{pem_end}");
        assert_eq!(describe_run_error(Some(&pem_error)), "bad key:");

        let inline_pem =
            format!("load failed: {pem_begin}\nMIIEpAIBAAKCAQEAsecret\n{pem_end}\nnext");
        assert_eq!(
            describe_run_error(Some(&inline_pem)),
            "load failed: [REDACTED]"
        );

        let leading_pem =
            format!("{pem_begin}\nMIIEpAIBAAKCAQEAsecret\n{pem_end}\nconnect refused");
        assert_eq!(describe_run_error(Some(&leading_pem)), "[REDACTED]");

        // Escaped JSON, quoted internal keys, and JSON "code" members (Node-only rules
        // missing from the old 14-rule worker subset).
        let escaped = r#"upstream: {\"password\":\"hunter2\",\"apiKey\":\"secret-value\"}"#;
        assert_eq!(
            describe_run_error(Some(escaped)),
            r#"upstream: {\"password\":\"[REDACTED]\",\"apiKey\":\"[REDACTED]\"}"#
        );

        let quoted_internal = r#"clusterKey="my secret key" and probeKey='another secret'"#;
        assert_eq!(
            describe_run_error(Some(quoted_internal)),
            "clusterKey=[REDACTED] and probeKey=[REDACTED]"
        );

        let secret_code = r#"auth failed: {"code": "123456"}"#;
        assert_eq!(
            describe_run_error(Some(secret_code)),
            r#"auth failed: {"code": "[REDACTED]"}"#
        );

        let error_code = r#"dial failed: {"code": "ECONNREFUSED"}"#;
        assert_eq!(describe_run_error(Some(error_code)), error_code);

        // Leading blank lines skipped; truncation respects Unicode char boundaries.
        let exact = "a".repeat(DEFAULT_ERROR_SUMMARY_MAX_LENGTH);
        assert_eq!(
            describe_run_error(Some(&format!("\n  {exact}\nignored"))),
            exact
        );

        let over = "é".repeat(DEFAULT_ERROR_SUMMARY_MAX_LENGTH + 5);
        let truncated = describe_run_error(Some(&over));
        assert_eq!(
            truncated,
            format!("{}...", "é".repeat(DEFAULT_ERROR_SUMMARY_MAX_LENGTH))
        );
    }
}
