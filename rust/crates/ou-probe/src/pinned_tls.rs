//! Shared verified HTTPS/HTTP/1.1 keep-alive transport with SSRF-checked DNS IP pinning,
//! optional SHA-256 certificate fingerprint pinning (single or multi-fingerprint), optional
//! peer-certificate observer callback, and bounded response reads.
//!
//! Used by the probe's agentless infrastructure collectors (`vmware`, `xcp_ng`, `openstack`,
//! `host`, and `storage_array`) so certificate validation, SSRF IP filtering, and HTTP/1.1
//! keep-alive connection management live in a single audited module.

use crate::monitors::ssl::parse_x509_der;
use crate::trusted_ca::TrustedCas;
use bytes::Bytes;
use chrono::SecondsFormat;
use http::header::{HeaderName, HeaderValue};
use http::{Method, Request};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1::{self, SendRequest};
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as RustlsError, RootCertStore, SignatureScheme,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq as _;
use tokio::net::TcpStream;
use tokio::sync::Mutex as AsyncMutex;
use tokio_rustls::TlsConnector;

#[cfg(test)]
#[path = "pinned_tls_coverage_tests.rs"]
mod coverage_tests;

const FORBIDDEN_HOST_NAMES: &[&str] = &[
    "localhost",
    "localhost.localdomain",
    "ip6-localhost",
    "ip6-loopback",
    "metadata",
    "metadata.google.internal",
    "metadata.goog",
    "instance-data",
    "instance-data.ec2.internal",
];

/// Peer X.509 certificate details captured on trust decisions and observer callbacks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentedCertificate {
    /// SHA-256 of the DER certificate as 32 uppercase colon-separated hex pairs.
    pub fingerprint256: String,
    /// Subject distinguished name (`CN=..., OU=..., O=..., L=..., ST=..., C=...`).
    pub subject: String,
    /// Issuer distinguished name / summary.
    pub issuer: String,
    /// ISO-8601 UTC validity start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<String>,
    /// ISO-8601 UTC validity end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
    /// Comma-separated Subject Alternative Names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_alt_name: Option<String>,
    /// True when subject and issuer match.
    pub is_self_signed: bool,
    /// TLS verification error message when untrusted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_error: Option<String>,
}

/// Callback invoked whenever a peer certificate is presented during a TLS handshake,
/// before the trust verdict is applied (used by OpenStack for certificate expiry tracking).
pub type CertificateObserver = Arc<dyn Fn(&PresentedCertificate) + Send + Sync>;

/// Certificate trust policy for [`TransportScheme::Https`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinPolicy {
    /// Require the peer certificate to chain to WebPKI roots or configured [`TrustedCas`]
    /// and match the target hostname/IP.
    WebPkiOnly,
    /// Require the peer certificate's SHA-256 fingerprint to match at least one of these
    /// pinned fingerprints (even a publicly signed certificate with a different fingerprint
    /// is refused as [`CertRejection::Changed`]).
    PinnedFingerprints(Vec<String>),
}

impl PinPolicy {
    /// Builds a [`PinPolicy`] from an optional single fingerprint (blank/empty becomes `WebPkiOnly`).
    pub fn from_optional(fingerprint: Option<String>) -> Self {
        match fingerprint.map(|s| s.trim().to_string()) {
            Some(fp) if !fp.is_empty() => Self::PinnedFingerprints(vec![fp]),
            _ => Self::WebPkiOnly,
        }
    }

    /// Builds a [`PinPolicy`] from a list of fingerprints (empty after trimming becomes `WebPkiOnly`).
    pub fn from_list(fingerprints: Vec<String>) -> Self {
        let cleaned: Vec<String> = fingerprints
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if cleaned.is_empty() {
            Self::WebPkiOnly
        } else {
            Self::PinnedFingerprints(cleaned)
        }
    }
}

/// Certificate rejection detail captured during TLS verification.
#[derive(Debug, Clone)]
pub enum CertRejection {
    /// No fingerprint pin was configured and WebPKI/CA verification failed (or cert was empty).
    Untrusted {
        /// Captured peer certificate metadata.
        cert: Box<PresentedCertificate>,
        /// Underlying verification error text.
        reason: String,
    },
    /// One or more pinned fingerprints were configured and the peer cert did not match any.
    Changed {
        /// Captured peer certificate metadata.
        cert: Box<PresentedCertificate>,
        /// Normalized (or raw trimmed) expected fingerprints.
        expected_fingerprints: Vec<String>,
    },
}

/// Scheme configuration for [`PinnedHttpClient`].
#[derive(Clone)]
pub enum TransportScheme {
    /// Verified TLS 1.2+ with WebPKI + [`TrustedCas`] and optional SHA-256 pinning.
    Https {
        /// WebPKI-only or explicit SHA-256 fingerprint pin list.
        pin_policy: PinPolicy,
        /// Additional CA certificates trusted alongside Mozilla WebPKI roots.
        trusted_cas: TrustedCas,
        /// Optional callback invoked with every presented certificate before rejection.
        on_certificate: Option<CertificateObserver>,
    },
    /// Plain HTTP/1.1 (for explicitly configured HTTP WinRM or tokenless Swift `/recon`).
    PlainHttp,
}

impl fmt::Debug for TransportScheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Https {
                pin_policy,
                on_certificate,
                ..
            } => f
                .debug_struct("TransportScheme::Https")
                .field("pin_policy", pin_policy)
                .field("has_observer", &on_certificate.is_some())
                .finish(),
            Self::PlainHttp => f.write_str("TransportScheme::PlainHttp"),
        }
    }
}

