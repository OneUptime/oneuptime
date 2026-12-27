//! Verified HTTPS/1.1 transport and SSRF-checked DNS resolution for XCP-ng (Xen Orchestra & XAPI)
//! (`packages/Probe/Utils/XcpNg/XcpNgHttp.ts` and `VSphereTls.ts` at `9d77202ce4e`),
//! backed by the shared [`crate::pinned_tls`] transport.

use crate::pinned_tls::{
    self, CertRejection, PinPolicy, PinnedHttpClient, PinnedHttpConfig, PinnedHttpError,
    PinnedHttpRequest, PresentedCertificate, ResolveAddressError, TransportScheme,
};
use crate::trusted_ca::TrustedCas;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::Duration;
use thiserror::Error;

pub use crate::pinned_tls::describe_der_certificate;

/// Default TLS connect timeout (`XCP_NG_CONNECT_TIMEOUT_IN_MS`).
pub const XCP_NG_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default HTTP request timeout (`XCP_NG_REQUEST_TIMEOUT_IN_MS`: 50s).
pub const XCP_NG_REQUEST_TIMEOUT: Duration = Duration::from_secs(50);
/// Per-host `rrd_updates` request timeout (`XCP_NG_RRD_TIMEOUT_IN_MS`: 10s).
pub const XCP_NG_RRD_TIMEOUT: Duration = Duration::from_secs(10);
/// Response body size ceiling (`XCP_NG_MAX_RESPONSE_BYTES`: 64 MiB).
pub const XCP_NG_MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// Formats the XCP-ng collector `User-Agent` header (`XCP_NG_USER_AGENT`).
pub fn xcp_ng_user_agent(probe_version: &str) -> String {
    format!("OneUptime-Probe/{probe_version} (XCP-ng collection)")
}

/// Peer certificate metadata reported on `UntrustedCertificate` / `CertificateChanged`
/// (`XcpNgPresentedCertificate`).
pub type XcpNgPresentedCertificate = PresentedCertificate;

/// Low-level HTTP request sent over [`XcpNgTransport`].
#[derive(Debug, Clone)]
pub struct XcpNgHttpRequest {
    /// `"GET"` or `"POST"`.
    pub method: String,
    /// Path + optional query string (e.g. `"/openmetrics/metrics"`, `"/jsonrpc"`).
    pub path: String,
    /// HTTP headers.
    pub headers: BTreeMap<String, String>,
    /// Optional UTF-8 request body.
    pub body: Option<String>,
}

/// Low-level HTTP response returned by [`XcpNgTransport`].
#[derive(Debug, Clone)]
pub struct XcpNgHttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Lowercase header names mapped to all header values.
    pub headers: BTreeMap<String, Vec<String>>,
    /// UTF-8 response body.
    pub body: String,
}

/// Reads the first value of response header `name` (case-insensitive) (`readHeader`).
pub fn read_header<'a>(response: &'a XcpNgHttpResponse, name: &str) -> &'a str {
    response
        .headers
        .get(&name.to_ascii_lowercase())
        .and_then(|vals| vals.first())
        .map(String::as_str)
        .unwrap_or("")
}

/// Parses a response body as JSON, returning `None` if invalid (`readJsonBody`).
pub fn read_json_body(response: &XcpNgHttpResponse) -> Option<Value> {
    serde_json::from_str::<Value>(&response.body).ok()
}

