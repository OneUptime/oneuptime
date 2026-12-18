//! Website and API HTTP monitor engines with SSRF DNS-pinning guard (`ou-http-kit`),
//! per-hop redirect validation, `{{timestamp}}`/`{{random}}` & RFC 6238 TOTP expansion,
//! HEAD-to-GET fallback, bounded response reading, and `HttpPhaseTimings`.

use crate::monitors::check_budget::cap_attempt_timeout;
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
    classify_ip, is_forbidden_hostname, AddressTier, PinnedDnsResolver, SsrfError, SsrfPolicy,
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
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::lookup_host;
use url::{form_urlencoded, Url};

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

/// Why a request got no answer.
pub(crate) struct AttemptFailure {
    phase: RequestFailedPhase,
    pub(crate) error_code: Option<String>,
    /// Why, in a few words.
    pub(crate) failure_cause: String,
    error_description: String,
    raw_error_message: Option<String>,
    is_timeout: bool,
    refusal: Option<Refusal>,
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

    // Pre-parse mTLS client identity (if configured) before opening any socket so bad PEM or
    // wrong passphrase fails immediately without retrying or silently dropping mTLS.
    let parsed_client_identity = load_client_identity(
        config.tls_client_certificate.as_deref(),
        config.tls_client_key.as_deref(),
        config.tls_client_key_passphrase.as_deref(),
    )
    .map_err(|msg| AttemptFailure {
        phase: RequestFailedPhase::TlsHandshake,
        error_code: Some("TLS_CLIENT_AUTH_INVALID".to_string()),
        failure_cause: msg.clone(),
        error_description: format!("TLS client certificate configuration is invalid. {msg}"),
        raw_error_message: Some(msg),
        is_timeout: false,
        refusal: Some(Refusal::InvalidTarget),
    })?;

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
        let (validated_url, resolved_ips, dns_ms) = resolve_and_validate_ssrf(
            &current_url,
            &config.ssrf_policy,
            config.private_network_hint.as_deref(),
            MONITOR_TARGET_LABEL,
        )
        .await?;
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
            parsed_client_identity.as_ref()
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
        let builder = Client::builder()
            .use_preconfigured_tls(tls_cfg)
            .timeout(timeout);
        let pinned = PinnedRequest::prepare(
            builder,
            &validated_url,
            &resolved_ips,
            current_headers.clone(),
            &config.proxy,
            config.trusted_cas.certificates(),
            timeout,
        )
        .await?;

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

        let resp = req
            .send()
            .await
            .map_err(|e| pinned.failure_of(e, timeout, tls_failure.lock().take()))?;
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

        let dl_start = Instant::now();
        let raw_body = read_bounded_bytes(resp, config.max_response_bytes).await?;
        let download_ms = dl_start.elapsed().as_secs_f64() * 1000.0;
        let total_ms = overall_start.elapsed().as_secs_f64() * 1000.0;

        // Check certificate revocation on every answered HTTPS hop (excluding self-signed) after
        // response timing has been recorded, matching HttpMonitorRequest.assertCertificatesNotRevoked.
        if config.check_certificate_revocation && !answered_hop_certs.is_empty() {
            let remaining = attempt_deadline.saturating_duration_since(Instant::now());
            let rev_budget = remaining.min(DEFAULT_REVOCATION_CHECK_TIMEOUT);
            let rev_deadline = Instant::now() + rev_budget;
            let egress = RevocationEgress {
                ssrf_policy: config.ssrf_policy.clone(),
                private_network_hint: config.private_network_hint.clone().unwrap_or_default(),
                proxy: config.proxy.clone(),
                trusted_cas: config.trusted_cas.clone(),
            };
            for hop in &answered_hop_certs {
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
        }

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
    allow_self_signed: bool,
    recorded_cert: Option<Arc<Mutex<Option<RecordedHopCert>>>>,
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
        if self.allow_self_signed {
            return Ok(ServerCertVerified::assertion());
        }
        match self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Ok(verified) => {
                if let Some(slot) = &self.recorded_cert {
                    *slot.lock() = Some(RecordedHopCert {
                        leaf_der: end_entity.as_ref().to_vec(),
                        intermediates_der: intermediates
                            .iter()
                            .map(|c| c.as_ref().to_vec())
                            .collect(),
                        stapled_ocsp: ocsp_response.to_vec(),
                    });
                }
                Ok(verified)
            }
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

struct ParsedClientIdentity {
    cert_chain: Vec<CertificateDer<'static>>,
    private_key: PrivateKeyDer<'static>,
}

fn build_classifying_tls_config(
    trusted_cas: &TrustedCas,
    failure: Arc<Mutex<Option<TlsVerifyFailure>>>,
    allow_self_signed: bool,
    client_identity: Option<&ParsedClientIdentity>,
    recorded_cert: Option<Arc<Mutex<Option<RecordedHopCert>>>>,
) -> Result<ClientConfig, Box<dyn StdError + Send + Sync>> {
    let mut roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for cert in trusted_cas.certificates() {
        let _ = roots.add(cert.clone());
    }
    let provider = Arc::new(aws_lc_rs::default_provider());
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
        .build()?;
    let verifier = Arc::new(ClassifyingTlsVerifier {
        inner,
        failure,
        allow_self_signed,
        recorded_cert,
    });
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    let mut config = match client_identity {
        Some(identity) => builder.with_client_auth_cert(
            identity.cert_chain.clone(),
            identity.private_key.clone_key(),
        )?,
        None => builder.with_no_client_auth(),
    };
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}

fn load_client_identity(
    cert_pem: Option<&str>,
    key_pem: Option<&str>,
    passphrase: Option<&str>,
) -> Result<Option<ParsedClientIdentity>, String> {
    let cert_trimmed = cert_pem.map(str::trim).filter(|s| !s.is_empty());
    let key_trimmed = key_pem.map(str::trim).filter(|s| !s.is_empty());
    let (Some(cert_str), Some(key_str)) = (cert_trimmed, key_trimmed) else {
        return Ok(None);
    };
    let mut cert_chain = Vec::new();
    for item in CertificateDer::pem_slice_iter(cert_str.as_bytes()) {
        let cert = item.map_err(|err| format!("Invalid TLS client certificate PEM: {err}"))?;
        cert_chain.push(cert);
    }
    if cert_chain.is_empty() {
        return Err("No valid certificates found in TLS client certificate PEM.".to_string());
    }
    let private_key = parse_client_private_key_pem(key_str, passphrase)?;
    Ok(Some(ParsedClientIdentity {
        cert_chain,
        private_key,
    }))
}

fn parse_client_private_key_pem(
    key_pem: &str,
    passphrase: Option<&str>,
) -> Result<PrivateKeyDer<'static>, String> {
    if key_pem.contains("BEGIN ENCRYPTED PRIVATE KEY") {
        let pass = passphrase
            .filter(|p| !p.is_empty())
            .ok_or_else(|| "Encrypted TLS client private key requires a passphrase.".to_string())?;
        return decrypt_pkcs8_encrypted_pem(key_pem, pass);
    }
    if key_pem.contains("Proc-Type:") && key_pem.contains("ENCRYPTED") {
        let pass = passphrase
            .filter(|p| !p.is_empty())
            .ok_or_else(|| "Encrypted TLS client private key requires a passphrase.".to_string())?;
        return decrypt_traditional_encrypted_pem(key_pem, pass);
    }
    PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|err| format!("Invalid TLS client private key PEM: {err}"))
}