/// Configuration for [`PinnedHttpClient`].
#[derive(Debug, Clone)]
pub struct PinnedHttpConfig {
    /// Clean target hostname, IPv4 literal, or bracketless IPv6 literal.
    pub host: String,
    /// Target TCP port.
    pub port: u16,
    /// SSRF-validated IP addresses to dial in order.
    pub pinned_addresses: Vec<IpAddr>,
    /// HTTPS (verified/pinned) or plain HTTP mode.
    pub scheme: TransportScheme,
    /// Per-address TCP/TLS connect timeout.
    pub connect_timeout: Duration,
    /// Default per-request deadline (may be overridden per [`PinnedHttpRequest`]).
    pub default_request_timeout: Duration,
    /// Maximum allowed response body size in bytes.
    pub max_response_bytes: usize,
    /// Whether to include `Accept-Encoding: identity` if absent.
    pub send_accept_encoding_identity: bool,
    /// Whether to include `Connection: keep-alive` if absent.
    pub send_connection_keep_alive: bool,
}

/// Low-level HTTP/1.1 request sent through [`PinnedHttpClient`].
#[derive(Debug, Clone)]
pub struct PinnedHttpRequest {
    /// HTTP method (`"GET"`, `"POST"`, etc.).
    pub method: String,
    /// Request path (and optional query string), e.g. `"/sdk"` or `"/v3/auth/tokens"`.
    pub path: String,
    /// Request headers.
    pub headers: BTreeMap<String, String>,
    /// Optional UTF-8 request body.
    pub body: Option<String>,
    /// Optional per-request timeout overriding [`PinnedHttpConfig::default_request_timeout`].
    pub timeout_override: Option<Duration>,
}

/// Low-level HTTP/1.1 response returned by [`PinnedHttpClient`].
#[derive(Debug, Clone)]
pub struct PinnedHttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Lowercase header names mapped to all header values.
    pub headers: BTreeMap<String, Vec<String>>,
    /// UTF-8 (lossy) response body.
    pub body: String,
}

/// Structured DNS / SSRF validation error from [`resolve_pinned_addresses`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveAddressError {
    /// Target host was empty after trimming.
    EmptyHost,
    /// Target host or one of its resolved IPs is loopback, link-local, metadata, or reserved.
    ForbiddenAddress {
        /// Cleaned host string.
        host: String,
        /// Specific forbidden IP if known.
        ip: Option<IpAddr>,
    },
    /// DNS resolution failed or returned zero addresses.
    NotFound {
        /// Cleaned host string.
        host: String,
        /// POSIX-style code (`"ENOTFOUND"` or `"EAI_NODATA"`).
        code: &'static str,
        /// Underlying OS detail.
        detail: String,
    },
    /// DNS lookup exceeded the configured timeout.
    TimedOut {
        /// Cleaned host string.
        host: String,
    },
}

/// Structured transport error from [`PinnedHttpClient::send`].
#[derive(Debug, Clone)]
pub enum PinnedHttpError {
    /// Peer TLS certificate failed trust or fingerprint pinning checks.
    CertificateRejected(CertRejection),
    /// TCP connection refused (`ECONNREFUSED`).
    ConnectionRefused {
        /// Target host.
        host: String,
        /// Target port.
        port: u16,
        /// OS detail.
        detail: String,
    },
    /// TCP or TLS connect timed out.
    ConnectTimedOut {
        /// Target host.
        host: String,
        /// Target port.
        port: u16,
        /// Timeout duration elapsed.
        timeout: Duration,
    },
    /// Other socket / HTTP/1.1 framing failure.
    ConnectionFailed {
        /// POSIX-style code (`"ECONNRESET"`, `"EPIPE"`, `"EHOSTUNREACH"`, `"EADDRNOTAVAIL"`, ...).
        code: &'static str,
        /// Target host.
        host: String,
        /// Target port.
        port: u16,
        /// Underlying detail.
        detail: String,
    },
    /// Non-certificate TLS handshake or configuration failure.
    TlsFailed {
        /// Target host.
        host: String,
        /// Target port.
        port: u16,
        /// Underlying detail.
        detail: String,
    },
    /// Caller passed an invalid HTTP method, header, or URI.
    InvalidRequest(String),
    /// Request or response body exceeded its deadline.
    RequestTimedOut {
        /// Target host.
        host: String,
        /// Target port.
        port: u16,
        /// Request path.
        path: String,
        /// Timeout duration elapsed.
        timeout: Duration,
    },
    /// Response body exceeded [`PinnedHttpConfig::max_response_bytes`].
    ResponseTooLarge {
        /// Target host.
        host: String,
        /// Target port.
        port: u16,
        /// Request path.
        path: String,
        /// Byte ceiling exceeded.
        max_bytes: usize,
    },
}

/// Returns `true` if `host_input` is loopback, unspecified, link-local, or cloud metadata.
/// Permits RFC1918 / RFC4193 private LAN hosts.
pub fn is_forbidden_collector_host(host_input: &str) -> bool {
    let mut host = host_input.trim().to_ascii_lowercase();
    if host.starts_with('[') && host.ends_with(']') {
        host = host[1..host.len() - 1].to_string();
    }
    if host.ends_with('.') {
        host.pop();
    }
    if host.is_empty() {
        return true;
    }
    if FORBIDDEN_HOST_NAMES.contains(&host.as_str()) || host.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_forbidden_collector_ip(ip);
    }
    false
}

