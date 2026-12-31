//! SSRF-safe, DNS-pinned, retry-aware HTTP client with `Retry-After` parsing
//! and bounded response reading (`WEBHOOK_MAX_RESPONSE_BYTES = 1 MiB`).

use crate::body_budget::BodyBudget;
use crate::connect::{connecting_within, HTTP_ADDRESS_TIME};
use crate::decompression::{
    decompress_bounded, has_supported_encoding, parse_content_encodings, ChunkControl,
    DecompressError, DEFAULT_ACCEPT_ENCODING,
};
use crate::proxy::{client_through, ProxyConfig};
use crate::ssrf::{pinned_client_direct, SsrfError, SsrfPolicy};
use crate::step_failure::{
    no_tls_with_the_proxy, proxy_not_reached, proxy_opened_no_connection, proxy_refused,
    proxy_wants_a_login,
};
use crate::tls::{
    self, node_tls_config_with_options, trusting_process_roots, CertificateCheck,
    CertificateProblem, ClientTls, Failure, NameMismatch, TlsError, TlsOptions, TrustRoots,
};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use http::header::HeaderValue;
use http::{HeaderMap, Method, StatusCode};
use ou_config::TextRoom;
use ou_connect::{
    ending_before, got_no_answer, in_nodes_order, time_left, NotConnected, TunnelRefused, Unreached,
};
use ou_runtime::answer_memory;
use ou_runtime::job_places::WaitsOutside;
use reqwest::{redirect, Client};
use rustls::pki_types::ServerName;
use std::error::Error as StdError;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
use thiserror::Error;

/// Default maximum response size for webhooks (`1 MiB`).
pub const WEBHOOK_MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// What the values of an answer's JSON may take in memory for each byte the
/// answer may have.
const VALUE_BYTES_PER_BYTE: usize = 16;
/// What the values of any answer may take in memory, in MB.
const MIN_VALUES_MB: usize = 256;

/// Errors returned by `SafeHttpClient`.
#[derive(Debug, Error)]
pub enum HttpClientError {
    /// SSRF validation rejected the target URL or resolved IP.
    #[error(transparent)]
    Ssrf(#[from] SsrfError),
    /// No answer came back, or not a whole one: why, in [`PinnedRequestError`]'s words.
    #[error("HTTP request failed: {0}")]
    Transport(String),
    /// Response exceeded configured maximum byte limit.
    #[error("response exceeded maximum size of {max_bytes} bytes")]
    ResponseTooLarge {
        /// Configured byte cap.
        max_bytes: usize,
    },
    /// The values of the response's JSON would take too much memory.
    #[error(
        "the values of the answer take more than {megabytes}\u{a0}MB of memory, so it was not read"
    )]
    TooManyValues {
        /// What they may take.
        megabytes: usize,
    },
}

/// Retry and timeout configuration.
#[derive(Debug, Clone)]
pub struct RetryConfig {
    /// Total attempts including the initial try (`>= 1`).
    pub max_attempts: u32,
    /// Base exponential backoff delay.
    pub base_delay: Duration,
    /// Upper cap on computed backoff or `Retry-After` delay.
    pub max_delay: Duration,
    /// Per-attempt request timeout.
    pub request_timeout: Duration,
    /// Maximum response body size in bytes. The values of a JSON body may take
    /// sixteen times as much in memory, and 256 MB at least.
    pub max_response_bytes: usize,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(10),
            request_timeout: Duration::from_secs(15),
            max_response_bytes: WEBHOOK_MAX_RESPONSE_BYTES,
        }
    }
}

/// Parsed HTTP response with bounded body bytes.
#[derive(Debug, Clone)]
pub struct BoundedResponse {
    /// HTTP response status code.
    pub status: StatusCode,
    /// HTTP response headers.
    pub headers: HeaderMap,
    /// Response body bytes (guaranteed `<= max_response_bytes`).
    pub body: Bytes,
}

impl BoundedResponse {
    /// This answer, read up to `max_bytes`, unless its body is JSON whose
    /// values would take more memory than they may.
    fn with_room_for_its_values(self, max_bytes: usize) -> Result<Self, PinnedRequestError> {
        let most = max_bytes.saturating_mul(VALUE_BYTES_PER_BYTE) / (1024 * 1024);
        let megabytes = most.max(MIN_VALUES_MB);
        let is_json = matches!(self.body.trim_ascii_start().first(), Some(b'{' | b'['));
        let room = TextRoom::of_megabytes(megabytes);
        if is_json && room.take_value_of(&self.body).is_err() {
            return Err(PinnedRequestError::TooManyValues {
                status: self.status,
                headers: self.headers,
                received: self.body.len(),
                megabytes,
            });
        }
        // The body stays beside the values that are read from it.
        if answer_memory::hold(self.body.len() + room.taken()).is_err() {
            return Err(PinnedRequestError::NoMemory {
                status: self.status,
                headers: self.headers,
                received: self.body.len(),
            });
        }
        Ok(self)
    }
}

/// Parses an HTTP `Retry-After` header value (integer seconds or RFC 2822 HTTP-date)
/// relative to `now`, clamped to `max_delay`.
pub fn parse_retry_after(value: &str, now: DateTime<Utc>, max_delay: Duration) -> Option<Duration> {
    let trimmed = value.trim();
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(Duration::from_secs(secs).min(max_delay));
    }
    let dt = DateTime::parse_from_rfc2822(trimmed).ok()?;
    let delta = dt.with_timezone(&Utc).signed_duration_since(now);
    let secs = u64::try_from(delta.num_seconds().max(0)).unwrap_or(0);
    Some(Duration::from_secs(secs).min(max_delay))
}

/// Computes bounded exponential backoff (`base * 2^attempt`) capped at `max_delay`.
pub fn backoff_delay(base: Duration, max_delay: Duration, attempt: u32) -> Duration {
    let factor = 1u32.checked_shl(attempt.min(16)).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(max_delay)
}

/// Returns `true` for transient HTTP statuses that merit retry (`429`, `502`, `503`, `504`).
pub fn is_retryable_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

/// Executes an SSRF-validated, DNS-pinned, non-redirecting HTTP request with
/// retries, `Retry-After` support, and strict response size limits.
///
/// It goes out as Node's pinned agents (`DataSourceEgressGuard.createPinnedAgents`)
/// do: through the outbound proxy the environment names for the URL
/// ([`crate::ProxyConfig::proxy_for`]), where the proxy looks the name
/// up, and otherwise straight to the addresses the checks approved. A caller whose
/// target must be the one dialled uses [`send_pinned_request_direct`].
pub async fn send_pinned_request(
    policy: &SsrfPolicy,
    retry: &RetryConfig,
    method: Method,
    raw_url: &str,
    resolved_ips: Vec<IpAddr>,
    headers: HeaderMap,
    body: Option<Bytes>,
) -> Result<BoundedResponse, HttpClientError> {
    let request = PinnedRequest {
        method,
        url: raw_url,
        resolved_ips,
        headers,
        body,
        certificate_check: CertificateCheck::of_process(),
        tls_options: TlsOptions::default(),
    };
    send_pinned(
        policy,
        retry,
        request,
        Route::OutboundProxy,
        Tls::Reqwest,
        None,
        true,
    )
    .await
    .and_then(|answer| answer.with_room_for_its_values(retry.max_response_bytes))
    .map_err(HttpClientError::from)
}

