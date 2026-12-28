//! What Test LLM Provider saw on the wire (Node's `LLMProviderExchangeRecorder`, issue #7080).
//!
//! The model client ([`crate::llm::LLMClient`]) reports every HTTP request it sends a provider
//! here, with what came back. Nothing is kept unless a caller asked: only work run inside
//! [`record`] - the Test button's route - collects anything, so a chat turn, an investigation or
//! a background job pays one task-local lookup and keeps nothing.
//!
//! What is kept is safe to show the person testing, who may change the provider anyway:
//!
//! - a header that carries a credential (`Authorization`, `api-key`, `x-api-key`, ...) is masked
//!   to its first and last four characters, and a cookie is `[redacted]`;
//! - a credential in the URL (a password, or a query parameter named like a key or token) is
//!   masked the same way;
//! - every credential value seen in the request's headers is then masked wherever else it
//!   appears - a body, an error, a provider echoing it;
//! - a body is cut at [`LLM_PROVIDER_EXCHANGE_MAX_BODY_LENGTH`] characters, and a test keeps at
//!   most [`LLM_PROVIDER_EXCHANGE_MAX_COUNT`] exchanges.

use http::HeaderMap;
use serde::Serialize;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::time::Instant;
use url::Url;

/// The most exchanges one recording keeps (`LLM_PROVIDER_EXCHANGE_MAX_COUNT`): the rest are
/// dropped.
pub const LLM_PROVIDER_EXCHANGE_MAX_COUNT: usize = 10;

/// The longest a body is kept, in characters of its JSON (`LLM_PROVIDER_EXCHANGE_MAX_BODY_LENGTH`).
pub const LLM_PROVIDER_EXCHANGE_MAX_BODY_LENGTH: usize = 16_000;

/// What a cut body ends with (`LLM_PROVIDER_EXCHANGE_TRUNCATED_SUFFIX`).
pub const LLM_PROVIDER_EXCHANGE_TRUNCATED_SUFFIX: &str =
    "… (cut: the rest was longer than OneUptime shows)";

/// What a cookie, or a URL's password, reads as (`REDACTED`).
pub const REDACTED: &str = "[redacted]";

/// Headers whose value is a credential: masked, so the key can be told apart.
const CREDENTIAL_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "api-key",
    "x-api-key",
    "x-goog-api-key",
    "ocp-apim-subscription-key",
];

/// Headers whose value is nobody's business: replaced outright.
const REDACTED_HEADERS: &[&str] = &["cookie", "set-cookie"];

/// The schemes a credential header's value may start with (`bearer|basic|token`, any case).
const AUTH_SCHEMES: &[&str] = &["bearer", "basic", "token"];

/// A secret shorter than this is not looked for elsewhere: masking it would mask ordinary
/// words too.
const MIN_SECRET_LENGTH: usize = 8;

/// One HTTP request OneUptime sent an LLM provider, and what came back (`LLMProviderExchange`):
/// the request's address, headers and body, then the status, headers and body of the answer - or,
/// when nothing answered, why.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmProviderExchange {
    /// `POST`, or `GET` for the list of models an OpenAI-compatible server serves.
    pub method: String,
    /// The address asked, its credentials masked.
    pub url: String,
    /// The request's headers, masked.
    pub request_headers: BTreeMap<String, String>,
    /// How long the provider took to answer, or to fail.
    pub duration_ms: u64,
    /// The request's body, masked and cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_body: Option<Value>,
    /// The answer's status; absent when the provider never answered (see `error`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    /// The answer's headers, masked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_headers: Option<BTreeMap<String, String>>,
    /// The answer's body, masked and cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_body: Option<Value>,
    /// Why no answer came: unreachable, refused by the egress policy, timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What came back from a provider: its status, headers and body.
#[derive(Debug, Clone, Copy)]
pub struct ExchangeAnswer<'a> {
    /// The answer's HTTP status.
    pub status: u16,
    /// The answer's headers.
    pub headers: &'a HeaderMap,
    /// The answer's body, as received.
    pub body: &'a [u8],
}

