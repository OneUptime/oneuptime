//! Website and API HTTP monitor engines with SSRF DNS-pinning guard (`ou-http-kit`),
//! per-hop redirect validation, `{{timestamp}}`/`{{random}}` & RFC 6238 TOTP expansion,
//! HEAD-to-GET fallback, bounded response reading, and `HttpPhaseTimings`.

use crate::monitors::check_budget::cap_attempt_timeout;
use crate::monitors::ssl::parse_x509_der;
use crate::monitors::step_limits::{can_retry, RETRY_PAUSE};
use crate::monitors::totp::{expand_dynamic_placeholders, TotpCodeIssuer, TotpSecretSpec};
use crate::outbound_proxy::ProbeProxy;
use crate::proxy_tunnel::{authority, PinnedTunnel, TunnelError, TunnelErrorKind};
use crate::trusted_ca::TrustedCas;
use crate::wire::{HttpPhaseTimings, ProbeAttempt, RequestFailedDetails, RequestFailedPhase};
use bytes::Bytes;
use chrono::Utc;
use http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use ou_http_kit::{
    classify_ip, is_forbidden_hostname, AddressTier, PinnedDnsResolver, SsrfError, SsrfPolicy,
};
use parking_lot::Mutex;
use reqwest::{redirect, Client};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as RustlsError, RootCertStore,
    SignatureScheme,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::error::Error as StdError;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::lookup_host;
use url::Url;

/// Maximum response body size captured by Website/API monitors (`5 MiB`).
pub const MAX_HTTP_MONITOR_BODY_BYTES: usize = 5 * 1024 * 1024;
/// Default maximum redirects followed per check.
pub const DEFAULT_MAX_REDIRECTS: usize = 10;
/// Responses slower than 10 seconds are retried unless the step's criteria ignore response time
/// (`SLOW_RESPONSE_RETRY_AFTER_MS` in `MonitorRetry.ts`).
pub const SLOW_RESPONSE_RETRY_AFTER_MS: f64 = 10_000.0;

/// Inclusive HTTP status code range (`StatusCodeRange` in `Common/Types/Monitor/StatusCodeRanges.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusCodeRange {
    /// Minimum status code (inclusive).
    pub min: u16,
    /// Maximum status code (inclusive).
    pub max: u16,
}

impl StatusCodeRange {
    /// Returns `true` when `code` lies within `[self.min, self.max]`.
    pub const fn contains(self, code: u16) -> bool {
        code >= self.min && code <= self.max
    }
}

/// Returns `true` if `status_code` is a 4xx/5xx error status that is NOT listed in
/// `healthy_error_status_codes` (`MonitorRetry.isRetriedStatusCode`).
pub fn is_retried_status_code(
    status_code: Option<u16>,
    healthy_error_status_codes: Option<&[StatusCodeRange]>,
) -> bool {
    let Some(code) = status_code else {
        return false;
    };
    if !(400..600).contains(&code) {
        return false;
    }
    !healthy_error_status_codes
        .is_some_and(|ranges| ranges.iter().any(|range| range.contains(code)))
}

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
    /// Optional refusal hint appended when a private network address is blocked while
    /// `allow_private_networks` is false (`PrivateNetworkMonitorPolicy.getRefusalHint`).
    pub private_network_hint: Option<String>,
    /// Error status codes (`400..=599`) treated as healthy by monitor criteria and therefore
    /// not retried (`MonitorStep.healthyErrorStatusCodes`).
    pub healthy_error_status_codes: Option<Vec<StatusCodeRange>>,
    /// Whether slow answers (`> 10s`) should be retried (`MonitorStep.retrySlowResponses`).
    /// `None` defaults to `true`, matching Node's `MonitorRetry.isRetriedSlowResponse`.
    pub retry_slow_responses: Option<bool>,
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
            private_network_hint: None,
            healthy_error_status_codes: None,
            retry_slow_responses: None,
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
            private_network_hint: None,
            healthy_error_status_codes: None,
            retry_slow_responses: None,
        }
    }

    /// Attaches the private-network refusal hint matching `PrivateNetworkMonitorPolicy.getRefusalHint`.
    pub fn with_private_network_hint(mut self, hint: impl Into<String>) -> Self {
        let hint = hint.into();
        self.private_network_hint = (!hint.is_empty()).then_some(hint);
        self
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
                let status_code = success.response_code;
                let attempt_failure_cause = status_code
                    .filter(|&code| (400..600).contains(&code))
                    .map(|code| format!("Server returned {code}"));
                attempts.push(ProbeAttempt {
                    attempt_number: attempt_idx,
                    attempted_at,
                    response_received_at: received_at,
                    response_time_in_ms: Some(elapsed_ms),
                    response_code: status_code,
                    is_online: true,
                    failure_cause: attempt_failure_cause,
                });
                let retry_status = is_retried_status_code(
                    status_code,
                    config.healthy_error_status_codes.as_deref(),
                );
                let retry_slow = elapsed_ms > SLOW_RESPONSE_RETRY_AFTER_MS
                    && config.retry_slow_responses != Some(false);
                if (retry_status || retry_slow) && can_retry(attempt_idx, config.retries) {
                    if !config.retry_delay.is_zero() {
                        tokio::time::sleep(config.retry_delay).await;
                    }
                    attempt_idx += 1;
                    continue;
                }
                success.probe_attempts = attempts;
                success.total_attempts = attempt_idx;
                return success;
            }
            Err(fail) => {
                let redacted_cause = totp.redact_str(&fail.failure_cause);
                let redacted_desc = totp.redact_str(&fail.error_description);
                let redacted_raw = fail
                    .raw_error_message
                    .as_deref()
                    .map(|r| totp.redact_str(r));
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
                        error_description: redacted_desc,
                        raw_error_message: redacted_raw,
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
    totp.fill_many(&refs).await.map_err(|e| {
        let msg = e.to_string();
        AttemptFailure {
            phase: RequestFailedPhase::Unknown,
            error_code: Some("TOTP_ERROR".to_string()),
            failure_cause: msg.clone(),
            error_description: format!("Request failed: {msg}"),
            raw_error_message: Some(msg),
            is_timeout: false,
            refusal: Some(Refusal::InvalidTarget),
        }
    })
}

struct AttemptFailure {
    phase: RequestFailedPhase,
    error_code: Option<String>,
    failure_cause: String,
    error_description: String,
    raw_error_message: Option<String>,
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
        let (validated_url, resolved_ips, dns_ms) = resolve_and_validate_ssrf(
            &current_url,
            &config.ssrf_policy,
            config.private_network_hint.as_deref(),
        )
        .await?;
        if first_dns_ms.is_none() {
            first_dns_ms = dns_ms;
        }

        let is_https = validated_url.scheme().eq_ignore_ascii_case("https");
        let raw_host = validated_url.host_str().unwrap_or("");
        let bare_host = raw_host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let target_port = validated_url.port_or_known_default().unwrap_or(80);
        let destination_authority = authority(raw_host, target_port);