/// Transport-layer error mapped into exact `XcpNgCollectionErrorCode` variants.
#[derive(Debug, Clone, Error)]
pub enum XcpNgTransportError {
    /// DNS lookup failed.
    #[error("{0}")]
    AddressNotFound(String),
    /// Resolved IP belongs to loopback, link-local, or cloud metadata.
    #[error("{0}")]
    AddressNotAllowed(String),
    /// Peer certificate is untrusted and no fingerprint was pinned.
    #[error("{message}")]
    CertificateUntrusted {
        /// Human-readable message.
        message: String,
        /// Captured peer certificate metadata (boxed to keep Result small).
        cert: Box<XcpNgPresentedCertificate>,
    },
    /// Peer certificate differs from the pinned SHA-256 fingerprint.
    #[error("{message}")]
    CertificateChanged {
        /// Human-readable message.
        message: String,
        /// Captured peer certificate metadata (boxed to keep Result small).
        cert: Box<XcpNgPresentedCertificate>,
    },
    /// TCP connection refused.
    #[error("{0}")]
    ConnectionRefused(String),
    /// TCP or TLS handshake timed out.
    #[error("{0}")]
    ConnectionTimedOut(String),
    /// Other socket error (`EHOSTUNREACH`, `ECONNRESET`, etc.).
    #[error("{message}")]
    ConnectionFailed {
        /// POSIX-style error code label.
        code: &'static str,
        /// Detail message.
        message: String,
    },
    /// TLS handshake failure unrelated to certificate trust.
    #[error("{0}")]
    TlsFailed(String),
    /// Per-request deadline exceeded.
    #[error("{0}")]
    RequestTimedOut(String),
    /// Response exceeded `max_response_bytes`.
    #[error("{0}")]
    ResponseTooLarge(String),
}

/// Pluggable HTTPS transport used by Xen Orchestra and XAPI collectors.
#[async_trait]
pub trait XcpNgTransport: Send + Sync + std::fmt::Debug {
    /// Sends one HTTP request over a verified TLS channel and returns its bounded response.
    async fn send(
        &self,
        request: XcpNgHttpRequest,
    ) -> Result<XcpNgHttpResponse, XcpNgTransportError>;
}

/// Resolves `host:port` via DNS and enforces SSRF rules (`resolveXcpNgAddress`).
pub async fn resolve_xcp_ng_addresses(
    host: &str,
    port: u16,
    what: &str,
) -> Result<Vec<IpAddr>, XcpNgTransportError> {
    pinned_tls::resolve_pinned_addresses(host, port, None)
        .await
        .map_err(|err| match err {
            ResolveAddressError::EmptyHost | ResolveAddressError::ForbiddenAddress { .. } => {
                XcpNgTransportError::AddressNotAllowed(format!(
                    "The probe does not connect to {host}: it is, or resolves to, a loopback, link-local, cloud metadata or other reserved address. Enter the address {what} answers on in your network."
                ))
            }
            ResolveAddressError::NotFound { code, .. } => {
                XcpNgTransportError::AddressNotFound(format!(
                    "The probe cannot find {host} in DNS ({code}). Check the spelling, or use its IP address."
                ))
            }
            ResolveAddressError::TimedOut { .. } => XcpNgTransportError::AddressNotFound(format!(
                "The probe cannot find {host} in DNS (ETIMEDOUT). Check the spelling, or use its IP address."
            )),
        })
}

/// Evaluates a presented peer certificate against WebPKI and optional pinned fingerprint.
#[cfg(test)]
pub fn judge_peer_certificate(
    host: &str,
    der: &[u8],
    authorized: bool,
    authorization_error: Option<&str>,
    trusted_fingerprint: Option<&str>,
) -> Result<(), XcpNgTransportError> {
    let pin_policy = PinPolicy::from_optional(trusted_fingerprint.map(ToString::to_string));
    pinned_tls::judge_peer_certificate(der, authorized, authorization_error, &pin_policy, None)
        .map_err(|rejection| format_cert_rejection(host, rejection))
}

