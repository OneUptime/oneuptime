//! A Google Cloud service account's key, and the token it is exchanged for: what the Google
//! Workspace and Google SecOps connectors sign in with, and OneUptime AI's Vertex AI connection
//! (<https://developers.google.com/identity/protocols/oauth2/service-account>).

use crate::transport::HttpRequest;
use crate::ConnectorError;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use http::Method;
use ou_security::log_parsers::js::{
    is_js_whitespace, js_len, js_number_to_string, js_prefix, js_trim,
};
use ou_security::log_parsers::json::{self as js_json, JsValue};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::PrivateKeyDer;
use serde_json::{json, Value};
use std::fmt;
use std::time::Duration;
use url::Url;

/// Google gives a token for an hour at most.
const LIFETIME_SECONDS: i64 = 3600;
/// Signed this far in the past, so a clock that is fast here is not "not valid yet" there.
const CLOCK_SKEW_SECONDS: i64 = 60;
const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

/// A service account's key.
pub struct ServiceAccount {
    /// The account, which is no secret.
    pub email: String,
    key: RsaKeyPair,
    /// The key as it was pasted, to take out of what is said.
    pub private_key: String,
    /// Where its assertions are exchanged: always one of Google's.
    pub token_uri: String,
}

impl fmt::Debug for ServiceAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceAccount")
            .field("email", &self.email)
            .finish_non_exhaustive()
    }
}

fn refused(why: &str) -> ConnectorError {
    ConnectorError::new(format!("Service account JSON {why}"))
}

/// Whether an assertion may be sent to `uri`: it is as good as the key for an hour, and a key's
/// file could name anyone.
fn is_of_google(uri: &Url) -> bool {
    let host = uri.host_str().unwrap_or("");
    uri.scheme() == "https"
        && uri.username().is_empty()
        && (host == "accounts.google.com" || host.ends_with(".googleapis.com"))
}

impl ServiceAccount {
    /// The key in `json`, as Google Cloud gives it.
    ///
    /// # Errors
    ///
    /// What the pasted file is missing, for the person who pasted it.
    pub fn read(json: &str) -> Result<Self, ConnectorError> {
        let file: Value = serde_json::from_str(json).map_err(|_| refused("is not valid JSON."))?;
        let Value::Object(file) = file else {
            return Err(refused("must be a JSON object."));
        };
        let text = |key: &str| file.get(key).and_then(Value::as_str);
        let (Some(email), Some(private_key)) = (text("client_email"), text("private_key")) else {
            return Err(refused(
                "must contain client_email and private_key as strings.",
            ));
        };
        if email.is_empty() || private_key.is_empty() {
            return Err(refused("must contain client_email and private_key."));
        }
        let token_uri = text("token_uri")
            .filter(|uri| !uri.is_empty())
            .unwrap_or(TOKEN_URI);
        let uri = Url::parse(token_uri)
            .map_err(|_| refused("token_uri must be an absolute https URL."))?;
        if !is_of_google(&uri) {
            return Err(refused("token_uri must be an https URL on a Google host such as https://oauth2.googleapis.com/token."));
        }
        let key = rsa_key(private_key).ok_or_else(|| refused("private_key is not a readable PEM private key. Check that newlines are real newlines and the key is not encrypted."))?;
        Ok(Self {
            email: email.to_owned(),
            key,
            private_key: private_key.to_owned(),
            token_uri: uri.into(),
        })
    }

    /// Signs a Google OAuth2 service-account JWT assertion for `scope` (and `subject`, if set).
    ///
    /// # Errors
    ///
    /// When the key cannot sign.
    pub fn sign_assertion(
        &self,
        scope: &str,
        subject: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<String, ConnectorError> {
        let issued = now.timestamp() - CLOCK_SKEW_SECONDS;
        let mut claims = json!({
            "iss": self.email,
            "scope": scope,
            "aud": self.token_uri,
            "iat": issued,
            "exp": issued + LIFETIME_SECONDS,
        });
        if let Some(subject) = subject {
            claims["sub"] = subject.into();
        }
        let encoded = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let signed = format!(
            "{}.{}",
            encoded(&json!({ "alg": "RS256", "typ": "JWT" })),
            encoded(&claims)
        );
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                signed.as_bytes(),
                &mut signature,
            )
            .map_err(|_| refused("private_key could not sign the sign-in."))?;
        Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }

