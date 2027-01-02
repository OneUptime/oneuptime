//! Website and API HTTP monitor engines with SSRF DNS-pinning guard (`ou-http-kit`),
//! per-hop redirect validation, `{{timestamp}}`/`{{random}}` & RFC 6238 TOTP expansion,
//! HEAD-to-GET fallback, bounded response reading, and `HttpPhaseTimings`.

use crate::monitors::answers_memory;
use crate::monitors::check_budget::cap_attempt_timeout;
use crate::monitors::network::{HostResolver, SystemResolver};
use crate::monitors::revocation::{
    check_certificate_revocation, describe_revocation, RevocationEgress,
    DEFAULT_REVOCATION_CHECK_TIMEOUT,
};
use crate::monitors::step_limits::{can_retry, RETRY_PAUSE};
use crate::monitors::tls_failures::{handshake_words, CertificateFault, CLOSED_IN_HANDSHAKE};
use crate::monitors::totp::{DynamicValues, TotpCodeIssuer, TotpSecretSpec};
use crate::outbound_proxy::ProbeProxy;
use crate::proxy_tunnel::{authority, PinnedTunnel, TunnelError, TunnelErrorKind};
use crate::trusted_ca::{roots_with, TrustedCas};
use crate::unreadable::{self, Unreadable};
use crate::wire::{HttpPhaseTimings, ProbeAttempt, RequestFailedDetails, RequestFailedPhase};
use async_trait::async_trait;
use bytes::Bytes;
use chrono::Utc;
use http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use indexmap::IndexMap;
use ou_config::js_json;
use ou_http_kit::{
    causes, classify_ip, clean_header_name, clean_header_value, given_up_after, header_texts,
    most_telling, multipart_form_of_text, pinned_client_direct, unanswered_reason, AddressTier,
    NotConnected, SsrfError, SsrfPolicy,
};
use ou_security::http_guards::{count_json_values, RequestBodyLimit};
use ou_tls::{Check, Connector, Identity, Options, TlsError, Watcher};
use parking_lot::Mutex;
use reqwest::{redirect, Client};
use rustls_pki_types::CertificateDer;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::error::Error as StdError;
use std::fmt::Write as _;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::{form_urlencoded, Url};

mod http_transport;
mod ssrf_and_errors;
mod timings;
mod tls;

#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod several_addresses_tests;

use http_transport::{
    read_and_decompress_hyper_body, send_monitor_http_hop, HopError, HopResponse,
};
pub(crate) use ssrf_and_errors::*;
use timings::{ConnectClock, FirstAnswer};
use tls::*;

/// Maximum response body size read by Website/API monitors (`512 KiB`,
/// `HTTP_MONITOR_MAX_RESPONSE_BYTES`). It is kept with each check, and shown to the project.
pub const MAX_HTTP_MONITOR_BODY_BYTES: usize = 512 * 1024;
/// Default maximum redirects followed per check.
pub const DEFAULT_MAX_REDIRECTS: usize = 10;
/// Responses slower than 10 seconds are retried unless the step's criteria ignore response time
/// (`SLOW_RESPONSE_RETRY_AFTER_MS` in `MonitorRetry.ts`).
pub const SLOW_RESPONSE_RETRY_AFTER_MS: f64 = 10_000.0;
/// Duration a target refusing `HEAD` with `405`/`501` is remembered so subsequent checks
/// issue `GET` straight away (`HEAD_REFUSAL_REMEMBERED_FOR_MS` in `HeadRequestRefusals.ts`).
pub const HEAD_REFUSAL_TTL: Duration = Duration::from_secs(60 * 60);
/// Maximum number of `(monitor_id, url)` HEAD refusals retained in probe memory
/// (`HEAD_REFUSALS_KEPT` in `HeadRequestRefusals.ts`).
pub const HEAD_REFUSALS_MAX_ENTRIES: usize = 10_000;

#[derive(Debug, Default)]
struct HeadRefusalTable {
    /// Hashed `(monitor_id, url)` -> `(insertion_seq, expires_at)`.
    entries: HashMap<String, (u64, Instant)>,
    /// Insertion-order index so oldest entries are evicted first in O(log n).
    order: BTreeMap<u64, String>,
    next_seq: u64,
}

/// Bounded in-memory cache of targets that rejected `HEAD` with `405` or `501`
/// (`HeadRequestRefusals.ts`). Keys are SHA-256 digests of `monitor_id + "\n" + url` so
/// secret values interpolated into monitor URLs are never kept in plaintext.
#[derive(Debug, Default)]
pub struct HeadRequestRefusals {
    table: Mutex<HeadRefusalTable>,
}