/// Returns `true` if `ip` belongs to a forbidden tier (loopback, unspecified, link-local,
/// cloud metadata `169.254.0.0/16`, `100.100.100.200`, `fd00:ec2::254`, multicast, or
/// reserved/broadcast `>= 224.0.0.0`). Permits RFC1918 / RFC4193 private LAN addresses.
pub fn is_forbidden_collector_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => is_forbidden_ipv6(v6),
    }
}

fn is_forbidden_ipv4(v4: Ipv4Addr) -> bool {
    let [a, b, c, d] = v4.octets();
    a == 0
        || a == 127
        || (a == 169 && b == 254)
        || (a == 100 && b == 100 && c == 100 && d == 200)
        || a >= 224
}

fn is_forbidden_ipv6(v6: Ipv6Addr) -> bool {
    if v6.is_unspecified() || v6.is_loopback() || v6.is_multicast() {
        return true;
    }
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_forbidden_ipv4(mapped);
    }
    let segs = v6.segments();
    // fe80::/10 link-local
    if (segs[0] & 0xffc0) == 0xfe80 {
        return true;
    }
    // fd00:ec2::254 (AWS IPv6 IMDS)
    segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254]
}

/// Normalizes a SHA-256 certificate fingerprint into 32 uppercase hex pairs separated by `:`.
pub fn normalize_certificate_fingerprint(input: &str) -> Option<String> {
    let mut trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    let after_algo = if lower.starts_with("sha-256") {
        Some(&trimmed[7..])
    } else if lower.starts_with("sha256") {
        Some(&trimmed[6..])
    } else {
        None
    };
    if let Some(rest) = after_algo {
        let rest = rest.trim_start();
        let rest_lower = rest.to_ascii_lowercase();
        let rest = if rest_lower.starts_with("fingerprint") {
            rest[11..].trim_start()
        } else {
            rest
        };
        trimmed = rest.trim_start_matches([':', '=']).trim_start();
    }

    let hex_only: String = trimmed
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | ' ' | '\t' | '\r' | '\n'))
        .collect();
    if hex_only.len() != 64 || !hex_only.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }

    let upper = hex_only.to_ascii_uppercase();
    let mut out = String::with_capacity(64 + 31);
    for (idx, chunk) in upper.as_bytes().chunks(2).enumerate() {
        if idx > 0 {
            out.push(':');
        }
        out.push(chunk[0] as char);
        out.push(chunk[1] as char);
    }
    Some(out)
}

/// Constant-time comparison of two optional SHA-256 certificate fingerprints.
pub fn fingerprints_equal(first: Option<&str>, second: Option<&str>) -> bool {
    let (Some(a), Some(b)) = (
        first.and_then(normalize_certificate_fingerprint),
        second.and_then(normalize_certificate_fingerprint),
    ) else {
        return false;
    };
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

/// Computes the canonical uppercase colon-separated SHA-256 fingerprint of raw DER bytes.
pub fn sha256_fingerprint_der(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Formats a DER-encoded X.509 certificate into [`PresentedCertificate`].
pub fn describe_der_certificate(
    der: &[u8],
    verification_error: Option<&str>,
) -> PresentedCertificate {
    let fallback_fp = sha256_fingerprint_der(der);
    match parse_x509_der(der) {
        Ok(parsed) => {
            let mut subject_parts = Vec::new();
            if let Some(cn) = parsed.common_name.as_deref() {
                subject_parts.push(format!("CN={cn}"));
            }
            if let Some(ou) = parsed.organizational_unit.as_deref() {
                subject_parts.push(format!("OU={ou}"));
            }
            if let Some(o) = parsed.organization.as_deref() {
                subject_parts.push(format!("O={o}"));
            }
            if let Some(l) = parsed.locality.as_deref() {
                subject_parts.push(format!("L={l}"));
            }
            if let Some(st) = parsed.state.as_deref() {
                subject_parts.push(format!("ST={st}"));
            }
            if let Some(c) = parsed.country.as_deref() {
                subject_parts.push(format!("C={c}"));
            }
            let subject = subject_parts.join(", ");
            let issuer = if parsed.is_self_signed && !subject.is_empty() {
                subject.clone()
            } else {
                parsed.issuer.unwrap_or_default()
            };
            let valid_from = parsed
                .created_at
                .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true));
            let valid_to = parsed
                .expires_at
                .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true));
            let subject_alt_name = if parsed.subject_alt_names.is_empty() {
                None
            } else {
                Some(parsed.subject_alt_names.join(", "))
            };
            let fingerprint256 =
                normalize_certificate_fingerprint(&parsed.fingerprint256).unwrap_or(fallback_fp);

            PresentedCertificate {
                fingerprint256,
                subject,
                issuer,
                valid_from,
                valid_to,
                subject_alt_name,
                is_self_signed: parsed.is_self_signed,
                verification_error: verification_error.map(ToString::to_string),
            }
        }
        Err(_) => PresentedCertificate {
            fingerprint256: fallback_fp,
            subject: String::new(),
            issuer: String::new(),
            valid_from: None,
            valid_to: None,
            subject_alt_name: None,
            is_self_signed: false,
            verification_error: verification_error.map(ToString::to_string),
        },
    }
}