    /// The assertion that asks for `scope`, acting as `subject` when one is named, and the
    /// request that exchanges it for a token.
    ///
    /// # Errors
    ///
    /// When the key cannot sign.
    pub fn exchange(
        &self,
        scope: &str,
        subject: Option<&str>,
        now: DateTime<Utc>,
        timeout: Duration,
    ) -> Result<(String, HttpRequest), ConnectorError> {
        let assertion = self.sign_assertion(scope, subject, now)?;
        let request = HttpRequest::new(Method::POST, &self.token_uri, timeout)
            .header("Accept", "application/json")
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", &assertion),
            ]);
        Ok((assertion, request))
    }
}

/// What a refused sign-in was doing, as a failure says "while ..." (`GOOGLE_SIGN_IN_OPERATION`).
const SIGN_IN_OPERATION: &str = "signing in";
/// The most of Google's own words a failure quotes (`MAX_PROVIDER_MESSAGE_LENGTH`).
const MAX_PROVIDER_MESSAGE_LENGTH: usize = 130;
/// What a credential in Google's words becomes (`REDACTED_IN_ANSWER`).
const REDACTED_IN_ANSWER: &str = "****";
/// Google's codes for a sign-in it refused, rather than one it could not answer
/// (`GOOGLE_REFUSING_ERROR_CODES`).
const REFUSING_CODES: [&str; 8] = [
    "invalid_grant",
    "invalid_client",
    "unauthorized_client",
    "disabled_client",
    "deleted_client",
    "access_denied",
    "admin_policy_enforced",
    "org_internal",
];

/// What `provider`'s sign-in as `email` that Google answered with `status` and `body` says
/// (`describeGoogleSignInFailure`, `describeFailedAnswer`): who was refused, Google's code and its
/// own words, then what to do; `secrets` taken out of them.
pub fn describe_sign_in_failure(
    provider: &str,
    email: &str,
    status: u16,
    body: &str,
    secrets: &[&str],
) -> String {
    let (code, description) = sign_in_answer(body);
    let email = js_trim(email);
    let who = if email.is_empty() {
        "the service account".to_owned()
    } else {
        format!("the service account {email}")
    };
    let is_refusal = code
        .as_deref()
        .is_some_and(|code| REFUSING_CODES.contains(&code))
        || matches!(status, 401 | 403);
    let redacted = redact_answer(fit_words(&description), secrets);
    let said = as_sentence(js_prefix(&redacted, MAX_PROVIDER_MESSAGE_LENGTH));
    let head = match (&code, is_refusal) {
        (Some(code), true) => format!("{provider} refused {who} ({status}, {code})"),
        (None, true) => format!("{provider} refused {who} ({status})"),
        (Some(code), false) => format!("{provider} answered {status} ({code})"),
        (None, false) => format!("{provider} answered {status}"),
    };
    let tail = if !said.is_empty() {
        format!(": {said}")
    } else if is_refusal {
        ".".to_owned()
    } else {
        ", with no error message.".to_owned()
    };
    let read = format!("{head} while {SIGN_IN_OPERATION}{tail}");
    match sign_in_advice(code.as_deref(), &description) {
        Some(advice) if is_refusal => format!("{read} {advice}"),
        _ => read,
    }
}

/// Google's code and its words of a sign-in it refused (`readGoogleSignInAnswer`): the token
/// endpoint's `{"error": "invalid_grant", "error_description": ...}`, or an API's
/// `{"error": {"status": ..., "message": ...}}`.
fn sign_in_answer(body: &str) -> (Option<String>, String) {
    let text = js_trim(body);
    let parsed = if text.is_empty() {
        None
    } else {
        js_json::parse(text)
    };
    let Some(JsValue::Object(answer)) = parsed else {
        return (None, body_text(text));
    };
    let text_of = |value: Option<&JsValue>| match value {
        Some(JsValue::String(text)) => js_trim(text).to_owned(),
        _ => String::new(),
    };
    match answer.get("error") {
        Some(code @ JsValue::String(_)) => (
            error_code(Some(code)),
            body_text(&text_of(answer.get("error_description"))),
        ),
        other => {
            let error = match other {
                Some(JsValue::Object(error)) => Some(error),
                _ => None,
            };
            (
                error_code(error.and_then(|error| error.get("status"))),
                body_text(&text_of(error.and_then(|error| error.get("message")))),
            )
        }
    }
}

