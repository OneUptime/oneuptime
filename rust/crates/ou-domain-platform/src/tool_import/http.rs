//! The only way an import talks to another tool (`ToolImportHttpClient`).
//!
//! Every request an adapter makes goes through a [`ToolImportHttpClient`]:
//! it only calls the tool's own hosts (fixed in the catalog, or the one
//! address a person gave), keeps the tool's pace, backs off when the tool
//! says to slow down, counts requests against the read's budget and
//! deadline, and never lets the key out (it travels in a header only, and
//! every message built from an answer has it cut out). The transport is
//! injected: [`CatalogTransport`] in production, a local fake server in the
//! tests, so no test calls a real tool.

use super::types::{TOOL_IMPORT_MAX_RESPONSE_BYTES, TOOL_IMPORT_REQUEST_TIMEOUT_MS};
use async_trait::async_trait;
use http::{HeaderMap, HeaderName, HeaderValue, Method};
#[cfg(any(test, feature = "testkit"))]
use ou_http_kit::client::send_pinned_request_direct;
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::proxy::{routes_domain_through_outbound_proxy, send_through_outbound_proxy};
#[cfg(any(test, feature = "testkit"))]
use ou_http_kit::ssrf::AllowlistEntry;
use ou_http_kit::ssrf::SsrfPolicy;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// Tries for one request: answers saying "slow down".
pub const TOOL_IMPORT_MAX_RATE_LIMIT_RETRIES: u32 = 8;
/// Tries for one request: other failures.
pub const TOOL_IMPORT_MAX_FAILURE_RETRIES: u32 = 3;
/// The wait after the first 429 with no hint, doubled each time up to the cap.
pub const TOOL_IMPORT_FIRST_BACKOFF_MS: i64 = 2000;
/// The longest single wait.
pub const TOOL_IMPORT_MAX_BACKOFF_MS: i64 = 60 * 1000;
/// The least a wait the tool asked for is.
pub const TOOL_IMPORT_MIN_HINTED_WAIT_MS: i64 = 250;
const MAX_MESSAGE_EXCERPT_LENGTH: usize = 300;

/// What went wrong with a request (`ToolImportHttpErrorKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpErrorKind {
    /// The key was refused.
    Unauthorized,
    /// The key may not read this.
    Forbidden,
    /// Not there.
    NotFound,
    /// The tool kept saying to slow down.
    RateLimited,
    /// The tool kept failing (5xx) or could not be reached.
    Unavailable,
    /// The tool refused the request for another reason (4xx).
    Rejected,
    /// The answer was not what its documentation says.
    BadResponse,
    /// The read used all its requests or its time.
    BudgetExhausted,
}

/// A request that failed, with a message for the person (`ToolImportHttpError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpError {
    /// What went wrong.
    pub kind: HttpErrorKind,
    /// The person's words for it, the key cut out.
    pub message: String,
    /// The answer's status, when there was one.
    pub status: Option<u16>,
}

/// Why a read stopped: a request that failed, or a reason the adapter gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// A request failed.
    Http(HttpError),
    /// The read cannot go on (`ToolImportReadError`).
    Read(String),
}

impl ReadError {
    /// The message for the person.
    pub fn message(&self) -> &str {
        match self {
            Self::Http(error) => &error.message,
            Self::Read(message) => message,
        }
    }
}

impl From<HttpError> for ReadError {
    fn from(error: HttpError) -> Self {
        Self::Http(error)
    }
}

/// One GET (`ToolImportHttpRequest`).
#[derive(Clone)]
pub struct HttpRequest {
    /// The whole URL.
    pub url: String,
    /// Its headers: the person's key among them.
    pub headers: Vec<(String, String)>,
    /// How long it may take.
    pub timeout_ms: u64,
}

/// The request without its headers' values: one of them carries the key.
impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("HttpRequest")
            .field("url", &self.url)
            .field("headers", &names)
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

/// The answer to it (`ToolImportHttpResponse`).
#[derive(Debug, Clone)]
pub struct HttpResponse {
    /// The status.
    pub status: u16,
    /// Lowercased header names.
    pub headers: HashMap<String, String>,
    /// The body as JSON, or none when it is not JSON.
    pub body_json: Option<Value>,
}

/// Why a transport sent nothing back.
#[derive(Debug, Clone)]
pub enum TransportError {
    /// It refused the request: passed on as it is, never retried.
    Refused(HttpError),
    /// It could not reach the tool: tried again a few times.
    Failed(String),
}

/// How a request reaches the tool (`ToolImportTransport`).
#[async_trait]
pub trait ToolImportTransport: Send + Sync + fmt::Debug {
    /// Sends `request` and hands back the answer as it is.
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError>;
}

/// The clock and the waits of a read, so a test needs no real time.
#[async_trait]
pub trait Pacer: Send + Sync + fmt::Debug {
    /// Now, in epoch milliseconds.
    fn now_ms(&self) -> i64;
    /// Waits `ms` milliseconds.
    async fn sleep(&self, ms: u64);
}

/// Real time.
#[derive(Debug, Default)]
pub struct RealPacer;

#[async_trait]
impl Pacer for RealPacer {
    fn now_ms(&self) -> i64 {
        chrono::Utc::now().timestamp_millis()
    }