fn aes_cbc_decrypt(key: &[u8], iv: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    if iv.len() != 16 || ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err("Invalid AES-CBC encrypted private key payload.".to_string());
    }
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = [0u8; 16];
    prev.copy_from_slice(iv);

    let decrypt_block = |cipher_block: &[u8], buf: &mut [u8; 16]| -> Result<(), String> {
        buf.copy_from_slice(cipher_block);
        let blk = aes::Block::from_mut_slice(buf);
        match key.len() {
            16 => {
                let cipher = Aes128::new_from_slice(key)
                    .map_err(|_| "Invalid AES-128 key length.".to_string())?;
                cipher.decrypt_block(blk);
            }
            24 => {
                let cipher = Aes192::new_from_slice(key)
                    .map_err(|_| "Invalid AES-192 key length.".to_string())?;
                cipher.decrypt_block(blk);
            }
            32 => {
                let cipher = Aes256::new_from_slice(key)
                    .map_err(|_| "Invalid AES-256 key length.".to_string())?;
                cipher.decrypt_block(blk);
            }
            _ => return Err("Unsupported AES key size for encrypted TLS key.".to_string()),
        }
        Ok(())
    };

    for chunk in ciphertext.as_chunks::<16>().0 {
        let mut block = [0u8; 16];
        decrypt_block(chunk, &mut block)?;
        for (b, p) in block.iter_mut().zip(prev.iter()) {
            *b ^= *p;
        }
        out.extend_from_slice(&block);
        prev.copy_from_slice(chunk);
    }

    // Validate and remove PKCS#7 padding.
    let pad = *out
        .last()
        .ok_or_else(|| "Decrypted TLS private key is empty.".to_string())? as usize;
    if pad == 0 || pad > 16 || pad > out.len() {
        return Err(
            "Failed to decrypt TLS client private key (bad passphrase or corrupt key).".to_string(),
        );
    }
    if !out[out.len() - pad..]
        .iter()
        .all(|&b| usize::from(b) == pad)
    {
        return Err(
            "Failed to decrypt TLS client private key (bad passphrase or corrupt key).".to_string(),
        );
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

fn evp_bytes_to_key_md5(passphrase: &[u8], salt: &[u8], key_len: usize) -> Vec<u8> {
    let mut derived = Vec::with_capacity(key_len + 16);
    let mut prev: Vec<u8> = Vec::new();
    while derived.len() < key_len {
        let mut hasher = Md5::new();
        hasher.update(&prev);
        hasher.update(passphrase);
        hasher.update(salt);
        prev = hasher.finalize().to_vec();
        derived.extend_from_slice(&prev);
    }
    derived.truncate(key_len);
    derived
}

fn decrypt_traditional_encrypted_pem(
    pem: &str,
    passphrase: &str,
) -> Result<PrivateKeyDer<'static>, String> {
    let mut dek_info: Option<&str> = None;
    let mut b64 = String::new();
    let mut in_body = false;
    let is_ec = pem.contains("BEGIN EC PRIVATE KEY");

    for raw_line in pem.lines() {
        let line = raw_line.trim();
        if line.starts_with("-----BEGIN ") {
            in_body = true;
            continue;
        }
        if line.starts_with("-----END ") {
            break;
        }
        if !in_body {
            continue;
        }
        if let Some(rest) = line.strip_prefix("DEK-Info:") {
            dek_info = Some(rest.trim());
            continue;
        }
        if line.starts_with("Proc-Type:") || line.is_empty() {
            continue;
        }
        b64.push_str(line);
    }

    let info =
        dek_info.ok_or_else(|| "Encrypted PEM key is missing DEK-Info header.".to_string())?;
    let (cipher_name, iv_hex) = info
        .split_once(',')
        .ok_or_else(|| "Malformed DEK-Info header in encrypted PEM key.".to_string())?;
    let key_len = match cipher_name.trim().to_ascii_uppercase().as_str() {
        "AES-128-CBC" => 16,
        "AES-192-CBC" => 24,
        "AES-256-CBC" => 32,
        other => {
            return Err(format!(
                "Unsupported PEM private key cipher '{other}' (expected AES-128/192/256-CBC)."
            ));
        }
    };
    let iv = hex::decode(iv_hex.trim())
        .map_err(|_| "Invalid hex IV in encrypted PEM key.".to_string())?;
    if iv.len() != 16 {
        return Err("Encrypted PEM key IV must be 16 bytes for AES-CBC.".to_string());
    }
    let ciphertext = base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .map_err(|_| "Invalid base64 payload in encrypted PEM key.".to_string())?;
    let key = evp_bytes_to_key_md5(passphrase.as_bytes(), &iv[..8], key_len);
    let der = aes_cbc_decrypt(&key, &iv, &ciphertext)?;
    if is_ec {
        Ok(PrivateKeyDer::Sec1(PrivateSec1KeyDer::from(der)))
    } else {
        Ok(PrivateKeyDer::Pkcs1(PrivatePkcs1KeyDer::from(der)))
    }
}

#[derive(Clone, Copy)]
enum Pbkdf2Prf {
    Sha1,
    Sha256,
    Sha512,
}

fn pbkdf2_hmac(
    prf: Pbkdf2Prf,
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    dk_len: usize,
) -> Vec<u8> {
    let hlen = match prf {
        Pbkdf2Prf::Sha1 => 20,
        Pbkdf2Prf::Sha256 => 32,
        Pbkdf2Prf::Sha512 => 64,
    };
    let blocks = dk_len.div_ceil(hlen);
    let mut dk = Vec::with_capacity(blocks * hlen);

    for block_idx in 1..=blocks {
        let mut init = Vec::with_capacity(salt.len() + 4);
        init.extend_from_slice(salt);
        init.extend_from_slice(&(block_idx as u32).to_be_bytes());
        let mut u = hmac_digest(prf, password, &init);
        let mut t = u.clone();
        for _ in 1..iterations {
            u = hmac_digest(prf, password, &u);
            for (tb, ub) in t.iter_mut().zip(u.iter()) {
                *tb ^= *ub;
            }
        }
        dk.extend_from_slice(&t);
    }
    dk.truncate(dk_len);
    dk
}