/// One request the model client sent, as it reports it (`LLMProviderExchangeCapture`).
#[derive(Debug, Clone, Copy)]
pub struct ExchangeCapture<'a> {
    /// The request's method.
    pub method: &'a str,
    /// The address asked.
    pub url: &'a str,
    /// The request's headers, the provider's key among them.
    pub request_headers: &'a HeaderMap,
    /// The request's body.
    pub request_body: Option<&'a Value>,
    /// What came back, when anything did.
    pub answer: Option<ExchangeAnswer<'a>>,
    /// Why nothing came back, in the words the caller is given.
    pub error: Option<&'a str>,
    /// When the request was sent.
    pub started_at: Instant,
}

tokio::task_local! {
    /// The exchanges the work inside [`record`] made so far.
    static RECORDING: RefCell<Vec<LlmProviderExchange>>;
}

/// Runs `work`, collecting every provider request it makes (`LLMProviderExchangeRecorder.record`).
/// The exchanges are collected whatever `work` answers: a failed test is when they matter most.
pub async fn record<F: Future>(work: F) -> (Vec<LlmProviderExchange>, F::Output) {
    RECORDING
        .scope(RefCell::new(Vec::new()), async move {
            let output = work.await;
            let exchanges = RECORDING
                .try_with(|exchanges| exchanges.take())
                .unwrap_or_default();
            (exchanges, output)
        })
        .await
}

/// Whether the work running now is recorded (`LLMProviderExchangeRecorder.isRecording`).
pub fn is_recording() -> bool {
    RECORDING.try_with(|_| ()).is_ok()
}

/// Called by the model client for each request; keeps nothing outside [`record`]
/// (`LLMProviderExchangeRecorder.capture`).
pub fn capture(data: &ExchangeCapture<'_>) {
    let _ = RECORDING.try_with(|exchanges| {
        let Ok(mut exchanges) = exchanges.try_borrow_mut() else {
            return;
        };
        if exchanges.len() < LLM_PROVIDER_EXCHANGE_MAX_COUNT {
            exchanges.push(to_exchange(data));
        }
    });
}

/// The exchange `data` reports, its secrets masked and its bodies cut
/// (`LLMProviderExchangeRecorder.toExchange`).
pub fn to_exchange(data: &ExchangeCapture<'_>) -> LlmProviderExchange {
    let request_headers = header_values(data.request_headers);
    let secrets = find_secrets(&request_headers);
    let mask = |text: &str| mask_secrets(text, &secrets);

    let mut exchange = LlmProviderExchange {
        method: data.method.to_uppercase(),
        url: mask(&mask_url(data.url)),
        request_headers: mask_headers(&request_headers, &mask),
        duration_ms: u64::try_from(data.started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
        request_body: data.request_body.map(|body| sanitize_json(body, &mask)),
        status_code: None,
        response_headers: None,
        response_body: None,
        error: None,
    };

    if let Some(answer) = data.answer.filter(|answer| answer.status > 0) {
        exchange.status_code = Some(answer.status);
        exchange.response_headers = Some(mask_headers(&header_values(answer.headers), &mask));
        if !answer.body.is_empty() {
            exchange.response_body = Some(sanitize_answer_body(answer.body, &mask));
        }
    }

    if let Some(error) = data.error.filter(|error| !error.is_empty()) {
        exchange.error = Some(mask(error));
    }

    exchange
}

/// A credential shown by its ends only: `sk-p…-key`, or `…` when short
/// (`LLMProviderExchangeRecorder.maskSecret`). A scheme it starts with stays readable.
pub fn mask_secret(value: &str) -> String {
    let trimmed = value.trim();
    if let Some((scheme, credential)) = split_auth_scheme(trimmed) {
        return format!("{scheme} {}", mask_secret(credential));
    }
    let characters: Vec<char> = trimmed.chars().collect();
    if utf16_length(trimmed) < 12 {
        return "…".to_string();
    }
    let start: String = characters.iter().take(4).collect();
    let end: String = characters[characters.len().saturating_sub(4)..]
        .iter()
        .collect();
    format!("{start}…{end}")
}

/// `url` with its password `[redacted]` and each query parameter named like a credential masked
/// (`LLMProviderExchangeRecorder.maskUrl`); an address that cannot be read is left as it is.
pub fn mask_url(url: &str) -> String {
    let Ok(mut parsed) = Url::parse(url) else {
        return url.to_string();
    };
    if parsed
        .password()
        .is_some_and(|password| !password.is_empty())
    {
        // A URL with a password has a host, so this cannot be refused.
        let _ = parsed.set_password(Some(REDACTED));
    }
    let pairs: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
    if pairs
        .iter()
        .any(|(name, _)| is_credential_query_parameter(name))
    {
        let mut masked: Vec<(String, String)> = Vec::with_capacity(pairs.len());
        for (name, value) in pairs {
            if !is_credential_query_parameter(&name) {
                masked.push((name, value));
            } else if !masked.iter().any(|(seen, _)| seen == &name) {
                // `searchParams.set` keeps one parameter of the name, where the first was.
                masked.push((name, mask_secret(&value)));
            }
        }
        parsed.query_pairs_mut().clear().extend_pairs(masked);
    }
    parsed.to_string()
}

/// Whether a query parameter carries a credential
/// (`/^(api[-_]?key|key|token|access[-_]?token|auth|sig|signature|code|secret|password)$/i`).
fn is_credential_query_parameter(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "apikey"
            | "api-key"
            | "api_key"
            | "key"
            | "token"
            | "accesstoken"
            | "access-token"
            | "access_token"
            | "auth"
            | "sig"
            | "signature"
            | "code"
            | "secret"
            | "password"
    )
}

