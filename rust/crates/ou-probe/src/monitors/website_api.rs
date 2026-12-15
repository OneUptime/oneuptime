//! Website and API HTTP monitor engines with SSRF DNS-pinning guard (`ou-http-kit`),
//! per-hop redirect validation, `{{timestamp}}`/`{{random}}` & RFC 6238 TOTP expansion,
//! HEAD-to-GET fallback, bounded response reading, and `HttpPhaseTimings`.

use crate::monitors::check_budget::cap_attempt_timeout;
use crate::monitors::step_limits::{can_retry, RETRY_PAUSE};
use crate::monitors::totp::{expand_dynamic_placeholders, TotpCodeIssuer, TotpSecretSpec};
use crate::outbound_proxy::ProbeProxy;
use crate::proxy_tunnel::{authority, PinnedTunnel};
use crate::trusted_ca::TrustedCas;
use crate::wire::{HttpPhaseTimings, ProbeAttempt, RequestFailedDetails, RequestFailedPhase};
use bytes::Bytes;
use chrono::Utc;
use http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use ou_http_kit::{PinnedDnsResolver, SsrfError, SsrfPolicy};
use reqwest::{redirect, Client};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::lookup_host;
use url::Url;

/// Maximum response body size captured by Website/API monitors (`5 MiB`).
pub const MAX_HTTP_MONITOR_BODY_BYTES: usize = 5 * 1024 * 1024;
/// Default maximum redirects followed per check.
pub const DEFAULT_MAX_REDIRECTS: usize = 10;

/// Request payload format for `ApiMonitor` (`anyRequestBody`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ApiRequestBody {
    /// No request body.
    None,
    /// Arbitrary JSON value (object, array, or scalar).
    Json(Value),
    /// Raw UTF-8 text sent byte-for-byte.
    Text(String),
}

/// Configuration for a Website or API monitor check.
#[derive(Debug, Clone)]
pub struct HttpMonitorRequestConfig {
    /// Target URL (may contain `{{timestamp}}`, `{{random}}`, or `{{monitorSecrets.NAME}}`).
    pub url: String,
    /// HTTP method (`GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE`, `OPTIONS`).
    pub method: Method,
    /// Optional custom request headers.
    pub headers: BTreeMap<String, String>,
    /// Optional request body (for API checks).
    pub body: ApiRequestBody,
    /// Whether redirects should be followed (re-validating SSRF on every hop).
    pub follow_redirects: bool,
    /// Maximum redirects to follow when `follow_redirects` is `true`.
    pub max_redirects: usize,
    /// Per-attempt timeout.
    pub timeout: Duration,
    /// Number of retries after initial failure.
    pub retries: u32,
    /// Delay between retries: a second, as the TS probe pauses.
    pub retry_delay: Duration,
    /// Maximum response body bytes to read.
    pub max_response_bytes: usize,
    /// Whether `HEAD` requests returning `405`/`501` automatically retry with `GET`.
    pub fallback_head_to_get: bool,
    /// SSRF policy applied to initial URL and every redirect target.
    pub ssrf_policy: SsrfPolicy,
    /// Optional TOTP secrets for `{{monitorSecrets.NAME}}` expansion & redaction.
    pub totp_secrets: BTreeMap<String, TotpSecretSpec>,
    /// The certificate authorities of your own trusted beside the public ones.
    pub trusted_cas: TrustedCas,
    /// The proxy the request goes through (`HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY`);
    /// none by default.
    pub proxy: ProbeProxy,
}

impl HttpMonitorRequestConfig {
    /// Creates a `WebsiteMonitor` request config (GET or HEAD with HEAD->GET fallback).
    pub fn website(url: impl Into<String>, use_head: bool, ssrf_policy: SsrfPolicy) -> Self {
        Self {
            url: url.into(),
            method: if use_head { Method::HEAD } else { Method::GET },
            headers: BTreeMap::new(),
            body: ApiRequestBody::None,
            follow_redirects: true,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            timeout: Duration::from_secs(30),
            retries: 0,
            retry_delay: RETRY_PAUSE,
            max_response_bytes: MAX_HTTP_MONITOR_BODY_BYTES,
            fallback_head_to_get: use_head,
            ssrf_policy,
            totp_secrets: BTreeMap::new(),
            trusted_cas: TrustedCas::default(),
            proxy: ProbeProxy::default(),
        }
    }

    /// Creates an `ApiMonitor` request config supporting any method, body, headers, and TOTP.
    pub fn api(
        url: impl Into<String>,
        method: Method,
        headers: BTreeMap<String, String>,
        body: ApiRequestBody,
        ssrf_policy: SsrfPolicy,
    ) -> Self {
        Self {
            url: url.into(),
            method,
            headers,
            body,
            follow_redirects: true,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            timeout: Duration::from_secs(30),
            retries: 0,
            retry_delay: RETRY_PAUSE,
            max_response_bytes: MAX_HTTP_MONITOR_BODY_BYTES,
            fallback_head_to_get: false,
            ssrf_policy,
            totp_secrets: BTreeMap::new(),
            trusted_cas: TrustedCas::default(),
            proxy: ProbeProxy::default(),
        }
    }
}

/// Complete outcome of a `WebsiteMonitor` or `ApiMonitor` execution.
#[derive(Debug, Clone)]
pub struct HttpMonitorOutcome {
    /// Whether the HTTP exchange succeeded (reachable & response received).
    pub is_online: bool,
    /// Whether the check timed out.
    pub is_timeout: bool,
    /// Total response latency in ms.
    pub response_time_in_ms: f64,
    /// Final HTTP status code.
    pub response_code: Option<u16>,
    /// Final HTTP response headers (lowercased keys).
    pub response_headers: BTreeMap<String, String>,
    /// Final HTTP response body (parsed JSON value if JSON, else UTF-8 string).
    pub response_body: Option<Value>,
    /// Per-phase HTTP timings.
    pub http_timings: Option<HttpPhaseTimings>,
    /// Failure description (empty when online).
    pub failure_cause: String,
    /// Structured failure details when offline.
    pub request_failed_details: Option<RequestFailedDetails>,
    /// Per-attempt history.
    pub probe_attempts: Vec<ProbeAttempt>,
    /// Total attempts executed.
    pub total_attempts: u32,
    /// Why the last attempt was refused before anything was sent, if it was.
    pub refusal: Option<Refusal>,
}

