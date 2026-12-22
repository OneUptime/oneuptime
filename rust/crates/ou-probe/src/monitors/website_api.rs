//! Website and API HTTP monitor engines with SSRF DNS-pinning guard (`ou-http-kit`),
//! per-hop redirect validation, `{{timestamp}}`/`{{random}}` & RFC 6238 TOTP expansion,
//! HEAD-to-GET fallback, bounded response reading, and `HttpPhaseTimings`.

use crate::monitors::check_budget::cap_attempt_timeout;
use crate::monitors::network::{HostResolver, SystemResolver};
use crate::monitors::revocation::{
    check_certificate_revocation, describe_revocation, RevocationEgress,
    DEFAULT_REVOCATION_CHECK_TIMEOUT,
};
use crate::monitors::ssl::parse_x509_der;
use crate::monitors::step_limits::{can_retry, RETRY_PAUSE};
use crate::monitors::totp::{expand_dynamic_placeholders, TotpCodeIssuer, TotpSecretSpec};
use crate::outbound_proxy::ProbeProxy;
use crate::proxy_tunnel::{authority, PinnedTunnel, TunnelError, TunnelErrorKind};
use crate::trusted_ca::TrustedCas;
use crate::wire::{HttpPhaseTimings, ProbeAttempt, RequestFailedDetails, RequestFailedPhase};
use aes::cipher::{BlockDecrypt, KeyInit as AesKeyInit};
use aes::{Aes128, Aes192, Aes256};
use base64::Engine as _;
use bytes::Bytes;
use chrono::Utc;
use hmac::{Hmac, Mac as HmacMac};
use http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use md5::{Digest as Md5Digest, Md5};
use ou_http_kit::{
    classify_ip, is_forbidden_hostname, is_private_hostname, AddressTier, PinnedDnsResolver,
    SsrfError, SsrfPolicy,
};
use parking_lot::Mutex;
use reqwest::{redirect, Client};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{
    CertificateDer, PrivateKeyDer, PrivatePkcs1KeyDer, PrivatePkcs8KeyDer, PrivateSec1KeyDer,
    ServerName, UnixTime,
};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as RustlsError, RootCertStore,
    SignatureScheme,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use std::collections::BTreeMap;
use std::error::Error as StdError;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::{form_urlencoded, Url};

mod ssrf_and_errors;
mod tls_and_json5;

#[cfg(test)]
mod coverage_tests;

pub(crate) use ssrf_and_errors::*;
pub(crate) use tls_and_json5::*;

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

/// Default `User-Agent` header sent on probe HTTP requests when the monitor does not specify one.
pub const PROBE_USER_AGENT: &str = concat!("OneUptime-Probe/", env!("CARGO_PKG_VERSION"));
/// Default `Content-Type` header for JSON API monitor requests (`API.getDefaultHeaders`).
pub const DEFAULT_JSON_CONTENT_TYPE: &str = "application/json;charset=UTF-8";
/// Default `Content-Type` header for Text API monitor requests (`TEXT_REQUEST_BODY_CONTENT_TYPE`).
pub const DEFAULT_TEXT_CONTENT_TYPE: &str = "text/plain;charset=UTF-8";
/// Exact Node failure cause when an API monitor's JSON request body cannot be parsed
/// (`ProbeFailureCause.RequestBodyNotJson`).
pub const REQUEST_BODY_NOT_JSON_CAUSE: &str = "The request body is not valid JSON, so the request was not sent. Correct the body, or the value of a monitor secret it uses.";