/// Resolves `host:port` via DNS and enforces collector SSRF rules (allowing RFC1918/ULA
/// private LAN addresses while refusing loopback, link-local, metadata, and reserved ranges).
pub async fn resolve_pinned_addresses(
    host: &str,
    port: u16,
    timeout: Option<Duration>,
) -> Result<Vec<IpAddr>, ResolveAddressError> {
    let clean = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    if clean.is_empty() {
        return Err(ResolveAddressError::EmptyHost);
    }

    if let Ok(ip) = clean.parse::<IpAddr>() {
        if is_forbidden_collector_ip(ip) {
            return Err(ResolveAddressError::ForbiddenAddress {
                host: clean.to_string(),
                ip: Some(ip),
            });
        }
        return Ok(vec![ip]);
    }

    if is_forbidden_collector_host(clean) {
        return Err(ResolveAddressError::ForbiddenAddress {
            host: clean.to_string(),
            ip: None,
        });
    }

    let lookup_fut = tokio::net::lookup_host((clean, port));
    let lookup_res = match timeout {
        Some(limit) => tokio::time::timeout(limit, lookup_fut).await.map_err(|_| {
            ResolveAddressError::TimedOut {
                host: clean.to_string(),
            }
        })?,
        None => lookup_fut.await,
    };
    let lookup = lookup_res.map_err(|err| ResolveAddressError::NotFound {
        host: clean.to_string(),
        code: "ENOTFOUND",
        detail: err.to_string(),
    })?;

    let mut addresses: Vec<IpAddr> = Vec::new();
    for sock in lookup {
        let ip = sock.ip();
        if is_forbidden_collector_ip(ip) {
            return Err(ResolveAddressError::ForbiddenAddress {
                host: clean.to_string(),
                ip: Some(ip),
            });
        }
        if !addresses.contains(&ip) {
            addresses.push(ip);
        }
    }

    if addresses.is_empty() {
        return Err(ResolveAddressError::NotFound {
            host: clean.to_string(),
            code: "EAI_NODATA",
            detail: "no addresses returned".to_string(),
        });
    }
    Ok(addresses)
}

/// Evaluates whether a peer certificate is acceptable under `pin_policy`, invoking `observer`
/// (if provided) before returning any rejection so callers can track certificate expiry.
pub fn judge_peer_certificate(
    der: &[u8],
    authorized: bool,
    authorization_error: Option<&str>,
    pin_policy: &PinPolicy,
    observer: Option<&CertificateObserver>,
) -> Result<(), CertRejection> {
    if der.is_empty() {
        let reason = authorization_error.unwrap_or("no certificate").to_string();
        return Err(CertRejection::Untrusted {
            cert: Box::new(PresentedCertificate {
                fingerprint256: String::new(),
                subject: String::new(),
                issuer: String::new(),
                valid_from: None,
                valid_to: None,
                subject_alt_name: None,
                is_self_signed: false,
                verification_error: Some(reason.clone()),
            }),
            reason,
        });
    }

    let presented =
        describe_der_certificate(der, (!authorized).then_some(authorization_error).flatten());
    if let Some(obs) = observer {
        obs(&presented);
    }

    match pin_policy {
        PinPolicy::PinnedFingerprints(expected) => {
            if expected
                .iter()
                .any(|fp| fingerprints_equal(Some(fp), Some(&presented.fingerprint256)))
            {
                return Ok(());
            }
            let expected_fingerprints = expected
                .iter()
                .map(|fp| {
                    normalize_certificate_fingerprint(fp).unwrap_or_else(|| fp.trim().to_string())
                })
                .collect();
            Err(CertRejection::Changed {
                cert: Box::new(presented),
                expected_fingerprints,
            })
        }
        PinPolicy::WebPkiOnly => {
            if authorized {
                Ok(())
            } else {
                Err(CertRejection::Untrusted {
                    cert: Box::new(presented),
                    reason: authorization_error
                        .unwrap_or("verification failed")
                        .to_string(),
                })
            }
        }
    }
}

struct PinnedTlsVerifier {
    pin_policy: PinPolicy,
    strict: Arc<WebPkiServerVerifier>,
    provider: Arc<rustls::crypto::CryptoProvider>,
    observer: Option<CertificateObserver>,
    verdict_error: Arc<Mutex<Option<CertRejection>>>,
}

impl fmt::Debug for PinnedTlsVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedTlsVerifier")
            .field("pin_policy", &self.pin_policy)
            .field("has_observer", &self.observer.is_some())
            .finish()
    }
}

impl ServerCertVerifier for PinnedTlsVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let strict_res = self.strict.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        );
        let (authorized, auth_err) = match &strict_res {
            Ok(_) => (true, None),
            Err(err) => (false, Some(err.to_string())),
        };
        match judge_peer_certificate(
            end_entity.as_ref(),
            authorized,
            auth_err.as_deref(),
            &self.pin_policy,
            self.observer.as_ref(),
        ) {
            Ok(()) => Ok(ServerCertVerified::assertion()),
            Err(rejection) => {
                *self.verdict_error.lock() = Some(rejection);
                Err(RustlsError::General(
                    "peer certificate rejected by probe pinned-TLS verifier".to_string(),
                ))
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Verified HTTPS or plain HTTP/1.1 keep-alive client pinned to SSRF-validated IP addresses.
pub struct PinnedHttpClient {
    config: PinnedHttpConfig,
    sender: AsyncMutex<Option<SendRequest<Full<Bytes>>>>,
}

impl fmt::Debug for PinnedHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedHttpClient")
            .field("config", &self.config)
            .finish()
    }
}

struct TlsHandshakeContext {
    connector: TlsConnector,
    server_name: ServerName<'static>,
    verdict_error: Arc<Mutex<Option<CertRejection>>>,
}

impl PinnedHttpClient {
    /// Creates a new keep-alive client with the given [`PinnedHttpConfig`].
    pub fn new(config: PinnedHttpConfig) -> Self {
        Self {
            config,
            sender: AsyncMutex::new(None),
        }
    }