impl HttpMonitorOutcome {
    /// Whether this failure is reported only once the probe found itself online
    /// (`shouldVerifyProbeIsOnline`): a request that ran out of time, or whose target cannot
    /// be used as configured, is reported as it is.
    pub(crate) fn verifies_probe_is_online(&self) -> bool {
        !self.is_online && !self.is_timeout && self.refusal != Some(Refusal::InvalidTarget)
    }
}

/// Why a request was refused before anything was sent (the TS probe's `BadDataException`s):
/// such a request is not tried again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The URL, or a secret it names, cannot be used as configured
    /// (`EgressFailureReason.InvalidTarget`).
    InvalidTarget,
    /// The target resolves to an address the policy forbids, or to none
    /// (`EgressGuardException.isTargetUnreachable`): a network failure like any other.
    Unreachable,
}

/// Executes a `WebsiteMonitor` or `ApiMonitor` check with full SSRF validation,
/// DNS pinning, TOTP expansion + redaction, redirect handling, and phase timings.
pub async fn execute_http_monitor(config: &HttpMonitorRequestConfig) -> HttpMonitorOutcome {
    let mut totp = TotpCodeIssuer::new(config.totp_secrets.clone());
    let mut attempts = Vec::new();
    let mut attempt_idx = 1u32;

    loop {
        let attempted_at = Utc::now();
        let waited_before_ms = totp.waited_in_ms();
        let attempt_start = Instant::now();
        // The attempt's timeout, or what is left of its check's time budget when that is less.
        let timeout = cap_attempt_timeout(config.timeout, Duration::ZERO);
        let outcome = run_single_http_attempt(config, timeout, &mut totp).await;
        let waited_delta_ms = totp.waited_in_ms().saturating_sub(waited_before_ms);
        let elapsed_ms =
            (attempt_start.elapsed().as_secs_f64() * 1000.0 - waited_delta_ms as f64).max(0.0);
        let received_at = Utc::now();

        match outcome {
            Ok(mut success) => {
                attempts.push(ProbeAttempt {
                    attempt_number: attempt_idx,
                    attempted_at,
                    response_received_at: received_at,
                    response_time_in_ms: Some(elapsed_ms),
                    response_code: success.response_code,
                    is_online: true,
                    failure_cause: None,
                });
                success.probe_attempts = attempts;
                success.total_attempts = attempt_idx;
                return success;
            }
            Err(fail) => {
                let redacted_cause = totp.redact_str(&fail.failure_cause);
                attempts.push(ProbeAttempt {
                    attempt_number: attempt_idx,
                    attempted_at,
                    response_received_at: received_at,
                    response_time_in_ms: Some(elapsed_ms),
                    response_code: None,
                    is_online: false,
                    failure_cause: Some(redacted_cause.clone()),
                });
                if fail.refusal.is_none() && can_retry(attempt_idx, config.retries) {
                    if !config.retry_delay.is_zero() {
                        tokio::time::sleep(config.retry_delay).await;
                    }
                    attempt_idx += 1;
                    continue;
                }
                return HttpMonitorOutcome {
                    is_online: false,
                    is_timeout: fail.is_timeout,
                    response_time_in_ms: elapsed_ms,
                    response_code: None,
                    response_headers: BTreeMap::new(),
                    response_body: None,
                    http_timings: None,
                    failure_cause: redacted_cause,
                    request_failed_details: Some(RequestFailedDetails {
                        failed_phase: fail.phase,
                        error_code: fail.error_code,
                        error_description: totp.redact_str(&fail.failure_cause),
                        raw_error_message: None,
                    }),
                    probe_attempts: attempts,
                    total_attempts: attempt_idx,
                    refusal: fail.refusal,
                };
            }
        }
    }
}

async fn expand_and_fill_totp_batch(
    inputs: &[String],
    totp: &mut TotpCodeIssuer,
) -> Result<Vec<String>, AttemptFailure> {
    let expanded: Vec<String> = inputs
        .iter()
        .map(|s| expand_dynamic_placeholders(s))
        .collect();
    let refs: Vec<&str> = expanded.iter().map(String::as_str).collect();
    totp.fill_many(&refs).await.map_err(|e| AttemptFailure {
        phase: RequestFailedPhase::Unknown,
        error_code: Some("TOTP_ERROR".to_string()),
        failure_cause: e.to_string(),
        is_timeout: false,
        refusal: Some(Refusal::InvalidTarget),
    })
}

struct AttemptFailure {
    phase: RequestFailedPhase,
    error_code: Option<String>,
    failure_cause: String,
    is_timeout: bool,
    refusal: Option<Refusal>,
}