/// Request payload format for `ApiMonitor` (`anyRequestBody`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ApiRequestBody {
    /// No request body.
    None,
    /// Arbitrary JSON value (object, array, or scalar).
    Json(Value),
    /// Raw JSON or JSON5 text from `MonitorStep.requestBody` (when `requestBodyFormat` is JSON
    /// or unset): validated/converted to strict JSON after placeholder expansion and URL-encoded
    /// when `Content-Type` is `application/x-www-form-urlencoded` and the parsed value is an object.
    JsonText(String),
    /// Raw UTF-8 text sent byte-for-byte (`requestBodyFormat: "Text"`).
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
    /// Whether this request is an API monitor check (adds default `Accept: application/json`
    /// and default `Content-Type` matching Node's `API.getDefaultHeaders`).
    pub is_api_monitor: bool,
    /// Whether redirects should be followed (re-validating SSRF on every hop).
    pub follow_redirects: bool,
    /// Maximum redirects to follow when `follow_redirects` is `true`.
    pub max_redirects: usize,
    /// Allow self-signed / untrusted server certificates on hops matching the monitor's hostname
    /// (`MonitorStep.allowSelfSignedCertificates`).
    pub allow_self_signed_certificates: bool,
    /// Optional PEM-encoded mTLS client certificate (`MonitorStep.tlsClientCertificate`).
    pub tls_client_certificate: Option<String>,
    /// Optional PEM-encoded mTLS client private key (`MonitorStep.tlsClientKey`).
    pub tls_client_key: Option<String>,
    /// Optional passphrase for an encrypted mTLS client private key (`MonitorStep.tlsClientKeyPassphrase`).
    pub tls_client_key_passphrase: Option<String>,
    /// Whether HTTPS hops should verify certificate revocation (OCSP / CRL) after the response
    /// arrives (`PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED`).
    pub check_certificate_revocation: bool,
    /// Per-attempt timeout.
    pub timeout: Duration,
    /// Number of retries after initial failure.
    pub retries: u32,
    /// Delay between retries: a second, as the TS probe pauses.
    pub retry_delay: Duration,
    /// Maximum response body bytes to read.
    pub max_response_bytes: usize,
    /// Whether `HEAD` requests returning 4xx/5xx automatically retry with `GET`.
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
            is_api_monitor: false,
            follow_redirects: true,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            allow_self_signed_certificates: false,
            tls_client_certificate: None,
            tls_client_key: None,
            tls_client_key_passphrase: None,
            check_certificate_revocation: false,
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
        let is_head = method == Method::HEAD;
        Self {
            url: url.into(),
            method,
            headers,
            body,
            is_api_monitor: true,
            follow_redirects: true,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            allow_self_signed_certificates: false,
            tls_client_certificate: None,
            tls_client_key: None,
            tls_client_key_passphrase: None,
            check_certificate_revocation: false,
            timeout: Duration::from_secs(30),
            retries: 0,
            retry_delay: RETRY_PAUSE,
            max_response_bytes: MAX_HTTP_MONITOR_BODY_BYTES,
            fallback_head_to_get: is_head,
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
    execute_http_monitor_with_identity_loader(config, || {
        load_client_identity_async(
            config.tls_client_certificate.as_deref(),
            config.tls_client_key.as_deref(),
            config.tls_client_key_passphrase.as_deref(),
        )
    })
    .await
}

