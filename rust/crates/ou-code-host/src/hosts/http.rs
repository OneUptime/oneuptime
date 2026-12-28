//! THE ONLY WAY OneUptime'S SERVER TALKS TO A GIT SERVER A PERSON NAMED (Node's
//! `CodeHostHttp`).
//!
//! A GitLab, Forgejo, Gitea or plain Git server is an address a project member typed, so
//! every request to one goes through OneUptime's egress guard, as every other address a
//! project member chooses does:
//!
//! - never loopback, link-local (the 169.254.169.254 cloud metadata address), reserved or
//!   multicast addresses, on any installation;
//! - never a private network address where the server keeps off them
//!   (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, and always on OneUptime Cloud): a Git server
//!   only a private network reaches is reached by a Runner of the project's own on that
//!   network, never by OneUptime's server;
//! - the host is resolved and checked before every request, and the socket dials exactly
//!   the addresses that were checked (no DNS rebinding), never through a proxy;
//! - no redirects, so a checked host cannot send the request elsewhere;
//! - plain http only where private addresses are allowed: OneUptime Cloud sends a token
//!   over https only;
//! - answers are capped in size and every request in time.
//!
//! The transport is handed to the clients ([`super::gitlab`], [`super::forgejo`],
//! [`super::smart_http`]) - the guarded one in production, a fake Git server's in tests -
//! and they never see a socket.

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_http_kit::egress::{check_address, ip_literal};
#[cfg(feature = "testing")]
use ou_http_kit::MeasuredRequestExt;
use ou_http_kit::{
    CertificateCheck, PinnedRequest, PinnedRequestError, RetryConfig, SsrfPolicy, TlsOptions,
    Unanswered,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, Url};
use serde_json::Value;

use super::address::host_of;

/// A request to a Git server: one answer, within this (`CODE_HOST_REQUEST_TIMEOUT_MS`).
pub const CODE_HOST_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The largest answer read (`CODE_HOST_MAX_RESPONSE_BYTES`).
pub const CODE_HOST_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// The largest request body sent (`CODE_HOST_MAX_REQUEST_BYTES`): a pull request's
/// description is the largest one.
pub const CODE_HOST_MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// Tries of a request that failed for the server's own reasons: 5xx, no answer
/// (`CODE_HOST_MAX_FAILURE_RETRIES`).
pub const CODE_HOST_MAX_FAILURE_RETRIES: u32 = 2;

/// What the egress guard calls a Git server in its messages (`targetLabel`).
pub const GIT_SERVER_LABEL: &str = "Git server";

/// What a refusal of a private address adds (`privateNetworkHint`).
pub const GIT_SERVER_PRIVATE_NETWORK_HINT: &str = " A Git server on a private network is reached by one of your own Runners on that network: connect it as a Git repository and pick that Runner for it.";

/// What OneUptime names itself as, to a Git server that is not told otherwise
/// (`OutboundUserAgent`; the version left out, as Node leaves out one it does not know).
pub const OUTBOUND_USER_AGENT: &str = "OneUptime (+https://oneuptime.com)";

/// The longest message kept of what a Git server said (`MAX_MESSAGE_EXCERPT_LENGTH`).
const MAX_MESSAGE_EXCERPT_LENGTH: usize = 300;

/// What a request asks of a Git server (`CodeHostHttpMethod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeHostHttpMethod {
    /// A read.
    Get,
    /// A pull request opened, a token made.
    Post,
    /// A file written.
    Put,
    /// A comment changed.
    Patch,
    /// A token OneUptime made revoked.
    Delete,
}

impl CodeHostHttpMethod {
    fn as_method(self) -> Method {
        match self {
            Self::Get => Method::GET,
            Self::Post => Method::POST,
            Self::Put => Method::PUT,
            Self::Patch => Method::PATCH,
            Self::Delete => Method::DELETE,
        }
    }

    /// Whether this HTTP method is safe to retry on transient `Unavailable` / `5xx` errors.
    ///
    /// Non-idempotent writes (`POST`, `PATCH`) must never be retried automatically: retrying a
    /// timed-out `POST /projects/:id/access_tokens` orphans a live write token with no DB row,
    /// and retrying comment/PR creation duplicates comments or merge requests (`#16122`).
    pub(crate) fn is_idempotent(self) -> bool {
        matches!(self, Self::Get | Self::Put | Self::Delete)
    }
}

/// One request (`CodeHostHttpRequest`).
#[derive(Clone)]
pub struct CodeHostHttpRequest {
    /// What it asks.
    pub method: CodeHostHttpMethod,
    /// Where.
    pub url: String,
    /// Its headers, a token's among them.
    pub headers: Vec<(String, String)>,
    /// A JSON body, already serialised.
    pub body: Option<String>,
    /// How long it may take.
    pub timeout: Duration,
}