fn format_cert_rejection(host: &str, rejection: CertRejection) -> XcpNgTransportError {
    match rejection {
        CertRejection::Changed {
            cert,
            expected_fingerprints,
        } => {
            let trusted_norm = expected_fingerprints
                .first()
                .map(String::as_str)
                .unwrap_or_default();
            XcpNgTransportError::CertificateChanged {
                message: format!(
                    "{host} presented a different certificate from the one trusted for it (SHA-256 {}, trusted {trusted_norm}). Nothing was sent.",
                    cert.fingerprint256
                ),
                cert,
            }
        }
        CertRejection::Untrusted { cert, reason } => {
            if cert.fingerprint256.is_empty() {
                return XcpNgTransportError::CertificateUntrusted {
                    message: format!("{host} presented no certificate."),
                    cert,
                };
            }
            XcpNgTransportError::CertificateUntrusted {
                message: format!(
                    "{host}'s certificate is not trusted by the probe ({reason}), SHA-256 {}.",
                    cert.fingerprint256
                ),
                cert,
            }
        }
    }
}

fn map_pinned_error(host: &str, err: PinnedHttpError) -> XcpNgTransportError {
    match err {
        PinnedHttpError::CertificateRejected(rejection) => format_cert_rejection(host, rejection),
        PinnedHttpError::ConnectionRefused { host, port, .. } => {
            XcpNgTransportError::ConnectionRefused(format!("{host}:{port} refused the connection"))
        }
        PinnedHttpError::ConnectTimedOut {
            host,
            port,
            timeout,
        } => XcpNgTransportError::ConnectionTimedOut(format!(
            "{host}:{port} did not complete a TLS connection within {} seconds.",
            timeout.as_secs().max(1)
        )),
        PinnedHttpError::ConnectionFailed { code, detail, .. } => {
            XcpNgTransportError::ConnectionFailed {
                code,
                message: detail,
            }
        }
        PinnedHttpError::TlsFailed { host, port, detail } => XcpNgTransportError::TlsFailed(
            format!("The secure connection to {host}:{port} failed: {detail}"),
        ),
        PinnedHttpError::InvalidRequest(message) => XcpNgTransportError::ConnectionFailed {
            code: "EINVAL",
            message,
        },
        PinnedHttpError::RequestTimedOut { path, timeout, .. } => {
            XcpNgTransportError::RequestTimedOut(format!(
                "{path} did not answer within {} seconds.",
                timeout.as_secs().max(1)
            ))
        }
        PinnedHttpError::ResponseTooLarge {
            path, max_bytes, ..
        } => XcpNgTransportError::ResponseTooLarge(format!(
            "{path} exceeded the {max_bytes}-byte response limit."
        )),
    }
}

/// Real verified HTTPS/1.1 transport with keep-alive reuse, SSRF IP pinning, strict certificate
/// pinning / WebPKI verification, per-request timeout, and bounded response size.
pub struct XcpNgHttpTransport {
    host: String,
    port: u16,
    pinned_addresses: Vec<IpAddr>,
    has_pinned_fingerprint: bool,
    inner: PinnedHttpClient,
}

impl std::fmt::Debug for XcpNgHttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XcpNgHttpTransport")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("pinned_addresses", &self.pinned_addresses)
            .field("has_pinned_fingerprint", &self.has_pinned_fingerprint)
            .finish()
    }
}

impl XcpNgHttpTransport {
    /// Creates a new verified HTTPS transport targeting `pinned_addresses`.
    pub fn new(
        host: String,
        port: u16,
        pinned_addresses: Vec<IpAddr>,
        trusted_fingerprint: Option<String>,
        trusted_cas: TrustedCas,
        request_timeout: Option<Duration>,
    ) -> Self {
        let has_pinned_fingerprint = trusted_fingerprint.is_some();
        let inner = PinnedHttpClient::new(PinnedHttpConfig {
            host: host.clone(),
            port,
            pinned_addresses: pinned_addresses.clone(),
            scheme: TransportScheme::Https {
                pin_policy: PinPolicy::from_optional(trusted_fingerprint),
                trusted_cas,
                on_certificate: None,
            },
            connect_timeout: XCP_NG_CONNECT_TIMEOUT,
            default_request_timeout: request_timeout.unwrap_or(XCP_NG_REQUEST_TIMEOUT),
            max_response_bytes: XCP_NG_MAX_RESPONSE_BYTES,
            send_accept_encoding_identity: false,
            send_connection_keep_alive: false,
        });
        Self {
            host,
            port,
            pinned_addresses,
            has_pinned_fingerprint,
            inner,
        }
    }
}

