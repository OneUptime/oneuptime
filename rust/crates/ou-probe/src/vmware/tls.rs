//! Verified TLS transport and SSRF-checked DNS resolution for vSphere SOAP API
//! (`packages/Probe/Utils/VMware/VSphereTls.ts` and `VSphereHttp.ts` at `9d77202ce4e`),
//! backed by the shared [`crate::pinned_tls`] transport.

use crate::pinned_tls::{
    self, CertRejection, PinPolicy, PinnedHttpClient, PinnedHttpConfig, PinnedHttpError,
    PinnedHttpRequest, PresentedCertificate, ResolveAddressError, TransportScheme,
};
use crate::trusted_ca::TrustedCas;
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::Duration;
use thiserror::Error;

pub use crate::pinned_tls::describe_der_certificate;

/// Default TLS connect timeout (`VSPHERE_CONNECT_TIMEOUT_IN_MS`).
pub const VSPHERE_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default per-request SOAP timeout (`VSPHERE_REQUEST_TIMEOUT_IN_MS`).
pub const VSPHERE_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Maximum SOAP response size in bytes (`VSPHERE_MAX_RESPONSE_BYTES`: 64 MiB).
pub const VSPHERE_MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// Peer certificate details reported on `UntrustedCertificate` / `CertificateChanged`
/// (`VMwarePresentedCertificate`).
pub type VMwarePresentedCertificate = PresentedCertificate;

/// Low-level request sent over [`VSphereTransport`].
#[derive(Debug, Clone)]
pub struct VSphereHttpRequest {
    /// `"GET"` or `"POST"`.
    pub method: String,
    /// Request path (e.g. `"/sdk"`, `"/sdk/vimServiceVersions.xml"`, `"/vsanHealth"`).
    pub path: String,
    /// HTTP headers.
    pub headers: BTreeMap<String, String>,
    /// Optional UTF-8 XML request body.
    pub body: Option<String>,
}

/// Low-level response returned by [`VSphereTransport`].
#[derive(Debug, Clone)]
pub struct VSphereHttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Lowercase header names mapped to all header values.
    pub headers: BTreeMap<String, Vec<String>>,
    /// UTF-8 response body.
    pub body: String,
}