fn hmac_digest(prf: Pbkdf2Prf, key: &[u8], data: &[u8]) -> Vec<u8> {
    match prf {
        Pbkdf2Prf::Sha1 => {
            if let Ok(mut mac) = <Hmac<Sha1> as HmacMac>::new_from_slice(key) {
                mac.update(data);
                mac.finalize().into_bytes().to_vec()
            } else {
                Vec::new()
            }
        }
        Pbkdf2Prf::Sha256 => {
            if let Ok(mut mac) = <Hmac<Sha256> as HmacMac>::new_from_slice(key) {
                mac.update(data);
                mac.finalize().into_bytes().to_vec()
            } else {
                Vec::new()
            }
        }
        Pbkdf2Prf::Sha512 => {
            if let Ok(mut mac) = <Hmac<Sha512> as HmacMac>::new_from_slice(key) {
                mac.update(data);
                mac.finalize().into_bytes().to_vec()
            } else {
                Vec::new()
            }
        }
    }
}

fn read_der_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), String> {
    let (&tag, rest) = input
        .split_first()
        .ok_or_else(|| "Unexpected end of DER structure.".to_string())?;
    let (&first_len, rest) = rest
        .split_first()
        .ok_or_else(|| "Unexpected end of DER length.".to_string())?;
    let (len, rest) = if first_len < 0x80 {
        (usize::from(first_len), rest)
    } else {
        let num_bytes = usize::from(first_len & 0x7f);
        if num_bytes == 0 || num_bytes > 4 || rest.len() < num_bytes {
            return Err("Invalid DER length encoding.".to_string());
        }
        let mut len = 0usize;
        for &b in &rest[..num_bytes] {
            len = (len << 8) | usize::from(b);
        }
        (len, &rest[num_bytes..])
    };
    if rest.len() < len {
        return Err("DER value truncated.".to_string());
    }
    Ok((tag, &rest[..len], &rest[len..]))
}

fn der_uint(bytes: &[u8]) -> Result<u32, String> {
    let trimmed = if bytes.first() == Some(&0) && bytes.len() > 1 {
        &bytes[1..]
    } else {
        bytes
    };
    if trimmed.is_empty() || trimmed.len() > 4 {
        return Err("DER integer out of u32 range.".to_string());
    }
    let mut val = 0u32;
    for &b in trimmed {
        val = (val << 8) | u32::from(b);
    }
    Ok(val)
}

fn decrypt_pkcs8_encrypted_pem(
    pem: &str,
    passphrase: &str,
) -> Result<PrivateKeyDer<'static>, String> {
    let mut b64 = String::new();
    let mut in_body = false;
    for raw_line in pem.lines() {
        let line = raw_line.trim();
        if line == "-----BEGIN ENCRYPTED PRIVATE KEY-----" {
            in_body = true;
            continue;
        }
        if line == "-----END ENCRYPTED PRIVATE KEY-----" {
            break;
        }
        if in_body && !line.is_empty() {
            b64.push_str(line);
        }
    }
    let der = base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .map_err(|_| "Invalid base64 in ENCRYPTED PRIVATE KEY PEM.".to_string())?;

    // EncryptedPrivateKeyInfo ::= SEQUENCE { encryptionAlgorithm AlgorithmIdentifier, encryptedData OCTET STRING }
    let (tag, top_body, _) = read_der_tlv(&der)?;
    if tag != 0x30 {
        return Err("Invalid PKCS#8 EncryptedPrivateKeyInfo structure.".to_string());
    }
    let (alg_tag, alg_body, rest) = read_der_tlv(top_body)?;
    if alg_tag != 0x30 {
        return Err("Invalid PKCS#8 encryptionAlgorithm.".to_string());
    }
    let (data_tag, ciphertext, _) = read_der_tlv(rest)?;
    if data_tag != 0x04 {
        return Err("Invalid PKCS#8 encryptedData.".to_string());
    }

    // PBES2 OID: 1.2.840.113549.1.5.13
    const OID_PBES2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05, 0x0d];
    const OID_PBKDF2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05, 0x0c];
    const OID_HMAC_SHA1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x07];
    const OID_HMAC_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x09];
    const OID_HMAC_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x0b];
    const OID_AES128_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x02];
    const OID_AES192_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x16];
    const OID_AES256_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2a];

    let (oid_tag, alg_oid, pbes2_rest) = read_der_tlv(alg_body)?;
    if oid_tag != 0x06 || alg_oid != OID_PBES2 {
        return Err(
            "Unsupported PKCS#8 encryption algorithm (only PBES2 with PBKDF2 and AES-CBC is supported)."
                .to_string(),
        );
    }
    let (p_tag, pbes2_params, _) = read_der_tlv(pbes2_rest)?;
    if p_tag != 0x30 {
        return Err("Invalid PBES2 parameters.".to_string());
    }
    let (kdf_tag, kdf_body, enc_rest) = read_der_tlv(pbes2_params)?;
    if kdf_tag != 0x30 {
        return Err("Invalid PBES2 keyDerivationFunc.".to_string());
    }
    let (enc_tag, enc_body, _) = read_der_tlv(enc_rest)?;
    if enc_tag != 0x30 {
        return Err("Invalid PBES2 encryptionScheme.".to_string());
    }

    // Parse PBKDF2 params.
    let (kdf_oid_tag, kdf_oid, kdf_params_rest) = read_der_tlv(kdf_body)?;
    if kdf_oid_tag != 0x06 || kdf_oid != OID_PBKDF2 {
        return Err("Unsupported PBES2 KDF (only PBKDF2 is supported).".to_string());
    }
    let (kp_tag, kp_body, _) = read_der_tlv(kdf_params_rest)?;
    if kp_tag != 0x30 {
        return Err("Invalid PBKDF2 parameters.".to_string());
    }
    let (salt_tag, salt, kp_rest) = read_der_tlv(kp_body)?;
    if salt_tag != 0x04 {
        return Err("Unsupported PBKDF2 salt encoding.".to_string());
    }
    let (iter_tag, iter_bytes, mut kp_opt) = read_der_tlv(kp_rest)?;
    if iter_tag != 0x02 {
        return Err("Invalid PBKDF2 iterationCount.".to_string());
    }
    let iterations = der_uint(iter_bytes)?;
    if iterations == 0 || iterations > 10_000_000 {
        return Err("PBKDF2 iteration count out of safe bounds.".to_string());
    }

    let mut prf = Pbkdf2Prf::Sha1;
    let mut explicit_key_len: Option<usize> = None;
    while !kp_opt.is_empty() {
        let (opt_tag, opt_val, next) = read_der_tlv(kp_opt)?;
        kp_opt = next;
        if opt_tag == 0x02 {
            explicit_key_len = Some(der_uint(opt_val)? as usize);
        } else if opt_tag == 0x30 {
            let (prf_oid_tag, prf_oid, _) = read_der_tlv(opt_val)?;
            if prf_oid_tag == 0x06 {
                prf = if prf_oid == OID_HMAC_SHA1 {
                    Pbkdf2Prf::Sha1
                } else if prf_oid == OID_HMAC_SHA256 {
                    Pbkdf2Prf::Sha256
                } else if prf_oid == OID_HMAC_SHA512 {
                    Pbkdf2Prf::Sha512
                } else {
                    return Err("Unsupported PBKDF2 PRF algorithm.".to_string());
                };
            }
        }
    }

    // Parse AES-CBC encryptionScheme.
    let (enc_oid_tag, enc_oid, iv_rest) = read_der_tlv(enc_body)?;
    if enc_oid_tag != 0x06 {
        return Err("Invalid PBES2 encryptionScheme OID.".to_string());
    }
    let cipher_key_len = if enc_oid == OID_AES128_CBC {
        16
    } else if enc_oid == OID_AES192_CBC {
        24
    } else if enc_oid == OID_AES256_CBC {
        32
    } else {
        return Err(
            "Unsupported PBES2 cipher (only AES-128/192/256-CBC is supported).".to_string(),
        );
    };
    let key_len = explicit_key_len.unwrap_or(cipher_key_len);
    if key_len != cipher_key_len {
        return Err("PBKDF2 key length does not match cipher key length.".to_string());
    }
    let (iv_tag, iv, _) = read_der_tlv(iv_rest)?;
    if iv_tag != 0x04 || iv.len() != 16 {
        return Err("Invalid AES-CBC IV in PKCS#8 encrypted key.".to_string());
    }

    let key = pbkdf2_hmac(prf, passphrase.as_bytes(), salt, iterations, key_len);
    let pkcs8_der = aes_cbc_decrypt(&key, iv, ciphertext)?;
    Ok(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8_der)))
}