    async fn sleep(&self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
}

/// What a client is built from (`ToolImportHttpClientOptions`).
#[derive(Clone)]
pub struct ClientOptions {
    /// The tool's name, for messages.
    pub tool_name: String,
    /// `https://<host>` (or the address a person gave).
    pub base_url: String,
    /// A path every request goes under ("" for none).
    pub base_path: String,
    /// Whether the base URL may be plain http.
    pub allow_http: bool,
    /// The only hosts called.
    pub allowed_hosts: Vec<String>,
    /// The least time between two requests.
    pub min_request_interval_ms: u64,
    /// Sent with every request: the key's header.
    pub headers: Vec<(String, String)>,
    /// Cut out of any message.
    pub secrets: Vec<String>,
    /// The most requests.
    pub max_requests: u32,
    /// Epoch ms the read must finish by.
    pub deadline_at_ms: i64,
    /// How long one request may take.
    pub request_timeout_ms: u64,
}

impl fmt::Debug for ClientOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientOptions")
            .field("tool_name", &self.tool_name)
            .field("base_url", &self.base_url)
            .field("base_path", &self.base_path)
            .field("allowed_hosts", &self.allowed_hosts)
            .finish_non_exhaustive()
    }
}

/// `API_PATH`: from the root, of the characters a path and an escaped id are made of.
fn is_api_path(path: &str) -> bool {
    path.starts_with('/')
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~' | '%' | '/'))
}

/// The client every adapter reads through.
#[derive(Debug)]
pub struct ToolImportHttpClient {
    options: ClientOptions,
    transport: Arc<dyn ToolImportTransport>,
    pacer: Arc<dyn Pacer>,
    request_count: u32,
    last_request_at: Option<i64>,
}

/// `ToolImportHttpClient.getHost`: the host of an https base URL, or of an
/// http one when `allow_http`.
pub fn host_of(base_url: &str, allow_http: bool) -> String {
    match Url::parse(base_url) {
        Ok(url) if url.scheme() == "https" || (allow_http && url.scheme() == "http") => {
            url.host_str().unwrap_or_default().to_ascii_lowercase()
        }
        _ => String::new(),
    }
}

impl ToolImportHttpClient {
    /// A client for `options`, or why not.
    pub fn new(
        options: ClientOptions,
        transport: Arc<dyn ToolImportTransport>,
        pacer: Arc<dyn Pacer>,
    ) -> Result<Self, ReadError> {
        let refused = || {
            ReadError::Read(format!(
                "{} can only be read from its own address.",
                options.tool_name
            ))
        };
        let host = host_of(&options.base_url, options.allow_http);
        if host.is_empty() || !options.allowed_hosts.contains(&host) {
            return Err(refused());
        }
        let base_path = &options.base_path;
        if !base_path.is_empty()
            && (!is_api_path(base_path)
                || base_path.ends_with('/')
                || base_path.contains("//")
                || base_path.split('/').any(|part| part == ".."))
        {
            return Err(refused());
        }
        Ok(Self {
            options,
            transport,
            pacer,
            request_count: 0,
            last_request_at: None,
        })
    }

    /// How many requests were sent.
    #[cfg(test)]
    pub fn request_count(&self) -> u32 {
        self.request_count
    }

