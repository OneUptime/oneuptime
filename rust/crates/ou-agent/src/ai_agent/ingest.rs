//! One request to OneUptime's API for AI agents, and what its answer means to the agent (Node's
//! `IngestClient.ts`). A request never fails: whatever went wrong on the way is an answer too.

use crate::framework::{parse_retry_after, MAX_RETRY_AFTER_SECS, MIN_RETRY_AFTER_SECS};
use crate::otlp::gzip_bytes;
use crate::posture::shown_limit;
use crate::trust::no_tls_with_oneuptime;
use async_trait::async_trait;
use chrono::Utc;
use ou_http_kit::tls_error;
use reqwest::header::{HeaderMap, CONTENT_TYPE, LOCATION, RETRY_AFTER};
use reqwest::Client;
use serde_json::{Map, Value};
use std::time::Duration;
use url::Url;

/// How long OneUptime may take to answer a request it does not hold.
pub(crate) const ANSWER_LIMIT: Duration = Duration::from_secs(30);

/// Most characters of OneUptime's own words the agent repeats.
const MAX_SERVER_MESSAGE_CHARS: usize = 500;

/// What an answer means to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IngestOutcomeKind {
    /// 2xx with a JSON object.
    Ok,
    /// No answer, 408, 429 or 5xx: the same request may be answered later.
    Transient,
    /// 404, 405 or no JSON object: something without this API answered.
    ApiMissing,
    /// 401 or 403 with a JSON object: the key was refused.
    Auth,
    /// A redirect, or any other 4xx.
    Other,
}

/// What came of one request to OneUptime.
#[derive(Debug, Clone)]
pub(crate) struct IngestResponse {
    /// What it means to the agent.
    pub kind: IngestOutcomeKind,
    /// The HTTP status; `None` when nothing answered.
    pub status: Option<u16>,
    /// The JSON object it held, if any.
    pub body: Option<Map<String, Value>>,
    /// What came of it in words for the log, without a key.
    pub message: String,
    /// When OneUptime said to ask again (`retryAfterSeconds`, else `Retry-After`).
    pub retry_after: Option<Duration>,
}

impl IngestResponse {
    /// Nothing usable came back.
    pub(crate) fn unanswered(message: String) -> Self {
        Self {
            kind: IngestOutcomeKind::Transient,
            status: None,
            body: None,
            message,
            retry_after: None,
        }
    }

    /// The field `name` of its body, when that is a string.
    pub(crate) fn text(&self, name: &str) -> Option<&str> {
        self.body.as_ref()?.get(name)?.as_str()
    }

    /// OneUptime's own words, or else what the agent makes of the answer.
    pub(crate) fn said(&self) -> String {
        server_message(self.body.as_ref()).unwrap_or_else(|| self.message.clone())
    }

    /// Whether it refuses the agent's identity, or knows no such API: what a reset agent, and
    /// one of a server that went back to an older version, is told.
    pub(crate) fn is_rejection(&self) -> bool {
        matches!(
            self.kind,
            IngestOutcomeKind::Auth | IngestOutcomeKind::ApiMissing
        )
    }
}

/// OneUptime's `message`, else its `error`, in at most [`MAX_SERVER_MESSAGE_CHARS`] characters.
fn server_message(body: Option<&Map<String, Value>>) -> Option<String> {
    let body = body?;
    let said = ["message", "error"]
        .iter()
        .filter_map(|field| body.get(*field)?.as_str())
        .map(str::trim)
        .find(|said| !said.is_empty())?;
    let mut kept: String = said.chars().take(MAX_SERVER_MESSAGE_CHARS).collect();
    if kept.len() < said.len() {
        kept.push_str("...");
    }
    Some(kept)
}