// ---------------------------------------------------------------------------
// JSON5 parser for API monitor JSON bodies (`MonitorRequestBody.read`)
// ---------------------------------------------------------------------------

const MAX_JSON5_DEPTH: usize = 128;

struct Json5Parser<'a> {
    src: &'a str,
    pos: usize,
    depth: usize,
}

pub(crate) fn parse_json5_to_value(input: &str) -> Result<Value, String> {
    let mut parser = Json5Parser {
        src: input,
        pos: 0,
        depth: 0,
    };
    parser.skip_ws_and_comments()?;
    let val = parser.parse_value()?;
    parser.skip_ws_and_comments()?;
    if parser.pos != parser.src.len() {
        return Err("Unexpected trailing characters in JSON5 input".to_string());
    }
    Ok(val)
}

impl<'a> Json5Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), String> {
        loop {
            while let Some(ch) = self.peek() {
                if ch.is_whitespace() || ch == '\u{FEFF}' || ch == '\u{2028}' || ch == '\u{2029}' {
                    self.bump();
                } else {
                    break;
                }
            }
            if self.rest().starts_with("//") {
                self.pos += 2;
                while let Some(ch) = self.bump() {
                    if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                        break;
                    }
                }
                continue;
            }
            if self.rest().starts_with("/*") {
                self.pos += 2;
                let Some(end_rel) = self.rest().find("*/") else {
                    return Err("Unterminated block comment in JSON5".to_string());
                };
                self.pos += end_rel + 2;
                continue;
            }
            break;
        }
        Ok(())
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.depth += 1;
        if self.depth > MAX_JSON5_DEPTH {
            return Err("JSON5 nesting depth exceeded".to_string());
        }
        let res = match self.peek() {
            Some('{') => self.parse_object(),
            Some('[') => self.parse_array(),
            Some('"' | '\'') => self.parse_string().map(Value::String),
            Some('t') if self.rest().starts_with("true") => {
                self.pos += 4;
                Ok(Value::Bool(true))
            }
            Some('f') if self.rest().starts_with("false") => {
                self.pos += 5;
                Ok(Value::Bool(false))
            }
            Some('n') if self.rest().starts_with("null") => {
                self.pos += 4;
                Ok(Value::Null)
            }
            Some('+' | '-' | '.' | '0'..='9') => self.parse_number(),
            _ => Err("Unexpected token in JSON5".to_string()),
        };
        self.depth -= 1;
        res
    }

    fn parse_object(&mut self) -> Result<Value, String> {
        self.bump(); // '{'
        self.skip_ws_and_comments()?;
        let mut map = Map::new();
        if self.peek() == Some('}') {
            self.bump();
            return Ok(Value::Object(map));
        }
        loop {
            self.skip_ws_and_comments()?;
            if self.peek() == Some('}') {
                self.bump();
                break;
            }
            let key = match self.peek() {
                Some('"' | '\'') => self.parse_string()?,
                _ => self.parse_identifier()?,
            };
            self.skip_ws_and_comments()?;
            if self.bump() != Some(':') {
                return Err("Expected ':' after object key in JSON5".to_string());
            }
            self.skip_ws_and_comments()?;
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(',') => {
                    self.bump();
                    self.skip_ws_and_comments()?;
                    if self.peek() == Some('}') {
                        self.bump();
                        break;
                    }
                }
                Some('}') => {
                    self.bump();
                    break;
                }
                _ => return Err("Expected ',' or '}' in JSON5 object".to_string()),
            }
        }
        Ok(Value::Object(map))
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.bump(); // '['
        self.skip_ws_and_comments()?;
        let mut items = Vec::new();
        if self.peek() == Some(']') {
            self.bump();
            return Ok(Value::Array(items));
        }
        loop {
            self.skip_ws_and_comments()?;
            if self.peek() == Some(']') {
                self.bump();
                break;
            }
            items.push(self.parse_value()?);
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(',') => {
                    self.bump();
                    self.skip_ws_and_comments()?;
                    if self.peek() == Some(']') {
                        self.bump();
                        break;
                    }
                }
                Some(']') => {
                    self.bump();
                    break;
                }
                _ => return Err("Expected ',' or ']' in JSON5 array".to_string()),
            }
        }
        Ok(Value::Array(items))
    }

    fn parse_identifier(&mut self) -> Result<String, String> {
        let mut ident = String::new();
        let Some(first) = self.peek() else {
            return Err("Expected identifier key in JSON5 object".to_string());
        };
        if !(first.is_alphabetic() || first == '_' || first == '$') {
            return Err("Invalid unquoted key in JSON5 object".to_string());
        }
        while let Some(ch) = self.peek() {
            if ch.is_alphanumeric() || ch == '_' || ch == '$' {
                ident.push(ch);
                self.bump();
            } else {
                break;
            }
        }
        Ok(ident)
    }

    fn parse_hex_digits(&mut self, count: usize) -> Result<u32, String> {
        let mut val = 0u32;
        for _ in 0..count {
            let ch = self
                .bump()
                .ok_or_else(|| "Truncated hex escape in JSON5 string".to_string())?;
            let digit = ch
                .to_digit(16)
                .ok_or_else(|| "Invalid hex digit in JSON5 escape".to_string())?;
            val = (val << 4) | digit;
        }
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        let quote = self
            .bump()
            .ok_or_else(|| "Expected string opening quote".to_string())?;
        let mut out = String::new();
        while let Some(ch) = self.bump() {
            if ch == quote {
                return Ok(out);
            }
            if ch == '\\' {
                let esc = self
                    .bump()
                    .ok_or_else(|| "Unterminated escape in JSON5 string".to_string())?;
                match esc {
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    '\'' => out.push('\''),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'v' => out.push('\u{000B}'),
                    '0' => out.push('\0'),
                    '\n' | '\u{2028}' | '\u{2029}' => {
                        // JSON5 line continuation
                    }
                    '\r' => {
                        if self.peek() == Some('\n') {
                            self.bump();
                        }
                    }
                    'x' => {
                        let code = self.parse_hex_digits(2)?;
                        if let Some(c) = char::from_u32(code) {
                            out.push(c);
                        }
                    }
                    'u' => {
                        let code = self.parse_hex_digits(4)?;
                        if (0xD800..=0xDBFF).contains(&code) && self.rest().starts_with("\\u") {
                            self.pos += 2;
                            let low = self.parse_hex_digits(4)?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                let combined = 0x10000 + (((code - 0xD800) << 10) | (low - 0xDC00));
                                let c = char::from_u32(combined)
                                    .ok_or_else(|| "Invalid surrogate pair in JSON5".to_string())?;
                                out.push(c);
                            } else {
                                return Err("Invalid low surrogate in JSON5".to_string());
                            }
                        } else {
                            let c = char::from_u32(code)
                                .ok_or_else(|| "Invalid unicode escape in JSON5".to_string())?;
                            out.push(c);
                        }
                    }
                    other => out.push(other),
                }
            } else if ch == '\n' || ch == '\r' {
                return Err("Unescaped newline in JSON5 string".to_string());
            } else {
                out.push(ch);
            }
        }
        Err("Unterminated string in JSON5".to_string())
    }

    fn parse_number(&mut self) -> Result<Value, String> {
        let sign = match self.peek() {
            Some('+') => {
                self.bump();
                1i8
            }
            Some('-') => {
                self.bump();
                -1i8
            }
            _ => 1i8,
        };
        if self.rest().starts_with("0x") || self.rest().starts_with("0X") {
            self.pos += 2;
            let start = self.pos;
            while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                self.bump();
            }
            if self.pos == start {
                return Err("Invalid hex literal in JSON5".to_string());
            }
            let hex_digits = &self.src[start..self.pos];
            let unsigned = u64::from_str_radix(hex_digits, 16)
                .map_err(|_| "Hex literal overflow in JSON5".to_string())?;
            if sign < 0 {
                let signed = -(unsigned as i128);
                if let Ok(v) = i64::try_from(signed) {
                    return Ok(Value::Number(Number::from(v)));
                }
                let f = signed as f64;
                return Number::from_f64(f)
                    .map(Value::Number)
                    .ok_or_else(|| "Non-finite hex number in JSON5".to_string());
            }
            return Ok(Value::Number(Number::from(unsigned)));
        }

        let start = self.pos;
        let mut saw_digit = false;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            saw_digit = true;
            self.bump();
        }
        let mut is_float = false;
        if self.peek() == Some('.') {
            is_float = true;
            self.bump();
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                saw_digit = true;
                self.bump();
            }
        }
        if !saw_digit {
            return Err("Invalid number in JSON5".to_string());
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            is_float = true;
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            let exp_start = self.pos;
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.bump();
            }
            if self.pos == exp_start {
                return Err("Missing exponent digits in JSON5 number".to_string());
            }
        }
        let raw = &self.src[start..self.pos];
        let mut normalized = String::with_capacity(raw.len() + 3);
        if sign < 0 {
            normalized.push('-');
        }
        if raw.starts_with('.') {
            normalized.push('0');
        }
        normalized.push_str(raw);
        if raw.ends_with('.') {
            normalized.push('0');
        }
        if !is_float {
            if let Ok(i) = normalized.parse::<i64>() {
                return Ok(Value::Number(Number::from(i)));
            }
            if sign > 0 {
                if let Ok(u) = normalized.parse::<u64>() {
                    return Ok(Value::Number(Number::from(u)));
                }
            }
        }
        let f: f64 = normalized
            .parse()
            .map_err(|_| "Invalid float in JSON5".to_string())?;
        Number::from_f64(f)
            .map(Value::Number)
            .ok_or_else(|| "Non-finite number in JSON5".to_string())
    }
}