/// [`send_pinned_request`], never through a proxy, whatever the environment names:
/// only to the addresses the checks approved, as Node's VMHttpBridge and
/// `PinnedAgentOptions.direct` send. Through a proxy, the proxy would look the name
/// up again, so the checked addresses would no longer decide where it lands (#13957).
/// [`PinnedRequest::send_direct`] sends the same way, and keeps why it failed.
pub async fn send_pinned_request_direct(
    policy: &SsrfPolicy,
    retry: &RetryConfig,
    method: Method,
    raw_url: &str,
    resolved_ips: Vec<IpAddr>,
    headers: HeaderMap,
    body: Option<Bytes>,
) -> Result<BoundedResponse, HttpClientError> {
    let request = PinnedRequest {
        method,
        url: raw_url,
        resolved_ips,
        headers,
        body,
        certificate_check: CertificateCheck::of_process(),
        tls_options: TlsOptions::default(),
    };
    send_pinned(
        policy,
        retry,
        request,
        Route::Direct,
        Tls::Reqwest,
        None,
        true,
    )
    .await
    .and_then(|answer| answer.with_room_for_its_values(retry.max_response_bytes))
    .map_err(HttpClientError::from)
}

/// One pinned request: what is sent, the addresses its checks let it land on,
/// and how the certificate of an HTTPS server is checked.
#[derive(Debug, Clone)]
pub struct PinnedRequest<'a> {
    /// The request's method.
    pub method: Method,
    /// The URL, which the policy checks before anything is sent.
    pub url: &'a str,
    /// The addresses the URL's host resolved to, the only ones dialled.
    pub resolved_ips: Vec<IpAddr>,
    /// The request's headers.
    pub headers: HeaderMap,
    /// The request's body, if it has one.
    pub body: Option<Bytes>,
    /// How the certificate of an HTTPS server is checked.
    pub certificate_check: CertificateCheck,
    /// Optional per-request TLS options (custom CA, client identity, protocol
    /// bounds, ciphers, ALPN, SNI servername).
    pub tls_options: TlsOptions,
}

impl PinnedRequest<'_> {
    /// Sends it as [`send_pinned_request`] does, through the outbound proxy the
    /// environment names where there is one, and keeps why it failed, as
    /// [`PinnedRequestError`] tells it.
    pub async fn send(
        self,
        policy: &SsrfPolicy,
        retry: &RetryConfig,
    ) -> Result<BoundedResponse, PinnedRequestError> {
        send_pinned(
            policy,
            retry,
            self,
            Route::OutboundProxy,
            Tls::Checked(TrustRoots::of_process()),
            None,
            true,
        )
        .await?
        .with_room_for_its_values(retry.max_response_bytes)
    }

    /// [`PinnedRequest::send`], of whose answer the first `most_lines` lines are read. The
    /// connection is closed on the rest, however long it is, so that a server which is still
    /// writing it stops.
    pub async fn send_for_lines(
        self,
        policy: &SsrfPolicy,
        retry: &RetryConfig,
        most_lines: usize,
    ) -> Result<BoundedResponse, PinnedRequestError> {
        let budget = BodyBudget::new(retry.max_response_bytes).of_lines(most_lines);
        send_pinned(
            policy,
            retry,
            self,
            Route::OutboundProxy,
            Tls::Checked(TrustRoots::of_process()),
            Some(&budget),
            true,
        )
        .await?
        .with_room_for_its_values(retry.max_response_bytes)
    }

    /// Sends it as [`send_pinned_request_direct`] does, never through a proxy,
    /// checking the certificate of an HTTPS server as `certificate_check`
    /// says, against this process's roots (see [`TrustRoots::of_process`]),
    /// and keeps why it failed, as [`PinnedRequestError`] tells it.
    pub async fn send_direct(
        self,
        policy: &SsrfPolicy,
        retry: &RetryConfig,
    ) -> Result<BoundedResponse, PinnedRequestError> {
        send_pinned(
            policy,
            retry,
            self,
            Route::Direct,
            Tls::Checked(TrustRoots::of_process()),
            None,
            true,
        )
        .await?
        .with_room_for_its_values(retry.max_response_bytes)
    }

    /// [`PinnedRequest::send_direct`], an HTTPS server's certificate checked
    /// against `roots` rather than this process's, and each piece of the
    /// answer's body taken from `budget`, if it shares one with others, as it
    /// arrives. What the values of the answer take is left to the caller: a
    /// script reads them within its own memory.
    pub async fn send_direct_trusting(
        self,
        policy: &SsrfPolicy,
        retry: &RetryConfig,
        roots: &TrustRoots,
        budget: Option<&BodyBudget>,
    ) -> Result<BoundedResponse, PinnedRequestError> {
        self.send_direct_trusting_with_decompress(policy, retry, roots, budget, true)
            .await
    }

    /// Like [`PinnedRequest::send_direct_trusting`], with explicit control over whether
    /// `Content-Encoding` responses are transparently decompressed (`decompress: false`
    /// keeps the raw compressed bytes and `Content-Encoding` header).
    pub async fn send_direct_trusting_with_decompress(
        self,
        policy: &SsrfPolicy,
        retry: &RetryConfig,
        roots: &TrustRoots,
        budget: Option<&BodyBudget>,
        decompress: bool,
    ) -> Result<BoundedResponse, PinnedRequestError> {
        send_pinned(
            policy,
            retry,
            self,
            Route::Direct,
            Tls::Checked(roots.clone()),
            budget,
            decompress,
        )
        .await
    }
}