    /// Sends one HTTP/1.1 request, reusing an open keep-alive connection when available and
    /// retrying once on a stale keep-alive reset before failing.
    pub async fn send(
        &self,
        request: &PinnedHttpRequest,
    ) -> Result<PinnedHttpResponse, PinnedHttpError> {
        let mut guard = self.sender.lock().await;
        if let Some(existing) = guard.as_mut() {
            if !existing.is_closed() {
                match self.send_once(existing, request).await {
                    Ok(resp) => return Ok(resp),
                    Err(PinnedHttpError::ConnectionFailed { .. }) => {
                        *guard = None;
                    }
                    Err(err) => {
                        // Drop potentially half-drained stream on timeout/oversize.
                        *guard = None;
                        return Err(err);
                    }
                }
            } else {
                *guard = None;
            }
        }

        let mut fresh = self.open_sender().await?;
        let res = self.send_once(&mut fresh, request).await;
        if res.is_ok() && !fresh.is_closed() {
            *guard = Some(fresh);
        }
        res
    }

    fn build_tls_connector(
        &self,
        pin_policy: &PinPolicy,
        trusted_cas: &TrustedCas,
        on_certificate: Option<&CertificateObserver>,
    ) -> Result<TlsHandshakeContext, PinnedHttpError> {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut root_store =
            RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        for cert in trusted_cas.certificates() {
            let _ = root_store.add(cert.clone());
        }
        let strict = WebPkiServerVerifier::builder_with_provider(
            Arc::new(root_store),
            Arc::clone(&provider),
        )
        .build()
        .map_err(|e| PinnedHttpError::TlsFailed {
            host: self.config.host.clone(),
            port: self.config.port,
            detail: e.to_string(),
        })?;

        let verdict_error: Arc<Mutex<Option<CertRejection>>> = Arc::new(Mutex::new(None));
        let verifier = Arc::new(PinnedTlsVerifier {
            pin_policy: pin_policy.clone(),
            strict,
            provider: Arc::clone(&provider),
            observer: on_certificate.cloned(),
            verdict_error: Arc::clone(&verdict_error),
        });
        let mut tls_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| PinnedHttpError::TlsFailed {
                host: self.config.host.clone(),
                port: self.config.port,
                detail: e.to_string(),
            })?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        tls_config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let connector = TlsConnector::from(Arc::new(tls_config));