/// Classifies a literal IPv4 address using Node `DataSourceEgressGuard.checkIpv4`'s exact
/// reason strings and whether the block is private-network-only (so the private-network hint
/// applies).
fn ipv4_refusal_verdict(ip: Ipv4Addr, allow_private: bool) -> Option<(&'static str, bool)> {
    let o = ip.octets();
    if o == [255, 255, 255, 255] {
        return Some(("broadcast address", false));
    }
    if o[0] == 127 {
        return Some(("loopback address", false));
    }
    if o[0] == 169 && o[1] == 254 {
        return Some(("link-local address (cloud metadata range)", false));
    }
    if o == [100, 100, 100, 200] || o == [192, 0, 0, 192] {
        return Some(("cloud metadata address", false));
    }
    if o == [168, 63, 129, 16] {
        return Some(("cloud platform metadata address", false));
    }
    if o[0] == 0 {
        return Some(("unspecified address", false));
    }
    if (224..=239).contains(&o[0]) {
        return Some(("multicast address", false));
    }
    if o[0] >= 240 {
        return Some(("reserved address", false));
    }
    if !allow_private {
        if o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168)
        {
            return Some(("private network address", true));
        }
        if o[0] == 100 && (64..=127).contains(&o[1]) {
            return Some(("carrier-grade NAT address", true));
        }
        if o[0] == 192 && o[1] == 0 && o[2] == 0 {
            return Some(("IETF protocol assignment address", true));
        }
        if o[0] == 198 && (18..=19).contains(&o[1]) {
            return Some(("benchmarking address", true));
        }
        if (o[0] == 192 && o[1] == 0 && o[2] == 2)
            || (o[0] == 198 && o[1] == 51 && o[2] == 100)
            || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        {
            return Some(("documentation address", true));
        }
    }
    None
}