/// `headers` as name and value, several values of one name joined by `, `
/// (`LLMProviderExchangeRecorder.normalizeHeaders`).
fn header_values(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .keys()
        .map(|name| {
            let value = headers
                .get_all(name)
                .iter()
                .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
                .collect::<Vec<_>>()
                .join(", ");
            (name.as_str().to_string(), value)
        })
        .collect()
}

/// Each header masked: a cookie replaced, a credential shown by its ends, and any credential the
/// request carried masked in the rest (`LLMProviderExchangeRecorder.maskHeaders`).
fn mask_headers(
    headers: &[(String, String)],
    mask: &dyn Fn(&str) -> String,
) -> BTreeMap<String, String> {
    headers
        .iter()
        .map(|(name, value)| {
            let lower = name.to_ascii_lowercase();
            let masked = if REDACTED_HEADERS.contains(&lower.as_str()) {
                REDACTED.to_string()
            } else if CREDENTIAL_HEADERS.contains(&lower.as_str()) {
                mask_secret(value)
            } else {
                mask(value)
            };
            (name.clone(), masked)
        })
        .collect()
}

/// The credentials the request's headers carry, each with and without its scheme, longest first
/// so `Bearer sk-...` is masked before `sk-...` (`LLMProviderExchangeRecorder.findSecrets`).
fn find_secrets(headers: &[(String, String)]) -> Vec<String> {
    let mut secrets: Vec<String> = Vec::new();
    for (name, value) in headers {
        if !CREDENTIAL_HEADERS.contains(&name.to_ascii_lowercase().as_str()) || value.is_empty() {
            continue;
        }
        let raw = value.trim().to_string();
        let token = strip_auth_scheme(&raw).to_string();
        for secret in [raw, token] {
            if utf16_length(&secret) >= MIN_SECRET_LENGTH && !secrets.contains(&secret) {
                secrets.push(secret);
            }
        }
    }
    secrets.sort_by_key(|secret| std::cmp::Reverse(utf16_length(secret)));
    secrets
}

/// `text` with each of `secrets` masked wherever it appears
/// (`LLMProviderExchangeRecorder.maskSecrets`).
fn mask_secrets(text: &str, secrets: &[String]) -> String {
    let mut masked = text.to_string();
    for secret in secrets {
        if masked.contains(secret.as_str()) {
            masked = masked.replace(secret.as_str(), &mask_secret(secret));
        }
    }
    masked
}

/// The scheme a credential starts with and the credential after it
/// (`/^(bearer|basic|token)\s+(.+)$/i`).
fn split_auth_scheme(text: &str) -> Option<(&str, &str)> {
    let end = text.find(char::is_whitespace)?;
    let (scheme, rest) = text.split_at(end);
    if !AUTH_SCHEMES
        .iter()
        .any(|known| scheme.eq_ignore_ascii_case(known))
    {
        return None;
    }
    let credential = rest.trim_start();
    let one_line = !credential.contains(['\n', '\r', '\u{2028}', '\u{2029}']);
    (!credential.is_empty() && one_line).then_some((scheme, credential))
}

