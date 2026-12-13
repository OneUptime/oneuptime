//! SSRF-safe, DNS-pinned, retry-aware HTTP client with `Retry-After` parsing
//! and bounded response reading (`WEBHOOK_MAX_RESPONSE_BYTES = 1 MiB`).

use crate::ssrf::{PinnedDnsResolver, SsrfError, SsrfPolicy};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use http::{HeaderMap, Method, StatusCode};
use reqwest::{redirect, Client};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

/// Default maximum response size for webhooks (`1 MiB`).
pub const WEBHOOK_MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// Errors returned by `SafeHttpClient`.
#[derive(Debug, Error)]
pub enum HttpClientError {
    /// SSRF validation rejected the target URL or resolved IP.
    #[error(transparent)]
    Ssrf(#[from] SsrfError),
    /// Network or HTTP transport error.
    #[error("HTTP request failed: {0}")]
    Transport(String),
    /// Response exceeded configured maximum byte limit.
    #[error("response exceeded maximum size of {max_bytes} bytes")]
    ResponseTooLarge {
        /// Configured byte cap.
        max_bytes: usize,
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
    /// Maximum response body size in bytes.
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

fn map_http_transport(err: reqwest::Error) -> HttpClientError {
    HttpClientError::Transport(err.to_string())
}

/// Executes an SSRF-validated, DNS-pinned, non-redirecting HTTP request with
/// retries, `Retry-After` support, and strict response size limits.
///
/// It goes out as Node's pinned agents (`DataSourceEgressGuard.createPinnedAgents`)
/// do: through the outbound proxy the environment names (`HTTPS_PROXY`, `HTTP_PROXY`,
/// `ALL_PROXY`, apart from the hosts in `NO_PROXY`), where the proxy looks the name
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
        raw_url,
        resolved_ips,
        headers,
        body,
    };
    send_pinned(policy, retry, request, Route::OutboundProxy).await
}

/// [`send_pinned_request`], never through a proxy, whatever the environment names:
/// only to the addresses the checks approved, as Node's VMHttpBridge and
/// `PinnedAgentOptions.direct` send. Through a proxy, the proxy would look the name
/// up again, so the checked addresses would no longer decide where it lands (#13957).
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
        raw_url,
        resolved_ips,
        headers,
        body,
    };
    send_pinned(policy, retry, request, Route::Direct).await
}

/// How a pinned request reaches its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// Through the outbound proxy the environment names, if any.
    OutboundProxy,
    /// Straight to the pinned addresses, never through a proxy.
    Direct,
}

/// One pinned request: what is sent, and where its checks let it land.
struct PinnedRequest<'a> {
    method: Method,
    raw_url: &'a str,
    resolved_ips: Vec<IpAddr>,
    headers: HeaderMap,
    body: Option<Bytes>,
}

async fn send_pinned(
    policy: &SsrfPolicy,
    retry: &RetryConfig,
    request: PinnedRequest<'_>,
    route: Route,
) -> Result<BoundedResponse, HttpClientError> {
    let PinnedRequest {
        method,
        raw_url,
        resolved_ips,
        headers,
        body,
    } = request;
    let validated_url = policy.validate_url_and_ips(raw_url, &resolved_ips)?;
    let raw_host = validated_url.host_str().unwrap_or("");
    let host = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();

    let mut builder = Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(retry.request_timeout);
    if route == Route::Direct {
        builder = builder.no_proxy();
    }
    if !resolved_ips.is_empty() && host.parse::<IpAddr>().is_err() {
        builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(host, resolved_ips)));
    }
    let client = builder.build().map_err(map_http_transport)?;

    let attempts = retry.max_attempts.max(1);
    let mut attempt = 0u32;
    loop {
        let mut req = client
            .request(method.clone(), validated_url.clone())
            .headers(headers.clone());
        if let Some(ref payload) = body {
            req = req.body(payload.clone());
        }
        let resp = req.send().await.map_err(map_http_transport)?;
        let status = resp.status();
        let resp_headers = resp.headers().clone();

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

        let bytes = read_bounded_body(resp, retry.max_response_bytes).await?;
        return Ok(BoundedResponse {
            status,
            headers: resp_headers,
            body: bytes,
        });
    }
}

async fn read_bounded_body(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Bytes, HttpClientError> {
    if let Some(content_len) = resp.content_length() {
        if content_len > max_bytes as u64 {
            return Err(HttpClientError::ResponseTooLarge { max_bytes });
        }
    }
    let mut acc = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(map_http_transport)? {
        if acc.len().saturating_add(chunk.len()) > max_bytes {
            return Err(HttpClientError::ResponseTooLarge { max_bytes });
        }
        acc.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(acc))
}