/// Classifies a literal IPv6 address using Node `DataSourceEgressGuard.checkIpv6`'s exact
/// reason strings and whether the block is private-network-only.
fn ipv6_refusal_verdict(ip: Ipv6Addr, allow_private: bool) -> Option<(&'static str, bool)> {
    let s = ip.segments();
    // IPv4-mapped (::ffff:a.b.c.d) or NAT64 (64:ff9b::/96)
    if (s[0..5] == [0, 0, 0, 0, 0] && s[5] == 0xffff)
        || (s[0] == 0x0064 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0])
    {
        let embedded = Ipv4Addr::new(
            (s[6] >> 8) as u8,
            (s[6] & 0xff) as u8,
            (s[7] >> 8) as u8,
            (s[7] & 0xff) as u8,
        );
        return ipv4_refusal_verdict(embedded, allow_private);
    }
    if ip.is_unspecified() {
        return Some(("unspecified address", false));
    }
    if ip.is_loopback() {
        return Some(("loopback address", false));
    }
    if (s[0] == 0xfd00 && s[1] == 0x0ec2) || s == [0xfd20, 0x00ce, 0, 0, 0, 0, 0, 0x0254] {
        return Some(("cloud metadata address", false));
    }
    // RFC 8215 64:ff9b:1::/48 and RFC 2765 ::ffff:0:0:0/96
    if (s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0x0001)
        || (s[0..4] == [0, 0, 0, 0] && s[4] == 0xffff && s[5] == 0)
    {
        return Some(("IPv4 translation address", false));
    }
    // Deprecated IPv4-compatible ::/96
    if s[0..6] == [0, 0, 0, 0, 0, 0] {
        let embedded = Ipv4Addr::new(
            (s[6] >> 8) as u8,
            (s[6] & 0xff) as u8,
            (s[7] >> 8) as u8,
            (s[7] & 0xff) as u8,
        );
        return ipv4_refusal_verdict(embedded, allow_private);
    }
    // 6to4 (2002::/16)
    if s[0] == 0x2002 {
        let embedded = Ipv4Addr::new(
            (s[1] >> 8) as u8,
            (s[1] & 0xff) as u8,
            (s[2] >> 8) as u8,
            (s[2] & 0xff) as u8,
        );
        return ipv4_refusal_verdict(embedded, allow_private);
    }
    // Teredo (2001:0000::/32)
    if s[0] == 0x2001 && s[1] == 0 {
        let srv = Ipv4Addr::new(
            (s[2] >> 8) as u8,
            (s[2] & 0xff) as u8,
            (s[3] >> 8) as u8,
            (s[3] & 0xff) as u8,
        );
        let cli = Ipv4Addr::new(
            ((s[6] ^ 0xffff) >> 8) as u8,
            ((s[6] ^ 0xffff) & 0xff) as u8,
            ((s[7] ^ 0xffff) >> 8) as u8,
            ((s[7] ^ 0xffff) & 0xff) as u8,
        );
        let left = ipv4_refusal_verdict(srv, allow_private);
        let right = ipv4_refusal_verdict(cli, allow_private);
        return match (left, right) {
            (Some((r, false)), _) => Some((r, false)),
            (_, Some((r, false))) => Some((r, false)),
            (Some(v), _) => Some(v),
            (_, Some(v)) => Some(v),
            (None, None) => None,
        };
    }
    if (s[0] & 0xffc0) == 0xfe80 {
        return Some(("link-local address", false));
    }
    if (s[0] & 0xff00) == 0xff00 {
        return Some(("multicast address", false));
    }
    if !allow_private {
        if (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfec0 {
            return Some(("private network address", true));
        }
        if s[0] == 0x2001 && s[1] == 0x0db8 {
            return Some(("documentation address", true));
        }
    }
    None
}