/// Headers carry the token: none of them is printed.
impl fmt::Debug for CodeHostHttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeHostHttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// One answer, as the server wrote it (`CodeHostHttpResponse`).
#[derive(Debug, Clone, Default)]
pub struct CodeHostHttpResponse {
    /// Its status.
    pub status: u16,
    /// Its body.
    pub body_text: String,
    /// Its body read as JSON, or `None` when it is empty or not JSON.
    pub body_json: Option<Value>,
    /// Its headers, by lowercased name.
    pub headers: BTreeMap<String, String>,
}

impl CodeHostHttpResponse {
    /// The answer `status` with `body`, read as the transport reads one.
    pub fn new(status: u16, body_text: String, headers: BTreeMap<String, String>) -> Self {
        let body_json = if body_text.is_empty() {
            None
        } else {
            serde_json::from_str(&body_text).ok()
        };
        Self {
            status,
            body_text,
            body_json,
            headers,
        }
    }
}

/// Why a request to a Git server did not get what it asked (`CodeHostHttpErrorKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeHostHttpErrorKind {
    /// The token was refused (401).
    Unauthorized,
    /// The token may not do this (403).
    Forbidden,
    /// Nothing is there (404).
    NotFound,
    /// It is there already (409).
    Conflict,
    /// The server kept failing, or could not be reached.
    Unavailable,
    /// Too many requests: the server asked OneUptime to slow down.
    RateLimited,
    /// The answer was more than OneUptime reads at once.
    TooLarge,
    /// The server refused the request for another reason (4xx).
    Rejected,
    /// A commit was refused, as files it was held to changed since they were read
    /// (`CodeHostFilesMovedError`). Nothing was written.
    FilesMoved,
    /// The answer was not what the server's API documents.
    BadResponse,
    /// OneUptime may not reach the address at all: the egress guard refused it, or it is
    /// not an address.
    NotAllowed,
}

/// A request to a Git server that did not get what it asked, in words a person can act
/// on (`CodeHostHttpError`, a `BadDataException`): it never carries the token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostHttpError {
    /// Why.
    pub kind: CodeHostHttpErrorKind,
    /// What a person reads.
    pub message: String,
    /// The server's status, when it answered.
    pub status: Option<u16>,
    /// Delay requested by the server's `Retry-After` header, when present.
    pub retry_after: Option<Duration>,
}

impl CodeHostHttpError {
    /// The error `kind`, saying `message`.
    pub fn new(kind: CodeHostHttpErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            status: None,
            retry_after: None,
        }
    }

    /// The error, with the status the server answered.
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    /// The error, with the `Retry-After` wait requested by the server.
    pub fn with_retry_after(mut self, retry_after: Duration) -> Self {
        self.retry_after = Some(retry_after);
        self
    }

    /// Whether the server said the credentials are no good - not a hiccup
    /// (`isCredentialRefusal`).
    pub fn is_credential_refusal(&self) -> bool {
        self.kind == CodeHostHttpErrorKind::Unauthorized
    }
}

impl fmt::Display for CodeHostHttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CodeHostHttpError {}

/// How a request reaches a Git server (`CodeHostTransport`).
#[async_trait]
pub trait CodeHostTransport: Send + Sync + fmt::Debug {
    /// Sends `request`, and hands back the answer as is - a refusal and a redirect too -
    /// or why none came back.
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError>;
}

/// Where host names are looked up: the system's resolver, or a test's.
#[async_trait]
pub trait HostLookup: Send + Sync + fmt::Debug {
    /// Every address `host` resolves to, or why it does not.
    async fn lookup(&self, host: &str) -> Result<Vec<IpAddr>, String>;
}

/// The system's resolver (`getaddrinfo`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemLookup;

#[async_trait]
impl HostLookup for SystemLookup {
    async fn lookup(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let found = tokio::net::lookup_host((host, 0))
            .await
            .map_err(|error| error.to_string())?;
        let mut addresses: Vec<IpAddr> = Vec::new();
        for address in found {
            if !addresses.contains(&address.ip()) {
                addresses.push(address.ip());
            }
        }
        Ok(addresses)
    }
}

/// The transport the server uses (`CodeHostHttp.createTransport`): every request checked
/// by the egress guard and pinned to the addresses it checked, no redirects, no proxy,
/// answers capped.
#[derive(Debug, Clone)]
pub struct GuardedTransport {
    block_private_addresses: bool,
    allow_http: bool,
    private_network_hint: &'static str,
    lookup: Arc<dyn HostLookup>,
}