    /// GET `path` with `query` and the parsed JSON answer (`getJson`).
    pub async fn get_json(
        &mut self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Value, HttpError> {
        let url = self.build_url(path, query)?;
        let mut rate_limit_retries: u32 = 0;
        let mut failure_retries: u32 = 0;
        loop {
            self.assert_within_budget()?;
            self.keep_pace().await;
            self.assert_within_budget()?;
            self.request_count += 1;
            self.last_request_at = Some(self.pacer.now_ms());
            let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
            for (name, value) in &self.options.headers {
                headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
                headers.push((name.clone(), value.clone()));
            }
            let request = HttpRequest {
                url: url.clone(),
                headers,
                timeout_ms: if self.options.request_timeout_ms > 0 {
                    self.options.request_timeout_ms
                } else {
                    TOOL_IMPORT_REQUEST_TIMEOUT_MS
                },
            };
            let response = match self.transport.send(request).await {
                Ok(response) => response,
                Err(TransportError::Refused(error)) => return Err(error),
                Err(TransportError::Failed(message)) => {
                    if failure_retries >= TOOL_IMPORT_MAX_FAILURE_RETRIES {
                        return Err(HttpError {
                            kind: HttpErrorKind::Unavailable,
                            message: format!(
                                "{} could not be reached: {}",
                                self.options.tool_name,
                                self.clean(&message)
                            ),
                            status: None,
                        });
                    }
                    self.wait(failure_backoff_ms(failure_retries)).await;
                    failure_retries += 1;
                    continue;
                }
            };
            let status = response.status;
            if (200..300).contains(&status) {
                return response.body_json.ok_or_else(|| HttpError {
                    kind: HttpErrorKind::BadResponse,
                    message: format!(
                        "{} answered with something that is not JSON.",
                        self.options.tool_name
                    ),
                    status: Some(status),
                });
            }
            if status == 429 {
                if rate_limit_retries >= TOOL_IMPORT_MAX_RATE_LIMIT_RETRIES {
                    return Err(self.rate_limited_error());
                }
                let wait_ms = self.rate_limit_wait_ms(&response, rate_limit_retries);
                if self.pacer.now_ms() + wait_ms > self.options.deadline_at_ms {
                    return Err(self.rate_limited_error());
                }
                self.wait(wait_ms).await;
                rate_limit_retries += 1;
                continue;
            }
            if status >= 500 {
                if failure_retries >= TOOL_IMPORT_MAX_FAILURE_RETRIES {
                    return Err(HttpError {
                        kind: HttpErrorKind::Unavailable,
                        message: format!(
                            "{} kept failing (HTTP {status}). Try again later.",
                            self.options.tool_name
                        ),
                        status: Some(status),
                    });
                }
                let wait_ms = self
                    .retry_after_ms(&response)
                    .unwrap_or_else(|| failure_backoff_ms(failure_retries));
                self.wait(wait_ms).await;
                failure_retries += 1;
                continue;
            }
            return Err(self.client_error(&response));
        }
    }

    fn assert_within_budget(&self) -> Result<(), HttpError> {
        if self.request_count >= self.options.max_requests {
            return Err(HttpError {
                kind: HttpErrorKind::BudgetExhausted,
                message: format!(
                    "Reading {} took more than {} requests, so it was stopped.",
                    self.options.tool_name, self.options.max_requests
                ),
                status: None,
            });
        }
        if self.pacer.now_ms() >= self.options.deadline_at_ms {
            return Err(HttpError {
                kind: HttpErrorKind::BudgetExhausted,
                message: format!(
                    "Reading {} took too long, so it was stopped.",
                    self.options.tool_name
                ),
                status: None,
            });
        }
        Ok(())
    }

    async fn keep_pace(&self) {
        let interval = i64::try_from(self.options.min_request_interval_ms).unwrap_or(0);
        let Some(last) = self.last_request_at else {
            return;
        };
        if interval <= 0 {
            return;
        }
        let wait_ms = last + interval - self.pacer.now_ms();
        if wait_ms > 0 {
            self.wait(wait_ms).await;
        }
    }

    async fn wait(&self, ms: i64) {
        let remaining = (self.options.deadline_at_ms - self.pacer.now_ms()).max(0);
        let wait_ms = ms.min(remaining).max(0);
        if wait_ms > 0 {
            self.pacer.sleep(u64::try_from(wait_ms).unwrap_or(0)).await;
        }
    }

    fn rate_limited_error(&self) -> HttpError {
        HttpError {
            kind: HttpErrorKind::RateLimited,
            message: format!(
                "{} kept asking OneUptime to slow down, so the read was stopped. Try again in a few minutes.",
                self.options.tool_name
            ),
            status: Some(429),
        }
    }

    fn rate_limit_wait_ms(&self, response: &HttpResponse, retry: u32) -> i64 {
        if let Some(hinted) = self
            .retry_after_ms(response)
            .or_else(|| self.reset_wait_ms(response))
        {
            return hinted.clamp(TOOL_IMPORT_MIN_HINTED_WAIT_MS, TOOL_IMPORT_MAX_BACKOFF_MS);
        }
        let factor = 1_i64.checked_shl(retry.min(20)).unwrap_or(i64::MAX);
        TOOL_IMPORT_FIRST_BACKOFF_MS
            .saturating_mul(factor)
            .min(TOOL_IMPORT_MAX_BACKOFF_MS)
    }

    /// `Retry-After` as whole seconds or an HTTP date, a quarter second to a minute.
    fn retry_after_ms(&self, response: &HttpResponse) -> Option<i64> {
        let value = response.headers.get("retry-after")?.trim().to_string();
        let ms = if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
            value.parse::<i64>().ok()?.saturating_mul(1000)
        } else {
            let at = chrono::DateTime::parse_from_rfc2822(&value).ok()?;
            (at.timestamp_millis() - self.pacer.now_ms()).max(0)
        };
        Some(ms.clamp(TOOL_IMPORT_MIN_HINTED_WAIT_MS, TOOL_IMPORT_MAX_BACKOFF_MS))
    }

    /// `X-RateLimit-Reset`: an epoch second, or seconds when too small to be one.
    fn reset_wait_ms(&self, response: &HttpResponse) -> Option<i64> {
        let value = [
            "x-ratelimit-reset",
            "ratelimit-reset",
            "x-ratelimit-period-in-sec",
        ]
        .iter()
        .find_map(|name| {
            response
                .headers
                .get(*name)
                .filter(|value| !value.is_empty())
        })?;
        let number: f64 = value.trim().parse().ok()?;
        if !number.is_finite() || number < 0.0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        let ms = (number * 1000.0) as i64;
        if number < 1_000_000_000.0 {
            return Some(ms);
        }
        Some((ms - self.pacer.now_ms()).max(0))
    }

    fn client_error(&self, response: &HttpResponse) -> HttpError {
        let status = response.status;
        let detail = self.error_detail(response);
        let suffix = if detail.is_empty() {
            String::new()
        } else {
            format!(" ({detail})")
        };
        let tool = &self.options.tool_name;
        let (kind, message) = match status {
            401 => (
                HttpErrorKind::Unauthorized,
                format!("{tool} did not accept the API key{suffix}."),
            ),
            403 => (
                HttpErrorKind::Forbidden,
                format!("The API key may not read this from {tool}{suffix}."),
            ),
            404 => (
                HttpErrorKind::NotFound,
                format!("{tool} could not find this{suffix}."),
            ),
            _ => (
                HttpErrorKind::Rejected,
                format!("{tool} refused the request (HTTP {status}){suffix}."),
            ),
        };
        HttpError {
            kind,
            message,
            status: Some(status),
        }
    }