/// `text` without the scheme it starts with (`raw.replace(/^(bearer|basic|token)\s+/i, "")`).
fn strip_auth_scheme(text: &str) -> &str {
    let Some(end) = text.find(char::is_whitespace) else {
        return text;
    };
    let (scheme, rest) = text.split_at(end);
    if AUTH_SCHEMES
        .iter()
        .any(|known| scheme.eq_ignore_ascii_case(known))
    {
        rest.trim_start()
    } else {
        text
    }
}

/// A JSON body, masked and cut: kept as JSON when it fits, otherwise as the start of its JSON
/// with a note that it was cut (`LLMProviderExchangeRecorder.sanitizeBody`).
fn sanitize_json(body: &Value, mask: &dyn Fn(&str) -> String) -> Value {
    if let Value::String(text) = body {
        return Value::String(cut(&mask(text)));
    }
    let masked = mask(&body.to_string());
    if utf16_length(&masked) > LLM_PROVIDER_EXCHANGE_MAX_BODY_LENGTH {
        return Value::String(cut(&masked));
    }
    // Masking cut through an escape: keep the text.
    serde_json::from_str(&masked).unwrap_or(Value::String(masked))
}

/// An answer's body as the provider's client read it - JSON when it is, its text otherwise -
/// masked and cut.
fn sanitize_answer_body(body: &[u8], mask: &dyn Fn(&str) -> String) -> Value {
    match serde_json::from_slice::<Value>(body) {
        Ok(json) => sanitize_json(&json, mask),
        Err(_) => Value::String(cut(&mask(&String::from_utf8_lossy(body)))),
    }
}

/// `text` cut at [`LLM_PROVIDER_EXCHANGE_MAX_BODY_LENGTH`] characters, saying so
/// (`LLMProviderExchangeRecorder.cut`).
fn cut(text: &str) -> String {
    if utf16_length(text) <= LLM_PROVIDER_EXCHANGE_MAX_BODY_LENGTH {
        return text.to_string();
    }
    let mut units = 0usize;
    let mut end = 0usize;
    for (at, character) in text.char_indices() {
        let width = character.len_utf16();
        if units + width > LLM_PROVIDER_EXCHANGE_MAX_BODY_LENGTH {
            break;
        }
        units += width;
        end = at + character.len_utf8();
    }
    format!(
        "{}{LLM_PROVIDER_EXCHANGE_TRUNCATED_SUFFIX}",
        text.get(..end).unwrap_or_default()
    )
}