impl GuardedTransport {
    /// The transport of a server that keeps off private networks
    /// (`shouldBlockPrivateAddresses`) or not; http is allowed where they are not kept
    /// off (`isHttpAllowed`).
    pub fn new(block_private_addresses: bool) -> Self {
        Self {
            block_private_addresses,
            allow_http: !block_private_addresses,
            private_network_hint: GIT_SERVER_PRIVATE_NETWORK_HINT,
            lookup: Arc::new(SystemLookup),
        }
    }

    /// The transport, whose refusal of a private address ends with `hint`
    /// (`privateNetworkHint`) rather than the server's own.
    pub fn with_private_network_hint(mut self, hint: &'static str) -> Self {
        self.private_network_hint = hint;
        self
    }

    /// The transport, looking host names up with `lookup`.
    pub fn with_lookup(mut self, lookup: Arc<dyn HostLookup>) -> Self {
        self.lookup = lookup;
        self
    }

    /// Whether a Git server may be named by an http address (`isHttpAllowed`).
    pub fn is_http_allowed(&self) -> bool {
        self.allow_http
    }

    /// The addresses `url`'s host may be reached at, or why it may not be, in the egress
    /// guard's words (`assertUrlAllowedAndPin` with the Git server's label and hint): what
    /// every request is held to, and what a Runner holds git itself to.
    pub async fn allowed_addresses(&self, url: &Url) -> Result<Vec<IpAddr>, String> {
        let label = GIT_SERVER_LABEL;
        let raw = url.host_str().unwrap_or_default();
        if raw.is_empty() {
            return Err(format!("{label} host is required."));
        }
        let bare = raw.strip_prefix('[').unwrap_or(raw);
        let bare = bare.strip_suffix(']').unwrap_or(bare);
        let block = self.block_private_addresses;
        let hint = |is_private_network: bool| {
            if is_private_network {
                self.private_network_hint
            } else {
                ""
            }
        };
        if let Some(ip) = ip_literal(bare) {
            return match check_address(ip, block) {
                Some(blocked) => Err(format!(
                    "{label} host {bare} is not allowed: {}.{}",
                    blocked.reason,
                    hint(blocked.is_private_network)
                )),
                None => Ok(vec![ip]),
            };
        }
        // What a host resolved to is said only where private networks are not kept off
        // (`shouldIncludeResolutionDetail`).
        let detail = !block;
        let unreachable = format!("{label} host {bare} could not be reached.");
        let lower = label.to_lowercase();
        let addresses = match self.lookup.lookup(bare).await {
            Ok(addresses) => addresses,
            Err(error) => {
                tracing::debug!("EgressGuard: could not resolve {bare} - {error}");
                return Err(if detail {
                    format!("Could not resolve {lower} host {bare}: {error}")
                } else {
                    unreachable
                });
            }
        };
        if addresses.is_empty() {
            return Err(if detail {
                format!("Could not resolve {lower} host {bare}.")
            } else {
                unreachable
            });
        }
        let blocked = addresses
            .iter()
            .find_map(|ip| check_address(*ip, block).map(|blocked| (ip, blocked)));
        match blocked {
            None => Ok(addresses),
            Some((ip, blocked)) if detail => Err(format!(
                "{label} host {bare} resolves to {ip}, which is not allowed: {}.{}",
                blocked.reason,
                hint(blocked.is_private_network)
            )),
            Some((ip, blocked)) => {
                tracing::debug!(
                    "EgressGuard: {bare} resolved to a blocked address {ip} - {}.",
                    blocked.reason
                );
                Err(unreachable)
            }
        }
    }
}