/// A code a provider names its error with, when it reads as one (`readErrorCode`).
fn error_code(value: Option<&JsValue>) -> Option<String> {
    let code = match value {
        Some(JsValue::String(text)) => js_trim(text).to_owned(),
        Some(JsValue::Number(number)) if number.is_finite() => js_number_to_string(*number),
        _ => return None,
    };
    let is_code = (1..=60).contains(&code.len())
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'));
    is_code.then_some(code)
}

/// What to do about a refusal, where Google's code says (`getGoogleSignInAdvice`).
fn sign_in_advice(code: Option<&str>, description: &str) -> Option<&'static str> {
    match code? {
        // Google refuses an assertion whose times are not "in a reasonable timeframe".
        "invalid_grant" => Some(if names_clock(description) {
            "The clock of the server OneUptime runs on may be off: check that it keeps the right time."
        } else {
            "The key may have been deleted or disabled, or may have expired: create a new key and save it again."
        }),
        "disabled_client" => Some("The service account or its key is disabled: enable it under IAM & Admin > Service Accounts, or create a new key and save it again."),
        "deleted_client" => Some("The service account was deleted: restore it within 30 days of its deletion, or create a new one and save its key."),
        _ => None,
    }
}

/// Whether Google's words blame the assertion's times (`/timeframe|\biat\b|\bexp\b/i`).
fn names_clock(description: &str) -> bool {
    let lower = description.to_ascii_lowercase();
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let has_word = |word: &str| {
        lower.match_indices(word).any(|(at, _)| {
            let before = at.checked_sub(1).and_then(|i| lower.as_bytes().get(i));
            let after = lower.as_bytes().get(at + word.len());
            !before.is_some_and(|byte| is_word(*byte)) && !after.is_some_and(|byte| is_word(*byte))
        })
    };
    lower.contains("timeframe") || has_word("iat") || has_word("exp")
}

/// Google's words, cut at the last sentence that fits (`fitGoogleWords`).
fn fit_words(text: &str) -> &str {
    if js_len(text) <= MAX_PROVIDER_MESSAGE_LENGTH {
        return text;
    }
    match js_prefix(text, MAX_PROVIDER_MESSAGE_LENGTH).rfind(". ") {
        Some(end) if end > 0 => text.get(..=end).unwrap_or(text),
        _ => text,
    }
}

/// `text` as a sentence: ending in a full stop unless it ends in one already (`asSentence`).
fn as_sentence(text: &str) -> String {
    let trimmed = js_trim(text);
    if trimmed.is_empty() || trimmed.ends_with(['.', '!', '?']) {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.")
    }
}