/// Why a pinned request failed. Its text is Node's for the same failure where
/// Node's is known: the error message axios gives. It never holds the request's
/// address, which may have a token in it, and is logged by many (#17626).
#[derive(Debug, Error)]
pub enum PinnedRequestError {
    /// The SSRF checks refused the URL or one of its addresses.
    #[error(transparent)]
    Ssrf(#[from] SsrfError),
    /// No response came back.
    #[error("{reason}")]
    Unanswered {
        /// Why, as Node tells it.
        reason: Unanswered,
    },
    /// A response came back, but its body stopped before its end.
    #[error("aborted")]
    Aborted {
        /// The response's status.
        status: StatusCode,
        /// The response's headers.
        headers: HeaderMap,
        /// The bytes of the body read before it stopped.
        received: usize,
    },
    /// A response came back, but its compressed body could not be decoded.
    #[error("{message}")]
    DecodeFailed {
        /// The response's status.
        status: StatusCode,
        /// The response's headers.
        headers: HeaderMap,
        /// The bytes of the body read before decoding failed.
        received: usize,
        /// Node's message for the decode failure (e.g. `"incorrect header check"`).
        message: String,
    },
    /// A response came back with a body over the request's limit.
    #[error("Remote response exceeded the allowed size.")]
    TooLarge {
        /// The response's status.
        status: StatusCode,
        /// The response's headers.
        headers: HeaderMap,
        /// The bytes of the body read before reading stopped: none when its
        /// `Content-Length` said it was over.
        received: usize,
        /// The limit.
        max_bytes: usize,
    },
    /// A response came back once the [`BodyBudget`] it shares with others was spent, or its body
    /// was more than others had left of it.
    #[error("Remote response exceeded the allowed cumulative size.")]
    BudgetSpent {
        /// The response's status.
        status: StatusCode,
        /// The response's headers.
        headers: HeaderMap,
        /// The bytes of the body taken from the budget before.
        received: usize,
    },
    /// A response came back with JSON whose values would take too much memory.
    #[error("The values of the answer take more than {megabytes}\u{a0}MB of memory, so it was not read.")]
    TooManyValues {
        /// The response's status.
        status: StatusCode,
        /// The response's headers.
        headers: HeaderMap,
        /// The bytes of the body.
        received: usize,
        /// What its values may take.
        megabytes: usize,
    },
    /// A response came back for a request to this server while others held the memory for it.
    #[error("OneUptime is answering many large requests right now. Try again in a moment.")]
    NoMemory {
        /// The response's status.
        status: StatusCode,
        /// The response's headers.
        headers: HeaderMap,
        /// The bytes of the body read before reading stopped.
        received: usize,
    },
}

impl From<PinnedRequestError> for HttpClientError {
    fn from(error: PinnedRequestError) -> Self {
        match error {
            PinnedRequestError::Ssrf(error) => Self::Ssrf(error),
            PinnedRequestError::TooLarge { max_bytes, .. } => Self::ResponseTooLarge { max_bytes },
            PinnedRequestError::TooManyValues { megabytes, .. } => {
                Self::TooManyValues { megabytes }
            }
            failed => Self::Transport(failed.to_string()),
        }
    }
}

/// Why a pinned request got no response, as Node tells it.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Unanswered {
    /// Every address dialled refused the connection. They are in the order
    /// Node dials them: one family, then the other, in turn, starting with
    /// the first address's, and no address twice.
    #[error("{}", refused_words(.0))]
    Refused(Vec<SocketAddr>),
    /// Multiple addresses were dialled and failed with per-address errors
    /// (Node's `AggregateError`, joined by axios with `"; "`).
    #[error("{}", .0.join("; "))]
    Aggregate(Vec<String>),
    /// The server closed the connection before it answered.
    #[error("socket hang up")]
    HungUp,
    /// The server reset the connection before it answered.
    #[error("read ECONNRESET")]
    Reset,
    /// The server answered bytes that are not a valid HTTP status line.
    #[error("Parse Error: Expected HTTP/, RTSP/ or ICE/")]
    HttpParseError,
    /// The server's certificate was refused.
    #[error("{0}")]
    Certificate(CertificateProblem),
    /// The server's certificate did not match the requested hostname or IP.
    #[error("{0}")]
    NameMismatch(NameMismatch),
    /// The TLS handshake failed for another reason: no cipher both sides have,
    /// no TLS on that port.
    #[error("{words}")]
    Tls {
        /// Node's code for it, if there is one.
        code: Option<String>,
        /// Why, in words of its own.
        words: String,
    },
    /// Nothing was sent, for a setting of the request's: its TLS options, or the outbound proxy.
    #[error("{0}")]
    NotSent(String),
    /// A failure Node's words are not known for: reqwest's, with their causes.
    #[error("{0}")]
    Other(String),
}

/// Node's words for connections the addresses refused: each attempt's,
/// joined as axios joins them. The outbound proxy that refused is not named.
fn refused_words(addresses: &[SocketAddr]) -> String {
    if addresses.is_empty() {
        return "connect ECONNREFUSED".to_string();
    }
    let attempts: Vec<String> = addresses
        .iter()
        .map(|address| format!("connect ECONNREFUSED {}:{}", address.ip(), address.port()))
        .collect();
    attempts.join("; ")
}

/// The TLS of a pinned request.
#[derive(Debug, Clone)]
enum Tls {
    /// reqwest's own, as [`send_pinned_request`] and
    /// [`send_pinned_request_direct`] have always sent, trusting this
    /// process's roots (see [`TrustRoots::of_process`]).
    Reqwest,
    /// Ours: the request's [`CertificateCheck`] against these roots, keeping
    /// what Node would say of a certificate it refuses.
    Checked(TrustRoots),
}

/// How a pinned request reaches its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// Through the outbound proxy the environment names, if any.
    OutboundProxy,
    /// Straight to the pinned addresses, never through a proxy.
    Direct,
}

/// Adds `Content-Length: 0` on POST, PUT, and PATCH requests with no body (or an empty body)
/// unless the caller already specified `Content-Length` or `Transfer-Encoding` (#21664).
pub fn ensure_empty_body_content_length(
    method: &Method,
    headers: &mut HeaderMap,
    body: Option<&Bytes>,
) {
    let is_empty_body = body.is_none_or(Bytes::is_empty);
    if is_empty_body
        && matches!(*method, Method::POST | Method::PUT | Method::PATCH)
        && !headers.contains_key(http::header::CONTENT_LENGTH)
        && !headers.contains_key(http::header::TRANSFER_ENCODING)
    {
        headers.insert(http::header::CONTENT_LENGTH, HeaderValue::from_static("0"));
    }
}