/// Transport-layer error classified into exact `VMwareCollectionErrorCode` values.
#[derive(Debug, Clone, Error)]
pub enum VSphereTransportError {
    /// DNS lookup failed.
    #[error("{0}")]
    AddressNotFound(String),
    /// Resolved IP belongs to loopback, link-local, or cloud metadata.
    #[error("{0}")]
    AddressNotAllowed(String),
    /// Peer certificate is not trusted and no fingerprint was pinned.
    #[error("{message}")]
    CertificateUntrusted {
        /// Human-readable error message.
        message: String,
        /// Captured peer certificate metadata.
        cert: Box<VMwarePresentedCertificate>,
    },
    /// Peer certificate does not match the pinned fingerprint.
    #[error("{message}")]
    CertificateChanged {
        /// Human-readable error message.
        message: String,
        /// Captured peer certificate metadata.
        cert: Box<VMwarePresentedCertificate>,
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
    /// TLS protocol / handshake failure unrelated to certificate trust.
    #[error("{0}")]
    TlsFailed(String),
    /// Individual HTTP request exceeded its deadline.
    #[error("{0}")]
    RequestTimedOut(String),
    /// Response exceeded `max_response_bytes`.
    #[error("{0}")]
    ResponseTooLarge(String),
}

/// Pluggable HTTPS/SOAP transport for [`crate::vmware::soap::VSphereSoapClient`].
#[async_trait]
pub trait VSphereTransport: Send + Sync + std::fmt::Debug {
    /// Sends one HTTP request to vSphere and reads its bounded UTF-8 response.
    async fn send(
        &self,
        request: VSphereHttpRequest,
    ) -> Result<VSphereHttpResponse, VSphereTransportError>;
}

/// Resolves `host:port` via DNS and enforces SSRF protection (`resolveVCenterAddress`).
pub async fn resolve_vcenter_addresses(
    host: &str,
    port: u16,
) -> Result<Vec<IpAddr>, VSphereTransportError> {
    pinned_tls::resolve_pinned_addresses(host, port, None)
        .await
        .map_err(|err| match err {
            ResolveAddressError::EmptyHost | ResolveAddressError::ForbiddenAddress { .. } => {
                VSphereTransportError::AddressNotAllowed(format!(
                    "The probe does not connect to {host}: it is, or resolves to, a loopback, link-local, cloud metadata or other reserved address. Enter the address vCenter answers on in your network."
                ))
            }
            ResolveAddressError::NotFound { code, .. } => {
                VSphereTransportError::AddressNotFound(format!(
                    "The probe cannot find {host} in DNS ({code}). Check the spelling, or use vCenter's IP address."
                ))
            }
            ResolveAddressError::TimedOut { .. } => VSphereTransportError::AddressNotFound(format!(
                "The probe cannot find {host} in DNS (ETIMEDOUT). Check the spelling, or use vCenter's IP address."
            )),
        })
}

/// Evaluates whether a peer certificate is acceptable (`judgePeerCertificate` in `VSphereTls.ts`).
pub fn judge_peer_certificate(
    host: &str,
    der: &[u8],
    authorized: bool,
    authorization_error: Option<&str>,
    trusted_fingerprint: Option<&str>,
) -> Result<(), VSphereTransportError> {
    let pin_policy = PinPolicy::from_optional(trusted_fingerprint.map(ToString::to_string));
    pinned_tls::judge_peer_certificate(der, authorized, authorization_error, &pin_policy, None)
        .map_err(|rejection| format_cert_rejection(host, rejection))
}

fn format_cert_rejection(host: &str, rejection: CertRejection) -> VSphereTransportError {
    match rejection {
        CertRejection::Changed {
            cert,
            expected_fingerprints,
        } => {
            let trusted_norm = expected_fingerprints
                .first()
                .map(String::as_str)
                .unwrap_or_default();
            VSphereTransportError::CertificateChanged {
                message: format!(
                    "{host} presented a different certificate from the one trusted for it (SHA-256 {}, trusted {trusted_norm}). Nothing was sent. If vCenter's certificate was renewed, check the new fingerprint and trust it.",
                    cert.fingerprint256
                ),
                cert,
            }
        }
        CertRejection::Untrusted { cert, reason } => {
            if cert.fingerprint256.is_empty() {
                return VSphereTransportError::CertificateUntrusted {
                    message: format!("{host} presented no certificate."),
                    cert,
                };
            }
            let subject_label = if cert.subject.is_empty() {
                "an unnamed subject"
            } else {
                cert.subject.as_str()
            };
            let issuer_label = if cert.issuer.is_empty() {
                "an unnamed issuer"
            } else {
                cert.issuer.as_str()
            };
            VSphereTransportError::CertificateUntrusted {
                message: format!(
                    "{host}'s certificate is not trusted by the probe ({reason}). Issued to {subject_label} by {issuer_label}, SHA-256 {}. Nothing was sent. Check this fingerprint against vCenter's certificate and trust it.",
                    cert.fingerprint256
                ),
                cert,
            }
        }
    }
}

fn map_pinned_error(err: PinnedHttpError) -> VSphereTransportError {
    match err {
        PinnedHttpError::CertificateRejected(rejection) => {
            // Host is carried by the caller via `format_cert_rejection` in `send`.
            format_cert_rejection("", rejection)
        }
        PinnedHttpError::ConnectionRefused { host, port, .. } => {
            VSphereTransportError::ConnectionRefused(format!(
                "{host}:{port} refused the connection: nothing listens on port {port} there. vCenter serves its API on HTTPS port 443 unless it was changed."
            ))
        }
        PinnedHttpError::ConnectTimedOut {
            host,
            port,
            timeout,
        } => VSphereTransportError::ConnectionTimedOut(format!(
            "{host}:{port} did not complete a TLS connection within {} seconds.",
            timeout.as_secs().max(1)
        )),
        PinnedHttpError::ConnectionFailed {
            code,
            host,
            port,
            detail,
        } => VSphereTransportError::ConnectionFailed {
            code,
            message: format!("The probe could not connect to {host}:{port} ({code}): {detail}"),
        },
        PinnedHttpError::TlsFailed { host, port, detail } => VSphereTransportError::TlsFailed(
            format!("The secure connection to {host}:{port} failed: {detail}"),
        ),
        PinnedHttpError::InvalidRequest(message) => VSphereTransportError::ConnectionFailed {
            code: "EINVAL",
            message,
        },
        PinnedHttpError::RequestTimedOut { path, timeout, .. } => {
            VSphereTransportError::RequestTimedOut(format!(
                "vSphere did not answer {path} within {} seconds.",
                timeout.as_secs().max(1)
            ))
        }
        PinnedHttpError::ResponseTooLarge { max_bytes, .. } => {
            let mib = (max_bytes / (1024 * 1024)).max(1);
            VSphereTransportError::ResponseTooLarge(format!(
                "vSphere's answer is larger than {mib} MiB."
            ))
        }
    }
}

/// Real verified HTTPS/1.1 transport to vCenter with connection reuse, strict certificate
/// pinning / WebPKI verification, request deadline, and bounded response size.
pub struct VSphereHttpTransport {
    host: String,
    port: u16,
    pinned_addresses: Vec<IpAddr>,
    trusted_fingerprint: Option<String>,
    trusted_cas: TrustedCas,
    connect_timeout: Duration,
    request_timeout: Duration,
    max_response_bytes: usize,
    inner: PinnedHttpClient,
}

impl std::fmt::Debug for VSphereHttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VSphereHttpTransport")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("pinned_addresses", &self.pinned_addresses)
            .field(
                "has_pinned_fingerprint",
                &self.trusted_fingerprint.is_some(),
            )
            .finish()
    }
}