        let server_name = if let Ok(ip) = self.config.host.parse::<IpAddr>() {
            ServerName::IpAddress(ip.into())
        } else {
            ServerName::try_from(self.config.host.clone()).map_err(|e| {
                PinnedHttpError::TlsFailed {
                    host: self.config.host.clone(),
                    port: self.config.port,
                    detail: e.to_string(),
                }
            })?
        };
        Ok(TlsHandshakeContext {
            connector,
            server_name,
            verdict_error,
        })
    }

    async fn open_sender(&self) -> Result<SendRequest<Full<Bytes>>, PinnedHttpError> {
        let tls_parts = match &self.config.scheme {
            TransportScheme::Https {
                pin_policy,
                trusted_cas,
                on_certificate,
            } => {
                Some(self.build_tls_connector(pin_policy, trusted_cas, on_certificate.as_ref())?)
            }
            TransportScheme::PlainHttp => None,
        };

        let mut last_error: Option<PinnedHttpError> = None;
        for &ip in &self.config.pinned_addresses {
            if let Some(ref tls) = tls_parts {
                *tls.verdict_error.lock() = None;
            }
            let addr = SocketAddr::new(ip, self.config.port);
            let connect_res = tokio::time::timeout(self.config.connect_timeout, async {
                let tcp = TcpStream::connect(addr).await.map_err(|e| {
                    classify_io_error(
                        &self.config.host,
                        self.config.port,
                        self.config.connect_timeout,
                        &e,
                    )
                })?;
                let _ = tcp.set_nodelay(true);
                match &tls_parts {
                    Some(tls_ctx) => {
                        let tls = tls_ctx
                            .connector
                            .connect(tls_ctx.server_name.clone(), tcp)
                            .await
                            .map_err(|e| {
                                if let Some(rejection) = tls_ctx.verdict_error.lock().take() {
                                    return PinnedHttpError::CertificateRejected(rejection);
                                }
                                if e.kind() == ErrorKind::TimedOut {
                                    return PinnedHttpError::ConnectTimedOut {
                                        host: self.config.host.clone(),
                                        port: self.config.port,
                                        timeout: self.config.connect_timeout,
                                    };
                                }
                                PinnedHttpError::TlsFailed {
                                    host: self.config.host.clone(),
                                    port: self.config.port,
                                    detail: e.to_string(),
                                }
                            })?;
                        handshake_http1(tls, &self.config.host, self.config.port).await
                    }
                    None => handshake_http1(tcp, &self.config.host, self.config.port).await,
                }
            })
            .await;

            match connect_res {
                Ok(Ok(sender)) => return Ok(sender),
                Ok(Err(err @ PinnedHttpError::CertificateRejected(_))) => return Err(err),
                Ok(Err(err)) => last_error = Some(err),
                Err(_) => {
                    last_error = Some(PinnedHttpError::ConnectTimedOut {
                        host: self.config.host.clone(),
                        port: self.config.port,
                        timeout: self.config.connect_timeout,
                    });
                }
            }
        }

        Err(
            last_error.unwrap_or_else(|| PinnedHttpError::ConnectionFailed {
                code: "EADDRNOTAVAIL",
                host: self.config.host.clone(),
                port: self.config.port,
                detail: format!("{} has no address to connect to.", self.config.host),
            }),
        )
    }

    fn host_header(&self) -> String {
        let default_port = match self.config.scheme {
            TransportScheme::Https { .. } => 443,
            TransportScheme::PlainHttp => 80,
        };
        let formatted_host = if self.config.host.contains(':') {
            format!("[{}]", self.config.host)
        } else {
            self.config.host.clone()
        };
        if self.config.port == default_port {
            formatted_host
        } else {
            format!("{formatted_host}:{}", self.config.port)
        }
    }

    async fn send_once(
        &self,
        sender: &mut SendRequest<Full<Bytes>>,
        request: &PinnedHttpRequest,
    ) -> Result<PinnedHttpResponse, PinnedHttpError> {
        let method = Method::from_bytes(request.method.as_bytes())
            .map_err(|e| PinnedHttpError::InvalidRequest(e.to_string()))?;
        let uri = if request.path.is_empty() {
            "/"
        } else {
            request.path.as_str()
        };
        let body_bytes = request
            .body
            .as_deref()
            .map(|b| Bytes::copy_from_slice(b.as_bytes()))
            .unwrap_or_default();

        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(http::header::HOST, self.host_header());

        let mut has_content_length = false;
        let mut has_accept_encoding = false;
        let mut has_connection = false;
        for (k, v) in &request.headers {
            if k.eq_ignore_ascii_case("content-length") {
                has_content_length = true;
            } else if k.eq_ignore_ascii_case("accept-encoding") {
                has_accept_encoding = true;
            } else if k.eq_ignore_ascii_case("connection") {
                has_connection = true;
            }
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                builder = builder.header(name, val);
            }
        }
        if request.body.is_some() && !has_content_length {
            builder = builder.header(http::header::CONTENT_LENGTH, body_bytes.len());
        }
        if self.config.send_accept_encoding_identity && !has_accept_encoding {
            builder = builder.header(http::header::ACCEPT_ENCODING, "identity");
        }
        if self.config.send_connection_keep_alive && !has_connection {
            builder = builder.header(http::header::CONNECTION, "keep-alive");
        }

        let http_req = builder
            .body(Full::new(body_bytes))
            .map_err(|e| PinnedHttpError::InvalidRequest(e.to_string()))?;

        let timeout = request
            .timeout_override
            .unwrap_or(self.config.default_request_timeout);
        let max_bytes = self.config.max_response_bytes;
        let host = self.config.host.clone();
        let port = self.config.port;
        let path = request.path.clone();

        tokio::time::timeout(timeout, async {
            let resp = sender.send_request(http_req).await.map_err(|e| {
                PinnedHttpError::ConnectionFailed {
                    code: "ECONNRESET",
                    host: host.clone(),
                    port,
                    detail: e.to_string(),
                }
            })?;
            let status = resp.status().as_u16();
            let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for (k, v) in resp.headers() {
                if let Ok(text) = v.to_str() {
                    headers
                        .entry(k.as_str().to_ascii_lowercase())
                        .or_default()
                        .push(text.to_string());
                }
            }

            let mut body_stream = resp.into_body();
            let mut collected = Vec::new();
            while let Some(frame_res) = body_stream.frame().await {
                let frame = frame_res.map_err(|e| PinnedHttpError::ConnectionFailed {
                    code: "ECONNRESET",
                    host: host.clone(),
                    port,
                    detail: e.to_string(),
                })?;
                if let Some(chunk) = frame.data_ref() {
                    if collected.len().saturating_add(chunk.len()) > max_bytes {
                        return Err(PinnedHttpError::ResponseTooLarge {
                            host: host.clone(),
                            port,
                            path: path.clone(),
                            max_bytes,
                        });
                    }
                    collected.extend_from_slice(chunk);
                }
            }

            Ok(PinnedHttpResponse {
                status,
                headers,
                body: String::from_utf8_lossy(&collected).into_owned(),
            })
        })
        .await
        .map_err(|_| PinnedHttpError::RequestTimedOut {
            host: self.config.host.clone(),
            port: self.config.port,
            path: request.path.clone(),
            timeout,
        })?
    }
}

async fn handshake_http1<S>(
    stream: S,
    host: &str,
    port: u16,
) -> Result<SendRequest<Full<Bytes>>, PinnedHttpError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (sender, conn) = http1::handshake(TokioIo::new(stream)).await.map_err(|e| {
        PinnedHttpError::ConnectionFailed {
            code: "ECONNRESET",
            host: host.to_string(),
            port,
            detail: e.to_string(),
        }
    })?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    Ok(sender)
}