/// The first line of what a body said, or the words of an HTML page (`readBodyText`).
fn body_text(text: &str) -> String {
    let trimmed = js_trim(text);
    let lower = trimmed.to_ascii_lowercase();
    let is_page = ["<!doctype", "<html", "<head", "<body", "<?xml"]
        .iter()
        .any(|start| lower.starts_with(start));
    if !is_page {
        return js_trim(trimmed.split('\n').next().unwrap_or("")).to_owned();
    }
    let title = lower.find("<title").and_then(|open| {
        let start = open + lower[open..].find('>')? + 1;
        let end = start + lower[start..].find("</title>")?;
        trimmed.get(start..end)
    });
    let words = match title {
        Some(title) => title.to_owned(),
        None => {
            let mut words = String::new();
            let mut rest = trimmed;
            while let Some(open) = rest.find('<') {
                let tag = rest[open..].to_ascii_lowercase();
                // What a script or a style holds is never read.
                let hidden = ["script", "style"].into_iter().find_map(|name| {
                    let named = tag.strip_prefix('<')?.strip_prefix(name)?;
                    named
                        .starts_with(|c: char| c == '>' || is_js_whitespace(c))
                        .then(|| {
                            tag.find(&format!("</{name}>"))
                                .map(|end| end + name.len() + 3)
                        })?
                });
                // A `<` that opens no tag is a word like any other.
                let Some(skip) = hidden.or_else(|| tag.find('>').map(|end| end + 1)) else {
                    break;
                };
                words.push_str(&rest[..open]);
                words.push(' ');
                rest = &rest[open + skip..];
            }
            words.push_str(rest);
            words
        }
    };
    let decoded = [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ]
    .into_iter()
    .fold(words, |words, (entity, character)| {
        replace_ignoring_case(&words, entity, character)
    });
    decoded
        .split(is_js_whitespace)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text` with every `from`, whatever its ASCII case, as `to`.
fn replace_ignoring_case(text: &str, from: &str, to: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut replaced = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(found) = lower[at..].find(from) {
        replaced.push_str(&text[at..at + found]);
        replaced.push_str(to);
        at += found + from.len();
    }
    replaced.push_str(&text[at..]);
    replaced
}

/// Google's words without a bearer token, a JSON web token or any of `secrets`
/// (`redactAnswer`).
fn redact_answer(text: &str, secrets: &[&str]) -> String {
    let mut redacted = without_jwts(&without_bearer_tokens(text));
    for secret in secrets {
        if js_len(secret) >= 3 {
            redacted = redacted.replace(secret, REDACTED_IN_ANSWER);
        }
    }
    redacted
}

/// `/Bearer\s+[A-Za-z0-9\-._~+/]+=*/gi` as `Bearer ****`.
fn without_bearer_tokens(text: &str) -> String {
    let is_token = |c: char| c.is_ascii_alphanumeric() || "-._~+/".contains(c);
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(at) = lower.find("bearer") else {
            break;
        };
        let after = &rest[at + 6..];
        let spaced = after.trim_start_matches(is_js_whitespace);
        let token = spaced.trim_start_matches(is_token);
        let padded = token.trim_start_matches('=');
        if spaced.len() < after.len() && token.len() < spaced.len() {
            kept.push_str(&rest[..at]);
            kept.push_str("Bearer ");
            kept.push_str(REDACTED_IN_ANSWER);
            rest = padded;
        } else {
            kept.push_str(&rest[..at + 6]);
            rest = after;
        }
    }
    kept.push_str(rest);
    kept
}

/// A JSON web token - three dotted parts, the first starting `eyJ` - as `****`, what runs into its
/// start kept (`JSON_WEB_TOKEN`).
fn without_jwts(text: &str) -> String {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        // A run of the characters a token is made of, whole.
        let run_start = rest.find(is_part).unwrap_or(rest.len());
        kept.push_str(&rest[..run_start]);
        rest = &rest[run_start..];
        let run_end = rest.find(|c: char| !is_part(c)).unwrap_or(rest.len());
        let token = rest[..run_end].find("eyJ").and_then(|start| {
            let first = &rest[start..run_end];
            let part = |text: &'_ str| text.find(|c: char| !is_part(c)).unwrap_or(text.len());
            let after_first = &rest[run_end..];
            let second = after_first.strip_prefix('.')?;
            let second_len = part(second);
            let third = second[second_len..].strip_prefix('.')?;
            let third_len = part(third);
            let long_enough = first.len() >= 7 && second_len >= 4 && third_len >= 4;
            long_enough.then_some((start, run_end + 1 + second_len + 1 + third_len))
        });
        match token {
            Some((start, end)) => {
                kept.push_str(&rest[..start]);
                kept.push_str(REDACTED_IN_ANSWER);
                rest = &rest[end..];
            }
            None => {
                kept.push_str(&rest[..run_end]);
                rest = &rest[run_end..];
            }
        }
    }
    kept
}

fn rsa_key(pem: &str) -> Option<RsaKeyPair> {
    match PrivateKeyDer::from_pem_slice(pem.as_bytes()).ok()? {
        PrivateKeyDer::Pkcs8(der) => RsaKeyPair::from_pkcs8(der.secret_pkcs8_der()).ok(),
        PrivateKeyDer::Pkcs1(der) => RsaKeyPair::from_der(der.secret_pkcs1_der()).ok(),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use aws_lc_rs::encoding::{AsDer as _, Pkcs8V1Der};
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::{KeyPair as _, UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
    use base64::engine::general_purpose::STANDARD;

    /// A key made for a test, as PEM, with its pair.
    fn made_key() -> Option<(RsaKeyPair, String)> {
        let pair = RsaKeyPair::generate(KeySize::Rsa2048).ok()?;
        let der: Pkcs8V1Der<'_> = pair.as_der().ok()?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            STANDARD.encode(der.as_ref())
        );
        Some((pair, pem))
    }

    pub(crate) fn test_service_account_key() -> String {
        let pem = made_key().map(|(_, pem)| pem).unwrap_or_default();
        json!({ "client_email": "reader@acme.iam.gserviceaccount.com", "private_key": pem })
            .to_string()
    }

    #[test]
    fn an_assertion_is_signed_by_the_key_and_names_who_it_acts_as() -> Result<(), String> {
        let (pair, pem) = made_key().ok_or("no RSA key could be made for the test")?;
        let file =
            json!({ "client_email": "reader@acme.iam.gserviceaccount.com", "private_key": pem });
        let account = ServiceAccount::read(&file.to_string());
        let now = DateTime::from_timestamp(1_789_207_200, 0).unwrap_or_default();
        let exchanged = account.and_then(|account| {
            account.exchange(
                "scope",
                Some("admin@acme.example"),
                now,
                Duration::from_secs(5),
            )
        });
        let assertion = exchanged
            .map(|(assertion, _)| assertion)
            .unwrap_or_default();
        let parts: Vec<&str> = assertion.split('.').collect();
        let [header, claims, signature] = parts.as_slice() else {
            return Err(format!("not a signed JWT: {assertion:?}"));
        };
        let decoded = |part: &str| {
            let bytes = URL_SAFE_NO_PAD.decode(part).unwrap_or_default();
            serde_json::from_slice::<Value>(&bytes).unwrap_or_default()
        };
        assert_eq!(decoded(header), json!({ "alg": "RS256", "typ": "JWT" }));
        assert_eq!(
            decoded(claims),
            json!({
                "iss": "reader@acme.iam.gserviceaccount.com", "sub": "admin@acme.example",
                "scope": "scope", "aud": TOKEN_URI,
                "iat": 1_789_207_140, "exp": 1_789_210_740
            })
        );
        let signature = URL_SAFE_NO_PAD.decode(signature).unwrap_or_default();
        let verified =
            UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, pair.public_key().as_ref())
                .verify(format!("{header}.{claims}").as_bytes(), &signature);
        assert!(verified.is_ok());
        Ok(())
    }

    #[test]
    fn a_pasted_key_says_what_it_is_missing_and_never_goes_anywhere_but_google() {
        let pem = made_key().map(|(_, pem)| pem).unwrap_or_default();
        let with = |uri: &str| {
            json!({ "client_email": "a@b", "private_key": pem, "token_uri": uri }).to_string()
        };
        for (json, why) in [
            ("{".to_owned(), "Service account JSON is not valid JSON."),
            ("[]".to_owned(), "Service account JSON must be a JSON object."),
            (json!({ "client_email": {}, "private_key": "x" }).to_string(), "Service account JSON must contain client_email and private_key as strings."),
            (json!({ "client_email": "", "private_key": "x" }).to_string(), "Service account JSON must contain client_email and private_key."),
            (json!({ "client_email": "a@b", "private_key": "x" }).to_string(), "Service account JSON private_key is not a readable PEM private key. Check that newlines are real newlines and the key is not encrypted."),
            (with("token"), "Service account JSON token_uri must be an absolute https URL."),
            (with("http://oauth2.googleapis.com/token"), "Service account JSON token_uri must be an https URL on a Google host such as https://oauth2.googleapis.com/token."),
            (with("https://googleapis.com.evil.example/token"), "Service account JSON token_uri must be an https URL on a Google host such as https://oauth2.googleapis.com/token."),
            (with("https://evil.example/?.googleapis.com"), "Service account JSON token_uri must be an https URL on a Google host such as https://oauth2.googleapis.com/token."),
        ] {
            let said = ServiceAccount::read(&json).err().map(|error| error.to_string());
            assert_eq!(said.as_deref(), Some(why));
        }
        assert!(ServiceAccount::read(&with("https://oauth2.googleapis.com/token")).is_ok());
    }
}