impl VSphereHttpTransport {
    /// Creates a new verified HTTPS transport targeting `pinned_addresses`.
    pub fn new(
        host: String,
        port: u16,
        pinned_addresses: Vec<IpAddr>,
        trusted_fingerprint: Option<String>,
        trusted_cas: TrustedCas,
    ) -> Self {
        let mut transport = Self {
            host,
            port,
            pinned_addresses,
            trusted_fingerprint,
            trusted_cas,
            connect_timeout: VSPHERE_CONNECT_TIMEOUT,
            request_timeout: VSPHERE_REQUEST_TIMEOUT,
            max_response_bytes: VSPHERE_MAX_RESPONSE_BYTES,
            inner: PinnedHttpClient::new(PinnedHttpConfig {
                host: String::new(),
                port: 0,
                pinned_addresses: Vec::new(),
                scheme: TransportScheme::PlainHttp,
                connect_timeout: VSPHERE_CONNECT_TIMEOUT,
                default_request_timeout: VSPHERE_REQUEST_TIMEOUT,
                max_response_bytes: VSPHERE_MAX_RESPONSE_BYTES,
                send_accept_encoding_identity: false,
                send_connection_keep_alive: false,
            }),
        };
        transport.inner = transport.build_client();
        transport
    }

    /// Overrides timeouts and response ceiling (for tests).
    pub fn with_limits(
        mut self,
        connect_timeout: Duration,
        request_timeout: Duration,
        max_response_bytes: usize,
    ) -> Self {
        self.connect_timeout = connect_timeout;
        self.request_timeout = request_timeout;
        self.max_response_bytes = max_response_bytes;
        self.inner = self.build_client();
        self
    }