async fn send_pinned(
    policy: &SsrfPolicy,
    retry: &RetryConfig,
    request: PinnedRequest<'_>,
    route: Route,
    tls: Tls,
    budget: Option<&BodyBudget>,
    decompress: bool,
) -> Result<BoundedResponse, PinnedRequestError> {
    let PinnedRequest {
        method,
        url,
        resolved_ips,
        mut headers,
        body,
        certificate_check,
        tls_options,
    } = request;
    ensure_empty_body_content_length(&method, &mut headers, body.as_ref());
    if decompress && !headers.contains_key(http::header::ACCEPT_ENCODING) {
        headers.insert(
            http::header::ACCEPT_ENCODING,
            HeaderValue::from_static(DEFAULT_ACCEPT_ENCODING),
        );
    }
    let validated_url = policy.validate_url_and_ips(url, &resolved_ips)?;
    let raw_host = validated_url.host_str().unwrap_or("");
    let host = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let literal = host.parse::<IpAddr>().ok();
    let port = validated_url.port_or_known_default().unwrap_or_default();
    let proxy = match route {
        Route::Direct => None,
        Route::OutboundProxy => ProxyConfig::of_process()
            .proxy_for(&validated_url)
            .map_err(|problem| not_sent(problem.to_string()))?,
    };
    let dialled = dial_order(
        literal
            .as_ref()
            .map_or(&resolved_ips[..], std::slice::from_ref),
        port,
    );

    // A name of the request's own for the handshake (`servername`). rustls is told it by the
    // URL alone; the addresses dialled stay the checked ones.
    let mut transport_url = validated_url.clone();
    let mut dial_host = host.clone();
    let mut transport_is_literal = literal.is_some();
    let servername = tls_options.servername.as_deref().filter(|name| {
        validated_url.scheme() == "https" && !name.is_empty() && name.parse::<IpAddr>().is_err()
    });
    if let Some(sni) = servername {
        let _ = ServerName::try_from(sni)
            .map_err(|err| not_sent(format!("Invalid TLS servername '{sni}': {err}")))?;
        if tls::IS_NAMED_BY_THE_URL {
            if proxy.is_some() && !sni.eq_ignore_ascii_case(&host) {
                return Err(not_sent(format!(
                    "Custom TLS servername '{sni}' cannot differ from validated target host '{host}' when routing through an outbound proxy."
                )));
            }
            if !headers.contains_key(http::header::HOST) {
                let orig_authority = match validated_url.port() {
                    Some(explicit_port) => format!("{raw_host}:{explicit_port}"),
                    None => raw_host.to_string(),
                };
                if let Ok(hv) = HeaderValue::from_str(&orig_authority) {
                    headers.insert(http::header::HOST, hv);
                }
            }
            transport_url
                .set_host(Some(sni))
                .map_err(|err| not_sent(format!("Invalid TLS servername '{sni}': {err}")))?;
            dial_host = sni.to_string();
            transport_is_literal = false;
        }
    }

    let own_tls: Option<ClientTls> = match tls {
        Tls::Reqwest => None,
        Tls::Checked(roots) => Some(
            node_tls_config_with_options(certificate_check, &roots, &tls_options)
                .map_err(not_sent)?,
        ),
    };

    let build_client = |pinned_ips: Option<Vec<IpAddr>>,
                        connect_timeout: Option<Duration>,
                        total_timeout: Duration,
                        unanswered_addrs: &[SocketAddr]|
     -> Result<Client, PinnedRequestError> {
        let mut builder = Client::builder()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .redirect(redirect::Policy::none())
            .timeout(total_timeout);
        builder = match &own_tls {
            None => trusting_process_roots(builder),
            Some(tls) => tls.onto(builder),
        };
        if let Some(limit) = connect_timeout {
            builder = connecting_within(builder, limit);
        }
        builder = match (&proxy, pinned_ips.filter(|ips| !ips.is_empty())) {
            (Some(proxy), _) => client_through(builder, proxy.clone()),
            (None, Some(ips)) => pinned_client_direct(builder, &dial_host, ips),
            (None, None) => builder.no_proxy(),
        };
        builder
            .build()
            .map_err(|error| PinnedRequestError::Unanswered {
                reason: unanswered(&error, unanswered_addrs),
            })
    };

    // The addresses a refusal names: behind a proxy none of these is dialled.
    let refusing: &[SocketAddr] = if proxy.is_some() { &[] } else { &dialled };
    let attempts = retry.max_attempts.max(1);
    let mut attempt = 0u32;
    loop {
        let attempt_started = Instant::now();
        let outcome = if refusing.len() > 1 {
            send_across_addresses(
                &dialled,
                retry.request_timeout,
                &build_client,
                &method,
                &transport_url,
                &headers,
                body.as_ref(),
            )
            .await
        } else {
            let pinned_ips = (!transport_is_literal && !dialled.is_empty())
                .then(|| dialled.iter().map(SocketAddr::ip).collect::<Vec<_>>());
            let client = build_client(pinned_ips, None, retry.request_timeout, refusing)?;
            let mut req = client
                .request(method.clone(), transport_url.clone())
                .headers(headers.clone());
            if let Some(ref payload) = body {
                req = req.body(payload.clone());
            }
            req.send()
                .outside()
                .await
                .map_err(|error| PinnedRequestError::Unanswered {
                    reason: if proxy.is_some() {
                        unanswered_through_a_proxy(&error, &validated_url)
                    } else {
                        unanswered(&error, refusing)
                    },
                })
        };
        let resp = match outcome {
            Ok(resp) => {
                crate::metrics::record_request(
                    method.as_str(),
                    url,
                    resp.status().as_u16(),
                    attempt_started.elapsed(),
                );
                resp
            }
            Err(error) => {
                crate::metrics::record_request(method.as_str(), url, 0, attempt_started.elapsed());
                return Err(error);
            }
        };
        let status = resp.status();
        let mut resp_headers = resp.headers().clone();

        // Of a request over http, which has no tunnel, the proxy's refusal comes as an answer. A
        // server never gives this one.
        let is_the_proxys = proxy.is_some() && validated_url.scheme() == "http";
        if is_the_proxys && status == StatusCode::PROXY_AUTHENTICATION_REQUIRED {
            return Err(not_sent(proxy_wants_a_login(&validated_url)));
        }

        if is_retryable_status(status) && attempt + 1 < attempts {
            let delay = resp_headers
                .get(http::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| parse_retry_after(s, Utc::now(), retry.max_delay))
                .unwrap_or_else(|| backoff_delay(retry.base_delay, retry.max_delay, attempt));
            tokio::time::sleep(delay).await;
            attempt += 1;
            continue;
        }

        let bytes = read_bounded_body(
            resp,
            &method,
            &mut resp_headers,
            retry.max_response_bytes,
            budget,
            decompress,
        )
        .await?;
        return Ok(BoundedResponse {
            status,
            headers: resp_headers,
            body: bytes,
        });
    }
}

/// Dials each address in `dialled` (Node's order) one at a time so mixed
/// per-address connect failures keep each address's own error instead of
/// blaming every address on the last failure.
async fn send_across_addresses<F>(
    dialled: &[SocketAddr],
    total_timeout: Duration,
    build_client: &F,
    method: &Method,
    transport_url: &url::Url,
    headers: &HeaderMap,
    body: Option<&Bytes>,
) -> Result<reqwest::Response, PinnedRequestError>
where
    F: Fn(
        Option<Vec<IpAddr>>,
        Option<Duration>,
        Duration,
        &[SocketAddr],
    ) -> Result<Client, PinnedRequestError>,
{
    let started = Instant::now();
    let mut connect_errors: Vec<(io::ErrorKind, String)> = Vec::with_capacity(dialled.len());

    for (idx, &addr) in dialled.iter().enumerate() {
        let remaining = total_timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() && !connect_errors.is_empty() {
            break;
        }
        // Whoever asked may give up before the request's own time is over.
        let to_connect = time_left().map_or(remaining, |left| left.min(remaining));
        let left = (dialled.len() - idx) as u32;
        let is_silence = |(kind, _): &(io::ErrorKind, String)| *kind == io::ErrorKind::TimedOut;
        let per_connect = match left {
            // There is more to tell than that the request's time is over.
            1 if !connect_errors.iter().all(is_silence) => ending_before(to_connect),
            1 => remaining,
            several => (to_connect / several).min(HTTP_ADDRESS_TIME),
        }
        .max(Duration::from_millis(1));
        let client = build_client(
            Some(vec![addr.ip()]),
            Some(per_connect),
            remaining.max(Duration::from_millis(1)),
            &[addr],
        )?;
        let mut req = client
            .request(method.clone(), transport_url.clone())
            .headers(headers.clone());
        if let Some(payload) = body {
            req = req.body(payload.clone());
        }
        match req.send().outside().await {
            Ok(resp) => return Ok(resp),
            Err(error) => {
                if let Some(failure) = classify_connect_failure(&error, addr) {
                    connect_errors.push(failure);
                    continue;
                }
                return Err(PinnedRequestError::Unanswered {
                    reason: unanswered(&error, &[addr]),
                });
            }
        }
    }

    let is_refusal = |(kind, _): &(_, String)| *kind == io::ErrorKind::ConnectionRefused;
    let all_refused =
        connect_errors.len() == dialled.len() && connect_errors.iter().all(is_refusal);
    let reason = if all_refused {
        Unanswered::Refused(dialled.to_vec())
    } else {
        Unanswered::Aggregate(connect_errors.into_iter().map(|(_, msg)| msg).collect())
    };
    Err(PinnedRequestError::Unanswered { reason })
}

/// Node's words for an `address` that was not connected to for a reason of this kind, if it is
/// one they are known for.
fn connect_words(kind: io::ErrorKind, address: SocketAddr) -> Option<String> {
    let code = match kind {
        io::ErrorKind::ConnectionRefused => "ECONNREFUSED",
        io::ErrorKind::TimedOut => "ETIMEDOUT",
        io::ErrorKind::NetworkUnreachable => "ENETUNREACH",
        io::ErrorKind::HostUnreachable => "EHOSTUNREACH",
        io::ErrorKind::AddrNotAvailable => "EADDRNOTAVAIL",
        io::ErrorKind::PermissionDenied => "EACCES",
        _ => return None,
    };
    Some(format!(
        "connect {code} {}:{}",
        address.ip(),
        address.port()
    ))
}