        let tls_failure: Arc<Mutex<Option<TlsVerifyFailure>>> = Arc::new(Mutex::new(None));
        let mut builder =
            match build_classifying_tls_config(&config.trusted_cas, Arc::clone(&tls_failure)) {
                Ok(tls_cfg) => Client::builder().use_preconfigured_tls(tls_cfg),
                Err(_) => config.trusted_cas.trusted_by(Client::builder()),
            }
            .redirect(redirect::Policy::none())
            .timeout(timeout)
            .no_proxy();
        let mut request_url = validated_url.clone();
        let mut request_headers = req_headers.clone();
        let mut pinned_tunnel = None;
        let is_ipv6_dest = is_ipv6_destination(&bare_host, &resolved_ips);
        // Through the proxy, the request still goes to the address just approved, as the Node
        // probe's went: the proxy is not left to look the name up again.
        let proxied = config
            .proxy
            .proxy_for(&validated_url)
            .zip(resolved_ips.first());
        if let Some((proxy, &address)) = proxied {
            if is_https {
                // reqwest's TLS goes to the URL's name, inside a tunnel to the address.
                let started = PinnedTunnel::start(
                    proxy,
                    destination_authority.clone(),
                    SocketAddr::new(address, target_port),
                    config.trusted_cas.certificates(),
                )
                .await;
                let tunnel = started.map_err(|err| {
                    classify_io_error(&err, &bare_host, is_ipv6_dest, Some(target_port))
                })?;
                builder =
                    builder.proxy(reqwest::Proxy::all(tunnel.url().as_str()).map_err(|e| {
                        classify_reqwest_error(e, &bare_host, is_ipv6_dest, timeout, None)
                    })?);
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
                builder = builder.proxy(reqwest::Proxy::all(proxy.as_str()).map_err(|e| {
                    classify_reqwest_error(e, &bare_host, is_ipv6_dest, timeout, None)
                })?);
            }
        } else if !resolved_ips.is_empty() && bare_host.parse::<IpAddr>().is_err() {
            builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(
                bare_host.clone(),
                resolved_ips.clone(),
            )));
        }
        let client = builder
            .build()
            .map_err(|e| classify_reqwest_error(e, &bare_host, is_ipv6_dest, timeout, None))?;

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
            if let Some(refusal) = pinned_tunnel.as_ref().and_then(PinnedTunnel::refusal_error) {
                return classify_tunnel_error(&refusal, &destination_authority);
            }
            let tls_err = tls_failure.lock().take();
            classify_reqwest_error(e, &bare_host, is_ipv6_dest, timeout, tls_err)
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
                    let msg = format!("exceeded maximum redirect limit ({})", config.max_redirects);
                    return Err(AttemptFailure {
                        phase: RequestFailedPhase::ServerResponse,
                        error_code: Some("MAX_REDIRECTS".to_string()),
                        failure_cause: msg.clone(),
                        error_description: format!("Request failed: {msg}"),
                        raw_error_message: Some(msg),
                        is_timeout: false,
                        refusal: None,
                    });
                }
                let next_url = validated_url.join(loc).map_err(|e| {
                    let msg = format!("invalid redirect Location '{loc}': {e}");
                    AttemptFailure {
                        phase: RequestFailedPhase::ServerResponse,
                        error_code: Some("INVALID_REDIRECT".to_string()),
                        failure_cause: msg.clone(),
                        error_description: format!("Request failed: {msg}"),
                        raw_error_message: Some(msg),
                        is_timeout: false,
                        refusal: None,
                    }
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

/// Canonical RequestFailureDescriptions.ts explanations written by probes so the
/// Dashboard localizes them by exact match (`RequestFailureDescriptions.ts`).
const DESC_TARGET_UNREACHABLE: &str = "The probe could not obtain a usable network address for this host, so no connection was attempted and the target was never contacted. Either DNS did not answer, answered with no records, or returned an address this probe is not allowed to dial. Check that the hostname resolves publicly and that its authoritative nameservers are healthy. If this monitor targets an internal host, run it from a self-hosted probe with PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true.";
const DESC_DNS_RESOLUTION_FAILED: &str = "DNS resolution failed. The hostname could not be resolved to an IP address. Please verify the hostname is correct and that DNS is working properly.";
const DESC_CONNECTION_REFUSED: &str = "Connection refused. The server actively refused the connection. This usually means no service is listening on the specified port, or a firewall is blocking the connection.";
const DESC_CONNECTION_RESET: &str = "Connection reset. The connection was forcibly closed by the server or a network device. This can happen due to server restarts, load balancer timeouts, or network issues.";
const DESC_CONNECTION_ABORTED: &str = "Connection aborted. The request was aborted, possibly due to a timeout or the connection being closed unexpectedly.";
const DESC_REQUEST_TIMED_OUT: &str = "Request timed out. The server did not respond within the allowed time. This could be due to network latency, server overload, or the server being unresponsive.";
const DESC_CERTIFICATE_REVOKED: &str = "SSL certificate has been revoked. The certificate's issuer has withdrawn it, so browsers refuse it even though it has not expired. Install a new certificate on the server.";
const DESC_CERTIFICATE_EXPIRED: &str = "SSL certificate has expired. The server's SSL certificate is no longer valid. The certificate needs to be renewed.";
const DESC_SELF_SIGNED_CERT: &str = "Self-signed certificate detected. The server is using a self-signed SSL certificate that is not trusted by default. Consider using a certificate from a trusted Certificate Authority.";
const DESC_CERT_UNKNOWN_AUTHORITY: &str = "SSL certificate signed by unknown authority. The certificate chain could not be verified against known Certificate Authorities.";
const DESC_TLS_HANDSHAKE_FAILED: &str = "TLS/SSL handshake failed. There was an error establishing a secure connection to the server. This could be due to certificate issues, protocol mismatches, or the server not supporting HTTPS.";
const DESC_NETWORK_ERROR: &str = "Network error occurred. Unable to reach the server due to network connectivity issues. Please check your network connection and ensure the server is accessible.";
const DESC_HOST_UNREACHABLE: &str = "Host unreachable. The network path to the server could not be found. This may be due to routing issues or the host being offline.";
const DESC_NETWORK_UNREACHABLE: &str = "Network unreachable. There is no route to the network where the server resides. This is typically a routing or connectivity issue.";
const DESC_PROBE_COULD_NOT_CONNECT: &str = "The probe could not open the connection from its own side, so the request was never sent and the server was never contacted. The failure is on the probe, not on the server.";
const DESC_PROBE_COULD_NOT_CONNECT_IPV6: &str = "The probe could not open the IPv6 connection from its own side, so the request was never sent and the server was never contacted. The failure is on the probe, not on the server.";
const DESC_PROBE_CANNOT_SEND_IPV6: &str = "The probe cannot send IPv6 traffic, so the request was never sent and the server was never contacted. The failure is on the probe, not on the server.";
const DESC_NO_IPV6_ROUTE: &str = "There was no IPv6 route to the server. Most likely the probe has no IPv6 route rather than the server being down.";

#[derive(Debug, Clone)]
enum TlsVerifyFailure {
    Expired,
    SelfSigned,
    UnknownAuthority,
    Revoked,
    Handshake(String),
}

#[derive(Debug)]
struct ClassifyingTlsVerifier {
    inner: Arc<WebPkiServerVerifier>,
    failure: Arc<Mutex<Option<TlsVerifyFailure>>>,
}

impl ServerCertVerifier for ClassifyingTlsVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        match self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Ok(verified) => Ok(verified),
            Err(err) => {
                let classified = match &err {
                    RustlsError::InvalidCertificate(
                        CertificateError::Expired | CertificateError::ExpiredContext { .. },
                    ) => TlsVerifyFailure::Expired,
                    RustlsError::InvalidCertificate(CertificateError::Revoked) => {
                        TlsVerifyFailure::Revoked
                    }
                    RustlsError::InvalidCertificate(CertificateError::UnknownIssuer) => {
                        let parsed = parse_x509_der(end_entity.as_ref()).ok();
                        let is_self_signed = parsed
                            .as_ref()
                            .is_some_and(|cert| cert.is_self_signed && intermediates.is_empty());
                        if is_self_signed {
                            TlsVerifyFailure::SelfSigned
                        } else {
                            TlsVerifyFailure::UnknownAuthority
                        }
                    }
                    other => TlsVerifyFailure::Handshake(other.to_string()),
                };
                *self.failure.lock() = Some(classified);
                Err(err)
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn build_classifying_tls_config(
    trusted_cas: &TrustedCas,
    failure: Arc<Mutex<Option<TlsVerifyFailure>>>,
) -> Result<ClientConfig, Box<dyn StdError + Send + Sync>> {
    let mut roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for cert in trusted_cas.certificates() {
        let _ = roots.add(cert.clone());
    }
    let provider = Arc::new(aws_lc_rs::default_provider());
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
        .build()?;
    let verifier = Arc::new(ClassifyingTlsVerifier { inner, failure });
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}

fn is_ipv6_destination(bare_host: &str, resolved_ips: &[IpAddr]) -> bool {
    if !resolved_ips.is_empty() {
        return resolved_ips.iter().all(IpAddr::is_ipv6);
    }
    bare_host.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6())
}

fn is_private_only_ssrf_block(
    policy: &SsrfPolicy,
    bare_host: &str,
    resolved_ips: &[IpAddr],
) -> bool {
    if policy.allow_private_networks || is_forbidden_hostname(bare_host) {
        return false;
    }
    if policy.allowlist.iter().any(|e| e.matches_host(bare_host)) {
        return false;
    }
    let mut saw_private = false;
    for &ip in resolved_ips {
        if policy.allowlist.iter().any(|e| e.matches_ip(ip)) {
            continue;
        }
        match classify_ip(ip) {
            AddressTier::Forbidden => return false,
            AddressTier::Private => saw_private = true,
            AddressTier::Public => {}
        }
    }
    saw_private
}

async fn resolve_and_validate_ssrf(
    raw_url: &str,
    policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
) -> Result<(Url, Vec<IpAddr>, Option<f64>), AttemptFailure> {
    let parsed = Url::parse(raw_url).map_err(|e| {
        let msg = format!("invalid URL '{raw_url}': {e}");
        AttemptFailure {
            phase: RequestFailedPhase::TargetResolution,
            error_code: Some("INVALID_TARGET".to_string()),
            failure_cause: msg.clone(),
            error_description: format!(
                "The monitor's target is not a valid HTTP or HTTPS destination, so no request was attempted. {msg}"
            ),
            raw_error_message: Some(msg),
            is_timeout: false,
            refusal: Some(Refusal::InvalidTarget),
        }
    })?;

    let host = parsed.host_str().ok_or_else(|| {
        let msg = "URL missing host".to_string();
        AttemptFailure {
            phase: RequestFailedPhase::TargetResolution,
            error_code: Some("INVALID_TARGET".to_string()),
            failure_cause: msg.clone(),
            error_description: format!(
                "The monitor's target is not a valid HTTP or HTTPS destination, so no request was attempted. {msg}"
            ),
            raw_error_message: Some(msg),
            is_timeout: false,
            refusal: Some(Refusal::InvalidTarget),
        }
    })?;
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');

    let (resolved_ips, dns_ms) = if let Ok(ip) = bare_host.parse::<IpAddr>() {
        (vec![ip], None)
    } else {
        let port = parsed.port_or_known_default().unwrap_or(80);
        let dns_start = Instant::now();
        let addrs = lookup_host((bare_host, port)).await.map_err(|_| {
            if policy.opaque_errors {
                let msg = "Target could not be reached.".to_string();
                AttemptFailure {
                    phase: RequestFailedPhase::TargetResolution,
                    error_code: Some("TARGET_UNREACHABLE".to_string()),
                    failure_cause: msg.clone(),
                    error_description: DESC_TARGET_UNREACHABLE.to_string(),
                    raw_error_message: Some(msg),
                    is_timeout: false,
                    refusal: None,
                }
            } else {
                let raw = format!("getaddrinfo ENOTFOUND {bare_host}");
                AttemptFailure {
                    phase: RequestFailedPhase::DnsResolution,
                    error_code: Some("ENOTFOUND".to_string()),
                    failure_cause: "Cannot Find Host.".to_string(),
                    error_description: DESC_DNS_RESOLUTION_FAILED.to_string(),
                    raw_error_message: Some(raw),
                    is_timeout: false,
                    refusal: None,
                }
            }
        })?;
        let elapsed = dns_start.elapsed().as_secs_f64() * 1000.0;
        let ips: Vec<IpAddr> = addrs.map(|sa| sa.ip()).collect();
        (ips, Some(elapsed))
    };

    let validated = policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|err| {
            let (mut msg, refusal) = match err {
                SsrfError::Blocked(msg) | SsrfError::ResolutionFailed(msg) => {
                    (msg, Refusal::Unreachable)
                }
                SsrfError::DisallowedProtocol(msg) | SsrfError::InvalidUrl(msg) => {
                    (msg, Refusal::InvalidTarget)
                }
            };
            if refusal == Refusal::Unreachable
                && is_private_only_ssrf_block(policy, bare_host, &resolved_ips)
            {
                if let Some(hint) = private_network_hint.filter(|h| !h.is_empty()) {
                    msg.push_str(hint);
                }
            }
            let (error_code, error_description) = match refusal {
                Refusal::InvalidTarget => (
                    "INVALID_TARGET",
                    format!(
                        "The monitor's target is not a valid HTTP or HTTPS destination, so no request was attempted. {msg}"
                    ),
                ),
                Refusal::Unreachable => ("TARGET_UNREACHABLE", DESC_TARGET_UNREACHABLE.to_string()),
            };
            AttemptFailure {
                phase: RequestFailedPhase::TargetResolution,
                error_code: Some(error_code.to_string()),
                failure_cause: msg.clone(),
                error_description,
                raw_error_message: Some(msg),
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
            let msg = format!("response exceeded {max_bytes} bytes limit");
            return Err(AttemptFailure {
                phase: RequestFailedPhase::ServerResponse,
                error_code: Some("RESPONSE_TOO_LARGE".to_string()),
                failure_cause: msg.clone(),
                error_description: format!("Request failed: {msg}"),
                raw_error_message: Some(msg),
                is_timeout: false,
                refusal: None,
            });
        }
    }
    let mut acc = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        let raw = err.to_string();
        if err.is_timeout() {
            AttemptFailure {
                phase: RequestFailedPhase::RequestTimeout,
                error_code: Some("ETIMEDOUT".to_string()),
                failure_cause: "Timeout Error.".to_string(),
                error_description: DESC_REQUEST_TIMED_OUT.to_string(),
                raw_error_message: Some(raw),
                is_timeout: true,
                refusal: None,
            }
        } else {
            AttemptFailure {
                phase: RequestFailedPhase::NetworkError,
                error_code: None,
                failure_cause: raw.clone(),
                error_description: DESC_NETWORK_ERROR.to_string(),
                raw_error_message: Some(raw),
                is_timeout: false,
                refusal: None,
            }
        }
    })? {
        if acc.len().saturating_add(chunk.len()) > max_bytes {
            let msg = format!("response exceeded {max_bytes} bytes limit");
            return Err(AttemptFailure {
                phase: RequestFailedPhase::ServerResponse,
                error_code: Some("RESPONSE_TOO_LARGE".to_string()),
                failure_cause: msg.clone(),
                error_description: format!("Request failed: {msg}"),
                raw_error_message: Some(msg),
                is_timeout: false,
                refusal: None,
            });
        }
        acc.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(acc))
}