#[async_trait]
impl CodeHostTransport for GuardedTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let not_allowed =
            |message: &str| CodeHostHttpError::new(CodeHostHttpErrorKind::NotAllowed, message);
        let Ok(url) = Url::parse(&request.url) else {
            return Err(not_allowed("That is not a web address."));
        };
        let is_web = url.scheme() == "https" || (url.scheme() == "http" && self.allow_http);
        if !is_web {
            return Err(not_allowed(
                "OneUptime reaches Git servers over https only. Use the server's https address.",
            ));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(not_allowed(
                "A Git server's address cannot carry a username or password.",
            ));
        }
        let addresses = self
            .allowed_addresses(&url)
            .await
            .map_err(|message| not_allowed(&message))?;
        let policy = SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::egress(self.block_private_addresses)
        };
        let retry = RetryConfig {
            max_attempts: 1,
            request_timeout: request.timeout,
            max_response_bytes: CODE_HOST_MAX_RESPONSE_BYTES,
            ..RetryConfig::default()
        };
        let host = host_of(&url);
        let body = checked_body(&request, &host)?;
        let pinned = PinnedRequest {
            method: request.method.as_method(),
            url: url.as_str(),
            resolved_ips: addresses,
            headers: header_map(&request.headers, &host)?,
            body: body.map(Into::into),
            certificate_check: CertificateCheck::of_process(),
            tls_options: TlsOptions::default(),
        };
        // The whole request, held to its time: the pinned client's own limit counts each
        // address it dials apart.
        let sent = tokio::time::timeout(request.timeout, pinned.send_direct(&policy, &retry)).await;
        let answer = match sent {
            Err(_) => return Err(did_not_answer_in_time(&host)),
            Ok(Err(error)) => return Err(transport_error(&error, &host)),
            Ok(Ok(answer)) => answer,
        };
        let mut headers = BTreeMap::new();
        for name in answer.headers.keys() {
            let values: Vec<&str> = answer
                .headers
                .get_all(name)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .collect();
            headers.insert(name.as_str().to_lowercase(), values.join(", "));
        }
        Ok(CodeHostHttpResponse::new(
            answer.status.as_u16(),
            String::from_utf8_lossy(&answer.body).into_owned(),
            headers,
        ))
    }
}

/// The request's body, or why it is not sent: more than a Git server is sent at once.
pub(crate) fn checked_body(
    request: &CodeHostHttpRequest,
    host: &str,
) -> Result<Option<String>, CodeHostHttpError> {
    match &request.body {
        Some(body) if body.len() > CODE_HOST_MAX_REQUEST_BYTES => Err(CodeHostHttpError::new(
            CodeHostHttpErrorKind::Rejected,
            format!("{host} could not be reached (ERR_BAD_REQUEST)."),
        )),
        body => Ok(body.clone()),
    }
}

/// The request's headers, with OneUptime's name where it gives none
/// (`OutboundUserAgent.withDefault`).
///
/// Fails closed if any header name or value is malformed (e.g. a stored token containing `\r`
/// or `\n`) instead of silently dropping `Authorization` / `PRIVATE-TOKEN` and sending an
/// unauthenticated request (`#16123`). Never echoes header values in the error message.
pub(crate) fn header_map(
    headers: &[(String, String)],
    host: &str,
) -> Result<HeaderMap, CodeHostHttpError> {
    let mut map = HeaderMap::new();
    for (name, value) in headers {
        let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
            CodeHostHttpError::new(
                CodeHostHttpErrorKind::Rejected,
                format!("Refused to send a request to {host} with an invalid header name."),
            )
        })?;
        // HeaderValue::from_bytes preserves non-ASCII UTF-8 bytes (RFC 7230 obs-text, e.g.
        // customer headers with accented letters) while still rejecting CR/LF and control chars.
        let header_value = HeaderValue::from_bytes(value.as_bytes()).map_err(|_| {
            CodeHostHttpError::new(
                CodeHostHttpErrorKind::Rejected,
                format!(
                    "Refused to send a request to {host} because header \"{}\" contains invalid characters.",
                    header_name.as_str()
                ),
            )
        })?;
        map.insert(header_name, header_value);
    }
    if !map.contains_key(reqwest::header::USER_AGENT) {
        map.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static(OUTBOUND_USER_AGENT),
        );
    }
    Ok(map)
}

fn did_not_answer_in_time(host: &str) -> CodeHostHttpError {
    CodeHostHttpError::new(
        CodeHostHttpErrorKind::Unavailable,
        format!("{host} did not answer in time. Try again in a moment."),
    )
}