/// What Node says when none of a server's several addresses was connected to.
fn none_connected(unreached: &[Unreached]) -> Unanswered {
    let is_refusal = |one: &Unreached| one.error.kind() == io::ErrorKind::ConnectionRefused;
    if unreached.iter().all(is_refusal) {
        return Unanswered::Refused(unreached.iter().map(|one| one.address).collect());
    }
    let words = |Unreached { address, error }: &Unreached| {
        connect_words(error.kind(), *address)
            .unwrap_or_else(|| format!("connect {}:{} ({error})", address.ip(), address.port()))
    };
    Unanswered::Aggregate(unreached.iter().map(words).collect())
}

/// If `error` happened while establishing the TCP connection to `addr` (before
/// TLS or HTTP), returns its kind and Node's words so the caller can try
/// the next address and build a per-address aggregate error.
fn classify_connect_failure(
    error: &reqwest::Error,
    addr: SocketAddr,
) -> Option<(io::ErrorKind, String)> {
    // A TLS error means TCP connect succeeded; do not fall back to another IP.
    if causes(error).any(tls::is_of_tls) {
        return None;
    }
    let told = causes(error).find_map(|cause| {
        let kind = cause.downcast_ref::<io::Error>()?.kind();
        Some((kind, connect_words(kind, addr)?))
    });
    if told.is_some() || !error.is_connect() {
        return told;
    }
    if error.is_timeout() {
        let kind = io::ErrorKind::TimedOut;
        return Some((kind, connect_words(kind, addr)?));
    }
    let words = format!(
        "connect {}:{} ({})",
        addr.ip(),
        addr.port(),
        chain_words(error)
    );
    Some((io::ErrorKind::Other, words))
}

/// A request that could not be sent as it is set up: its TLS config, or the outbound proxy.
fn not_sent(words: String) -> PinnedRequestError {
    PinnedRequestError::Unanswered {
        reason: Unanswered::NotSent(words),
    }
}

/// The addresses a request dials, in the order Node dials them.
fn dial_order(ips: &[IpAddr], port: u16) -> Vec<SocketAddr> {
    let with_port = |ip: &IpAddr| SocketAddr::new(*ip, port);
    in_nodes_order(ips.iter().map(with_port))
}

/// The certificate refusal `error`, or one of its causes, is: one a client
/// made with [`crate::tls::node_tls_config`] refused, in Node's words.
pub fn certificate_problem(error: &(dyn StdError + 'static)) -> Option<CertificateProblem> {
    causes(error).find_map(|cause| match Failure::of(cause)? {
        Failure::Certificate(problem) => Some(problem),
        _ => None,
    })
}

/// The name mismatch `error`, or one of its causes, is: a certificate that does
/// not name the host it was asked for, in Node's words.
pub fn certificate_name_mismatch(error: &(dyn StdError + 'static)) -> Option<NameMismatch> {
    causes(error).find_map(|cause| match Failure::of(cause)? {
        Failure::Name(mismatch) => Some(mismatch),
        _ => None,
    })
}

/// Node's code (`error.code`) for the failure of TLS `error`, or one of its causes, is:
/// `CERT_HAS_EXPIRED`, `ERR_SSL_WRONG_VERSION_NUMBER`. `None` for another failure, and for one
/// Node had no code for.
pub fn tls_failure_code(error: &(dyn StdError + 'static)) -> Option<String> {
    causes(error).find_map(Failure::of)?.code()
}

/// Why the TLS connection ended that `error`, or one of its causes, is about. `None` for another
/// failure.
pub fn tls_error(error: &(dyn StdError + 'static)) -> Option<TlsError> {
    causes(error).find_map(tls::reason)
}

/// Why a request of a client of the caller's own got no response, as Node
/// tells it, `dialled` being the addresses it tried in Node's order
/// ([`node_dial_order`]).
pub fn unanswered_reason(error: &reqwest::Error, dialled: &[SocketAddr]) -> Unanswered {
    unanswered(error, dialled)
}

/// Formats a list of failed TCP connection attempts in Node's exact multi-address wording.
pub fn unanswered_of_unreached(unreached: &[Unreached]) -> Unanswered {
    none_connected(unreached)
}

/// Node's code for why a request of a client of the caller's own got no
/// response (`error.code`, as axios keeps it): `ENOTFOUND`, `ECONNREFUSED`,
/// `UNABLE_TO_GET_ISSUER_CERT_LOCALLY`. A certificate's refusal is known from a
/// client made with [`crate::tls::node_tls_config`]. `None` where Node's code is
/// not known.
pub fn unanswered_code(error: &reqwest::Error) -> Option<String> {
    let known = causes(error).find_map(|cause| {
        let io = cause
            .downcast_ref::<io::Error>()
            .and_then(|io| match io.kind() {
                io::ErrorKind::ConnectionRefused => Some("ECONNREFUSED"),
                io::ErrorKind::ConnectionReset => Some("ECONNRESET"),
                io::ErrorKind::TimedOut => Some("ETIMEDOUT"),
                io::ErrorKind::NetworkUnreachable => Some("ENETUNREACH"),
                io::ErrorKind::HostUnreachable => Some("EHOSTUNREACH"),
                _ => None,
            });
        let tls = Failure::of(cause).and_then(|failure| failure.code());
        let hung_up = cause
            .downcast_ref::<hyper::Error>()
            .filter(|error| error.is_incomplete_message())
            .map(|_| "ECONNRESET");
        tls.or_else(|| io.or(hung_up).map(ToString::to_string))
    });
    if known.is_some() {
        return known;
    }
    // A name's failed lookup has no kind of its own: getaddrinfo's words tell it.
    let words = chain_words(error);
    if words.contains("dns error") {
        let code = match got_no_answer(&words) {
            true => "EAI_AGAIN",
            false => "ENOTFOUND",
        };
        return Some(code.to_string());
    }
    // axios gives up on a request that takes too long with a code of its own.
    error.is_timeout().then(|| "ECONNABORTED".to_string())
}

/// The addresses a request to `ips` on `port` dials, in the order Node dials
/// them.
pub fn node_dial_order(ips: &[IpAddr], port: u16) -> Vec<SocketAddr> {
    dial_order(ips, port)
}

/// Why a request that got no response failed, from the causes reqwest's error
/// holds.
fn unanswered(error: &reqwest::Error, dialled: &[SocketAddr]) -> Unanswered {
    causes(error)
        .find_map(|cause| known_cause(cause, dialled))
        .unwrap_or_else(|| Unanswered::Other(chain_words(error)))
}

/// What the outbound proxy answered that opened no connection for the request which failed with
/// `error`. `None` when that was not the reason or its status is not known, and for `407`.
pub fn refused_tunnel(error: &reqwest::Error) -> Option<TunnelRefused> {
    causes(error).find_map(TunnelRefused::inside).copied()
}

/// Why a request to `url` that went through the outbound proxy got no response.
fn unanswered_through_a_proxy(error: &reqwest::Error, url: &url::Url) -> Unanswered {
    if let Some(failure) = causes(error).find_map(Failure::of_a_proxy) {
        return Unanswered::NotSent(no_tls_with_the_proxy(&failure, url));
    }
    if let Some(refused) = refused_tunnel(error) {
        return Unanswered::NotSent(proxy_opened_no_connection(Some(refused), url));
    }
    // Nobody but the proxy was dialled, and over http it is the only one to connect to.
    let is_http = url.scheme() == "http";
    match unanswered(error, &[]) {
        Unanswered::Refused(_) => Unanswered::NotSent(proxy_not_reached(url)),
        Unanswered::Other(_) if is_http && error.is_connect() => {
            Unanswered::NotSent(proxy_not_reached(url))
        }
        Unanswered::Other(words) => {
            proxy_refused(&words, url).map_or(Unanswered::Other(words), Unanswered::NotSent)
        }
        reason => reason,
    }
}

/// What Node would say of a failure `cause` caused, if it is one Node's words
/// are known for.
fn known_cause(cause: &(dyn StdError + 'static), dialled: &[SocketAddr]) -> Option<Unanswered> {
    let of_a_server = |none: &&NotConnected| !none.is_of_the_proxy();
    if let Some(none) = NotConnected::inside(cause).filter(of_a_server) {
        return Some(none_connected(none.unreached()));
    }
    let io = cause
        .downcast_ref::<io::Error>()
        .and_then(|io| match io.kind() {
            io::ErrorKind::ConnectionRefused => Some(Unanswered::Refused(dialled.to_vec())),
            io::ErrorKind::ConnectionReset => Some(Unanswered::Reset),
            _ => None,
        });
    let tls = Failure::of(cause).map(|failure| match failure {
        Failure::Certificate(problem) => Unanswered::Certificate(problem),
        Failure::Name(mismatch) => Unanswered::NameMismatch(mismatch),
        Failure::Other { code, words } => Unanswered::Tls { code, words },
    });
    let hyper_err = cause.downcast_ref::<hyper::Error>().and_then(|error| {
        if error.is_incomplete_message() {
            Some(Unanswered::HungUp)
        } else if error.is_parse() && error.to_string().contains("invalid HTTP version") {
            Some(Unanswered::HttpParseError)
        } else {
            None
        }
    });
    io.or(tls).or(hyper_err)
}

/// `error` and its causes, outermost first. An I/O error's `source` passes
/// over the error it wraps, so that is taken instead, and an error of TLS
/// names none, so the I/O error in it is.
pub fn causes<'a>(
    error: &'a (dyn StdError + 'static),
) -> impl Iterator<Item = &'a (dyn StdError + 'static)> {
    std::iter::successors(Some(error), |&cause| cause_of(cause))
}

/// The error `error` wraps, if any.
fn cause_of<'a>(error: &'a (dyn StdError + 'static)) -> Option<&'a (dyn StdError + 'static)> {
    match error.downcast_ref::<io::Error>() {
        Some(io) => io.get_ref().map(without_bounds),
        None => tls::inside(error).or_else(|| error.source()),
    }
}

fn without_bounds<'a>(
    error: &'a (dyn StdError + Send + Sync + 'static),
) -> &'a (dyn StdError + 'static) {
    error
}