/// What an HTTP answer means to the agent (`classifyResponse`).
pub(crate) fn classify_ingest_response(
    status: u16,
    content_type: Option<&str>,
    body_text: &str,
    retry_after_header: Option<&str>,
    location: Option<&str>,
) -> IngestResponse {
    let media_type = content_type.and_then(|value| value.split(';').next());
    let media_type = media_type.map(str::trim).filter(|value| !value.is_empty());
    let is_html = media_type.is_some_and(|value| value.to_ascii_lowercase().contains("html"));
    let body = match serde_json::from_str::<Value>(body_text) {
        Ok(Value::Object(body)) if !is_html => Some(body),
        _ => None,
    };
    let asked_in_body = body
        .as_ref()
        .and_then(|body| body.get("retryAfterSeconds")?.as_f64())
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    let retry_after = asked_in_body.or_else(|| {
        parse_retry_after(
            retry_after_header,
            Utc::now(),
            MIN_RETRY_AFTER_SECS,
            MAX_RETRY_AFTER_SECS,
        )
    });
    let said = server_message(body.as_ref());
    let answered = match &said {
        Some(said) => format!("OneUptime answered HTTP {status}: {said}"),
        None => format!("OneUptime answered HTTP {status}"),
    };
    let (kind, message) = match status {
        408 | 429 | 500.. => (IngestOutcomeKind::Transient, answered),
        404 | 405 => (IngestOutcomeKind::ApiMissing, answered),
        300..=399 => {
            let to = location.map_or_else(String::new, |to| format!(" to {to}"));
            (
                IngestOutcomeKind::Other,
                format!("OneUptime answered with a redirect (HTTP {status}{to})."),
            )
        }
        _ if body.is_none() => {
            let found = media_type.unwrap_or("a body");
            (
                IngestOutcomeKind::ApiMissing,
                format!("OneUptime answered HTTP {status} with {found} instead of JSON: something other than the OneUptime API answered (an older OneUptime server, a proxy or a login page)"),
            )
        }
        200..=299 => (IngestOutcomeKind::Ok, format!("HTTP {status}")),
        401 | 403 => (
            IngestOutcomeKind::Auth,
            said.unwrap_or_else(|| format!("HTTP {status}")),
        ),
        _ => (IngestOutcomeKind::Other, answered),
    };
    IngestResponse {
        kind,
        status: Some(status),
        body,
        message,
        retry_after,
    }
}

/// Whether a compressed report was turned down by a server that cannot read one, which says so
/// in several ways (400, 401, 403 or 415): it is worth sending again as it is.
pub(crate) fn refused_gzipped_body(resp: &IngestResponse) -> bool {
    resp.kind == IngestOutcomeKind::Auth || matches!(resp.status, Some(400 | 401 | 403 | 415))
}

/// One request to the agent's API.
#[derive(Debug, Clone)]
pub(crate) struct IngestCall {
    /// Where, after the path of the agent's API: `/heartbeat`.
    pub(crate) path: String,
    pub(crate) body: Value,
    /// How long the answer may take.
    pub(crate) limit: Duration,
    /// Whether the key of the agent's settings goes with it: only to register. Everything after
    /// that names the key OneUptime gave the agent.
    pub(crate) has_settings_key: bool,
    pub(crate) is_compressed: bool,
}

impl IngestCall {
    pub(crate) fn new(path: impl Into<String>, body: Value) -> Self {
        Self {
            path: path.into(),
            body,
            limit: ANSWER_LIMIT,
            has_settings_key: false,
            is_compressed: false,
        }
    }

    pub(crate) fn within(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    pub(crate) fn with_settings_key(mut self) -> Self {
        self.has_settings_key = true;
        self
    }
}

/// The way to OneUptime: over HTTP, or a test's own.
#[async_trait]
pub(crate) trait Ingest: Send + Sync {
    /// Sends one request and says what came of it.
    async fn post(&self, call: IngestCall) -> IngestResponse;
}

/// The API of one kind of AI agent on the operator's OneUptime server.
#[derive(Clone)]
pub(crate) struct IngestClient {
    /// The server, without what a person may have written before its name (`user:password@`).
    shown_url: String,
    /// The server and the path of the agent's API.
    api_url: String,
    settings_key: String,
    user_agent: String,
    /// The setting that holds the server's address, as the log names it.
    url_setting: &'static str,
    http: Client,
}

impl std::fmt::Debug for IngestClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IngestClient")
            .field("shown_url", &self.shown_url)
            .field("settings_key", &"[REDACTED]")
            .field("user_agent", &self.user_agent)
            .finish_non_exhaustive()
    }
}