/// Why no answer came back, in words that quote nothing but the host
/// (`describeTransportError`).
fn transport_error(error: &PinnedRequestError, host: &str) -> CodeHostHttpError {
    let unavailable =
        |message: String| CodeHostHttpError::new(CodeHostHttpErrorKind::Unavailable, message);
    let unreached = |code: Option<&str>| {
        unavailable(match code {
            Some(code) => format!("{host} could not be reached ({code})."),
            None => format!("{host} could not be reached."),
        })
    };
    match error {
        PinnedRequestError::Ssrf(_) => CodeHostHttpError::new(
            CodeHostHttpErrorKind::NotAllowed,
            format!("OneUptime cannot reach {host}."),
        ),
        PinnedRequestError::TooLarge { .. }
        | PinnedRequestError::BudgetSpent { .. }
        | PinnedRequestError::TooManyValues { .. } => CodeHostHttpError::new(
            CodeHostHttpErrorKind::TooLarge,
            format!("{host} answered with more than OneUptime reads at once."),
        ),
        PinnedRequestError::NoMemory { .. } => unavailable(error.to_string()),
        PinnedRequestError::Aborted { .. } | PinnedRequestError::DecodeFailed { .. } => {
            unreached(None)
        }
        PinnedRequestError::Unanswered { reason } => {
            let said = reason.to_string().to_lowercase();
            if said.contains("timed out") || said.contains("etimedout") || said.contains("timeout")
            {
                return did_not_answer_in_time(host);
            }
            match reason {
                Unanswered::Refused(_) => unavailable(format!(
                    "{host} refused the connection. Check the address and that the server is running."
                )),
                Unanswered::Certificate(problem) => certificate_error(host, problem.code()),
                Unanswered::NameMismatch(_) => {
                    certificate_error(host, "ERR_TLS_CERT_ALTNAME_INVALID")
                }
                Unanswered::Tls { code, .. } => unreached(code.as_deref()),
                Unanswered::HungUp | Unanswered::Reset => unreached(Some("ECONNRESET")),
                Unanswered::Aggregate(attempts) => {
                    // "connect EHOSTUNREACH 10.0.0.1:443": the code of the first.
                    let code = attempts
                        .first()
                        .and_then(|attempt| attempt.strip_prefix("connect "))
                        .and_then(|rest| rest.split_whitespace().next())
                        .filter(|code| code.starts_with('E'));
                    unreached(code)
                }
                _ => unreached(None),
            }
        }
    }
}

/// A certificate refused: the ones Node names as not trusted, or any other by its code.
fn certificate_error(host: &str, code: &str) -> CodeHostHttpError {
    let is_not_trusted = matches!(
        code,
        "CERT_HAS_EXPIRED"
            | "DEPTH_ZERO_SELF_SIGNED_CERT"
            | "SELF_SIGNED_CERT_IN_CHAIN"
            | "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
            | "ERR_TLS_CERT_ALTNAME_INVALID"
    );
    CodeHostHttpError::new(
        CodeHostHttpErrorKind::Unavailable,
        if is_not_trusted {
            format!("{host}'s certificate is not trusted ({code}). OneUptime only talks to a Git server whose certificate it can verify.")
        } else {
            format!("{host} could not be reached ({code}).")
        },
    )
}