/// Formats Node's exact `DataSourceEgressGuard` refusal wording for a blocked literal IP address.
///
/// Echoing a literal IP leaks no DNS information (it only names what the monitor itself
/// configured), matching `EgressGuard.ts` (`Monitor target host <ip> is not allowed: <reason>.`).
pub(crate) fn format_literal_ip_refusal(
    target_label: &str,
    ip: IpAddr,
    allow_private: bool,
    private_network_hint: Option<&str>,
) -> Option<String> {
    let (reason, is_private) = match ip {
        IpAddr::V4(v4) => ipv4_refusal_verdict(v4, allow_private)?,
        IpAddr::V6(v6) => ipv6_refusal_verdict(v6, allow_private)?,
    };
    let hint = if is_private {
        private_network_hint.filter(|h| !h.is_empty()).unwrap_or("")
    } else {
        ""
    };
    Some(format!(
        "{target_label} host {ip} is not allowed: {reason}.{hint}"
    ))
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

/// What a refusal of a monitor's own URL calls it (`MONITOR_TARGET_LABEL`).
const MONITOR_TARGET_LABEL: &str = "Monitor target";

/// Resolves `raw_url`'s host and holds its addresses to `policy`, which a refusal names
/// `target_label`. Answers the URL, the addresses approved, and how long the lookup took.
pub(crate) async fn resolve_and_validate_ssrf(
    raw_url: &str,
    policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
    target_label: &str,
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
                SsrfError::Blocked(msg) => {
                    // For a literal IP address, preserve the guard's exact refusal wording
                    // (`Monitor target host <ip> is not allowed: <reason>.`) even under
                    // `opaque_errors: true`, matching Node `DataSourceEgressGuard.assertHostnameAllowed`
                    // and `ProbeExecution.spec.ts:397`.
                    if let Ok(ip) = bare_host.parse::<IpAddr>() {
                        if let Some(exact) = format_literal_ip_refusal(
                            target_label,
                            ip,
                            policy.allow_private_networks,
                            private_network_hint,
                        ) {
                            (exact, Refusal::Unreachable)
                        } else {
                            (msg, Refusal::Unreachable)
                        }
                    } else {
                        (msg, Refusal::Unreachable)
                    }
                }
                SsrfError::ResolutionFailed(msg) => (msg, Refusal::Unreachable),
                SsrfError::DisallowedProtocol(msg) | SsrfError::InvalidUrl(msg) => {
                    (msg, Refusal::InvalidTarget)
                }
            };
            // Append private-network hint for hostname-based blocks (literal IPs already have it).
            if refusal == Refusal::Unreachable
                && bare_host.parse::<IpAddr>().is_err()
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

/// Reads an answer's body, up to `max_bytes`.
pub(crate) async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Bytes, AttemptFailure> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            let msg = format!("response exceeded {max_bytes} bytes limit");
            return Err(AttemptFailure {
                phase: RequestFailedPhase::ServerResponse,
                error_code: Some(RESPONSE_TOO_LARGE.to_string()),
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
                error_code: Some(RESPONSE_TOO_LARGE.to_string()),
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

    /// The request headers a test server was sent, by name.
    fn headers_sent(headers: &AxumHeaders) -> BTreeMap<String, String> {
        headers
            .iter()
            .map(|(name, value)| {
                (
                    name.to_string(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect()
    }

    /// A redirect within the monitored origin takes the monitor's headers along; one to another
    /// origin takes none of them, and a request with a body is not sent on to it at all
    /// (`HttpMonitorRequest.getRedirectRequest`).
    #[tokio::test]
    async fn a_redirect_to_another_origin_is_sent_none_of_the_monitors_headers_or_body(
    ) -> Result<(), crate::test_support::BoxError> {
        let asked_elsewhere = Arc::new(AtomicUsize::new(0));
        let counted = asked_elsewhere.clone();
        let elsewhere = Router::new().route(
            "/echo-headers",
            get(move |headers: AxumHeaders| {
                counted.fetch_add(1, Ordering::SeqCst);
                async move { Json(headers_sent(&headers)) }
            }),
        );
        let elsewhere = format!("http://{}/echo-headers", serve(elsewhere).await?);
        let away = elsewhere.clone();
        let monitored = Router::new()
            .route(
                "/echo-headers",
                get(|headers: AxumHeaders| async move { Json(headers_sent(&headers)) }),
            )
            .route(
                "/here",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/echo-headers")]) }),
            )
            .route(
                "/away",
                get(move || {
                    let away = away.clone();
                    async move { (StatusCode::FOUND, [(header::LOCATION, away)]) }
                }),
            )
            .route(
                "/away-with-the-body",
                post(move || {
                    let away = elsewhere.clone();
                    async move { (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, away)]) }
                }),
            );
        let monitored = format!("http://{}", serve(monitored).await?);
        let given = [
            ("authorization", "Bearer monitor-secret"),
            ("cookie", "session=monitor"),
            ("x-api-key", "monitor-key"),
        ];

        let here = execute_http_monitor(&api(
            format!("{monitored}/here"),
            Method::GET,
            &given,
            ApiRequestBody::None,
        ))
        .await;
        assert!(here.is_online, "{}", here.failure_cause);
        let sent = here.response_body.ok_or("missing body")?;
        for (name, value) in given {
            assert_eq!(sent[name], json!(value), "{name}: {sent}");
        }

        let away = execute_http_monitor(&api(
            format!("{monitored}/away"),
            Method::GET,
            &given,
            ApiRequestBody::None,
        ))
        .await;
        assert!(away.is_online, "{}", away.failure_cause);
        let sent = away.response_body.ok_or("missing body")?;
        for (name, _) in given {
            assert!(sent.get(name).is_none(), "{name}: {sent}");
        }
        assert_eq!(asked_elsewhere.load(Ordering::SeqCst), 1);

        let refused = execute_http_monitor(&api(
            format!("{monitored}/away-with-the-body"),
            Method::POST,
            &given,
            ApiRequestBody::Json(json!({ "token": "monitor-secret" })),
        ))
        .await;
        assert!(!refused.is_online);
        assert_eq!(
            refused
                .request_failed_details
                .and_then(|details| details.error_code)
                .as_deref(),
            Some("UNSAFE_CROSS_ORIGIN_REDIRECT")
        );
        assert_eq!(
            asked_elsewhere.load(Ordering::SeqCst),
            1,
            "the other origin is never sent the request with its body"
        );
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
    async fn get_requests_carry_the_configured_body_matching_node(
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
        assert_eq!(res.response_body, Some(json!("7 body bytes")));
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
    async fn private_network_and_always_blocked_literal_ips_use_exact_egress_guard_wording(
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

            // Private RFC 1918 literal IP reports Node EgressGuard reason + probe-mode hint.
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
                format!(
                    "Monitor target host 10.12.34.56 is not allowed: private network address.{expected_hint}"
                )
            );
            assert_eq!(res.response_code, None);
            assert_eq!(res.response_body, None);
            assert!(res.response_headers.is_empty());

            // Always-blocked reserved address (`ProbeExecution.spec.ts:397`) reports exact
            // `"is not allowed: reserved address"` under BOTH strict and allow-private policies.
            for allow_private in [false, true] {
                let policy = SsrfPolicy {
                    allow_private_networks: allow_private,
                    opaque_errors: !allow_private,
                    ..SsrfPolicy::default()
                };
                let reserved_cfg =
                    HttpMonitorRequestConfig::website("http://240.0.0.1/", false, policy)
                        .with_private_network_hint(hint);
                let reserved_res = execute_http_monitor(&reserved_cfg).await;
                assert!(!reserved_res.is_online);
                assert_eq!(
                    reserved_res.failure_cause,
                    "Monitor target host 240.0.0.1 is not allowed: reserved address."
                );
                assert!(reserved_res
                    .failure_cause
                    .contains("is not allowed: reserved address"));
                assert_eq!(reserved_res.response_code, None);
                assert_eq!(reserved_res.response_body, None);
                assert!(reserved_res.response_headers.is_empty());
            }

            // Forbidden IP (IMDS) reports exact link-local reason and does NOT get private hint.
            let imds_cfg = HttpMonitorRequestConfig::website(
                "http://169.254.169.254/latest/meta-data/",
                false,
                opaque_policy.clone(),
            )
            .with_private_network_hint(hint);
            let imds_res = execute_http_monitor(&imds_cfg).await;
            assert!(!imds_res.is_online);
            assert_eq!(
                imds_res.failure_cause,
                "Monitor target host 169.254.169.254 is not allowed: link-local address (cloud metadata range)."
            );

            // DNS failure under opaque policy stays opaque and does NOT get private hint.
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

    #[tokio::test]
    async fn api_body_formats_headers_redirects_and_head_fallback_match_node(
    ) -> Result<(), crate::test_support::BoxError> {
        let app = Router::new()
            .route(
                "/inspect",
                axum::routing::any(|req: axum::extract::Request| async move {
                    let method = req.method().as_str().to_string();
                    let ct = req
                        .headers()
                        .get(header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let accept = req
                        .headers()
                        .get(header::ACCEPT)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let ua = req
                        .headers()
                        .get(header::USER_AGENT)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                        .await
                        .unwrap_or_default();
                    let body = String::from_utf8_lossy(&bytes).into_owned();
                    Json(json!({
                        "method": method,
                        "contentType": ct,
                        "accept": accept,
                        "userAgent": ua,
                        "body": body,
                    }))
                }),
            )
            .route(
                "/redir-302-put",
                axum::routing::any(|| async {
                    (StatusCode::FOUND, [(header::LOCATION, "/inspect")], "")
                }),
            )
            .route(
                "/head-400",
                axum::routing::any(|req: axum::extract::Request| async move {
                    if req.method() == Method::HEAD {
                        (StatusCode::BAD_REQUEST, "no head").into_response()
                    } else {
                        (StatusCode::OK, Json(json!({ "fellBack": true }))).into_response()
                    }
                }),
            );
        let addr = serve(app).await?;
        let base = format!("http://{addr}");

        // 1. JSON5 body -> strict JSON + default Content-Type, Accept, and User-Agent.
        let json5_cfg = HttpMonitorRequestConfig::api(
            format!("{base}/inspect"),
            Method::POST,
            BTreeMap::new(),
            ApiRequestBody::JsonText(
                "{ // comment\n  unquoted: 'hello', trailing: [1, 2,], }".to_string(),
            ),
            loopback_allowlist_policy(),
        );
        let r1 = execute_http_monitor(&json5_cfg).await;
        assert!(r1.is_online, "{}", r1.failure_cause);
        let b1 = r1.response_body.ok_or("missing body")?;
        assert_eq!(b1["contentType"], DEFAULT_JSON_CONTENT_TYPE);
        assert_eq!(b1["accept"], "application/json");
        assert!(b1["userAgent"]
            .as_str()
            .is_some_and(|ua| ua.starts_with("OneUptime-Probe/")));
        let parsed_sent: Value = serde_json::from_str(b1["body"].as_str().unwrap_or(""))?;
        assert_eq!(
            parsed_sent,
            json!({ "unquoted": "hello", "trailing": [1, 2] })
        );
        // Honest timings: TCP/TLS are NOT fabricated.
        let timings = r1.http_timings.ok_or("missing timings")?;
        assert_eq!(timings.tcp_connect_in_ms, None);
        assert_eq!(timings.tls_handshake_in_ms, None);
        assert!(timings.time_to_first_byte_in_ms.is_some());

        // 2. Form Content-Type URL-encodes a JSON object body.
        let mut form_headers = BTreeMap::new();
        form_headers.insert(
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
        let form_cfg = HttpMonitorRequestConfig::api(
            format!("{base}/inspect"),
            Method::POST,
            form_headers,
            ApiRequestBody::JsonText(
                r#"{"grant_type":"client_credentials","scope":"read write"}"#.to_string(),
            ),
            loopback_allowlist_policy(),
        );
        let r2 = execute_http_monitor(&form_cfg).await;
        assert!(r2.is_online, "{}", r2.failure_cause);
        let b2 = r2.response_body.ok_or("missing body")?;
        assert_eq!(b2["contentType"], "application/x-www-form-urlencoded");
        assert_eq!(b2["body"], "grant_type=client_credentials&scope=read+write");

        // 3. Text body sends byte-for-byte with text/plain;charset=UTF-8.
        let text_cfg = HttpMonitorRequestConfig::api(
            format!("{base}/inspect"),
            Method::POST,
            BTreeMap::new(),
            ApiRequestBody::Text("<xml>ok</xml>".to_string()),
            loopback_allowlist_policy(),
        );
        let r3 = execute_http_monitor(&text_cfg).await;
        assert!(r3.is_online, "{}", r3.failure_cause);
        let b3 = r3.response_body.ok_or("missing body")?;
        assert_eq!(b3["contentType"], DEFAULT_TEXT_CONTENT_TYPE);
        assert_eq!(b3["body"], "<xml>ok</xml>");

        // 4. Invalid JSON fails immediately with Node's exact failureCause without sending.
        let bad_json_cfg = HttpMonitorRequestConfig::api(
            format!("{base}/inspect"),
            Method::POST,
            BTreeMap::new(),
            ApiRequestBody::JsonText("{ not valid json".to_string()),
            loopback_allowlist_policy(),
        );
        let r4 = execute_http_monitor(&bad_json_cfg).await;
        assert!(!r4.is_online);
        assert_eq!(r4.failure_cause, REQUEST_BODY_NOT_JSON_CAUSE);
        assert_eq!(r4.total_attempts, 1);

        // 5. doNotFollowRedirects returns the 302 directly.
        let mut no_follow = HttpMonitorRequestConfig::website(
            format!("{base}/redir-302-put"),
            false,
            loopback_allowlist_policy(),
        );
        no_follow.follow_redirects = false;
        let r5 = execute_http_monitor(&no_follow).await;
        assert!(r5.is_online);
        assert_eq!(r5.response_code, Some(302));
        assert_eq!(
            r5.response_headers.get("location").map(String::as_str),
            Some("/inspect")
        );

        // 6. 302 redirect preserves PUT method and body (only POST rewrites to GET).
        let put_redir = HttpMonitorRequestConfig::api(
            format!("{base}/redir-302-put"),
            Method::PUT,
            BTreeMap::new(),
            ApiRequestBody::JsonText(r#"{"k":1}"#.to_string()),
            loopback_allowlist_policy(),
        );
        let r6 = execute_http_monitor(&put_redir).await;
        assert!(r6.is_online, "{}", r6.failure_cause);
        let b6 = r6.response_body.ok_or("missing body")?;
        assert_eq!(b6["method"], "PUT");
        assert_eq!(b6["body"], r#"{"k":1}"#);

        // 7. HEAD API request returning 4xx falls back to GET.
        let head_cfg = HttpMonitorRequestConfig::api(
            format!("{base}/head-400"),
            Method::HEAD,
            BTreeMap::new(),
            ApiRequestBody::None,
            loopback_allowlist_policy(),
        );
        let r7 = execute_http_monitor(&head_cfg).await;
        assert!(r7.is_online, "{}", r7.failure_cause);
        assert_eq!(r7.response_code, Some(200));
        assert_eq!(r7.response_body, Some(json!({ "fellBack": true })));

        Ok(())
    }

    #[tokio::test]
    async fn allow_self_signed_and_mtls_options_are_honored_per_hop(
    ) -> Result<(), crate::test_support::BoxError> {
        use crate::test_support::{serve_https, TestCa};

        let ca = TestCa::new()?;
        let (addr, server_task) = serve_https(&ca, r#"{"secure":true}"#).await?;
        let url = format!("https://127.0.0.1:{}/", addr.port());

        // 1. Default (strict) fails on self-signed / untrusted CA.
        let strict = HttpMonitorRequestConfig::website(&url, false, loopback_allowlist_policy());
        let r_strict = execute_http_monitor(&strict).await;
        assert!(!r_strict.is_online);

        // 2. allow_self_signed_certificates = true succeeds on the monitor's own hostname.
        let mut allowed =
            HttpMonitorRequestConfig::website(&url, false, loopback_allowlist_policy());
        allowed.allow_self_signed_certificates = true;
        let r_allowed = execute_http_monitor(&allowed).await;
        assert!(r_allowed.is_online, "{}", r_allowed.failure_cause);
        assert_eq!(r_allowed.response_code, Some(200));
        assert_eq!(r_allowed.response_body, Some(json!({ "secure": true })));

        // 3. Redirect to a DIFFERENT hostname does NOT inherit allowSelfSignedCertificates.
        let target_url = url.clone();
        let redirect_app = Router::new().route(
            "/hop",
            get(move || {
                let dest = target_url.clone();
                async move { (StatusCode::FOUND, [(header::LOCATION, dest)], "") }
            }),
        );
        let redir_addr = serve(redirect_app).await?;
        let mut lh_policy = loopback_allowlist_policy();
        lh_policy
            .allowlist
            .extend(AllowlistEntry::parse("localhost"));
        let mut cross_host = HttpMonitorRequestConfig::website(
            format!("http://localhost:{}/hop", redir_addr.port()),
            false,
            lh_policy,
        );
        cross_host.allow_self_signed_certificates = true;
        let r_cross = execute_http_monitor(&cross_host).await;
        assert!(
            !r_cross.is_online,
            "redirect to different hostname must still verify TLS certificate"
        );

        // 4. Invalid mTLS cert/key fails cleanly without retrying or silently dropping mTLS.
        let mut bad_mtls =
            HttpMonitorRequestConfig::website(&url, false, loopback_allowlist_policy());
        bad_mtls.allow_self_signed_certificates = true;
        bad_mtls.tls_client_certificate = Some("not-a-pem".to_string());
        bad_mtls.tls_client_key = Some("not-a-key".to_string());
        bad_mtls.retries = 2;
        let r_bad_mtls = execute_http_monitor(&bad_mtls).await;
        assert!(!r_bad_mtls.is_online);
        assert_eq!(r_bad_mtls.total_attempts, 1);

        server_task.abort();
        Ok(())
    }
}