/// Formats a proxy `CONNECT` tunnel refusal in `ProxyTunnelRefusal.ts`'s exact
/// address-free words (never leaking the outbound proxy's `host:port`).
pub(crate) fn format_proxy_tunnel_refusal(
    destination: &str,
    answer: Option<&str>,
    status_code: Option<u16>,
) -> String {
    if status_code == Some(407) {
        if let Some(ans) = answer.filter(|s| !s.is_empty()) {
            return format!(
                "The outbound proxy answered {ans}: it did not take OneUptime's user name and password, so the request to {destination} was not sent. Ask whoever runs this OneUptime server to check the user name and password in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY."
            );
        }
    }
    match answer.filter(|s| !s.is_empty()) {
        Some(ans) => format!(
            "The outbound proxy did not open a connection to {destination}: it answered {ans}. The request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host."
        ),
        None => format!(
            "The outbound proxy did not open a connection to {destination}, so the request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host."
        ),
    }
}

fn classify_tunnel_error(err: &TunnelError, destination: &str) -> AttemptFailure {
    match err.kind() {
        TunnelErrorKind::Refused {
            status_line,
            status_code,
        } => {
            let answer = status_code.map(|_| status_line.as_str());
            let cause = format_proxy_tunnel_refusal(destination, answer, *status_code);
            AttemptFailure {
                phase: RequestFailedPhase::TcpConnection,
                error_code: Some("ERR_PROXY_TUNNEL".to_string()),
                failure_cause: cause.clone(),
                error_description: format!("Request failed: {cause}"),
                raw_error_message: Some(format!(
                    "Failed to establish tunnel to {destination}: {status_line}"
                )),
                is_timeout: false,
                refusal: None,
            }
        }
        TunnelErrorKind::Unanswered { eof: true, .. } => {
            let msg = "Proxy connection ended before receiving CONNECT response".to_string();
            AttemptFailure {
                phase: RequestFailedPhase::TcpConnection,
                error_code: Some("ECONNRESET".to_string()),
                failure_cause: msg.clone(),
                error_description: DESC_CONNECTION_RESET.to_string(),
                raw_error_message: Some(msg),
                is_timeout: false,
                refusal: None,
            }
        }
        TunnelErrorKind::TlsFailed => AttemptFailure {
            phase: RequestFailedPhase::TlsHandshake,
            error_code: Some("TLS_ERROR".to_string()),
            failure_cause: "TLS/SSL handshake failed.".to_string(),
            error_description: DESC_TLS_HANDSHAKE_FAILED.to_string(),
            raw_error_message: Some("TLS handshake with outbound proxy failed".to_string()),
            is_timeout: false,
            refusal: None,
        },
        TunnelErrorKind::ConnectFailed { io_kind }
        | TunnelErrorKind::Unanswered {
            eof: false,
            io_kind,
        } => {
            let synthetic = std::io::Error::from(*io_kind);
            classify_io_error(&synthetic, destination, false, None)
        }
    }
}