#[async_trait]
impl XcpNgTransport for XcpNgHttpTransport {
    async fn send(
        &self,
        request: XcpNgHttpRequest,
    ) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
        let resp = self
            .inner
            .send(&PinnedHttpRequest {
                method: request.method,
                path: request.path,
                headers: request.headers,
                body: request.body,
                timeout_override: None,
            })
            .await
            .map_err(|err| map_pinned_error(&self.host, err))?;
        Ok(XcpNgHttpResponse {
            status: resp.status,
            headers: resp.headers,
            body: resp.body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pinned_tls::sha256_fingerprint_der;

    #[tokio::test]
    async fn resolve_refuses_loopback_and_metadata_allows_rfc1918() {
        assert!(matches!(
            resolve_xcp_ng_addresses("127.0.0.1", 443, "Xen Orchestra").await,
            Err(XcpNgTransportError::AddressNotAllowed(_))
        ));
        assert!(matches!(
            resolve_xcp_ng_addresses("169.254.169.254", 443, "the pool master").await,
            Err(XcpNgTransportError::AddressNotAllowed(_))
        ));
        let ok = resolve_xcp_ng_addresses("10.20.30.40", 443, "Xen Orchestra").await;
        assert!(ok.is_ok());
    }

    #[test]
    fn judge_peer_certificate_enforces_pin_over_ca_authorization() {
        let fake_der = b"not-a-valid-x509-but-deterministic";
        let fp = sha256_fingerprint_der(fake_der);

        // Exact pin passes even when not WebPKI authorized.
        assert!(
            judge_peer_certificate("xo.lab", fake_der, false, Some("self-signed"), Some(&fp))
                .is_ok()
        );
        // Different pin fails as CertificateChanged even when WebPKI authorized.
        let wrong_pin = "00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF";
        assert!(matches!(
            judge_peer_certificate("xo.lab", fake_der, true, None, Some(wrong_pin)),
            Err(XcpNgTransportError::CertificateChanged { .. })
        ));
    }

    #[test]
    fn map_pinned_error_covers_all_pinned_http_error_variants() {
        let pc = Box::new(PresentedCertificate {
            fingerprint256: "AA:BB".into(),
            subject: "CN=xo".into(),
            issuer: "CN=xo".into(),
            valid_from: None,
            valid_to: None,
            subject_alt_name: None,
            is_self_signed: true,
            verification_error: None,
        });
        for err in [
            PinnedHttpError::CertificateRejected(CertRejection::Untrusted {
                cert: pc.clone(),
                reason: "self-signed".into(),
            }),
            PinnedHttpError::CertificateRejected(CertRejection::Changed {
                cert: pc,
                expected_fingerprints: vec!["00:11".into()],
            }),
            PinnedHttpError::ConnectionRefused {
                host: "xo".into(),
                port: 443,
                detail: "ref".into(),
            },
            PinnedHttpError::ConnectTimedOut {
                host: "xo".into(),
                port: 443,
                timeout: Duration::from_secs(5),
            },
            PinnedHttpError::ConnectionFailed {
                code: "ECONNRESET",
                host: "xo".into(),
                port: 443,
                detail: "rst".into(),
            },
            PinnedHttpError::TlsFailed {
                host: "xo".into(),
                port: 443,
                detail: "tls".into(),
            },
            PinnedHttpError::InvalidRequest("bad".into()),
            PinnedHttpError::RequestTimedOut {
                host: "xo".into(),
                port: 443,
                path: "/".into(),
                timeout: Duration::from_secs(5),
            },
            PinnedHttpError::ResponseTooLarge {
                host: "xo".into(),
                port: 443,
                path: "/".into(),
                max_bytes: 1024,
            },
        ] {
            let mapped = map_pinned_error("xo", err);
            assert!(!format!("{mapped}").is_empty());
        }
    }
}