impl IngestClient {
    /// `http` must not follow redirects: where the server moved to is the operator's to set, and
    /// a request that is sent on may arrive as another one.
    pub(crate) fn new(
        oneuptime_url: &str,
        api_path: &str,
        settings_key: &str,
        user_agent: String,
        url_setting: &'static str,
        http: Client,
    ) -> Self {
        let base = oneuptime_url.trim_end_matches('/');
        Self {
            shown_url: without_login(base),
            api_url: format!("{base}{api_path}"),
            settings_key: settings_key.to_string(),
            user_agent,
            url_setting,
            http,
        }
    }

    /// What went wrong on the way, in words that say what to look at.
    fn unanswered(&self, error: &reqwest::Error, limit: Duration) -> IngestResponse {
        let base = &self.shown_url;
        IngestResponse::unanswered(if error.is_timeout() {
            let limit = shown_limit(limit);
            format!("No answer from OneUptime at {base} within {limit}")
        } else {
            let why = match tls_error(error) {
                Some(reason) => no_tls_with_oneuptime(&reason),
                None => root_cause(error),
            };
            format!("Could not reach OneUptime at {base}: {why}")
        })
    }
}

/// Whether `url` is an address a OneUptime server can have.
pub(crate) fn is_http_address(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}

/// `url` as the log may show it.
pub(crate) fn without_login(url: &str) -> String {
    let Some(mut parsed) = Url::parse(url).ok().filter(Url::has_host) else {
        return url
            .rsplit_once('@')
            .map_or(url, |(_, rest)| rest)
            .to_string();
    };
    let has_login = !parsed.username().is_empty() || parsed.password().is_some();
    if !has_login || parsed.set_username("").is_err() || parsed.set_password(None).is_err() {
        return url.to_string();
    }
    parsed.as_str().trim_end_matches('/').to_string()
}

/// The first cause of `error`, which names what is wrong: "Connection refused", not "error
/// sending request".
fn root_cause(error: &dyn std::error::Error) -> String {
    let mut cause = error;
    while let Some(source) = cause.source() {
        cause = source;
    }
    cause.to_string()
}

#[async_trait]
impl Ingest for IngestClient {
    async fn post(&self, call: IngestCall) -> IngestResponse {
        let plain = call.body.to_string().into_bytes();
        let compressed = if call.is_compressed {
            gzip_bytes(&plain).ok()
        } else {
            None
        };
        let mut request = self
            .http
            .post(format!("{}{}", self.api_url, call.path))
            .timeout(call.limit)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("User-Agent", &self.user_agent);
        if compressed.is_some() {
            request = request.header("Content-Encoding", "gzip");
        }
        if call.has_settings_key {
            request = request.header("x-oneuptime-token", &self.settings_key);
        }
        let response = match request.body(compressed.unwrap_or(plain)).send().await {
            Ok(response) => response,
            Err(error) => return self.unanswered(&error, call.limit),
        };
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        // An answer that ends before its end is none.
        let text = match response.text().await {
            Ok(text) => text,
            Err(error) => return self.unanswered(&error, call.limit),
        };
        let mut answer = classify_ingest_response(
            status,
            header(&headers, CONTENT_TYPE),
            &text,
            header(&headers, RETRY_AFTER),
            header(&headers, LOCATION),
        );
        if (300..400).contains(&status) {
            let hint = format!(" Set {} to the address it redirects to.", self.url_setting);
            answer.message.push_str(&hint);
        }
        answer
    }
}

fn header(headers: &HeaderMap, name: reqwest::header::HeaderName) -> Option<&str> {
    headers.get(name)?.to_str().ok()
}

/// `text` with a full stop, for another sentence to follow.
pub(crate) fn as_sentence(text: &str) -> String {
    if text.ends_with(['.', '!', '?']) {
        text.to_string()
    } else {
        format!("{text}.")
    }
}