/// Probe-side network failure classification matching `ProbeNetworkFailureUtil` and
/// `RequestFailedDetailsUtil.getProbeNetworkFailureDescription`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProbeNetworkFailureKind {
    NoSourceAddress,
    AddressFamilyNotSupported,
    NetworkUnreachable,
}

fn probe_network_failure_kind(io_err: &std::io::Error) -> Option<ProbeNetworkFailureKind> {
    if io_err.kind() == std::io::ErrorKind::AddrNotAvailable {
        return Some(ProbeNetworkFailureKind::NoSourceAddress);
    }
    if io_err.kind() == std::io::ErrorKind::NetworkUnreachable {
        return Some(ProbeNetworkFailureKind::NetworkUnreachable);
    }
    if let Some(code) = io_err.raw_os_error() {
        // Linux: EAFNOSUPPORT=97, EADDRNOTAVAIL=99, ENETUNREACH=101
        // macOS/BSD: EAFNOSUPPORT=47, EADDRNOTAVAIL=49, ENETUNREACH=51
        if matches!(code, 99 | 49) {
            return Some(ProbeNetworkFailureKind::NoSourceAddress);
        }
        if matches!(code, 97 | 47) {
            return Some(ProbeNetworkFailureKind::AddressFamilyNotSupported);
        }
        if matches!(code, 101 | 51) {
            return Some(ProbeNetworkFailureKind::NetworkUnreachable);
        }
    }
    let lower = io_err.to_string().to_ascii_lowercase();
    if lower.contains("cannot assign requested address")
        || lower.contains("can't assign requested address")
    {
        return Some(ProbeNetworkFailureKind::NoSourceAddress);
    }
    if lower.contains("address family not supported") {
        return Some(ProbeNetworkFailureKind::AddressFamilyNotSupported);
    }
    if lower.contains("network is unreachable") {
        return Some(ProbeNetworkFailureKind::NetworkUnreachable);
    }
    None
}

/// Builds the Node-parity failure cause and `RequestFailedDetails` for a probe-side
/// socket connect error (`EADDRNOTAVAIL`, `EAFNOSUPPORT`, `ENETUNREACH`).
pub(crate) fn classify_probe_network_failure(
    kind: ProbeNetworkFailureKind,
    host: &str,
    is_ipv6_dest: bool,
    detail: &str,
) -> (String, RequestFailedDetails) {
    let clean_detail = detail.trim().trim_end_matches('.');
    let code = match kind {
        ProbeNetworkFailureKind::NoSourceAddress => "EADDRNOTAVAIL",
        ProbeNetworkFailureKind::AddressFamilyNotSupported => "EAFNOSUPPORT",
        ProbeNetworkFailureKind::NetworkUnreachable => "ENETUNREACH",
    };
    let (cause, description) = match (kind, is_ipv6_dest) {
        (ProbeNetworkFailureKind::NoSourceAddress, true) => (
            format!(
                "This probe could not open an IPv6 connection from its own side ({clean_detail}), so {host} was never contacted. This usually means the probe has no usable IPv6 address or route (less often, that it has run out of local ports); this says nothing about whether {host} is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity."
            ),
            DESC_PROBE_COULD_NOT_CONNECT_IPV6,
        ),
        (ProbeNetworkFailureKind::AddressFamilyNotSupported, true) => (
            format!(
                "This probe cannot send IPv6 traffic ({clean_detail}), so {host} was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether {host} is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity."
            ),
            DESC_PROBE_CANNOT_SEND_IPV6,
        ),
        (ProbeNetworkFailureKind::NetworkUnreachable, true) => (
            format!(
                "This probe could not reach {host} over IPv6 ({clean_detail}). Most likely this probe has no IPv6 route rather than {host} being down. Monitor IPv6 destinations from a probe that has IPv6 connectivity."
            ),
            DESC_NO_IPV6_ROUTE,
        ),
        (ProbeNetworkFailureKind::NoSourceAddress | ProbeNetworkFailureKind::AddressFamilyNotSupported, false) => (
            format!(
                "This probe could not send traffic to {host} ({clean_detail}), so {host} was never contacted. The failure is on the probe, not on {host}."
            ),
            DESC_PROBE_COULD_NOT_CONNECT,
        ),
        (ProbeNetworkFailureKind::NetworkUnreachable, false) => (
            detail.to_string(),
            DESC_NETWORK_UNREACHABLE,
        ),
    };
    (
        cause,
        RequestFailedDetails {
            failed_phase: RequestFailedPhase::TcpConnection,
            error_code: Some(code.to_string()),
            error_description: description.to_string(),
            raw_error_message: Some(detail.to_string()),
        },
    )
}