impl HeadRequestRefusals {
    /// Creates an empty refusal cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` when `status_code` indicates the target does not implement `HEAD`
    /// (`405 Method Not Allowed` or `501 Not Implemented`).
    pub const fn is_refusal_status(status_code: u16) -> bool {
        matches!(status_code, 405 | 501)
    }

    /// Records that `(monitor_id, url)` refused `HEAD` for [`HEAD_REFUSAL_TTL`].
    pub fn note(&self, monitor_id: Option<&str>, url: &str) {
        self.note_at(monitor_id, url, Instant::now());
    }

    /// Returns `true` if `(monitor_id, url)` refused `HEAD` within the last [`HEAD_REFUSAL_TTL`].
    pub fn is_refused(&self, monitor_id: Option<&str>, url: &str) -> bool {
        self.is_refused_at(monitor_id, url, Instant::now())
    }

    /// How many it holds.
    #[cfg(test)]
    pub(crate) fn count_remembered(&self) -> usize {
        self.table.lock().entries.len()
    }

    pub(crate) fn note_at(&self, monitor_id: Option<&str>, url: &str, now: Instant) {
        let Some(key) = Self::key_of(monitor_id, url) else {
            return;
        };
        let mut guard = self.table.lock();
        if let Some((old_seq, _)) = guard.entries.remove(&key) {
            guard.order.remove(&old_seq);
        }
        let seq = guard.next_seq;
        guard.next_seq = guard.next_seq.wrapping_add(1);
        let until = now + HEAD_REFUSAL_TTL;
        guard.entries.insert(key.clone(), (seq, until));
        guard.order.insert(seq, key);

        while guard.entries.len() > HEAD_REFUSALS_MAX_ENTRIES {
            let Some((&oldest_seq, _)) = guard.order.iter().next() else {
                break;
            };
            if let Some(oldest_key) = guard.order.remove(&oldest_seq) {
                guard.entries.remove(&oldest_key);
            }
        }
    }

    pub(crate) fn is_refused_at(&self, monitor_id: Option<&str>, url: &str, now: Instant) -> bool {
        let Some(key) = Self::key_of(monitor_id, url) else {
            return false;
        };
        let mut guard = self.table.lock();
        let Some(&(seq, until)) = guard.entries.get(&key) else {
            return false;
        };
        if until <= now {
            guard.entries.remove(&key);
            guard.order.remove(&seq);
            return false;
        }
        true
    }

    fn key_of(monitor_id: Option<&str>, url: &str) -> Option<String> {
        let id = monitor_id.filter(|s| !s.is_empty())?;
        let mut hasher = Sha256::new();
        hasher.update(id.as_bytes());
        hasher.update(b"\n");
        hasher.update(url.as_bytes());
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            let _ = write!(&mut hex, "{byte:02x}");
        }
        Some(hex)
    }
}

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

const REQUEST_FORM_TOO_LARGE_CAUSE: &str = "The request body makes a form of more than 10 MB, so the request was not sent. Shorten the body.";

/// Request payload format for `ApiMonitor` (`anyRequestBody`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ApiRequestBody {
    /// No request body.
    None,
    /// Arbitrary JSON value (object, array, or scalar).
    Json(Value),
    /// Raw JSON or JSON5 text from `MonitorStep.requestBody` (when `requestBodyFormat` is JSON
    /// or unset): validated/converted to strict JSON after placeholder expansion. An object is
    /// sent as form fields when `Content-Type` is `application/x-www-form-urlencoded` or
    /// `multipart/form-data`.
    JsonText(String),
    /// Raw UTF-8 text sent byte-for-byte (`requestBodyFormat: "Text"`).
    Text(String),
}

/// Configuration for a Website or API monitor check.
#[derive(Clone)]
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
    /// Monitor identifier used to scope [`HeadRequestRefusals`] caching (unset for online checks).
    pub monitor_id: Option<String>,
    /// Shared cache of targets that refused `HEAD` with `405` or `501` within the last hour.
    pub head_refusals: Option<Arc<HeadRequestRefusals>>,
    /// What looks the names of the target and its redirects up: the system's resolver.
    resolver: Arc<dyn HostResolver>,
}