/// A message with every secret cut out, redacted for logs, and short: what a Git server
/// said is shown to people and stored on runs (`CodeHostHttp.clean`).
pub fn clean(text: &str, secrets: &[&str]) -> String {
    let mut cleaned = text.to_string();
    for secret in secrets {
        if crate::js::length(secret) >= 4 {
            cleaned = cleaned.replace(secret, "[REDACTED]");
        }
    }
    let redacted = ou_log_redaction::redact_log_string(&cleaned);
    let collapsed = redacted
        .split(crate::js::is_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let units: Vec<u16> = collapsed.encode_utf16().collect();
    if units.len() > MAX_MESSAGE_EXCERPT_LENGTH {
        format!(
            "{}…",
            String::from_utf16_lossy(&units[..MAX_MESSAGE_EXCERPT_LENGTH])
        )
    } else {
        collapsed
    }
}

/// How long to wait before retry `retry` of a request the server failed for itself
/// (`CodeHostHttp.backOff`).
pub fn back_off_delay(retry: u32) -> Duration {
    let factor = 1u64.checked_shl(retry.min(16)).unwrap_or(u64::MAX);
    Duration::from_millis(500u64.saturating_mul(factor).min(4000))
}

/// The transport of a fake Git server a test runs on 127.0.0.1, which the guard refuses on
/// every installation (`createUnguardedTransportForTests`): no egress guard, the rest of
/// the rules kept - no redirects, no proxy, answers capped.
#[cfg(feature = "testing")]
#[derive(Debug, Clone, Default)]
pub struct UnguardedTransportForTests;

#[cfg(feature = "testing")]
#[async_trait]
impl CodeHostTransport for UnguardedTransportForTests {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = Url::parse(&request.url).map_err(|_| {
            CodeHostHttpError::new(
                CodeHostHttpErrorKind::NotAllowed,
                "That is not a web address.",
            )
        })?;
        let host = host_of(&url);
        let body = checked_body(&request, &host)?;
        let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(request.timeout)
            .build()
            .map_err(|_| did_not_answer_in_time(&host))?;
        let mut sent = client
            .request(request.method.as_method(), url)
            .headers(header_map(&request.headers, &host)?);
        if let Some(body) = body {
            sent = sent.body(body);
        }
        let answer = sent.send_measured().await.map_err(|error| {
            CodeHostHttpError::new(
                CodeHostHttpErrorKind::Unavailable,
                if error.is_timeout() {
                    format!("{host} did not answer in time. Try again in a moment.")
                } else {
                    format!("{host} could not be reached.")
                },
            )
        })?;
        let status = answer.status().as_u16();
        let mut headers = BTreeMap::new();
        for (name, value) in answer.headers() {
            if let Ok(value) = value.to_str() {
                headers.insert(name.as_str().to_lowercase(), value.to_string());
            }
        }
        let bytes = answer.bytes().await.map_err(|_| {
            CodeHostHttpError::new(
                CodeHostHttpErrorKind::Unavailable,
                format!("{host} could not be reached."),
            )
        })?;
        if bytes.len() > CODE_HOST_MAX_RESPONSE_BYTES {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::TooLarge,
                format!("{host} answered with more than OneUptime reads at once."),
            ));
        }
        Ok(CodeHostHttpResponse::new(
            status,
            String::from_utf8_lossy(&bytes).into_owned(),
            headers,
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;

    #[derive(Debug)]
    struct Names(Vec<(&'static str, Vec<IpAddr>)>);

    #[async_trait]
    impl HostLookup for Names {
        async fn lookup(&self, host: &str) -> Result<Vec<IpAddr>, String> {
            self.0
                .iter()
                .find(|(name, _)| *name == host)
                .map(|(_, addresses)| addresses.clone())
                .ok_or_else(|| format!("getaddrinfo ENOTFOUND {host}"))
        }
    }

    fn request(url: &str) -> CodeHostHttpRequest {
        CodeHostHttpRequest {
            method: CodeHostHttpMethod::Get,
            url: url.to_string(),
            headers: vec![("PRIVATE-TOKEN".to_string(), "glpat-secret".to_string())],
            body: None,
            timeout: Duration::from_secs(1),
        }
    }

    fn transport(block_private: bool) -> GuardedTransport {
        let ip = |text: &str| text.parse::<IpAddr>().ok().into_iter().collect::<Vec<_>>();
        GuardedTransport::new(block_private).with_lookup(Arc::new(Names(vec![
            ("inside.example.com", ip("10.1.2.3")),
            ("loop.example.com", ip("127.0.0.1")),
            ("empty.example.com", Vec::new()),
        ])))
    }

    async fn refusal(transport: &GuardedTransport, url: &str) -> Option<CodeHostHttpError> {
        transport.send(request(url)).await.err()
    }

    #[tokio::test]
    async fn the_guard_refuses_what_oneuptime_may_not_reach_saying_why() {
        let cloud = transport(true);
        let self_hosted = transport(false);
        let not_allowed = |message: &str| {
            Some(CodeHostHttpError::new(
                CodeHostHttpErrorKind::NotAllowed,
                message,
            ))
        };

        assert_eq!(
            refusal(&cloud, "not an address").await,
            not_allowed("That is not a web address.")
        );
        assert_eq!(
            refusal(&cloud, "http://gitlab.example.com/api/v4/user").await,
            not_allowed(
                "OneUptime reaches Git servers over https only. Use the server's https address."
            )
        );
        assert_eq!(
            refusal(&cloud, "https://ada:pw@gitlab.example.com/api/v4/user").await,
            not_allowed("A Git server's address cannot carry a username or password.")
        );
        // Loopback and the metadata address are never reached.
        assert_eq!(
            refusal(&self_hosted, "https://127.0.0.1/api/v4/user").await,
            not_allowed("Git server host 127.0.0.1 is not allowed: loopback address.")
        );
        assert_eq!(
            refusal(&self_hosted, "http://169.254.169.254/latest").await,
            not_allowed("Git server host 169.254.169.254 is not allowed: link-local address (cloud metadata range).")
        );
        assert_eq!(
            refusal(&self_hosted, "https://[::1]:8443/x").await,
            not_allowed("Git server host ::1 is not allowed: loopback address.")
        );
        // A private address is refused where private networks are kept off, with the hint.
        assert_eq!(
            refusal(&cloud, "https://10.0.0.5/api/v4/user").await,
            not_allowed(&format!(
                "Git server host 10.0.0.5 is not allowed: private network address.{GIT_SERVER_PRIVATE_NETWORK_HINT}"
            ))
        );
        // A name that resolves to one says only that it could not be reached, there...
        assert_eq!(
            refusal(&cloud, "https://inside.example.com/x").await,
            not_allowed("Git server host inside.example.com could not be reached.")
        );
        assert_eq!(
            refusal(&cloud, "https://nowhere.example.com/x").await,
            not_allowed("Git server host nowhere.example.com could not be reached.")
        );
        // ...and what it resolved to where they are not.
        assert_eq!(
            refusal(&self_hosted, "https://loop.example.com/x").await,
            not_allowed("Git server host loop.example.com resolves to 127.0.0.1, which is not allowed: loopback address.")
        );
        assert_eq!(
            refusal(&self_hosted, "https://nowhere.example.com/x").await,
            not_allowed("Could not resolve git server host nowhere.example.com: getaddrinfo ENOTFOUND nowhere.example.com")
        );
        assert_eq!(
            refusal(&self_hosted, "https://empty.example.com/x").await,
            not_allowed("Could not resolve git server host empty.example.com.")
        );
        assert!(!cloud.is_http_allowed() && self_hosted.is_http_allowed());
    }

    #[tokio::test]
    async fn a_body_larger_than_a_git_server_is_sent_is_not_sent() {
        let mut large = request("https://gitlab.example.com/x");
        large.body = Some("x".repeat(CODE_HOST_MAX_REQUEST_BYTES + 1));
        assert_eq!(
            checked_body(&large, "gitlab.example.com").map_err(|error| error.kind),
            Err(CodeHostHttpErrorKind::Rejected)
        );
    }

    #[test]
    fn what_a_server_said_is_cleaned_of_secrets_and_cut_short() {
        assert_eq!(
            clean(
                "token glpat-secret\n  was   refused",
                &["glpat-secret", "abc"]
            ),
            "token [REDACTED] was refused"
        );
        let long = clean(&"word ".repeat(100), &[]);
        assert_eq!(long.encode_utf16().count(), 301);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn retries_wait_longer_each_time_up_to_four_seconds() {
        assert_eq!(back_off_delay(0), Duration::from_millis(500));
        assert_eq!(back_off_delay(1), Duration::from_millis(1000));
        assert_eq!(back_off_delay(3), Duration::from_millis(4000));
        assert_eq!(back_off_delay(40), Duration::from_millis(4000));
    }

    #[test]
    fn oneuptime_names_itself_where_a_request_does_not() -> Result<(), Box<dyn std::error::Error>> {
        let headers = header_map(
            &[("Accept".to_string(), "application/json".to_string())],
            "gitlab.example.com",
        )?;
        assert_eq!(
            headers
                .get(reqwest::header::USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            Some(OUTBOUND_USER_AGENT)
        );
        let git = header_map(
            &[(
                "User-Agent".to_string(),
                "git/2.47.0 (OneUptime)".to_string(),
            )],
            "gitlab.example.com",
        )?;
        assert_eq!(
            git.get(reqwest::header::USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            Some("git/2.47.0 (OneUptime)")
        );
        Ok(())
    }

    #[tokio::test]
    async fn malformed_header_value_fails_closed_without_sending_http_request(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let router = axum::Router::new().fallback(move || {
            let hits = Arc::clone(&hits_clone);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::OK
            }
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let mut req = request(&format!("http://{addr}/api/v4/user"));
        req.headers.push((
            "PRIVATE-TOKEN".to_string(),
            "glpat-secret\r\nX-Injected: bad".to_string(),
        ));
        let transport = UnguardedTransportForTests;
        let err = transport
            .send(req)
            .await
            .err()
            .ok_or("expected malformed header to fail closed")?;
        assert_eq!(err.kind, CodeHostHttpErrorKind::Rejected);
        assert!(
            !err.message.contains("glpat-secret"),
            "error must not leak token: {}",
            err.message
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "must never send an HTTP request when auth header is invalid"
        );

        let bad_name = header_map(
            &[("Bad Header\nName".to_string(), "value".to_string())],
            "gitlab.example.com",
        )
        .err()
        .ok_or("expected invalid header name to fail")?;
        assert_eq!(bad_name.kind, CodeHostHttpErrorKind::Rejected);
        Ok(())
    }

    #[test]
    fn transport_and_certificate_errors_map_every_pinned_error_variant() {
        let host = "git.example.com";
        let req_dbg = format!("{:?}", request("https://git.example.com/api"));
        assert!(req_dbg.contains("CodeHostHttpRequest"));
        assert_eq!(CodeHostHttpMethod::Put.as_method(), Method::PUT);
        assert_eq!(CodeHostHttpMethod::Patch.as_method(), Method::PATCH);
        assert_eq!(CodeHostHttpMethod::Delete.as_method(), Method::DELETE);

        let ssrf = transport_error(
            &PinnedRequestError::Ssrf(ou_http_kit::SsrfError::Blocked("loopback".into())),
            host,
        );
        assert_eq!(ssrf.kind, CodeHostHttpErrorKind::NotAllowed);

        let too_large = transport_error(
            &PinnedRequestError::TooLarge {
                status: reqwest::StatusCode::OK,
                headers: HeaderMap::new(),
                received: 20,
                max_bytes: 10,
            },
            host,
        );
        assert_eq!(too_large.kind, CodeHostHttpErrorKind::TooLarge);
        let too_many_values = transport_error(
            &PinnedRequestError::TooManyValues {
                status: reqwest::StatusCode::OK,
                headers: HeaderMap::new(),
                received: 20,
                megabytes: 256,
            },
            host,
        );
        assert_eq!(too_many_values, too_large);
        let no_memory = transport_error(
            &PinnedRequestError::NoMemory {
                status: reqwest::StatusCode::OK,
                headers: HeaderMap::new(),
                received: 20,
            },
            host,
        );
        assert_eq!(no_memory.kind, CodeHostHttpErrorKind::Unavailable);
        assert_eq!(
            no_memory.message,
            "OneUptime is answering many large requests right now. Try again in a moment."
        );

        let aborted = transport_error(
            &PinnedRequestError::Aborted {
                status: reqwest::StatusCode::OK,
                headers: HeaderMap::new(),
                received: 5,
            },
            host,
        );
        assert_eq!(aborted.kind, CodeHostHttpErrorKind::Unavailable);

        let timed_out = transport_error(
            &PinnedRequestError::Unanswered {
                reason: Unanswered::Other("operation timed out".into()),
            },
            host,
        );
        assert!(timed_out.message.contains("did not answer in time"));

        let refused = transport_error(
            &PinnedRequestError::Unanswered {
                reason: Unanswered::Refused(vec![]),
            },
            host,
        );
        assert!(refused.message.contains("refused the connection"));

        let hung_up = transport_error(
            &PinnedRequestError::Unanswered {
                reason: Unanswered::HungUp,
            },
            host,
        );
        assert!(hung_up.message.contains("ECONNRESET"));

        let reset = transport_error(
            &PinnedRequestError::Unanswered {
                reason: Unanswered::Reset,
            },
            host,
        );
        assert!(reset.message.contains("ECONNRESET"));

        let agg = transport_error(
            &PinnedRequestError::Unanswered {
                reason: Unanswered::Aggregate(vec!["connect EHOSTUNREACH 10.0.0.1:443".into()]),
            },
            host,
        );
        assert!(agg.message.contains("EHOSTUNREACH"));

        let other = transport_error(
            &PinnedRequestError::Unanswered {
                reason: Unanswered::HttpParseError,
            },
            host,
        );
        assert!(other.message.contains("could not be reached."));

        let untrusted = certificate_error(host, "CERT_HAS_EXPIRED");
        assert!(untrusted.message.contains("certificate is not trusted"));
        let other_cert = certificate_error(host, "ERR_OTHER_TLS");
        assert!(other_cert
            .message
            .contains("could not be reached (ERR_OTHER_TLS)"));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn unguarded_transport_rejects_bad_url_oversized_response_and_unreachable_host(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let transport = UnguardedTransportForTests;
        let bad_url = transport
            .send(request("not a url"))
            .await
            .err()
            .ok_or("expected bad url error")?;
        assert_eq!(bad_url.kind, CodeHostHttpErrorKind::NotAllowed);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let router = axum::Router::new().fallback(|| async move {
            (
                axum::http::StatusCode::OK,
                vec![b'x'; CODE_HOST_MAX_RESPONSE_BYTES + 16],
            )
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let too_big = transport
            .send(request(&format!("http://{addr}/huge")))
            .await
            .err()
            .ok_or("expected TooLarge")?;
        assert_eq!(too_big.kind, CodeHostHttpErrorKind::TooLarge);
        Ok(())
    }

    #[test]
    fn header_map_allows_utf8_obs_text_and_rejects_crlf() -> Result<(), Box<dyn std::error::Error>>
    {
        let headers = vec![("X-Team".to_string(), "Équipe".to_string())];
        let map = header_map(&headers, "git.example.test")?;
        assert_eq!(
            map.get("x-team").map(HeaderValue::as_bytes),
            Some("Équipe".as_bytes())
        );

        let bad = vec![("X-Bad".to_string(), "val\r\ninjected".to_string())];
        let err = header_map(&bad, "git.example.test")
            .err()
            .ok_or("expected CRLF header to be rejected")?;
        assert_eq!(err.kind, CodeHostHttpErrorKind::Rejected);
        assert!(err.message.contains("x-bad"), "{}", err.message);
        Ok(())
    }
}