/// reqwest's words for `error`, each cause's after them, without the address it names.
fn chain_words(error: &reqwest::Error) -> String {
    let mut words = error.to_string();
    if let Some(url) = error.url() {
        words = words.replace(&format!(" for url ({url})"), "");
    }
    let mut source = error.source();
    while let Some(cause) = source {
        words = format!("{words}: {cause}");
        source = cause.source();
    }
    words
}

/// The body of `answer`, which a client of the caller's own got: up to
/// `max_bytes`, unpacked where it was sent packed.
///
/// # Errors
///
/// [`PinnedRequestError::TooLarge`] when it is over that, and as a pinned
/// request's when its values would take too much memory, when it stops before
/// its end or when it cannot be unpacked.
pub async fn read_answer(
    answer: reqwest::Response,
    max_bytes: usize,
) -> Result<Bytes, PinnedRequestError> {
    let (status, mut headers) = (answer.status(), answer.headers().clone());
    let body = read_bounded_body(answer, &Method::GET, &mut headers, max_bytes, None, true).await?;
    let read = BoundedResponse {
        status,
        headers,
        body,
    };
    Ok(read.with_room_for_its_values(max_bytes)?.body)
}

/// The response's body, up to `max_bytes`: a body over that is refused by its
/// `Content-Length` before any of it is read, else once the bytes read pass it.
/// What is read for a request to this server counts towards the memory that all share.
/// One that shares a `budget` with others may hold what is left of it when its
/// reading starts, and is read no further than the others leave it (Node's
/// `HTTPResponseBodyReader`). Of one that is read by lines, what follows the last of
/// them is left unread.
async fn read_bounded_body(
    mut resp: reqwest::Response,
    method: &Method,
    headers: &mut HeaderMap,
    raw_max_bytes: usize,
    budget: Option<&BodyBudget>,
    allow_decompress: bool,
) -> Result<Bytes, PinnedRequestError> {
    let status = resp.status();
    let encodings = parse_content_encodings(headers);
    let decompress =
        allow_decompress && *method != Method::HEAD && has_supported_encoding(&encodings);
    if decompress {
        headers.remove(http::header::CONTENT_ENCODING);
        headers.remove(http::header::CONTENT_LENGTH);
    }
    let budget_spent = |received: usize| PinnedRequestError::BudgetSpent {
        status,
        headers: headers.clone(),
        received,
    };
    let max_bytes = match budget.map(BodyBudget::left) {
        Some(0) => return Err(budget_spent(0)),
        Some(left) => raw_max_bytes.min(left),
        None => raw_max_bytes,
    };
    let too_large = |received: usize| PinnedRequestError::TooLarge {
        status,
        headers: headers.clone(),
        received,
        max_bytes,
    };
    let is_of_lines = budget.is_some_and(BodyBudget::is_of_lines);

    if decompress {
        let wire_limit = raw_max_bytes;
        if resp
            .content_length()
            .is_some_and(|length| length > wire_limit as u64)
        {
            return Err(too_large(0));
        }
        let mut raw = Vec::new();
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    let next = raw.len().saturating_add(chunk.len());
                    if next > wire_limit {
                        return Err(too_large(next));
                    }
                    raw.extend_from_slice(&chunk);
                    if answer_memory::hold(raw.len()).is_err() {
                        return Err(PinnedRequestError::NoMemory {
                            status,
                            headers: headers.clone(),
                            received: raw.len(),
                        });
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    return Err(PinnedRequestError::Aborted {
                        status,
                        headers: headers.clone(),
                        received: raw.len(),
                    });
                }
            }
        }
        let decoded = decompress_bounded(&raw, &encodings, max_bytes, false, |chunk, written| {
            let end = budget.and_then(|budget| budget.end_of_lines(chunk));
            let take_len = end.unwrap_or(chunk.len());
            let received = written.saturating_add(take_len);
            if received > max_bytes {
                if let Some(budget) = budget {
                    budget.take_up_to(take_len);
                }
                return Err(DecompressError::TooLarge { received });
            }
            if budget.is_some_and(|budget| !budget.take(take_len)) {
                return Err(DecompressError::BudgetSpent { received: written });
            }
            if answer_memory::hold(received).is_err() {
                return Err(DecompressError::NoMemory { received });
            }
            Ok(match end {
                Some(limit) => ChunkControl::StopAfter(limit),
                None => ChunkControl::Continue,
            })
        });
        return match decoded {
            Ok(bytes) => Ok(Bytes::from(bytes)),
            Err(DecompressError::TooLarge { received }) => Err(too_large(received)),
            Err(DecompressError::BudgetSpent { received }) => Err(budget_spent(received)),
            Err(DecompressError::NoMemory { received }) => Err(PinnedRequestError::NoMemory {
                status,
                headers: headers.clone(),
                received,
            }),
            Err(DecompressError::InvalidData(message)) => Err(PinnedRequestError::DecodeFailed {
                status,
                headers: headers.clone(),
                received: 0,
                message,
            }),
        };
    }

    let length = resp.content_length().filter(|_| !is_of_lines);
    if length.is_some_and(|length| length > max_bytes as u64) {
        return Err(too_large(0));
    }
    let mut body = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(mut chunk)) => {
                let end = budget.and_then(|budget| budget.end_of_lines(&chunk));
                chunk.truncate(end.unwrap_or(chunk.len()));
                let received = body.len().saturating_add(chunk.len());
                if received > max_bytes {
                    if let Some(budget) = budget {
                        budget.take_up_to(chunk.len());
                    }
                    return Err(too_large(received));
                }
                if budget.is_some_and(|budget| !budget.take(chunk.len())) {
                    return Err(budget_spent(body.len()));
                }
                body.extend_from_slice(&chunk);
                if answer_memory::hold(body.len()).is_err() {
                    return Err(PinnedRequestError::NoMemory {
                        status,
                        headers: headers.clone(),
                        received: body.len(),
                    });
                }
                if end.is_some() {
                    return Ok(Bytes::from(body));
                }
            }
            Ok(None) => return Ok(Bytes::from(body)),
            Err(error) => {
                if let Some(message) = decode_failure_message(&error) {
                    return Err(PinnedRequestError::DecodeFailed {
                        status,
                        headers: headers.clone(),
                        received: body.len(),
                        message,
                    });
                }
                return Err(PinnedRequestError::Aborted {
                    status,
                    headers: headers.clone(),
                    received: body.len(),
                });
            }
        }
    }
}