impl std::fmt::Debug for HttpMonitorRequestConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted_url = Url::parse(&self.url)
            .map(|mut parsed| {
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    let _ = parsed.set_username("redacted");
                    let _ = parsed.set_password(Some("redacted"));
                }
                if parsed.query().is_some() {
                    parsed.set_query(Some("<redacted>"));
                }
                parsed.to_string()
            })
            .unwrap_or_else(|_| "<redacted>".to_string());
        let header_names: Vec<&str> = self.headers.keys().map(String::as_str).collect();
        let totp_names: Vec<&str> = self.totp_secrets.keys().map(String::as_str).collect();
        let body_summary = match &self.body {
            ApiRequestBody::None => "None",
            ApiRequestBody::Json(_) => "Json(<redacted>)",
            ApiRequestBody::JsonText(_) => "JsonText(<redacted>)",
            ApiRequestBody::Text(_) => "Text(<redacted>)",
        };
        f.debug_struct("HttpMonitorRequestConfig")
            .field("url", &redacted_url)
            .field("method", &self.method)
            .field("header_names", &header_names)
            .field("body", &body_summary)
            .field("is_api_monitor", &self.is_api_monitor)
            .field("follow_redirects", &self.follow_redirects)
            .field("max_redirects", &self.max_redirects)
            .field(
                "allow_self_signed_certificates",
                &self.allow_self_signed_certificates,
            )
            .field(
                "tls_client_certificate_present",
                &self.tls_client_certificate.is_some(),
            )
            .field("tls_client_key_present", &self.tls_client_key.is_some())
            .field(
                "tls_client_key_passphrase_present",
                &self.tls_client_key_passphrase.is_some(),
            )
            .field(
                "check_certificate_revocation",
                &self.check_certificate_revocation,
            )
            .field("timeout", &self.timeout)
            .field("retries", &self.retries)
            .field("max_response_bytes", &self.max_response_bytes)
            .field("totp_secret_names", &totp_names)
            .field("proxy", &self.proxy)
            .field("monitor_id", &self.monitor_id)
            .finish_non_exhaustive()
    }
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
            monitor_id: None,
            head_refusals: None,
            resolver: Arc::new(SystemResolver),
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
            monitor_id: None,
            head_refusals: None,
            resolver: Arc::new(SystemResolver),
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
    /// Final HTTP response body: its text, an API's JSON as [`reported_body`] writes it. There is
    /// none without an answer, and none when only the headers were asked for (`HEAD`).
    pub response_body: Option<String>,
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
    /// Why the last attempt was refused, if it was.
    pub refusal: Option<Refusal>,
}

impl HttpMonitorOutcome {
    /// Whether this failure is reported only once the probe found itself online
    /// (`shouldVerifyProbeIsOnline`): a request that ran out of time, or whose target cannot
    /// be used as configured, is reported as it is.
    pub(crate) fn verifies_probe_is_online(&self) -> bool {
        !self.is_online && !self.is_timeout && self.refusal != Some(Refusal::InvalidTarget)
    }

    /// The answer's body read as JSON ([`read_json`]).
    pub(crate) fn json(&self) -> Option<Value> {
        read_json(self.response_body.as_deref()?)
    }
}

/// The most JSON values that are read from an answer, the names of fields counted too. One can
/// take a hundred times the memory of its text, so that its length alone bounds little. All that
/// Atlassian says of the 5,000 components that a check reports at most has 135,000.
const MAX_ANSWER_JSON_VALUES: usize = 250_000;

/// `text` read as JSON, `None` when it is none or has more values than are read.
pub(crate) fn read_json(text: &str) -> Option<Value> {
    let limit = RequestBodyLimit {
        values: MAX_ANSWER_JSON_VALUES,
        objects_arrays_and_strings: MAX_ANSWER_JSON_VALUES,
        ..RequestBodyLimit::large()
    };
    count_json_values(text.as_bytes(), limit).ok()?;
    serde_json::from_str(text).ok()
}