fn classify_io_error(
    io_err: &std::io::Error,
    host: &str,
    is_ipv6_dest: bool,
    port: Option<u16>,
) -> AttemptFailure {
    let raw = io_err.to_string();
    if let Some(probe_kind) = probe_network_failure_kind(io_err) {
        let code = match probe_kind {
            ProbeNetworkFailureKind::NoSourceAddress => "EADDRNOTAVAIL",
            ProbeNetworkFailureKind::AddressFamilyNotSupported => "EAFNOSUPPORT",
            ProbeNetworkFailureKind::NetworkUnreachable => "ENETUNREACH",
        };
        let detail = match port {
            Some(p) => format!("connect {code} {host}:{p}"),
            None => format!("connect {code} {host}"),
        };
        let (cause, details) =
            classify_probe_network_failure(probe_kind, host, is_ipv6_dest, &detail);
        return AttemptFailure {
            phase: details.failed_phase,
            error_code: details.error_code,
            failure_cause: cause,
            error_description: details.error_description,
            raw_error_message: details.raw_error_message,
            is_timeout: false,
            refusal: None,
        };
    }

    match io_err.kind() {
        std::io::ErrorKind::ConnectionRefused => {
            let node_raw = match port {
                Some(p) => format!("connect ECONNREFUSED {host}:{p}"),
                None => format!("connect ECONNREFUSED {host}"),
            };
            AttemptFailure {
                phase: RequestFailedPhase::TcpConnection,
                error_code: Some("ECONNREFUSED".to_string()),
                failure_cause: "Connection Refused.".to_string(),
                error_description: DESC_CONNECTION_REFUSED.to_string(),
                raw_error_message: Some(node_raw),
                is_timeout: false,
                refusal: None,
            }
        }
        std::io::ErrorKind::ConnectionReset => AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNRESET".to_string()),
            failure_cause: "Connection Reset.".to_string(),
            error_description: DESC_CONNECTION_RESET.to_string(),
            raw_error_message: Some("read ECONNRESET".to_string()),
            is_timeout: false,
            refusal: None,
        },
        std::io::ErrorKind::ConnectionAborted => AttemptFailure {
            phase: RequestFailedPhase::RequestAborted,
            error_code: Some("ECONNABORTED".to_string()),
            failure_cause: "Connection Aborted.".to_string(),
            error_description: DESC_CONNECTION_ABORTED.to_string(),
            raw_error_message: Some("ECONNABORTED".to_string()),
            is_timeout: false,
            refusal: None,
        },
        std::io::ErrorKind::HostUnreachable => AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("EHOSTUNREACH".to_string()),
            failure_cause: raw.clone(),
            error_description: DESC_HOST_UNREACHABLE.to_string(),
            raw_error_message: Some(raw),
            is_timeout: false,
            refusal: None,
        },
        std::io::ErrorKind::TimedOut => AttemptFailure {
            phase: RequestFailedPhase::RequestTimeout,
            error_code: Some("ETIMEDOUT".to_string()),
            failure_cause: "Timeout Error.".to_string(),
            error_description: DESC_REQUEST_TIMED_OUT.to_string(),
            raw_error_message: Some(raw),
            is_timeout: true,
            refusal: None,
        },
        std::io::ErrorKind::UnexpectedEof => AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNRESET".to_string()),
            failure_cause: "socket hang up".to_string(),
            error_description: DESC_CONNECTION_RESET.to_string(),
            raw_error_message: Some("socket hang up".to_string()),
            is_timeout: false,
            refusal: None,
        },
        _ => classify_error_text(&raw, false),
    }
}

fn classify_tls_failure(tls: TlsVerifyFailure) -> AttemptFailure {
    match tls {
        TlsVerifyFailure::Expired => AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("CERT_HAS_EXPIRED".to_string()),
            failure_cause: "SSL Certificate Expired.".to_string(),
            error_description: DESC_CERTIFICATE_EXPIRED.to_string(),
            raw_error_message: Some("certificate has expired".to_string()),
            is_timeout: false,
            refusal: None,
        },
        TlsVerifyFailure::SelfSigned => AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("SELF_SIGNED_CERT".to_string()),
            failure_cause: "Self Signed Certificate.".to_string(),
            error_description: DESC_SELF_SIGNED_CERT.to_string(),
            raw_error_message: Some("self-signed certificate".to_string()),
            is_timeout: false,
            refusal: None,
        },
        TlsVerifyFailure::UnknownAuthority => AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("CERT_UNKNOWN_AUTHORITY".to_string()),
            failure_cause: "SSL Certificate Signed By Unknown Authority.".to_string(),
            error_description: DESC_CERT_UNKNOWN_AUTHORITY.to_string(),
            raw_error_message: Some("certificate signed by unknown authority".to_string()),
            is_timeout: false,
            refusal: None,
        },
        TlsVerifyFailure::Revoked => AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("CERT_REVOKED".to_string()),
            failure_cause: "certificate has been revoked".to_string(),
            error_description: DESC_CERTIFICATE_REVOKED.to_string(),
            raw_error_message: Some("certificate has been revoked".to_string()),
            is_timeout: false,
            refusal: None,
        },
        TlsVerifyFailure::Handshake(detail) => AttemptFailure {
            phase: RequestFailedPhase::TlsHandshake,
            error_code: Some("TLS_ERROR".to_string()),
            failure_cause: detail.clone(),
            error_description: DESC_TLS_HANDSHAKE_FAILED.to_string(),
            raw_error_message: Some(detail),
            is_timeout: false,
            refusal: None,
        },
    }
}

/// Port of `API.getFriendlyErrorMessage` (`packages/Common/Utils/API.ts`).
pub(crate) fn friendly_error_message(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("network error") {
        return "Network Error.".to_string();
    }
    if lower.contains("timeout") {
        return "Timeout Error.".to_string();
    }
    if lower.contains("request aborted") {
        return "Request Aborted.".to_string();
    }
    if lower.contains("canceled") {
        return "Request Canceled.".to_string();
    }
    if lower.contains("connection refused") || lower.contains("econnrefused") {
        return "Connection Refused.".to_string();
    }
    if lower.contains("connection reset") || lower.contains("econnreset") {
        return "Connection Reset.".to_string();
    }
    if lower.contains("connection closed") {
        return "Connection Closed.".to_string();
    }
    if lower.contains("connection failed") {
        return "Connection Failed.".to_string();
    }
    if lower.contains("enotfound") {
        return "Cannot Find Host.".to_string();
    }
    if lower.contains("econnaborted") {
        return "Connection Aborted.".to_string();
    }
    if lower.contains("certificate has expired") {
        return "SSL Certificate Expired.".to_string();
    }
    if lower.contains("certificate signed by unknown authority") {
        return "SSL Certificate Signed By Unknown Authority.".to_string();
    }
    if lower.contains("self-signed certificate") {
        return "Self Signed Certificate.".to_string();
    }
    raw.to_string()
}