fn classify_io_error(
    host: &str,
    port: u16,
    connect_timeout: Duration,
    err: &std::io::Error,
) -> PinnedHttpError {
    match err.kind() {
        ErrorKind::ConnectionRefused => PinnedHttpError::ConnectionRefused {
            host: host.to_string(),
            port,
            detail: err.to_string(),
        },
        ErrorKind::TimedOut => PinnedHttpError::ConnectTimedOut {
            host: host.to_string(),
            port,
            timeout: connect_timeout,
        },
        ErrorKind::ConnectionReset => PinnedHttpError::ConnectionFailed {
            code: "ECONNRESET",
            host: host.to_string(),
            port,
            detail: err.to_string(),
        },
        ErrorKind::ConnectionAborted => PinnedHttpError::ConnectionFailed {
            code: "ECONNABORTED",
            host: host.to_string(),
            port,
            detail: err.to_string(),
        },
        ErrorKind::BrokenPipe => PinnedHttpError::ConnectionFailed {
            code: "EPIPE",
            host: host.to_string(),
            port,
            detail: err.to_string(),
        },
        ErrorKind::AddrNotAvailable => PinnedHttpError::ConnectionFailed {
            code: "EADDRNOTAVAIL",
            host: host.to_string(),
            port,
            detail: err.to_string(),
        },
        ErrorKind::HostUnreachable => PinnedHttpError::ConnectionFailed {
            code: "EHOSTUNREACH",
            host: host.to_string(),
            port,
            detail: err.to_string(),
        },
        ErrorKind::NetworkUnreachable => PinnedHttpError::ConnectionFailed {
            code: "ENETUNREACH",
            host: host.to_string(),
            port,
            detail: err.to_string(),
        },
        _ => PinnedHttpError::ConnectionFailed {
            code: "ECONNRESET",
            host: host.to_string(),
            port,
            detail: err.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{localhost_leaf, pem_of, self_signed_localhost_leaf, TestCa};
    use axum::routing::get;
    use axum::Router;
    use hyper::server::conn::http1 as hyper_http1;
    use hyper::service::service_fn;
    use rustls::pki_types::PrivateKeyDer;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;
    use tower::ServiceExt as _;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    async fn serve_https(
        app: Router,
        cert_der: Vec<u8>,
        key: PrivateKeyDer<'static>,
    ) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), Box<dyn std::error::Error + Send + Sync>>
    {
        let server_cfg =
            rustls::ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
                .with_safe_default_protocol_versions()?
                .with_no_client_auth()
                .with_single_cert(vec![CertificateDer::from(cert_der)], key)?;
        let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                let app = app.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let svc = service_fn(move |req: http::Request<hyper::body::Incoming>| {
                        let app = app.clone();
                        async move {
                            let (parts, incoming) = req.into_parts();
                            let bytes = incoming
                                .collect()
                                .await
                                .map(|c| c.to_bytes())
                                .unwrap_or_default();
                            let axum_req =
                                http::Request::from_parts(parts, axum::body::Body::from(bytes));
                            app.oneshot(axum_req).await
                        }
                    });
                    let _ = hyper_http1::Builder::new()
                        .serve_connection(TokioIo::new(tls), svc)
                        .await;
                });
            }
        });
        Ok((addr, task))
    }

    fn https_config(
        port: u16,
        pin_policy: PinPolicy,
        trusted_cas: TrustedCas,
        on_certificate: Option<CertificateObserver>,
        max_response_bytes: usize,
    ) -> PinnedHttpConfig {
        PinnedHttpConfig {
            host: "127.0.0.1".to_string(),
            port,
            pinned_addresses: vec![IpAddr::from([127, 0, 0, 1])],
            scheme: TransportScheme::Https {
                pin_policy,
                trusted_cas,
                on_certificate,
            },
            connect_timeout: Duration::from_secs(5),
            default_request_timeout: Duration::from_secs(5),
            max_response_bytes,
            send_accept_encoding_identity: false,
            send_connection_keep_alive: false,
        }
    }

    fn get_req(path: &str) -> PinnedHttpRequest {
        PinnedHttpRequest {
            method: "GET".to_string(),
            path: path.to_string(),
            headers: BTreeMap::new(),
            body: None,
            timeout_override: None,
        }
    }

    #[tokio::test]
    async fn resolve_pinned_addresses_refuses_forbidden_targets_and_allows_private_lans() {
        for forbidden in [
            "",
            "127.0.0.1",
            "::1",
            "169.254.169.254",
            "100.100.100.200",
            "0.0.0.0",
            "224.0.0.1",
            "fd00:ec2::254",
            "::ffff:127.0.0.1",
            "localhost",
            "api.localhost",
            "metadata.google.internal",
        ] {
            assert!(
                resolve_pinned_addresses(forbidden, 443, Some(Duration::from_secs(2)))
                    .await
                    .is_err(),
                "expected refusal for {forbidden:?}"
            );
        }

        for allowed in ["10.20.30.40", "172.16.5.9", "192.168.1.50", "fd12:3456::10"] {
            let ips = resolve_pinned_addresses(allowed, 443, Some(Duration::from_secs(2)))
                .await
                .ok();
            assert_eq!(
                ips.map(|v| v.len()),
                Some(1),
                "expected allow for {allowed}"
            );
        }
    }

    #[tokio::test]
    async fn https_custom_ca_untrusted_capture_single_and_multi_pin_and_observer() -> TestResult {
        let ca = TestCa::new()?;
        let (leaf_der, leaf_key) = localhost_leaf(&ca)?;
        let leaf_fp = sha256_fingerprint_der(&leaf_der);
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_app = Arc::clone(&hits);
        let app = Router::new().route(
            "/ok",
            get(move || {
                let hits = Arc::clone(&hits_for_app);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    "hello-pinned"
                }
            }),
        );
        let (addr, server_task) = serve_https(app, leaf_der.clone(), leaf_key).await?;

        // 1. Without TrustedCas and without pin: rejected as Untrusted, observer STILL notified,
        //    and ZERO HTTP requests reach the server.
        let observed = Arc::new(Mutex::new(Vec::<PresentedCertificate>::new()));
        let obs_clone = Arc::clone(&observed);
        let observer: CertificateObserver = Arc::new(move |cert| {
            obs_clone.lock().push(cert.clone());
        });
        let untrusted_client = PinnedHttpClient::new(https_config(
            addr.port(),
            PinPolicy::WebPkiOnly,
            TrustedCas::default(),
            Some(Arc::clone(&observer)),
            1024 * 1024,
        ));
        let err = untrusted_client.send(&get_req("/ok")).await.err();
        assert!(
            matches!(
                err,
                Some(PinnedHttpError::CertificateRejected(CertRejection::Untrusted { ref cert, .. }))
                    if cert.fingerprint256 == leaf_fp
            ),
            "expected Untrusted with matching fingerprint, got {err:?}"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(observed.lock().len(), 1);
        assert_eq!(observed.lock()[0].fingerprint256, leaf_fp);

        // 2. With TrustedCas containing TestCa: accepted over WebPKI.
        let (cas, unreadable) = TrustedCas::from_pem(&pem_of(&ca.cert));
        assert_eq!(unreadable, 0);
        let ca_client = PinnedHttpClient::new(https_config(
            addr.port(),
            PinPolicy::WebPkiOnly,
            cas.clone(),
            None,
            1024 * 1024,
        ));
        let resp = ca_client
            .send(&get_req("/ok"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, "hello-pinned");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // 3. Even with TrustedCas, a mismatched pin fails as CertificateChanged (zero HTTP bytes).
        let wrong_fp = "00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF";
        let changed_client = PinnedHttpClient::new(https_config(
            addr.port(),
            PinPolicy::from_optional(Some(wrong_fp.to_string())),
            cas,
            None,
            1024 * 1024,
        ));
        let changed_err = changed_client.send(&get_req("/ok")).await.err();
        assert!(
            matches!(
                changed_err,
                Some(PinnedHttpError::CertificateRejected(CertRejection::Changed { ref cert, .. }))
                    if cert.fingerprint256 == leaf_fp
            ),
            "expected Changed even with trusted CA, got {changed_err:?}"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // 4. Multi-pin policy succeeds when ANY pinned fingerprint matches (even without TrustedCas).
        let multi_client = PinnedHttpClient::new(https_config(
            addr.port(),
            PinPolicy::from_list(vec![wrong_fp.to_string(), leaf_fp.clone()]),
            TrustedCas::default(),
            None,
            1024 * 1024,
        ));
        let resp2 = multi_client
            .send(&get_req("/ok"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(resp2.status, 200);
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        server_task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn https_self_signed_pin_match_oversized_response_cap_and_keep_alive_reuse() -> TestResult
    {
        let (cert_der, key) = self_signed_localhost_leaf()?;
        let fp = sha256_fingerprint_der(&cert_der);
        let app = Router::new()
            .route("/small", get(|| async { "small-ok" }))
            .route("/big", get(|| async { "X".repeat(2048) }));
        let (addr, server_task) = serve_https(app, cert_der, key).await?;

        let client = PinnedHttpClient::new(https_config(
            addr.port(),
            PinPolicy::from_optional(Some(fp)),
            TrustedCas::default(),
            None,
            512,
        ));

        // Two sequential keep-alive requests succeed.
        let r1 = client
            .send(&get_req("/small"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        let r2 = client
            .send(&get_req("/small"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(r1.body, "small-ok");
        assert_eq!(r2.body, "small-ok");

        // Response larger than 512 bytes fails as ResponseTooLarge, and client recovers cleanly.
        let too_big = client.send(&get_req("/big")).await.err();
        assert!(
            matches!(
                too_big,
                Some(PinnedHttpError::ResponseTooLarge { max_bytes: 512, .. })
            ),
            "expected ResponseTooLarge, got {too_big:?}"
        );
        let r3 = client
            .send(&get_req("/small"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(r3.body, "small-ok");

        server_task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn plain_http_mode_reconnects_after_idle_close_and_reports_refused() -> TestResult {
        // Server that closes each connection after 1 response, forcing reconnect on request 2.
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_server = Arc::clone(&accepts);
        let server_task = tokio::spawn(async move {
            for idx in 1..=2 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                accepts_server.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                let body = format!("reply-{idx}");
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let client = PinnedHttpClient::new(PinnedHttpConfig {
            host: "127.0.0.1".to_string(),
            port,
            pinned_addresses: vec![IpAddr::from([127, 0, 0, 1])],
            scheme: TransportScheme::PlainHttp,
            connect_timeout: Duration::from_secs(5),
            default_request_timeout: Duration::from_secs(5),
            max_response_bytes: 1024 * 1024,
            send_accept_encoding_identity: true,
            send_connection_keep_alive: true,
        });

        let first = client
            .send(&get_req("/recon/ringmd5"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(first.body, "reply-1");
        // Give the server socket half-close a moment to arrive before request 2 retries cleanly.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let second = client
            .send(&get_req("/recon/ringmd5"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(second.body, "reply-2");
        assert_eq!(accepts.load(Ordering::SeqCst), 2);
        server_task.await?;

        // Closed port returns ConnectionRefused.
        let closed_listener = TcpListener::bind("127.0.0.1:0").await?;
        let dead_port = closed_listener.local_addr()?.port();
        drop(closed_listener);
        let dead_client = PinnedHttpClient::new(PinnedHttpConfig {
            host: "127.0.0.1".to_string(),
            port: dead_port,
            pinned_addresses: vec![IpAddr::from([127, 0, 0, 1])],
            scheme: TransportScheme::PlainHttp,
            connect_timeout: Duration::from_secs(2),
            default_request_timeout: Duration::from_secs(2),
            max_response_bytes: 1024,
            send_accept_encoding_identity: false,
            send_connection_keep_alive: false,
        });
        let refused = dead_client.send(&get_req("/")).await.err();
        assert!(
            matches!(refused, Some(PinnedHttpError::ConnectionRefused { .. })),
            "expected ConnectionRefused, got {refused:?}"
        );
        Ok(())
    }
}