/// Why a request was refused, most before anything was sent (the TS probe's `BadDataException`s):
/// such a request is not tried again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The URL, or a secret it names, cannot be used as configured
    /// (`EgressFailureReason.InvalidTarget`).
    InvalidTarget,
    /// The target resolves to an address the policy forbids, or to none
    /// (`EgressGuardException.isTargetUnreachable`): a network failure like any other.
    Unreachable,
    /// The target's name does not resolve, where that may be said.
    Unresolved,
    /// The answers to other checks hold the memory for its answer. Nobody knows what the target
    /// answers.
    NoMemory,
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
    Fut: Future<Output = Result<Option<Identity>, String>>,
{
    let mut totp = TotpCodeIssuer::new(config.totp_secrets.clone());
    let values = DynamicValues::of_this_check();
    let mut attempts = Vec::new();
    let mut attempt_idx = 1u32;

    // Pre-parse and decrypt any mTLS client identity ONCE per monitor step on the blocking pool
    // (outside the retry loop) so PBKDF2 key decryption never stalls async worker threads or
    // repeats on retries.
    let identity_start = Instant::now();
    let identity_attempted_at = Utc::now();
    let identity = unreadable::part(load_identity()).await;
    let identity = identity.unwrap_or_else(|| Err(CLIENT_IDENTITY_NOT_READ.to_string()));
    let parsed_client_identity = match identity {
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
                response_time_in_ms: 0.0,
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
        let identity = parsed_client_identity.as_ref();
        let attempt = run_single_http_attempt(config, timeout, &values, &mut totp, identity);
        let outcome = unreadable::attempt("The server", attempt).await;
        if answers_memory::is_short() {
            let longest = cap_attempt_timeout(config.timeout, Duration::ZERO) / 2;
            if answers_memory::wait_for_it(longest).await {
                continue;
            }
        }
        let waited_delta_ms = totp.waited_in_ms().saturating_sub(waited_before_ms);
        let elapsed_ms =
            (attempt_start.elapsed().as_secs_f64() * 1000.0 - waited_delta_ms as f64).max(0.0);
        let received_at = Utc::now();

        match outcome {
            Ok(mut success) => {
                let status_code = success.response_code;
                // A website that answers with an error status is there, and yet the check says why
                // it failed. What the status of an API means is up to its criteria.
                let failure = status_code
                    .filter(|&code| !config.is_api_monitor && code >= 400)
                    .map(error_status_details);
                let attempt_failure_cause = match &failure {
                    Some(details) => details.raw_error_message.clone(),
                    None => status_code
                        .filter(|&code| (400..600).contains(&code))
                        .map(|code| format!("Server returned {code}")),
                };
                attempts.push(ProbeAttempt {
                    attempt_number: attempt_idx,
                    attempted_at,
                    response_received_at: received_at,
                    response_time_in_ms: Some(elapsed_ms),
                    response_code: status_code,
                    is_online: failure.is_none(),
                    failure_cause: attempt_failure_cause.clone(),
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
                if failure.is_some() {
                    success.failure_cause = attempt_failure_cause.unwrap_or_default();
                    success.request_failed_details = failure;
                }
                success.probe_attempts = attempts;
                success.total_attempts = attempt_idx;
                return success;
            }
            Err(fail) => {
                // Zero reported responseTimeInMs on sanitized SSRF guard refusals so
                // internal DNS existence (NXDOMAIN vs DNS-resolved private IP) cannot
                // be distinguished via timing (`WebsiteMonitor.ts:481-505`, `ApiMonitor.ts:715-755`).
                let is_sanitized_guard_refusal =
                    config.ssrf_policy.opaque_errors && fail.refusal == Some(Refusal::Unreachable);
                let reported_ms = if is_sanitized_guard_refusal {
                    0.0
                } else {
                    elapsed_ms
                };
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
                    response_time_in_ms: Some(reported_ms),
                    response_code: None,
                    is_online: false,
                    failure_cause: Some(redacted_cause.clone()),
                });
                // It would be as large at the next attempt.
                let is_too_large = fail.error_code.as_deref() == Some(RESPONSE_TOO_LARGE);
                let is_final = fail.refusal.is_some() || is_too_large;
                if !is_final && can_retry(attempt_idx, config.retries) {
                    if !config.retry_delay.is_zero() {
                        tokio::time::sleep(config.retry_delay).await;
                    }
                    attempt_idx += 1;
                    continue;
                }
                return HttpMonitorOutcome {
                    is_online: false,
                    is_timeout: fail.is_timeout,
                    response_time_in_ms: 0.0,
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

/// Why the check of a website that answers with the error status `status` failed
/// (`RequestFailedDetailsUtil`).
fn error_status_details(status: u16) -> RequestFailedDetails {
    let meaning = match status {
        400 => "The request was malformed or invalid.",
        401 => "Authentication is required or has failed.",
        403 => "Access to the resource is forbidden.",
        404 => "The requested resource was not found.",
        500.. => "This indicates a server-side error.",
        _ => "This indicates a client-side error.",
    };
    RequestFailedDetails {
        failed_phase: RequestFailedPhase::ServerResponse,
        error_code: Some(format!("HTTP_{status}")),
        error_description: format!("Server responded with HTTP status {status}. {meaning}"),
        raw_error_message: Some(format!("Request failed with status code {status}")),
    }
}

async fn expand_and_fill_totp_batch(
    inputs: &[String],
    values: &DynamicValues,
    totp: &mut TotpCodeIssuer,
) -> Result<Vec<String>, AttemptFailure> {
    let expanded: Vec<String> = inputs.iter().map(|input| values.fill(input)).collect();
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
        self.refusal
            .is_some_and(|refusal| refusal != Refusal::Unresolved)
    }
}

impl From<Unreadable> for AttemptFailure {
    fn from(unreadable: Unreadable) -> Self {
        let cause = unreadable.to_string();
        Self {
            phase: RequestFailedPhase::Unknown,
            error_code: None,
            failure_cause: cause.clone(),
            error_description: cause,
            raw_error_message: None,
            is_timeout: false,
            refusal: None,
        }
    }
}

/// Why a check with a client certificate failed whose file the probe's own code failed on.
const CLIENT_IDENTITY_NOT_READ: &str =
    "The probe could not read the client certificate or its key.";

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
                        classify_reqwest_error(&e, &bare_host, is_ipv6_dest, timeout)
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
                builder =
                    builder.proxy(reqwest::Proxy::all(proxy.as_str()).map_err(|e| {
                        classify_reqwest_error(&e, &bare_host, is_ipv6_dest, timeout)
                    })?);
            }
        } else if !addresses.is_empty() && bare_host.parse::<IpAddr>().is_err() {
            builder = pinned_client_direct(builder, &bare_host, addresses.to_vec());
        }
        let client = builder
            .build()
            .map_err(|e| classify_reqwest_error(&e, &bare_host, is_ipv6_dest, timeout))?;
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

    /// Why sending it failed with `error`.
    pub(crate) fn failure(&self, error: &reqwest::Error, timeout: Duration) -> AttemptFailure {
        match self.tunnel.as_ref().and_then(PinnedTunnel::refusal_error) {
            Some(refusal) => classify_tunnel_error(&refusal, &self.destination_authority),
            None => classify_reqwest_error(error, &self.bare_host, self.is_ipv6_dest, timeout),
        }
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

/// The fields of the JSON object `json` as a URL-encoded form, in the order they are written in.
/// A text is sent without its quotes, and anything else as it is written. There is none of what
/// is no object.
fn url_encoded_form(json: &str) -> Option<String> {
    let fields: IndexMap<String, Box<RawValue>> = serde_json::from_str(json).ok()?;
    let mut form = form_urlencoded::Serializer::new(String::new());
    for (name, value) in &fields {
        let text: Option<String> = serde_json::from_str(value.get()).ok();
        form.append_pair(name, text.as_deref().unwrap_or(value.get()));
    }
    Some(form.finish())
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

/// The failure of a request whose body, as the monitor has it, cannot be sent.
fn body_not_sent(error_code: &str, cause: &str) -> AttemptFailure {
    AttemptFailure {
        phase: RequestFailedPhase::TargetResolution,
        error_code: Some(error_code.to_string()),
        failure_cause: cause.to_string(),
        error_description: cause.to_string(),
        raw_error_message: Some(cause.to_string()),
        is_timeout: false,
        refusal: Some(Refusal::InvalidTarget),
    }
}

struct PreparedHttpAttempt {
    expanded_url: String,
    req_headers: HeaderMap,
    body_bytes: Option<Bytes>,
}

async fn prepare_http_attempt_request(
    config: &HttpMonitorRequestConfig,
    values: &DynamicValues,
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
    let mut filled = expand_and_fill_totp_batch(&to_fill, values, totp).await?;
    let mut filled_iter = filled.drain(..);
    let expanded_url = filled_iter.next().unwrap_or_default();

    let mut req_headers = HeaderMap::new();
    for (k, _) in &header_pairs {
        let val_filled = filled_iter.next().unwrap_or_default();
        match clean_header_name(k) {
            Ok(Some(hn)) => {
                req_headers.insert(hn, clean_header_value(&val_filled));
            }
            Ok(None) => {}
            Err(err) => {
                return Err(body_not_sent("INVALID_REQUEST_HEADER", &err));
            }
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
                        Err(_) => match ou_config::json5::parse(&body_filled) {
                            Ok(read) => read,
                            Err(_) => {
                                return Err(body_not_sent(
                                    "REQUEST_BODY_NOT_JSON",
                                    REQUEST_BODY_NOT_JSON_CAUSE,
                                ));
                            }
                        },
                    };

                let media_type = content_type_media_type(&req_headers);
                let bytes = match media_type.as_deref() {
                    Some("application/x-www-form-urlencoded") => {
                        let form = url_encoded_form(&strict_json_text);
                        Bytes::from(form.unwrap_or(strict_json_text))
                    }
                    Some("multipart/form-data") if parsed_val.is_object() => {
                        // Made of the text, which has the fields in their order and each number
                        // as it is written.
                        let form = multipart_form_of_text(&strict_json_text).ok_or_else(|| {
                            body_not_sent("REQUEST_FORM_TOO_LARGE", REQUEST_FORM_TOO_LARGE_CAUSE)
                        })?;
                        // In place of the one that the monitor has: it names the boundary.
                        if let Ok(content_type) = HeaderValue::from_str(&form.content_type) {
                            req_headers.insert(header::CONTENT_TYPE, content_type);
                        }
                        Bytes::from(form.body)
                    }
                    _ => Bytes::from(strict_json_text),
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

struct RedirectStepState {
    url: String,
    method: Method,
    headers: HeaderMap,
    body: Option<Bytes>,
    redirects_followed: usize,
    include_client_identity: bool,
}

/// The address a `Location` header names, with each byte outside plain ASCII escaped as it was
/// sent. Browsers open such an address the same way.
fn redirect_address(location: &HeaderValue) -> String {
    let mut address = String::with_capacity(location.len());
    for &byte in location.as_bytes() {
        if byte.is_ascii() {
            address.push(char::from(byte));
        } else {
            let _ = write!(address, "%{byte:02X}");
        }
    }
    address
}

/// Evaluates whether a 3xx response should redirect and updates `state` with per-hop SSRF
/// origin isolation (`HttpMonitorRequest.getRedirectRequest`). Returns `Ok(true)` when a
/// redirect hop should be followed.
fn apply_http_redirect(
    config: &HttpMonitorRequestConfig,
    validated_url: &Url,
    status: StatusCode,
    resp_headers: &HeaderMap,
    state: &mut RedirectStepState,
) -> Result<bool, AttemptFailure> {
    if !config.follow_redirects
        || !matches!(
            status,
            StatusCode::MOVED_PERMANENTLY
                | StatusCode::FOUND
                | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT
                | StatusCode::PERMANENT_REDIRECT
        )
    {
        return Ok(false);
    }
    let Some(loc) = resp_headers
        .get(header::LOCATION)
        .filter(|location| !location.is_empty())
        .map(redirect_address)
    else {
        return Ok(false);
    };
    // The next try would be redirected the same way.
    let not_tried_again = |failure: AttemptFailure| AttemptFailure {
        refusal: Some(Refusal::InvalidTarget),
        ..failure
    };
    if state.redirects_followed >= config.max_redirects {
        let words = format!(
            "Monitor target exceeded {} redirects.",
            config.max_redirects
        );
        let failure = answered_badly("MAX_REDIRECTS", &words, words.clone());
        return Err(not_tried_again(failure));
    }
    let next_url = validated_url.join(&loc).map_err(|error| {
        let words = "Monitor target returned an invalid redirect URL.";
        let raw = format!("{error}: {loc}");
        not_tried_again(answered_badly("INVALID_REDIRECT", words, raw))
    })?;

    // Node `HttpMonitorRequest.getRedirectRequest`:
    // - 303 rewrites any method except GET/HEAD to GET (dropping body).
    // - 301/302 rewrites ONLY POST to GET (PUT/PATCH/DELETE keep method and body).
    let mut rewrote_to_get = false;
    if (status == StatusCode::SEE_OTHER
        && state.method != Method::GET
        && state.method != Method::HEAD)
        || ((status == StatusCode::MOVED_PERMANENTLY || status == StatusCode::FOUND)
            && state.method == Method::POST)
    {
        state.method = Method::GET;
        state.body = None;
        rewrote_to_get = true;
    }

    if validated_url.origin() != next_url.origin() {
        if state.body.is_some() || !matches!(state.method, Method::GET | Method::HEAD) {
            let words = "Monitor target returned an unsafe cross-origin redirect for a request with a method or body that cannot be forwarded.";
            let failure = answered_badly("UNSAFE_CROSS_ORIGIN_REDIRECT", words, words.to_string());
            return Err(not_tried_again(failure));
        }
        // Strip custom headers (Authorization, Cookie, etc.) on cross-origin redirect.
        state.headers.clear();
        apply_default_headers(&mut state.headers, config.is_api_monitor, None);
        // Never send client certificate after crossing origins (even if redirected back).
        state.include_client_identity = false;
    }

    state.headers.remove(header::HOST);
    if rewrote_to_get {
        state.headers.remove(header::CONTENT_LENGTH);
        state.headers.remove(header::CONTENT_TYPE);
    }
    state.url = next_url.to_string();
    state.redirects_followed += 1;
    Ok(true)
}

async fn run_single_http_attempt(
    config: &HttpMonitorRequestConfig,
    timeout: Duration,
    values: &DynamicValues,
    totp: &mut TotpCodeIssuer,
    parsed_client_identity: Option<&Identity>,
) -> Result<HttpMonitorOutcome, AttemptFailure> {
    let PreparedHttpAttempt {
        expanded_url,
        req_headers,
        body_bytes,
    } = prepare_http_attempt_request(config, values, totp).await?;

    let initial_url_str = expanded_url.clone();
    let initial_parsed_url = Url::parse(&initial_url_str).ok();
    let initial_headers = req_headers.clone();
    let initial_body = body_bytes.clone();

    let mut overall_start = Instant::now();
    // Skip HEAD straight to GET for a target that refused HEAD with 405/501 in the last hour
    // (`HeadRequestRefusals`, keyed by the monitor's own URL so TOTP/dynamic tokens don't vary it).
    let initial_method = if config.method == Method::HEAD
        && config.fallback_head_to_get
        && config
            .head_refusals
            .as_ref()
            .is_some_and(|cache| cache.is_refused(config.monitor_id.as_deref(), &config.url))
    {
        Method::GET
    } else {
        config.method.clone()
    };
    let mut hop = RedirectStepState {
        url: expanded_url,
        method: initial_method,
        headers: req_headers,
        body: body_bytes,
        redirects_followed: 0,
        include_client_identity: true,
    };
    let mut first_dns_lookup: Option<Duration> = None;
    let mut first_answer: Option<FirstAnswer> = None;
    let mut answered_hop_certs: Vec<RecordedHopCert> = Vec::new();
    // Such a server is reached by a connection that does not ask it for one.
    let mut gives_unreadable_ocsp = false;
    let attempt_deadline = Instant::now() + timeout;

    loop {
        let remaining = remaining_attempt_budget(attempt_deadline)?;
        let (validated_url, resolved_ips, dns_lookup) = tokio::time::timeout(
            remaining,
            resolve_and_validate_ssrf_with_resolver(
                &hop.url,
                &config.ssrf_policy,
                config.private_network_hint.as_deref(),
                MONITOR_TARGET_LABEL,
                config.resolver.as_ref(),
            ),
        )
        .await
        .map_err(|_| attempt_timeout_failure())??;
        first_dns_lookup = first_dns_lookup.or(dns_lookup);

        let is_https = validated_url.scheme().eq_ignore_ascii_case("https");

        // Node `HttpMonitorRequest.getTlsOptionsForHop`:
        // - `allowSelfSignedCertificates` applies only on hops matching the monitor's own hostname.
        // - Client certificate identity is sent only until the first cross-origin redirect.
        let hop_allow_self_signed = config.allow_self_signed_certificates
            && initial_parsed_url
                .as_ref()
                .is_some_and(|orig| same_hostname(orig, &validated_url));
        let hop_client_identity = if hop.include_client_identity {
            parsed_client_identity
        } else {
            None
        };
        let record_peer_cert =
            config.check_certificate_revocation && is_https && !hop_allow_self_signed;

        let recorded_cert: Arc<Mutex<Option<RecordedHopCert>>> = Arc::new(Mutex::new(None));
        let clock = ConnectClock::default();
        let tls = HopTls {
            allow_self_signed: hop_allow_self_signed,
            client_identity: hop_client_identity,
            clock: clock.clone(),
            recorded_cert: record_peer_cert.then(|| Arc::clone(&recorded_cert)),
            ask_for_ocsp: record_peer_cert && !gives_unreadable_ocsp,
        };
        let tls_connector = tls.ou_connector(&config.trusted_cas).map_err(|err| {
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
        let send_start = Instant::now();
        let sent = tokio::time::timeout(
            remaining,
            given_up_after(
                remaining,
                send_monitor_http_hop(
                    config,
                    &validated_url,
                    &resolved_ips,
                    &hop,
                    &tls_connector,
                    &clock,
                    attempt_deadline,
                ),
            ),
        )
        .await
        .map_err(|_| attempt_timeout_failure())?;
        let HopResponse {
            status,
            headers: mut resp_headers,
            body: resp_body,
        } = match sent {
            Ok(resp) => resp,
            Err(HopError::UnreadableOcsp) if !gives_unreadable_ocsp => {
                gives_unreadable_ocsp = true;
                continue;
            }
            Err(HopError::UnreadableOcsp) => {
                return Err(AttemptFailure {
                    phase: RequestFailedPhase::TlsHandshake,
                    error_code: Some("TLS_ERROR".to_string()),
                    failure_cause: handshake_words(&TlsError::UnreadableOcsp),
                    error_description: DESC_TLS_HANDSHAKE_FAILED.to_string(),
                    raw_error_message: Some(TlsError::UnreadableOcsp.to_string()),
                    is_timeout: false,
                    refusal: None,
                });
            }
            Err(HopError::Failed(failure)) => {
                // Website HEAD-to-GET fallback on connection/protocol errors (#21659):
                // servers and firewalls that close, reset, or send garbage on HEAD still
                // answer GET, matching Node's `WebsiteMonitor.ts`.
                let can_fallback_head_error = config.fallback_head_to_get
                    && !config.is_api_monitor
                    && hop.method == Method::HEAD
                    && failure.refusal.is_none()
                    && failure.phase != RequestFailedPhase::CertificateError
                    && failure.error_code.as_deref() != Some("ECONNREFUSED")
                    && remaining_attempt_budget(attempt_deadline).is_ok();
                if can_fallback_head_error {
                    overall_start = Instant::now();
                    hop = RedirectStepState {
                        url: initial_url_str.clone(),
                        method: Method::GET,
                        headers: initial_headers.clone(),
                        body: initial_body.clone(),
                        redirects_followed: 0,
                        include_client_identity: true,
                    };
                    first_dns_lookup = None;
                    first_answer = None;
                    answered_hop_certs.clear();
                    continue;
                }
                return Err(failure);
            }
        };
        if first_answer.is_none() {
            let is_direct = config.proxy.proxy_for(&validated_url).is_none();
            first_answer = Some(FirstAnswer::now(send_start, is_direct.then_some(&clock)));
        }

        if let Some(cert_hop) = recorded_cert.lock().take() {
            answered_hop_certs.push(cert_hop);
        }

        // HEAD-to-GET automatic fallback on any 4xx/5xx (matching WebsiteMonitor.ts & ApiMonitor.ts).
        if config.fallback_head_to_get
            && hop.method == Method::HEAD
            && (400..600).contains(&status.as_u16())
        {
            // Remember 405/501 HEAD refusals for an hour so subsequent checks issue GET directly.
            if HeadRequestRefusals::is_refusal_status(status.as_u16()) {
                if let Some(cache) = config.head_refusals.as_ref() {
                    cache.note(config.monitor_id.as_deref(), &config.url);
                }
            }
            overall_start = Instant::now();
            hop = RedirectStepState {
                url: initial_url_str.clone(),
                method: Method::GET,
                headers: initial_headers.clone(),
                body: initial_body.clone(),
                redirects_followed: 0,
                include_client_identity: true,
            };
            first_dns_lookup = None;
            first_answer = None;
            answered_hop_certs.clear();
            continue;
        }

        if apply_http_redirect(config, &validated_url, status, &resp_headers, &mut hop)? {
            continue;
        }

        let remaining = remaining_attempt_budget(attempt_deadline)?;
        let raw_body = tokio::time::timeout(
            remaining,
            read_and_decompress_hyper_body(
                resp_body,
                &hop.method,
                &mut resp_headers,
                config.max_response_bytes,
            ),
        )
        .await
        .map_err(|_| attempt_timeout_failure())??;
        let ended = Instant::now();
        let total_ms = (ended - overall_start).as_secs_f64() * 1000.0;

        // Check certificate revocation on every answered HTTPS hop (excluding self-signed) after
        // response timing has been recorded, matching HttpMonitorRequest.assertCertificatesNotRevoked.
        check_hop_certificate_revocation(config, &answered_hop_certs, attempt_deadline).await?;

        let header_map = header_texts(&resp_headers)
            .map(|(name, value)| (name, totp.redact_str(&value)))
            .collect();

        let response_body = (hop.method != Method::HEAD)
            .then(|| totp.redact_str(&reported_body(&raw_body, config.is_api_monitor)));

        return Ok(HttpMonitorOutcome {
            is_online: true,
            is_timeout: false,
            response_time_in_ms: total_ms,
            response_code: Some(status.as_u16()),
            response_headers: header_map,
            response_body,
            http_timings: first_answer.map(|first| first.timings(first_dns_lookup, ended)),
            failure_cause: String::new(),
            request_failed_details: None,
            probe_attempts: Vec::new(),
            total_attempts: 1,
            refusal: None,
        });
    }
}

/// An answer's body as the check reports it: its text, and an API's JSON as `JSON.stringify`
/// writes it, the fields in the order of the answer (`WebsiteMonitor.ts`, `ApiMonitor.ts`) and
/// each number the one that the API wrote.
fn reported_body(raw: &[u8], is_api: bool) -> String {
    let text = String::from_utf8_lossy(raw);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let json = is_api.then(|| js_json::compact(text)).flatten();
    json.unwrap_or_else(|| text.to_string())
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
const DESC_HOST_UNREACHABLE: &str = "Host unreachable. The network path to the server could not be found. This may be due to routing issues or the host being offline.";
const DESC_NETWORK_UNREACHABLE: &str = "Network unreachable. There is no route to the network where the server resides. This is typically a routing or connectivity issue.";
const DESC_PROBE_COULD_NOT_CONNECT: &str = "The probe could not open the connection from its own side, so the request was never sent and the server was never contacted. The failure is on the probe, not on the server.";
const DESC_PROBE_COULD_NOT_CONNECT_IPV6: &str = "The probe could not open the IPv6 connection from its own side, so the request was never sent and the server was never contacted. The failure is on the probe, not on the server.";
const DESC_PROBE_CANNOT_SEND_IPV6: &str = "The probe cannot send IPv6 traffic, so the request was never sent and the server was never contacted. The failure is on the probe, not on the server.";
const DESC_NO_IPV6_ROUTE: &str = "There was no IPv6 route to the server. Most likely the probe has no IPv6 route rather than the server being down.";

#[cfg(test)]
mod tests;