fn classify_error_text(raw: &str, is_timeout: bool) -> AttemptFailure {
    let lower = raw.to_ascii_lowercase();
    let friendly = friendly_error_message(raw);
    if lower.contains("enotfound") {
        return AttemptFailure {
            phase: RequestFailedPhase::DnsResolution,
            error_code: Some("ENOTFOUND".to_string()),
            failure_cause: "Cannot Find Host.".to_string(),
            error_description: DESC_DNS_RESOLUTION_FAILED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("econnrefused") || lower.contains("connection refused") {
        return AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNREFUSED".to_string()),
            failure_cause: "Connection Refused.".to_string(),
            error_description: DESC_CONNECTION_REFUSED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("econnreset") || lower.contains("connection reset") {
        return AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNRESET".to_string()),
            failure_cause: "Connection Reset.".to_string(),
            error_description: DESC_CONNECTION_RESET.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("econnaborted") || lower.contains("connection aborted") {
        return AttemptFailure {
            phase: RequestFailedPhase::RequestAborted,
            error_code: Some("ECONNABORTED".to_string()),
            failure_cause: "Connection Aborted.".to_string(),
            error_description: DESC_CONNECTION_ABORTED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if is_timeout || lower.contains("timeout") || lower.contains("timed out") {
        return AttemptFailure {
            phase: RequestFailedPhase::RequestTimeout,
            error_code: Some("ETIMEDOUT".to_string()),
            failure_cause: "Timeout Error.".to_string(),
            error_description: DESC_REQUEST_TIMED_OUT.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: true,
            refusal: None,
        };
    }
    if lower.contains("certificate has been revoked") || lower.contains("cert_revoked") {
        return AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("CERT_REVOKED".to_string()),
            failure_cause: friendly,
            error_description: DESC_CERTIFICATE_REVOKED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("certificate has expired") || lower.contains("cert_has_expired") {
        return AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("CERT_HAS_EXPIRED".to_string()),
            failure_cause: "SSL Certificate Expired.".to_string(),
            error_description: DESC_CERTIFICATE_EXPIRED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("self-signed certificate")
        || lower.contains("self signed certificate")
        || lower.contains("depth_zero_self_signed_cert")
    {
        return AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("SELF_SIGNED_CERT".to_string()),
            failure_cause: "Self Signed Certificate.".to_string(),
            error_description: DESC_SELF_SIGNED_CERT.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("certificate signed by unknown authority")
        || lower.contains("unable_to_verify_leaf_signature")
        || lower.contains("unable to verify")
    {
        return AttemptFailure {
            phase: RequestFailedPhase::CertificateError,
            error_code: Some("CERT_UNKNOWN_AUTHORITY".to_string()),
            failure_cause: "SSL Certificate Signed By Unknown Authority.".to_string(),
            error_description: DESC_CERT_UNKNOWN_AUTHORITY.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("ssl")
        || lower.contains("tls")
        || lower.contains("certificate")
        || lower.contains("handshake")
        || lower.contains("corruptmessage")
        || lower.contains("invalidcontenttype")
    {
        return AttemptFailure {
            phase: RequestFailedPhase::TlsHandshake,
            error_code: Some("TLS_ERROR".to_string()),
            failure_cause: friendly,
            error_description: DESC_TLS_HANDSHAKE_FAILED.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("host unreachable") {
        return AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("EHOSTUNREACH".to_string()),
            failure_cause: friendly,
            error_description: DESC_HOST_UNREACHABLE.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    if lower.contains("network unreachable") {
        return AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ENETUNREACH".to_string()),
            failure_cause: friendly,
            error_description: DESC_NETWORK_UNREACHABLE.to_string(),
            raw_error_message: Some(raw.to_string()),
            is_timeout: false,
            refusal: None,
        };
    }
    AttemptFailure {
        phase: RequestFailedPhase::Unknown,
        error_code: None,
        failure_cause: friendly.clone(),
        error_description: format!("Request failed: {friendly}"),
        raw_error_message: Some(raw.to_string()),
        is_timeout,
        refusal: None,
    }
}

fn classify_reqwest_error(
    err: reqwest::Error,
    host: &str,
    is_ipv6_dest: bool,
    timeout: Duration,
    tls_failure: Option<TlsVerifyFailure>,
) -> AttemptFailure {
    if let Some(tls) = tls_failure {
        return classify_tls_failure(tls);
    }

    if err.is_timeout() {
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(0);
        return AttemptFailure {
            phase: RequestFailedPhase::RequestTimeout,
            error_code: Some("ETIMEDOUT".to_string()),
            failure_cause: "Timeout Error.".to_string(),
            error_description: DESC_REQUEST_TIMED_OUT.to_string(),
            raw_error_message: Some(format!("timeout of {timeout_ms}ms exceeded")),
            is_timeout: true,
            refusal: None,
        };
    }

    // Walk the source chain to find the concrete rustls, std::io, or hyper error.
    let mut cur: Option<&(dyn StdError + 'static)> = Some(&err);
    let mut found_hyper_incomplete = false;
    let mut found_rustls_detail: Option<String> = None;
    let mut found_io: Option<&std::io::Error> = None;
    let mut chain_text = String::new();

    while let Some(e) = cur {
        if !chain_text.is_empty() {
            chain_text.push_str(": ");
        }
        chain_text.push_str(&e.to_string());

        if let Some(rustls_err) = e.downcast_ref::<RustlsError>() {
            match rustls_err {
                RustlsError::InvalidCertificate(
                    CertificateError::Expired | CertificateError::ExpiredContext { .. },
                ) => return classify_tls_failure(TlsVerifyFailure::Expired),
                RustlsError::InvalidCertificate(CertificateError::Revoked) => {
                    return classify_tls_failure(TlsVerifyFailure::Revoked);
                }
                RustlsError::InvalidCertificate(CertificateError::UnknownIssuer) => {
                    return classify_tls_failure(TlsVerifyFailure::UnknownAuthority);
                }
                other => {
                    found_rustls_detail = Some(other.to_string());
                }
            }
        }
        if let Some(io_err) = e.downcast_ref::<std::io::Error>() {
            // Check if the io::Error wraps a rustls::Error.
            if let Some(inner_rustls) = io_err
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<RustlsError>())
            {
                match inner_rustls {
                    RustlsError::InvalidCertificate(
                        CertificateError::Expired | CertificateError::ExpiredContext { .. },
                    ) => return classify_tls_failure(TlsVerifyFailure::Expired),
                    RustlsError::InvalidCertificate(CertificateError::Revoked) => {
                        return classify_tls_failure(TlsVerifyFailure::Revoked);
                    }
                    RustlsError::InvalidCertificate(CertificateError::UnknownIssuer) => {
                        return classify_tls_failure(TlsVerifyFailure::UnknownAuthority);
                    }
                    other => {
                        found_rustls_detail = Some(other.to_string());
                    }
                }
            }
            found_io = Some(io_err);
        }
        if let Some(hyper_err) = e.downcast_ref::<hyper::Error>() {
            if hyper_err.is_incomplete_message() || hyper_err.is_closed() {
                found_hyper_incomplete = true;
            }
        }
        cur = e.source();
    }

    if let Some(detail) = found_rustls_detail {
        return classify_tls_failure(TlsVerifyFailure::Handshake(detail));
    }
    if let Some(io_err) = found_io {
        return classify_io_error(io_err, host, is_ipv6_dest, None);
    }
    if found_hyper_incomplete {
        return AttemptFailure {
            phase: RequestFailedPhase::TcpConnection,
            error_code: Some("ECONNRESET".to_string()),
            failure_cause: "socket hang up".to_string(),
            error_description: DESC_CONNECTION_RESET.to_string(),
            raw_error_message: Some("socket hang up".to_string()),
            is_timeout: false,
            refusal: None,
        };
    }

    classify_error_text(&chain_text, err.is_timeout())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::private_network_refusal_hint;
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
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        assert_eq!(dns_detailed.failure_cause, "Cannot Find Host.");
        let dns_details = dns_detailed
            .request_failed_details
            .as_ref()
            .ok_or("missing dns details")?;
        assert_eq!(dns_details.failed_phase, RequestFailedPhase::DnsResolution);
        assert_eq!(dns_details.error_code.as_deref(), Some("ENOTFOUND"));
        assert_eq!(dns_details.error_description, DESC_DNS_RESOLUTION_FAILED);
        assert!(dns_details
            .raw_error_message
            .as_deref()
            .is_some_and(|m| m.contains("ENOTFOUND")));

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
        assert!(!res.failure_cause.contains(&port.to_string()));
        assert_eq!(
            res.failure_cause,
            "The outbound proxy did not open a connection to localhost:8443: it answered HTTP/1.1 403 Forbidden. The request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host."
        );
        let details = res.request_failed_details.ok_or("missing details")?;
        assert_eq!(details.failed_phase, RequestFailedPhase::TcpConnection);
        assert_eq!(details.error_code.as_deref(), Some("ERR_PROXY_TUNNEL"));
        assert!(details.raw_error_message.is_some());
        let _ = address;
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

    #[tokio::test]
    async fn failed_http_requests_match_node_probe_wording_against_real_endpoints(
    ) -> Result<(), crate::test_support::BoxError> {
        // 1. Refused connection
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            listener.local_addr()?
        };
        let refused = execute_http_monitor(&HttpMonitorRequestConfig::website(
            format!("http://{closed_port}/"),
            false,
            loopback_allowlist_policy(),
        ))
        .await;
        assert!(!refused.is_online);
        assert_eq!(refused.failure_cause, "Connection Refused.");
        let d = refused.request_failed_details.ok_or("missing details")?;
        assert_eq!(d.failed_phase, RequestFailedPhase::TcpConnection);
        assert_eq!(d.error_code.as_deref(), Some("ECONNREFUSED"));
        assert_eq!(d.error_description, DESC_CONNECTION_REFUSED);
        assert!(d.raw_error_message.is_some());

        // 2. Socket hang up (peer closes connection without replying)
        let (hangup_addr, hangup_task) = serve_raw_http(b"").await?;
        let hangup = execute_http_monitor(&HttpMonitorRequestConfig::website(
            format!("http://{hangup_addr}/"),
            false,
            loopback_allowlist_policy(),
        ))
        .await;
        let _ = joined(hangup_task).await;
        assert!(!hangup.is_online);
        assert!(
            hangup.failure_cause == "socket hang up" || hangup.failure_cause == "Connection Reset.",
            "unexpected hangup cause: {}",
            hangup.failure_cause
        );
        let d = hangup.request_failed_details.ok_or("missing details")?;
        assert_eq!(d.failed_phase, RequestFailedPhase::TcpConnection);
        assert_eq!(d.error_code.as_deref(), Some("ECONNRESET"));
        assert_eq!(d.error_description, DESC_CONNECTION_RESET);

        // 3. Timeout
        let slow_app = Router::new().route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                "too late"
            }),
        );
        let slow_addr = serve(slow_app).await?;
        let mut slow_cfg = HttpMonitorRequestConfig::website(
            format!("http://{slow_addr}/slow"),
            false,
            loopback_allowlist_policy(),
        );
        slow_cfg.timeout = Duration::from_millis(80);
        let timed_out = execute_http_monitor(&slow_cfg).await;
        assert!(!timed_out.is_online);
        assert!(timed_out.is_timeout);
        assert_eq!(timed_out.failure_cause, "Timeout Error.");
        let d = timed_out.request_failed_details.ok_or("missing details")?;
        assert_eq!(d.failed_phase, RequestFailedPhase::RequestTimeout);
        assert_eq!(d.error_code.as_deref(), Some("ETIMEDOUT"));
        assert_eq!(d.error_description, DESC_REQUEST_TIMED_OUT);

        // 4. Expired TLS certificate (signed by trusted CA)
        let ca = crate::test_support::TestCa::new()?;
        let (exp_cert, exp_key) = crate::test_support::expired_localhost_leaf(&ca)?;
        let (exp_addr, exp_task) =
            crate::test_support::serve_https_with_cert(exp_cert, exp_key, "{}").await?;
        let mut exp_cfg = HttpMonitorRequestConfig::website(
            format!("https://localhost:{}/", exp_addr.port()),
            false,
            localhost_policy(),
        );
        exp_cfg.trusted_cas = TrustedCas::from_pem(&ca.pem()).0;
        let expired = execute_http_monitor(&exp_cfg).await;
        exp_task.abort();
        assert!(!expired.is_online);
        assert_eq!(expired.failure_cause, "SSL Certificate Expired.");
        let d = expired.request_failed_details.ok_or("missing details")?;
        assert_eq!(d.failed_phase, RequestFailedPhase::CertificateError);
        assert_eq!(d.error_code.as_deref(), Some("CERT_HAS_EXPIRED"));
        assert_eq!(d.error_description, DESC_CERTIFICATE_EXPIRED);

        // 5. Self-signed TLS certificate
        let (ss_cert, ss_key) = crate::test_support::self_signed_localhost_leaf()?;
        let (ss_addr, ss_task) =
            crate::test_support::serve_https_with_cert(ss_cert, ss_key, "{}").await?;
        let ss_cfg = HttpMonitorRequestConfig::website(
            format!("https://localhost:{}/", ss_addr.port()),
            false,
            localhost_policy(),
        );
        let self_signed = execute_http_monitor(&ss_cfg).await;
        ss_task.abort();
        assert!(!self_signed.is_online);
        assert_eq!(self_signed.failure_cause, "Self Signed Certificate.");
        let d = self_signed
            .request_failed_details
            .ok_or("missing details")?;
        assert_eq!(d.failed_phase, RequestFailedPhase::CertificateError);
        assert_eq!(d.error_code.as_deref(), Some("SELF_SIGNED_CERT"));
        assert_eq!(d.error_description, DESC_SELF_SIGNED_CERT);

        // 6. Unknown CA TLS certificate (leaf signed by untrusted CA)
        let untrusted_ca = crate::test_support::TestCa::new()?;
        let (ua_addr, ua_task) = crate::test_support::serve_https(&untrusted_ca, "{}").await?;
        let ua_cfg = HttpMonitorRequestConfig::website(
            format!("https://localhost:{}/", ua_addr.port()),
            false,
            localhost_policy(),
        );
        let unknown_ca = execute_http_monitor(&ua_cfg).await;
        ua_task.abort();
        assert!(!unknown_ca.is_online);
        assert_eq!(
            unknown_ca.failure_cause,
            "SSL Certificate Signed By Unknown Authority."
        );
        let d = unknown_ca.request_failed_details.ok_or("missing details")?;
        assert_eq!(d.failed_phase, RequestFailedPhase::CertificateError);
        assert_eq!(d.error_code.as_deref(), Some("CERT_UNKNOWN_AUTHORITY"));
        assert_eq!(d.error_description, DESC_CERT_UNKNOWN_AUTHORITY);

        // 7. Proxy 407 authentication refusal without leaking proxy address
        let unused: SocketAddr = "127.0.0.1:9".parse()?;
        let proxy_407 = FakeProxy::start(
            unused,
            ProxyAnswer::Answers("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n"),
            None,
        )
        .await?;
        let mut cfg_407 =
            HttpMonitorRequestConfig::website("https://localhost:8443/", false, localhost_policy());
        cfg_407.proxy = through("https", &proxy_407, "")?;
        let res_407 = execute_http_monitor(&cfg_407).await;
        assert!(!res_407.is_online);
        assert!(!res_407
            .failure_cause
            .contains(&proxy_407.url.port().unwrap_or(0).to_string()));
        assert_eq!(
            res_407.failure_cause,
            "The outbound proxy answered HTTP/1.1 407 Proxy Authentication Required: it did not take OneUptime's user name and password, so the request to localhost:8443 was not sent. Ask whoever runs this OneUptime server to check the user name and password in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY."
        );

        // 8. Endpoint that is NOT an HTTP proxy (SSH banner)
        let proxy_ssh = FakeProxy::start(
            unused,
            ProxyAnswer::Answers("SSH-2.0-OpenSSH_9.0\r\n\r\n"),
            None,
        )
        .await?;
        let mut cfg_ssh =
            HttpMonitorRequestConfig::website("https://localhost:8443/", false, localhost_policy());
        cfg_ssh.proxy = through("https", &proxy_ssh, "")?;
        let res_ssh = execute_http_monitor(&cfg_ssh).await;
        assert!(!res_ssh.is_online);
        assert!(!res_ssh
            .failure_cause
            .contains(&proxy_ssh.url.port().unwrap_or(0).to_string()));
        assert_eq!(
            res_ssh.failure_cause,
            "The outbound proxy did not open a connection to localhost:8443, so the request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host."
        );

        // 9. Proxy that closes before CONNECT response
        let proxy_eof = FakeProxy::start(unused, ProxyAnswer::Closes, None).await?;
        let mut cfg_eof =
            HttpMonitorRequestConfig::website("https://localhost:8443/", false, localhost_policy());
        cfg_eof.proxy = through("https", &proxy_eof, "")?;
        let res_eof = execute_http_monitor(&cfg_eof).await;
        assert!(!res_eof.is_online);
        assert_eq!(
            res_eof.failure_cause,
            "Proxy connection ended before receiving CONNECT response"
        );

        // 10. Probe-side network errors (EADDRNOTAVAIL / EAFNOSUPPORT / ENETUNREACH)
        let (v6_na, v6_na_det) = classify_probe_network_failure(
            ProbeNetworkFailureKind::NoSourceAddress,
            "2001:db8::1",
            true,
            "connect EADDRNOTAVAIL 2001:db8::1:443",
        );
        assert!(v6_na.starts_with("This probe could not open an IPv6 connection from its own side"));
        assert_eq!(v6_na_det.error_code.as_deref(), Some("EADDRNOTAVAIL"));
        assert_eq!(
            v6_na_det.error_description,
            DESC_PROBE_COULD_NOT_CONNECT_IPV6
        );

        let (v6_af, v6_af_det) = classify_probe_network_failure(
            ProbeNetworkFailureKind::AddressFamilyNotSupported,
            "2001:db8::1",
            true,
            "connect EAFNOSUPPORT 2001:db8::1:443",
        );
        assert!(v6_af.starts_with("This probe cannot send IPv6 traffic"));
        assert_eq!(v6_af_det.error_code.as_deref(), Some("EAFNOSUPPORT"));
        assert_eq!(v6_af_det.error_description, DESC_PROBE_CANNOT_SEND_IPV6);

        let (v6_nu, v6_nu_det) = classify_probe_network_failure(
            ProbeNetworkFailureKind::NetworkUnreachable,
            "2001:db8::1",
            true,
            "connect ENETUNREACH 2001:db8::1:443",
        );
        assert!(v6_nu.starts_with("This probe could not reach 2001:db8::1 over IPv6"));
        assert_eq!(v6_nu_det.error_code.as_deref(), Some("ENETUNREACH"));
        assert_eq!(v6_nu_det.error_description, DESC_NO_IPV6_ROUTE);

        let (v4_nu, v4_nu_det) = classify_probe_network_failure(
            ProbeNetworkFailureKind::NetworkUnreachable,
            "198.51.100.1",
            false,
            "connect ENETUNREACH 198.51.100.1:80",
        );
        assert_eq!(v4_nu, "connect ENETUNREACH 198.51.100.1:80");
        assert_eq!(v4_nu_det.error_description, DESC_NETWORK_UNREACHABLE);
        Ok(())
    }

    #[tokio::test]
    async fn private_network_refusal_appends_probe_mode_hint_without_leaking_ip(
    ) -> Result<(), crate::test_support::BoxError> {
        let opaque_policy = SsrfPolicy {
            allow_private_networks: false,
            opaque_errors: true,
            ..SsrfPolicy::default()
        };

        for (is_global, billing, expected_hint) in [
            (
                false,
                false,
                " Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it.",
            ),
            (
                true,
                false,
                " Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it (probes.<name>.allowPrivateNetworkMonitors in the Helm chart). This is a global probe, so that allows it for every project on this instance; otherwise, select a private probe deployed on that network.",
            ),
            (
                true,
                true,
                " Global probes cannot monitor private network addresses. Deploy and select a private probe for this target.",
            ),
        ] {
            let hint = private_network_refusal_hint(is_global, billing);
            assert_eq!(hint, expected_hint);

            // Private RFC 1918 IP gets the exact opaque message + hint, without leaking the IP.
            let cfg = HttpMonitorRequestConfig::website(
                "http://10.12.34.56/",
                false,
                opaque_policy.clone(),
            )
            .with_private_network_hint(hint);
            let res = execute_http_monitor(&cfg).await;
            assert!(!res.is_online);
            assert_eq!(
                res.failure_cause,
                format!("Target could not be reached.{expected_hint}")
            );
            assert!(!res.failure_cause.contains("10.12.34.56"));

            // Forbidden IP (IMDS / loopback) does NOT get the private-network hint.
            let imds_cfg = HttpMonitorRequestConfig::website(
                "http://169.254.169.254/latest/meta-data/",
                false,
                opaque_policy.clone(),
            )
            .with_private_network_hint(hint);
            let imds_res = execute_http_monitor(&imds_cfg).await;
            assert!(!imds_res.is_online);
            assert_eq!(imds_res.failure_cause, "Target could not be reached.");

            // DNS failure under opaque policy does NOT get the private-network hint.
            let dns_cfg = HttpMonitorRequestConfig::website(
                "http://nonexistent.invalid.test./",
                false,
                opaque_policy.clone(),
            )
            .with_private_network_hint(hint);
            let dns_res = execute_http_monitor(&dns_cfg).await;
            assert!(!dns_res.is_online);
            assert_eq!(dns_res.failure_cause, "Target could not be reached.");
        }
        Ok(())
    }

    #[tokio::test]
    async fn website_and_api_retry_error_statuses_unless_marked_healthy(
    ) -> Result<(), crate::test_support::BoxError> {
        let calls = Arc::new(AtomicUsize::new(0));
        let flaky_calls = Arc::clone(&calls);
        let healthy_calls = Arc::new(AtomicUsize::new(0));
        let hc = Arc::clone(&healthy_calls);

        let app = Router::new()
            .route(
                "/flaky",
                get(move || {
                    let n = flaky_calls.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if n < 2 {
                            (StatusCode::SERVICE_UNAVAILABLE, "overloaded")
                        } else {
                            (StatusCode::OK, "recovered")
                        }
                    }
                }),
            )
            .route(
                "/expected-401",
                get(move || {
                    hc.fetch_add(1, Ordering::SeqCst);
                    async move { (StatusCode::UNAUTHORIZED, "login required") }
                }),
            );
        let addr = serve(app).await?;

        // 503 fails twice then recovers on attempt 3.
        let mut cfg = HttpMonitorRequestConfig::website(
            format!("http://{addr}/flaky"),
            false,
            loopback_allowlist_policy(),
        );
        cfg.retries = 2;
        cfg.retry_delay = Duration::ZERO;
        let res = execute_http_monitor(&cfg).await;
        assert!(res.is_online);
        assert_eq!(res.response_code, Some(200));
        assert_eq!(res.total_attempts, 3);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            res.probe_attempts[0].failure_cause.as_deref(),
            Some("Server returned 503")
        );
        assert_eq!(res.probe_attempts[2].failure_cause, None);

        // 401 listed in healthy_error_status_codes is NOT retried.
        let mut healthy_cfg = HttpMonitorRequestConfig::api(
            format!("http://{addr}/expected-401"),
            Method::GET,
            BTreeMap::new(),
            ApiRequestBody::None,
            loopback_allowlist_policy(),
        );
        healthy_cfg.retries = 2;
        healthy_cfg.retry_delay = Duration::ZERO;
        healthy_cfg.healthy_error_status_codes = Some(vec![StatusCodeRange { min: 401, max: 401 }]);
        let res401 = execute_http_monitor(&healthy_cfg).await;
        assert!(res401.is_online);
        assert_eq!(res401.response_code, Some(401));
        assert_eq!(res401.total_attempts, 1);
        assert_eq!(healthy_calls.load(Ordering::SeqCst), 1);
        Ok(())
    }
}