    /// The tool's own words for a failure, from the error shapes their APIs document.
    fn error_detail(&self, response: &HttpResponse) -> String {
        let Some(Value::Object(record)) = &response.body_json else {
            return String::new();
        };
        let mut detail = record
            .get("errors")
            .and_then(Value::as_array)
            .and_then(|errors| errors.first())
            .and_then(|first| first.get("message"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if detail.is_empty() {
            if let Some(Value::Object(error)) = record.get("error") {
                let message = match error.get("message") {
                    Some(Value::Null) | None => error.get("errormessage"),
                    other => other,
                };
                if let Some(Value::String(message)) = message {
                    detail = message.clone();
                }
            }
        }
        for key in ["message", "detail"] {
            if detail.is_empty() {
                if let Some(Value::String(message)) = record.get(key) {
                    detail = message.clone();
                }
            }
        }
        self.clean(&detail)
    }

    /// A message with every secret cut out, redacted for logs, and short.
    pub fn clean(&self, text: &str) -> String {
        clean_message(text, &self.options.secrets)
    }

    fn build_url(&self, path: &str, query: &[(&str, String)]) -> Result<String, HttpError> {
        if !is_api_path(path) || path.contains("//") || path.split('/').any(|part| part == "..") {
            return Err(HttpError {
                kind: HttpErrorKind::Rejected,
                message: "A request path must stay on the tool's API.".to_string(),
                status: None,
            });
        }
        let refused = || HttpError {
            kind: HttpErrorKind::Rejected,
            message: format!(
                "{} can only be read from its own address.",
                self.options.tool_name
            ),
            status: None,
        };
        let mut url = Url::parse(&self.options.base_url).map_err(|_| refused())?;
        url.set_path(&format!("{}{path}", self.options.base_path));
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (key, value) in query {
                pairs.append_pair(key, value);
            }
        }
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        if !self.options.allowed_hosts.contains(&host) {
            return Err(refused());
        }
        Ok(url.to_string())
    }
}

fn failure_backoff_ms(retry: u32) -> i64 {
    let factor = 1_i64.checked_shl(retry.min(20)).unwrap_or(i64::MAX);
    1000_i64
        .saturating_mul(factor)
        .min(TOOL_IMPORT_MAX_BACKOFF_MS)
}

/// `clean`: `text` with each secret (of four characters or more) cut out,
/// redacted as logs are, whitespace collapsed, and cut to 300 characters.
pub fn clean_message(text: &str, secrets: &[String]) -> String {
    let mut cleaned = text.to_string();
    for secret in secrets {
        if secret.chars().count() >= 4 {
            cleaned = cleaned.replace(secret.as_str(), "[REDACTED]");
        }
    }
    let cleaned = ou_log_redaction::redact_log_string(&cleaned);
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > MAX_MESSAGE_EXCERPT_LENGTH {
        format!(
            "{}…",
            collapsed
                .chars()
                .take(MAX_MESSAGE_EXCERPT_LENGTH)
                .collect::<String>()
        )
    } else {
        collapsed
    }
}

// ---------------------------------------------------------------------------
// Transports.
// ---------------------------------------------------------------------------

/// A request's headers, as the pinned client sends them.
pub(crate) fn header_map(headers: &[(String, String)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::try_from(name.as_str()),
            HeaderValue::from_str(value),
        ) {
            map.insert(name, value);
        }
    }
    if !map.contains_key(http::header::USER_AGENT) {
        map.insert(
            http::header::USER_AGENT,
            HeaderValue::from_static("OneUptime"),
        );
    }
    map
}

/// The answer as a transport hands it back.
pub(crate) fn response_of(response: ou_http_kit::client::BoundedResponse) -> HttpResponse {
    let mut headers = HashMap::new();
    for (name, value) in &response.headers {
        if let Ok(value) = value.to_str() {
            headers.insert(name.as_str().to_ascii_lowercase(), value.to_string());
        }
    }
    HttpResponse {
        status: response.status.as_u16(),
        headers,
        body_json: serde_json::from_slice(&response.body).ok(),
    }
}

async fn resolve(url: &Url) -> Result<Vec<IpAddr>, String> {
    let host = url.host_str().unwrap_or_default();
    let bare = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let mut ips = Vec::new();
    for address in tokio::net::lookup_host((bare, port))
        .await
        .map_err(|error| error.to_string())?
    {
        if !ips.contains(&address.ip()) {
            ips.push(address.ip());
        }
    }
    if ips.is_empty() {
        return Err(format!("{bare} could not be found"));
    }
    Ok(ips)
}

/// One try of a request: the client decides about trying again.
pub(crate) fn one_try(timeout_ms: u64) -> RetryConfig {
    RetryConfig {
        max_attempts: 1,
        base_delay: Duration::from_millis(0),
        max_delay: Duration::from_millis(0),
        request_timeout: Duration::from_millis(timeout_ms.max(1)),
        max_response_bytes: TOOL_IMPORT_MAX_RESPONSE_BYTES,
    }
}