/// If `error` is a gzip/deflate decompression failure (rather than a truncated
/// connection or hyper framing abort), returns Node's zlib message
/// (`"incorrect header check"`).
fn decode_failure_message(error: &reqwest::Error) -> Option<String> {
    if causes(error).any(|cause| cause.downcast_ref::<hyper::Error>().is_some()) {
        return None;
    }
    for cause in causes(error) {
        if let Some(io) = cause.downcast_ref::<io::Error>() {
            if matches!(
                io.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData
            ) {
                return Some("incorrect header check".to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    use std::net::Ipv4Addr;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    /// What a GET of `https://pinned.test` gets from a server on 127.0.0.1
    /// presenting a certificate for `name` that a test CA signed, trusting
    /// that CA unless `untrusting`, as [`PinnedRequest::send_direct`] sends.
    async fn get_from_test_ca(
        name: &str,
        untrusting: bool,
    ) -> Result<Result<Bytes, PinnedRequestError>, Box<dyn std::error::Error + Send + Sync>> {
        let mut ca = CertificateParams::new(Vec::<String>::new())?;
        ca.distinguished_name.push(DnType::CommonName, "Test Root");
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca, KeyPair::generate()?)?;
        let key = KeyPair::generate()?;
        let leaf = CertificateParams::new(vec![name.to_string()])?.signed_by(&key, &ca)?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let chain = vec![leaf.der().clone()];
        let leaf_key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, leaf_key)?;
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await?;
            let mut stream = acceptor.accept(socket).await?;
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request).await?;
            stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\ntls ok")
                .await?;
            stream.shutdown().await
        });

        let roots = match untrusting {
            true => TrustRoots::of_pem(b""),
            false => TrustRoots::of_pem(ca.pem().as_bytes()),
        };
        let request = PinnedRequest {
            method: Method::GET,
            url: &format!("https://pinned.test:{port}/"),
            resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            headers: HeaderMap::new(),
            body: None,
            certificate_check: CertificateCheck::Required,
            tls_options: TlsOptions::default(),
        };
        let policy = SsrfPolicy {
            allowlist: vec![crate::AllowlistEntry::ExactHost("pinned.test".to_string())],
            ..SsrfPolicy::default()
        };
        let retry = RetryConfig {
            max_attempts: 1,
            ..RetryConfig::default()
        };
        let sent = send_pinned(
            &policy,
            &retry,
            request,
            Route::Direct,
            Tls::Checked(roots),
            None,
            true,
        );
        let sent = tokio::time::timeout(Duration::from_secs(20), sent).await?;
        server.abort();
        Ok(sent.map(|response| response.body))
    }

    #[tokio::test]
    async fn a_certificate_a_trusted_root_signed_is_taken_for_the_name_it_holds() -> TestResult {
        let taken = get_from_test_ca("pinned.test", false).await?;
        assert_eq!(taken?, Bytes::from_static(b"tls ok"));

        // For another name, Node's exact altname mismatch sentence is returned.
        let refused = get_from_test_ca("other.test", false).await?;
        let expected = "Hostname/IP does not match certificate's altnames: Host: pinned.test. is not in the cert's altnames: DNS:other.test";
        assert!(
            matches!(
                &refused,
                Err(PinnedRequestError::Unanswered {
                    reason: Unanswered::NameMismatch(mismatch),
                    ..
                }) if mismatch.to_string() == expected
            ),
            "{refused:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn no_certificate_is_taken_without_a_root_to_check_it_against() -> TestResult {
        let refused = get_from_test_ca("pinned.test", true).await?;
        assert_eq!(
            refused.map_err(|error| error.to_string()),
            Err(CertificateProblem::FirstUnverified.to_string())
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_first_lines_of_an_answer_are_read_and_its_server_is_left() -> TestResult {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request).await?;
            // It is far longer than what may be read.
            let head = "HTTP/1.1 200 OK\r\ncontent-length: 1000000000\r\n\r\n";
            stream.write_all(head.as_bytes()).await?;
            let closed = loop {
                if let Err(error) = stream.write_all(b"one\ntwo\nthr").await {
                    break error;
                }
            };
            Ok::<_, io::Error>(closed)
        });
        let request = PinnedRequest {
            method: Method::GET,
            url: &format!("http://pinned.test:{port}/"),
            resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            headers: HeaderMap::new(),
            body: None,
            certificate_check: CertificateCheck::Required,
            tls_options: TlsOptions::default(),
        };
        let policy = SsrfPolicy {
            allowlist: vec![crate::AllowlistEntry::ExactHost("pinned.test".to_string())],
            ..SsrfPolicy::default()
        };
        let retry = RetryConfig::default();
        let sent = request.send_for_lines(&policy, &retry, 3);
        let answer = tokio::time::timeout(Duration::from_secs(20), sent).await??;
        assert_eq!(answer.body, Bytes::from_static(b"one\ntwo\nthrone\n"));
        tokio::time::timeout(Duration::from_secs(20), server).await???;
        Ok(())
    }

    #[test]
    fn node_dials_each_family_in_turn_and_no_address_twice() {
        let v4 = |last: u8| IpAddr::V4(Ipv4Addr::new(192, 0, 2, last));
        let v6 =
            |last: u16| IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, last));
        let order = dial_order(&[v6(1), v6(2), v4(1), v6(1), v6(3), v4(2), v4(1)], 443);
        let expected: Vec<SocketAddr> = [v6(1), v4(1), v6(2), v4(2), v6(3)]
            .into_iter()
            .map(|ip| SocketAddr::new(ip, 443))
            .collect();
        assert_eq!(order, expected);
        assert_eq!(dial_order(&[], 80), Vec::new());
    }

    #[tokio::test]
    async fn sni_override_multi_address_failover_and_bad_gzip_decode_errors() -> TestResult {
        // 1. HTTPS SNI servername override: connect to 127.0.0.1 for https://origin.test while
        // presenting a cert issued for `sni.test` and preserving `Host: origin.test:<port>`.
        let mut ca_params = CertificateParams::new(Vec::<String>::new())?;
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "SNI Root");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate()?)?;
        let leaf_key = KeyPair::generate()?;
        let leaf =
            CertificateParams::new(vec!["sni.test".to_string()])?.signed_by(&leaf_key, &ca)?;
        let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
        )?;
        let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
        let tls_listener = TcpListener::bind("127.0.0.1:0").await?;
        let tls_port = tls_listener.local_addr()?.port();
        let tls_server = tokio::spawn(async move {
            if let Ok((stream, _)) = tls_listener.accept().await {
                if let Ok(mut tls_stream) = acceptor.accept(stream).await {
                    let mut buf = [0u8; 2048];
                    let n = tls_stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let has_host = req.to_ascii_lowercase().contains("host: origin.test");
                    let body = if has_host {
                        "sni-host-ok"
                    } else {
                        "missing-host"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = tls_stream.write_all(resp.as_bytes()).await;
                    let _ = tls_stream.shutdown().await;
                }
            }
        });
        let roots = TrustRoots::of_pem(ca.pem().as_bytes());
        let policy = SsrfPolicy {
            allowlist: vec![
                crate::AllowlistEntry::ExactHost("origin.test".to_string()),
                crate::AllowlistEntry::ExactHost("multi.test".to_string()),
            ],
            ..SsrfPolicy::default()
        };
        let retry = RetryConfig {
            max_attempts: 1,
            request_timeout: Duration::from_secs(5),
            ..RetryConfig::default()
        };
        let url = format!("https://origin.test:{tls_port}/check");
        let resp = send_pinned(
            &policy,
            &retry,
            PinnedRequest {
                method: Method::GET,
                url: &url,
                resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
                headers: HeaderMap::new(),
                body: None,
                certificate_check: CertificateCheck::Required,
                tls_options: TlsOptions {
                    servername: Some("sni.test".to_string()),
                    ..TlsOptions::default()
                },
            },
            Route::Direct,
            Tls::Checked(roots.clone()),
            None,
            true,
        )
        .await?;
        tls_server.abort();
        assert_eq!(resp.body, Bytes::from_static(b"sni-host-ok"));

        // Invalid SNI servername fails cleanly before connecting.
        let bad_sni = send_pinned(
            &policy,
            &retry,
            PinnedRequest {
                method: Method::GET,
                url: &url,
                resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
                headers: HeaderMap::new(),
                body: None,
                certificate_check: CertificateCheck::Required,
                tls_options: TlsOptions {
                    servername: Some("not a valid host!".to_string()),
                    ..TlsOptions::default()
                },
            },
            Route::Direct,
            Tls::Checked(roots),
            None,
            true,
        )
        .await;
        assert!(bad_sni.is_err());

        // 2. Multi-address failover: first address is an unused loopback IPv6 (or closed port),
        // second address is our listening 127.0.0.1 HTTP server returning a body and bad gzip.
        let http_listener = TcpListener::bind("127.0.0.1:0").await?;
        let http_port = http_listener.local_addr()?.port();
        let http_server = tokio::spawn(async move {
            for idx in 0..2 {
                if let Ok((mut stream, _)) = http_listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    let resp = if idx == 0 {
                        "HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nfailover!"
                            .as_bytes()
                            .to_vec()
                    } else {
                        b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 6\r\nConnection: close\r\n\r\nnotgz!".to_vec()
                    };
                    let _ = stream.write_all(&resp).await;
                    let _ = stream.shutdown().await;
                }
            }
        });
        let multi_url = format!("http://multi.test:{http_port}/");
        // Probe a second loopback IP (::1) where nothing listens on `http_port`, then fall over to 127.0.0.1.
        let failover = send_pinned(
            &policy,
            &retry,
            PinnedRequest {
                method: Method::POST,
                url: &multi_url,
                resolved_ips: vec![
                    IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
                    IpAddr::V4(Ipv4Addr::LOCALHOST),
                ],
                headers: HeaderMap::new(),
                body: Some(Bytes::from_static(b"hello")),
                certificate_check: CertificateCheck::Required,
                tls_options: TlsOptions::default(),
            },
            Route::Direct,
            Tls::Reqwest,
            None,
            true,
        )
        .await?;
        assert_eq!(failover.body, Bytes::from_static(b"failover!"));

        // Corrupt gzip response triggers DecodeFailed with Node's "incorrect header check".
        let bad_gzip = send_pinned(
            &policy,
            &retry,
            PinnedRequest {
                method: Method::GET,
                url: &multi_url,
                resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
                headers: HeaderMap::new(),
                body: None,
                certificate_check: CertificateCheck::Required,
                tls_options: TlsOptions::default(),
            },
            Route::Direct,
            Tls::Reqwest,
            None,
            true,
        )
        .await;
        http_server.abort();
        assert!(
            matches!(
                bad_gzip,
                Err(PinnedRequestError::DecodeFailed { ref message, .. })
                    if message == "incorrect header check"
            ),
            "expected DecodeFailed, got {bad_gzip:?}"
        );

        // 3. All addresses refused across multiple IPs -> Unanswered::Refused.
        let closed_port = ou_runtime::testing::port_of_its_own()?;
        let closed_url = format!("http://multi.test:{closed_port}/");
        let all_refused = send_pinned(
            &policy,
            &retry,
            PinnedRequest {
                method: Method::GET,
                url: &closed_url,
                resolved_ips: vec![
                    IpAddr::V4(Ipv4Addr::LOCALHOST),
                    IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
                ],
                headers: HeaderMap::new(),
                body: None,
                certificate_check: CertificateCheck::Required,
                tls_options: TlsOptions::default(),
            },
            Route::Direct,
            Tls::Reqwest,
            None,
            true,
        )
        .await;
        assert!(
            matches!(
                all_refused,
                Err(PinnedRequestError::Unanswered {
                    reason: Unanswered::Refused(ref addrs),
                    ..
                }) if addrs.len() == 2
            ),
            "expected Refused with 2 addrs, got {all_refused:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn empty_post_put_patch_send_content_length_zero_for_411_servers() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                    let has_zero_len = req.contains("\r\ncontent-length: 0\r\n");
                    let reply = if has_zero_len {
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                            .as_slice()
                    } else {
                        b"HTTP/1.1 411 Length Required\r\nContent-Length: 3\r\nConnection: close\r\n\r\n411".as_slice()
                    };
                    let _ = stream.write_all(reply).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        let policy = SsrfPolicy {
            allowlist: vec![crate::AllowlistEntry::ExactHost("hook.test".to_string())],
            ..SsrfPolicy::default()
        };
        let retry = RetryConfig {
            max_attempts: 1,
            request_timeout: Duration::from_secs(5),
            ..RetryConfig::default()
        };
        let url = format!("http://hook.test:{port}/hook");
        for method in [Method::POST, Method::PUT, Method::PATCH] {
            for body in [None, Some(Bytes::new())] {
                let resp = send_pinned(
                    &policy,
                    &retry,
                    PinnedRequest {
                        method: method.clone(),
                        url: &url,
                        resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
                        headers: HeaderMap::new(),
                        body,
                        certificate_check: CertificateCheck::Required,
                        tls_options: TlsOptions::default(),
                    },
                    Route::Direct,
                    Tls::Reqwest,
                    None,
                    true,
                )
                .await?;
                assert_eq!(resp.status, StatusCode::OK, "{method}");
                assert_eq!(resp.body.as_ref(), b"ok", "{method}");
            }
        }
        server.abort();
        Ok(())
    }
}