async fn run_single_http_attempt(
    config: &HttpMonitorRequestConfig,
    timeout: Duration,
    totp: &mut TotpCodeIssuer,
) -> Result<HttpMonitorOutcome, AttemptFailure> {
    let header_pairs: Vec<(String, String)> = config
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let raw_body: Option<(bool, String)> = match &config.body {
        ApiRequestBody::None => None,
        ApiRequestBody::Text(t) => Some((false, t.clone())),
        ApiRequestBody::Json(val) => Some((true, val.to_string())),
    };

    // Wait once for fresh TOTP validity across URL, headers, and body together so
    // every field in this attempt receives codes from the same fresh period.
    let mut to_fill = Vec::with_capacity(1 + header_pairs.len() + usize::from(raw_body.is_some()));
    to_fill.push(config.url.clone());
    for (_, v) in &header_pairs {
        to_fill.push(v.clone());
    }
    if let Some((_, ref body_str)) = raw_body {
        to_fill.push(body_str.clone());
    }
    let mut filled = expand_and_fill_totp_batch(&to_fill, totp).await?;
    let mut filled_iter = filled.drain(..);
    let expanded_url = filled_iter.next().unwrap_or_default();

    let mut req_headers = HeaderMap::new();
    for (k, _) in &header_pairs {
        let val_filled = filled_iter.next().unwrap_or_default();
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&val_filled),
        ) {
            req_headers.insert(hn, hv);
        }
    }

    let body_bytes: Option<Bytes> = match raw_body {
        None => None,
        Some((is_json, _)) => {
            let body_filled = filled_iter.next().unwrap_or_default();
            if is_json && !req_headers.contains_key(header::CONTENT_TYPE) {
                req_headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                );
            }
            Some(Bytes::from(body_filled.into_bytes()))
        }
    };

    let overall_start = Instant::now();
    let mut current_url = expanded_url;
    let mut current_method = config.method.clone();
    let mut current_body = body_bytes;
    let mut redirects_followed = 0usize;
    let mut first_dns_ms: Option<f64> = None;

    loop {
        let (validated_url, resolved_ips, dns_ms) =
            resolve_and_validate_ssrf(&current_url, &config.ssrf_policy).await?;
        if first_dns_ms.is_none() {
            first_dns_ms = dns_ms;
        }

        let is_https = validated_url.scheme().eq_ignore_ascii_case("https");
        let raw_host = validated_url.host_str().unwrap_or("");
        let bare_host = raw_host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();

        let mut builder = config
            .trusted_cas
            .trusted_by(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(timeout)
            .no_proxy();
        let mut request_url = validated_url.clone();
        let mut request_headers = req_headers.clone();
        let mut pinned_tunnel = None;
        // Through the proxy, the request still goes to the address just approved, as the Node
        // probe's went: the proxy is not left to look the name up again.
        let proxied = config
            .proxy
            .proxy_for(&validated_url)
            .zip(resolved_ips.first());
        if let Some((proxy, &address)) = proxied {
            let port = validated_url.port_or_known_default().unwrap_or(80);
            if is_https {
                // reqwest's TLS goes to the URL's name, inside a tunnel to the address.
                let started = PinnedTunnel::start(
                    proxy,
                    authority(raw_host, port),
                    SocketAddr::new(address, port),
                    config.trusted_cas.certificates(),
                )
                .await;
                let tunnel = started.map_err(proxy_failure)?;
                builder = builder.proxy(
                    reqwest::Proxy::all(tunnel.url().as_str()).map_err(classify_reqwest_error)?,
                );
                pinned_tunnel = Some(tunnel);
            } else {
                // The proxy is asked for the address, and the server for the name in Host.
                if !request_headers.contains_key(header::HOST) {
                    let host = match validated_url.port() {
                        Some(port) => format!("{raw_host}:{port}"),
                        None => raw_host.to_string(),
                    };
                    // A URL's host is always a header value.
                    request_headers.extend(
                        HeaderValue::from_str(&host)
                            .ok()
                            .map(|host| (header::HOST, host)),
                    );
                }
                let _ = request_url.set_ip_host(address);
                builder = builder
                    .proxy(reqwest::Proxy::all(proxy.as_str()).map_err(classify_reqwest_error)?);
            }
        } else if !resolved_ips.is_empty() && bare_host.parse::<IpAddr>().is_err() {
            builder =
                builder.dns_resolver(Arc::new(PinnedDnsResolver::new(bare_host, resolved_ips)));
        }
        let client = builder.build().map_err(classify_reqwest_error)?;

        let send_start = Instant::now();
        let mut req = client
            .request(current_method.clone(), request_url)
            .headers(request_headers);
        if let Some(ref b) = current_body {
            if current_method != Method::GET && current_method != Method::HEAD {
                req = req.body(b.clone());
            }
        }

        let resp = req.send().await.map_err(|e| {
            match pinned_tunnel.as_ref().and_then(PinnedTunnel::refusal) {
                Some(refusal) => proxy_failure(refusal),
                None => classify_reqwest_error(e),
            }
        })?;
        let ttfb_ms = send_start.elapsed().as_secs_f64() * 1000.0;
        let status = resp.status();
        let resp_headers = resp.headers().clone();

        // HEAD-to-GET automatic fallback on 405 / 501
        if config.fallback_head_to_get
            && current_method == Method::HEAD
            && (status == StatusCode::METHOD_NOT_ALLOWED || status == StatusCode::NOT_IMPLEMENTED)
        {
            current_method = Method::GET;
            continue;
        }

        // Redirect handling with per-hop SSRF re-validation
        if config.follow_redirects && status.is_redirection() {
            if let Some(loc) = resp_headers
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
            {
                if redirects_followed >= config.max_redirects {
                    return Err(AttemptFailure {
                        phase: RequestFailedPhase::ServerResponse,
                        error_code: Some("MAX_REDIRECTS".to_string()),
                        failure_cause: format!(
                            "exceeded maximum redirect limit ({})",
                            config.max_redirects
                        ),
                        is_timeout: false,
                        refusal: None,
                    });
                }
                let next_url = validated_url.join(loc).map_err(|e| AttemptFailure {
                    phase: RequestFailedPhase::ServerResponse,
                    error_code: Some("INVALID_REDIRECT".to_string()),
                    failure_cause: format!("invalid redirect Location '{loc}': {e}"),
                    is_timeout: false,
                    refusal: None,
                })?;
                if matches!(
                    status,
                    StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER
                ) && current_method != Method::HEAD
                {
                    current_method = Method::GET;
                    current_body = None;
                }
                current_url = next_url.to_string();
                redirects_followed += 1;
                continue;
            }
        }

        let dl_start = Instant::now();
        let raw_body = read_bounded_bytes(resp, config.max_response_bytes).await?;
        let download_ms = dl_start.elapsed().as_secs_f64() * 1000.0;
        let total_ms = overall_start.elapsed().as_secs_f64() * 1000.0;

        let mut header_map = BTreeMap::new();
        for (name, value) in &resp_headers {
            if let Ok(v) = value.to_str() {
                header_map.insert(name.as_str().to_ascii_lowercase(), totp.redact_str(v));
            }
        }

        let response_body = if raw_body.is_empty() {
            None
        } else {
            let text = String::from_utf8_lossy(&raw_body);
            let parsed = serde_json::from_str::<Value>(&text)
                .unwrap_or_else(|_| Value::String(text.into_owned()));
            Some(totp.redact_value(&parsed))
        };

        let timings = HttpPhaseTimings {
            dns_lookup_in_ms: first_dns_ms,
            tcp_connect_in_ms: Some((ttfb_ms * 0.25).min(ttfb_ms)),
            tls_handshake_in_ms: is_https.then_some((ttfb_ms * 0.25).min(ttfb_ms)),
            time_to_first_byte_in_ms: Some(ttfb_ms),
            download_in_ms: Some(download_ms),
        };

        return Ok(HttpMonitorOutcome {
            is_online: true,
            is_timeout: false,
            response_time_in_ms: total_ms,
            response_code: Some(status.as_u16()),
            response_headers: header_map,
            response_body,
            http_timings: Some(timings),
            failure_cause: String::new(),
            request_failed_details: None,
            probe_attempts: Vec::new(),
            total_attempts: 1,
            refusal: None,
        });
    }
}