/// The transport an import uses for a tool's fixed hosts
/// (`createToolImportTransport`): an HTTPS GET to one of them, through the
/// outbound proxy as every request of the server goes, no redirects, the
/// answer's size capped, every status handed back.
#[derive(Debug, Clone)]
pub struct CatalogTransport {
    allowed_hosts: Vec<String>,
}

impl CatalogTransport {
    /// A transport that calls only `allowed_hosts`.
    pub fn new(allowed_hosts: Vec<String>) -> Self {
        Self { allowed_hosts }
    }
}

#[async_trait]
impl ToolImportTransport for CatalogTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let refused = || {
            TransportError::Refused(HttpError {
                kind: HttpErrorKind::Rejected,
                message: "An import only calls the tool's own API.".to_string(),
                status: None,
            })
        };
        let url = Url::parse(&request.url).map_err(|_| {
            TransportError::Refused(HttpError {
                kind: HttpErrorKind::Rejected,
                message: "The request address is not valid.".to_string(),
                status: None,
            })
        })?;
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        if url.scheme() != "https" || !self.allowed_hosts.contains(&host) {
            return Err(refused());
        }
        let policy = SsrfPolicy {
            allowed_protocols: vec!["https".to_string()],
            ..SsrfPolicy::default()
        };
        let response = if routes_domain_through_outbound_proxy(url.as_str()) {
            send_through_outbound_proxy(
                &policy,
                &one_try(request.timeout_ms),
                Method::GET,
                url.as_str(),
                header_map(&request.headers),
                None,
            )
            .await
            .map_err(|error| TransportError::Failed(error.to_string()))?
        } else {
            let ips = resolve(&url).await.map_err(TransportError::Failed)?;
            send_pinned_request(
                &policy,
                &one_try(request.timeout_ms),
                Method::GET,
                url.as_str(),
                ips,
                header_map(&request.headers),
                None,
            )
            .await
            .map_err(|error| TransportError::Failed(error.to_string()))?
        };
        Ok(response_of(response))
    }
}

/// A transport for tests: requests to a tool's host go, as plain http, to a
/// local server standing in for it, and nowhere else.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Clone)]
pub struct LocalTransport {
    /// Host -> the base URL (`http://127.0.0.1:port`) that answers for it.
    targets: HashMap<String, String>,
}

#[cfg(any(test, feature = "testkit"))]
impl LocalTransport {
    /// Requests to each host go to its base URL.
    pub fn new(targets: HashMap<String, String>) -> Self {
        Self { targets }
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl ToolImportTransport for LocalTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let url =
            Url::parse(&request.url).map_err(|error| TransportError::Failed(error.to_string()))?;
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        let Some(base) = self.targets.get(&host) else {
            return Err(TransportError::Refused(HttpError {
                kind: HttpErrorKind::Rejected,
                message: "An import only calls the tool's own API.".to_string(),
                status: None,
            }));
        };
        let mut local =
            Url::parse(base).map_err(|error| TransportError::Failed(error.to_string()))?;
        local.set_path(url.path());
        local.set_query(url.query());
        let ips = resolve(&local).await.map_err(TransportError::Failed)?;
        let policy = SsrfPolicy {
            allowed_protocols: vec!["http".to_string()],
            allowlist: ips
                .iter()
                .map(|ip| match ip {
                    IpAddr::V4(v4) => AllowlistEntry::Ipv4Cidr(u32::from(*v4), 32),
                    IpAddr::V6(v6) => AllowlistEntry::Ipv6Cidr(u128::from(*v6), 128),
                })
                .collect(),
            ..SsrfPolicy::default()
        };
        let response = send_pinned_request_direct(
            &policy,
            &one_try(request.timeout_ms),
            Method::GET,
            local.as_str(),
            ips,
            header_map(&request.headers),
            None,
        )
        .await
        .map_err(|error| TransportError::Failed(error.to_string()))?;
        Ok(response_of(response))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use serde_json::json;

    #[derive(Debug, Default)]
    struct FakeTime {
        now: Mutex<i64>,
    }

    #[async_trait]
    impl Pacer for FakeTime {
        fn now_ms(&self) -> i64 {
            *self.now.lock()
        }
        async fn sleep(&self, ms: u64) {
            *self.now.lock() += i64::try_from(ms).unwrap_or(0);
        }
    }

    #[derive(Debug)]
    struct Script {
        answers: Mutex<Vec<HttpResponse>>,
        seen: Mutex<Vec<HttpRequest>>,
    }

    #[async_trait]
    impl ToolImportTransport for Script {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
            self.seen.lock().push(request);
            let mut answers = self.answers.lock();
            if answers.is_empty() {
                return Err(TransportError::Failed("no answer".into()));
            }
            Ok(answers.remove(0))
        }
    }

    fn answer(status: u16, body: Value, headers: &[(&str, &str)]) -> HttpResponse {
        HttpResponse {
            status,
            headers: headers
                .iter()
                .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
                .collect(),
            body_json: Some(body),
        }
    }