/// A text's length as Node counts it (UTF-16 code units).
fn utf16_length(text: &str) -> usize {
    text.encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;
    use serde_json::json;

    #[test]
    fn a_secret_is_shown_by_its_ends() {
        assert_eq!(mask_secret("sk-proj-1234567890abcd"), "sk-p…abcd");
        assert_eq!(
            mask_secret("Bearer sk-proj-1234567890abcd"),
            "Bearer sk-p…abcd"
        );
        assert_eq!(mask_secret("bearer   short"), "bearer …");
        assert_eq!(mask_secret("short-key"), "…");
        assert_eq!(mask_secret("  sk-proj-1234567890abcd  "), "sk-p…abcd");
    }

    #[test]
    fn a_url_keeps_no_credential() {
        assert_eq!(
            mask_url("https://user:hunter2@llm.example/v1?api-key=0123456789abcdef&model=x"),
            "https://user:%5Bredacted%5D@llm.example/v1?api-key=0123%E2%80%A6cdef&model=x"
        );
        // An address without credentials is left as it was.
        assert_eq!(
            mask_url("https://llm.example/v1/chat/completions?api-version=2024-10-21"),
            "https://llm.example/v1/chat/completions?api-version=2024-10-21"
        );
        assert_eq!(mask_url("not a url"), "not a url");
    }

    #[test]
    fn credentials_are_masked_wherever_they_appear() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_static("Bearer sk-proj-1234567890abcd"),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        headers.insert("cookie", HeaderValue::from_static("session=1"));
        let mut answer_headers = HeaderMap::new();
        answer_headers.insert("x-request-id", HeaderValue::from_static("req-1"));
        let body = json!({"model": "gpt-4o", "note": "key sk-proj-1234567890abcd"});
        let answered =
            br#"{"error":{"message":"Incorrect API key provided: sk-proj-1234567890abcd"}}"#;
        let exchange = to_exchange(&ExchangeCapture {
            method: "post",
            url: "https://llm.example/v1/chat/completions",
            request_headers: &headers,
            request_body: Some(&body),
            answer: Some(ExchangeAnswer {
                status: 401,
                headers: &answer_headers,
                body: answered,
            }),
            error: None,
            started_at: Instant::now(),
        });
        assert_eq!(exchange.method, "POST");
        assert_eq!(
            exchange
                .request_headers
                .get("authorization")
                .map(String::as_str),
            Some("Bearer sk-p…abcd")
        );
        assert_eq!(
            exchange.request_headers.get("cookie").map(String::as_str),
            Some(REDACTED)
        );
        assert_eq!(
            exchange.request_body,
            Some(json!({"model": "gpt-4o", "note": "key sk-p…abcd"}))
        );
        assert_eq!(exchange.status_code, Some(401));
        assert_eq!(
            exchange.response_body,
            Some(json!({"error": {"message": "Incorrect API key provided: sk-p…abcd"}}))
        );
        assert_eq!(
            exchange
                .response_headers
                .as_ref()
                .and_then(|headers| headers.get("x-request-id"))
                .map(String::as_str),
            Some("req-1")
        );
        assert_eq!(exchange.error, None);
    }

    #[test]
    fn an_unanswered_request_says_why() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            HeaderValue::from_static("sk-ant-0123456789abcdef"),
        );
        let exchange = to_exchange(&ExchangeCapture {
            method: "POST",
            url: "https://llm.example/v1/messages",
            request_headers: &headers,
            request_body: None,
            answer: None,
            error: Some("Anthropic did not answer within 30 seconds (sk-ant-0123456789abcdef)."),
            started_at: Instant::now(),
        });
        assert_eq!(exchange.status_code, None);
        assert_eq!(exchange.response_headers, None);
        assert_eq!(
            exchange.error.as_deref(),
            Some("Anthropic did not answer within 30 seconds (sk-a…cdef).")
        );
        let wire = serde_json::to_value(&exchange).unwrap_or_default();
        assert_eq!(wire["requestHeaders"]["x-api-key"], json!("sk-a…cdef"));
        assert!(wire.get("statusCode").is_none() && wire.get("requestBody").is_none());
    }

    #[test]
    fn a_long_body_is_cut_and_says_so() {
        let long = "a".repeat(LLM_PROVIDER_EXCHANGE_MAX_BODY_LENGTH + 10);
        let cut_text = cut(&long);
        assert!(cut_text.ends_with(LLM_PROVIDER_EXCHANGE_TRUNCATED_SUFFIX));
        assert_eq!(
            cut_text.chars().count(),
            LLM_PROVIDER_EXCHANGE_MAX_BODY_LENGTH
                + LLM_PROVIDER_EXCHANGE_TRUNCATED_SUFFIX.chars().count()
        );
        let body = json!({ "text": long });
        let kept = sanitize_json(&body, &|text: &str| text.to_string());
        let kept = kept.as_str().unwrap_or_default();
        assert!(kept.starts_with("{\"text\":\"aaa"), "{kept}");
        assert!(kept.ends_with(LLM_PROVIDER_EXCHANGE_TRUNCATED_SUFFIX));
        // A body that is not JSON is kept as its text.
        assert_eq!(
            sanitize_answer_body(b"upstream connect error", &|text: &str| text.to_string()),
            json!("upstream connect error")
        );
    }

    #[tokio::test]
    async fn only_recorded_work_keeps_exchanges() {
        let headers = HeaderMap::new();
        let report = |url: &'static str| {
            capture(&ExchangeCapture {
                method: "POST",
                url,
                request_headers: &headers,
                request_body: None,
                answer: None,
                error: Some("refused"),
                started_at: Instant::now(),
            });
        };
        assert!(!is_recording());
        report("https://llm.example/outside");
        let (exchanges, answer) = record(async {
            assert!(is_recording());
            for _ in 0..(LLM_PROVIDER_EXCHANGE_MAX_COUNT + 3) {
                report("https://llm.example/inside");
            }
            "done"
        })
        .await;
        assert_eq!(answer, "done");
        assert_eq!(exchanges.len(), LLM_PROVIDER_EXCHANGE_MAX_COUNT);
        assert!(exchanges
            .iter()
            .all(|exchange| exchange.url == "https://llm.example/inside"));
        let (none, ()) = record(async {}).await;
        assert!(none.is_empty());
    }
}