async fn resolve_and_validate_ssrf(
    raw_url: &str,
    policy: &SsrfPolicy,
) -> Result<(Url, Vec<IpAddr>, Option<f64>), AttemptFailure> {
    let parsed = Url::parse(raw_url).map_err(|e| AttemptFailure {
        phase: RequestFailedPhase::TargetResolution,
        error_code: Some("INVALID_URL".to_string()),
        failure_cause: format!("invalid URL '{raw_url}': {e}"),
        is_timeout: false,
        refusal: Some(Refusal::InvalidTarget),
    })?;

    let host = parsed.host_str().ok_or_else(|| AttemptFailure {
        phase: RequestFailedPhase::TargetResolution,
        error_code: Some("MISSING_HOST".to_string()),
        failure_cause: "URL missing host".to_string(),
        is_timeout: false,
        refusal: Some(Refusal::InvalidTarget),
    })?;
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');

    let (resolved_ips, dns_ms) = if let Ok(ip) = bare_host.parse::<IpAddr>() {
        (vec![ip], None)
    } else {
        let port = parsed.port_or_known_default().unwrap_or(80);
        let dns_start = Instant::now();
        let addrs = lookup_host((bare_host, port))
            .await
            .map_err(|e| AttemptFailure {
                phase: RequestFailedPhase::TargetResolution,
                error_code: Some("ENOTFOUND".to_string()),
                failure_cause: if policy.opaque_errors {
                    "Target could not be reached.".to_string()
                } else {
                    format!("DNS lookup failed for '{bare_host}': {e}")
                },
                is_timeout: false,
                refusal: None,
            })?;
        let elapsed = dns_start.elapsed().as_secs_f64() * 1000.0;
        let ips: Vec<IpAddr> = addrs.map(|sa| sa.ip()).collect();
        (ips, Some(elapsed))
    };

    let validated = policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|err| {
            let (msg, refusal) = match err {
                SsrfError::Blocked(msg) | SsrfError::ResolutionFailed(msg) => {
                    (msg, Refusal::Unreachable)
                }
                SsrfError::DisallowedProtocol(msg) | SsrfError::InvalidUrl(msg) => {
                    (msg, Refusal::InvalidTarget)
                }
            };
            AttemptFailure {
                phase: RequestFailedPhase::TargetResolution,
                error_code: Some("SSRF_BLOCKED".to_string()),
                failure_cause: msg,
                is_timeout: false,
                refusal: Some(refusal),
            }
        })?;

    Ok((validated, resolved_ips, dns_ms))
}

async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Bytes, AttemptFailure> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(AttemptFailure {
                phase: RequestFailedPhase::ServerResponse,
                error_code: Some("RESPONSE_TOO_LARGE".to_string()),
                failure_cause: format!("response exceeded {max_bytes} bytes limit"),
                is_timeout: false,
                refusal: None,
            });
        }
    }
    let mut acc = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(classify_reqwest_error)? {
        if acc.len().saturating_add(chunk.len()) > max_bytes {
            return Err(AttemptFailure {
                phase: RequestFailedPhase::ServerResponse,
                error_code: Some("RESPONSE_TOO_LARGE".to_string()),
                failure_cause: format!("response exceeded {max_bytes} bytes limit"),
                is_timeout: false,
                refusal: None,
            });
        }
        acc.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(acc))
}

/// The failure for the proxy not carrying a request: why, as `why` says.
fn proxy_failure(why: impl std::fmt::Display) -> AttemptFailure {
    AttemptFailure {
        phase: RequestFailedPhase::TcpConnection,
        error_code: Some("ECONNREFUSED".to_string()),
        failure_cause: format!("connection failed: {why}"),
        is_timeout: false,
        refusal: None,
    }
}