async fn execute_http_monitor_with_identity_loader<F, Fut>(
    config: &HttpMonitorRequestConfig,
    load_identity: F,
) -> HttpMonitorOutcome
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Option<ParsedClientIdentity>, String>>,
{
    let mut totp = TotpCodeIssuer::new(config.totp_secrets.clone());
    let mut attempts = Vec::new();
    let mut attempt_idx = 1u32;

    // Pre-parse and decrypt any mTLS client identity ONCE per monitor step on the blocking pool
    // (outside the retry loop) so PBKDF2 key decryption never stalls async worker threads or
    // repeats on retries.
    let identity_start = Instant::now();
    let identity_attempted_at = Utc::now();
    let parsed_client_identity = match load_identity().await {
        Ok(identity) => identity,
        Err(msg) => {
            let elapsed_ms = identity_start.elapsed().as_secs_f64() * 1000.0;
            let received_at = Utc::now();
            let redacted_cause = totp.redact_str(&msg);
            let redacted_desc = totp.redact_str(&format!(
                "TLS client certificate configuration is invalid. {msg}"
            ));
            let redacted_raw = Some(redacted_cause.clone());
            attempts.push(ProbeAttempt {
                attempt_number: 1,
                attempted_at: identity_attempted_at,
                response_received_at: received_at,
                response_time_in_ms: Some(elapsed_ms),
                response_code: None,
                is_online: false,
                failure_cause: Some(redacted_cause.clone()),
            });
            return HttpMonitorOutcome {
                is_online: false,
                is_timeout: false,
                response_time_in_ms: elapsed_ms,
                response_code: None,
                response_headers: BTreeMap::new(),
                response_body: None,
                http_timings: None,
                failure_cause: redacted_cause,
                request_failed_details: Some(RequestFailedDetails {
                    failed_phase: RequestFailedPhase::TlsHandshake,
                    error_code: Some("TLS_CLIENT_AUTH_INVALID".to_string()),
                    error_description: redacted_desc,
                    raw_error_message: redacted_raw,
                }),
                probe_attempts: attempts,
                total_attempts: 1,
                refusal: Some(Refusal::InvalidTarget),
            };
        }
    };

    loop {
        let attempted_at = Utc::now();
        let waited_before_ms = totp.waited_in_ms();
        let attempt_start = Instant::now();
        // The attempt's timeout, or what is left of its check's time budget when that is less.
        let timeout = cap_attempt_timeout(config.timeout, Duration::ZERO);
        let outcome =
            run_single_http_attempt(config, timeout, &mut totp, parsed_client_identity.as_ref())
                .await;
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

/// Why a request got no answer.
pub(crate) struct AttemptFailure {
    phase: RequestFailedPhase,
    pub(crate) error_code: Option<String>,
    /// Why, in a few words.
    pub(crate) failure_cause: String,
    error_description: String,
    raw_error_message: Option<String>,
    pub(crate) is_timeout: bool,
    refusal: Option<Refusal>,
}

impl AttemptFailure {
    /// True when the request was refused by SSRF or protocol validation before dialing.
    pub(crate) fn is_refusal(&self) -> bool {
        self.refusal.is_some()
    }
}

/// The `error_code` of an answer longer than the probe reads.
pub(crate) const RESPONSE_TOO_LARGE: &str = "RESPONSE_TOO_LARGE";

/// A request made ready to go to the addresses just approved for its URL, and nowhere else,
/// directly or through the probe's proxy (`HttpMonitorRequest.prepare`). It follows no
/// redirect: each is a request of its own, approved again.
pub(crate) struct PinnedRequest {
    pub(crate) client: Client,
    pub(crate) url: Url,
    pub(crate) headers: HeaderMap,
    /// The tunnel a request to an `https:` URL goes to the approved address in, through the
    /// proxy. It closes with this.
    tunnel: Option<PinnedTunnel>,
    bare_host: String,
    destination_authority: String,
    is_ipv6_dest: bool,
}

impl PinnedRequest {
    /// The request for `url`, whose host `addresses` were approved for. `builder` holds its
    /// TLS settings and timeout.
    pub(crate) async fn prepare(
        builder: reqwest::ClientBuilder,
        url: &Url,
        addresses: &[IpAddr],
        mut headers: HeaderMap,
        proxy: &ProbeProxy,
        extra_roots: &[CertificateDer<'static>],
        timeout: Duration,
    ) -> Result<Self, AttemptFailure> {
        let mut builder = builder.redirect(redirect::Policy::none()).no_proxy();
        let raw_host = url.host_str().unwrap_or("");
        let bare_host = raw_host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let target_port = url.port_or_known_default().unwrap_or(80);
        let destination_authority = authority(raw_host, target_port);
        let mut request_url = url.clone();
        let mut pinned_tunnel = None;
        let is_ipv6_dest = is_ipv6_destination(&bare_host, addresses);
        // Through the proxy, the request still goes to the address just approved, as the Node
        // probe's went: the proxy is not left to look the name up again.
        let proxied = proxy.proxy_for(url).zip(addresses.first());
        if let Some((proxy, &address)) = proxied {
            if url.scheme().eq_ignore_ascii_case("https") {
                // reqwest's TLS goes to the URL's name, inside a tunnel to the address.
                let started = PinnedTunnel::start(
                    proxy,
                    destination_authority.clone(),
                    SocketAddr::new(address, target_port),
                    extra_roots,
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
                if !headers.contains_key(header::HOST) {
                    let host = match url.port() {
                        Some(port) => format!("{raw_host}:{port}"),
                        None => raw_host.to_string(),
                    };
                    // A URL's host is always a header value.
                    headers.extend(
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
        } else if !addresses.is_empty() && bare_host.parse::<IpAddr>().is_err() {
            builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(
                bare_host.clone(),
                addresses.to_vec(),
            )));
        }
        let client = builder
            .build()
            .map_err(|e| classify_reqwest_error(e, &bare_host, is_ipv6_dest, timeout, None))?;
        Ok(Self {
            client,
            url: request_url,
            headers,
            tunnel: pinned_tunnel,
            bare_host,
            destination_authority,
            is_ipv6_dest,
        })
    }

    /// Why sending it failed with `error`, given why its TLS failed, if that is known.
    fn failure_of(
        &self,
        error: reqwest::Error,
        timeout: Duration,
        tls_failure: Option<TlsVerifyFailure>,
    ) -> AttemptFailure {
        match self.tunnel.as_ref().and_then(PinnedTunnel::refusal_error) {
            Some(refusal) => classify_tunnel_error(&refusal, &self.destination_authority),
            None => classify_reqwest_error(
                error,
                &self.bare_host,
                self.is_ipv6_dest,
                timeout,
                tls_failure,
            ),
        }
    }

    /// Why sending it failed with `error`.
    pub(crate) fn failure(&self, error: reqwest::Error, timeout: Duration) -> AttemptFailure {
        self.failure_of(error, timeout, None)
    }
}

#[derive(Debug, Clone)]
struct RecordedHopCert {
    leaf_der: Vec<u8>,
    intermediates_der: Vec<Vec<u8>>,
    stapled_ocsp: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawBodyKind {
    Json,
    JsonText,
    Text,
}

fn content_type_media_type(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| {
            s.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|s| !s.is_empty())
}

fn json_value_to_form_string(val: &Value) -> String {
    match val {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => val.to_string(),
    }
}

fn encode_object_as_urlencoded(obj: &Map<String, Value>) -> Bytes {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in obj {
        ser.append_pair(k, &json_value_to_form_string(v));
    }
    Bytes::from(ser.finish().into_bytes())
}

fn same_hostname(a: &Url, b: &Url) -> bool {
    let host_a = a
        .host_str()
        .map(|h| h.trim_end_matches('.').to_ascii_lowercase());
    let host_b = b
        .host_str()
        .map(|h| h.trim_end_matches('.').to_ascii_lowercase());
    host_a.is_some() && host_a == host_b
}

fn apply_default_headers(
    headers: &mut HeaderMap,
    is_api_monitor: bool,
    default_ct: Option<&'static str>,
) {
    if !headers.contains_key(header::USER_AGENT) {
        headers.insert(
            header::USER_AGENT,
            HeaderValue::from_static(PROBE_USER_AGENT),
        );
    }
    if is_api_monitor {
        if !headers.contains_key(header::ACCEPT) {
            headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        }
        if !headers.contains_key(header::CONTENT_TYPE) {
            if let Some(ct) = default_ct {
                headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
            }
        }
    }
}

struct PreparedHttpAttempt {
    expanded_url: String,
    req_headers: HeaderMap,
    body_bytes: Option<Bytes>,
}

async fn prepare_http_attempt_request(
    config: &HttpMonitorRequestConfig,
    totp: &mut TotpCodeIssuer,
) -> Result<PreparedHttpAttempt, AttemptFailure> {
    let header_pairs: Vec<(String, String)> = config
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let raw_body: Option<(RawBodyKind, String)> = match &config.body {
        ApiRequestBody::None => None,
        ApiRequestBody::Text(t) => Some((RawBodyKind::Text, t.clone())),
        ApiRequestBody::JsonText(t) => {
            if t.trim().is_empty() {
                None
            } else {
                Some((RawBodyKind::JsonText, t.clone()))
            }
        }
        ApiRequestBody::Json(val) => Some((RawBodyKind::Json, val.to_string())),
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

    let (body_bytes, default_content_type): (Option<Bytes>, Option<&'static str>) = match raw_body {
        None => (
            None,
            config.is_api_monitor.then_some(DEFAULT_JSON_CONTENT_TYPE),
        ),
        Some((RawBodyKind::Text, _)) => {
            let body_filled = filled_iter.next().unwrap_or_default();
            (
                Some(Bytes::from(body_filled.into_bytes())),
                Some(DEFAULT_TEXT_CONTENT_TYPE),
            )
        }
        Some((RawBodyKind::Json | RawBodyKind::JsonText, _)) => {
            let body_filled = filled_iter.next().unwrap_or_default();
            if body_filled.trim().is_empty() {
                (
                    None,
                    config.is_api_monitor.then_some(DEFAULT_JSON_CONTENT_TYPE),
                )
            } else {
                // Accept strict JSON verbatim; fall back to JSON5 and emit strict JSON
                // (MonitorRequestBody.read in Node).
                let (parsed_val, strict_json_text) =
                    match serde_json::from_str::<Value>(&body_filled) {
                        Ok(val) => (val, body_filled),
                        Err(_) => match parse_json5_to_value(&body_filled) {
                            Ok(val) => {
                                let serialized = serde_json::to_string(&val).unwrap_or_default();
                                (val, serialized)
                            }
                            Err(_) => {
                                return Err(AttemptFailure {
                                    phase: RequestFailedPhase::TargetResolution,
                                    error_code: Some("REQUEST_BODY_NOT_JSON".to_string()),
                                    failure_cause: REQUEST_BODY_NOT_JSON_CAUSE.to_string(),
                                    error_description: REQUEST_BODY_NOT_JSON_CAUSE.to_string(),
                                    raw_error_message: Some(
                                        REQUEST_BODY_NOT_JSON_CAUSE.to_string(),
                                    ),
                                    is_timeout: false,
                                    refusal: Some(Refusal::InvalidTarget),
                                });
                            }
                        },
                    };

                let media_type = content_type_media_type(&req_headers);
                let bytes = match (&parsed_val, media_type.as_deref()) {
                    (Value::Object(obj), Some("application/x-www-form-urlencoded")) => {
                        encode_object_as_urlencoded(obj)
                    }
                    _ => Bytes::from(strict_json_text.into_bytes()),
                };
                (Some(bytes), Some(DEFAULT_JSON_CONTENT_TYPE))
            }
        }
    };

    apply_default_headers(
        &mut req_headers,
        config.is_api_monitor,
        default_content_type,
    );

    Ok(PreparedHttpAttempt {
        expanded_url,
        req_headers,
        body_bytes,
    })
}

async fn check_hop_certificate_revocation(
    config: &HttpMonitorRequestConfig,
    answered_hop_certs: &[RecordedHopCert],
    attempt_deadline: Instant,
) -> Result<(), AttemptFailure> {
    if !config.check_certificate_revocation || answered_hop_certs.is_empty() {
        return Ok(());
    }
    let remaining = attempt_deadline.saturating_duration_since(Instant::now());
    let rev_budget = remaining.min(DEFAULT_REVOCATION_CHECK_TIMEOUT);
    let rev_deadline = Instant::now() + rev_budget;
    let egress = RevocationEgress {
        ssrf_policy: config.ssrf_policy.clone(),
        private_network_hint: config.private_network_hint.clone().unwrap_or_default(),
        proxy: config.proxy.clone(),
        trusted_cas: config.trusted_cas.clone(),
    };
    for hop in answered_hop_certs {
        let left = rev_deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let outcome = check_certificate_revocation(
            &hop.leaf_der,
            &hop.intermediates_der,
            &hop.stapled_ocsp,
            &egress,
            left,
        )
        .await;
        if outcome.status == "Revoked" {
            let msg = describe_revocation(&outcome);
            return Err(AttemptFailure {
                phase: RequestFailedPhase::CertificateError,
                error_code: Some("CERT_REVOKED".to_string()),
                failure_cause: msg.clone(),
                error_description: DESC_CERTIFICATE_REVOKED.to_string(),
                raw_error_message: Some(msg),
                is_timeout: false,
                refusal: None,
            });
        }
    }
    Ok(())
}

fn attempt_timeout_failure() -> AttemptFailure {
    AttemptFailure {
        phase: RequestFailedPhase::RequestTimeout,
        error_code: Some("ETIMEDOUT".to_string()),
        failure_cause: "Timeout Error.".to_string(),
        error_description: DESC_REQUEST_TIMED_OUT.to_string(),
        raw_error_message: Some("request timed out".to_string()),
        is_timeout: true,
        refusal: None,
    }
}

fn remaining_attempt_budget(deadline: Instant) -> Result<Duration, AttemptFailure> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(attempt_timeout_failure())
    } else {
        Ok(remaining)
    }
}

fn collect_response_headers(
    resp_headers: &HeaderMap,
    totp: &TotpCodeIssuer,
) -> BTreeMap<String, String> {
    let mut header_map: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in resp_headers {
        if let Ok(v) = value.to_str() {
            let redacted = totp.redact_str(v);
            header_map
                .entry(name.as_str().to_ascii_lowercase())
                .and_modify(|existing| {
                    existing.push_str(", ");
                    existing.push_str(&redacted);
                })
                .or_insert(redacted);
        }
    }
    header_map
}

async fn run_single_http_attempt(
    config: &HttpMonitorRequestConfig,
    timeout: Duration,
    totp: &mut TotpCodeIssuer,
    parsed_client_identity: Option<&ParsedClientIdentity>,
) -> Result<HttpMonitorOutcome, AttemptFailure> {
    let PreparedHttpAttempt {
        expanded_url,
        req_headers,
        body_bytes,
    } = prepare_http_attempt_request(config, totp).await?;

    let initial_url_str = expanded_url.clone();
    let initial_parsed_url = Url::parse(&initial_url_str).ok();
    let initial_headers = req_headers.clone();
    let initial_body = body_bytes.clone();

    let mut overall_start = Instant::now();
    let mut current_url = expanded_url;
    let mut current_method = config.method.clone();
    let mut current_headers = req_headers;
    let mut current_body = body_bytes;
    let mut redirects_followed = 0usize;
    let mut include_client_identity = true;
    let mut first_dns_ms: Option<f64> = None;
    let mut answered_hop_certs: Vec<RecordedHopCert> = Vec::new();
    let attempt_deadline = Instant::now() + timeout;

    loop {
        let remaining = remaining_attempt_budget(attempt_deadline)?;
        let (validated_url, resolved_ips, dns_ms) = tokio::time::timeout(
            remaining,
            resolve_and_validate_ssrf(
                &current_url,
                &config.ssrf_policy,
                config.private_network_hint.as_deref(),
                MONITOR_TARGET_LABEL,
            ),
        )
        .await
        .map_err(|_| attempt_timeout_failure())??;
        if first_dns_ms.is_none() {
            first_dns_ms = dns_ms;
        }

        let is_https = validated_url.scheme().eq_ignore_ascii_case("https");

        // Node `HttpMonitorRequest.getTlsOptionsForHop`:
        // - `allowSelfSignedCertificates` applies only on hops matching the monitor's own hostname.
        // - Client certificate identity is sent only until the first cross-origin redirect.
        let hop_allow_self_signed = config.allow_self_signed_certificates
            && initial_parsed_url
                .as_ref()
                .is_some_and(|orig| same_hostname(orig, &validated_url));
        let hop_client_identity = if include_client_identity {
            parsed_client_identity
        } else {
            None
        };
        let record_peer_cert =
            config.check_certificate_revocation && is_https && !hop_allow_self_signed;

        let tls_failure: Arc<Mutex<Option<TlsVerifyFailure>>> = Arc::new(Mutex::new(None));
        let recorded_cert: Arc<Mutex<Option<RecordedHopCert>>> = Arc::new(Mutex::new(None));
        let tls_cfg = build_classifying_tls_config(
            &config.trusted_cas,
            Arc::clone(&tls_failure),
            hop_allow_self_signed,
            hop_client_identity,
            record_peer_cert.then(|| Arc::clone(&recorded_cert)),
        )
        .map_err(|err| {
            let msg = format!("TLS setup failed: {err}");
            AttemptFailure {
                phase: RequestFailedPhase::TlsHandshake,
                error_code: Some("TLS_SETUP_ERROR".to_string()),
                failure_cause: msg.clone(),
                error_description: DESC_TLS_HANDSHAKE_FAILED.to_string(),
                raw_error_message: Some(msg),
                is_timeout: false,
                refusal: Some(Refusal::InvalidTarget),
            }
        })?;
        let remaining = remaining_attempt_budget(attempt_deadline)?;
        let builder = Client::builder()
            .use_preconfigured_tls(tls_cfg)
            .timeout(remaining);
        let pinned = tokio::time::timeout(
            remaining,
            PinnedRequest::prepare(
                builder,
                &validated_url,
                &resolved_ips,
                current_headers.clone(),
                &config.proxy,
                config.trusted_cas.certificates(),
                remaining,
            ),
        )
        .await
        .map_err(|_| attempt_timeout_failure())??;

        let remaining = remaining_attempt_budget(attempt_deadline)?;
        let send_start = Instant::now();
        let mut req = pinned
            .client
            .request(current_method.clone(), pinned.url.clone())
            .headers(pinned.headers.clone());
        if let Some(ref b) = current_body {
            // Node's ApiMonitor/axios sends bodies on GET too; only HEAD omits a body.
            if current_method != Method::HEAD {
                req = req.body(b.clone());
            }
        }

        let resp = tokio::time::timeout(remaining, req.send())
            .await
            .map_err(|_| attempt_timeout_failure())?
            .map_err(|e| pinned.failure_of(e, remaining, tls_failure.lock().take()))?;
        let ttfb_ms = send_start.elapsed().as_secs_f64() * 1000.0;
        let status = resp.status();
        let resp_headers = resp.headers().clone();

        if let Some(cert_hop) = recorded_cert.lock().take() {
            answered_hop_certs.push(cert_hop);
        }

        // HEAD-to-GET automatic fallback on any 4xx/5xx (matching WebsiteMonitor.ts & ApiMonitor.ts).
        if config.fallback_head_to_get
            && current_method == Method::HEAD
            && (400..600).contains(&status.as_u16())
        {
            overall_start = Instant::now();
            current_url = initial_url_str.clone();
            current_method = Method::GET;
            current_headers = initial_headers.clone();
            current_body = initial_body.clone();
            redirects_followed = 0;
            include_client_identity = true;
            first_dns_ms = None;
            answered_hop_certs.clear();
            continue;
        }

        // Redirect handling with per-hop SSRF re-validation and origin isolation
        // (matching HttpMonitorRequest.getRedirectRequest).
        if config.follow_redirects
            && matches!(
                status,
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            )
        {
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

                // Node `HttpMonitorRequest.getRedirectRequest`:
                // - 303 rewrites any method except GET/HEAD to GET (dropping body).
                // - 301/302 rewrites ONLY POST to GET (PUT/PATCH/DELETE keep method and body).
                let mut rewrote_to_get = false;
                if (status == StatusCode::SEE_OTHER
                    && current_method != Method::GET
                    && current_method != Method::HEAD)
                    || ((status == StatusCode::MOVED_PERMANENTLY || status == StatusCode::FOUND)
                        && current_method == Method::POST)
                {
                    current_method = Method::GET;
                    current_body = None;
                    rewrote_to_get = true;
                }

                let crosses_origin = validated_url.origin() != next_url.origin();
                if crosses_origin {
                    if current_body.is_some()
                        || !matches!(current_method, Method::GET | Method::HEAD)
                    {
                        let msg = "Monitor target returned an unsafe cross-origin redirect for a request with a method or body that cannot be forwarded.".to_string();
                        return Err(AttemptFailure {
                            phase: RequestFailedPhase::ServerResponse,
                            error_code: Some("UNSAFE_CROSS_ORIGIN_REDIRECT".to_string()),
                            failure_cause: msg.clone(),
                            error_description: format!("Request failed: {msg}"),
                            raw_error_message: Some(msg),
                            is_timeout: false,
                            refusal: Some(Refusal::InvalidTarget),
                        });
                    }
                    // Strip custom headers (Authorization, Cookie, etc.) on cross-origin redirect.
                    current_headers.clear();
                    apply_default_headers(&mut current_headers, config.is_api_monitor, None);
                    // Never send client certificate after crossing origins (even if redirected back).
                    include_client_identity = false;
                }

                current_headers.remove(header::HOST);
                if rewrote_to_get {
                    current_headers.remove(header::CONTENT_LENGTH);
                    current_headers.remove(header::CONTENT_TYPE);
                }

                current_url = next_url.to_string();
                redirects_followed += 1;
                continue;
            }
        }

        let remaining = remaining_attempt_budget(attempt_deadline)?;
        let dl_start = Instant::now();
        let raw_body = tokio::time::timeout(
            remaining,
            read_bounded_bytes(resp, config.max_response_bytes),
        )
        .await
        .map_err(|_| attempt_timeout_failure())??;
        let download_ms = dl_start.elapsed().as_secs_f64() * 1000.0;
        let total_ms = overall_start.elapsed().as_secs_f64() * 1000.0;

        // Check certificate revocation on every answered HTTPS hop (excluding self-signed) after
        // response timing has been recorded, matching HttpMonitorRequest.assertCertificatesNotRevoked.
        check_hop_certificate_revocation(config, &answered_hop_certs, attempt_deadline).await?;

        let header_map = collect_response_headers(&resp_headers, totp);

        let response_body = if raw_body.is_empty() {
            None
        } else {
            let text = String::from_utf8_lossy(&raw_body);
            let parsed = serde_json::from_str::<Value>(&text)
                .unwrap_or_else(|_| Value::String(text.into_owned()));
            Some(totp.redact_value(&parsed))
        };

        // Report only genuinely measured phase timings (never fabricate TCP/TLS fractions).
        let timings = HttpPhaseTimings {
            dns_lookup_in_ms: first_dns_ms,
            tcp_connect_in_ms: None,
            tls_handshake_in_ms: None,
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

#[cfg(test)]
mod tests;