    fn build_client(&self) -> PinnedHttpClient {
        PinnedHttpClient::new(PinnedHttpConfig {
            host: self.host.clone(),
            port: self.port,
            pinned_addresses: self.pinned_addresses.clone(),
            scheme: TransportScheme::Https {
                pin_policy: PinPolicy::from_optional(self.trusted_fingerprint.clone()),
                trusted_cas: self.trusted_cas.clone(),
                on_certificate: None,
            },
            connect_timeout: self.connect_timeout,
            default_request_timeout: self.request_timeout,
            max_response_bytes: self.max_response_bytes,
            send_accept_encoding_identity: false,
            send_connection_keep_alive: false,
        })
    }
}

#[async_trait]
impl VSphereTransport for VSphereHttpTransport {
    async fn send(
        &self,
        request: VSphereHttpRequest,
    ) -> Result<VSphereHttpResponse, VSphereTransportError> {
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
            .map_err(|err| match err {
                PinnedHttpError::CertificateRejected(rejection) => {
                    format_cert_rejection(&self.host, rejection)
                }
                other => map_pinned_error(other),
            })?;
        Ok(VSphereHttpResponse {
            status: resp.status,
            headers: resp.headers,
            body: resp.body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_pinned_error_covers_every_pinned_http_error_variant() {
        let cert = PresentedCertificate {
            fingerprint256: "AA:BB".to_string(),
            subject: "CN=vcenter.local".to_string(),
            issuer: "CN=ca.local".to_string(),
            valid_from: None,
            valid_to: None,
            subject_alt_name: None,
            is_self_signed: false,
            verification_error: Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE".to_string()),
        };

        assert!(matches!(
            map_pinned_error(PinnedHttpError::CertificateRejected(
                CertRejection::Untrusted {
                    cert: Box::new(cert),
                    reason: "untrusted".to_string(),
                }
            )),
            VSphereTransportError::CertificateUntrusted { .. }
        ));
        assert!(matches!(
            map_pinned_error(PinnedHttpError::ConnectionRefused {
                host: "vc".to_string(),
                port: 443,
                detail: "refused".to_string(),
            }),
            VSphereTransportError::ConnectionRefused(msg) if msg.contains("vc:443")
        ));
        assert!(matches!(
            map_pinned_error(PinnedHttpError::ConnectTimedOut {
                host: "vc".to_string(),
                port: 443,
                timeout: Duration::from_secs(10),
            }),
            VSphereTransportError::ConnectionTimedOut(msg) if msg.contains("10 seconds")
        ));
        assert!(matches!(
            map_pinned_error(PinnedHttpError::ConnectionFailed {
                code: "EHOSTUNREACH",
                host: "vc".to_string(),
                port: 443,
                detail: "no route".to_string(),
            }),
            VSphereTransportError::ConnectionFailed {
                code: "EHOSTUNREACH",
                ..
            }
        ));
        assert!(matches!(
            map_pinned_error(PinnedHttpError::TlsFailed {
                host: "vc".to_string(),
                port: 443,
                detail: "handshake error".to_string(),
            }),
            VSphereTransportError::TlsFailed(msg) if msg.contains("handshake error")
        ));
        assert!(matches!(
            map_pinned_error(PinnedHttpError::InvalidRequest("bad path".to_string())),
            VSphereTransportError::ConnectionFailed { code: "EINVAL", .. }
        ));
        assert!(matches!(
            map_pinned_error(PinnedHttpError::RequestTimedOut {
                host: "vc".to_string(),
                port: 443,
                path: "/sdk".to_string(),
                timeout: Duration::from_secs(30),
            }),
            VSphereTransportError::RequestTimedOut(msg) if msg.contains("/sdk")
        ));
        assert!(matches!(
            map_pinned_error(PinnedHttpError::ResponseTooLarge {
                host: "vc".to_string(),
                port: 443,
                path: "/sdk".to_string(),
                max_bytes: 2 * 1024 * 1024,
            }),
            VSphereTransportError::ResponseTooLarge(msg) if msg.contains("2 MiB")
        ));
    }
}