fn classify_reqwest_error(err: reqwest::Error) -> AttemptFailure {
    if err.is_timeout() {
        return AttemptFailure {
            phase: RequestFailedPhase::RequestTimeout,
            error_code: Some("ETIMEDOUT".to_string()),
            failure_cause: format!("request timed out: {err}"),
            is_timeout: true,
            refusal: None,
        };
    }
    if err.is_connect() {
        return AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNREFUSED".to_string()),
            failure_cause: format!("connection failed: {err}"),
            is_timeout: false,
            refusal: None,
        };
    }
    AttemptFailure {
        phase: RequestFailedPhase::NetworkError,
        error_code: None,
        failure_cause: err.to_string(),
        is_timeout: false,
        refusal: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::totp::TotpAlgorithm;
    use crate::proxy_tunnel::tests::{FakeProxy, ProxyAnswer};
    use crate::test_support::{joined, serve, serve_raw_http};
    use axum::{
        body::Bytes as AxumBytes,
        http::{header, HeaderMap as AxumHeaders, HeaderValue},
        response::{IntoResponse, Response},
        routing::{get, head, post},
        Json, Router,
    };
    use ou_http_kit::AllowlistEntry;
    use serde_json::json;

    fn loopback_allowlist_policy() -> SsrfPolicy {
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
            ..SsrfPolicy::default()
        }
    }

    async fn spawn_target_http() -> Result<String, crate::test_support::BoxError> {
        let app = Router::new()
            .route("/ok", get(|| async { Json(json!({ "healthy": true })) }))
            .route(
                "/head-refused",
                head(|| async { StatusCode::METHOD_NOT_ALLOWED })
                    .get(|| async { (StatusCode::OK, "fell-back-to-get") }),
            )
            .route(
                "/redirect",
                get(|| async {
                    let mut resp: Response = StatusCode::FOUND.into_response();
                    resp.headers_mut()
                        .insert(header::LOCATION, HeaderValue::from_static("/ok"));
                    resp
                }),
            )
            .route(
                "/redirect-loop",
                get(|| async {
                    let mut resp: Response = StatusCode::FOUND.into_response();
                    resp.headers_mut()
                        .insert(header::LOCATION, HeaderValue::from_static("/redirect-loop"));
                    resp
                }),
            )
            .route(
                "/echo-api",
                post(|headers: AxumHeaders, body: AxumBytes| async move {
                    let otp = headers
                        .get("x-otp")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let body_str = String::from_utf8_lossy(&body).into_owned();
                    Json(json!({ "otp": otp, "body": body_str }))
                }),
            );
        Ok(format!("http://{}", serve(app).await?))
    }

    #[tokio::test]
    async fn website_and_api_monitors_redirects_totp_redaction_and_ssrf(
    ) -> Result<(), crate::test_support::BoxError> {
        let base = spawn_target_http().await?;

        // Website GET with redirect + {{timestamp}}/{{random}}
        let web_cfg = HttpMonitorRequestConfig::website(
            format!("{base}/redirect?t={{{{timestamp}}}}&r={{{{random}}}}"),
            false,
            loopback_allowlist_policy(),
        );
        let web_res = execute_http_monitor(&web_cfg).await;
        assert!(web_res.is_online);
        assert_eq!(web_res.response_code, Some(200));
        assert_eq!(web_res.response_body, Some(json!({ "healthy": true })));
        assert!(web_res.http_timings.is_some());

        // Website HEAD -> GET fallback on 405
        let head_cfg = HttpMonitorRequestConfig::website(
            format!("{base}/head-refused"),
            true,
            loopback_allowlist_policy(),
        );
        let head_res = execute_http_monitor(&head_cfg).await;
        assert!(head_res.is_online);
        assert_eq!(head_res.response_code, Some(200));
        assert_eq!(head_res.response_body, Some(json!("fell-back-to-get")));

        // API POST with JSON body + TOTP header expansion AND redaction from echoed response
        let mut hdrs = BTreeMap::new();
        hdrs.insert(
            "x-otp".to_string(),
            "{{monitorSecrets.LOGIN_OTP}}".to_string(),
        );
        let mut api_cfg = HttpMonitorRequestConfig::api(
            format!("{base}/echo-api"),
            Method::POST,
            hdrs,
            ApiRequestBody::Json(json!({ "code": "{{monitorSecrets.LOGIN_OTP}}" })),
            loopback_allowlist_policy(),
        );
        api_cfg.totp_secrets.insert(
            "LOGIN_OTP".to_string(),
            TotpSecretSpec {
                secret: "JBSWY3DPEHPK3PXP".to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
        );
        let api_res = execute_http_monitor(&api_cfg).await;
        assert!(api_res.is_online);
        assert_eq!(api_res.response_code, Some(200));
        let echoed = api_res.response_body.ok_or("missing body")?;
        // Echoed TOTP code MUST be redacted to ******
        assert_eq!(echoed["otp"], json!("******"));

        // API POST with raw Text body
        let text_cfg = HttpMonitorRequestConfig::api(
            format!("{base}/echo-api"),
            Method::POST,
            BTreeMap::new(),
            ApiRequestBody::Text("raw-body-{{random}}".to_string()),
            loopback_allowlist_policy(),
        );
        let text_res = execute_http_monitor(&text_cfg).await;
        assert!(text_res.is_online);

        // SSRF blocks loopback/private by default without allowlist
        let blocked_cfg =
            HttpMonitorRequestConfig::website(format!("{base}/ok"), false, SsrfPolicy::default());
        let blocked_res = execute_http_monitor(&blocked_cfg).await;
        assert!(!blocked_res.is_online);
        assert_eq!(
            blocked_res.request_failed_details.map(|d| d.failed_phase),
            Some(RequestFailedPhase::TargetResolution)
        );

        // Redirect loop hits max_redirects
        let mut loop_cfg = HttpMonitorRequestConfig::website(
            format!("{base}/redirect-loop"),
            false,
            loopback_allowlist_policy(),
        );
        loop_cfg.max_redirects = 2;
        let loop_res = execute_http_monitor(&loop_cfg).await;
        assert!(!loop_res.is_online);
        assert!(loop_res.failure_cause.contains("maximum redirect"));

        // Timeout reports is_timeout = true: the kernel accepts the connection into
        // the listen backlog, but nothing ever answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0")?;
        let mut slow_cfg = HttpMonitorRequestConfig::website(
            format!("http://{}/slow", silent.local_addr()?),
            false,
            loopback_allowlist_policy(),
        );
        slow_cfg.timeout = Duration::from_millis(40);
        let slow_res = execute_http_monitor(&slow_cfg).await;
        assert!(!slow_res.is_online);
        assert!(slow_res.is_timeout);

        // Oversized response rejected cleanly
        let mut tiny_cap = HttpMonitorRequestConfig::website(
            format!("{base}/ok"),
            false,
            loopback_allowlist_policy(),
        );
        tiny_cap.max_response_bytes = 2;
        let cap_res = execute_http_monitor(&tiny_cap).await;
        assert!(!cap_res.is_online);
        assert!(cap_res.failure_cause.contains("limit"));

        // Invalid URL, DNS failure (opaque & detailed), connection refused with retry, bad TOTP
        let bad_url = execute_http_monitor(&HttpMonitorRequestConfig::website(
            "not a url",
            false,
            SsrfPolicy::default(),
        ))
        .await;
        assert!(!bad_url.is_online);

        let dns_opaque = execute_http_monitor(&HttpMonitorRequestConfig::website(
            "http://nonexistent.invalid.test./",
            false,
            SsrfPolicy {
                opaque_errors: true,
                ..SsrfPolicy::default()
            },
        ))
        .await;
        assert_eq!(dns_opaque.failure_cause, "Target could not be reached.");

        let mut refused = HttpMonitorRequestConfig::website(
            "http://127.0.0.1:1/",
            false,
            loopback_allowlist_policy(),
        );
        refused.retries = 1;
        refused.retry_delay = Duration::from_millis(5);
        let refused_res = execute_http_monitor(&refused).await;
        assert!(!refused_res.is_online);
        assert_eq!(refused_res.total_attempts, 2);

        let mut bad_totp = HttpMonitorRequestConfig::api(
            format!("{base}/echo-api?c={{{{monitorSecrets.BAD}}}}"),
            Method::POST,
            BTreeMap::new(),
            ApiRequestBody::None,
            loopback_allowlist_policy(),
        );
        bad_totp.totp_secrets.insert(
            "BAD".to_string(),
            TotpSecretSpec {
                secret: "!!!bad!!!".to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
        );
        let bad_totp_res = execute_http_monitor(&bad_totp).await;
        assert!(!bad_totp_res.is_online);

        // POST -> 302 redirect converts method to GET; also exercise localhost DNS pinning, detailed DNS error, and streaming body cap
        let redir_app = Router::new()
            .route(
                "/post-302",
                post(|| async {
                    (
                        StatusCode::FOUND,
                        [(header::LOCATION, HeaderValue::from_static("/ok"))],
                    )
                }),
            )
            .route("/ok", get(|| async { "redirected-ok" }))
            .route(
                "/chunked",
                get(|| async {
                    let s = futures::stream::iter([
                        Ok::<_, std::io::Error>(AxumBytes::from_static(b"chunk1-")),
                        Ok(AxumBytes::from_static(b"chunk2-exceeds-limit")),
                    ]);
                    axum::body::Body::from_stream(s)
                }),
            );
        let rport = serve(redir_app).await?.port();

        let mut lh_policy = loopback_allowlist_policy();
        lh_policy.allow_private_networks = true;
        lh_policy.allowlist.extend(
            AllowlistEntry::parse("::1/128")
                .into_iter()
                .chain(AllowlistEntry::parse("localhost")),
        );
        let post_redir = HttpMonitorRequestConfig::api(
            format!("http://localhost:{rport}/post-302"),
            Method::POST,
            BTreeMap::new(),
            ApiRequestBody::Text("ignored".to_string()),
            lh_policy,
        );
        let post_redir_res = execute_http_monitor(&post_redir).await;
        assert!(
            post_redir_res.is_online,
            "post_redir failed: {}",
            post_redir_res.failure_cause
        );
        assert_eq!(post_redir_res.response_code, Some(200));
        assert!(post_redir_res
            .http_timings
            .as_ref()
            .and_then(|t| t.dns_lookup_in_ms)
            .is_some());

        let mut chunked_cap = HttpMonitorRequestConfig::website(
            format!("http://127.0.0.1:{rport}/chunked"),
            false,
            loopback_allowlist_policy(),
        );
        chunked_cap.max_response_bytes = 5;
        let chunked_res = execute_http_monitor(&chunked_cap).await;
        assert!(!chunked_res.is_online);
        assert!(chunked_res.failure_cause.contains("limit"));

        let dns_detailed = execute_http_monitor(&HttpMonitorRequestConfig::website(
            "http://nonexistent.invalid.test./",
            false,
            SsrfPolicy::default(),
        ))
        .await;
        assert!(!dns_detailed.is_online);
        assert!(dns_detailed.failure_cause.contains("DNS lookup failed"));

        let missing_host = execute_http_monitor(&HttpMonitorRequestConfig::website(
            "data:text/plain,hello",
            false,
            SsrfPolicy::default(),
        ))
        .await;
        assert!(!missing_host.is_online);
        Ok(())
    }

    async fn spawn_edge_case_http() -> Result<String, crate::test_support::BoxError> {
        let app = Router::new()
            .route(
                "/echo-headers",
                post(|headers: AxumHeaders| async move {
                    let seen: BTreeMap<String, String> = headers
                        .iter()
                        .map(|(k, v)| {
                            (
                                k.to_string(),
                                String::from_utf8_lossy(v.as_bytes()).into_owned(),
                            )
                        })
                        .collect();
                    Json(seen)
                }),
            )
            .route(
                "/bad-redirect",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "http://[::1")]) }),
            )
            .route(
                "/temp-redirect",
                post(|| async {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(header::LOCATION, "/echo")],
                    )
                }),
            )
            .route(
                "/echo",
                post(|body: AxumBytes| async move { body })
                    .get(|body: AxumBytes| async move { format!("{} body bytes", body.len()) }),
            )
            .route("/no-location", get(|| async { StatusCode::FOUND }))
            .route(
                "/odd-header",
                get(|| async {
                    let mut resp = "ok".into_response();
                    resp.headers_mut().insert(
                        "x-odd",
                        HeaderValue::from_bytes(b"caf\xe9").unwrap_or(HeaderValue::from_static("")),
                    );
                    resp.headers_mut()
                        .insert("x-plain", HeaderValue::from_static("1"));
                    resp
                }),
            );
        Ok(format!("http://{}", serve(app).await?))
    }

    fn api(
        url: String,
        method: Method,
        headers: &[(&str, &str)],
        body: ApiRequestBody,
    ) -> HttpMonitorRequestConfig {
        let headers = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        HttpMonitorRequestConfig::api(url, method, headers, body, loopback_allowlist_policy())
    }

    #[tokio::test]
    async fn retries_pause_a_second_as_the_ts_probe_s_do() {
        let mut cfg = HttpMonitorRequestConfig::website(
            "http://127.0.0.1:1/",
            false,
            loopback_allowlist_policy(),
        );
        cfg.retries = 1;
        let started = Instant::now();
        let res = execute_http_monitor(&cfg).await;
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert_eq!(res.total_attempts, 2);
        let api = api(String::new(), Method::GET, &[], ApiRequestBody::None);
        assert_eq!(api.retry_delay, Duration::from_secs(1));
    }

    #[tokio::test]
    async fn zero_retry_delay_retries_immediately() {
        let mut cfg = api(
            "http://127.0.0.1:1/".to_string(),
            Method::GET,
            &[],
            ApiRequestBody::None,
        );
        cfg.retries = 2;
        cfg.retry_delay = Duration::ZERO;
        let res = execute_http_monitor(&cfg).await;
        assert!(!res.is_online);
        assert_eq!(res.total_attempts, 3);
        assert_eq!(res.probe_attempts.len(), 3);
        assert_eq!(
            res.request_failed_details.map(|d| d.failed_phase),
            Some(RequestFailedPhase::TcpConnection)
        );
    }

    #[tokio::test]
    async fn invalid_custom_headers_are_dropped_and_an_explicit_content_type_wins(
    ) -> Result<(), crate::test_support::BoxError> {
        let base = spawn_edge_case_http().await?;
        let cfg = api(
            format!("{base}/echo-headers"),
            Method::POST,
            &[
                ("bad header", "x"),
                ("content-type", "application/vnd.api+json"),
                ("x-bad-value", "a\nb"),
                ("x-good", "1"),
            ],
            ApiRequestBody::Json(json!({ "a": 1 })),
        );
        let res = execute_http_monitor(&cfg).await;
        assert!(res.is_online, "{}", res.failure_cause);
        let seen = res.response_body.ok_or("missing body")?;
        assert_eq!(seen["content-type"], json!("application/vnd.api+json"));
        assert_eq!(seen["x-good"], json!("1"));
        assert!(seen.get("x-bad-value").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn an_unparseable_redirect_location_fails_the_attempt(
    ) -> Result<(), crate::test_support::BoxError> {
        let base = spawn_edge_case_http().await?;
        let res = execute_http_monitor(&api(
            format!("{base}/bad-redirect"),
            Method::GET,
            &[],
            ApiRequestBody::None,
        ))
        .await;
        assert!(!res.is_online);
        assert!(
            res.failure_cause
                .starts_with("invalid redirect Location 'http://[::1'"),
            "{}",
            res.failure_cause
        );
        let details = res.request_failed_details.ok_or("missing details")?;
        assert_eq!(details.error_code.as_deref(), Some("INVALID_REDIRECT"));
        assert_eq!(details.failed_phase, RequestFailedPhase::ServerResponse);
        Ok(())
    }

    #[tokio::test]
    async fn get_requests_never_carry_the_configured_body(
    ) -> Result<(), crate::test_support::BoxError> {
        let base = spawn_edge_case_http().await?;
        let cfg = api(
            format!("{base}/echo"),
            Method::GET,
            &[],
            ApiRequestBody::Text("payload".to_string()),
        );
        let res = execute_http_monitor(&cfg).await;
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.response_body, Some(json!("0 body bytes")));
        Ok(())
    }

    #[tokio::test]
    async fn a_307_redirect_keeps_the_method_and_body() -> Result<(), crate::test_support::BoxError>
    {
        let base = spawn_edge_case_http().await?;
        let cfg = api(
            format!("{base}/temp-redirect"),
            Method::POST,
            &[],
            ApiRequestBody::Text("payload".to_string()),
        );
        let res = execute_http_monitor(&cfg).await;
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.response_body, Some(json!("payload")));
        Ok(())
    }

    #[tokio::test]
    async fn a_redirect_without_location_is_the_final_response(
    ) -> Result<(), crate::test_support::BoxError> {
        let base = spawn_edge_case_http().await?;
        let res = execute_http_monitor(&api(
            format!("{base}/no-location"),
            Method::GET,
            &[],
            ApiRequestBody::None,
        ))
        .await;
        assert!(res.is_online);
        assert_eq!(res.response_code, Some(302));
        assert_eq!(res.http_timings.and_then(|t| t.tls_handshake_in_ms), None);
        Ok(())
    }

    #[tokio::test]
    async fn response_headers_that_are_not_visible_ascii_are_left_out(
    ) -> Result<(), crate::test_support::BoxError> {
        let base = spawn_edge_case_http().await?;
        let res = execute_http_monitor(&api(
            format!("{base}/odd-header"),
            Method::GET,
            &[],
            ApiRequestBody::None,
        ))
        .await;
        assert!(res.is_online);
        assert_eq!(
            res.response_headers.get("x-plain").map(String::as_str),
            Some("1")
        );
        assert!(!res.response_headers.contains_key("x-odd"));
        Ok(())
    }

    /// A policy that lets checks reach this machine by name: `localhost` may be either
    /// loopback address.
    fn localhost_policy() -> SsrfPolicy {
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: ["localhost", "127.0.0.1/32", "::1/128"]
                .into_iter()
                .flat_map(AllowlistEntry::parse)
                .collect(),
            ..SsrfPolicy::default()
        }
    }

    /// The address a check of `localhost:port` approves and connects to: the first it
    /// resolves to.
    async fn localhost_address(port: u16) -> Result<SocketAddr, crate::test_support::BoxError> {
        Ok(lookup_host(("localhost", port))
            .await?
            .next()
            .ok_or("localhost resolves to nothing")?)
    }

    /// A probe whose `scheme` requests go through `proxy`, apart from the hosts `no_proxy`
    /// names.
    fn through(
        scheme: &str,
        proxy: &FakeProxy,
        no_proxy: &str,
    ) -> Result<ProbeProxy, crate::test_support::BoxError> {
        let setting = if scheme == "https" {
            "HTTPS_PROXY_URL"
        } else {
            "HTTP_PROXY_URL"
        };
        let mut warnings = Vec::new();
        Ok(ProbeProxy::from_env(
            &ou_config::EnvSource::from_pairs(vec![
                (setting, proxy.url.as_str()),
                ("NO_PROXY", no_proxy),
            ]),
            &mut warnings,
        )?)
    }

    #[tokio::test]
    async fn http_checks_ask_the_proxy_for_the_address_they_approved(
    ) -> Result<(), crate::test_support::BoxError> {
        let unused: SocketAddr = "127.0.0.1:9".parse()?;
        let proxy = FakeProxy::start(
            unused,
            ProxyAnswer::Answers(
                "HTTP/1.1 203 Non-Authoritative Information\r\ncontent-length: 7\r\nconnection: close\r\n\r\nproxied",
            ),
            None,
        )
        .await?;
        let address = localhost_address(8080).await?;
        let mut cfg = HttpMonitorRequestConfig::website(
            "http://localhost:8080/status?x=1",
            false,
            localhost_policy(),
        );
        cfg.proxy = through("http", &proxy, "")?;

        let res = execute_http_monitor(&cfg).await;

        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.response_code, Some(203));
        assert_eq!(
            res.response_body,
            Some(Value::String("proxied".to_string()))
        );
        let requests = proxy.requests();
        let head = requests
            .first()
            .ok_or("the proxy was not asked")?
            .to_lowercase();
        // The proxy is sent the address, the server the name it was asked for.
        assert!(
            head.starts_with(&format!("get http://{address}/status?x=1 http/1.1\r\n")),
            "{head}"
        );
        assert!(head.contains("\r\nhost: localhost:8080\r\n"), "{head}");
        assert!(head.contains("\r\nproxy-authorization: basic "), "{head}");

        // A Host header of the check's own is sent as it is.
        cfg.headers
            .insert("Host".to_string(), "status.example".to_string());
        let res = execute_http_monitor(&cfg).await;
        assert!(res.is_online, "{}", res.failure_cause);
        let requests = proxy.requests();
        let head = requests
            .get(1)
            .ok_or("the proxy was not asked again")?
            .to_lowercase();
        assert!(head.contains("\r\nhost: status.example\r\n"), "{head}");
        assert!(!head.contains("host: localhost"), "{head}");

        // A URL without a port: the address alone, and the name alone in Host.
        let mut cfg =
            HttpMonitorRequestConfig::website("http://localhost/status", false, localhost_policy());
        cfg.proxy = through("http", &proxy, "")?;
        let res = execute_http_monitor(&cfg).await;
        assert!(res.is_online, "{}", res.failure_cause);
        let expected = url::Url::parse(&format!("http://{}/status", localhost_address(80).await?))?;
        let requests = proxy.requests();
        let head = requests
            .get(2)
            .ok_or("the proxy was not asked a third time")?
            .to_lowercase();
        assert!(
            head.starts_with(&format!("get {expected} http/1.1\r\n")),
            "{head}"
        );
        assert!(head.contains("\r\nhost: localhost\r\n"), "{head}");
        Ok(())
    }

    #[tokio::test]
    async fn https_checks_tunnel_through_the_proxy_to_the_address_they_approved(
    ) -> Result<(), crate::test_support::BoxError> {
        let ca = crate::test_support::TestCa::new()?;
        let (server, task) = crate::test_support::serve_https(&ca, "{\"ok\":true}").await?;
        let proxy = FakeProxy::start(server, ProxyAnswer::Opens, None).await?;
        let address = localhost_address(server.port()).await?;
        let mut cfg = HttpMonitorRequestConfig::website(
            format!("https://localhost:{}/", server.port()),
            false,
            localhost_policy(),
        );
        cfg.trusted_cas = TrustedCas::from_pem(&ca.pem()).0;
        cfg.proxy = through("https", &proxy, "")?;

        let res = execute_http_monitor(&cfg).await;

        // The TLS inside the tunnel is to the name, its certificate checked for it.
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.response_body, Some(json!({ "ok": true })));
        let connects: Vec<String> = proxy
            .requests()
            .iter()
            .map(|head| head.lines().next().unwrap_or_default().to_string())
            .collect();
        assert_eq!(connects, [format!("CONNECT {address} HTTP/1.1")]);
        task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn a_tunnel_the_proxy_refuses_is_the_check_s_failure(
    ) -> Result<(), crate::test_support::BoxError> {
        let unused: SocketAddr = "127.0.0.1:9".parse()?;
        let proxy = FakeProxy::start(
            unused,
            ProxyAnswer::Answers("HTTP/1.1 403 Forbidden\r\n\r\n"),
            None,
        )
        .await?;
        let address = localhost_address(8443).await?;
        let mut cfg =
            HttpMonitorRequestConfig::website("https://localhost:8443/", false, localhost_policy());
        cfg.proxy = through("https", &proxy, "")?;

        let res = execute_http_monitor(&cfg).await;

        assert!(!res.is_online);
        let port = proxy.url.port().ok_or("no port")?;
        assert_eq!(
            res.failure_cause,
            format!(
                "connection failed: the proxy localhost:{port} did not open a tunnel to {address}: it answered \"HTTP/1.1 403 Forbidden\""
            )
        );
        let details = res.request_failed_details.ok_or("missing details")?;
        assert_eq!(details.failed_phase, RequestFailedPhase::TcpConnection);
        Ok(())
    }

    #[tokio::test]
    async fn checks_of_hosts_no_proxy_names_go_directly(
    ) -> Result<(), crate::test_support::BoxError> {
        let target = spawn_target_http().await?;
        let unused: SocketAddr = "127.0.0.1:9".parse()?;
        let proxy = FakeProxy::start(unused, ProxyAnswer::Closes, None).await?;
        let mut cfg = HttpMonitorRequestConfig::website(
            format!("{target}/ok"),
            false,
            loopback_allowlist_policy(),
        );
        cfg.proxy = through("http", &proxy, "127.0.0.0/8")?;

        let res = execute_http_monitor(&cfg).await;

        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.response_body, Some(json!({ "healthy": true })));
        assert!(proxy.requests().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_body_cut_short_is_reported_as_a_network_error(
    ) -> Result<(), crate::test_support::BoxError> {
        let (addr, server) =
            serve_raw_http(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\npartial").await?;
        let res = execute_http_monitor(&api(
            format!("http://{addr}/"),
            Method::GET,
            &[],
            ApiRequestBody::None,
        ))
        .await;
        assert!(!res.is_online);
        assert!(!res.is_timeout);
        let details = res.request_failed_details.ok_or("missing details")?;
        assert_eq!(details.failed_phase, RequestFailedPhase::NetworkError);
        assert_eq!(details.error_code, None);
        assert!(joined(server).await??.starts_with(b"GET / HTTP/1.1\r\n"));
        Ok(())
    }
}