    fn client(script: Arc<Script>, time: Arc<FakeTime>) -> Result<ToolImportHttpClient, ReadError> {
        ToolImportHttpClient::new(
            ClientOptions {
                tool_name: "PagerDuty".into(),
                base_url: "https://api.pagerduty.com".into(),
                base_path: String::new(),
                allow_http: false,
                allowed_hosts: vec!["api.pagerduty.com".into()],
                min_request_interval_ms: 0,
                headers: vec![("Authorization".into(), "Token token=secret-key".into())],
                secrets: vec!["secret-key".into()],
                max_requests: 5,
                deadline_at_ms: 10 * 60 * 1000,
                request_timeout_ms: 0,
            },
            script,
            time,
        )
    }

    #[tokio::test]
    async fn a_429_waits_as_the_tool_asks_then_reads() -> Result<(), String> {
        let script = Arc::new(Script {
            answers: Mutex::new(vec![
                answer(429, json!({}), &[("retry-after", "3")]),
                answer(200, json!({"users": []}), &[]),
            ]),
            seen: Mutex::new(Vec::new()),
        });
        let time = Arc::new(FakeTime::default());
        let mut client =
            client(Arc::clone(&script), Arc::clone(&time)).map_err(|e| e.message().to_string())?;
        let body = client
            .get_json(
                "/users",
                &[("limit", "100".into()), ("include[]", "teams".into())],
            )
            .await
            .map_err(|e| e.message)?;
        assert_eq!(body, json!({"users": []}));
        assert_eq!(*time.now.lock(), 3000);
        let seen = script.seen.lock();
        assert_eq!(seen.len(), 2);
        assert_eq!(
            seen[0].url,
            "https://api.pagerduty.com/users?limit=100&include%5B%5D=teams"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_refusal_names_the_tool_and_hides_the_key() -> Result<(), String> {
        let script = Arc::new(Script {
            answers: Mutex::new(vec![answer(
                401,
                json!({"error": {"message": "Bad key secret-key"}}),
                &[],
            )]),
            seen: Mutex::new(Vec::new()),
        });
        let mut client =
            client(script, Arc::new(FakeTime::default())).map_err(|e| e.message().to_string())?;
        let error = client
            .get_json("/users", &[])
            .await
            .err()
            .ok_or("expected a refusal")?;
        assert_eq!(error.kind, HttpErrorKind::Unauthorized);
        assert_eq!(
            error.message,
            "PagerDuty did not accept the API key (Bad key [REDACTED])."
        );
        Ok(())
    }

    #[test]
    fn a_request_written_out_for_a_log_names_its_headers_and_never_the_key() {
        let request = HttpRequest {
            url: "https://api.pagerduty.com/users".into(),
            headers: vec![("Authorization".into(), "Token token=secret-key".into())],
            timeout_ms: 30_000,
        };
        let written = format!("{request:?}");
        assert!(written.contains("Authorization"), "{written}");
        assert!(!written.contains("secret-key"), "{written}");
    }

    #[tokio::test]
    async fn the_budget_stops_a_read() -> Result<(), String> {
        let script = Arc::new(Script {
            answers: Mutex::new((0..10).map(|_| answer(200, json!({}), &[])).collect()),
            seen: Mutex::new(Vec::new()),
        });
        let mut client =
            client(script, Arc::new(FakeTime::default())).map_err(|e| e.message().to_string())?;
        for _ in 0..5 {
            client
                .get_json("/users", &[])
                .await
                .map_err(|e| e.message)?;
        }
        let error = client
            .get_json("/users", &[])
            .await
            .err()
            .ok_or("expected the budget to stop it")?;
        assert_eq!(error.kind, HttpErrorKind::BudgetExhausted);
        assert_eq!(
            error.message,
            "Reading PagerDuty took more than 5 requests, so it was stopped."
        );
        let stray = client
            .get_json("/../admin", &[])
            .await
            .err()
            .ok_or("expected a refusal")?;
        assert_eq!(stray.message, "A request path must stay on the tool's API.");
        Ok(())
    }

    #[tokio::test]
    async fn client_handles_constructor_guards_retries_pacing_error_shapes_and_local_transport(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // RealPacer basic smoke test
        let real_pacer = RealPacer;
        assert!(real_pacer.now_ms() > 0);
        real_pacer.sleep(1).await;

        let empty_script = Arc::new(Script {
            answers: Mutex::new(Vec::new()),
            seen: Mutex::new(Vec::new()),
        });
        let base_opts = ClientOptions {
            tool_name: "Opsgenie".into(),
            base_url: "https://api.opsgenie.com".into(),
            base_path: "/api".into(),
            allow_http: false,
            allowed_hosts: vec!["api.opsgenie.com".into()],
            min_request_interval_ms: 500,
            headers: vec![("Authorization".into(), "GenieKey my-secret-token".into())],
            secrets: vec!["my-secret-token".into(), "abc".into()],
            max_requests: 20,
            deadline_at_ms: 100_000,
            request_timeout_ms: 5_000,
        };
        assert!(format!("{base_opts:?}").contains("Opsgenie"));
        assert_eq!(host_of("http://api.opsgenie.com", false), "");
        assert_eq!(host_of("http://api.opsgenie.com", true), "api.opsgenie.com");
        assert_eq!(host_of("not-a-url", true), "");

        // Constructor rejections: host not allowed, invalid base_path variants
        for mut bad in [
            ClientOptions {
                base_url: "https://evil.example.com".into(),
                ..base_opts.clone()
            },
            ClientOptions {
                base_path: "no-leading-slash".into(),
                ..base_opts.clone()
            },
            ClientOptions {
                base_path: "/trailing/".into(),
                ..base_opts.clone()
            },
            ClientOptions {
                base_path: "/a//b".into(),
                ..base_opts.clone()
            },
            ClientOptions {
                base_path: "/a/../b".into(),
                ..base_opts.clone()
            },
        ] {
            bad.tool_name = "Opsgenie".into();
            let err = ToolImportHttpClient::new(
                bad,
                Arc::clone(&empty_script) as Arc<dyn ToolImportTransport>,
                Arc::new(FakeTime::default()),
            )
            .err()
            .ok_or("expected constructor rejection")?;
            assert!(err.message().contains("own address"));
        }

        // Pacing + non-JSON 200 + 500 retry recovery + 429 x-ratelimit-reset (relative & epoch) + RFC2822 retry-after + 403/404/400 error shapes
        let script = Arc::new(Script {
            answers: Mutex::new(vec![
                answer(200, json!({"ok": 1}), &[]),
                HttpResponse {
                    status: 200,
                    headers: HashMap::new(),
                    body_json: None,
                },
                answer(502, json!({}), &[("retry-after", "1")]),
                answer(200, json!({"recovered": true}), &[]),
                answer(429, json!({}), &[("x-ratelimit-reset", "2")]),
                answer(429, json!({}), &[("x-ratelimit-reset", "2000000000")]),
                answer(
                    429,
                    json!({}),
                    &[("retry-after", "Wed, 21 Oct 2015 07:28:00 GMT")],
                ),
                answer(429, json!({}), &[]),
                answer(200, json!({"after429": true}), &[]),
                answer(
                    403,
                    json!({"errors": [{"message": "forbidden my-secret-token"}]}),
                    &[],
                ),
                answer(404, json!({"error": {"errormessage": "not here"}}), &[]),
                answer(400, json!({"detail": "bad input"}), &[]),
                answer(422, json!({"message": "unprocessable"}), &[]),
            ]),
            seen: Mutex::new(Vec::new()),
        });
        let time = Arc::new(FakeTime {
            now: Mutex::new(1_000),
        });
        let mut c = ToolImportHttpClient::new(
            ClientOptions {
                deadline_at_ms: 3_000_000_000_000,
                ..base_opts.clone()
            },
            Arc::clone(&script) as Arc<dyn ToolImportTransport>,
            Arc::clone(&time) as Arc<dyn Pacer>,
        )
        .map_err(|e| e.message().to_string())?;
        assert_eq!(
            c.get_json("/a", &[]).await.map_err(|e| e.message)?,
            json!({"ok": 1})
        );
        assert_eq!(c.request_count(), 1);
        // Second request paces by 500ms and hits non-JSON 200 -> BadResponse
        let bad_resp = c
            .get_json("/b", &[])
            .await
            .err()
            .ok_or("expected BadResponse")?;
        assert_eq!(bad_resp.kind, HttpErrorKind::BadResponse);
        // 502 retries once then succeeds
        assert_eq!(
            c.get_json("/c", &[]).await.map_err(|e| e.message)?,
            json!({"recovered": true})
        );
        // 429 retries across x-ratelimit-reset relative/epoch, RFC2822 retry-after, exponential backoff
        assert_eq!(
            c.get_json("/d", &[]).await.map_err(|e| e.message)?,
            json!({"after429": true})
        );
        let e403 = c.get_json("/e", &[]).await.err().ok_or("403")?;
        assert_eq!(e403.kind, HttpErrorKind::Forbidden);
        assert!(e403.message.contains("[REDACTED]"));
        let e404 = c.get_json("/f", &[]).await.err().ok_or("404")?;
        assert_eq!(e404.kind, HttpErrorKind::NotFound);
        assert!(e404.message.contains("not here"));
        let e400 = c.get_json("/g", &[]).await.err().ok_or("400")?;
        assert_eq!(e400.kind, HttpErrorKind::Rejected);
        assert!(e400.message.contains("bad input"));
        let e422 = c.get_json("/h", &[]).await.err().ok_or("422")?;
        assert!(e422.message.contains("unprocessable"));

        // Exhausted 500s -> Unavailable; exhausted 429s -> RateLimited; deadline exceeded -> BudgetExhausted; failure exhaustion -> Unavailable
        let fail_script = Arc::new(Script {
            answers: Mutex::new(vec![
                answer(500, json!({}), &[]),
                answer(500, json!({}), &[]),
                answer(500, json!({}), &[]),
                answer(500, json!({}), &[]),
            ]),
            seen: Mutex::new(Vec::new()),
        });
        let mut c500 = ToolImportHttpClient::new(
            ClientOptions {
                deadline_at_ms: 10_000_000,
                ..base_opts.clone()
            },
            fail_script,
            Arc::new(FakeTime::default()),
        )
        .map_err(|e| e.message().to_string())?;
        let err500 = c500.get_json("/x", &[]).await.err().ok_or("500")?;
        assert_eq!(err500.kind, HttpErrorKind::Unavailable);
        assert_eq!(err500.status, Some(500));

        // Transport failure exhaustion
        let mut cfail = ToolImportHttpClient::new(
            ClientOptions {
                deadline_at_ms: 10_000_000,
                ..base_opts.clone()
            },
            empty_script,
            Arc::new(FakeTime::default()),
        )
        .map_err(|e| e.message().to_string())?;
        let err_fail = cfail.get_json("/x", &[]).await.err().ok_or("fail")?;
        assert_eq!(err_fail.kind, HttpErrorKind::Unavailable);
        assert_eq!(err_fail.status, None);

        // 429 past deadline -> RateLimited
        let rl_script = Arc::new(Script {
            answers: Mutex::new(vec![answer(429, json!({}), &[("retry-after", "30")])]),
            seen: Mutex::new(Vec::new()),
        });
        let mut crl = ToolImportHttpClient::new(
            ClientOptions {
                deadline_at_ms: 5_000,
                ..base_opts.clone()
            },
            rl_script,
            Arc::new(FakeTime::default()),
        )
        .map_err(|e| e.message().to_string())?;
        assert_eq!(
            crl.get_json("/x", &[]).await.err().ok_or("429")?.kind,
            HttpErrorKind::RateLimited
        );

        // Already past deadline -> BudgetExhausted
        let mut cdead = ToolImportHttpClient::new(
            ClientOptions {
                deadline_at_ms: 100,
                ..base_opts.clone()
            },
            Arc::new(Script {
                answers: Mutex::new(Vec::new()),
                seen: Mutex::new(Vec::new()),
            }),
            Arc::new(FakeTime {
                now: Mutex::new(200),
            }),
        )
        .map_err(|e| e.message().to_string())?;
        assert_eq!(
            cdead.get_json("/x", &[]).await.err().ok_or("dead")?.kind,
            HttpErrorKind::BudgetExhausted
        );

        // clean_message truncation > 300 chars and short secret (<4 chars) untouched
        let long_msg = format!("abc my-secret-token {}", "z".repeat(400));
        let cleaned = clean_message(&long_msg, &["my-secret-token".into(), "abc".into()]);
        assert!(cleaned.starts_with("abc [REDACTED]"));
        assert!(cleaned.ends_with('…'));
        assert_eq!(cleaned.chars().count(), MAX_MESSAGE_EXCERPT_LENGTH + 1);

        // LocalTransport against live axum server + refused unknown host
        let app = axum::Router::new().route(
            "/v2/ping",
            axum::routing::get(|| async { axum::Json(json!({"pong": true})) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let transport = LocalTransport::new(HashMap::from([(
            "api.opsgenie.com".to_string(),
            format!("http://{addr}"),
        )]));
        let ok = transport
            .send(HttpRequest {
                url: "https://api.opsgenie.com/v2/ping?k=1".into(),
                headers: vec![("X-Test".into(), "1".into())],
                timeout_ms: 5_000,
            })
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(ok.status, 200);
        assert_eq!(ok.body_json, Some(json!({"pong": true})));
        let refused = transport
            .send(HttpRequest {
                url: "https://other.example.com/v2/ping".into(),
                headers: Vec::new(),
                timeout_ms: 5_000,
            })
            .await;
        assert!(matches!(refused, Err(TransportError::Refused(_))));

        // CatalogTransport refuses invalid URLs, non-https, and hosts outside allowed_hosts,
        // and fails cleanly when resolving a nonexistent allowed host.
        let cat = CatalogTransport::new(vec!["nonexistent.invalid".to_string()]);
        let bad_url = cat
            .send(HttpRequest {
                url: "not a url".into(),
                headers: Vec::new(),
                timeout_ms: 1000,
            })
            .await;
        assert!(matches!(bad_url, Err(TransportError::Refused(_))));
        let http_scheme = cat
            .send(HttpRequest {
                url: "http://nonexistent.invalid/v1".into(),
                headers: Vec::new(),
                timeout_ms: 1000,
            })
            .await;
        assert!(matches!(http_scheme, Err(TransportError::Refused(_))));
        let wrong_host = cat
            .send(HttpRequest {
                url: "https://other.invalid/v1".into(),
                headers: Vec::new(),
                timeout_ms: 1000,
            })
            .await;
        assert!(matches!(wrong_host, Err(TransportError::Refused(_))));
        let unresolvable = cat
            .send(HttpRequest {
                url: "https://nonexistent.invalid/v1".into(),
                headers: Vec::new(),
                timeout_ms: 1000,
            })
            .await;
        assert!(matches!(unresolvable, Err(TransportError::Failed(_))));

        // resolve() covers IP literal, bracketed IPv6, and localhost resolution; one_try clamps timeout.
        assert_eq!(
            resolve(&Url::parse("https://127.0.0.1/x")?).await.ok(),
            Some(vec!["127.0.0.1".parse()?])
        );
        assert_eq!(
            resolve(&Url::parse("https://[::1]/x")?).await.ok(),
            Some(vec!["::1".parse()?])
        );
        assert!(!resolve(&Url::parse("https://localhost/x")?)
            .await
            .unwrap_or_default()
            .is_empty());
        assert_eq!(one_try(0).request_timeout, Duration::from_millis(1));
        Ok(())
    }
}
