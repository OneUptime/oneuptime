//! Shared verified HTTPS/HTTP keep-alive transport and SSRF-checked DNS pinning
//! for agentless host collectors (`packages/Probe/Utils/Host/HostTlsHelper.ts` at `9d77202ce4e`),
//! backed by the shared [`crate::pinned_tls`] transport.

use crate::host::types::{
    HostCollectionErrorCode, HostIdentityFingerprint, HostPresentedIdentity,
    HostPresentedIdentityKind,
};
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

/// Default TCP/TLS connect timeout (`DEFAULT_CONNECT_TIMEOUT_MS`: 15s).
pub const DEFAULT_HOST_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default HTTP request timeout (`DEFAULT_REQUEST_TIMEOUT_MS`: 25s).
pub const DEFAULT_HOST_REQUEST_TIMEOUT: Duration = Duration::from_secs(25);
/// Default maximum HTTP response size (`DEFAULT_MAX_RESPONSE_BYTES`: 8 MiB).
pub const DEFAULT_HOST_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Low-level HTTP request sent by WinRM or Redfish collectors.
#[derive(Debug, Clone)]
pub struct HostHttpRequest {
    /// `"GET"` or `"POST"`.
    pub method: String,
    /// Path starting with `'/'`.
    pub path: String,
    /// HTTP headers.
    pub headers: BTreeMap<String, String>,
    /// Optional UTF-8 request body.
    pub body: Option<String>,
}

/// Low-level HTTP response received by WinRM or Redfish collectors.
#[derive(Debug, Clone)]
pub struct HostHttpResponse {
    /// HTTP status code.
    pub status_code: u16,
    /// Lowercase header names mapped to all header values.
    pub headers: BTreeMap<String, Vec<String>>,
    /// UTF-8 response body.
    pub body: String,
}

/// Mapped host error with optional presented cryptographic identity.
#[derive(Debug, Clone)]
pub struct MappedHostError {
    /// Classified error code.
    pub error_code: HostCollectionErrorCode,
    /// Human-readable error message (never contains credentials).
    pub error_message: String,
    /// Presented TLS certificate or SSH host key on trust errors.
    pub presented_identity: Option<HostPresentedIdentity>,
}

/// Transport errors returned by [`HostHttpClient`] and DNS resolution.
#[derive(Debug, Clone, Error)]
pub enum HostTransportError {
    /// Target rejected by SSRF validation or invalid host.
    #[error("{0}")]
    InvalidTarget(String),
    /// DNS lookup failed or host unreachable.
    #[error("Could not reach host ({code}): {message}")]
    Unreachable {
        /// POSIX-style code (`ENOTFOUND`, `ECONNREFUSED`, `EHOSTUNREACH`, ...).
        code: String,
        /// Underlying description.
        message: String,
    },
    /// Connect or request timed out.
    #[error("Connection timed out: {0}")]
    Timeout(String),
    /// TLS certificate untrusted (no pin configured).
    #[error("{message}")]
    CertificateUntrusted {
        /// Human-readable refusal message.
        message: String,
        /// Presented certificate identity.
        identity: Box<HostPresentedIdentity>,
    },
    /// TLS certificate did not match pinned SHA-256 fingerprint.
    #[error("{message}")]
    CertificateChanged {
        /// Human-readable refusal message.
        message: String,
        /// Presented certificate identity.
        identity: Box<HostPresentedIdentity>,
    },
    /// Protocol or response-size violation.
    #[error("{0}")]
    ProtocolError(String),
}

impl HostTransportError {
    /// Maps a transport error into [`MappedHostError`] matching `mapTlsOrNetworkError`.
    pub fn into_mapped(self) -> MappedHostError {
        match self {
            Self::CertificateUntrusted { message, identity } => MappedHostError {
                error_code: HostCollectionErrorCode::CertificateUntrusted,
                error_message: message,
                presented_identity: Some(*identity),
            },
            Self::CertificateChanged { message, identity } => MappedHostError {
                error_code: HostCollectionErrorCode::CertificateChanged,
                error_message: message,
                presented_identity: Some(*identity),
            },
            Self::Timeout(msg) => MappedHostError {
                error_code: HostCollectionErrorCode::Timeout,
                error_message: format!("Connection timed out: {msg}"),
                presented_identity: None,
            },
            Self::Unreachable { code, message } => MappedHostError {
                error_code: HostCollectionErrorCode::Unreachable,
                error_message: format!("Could not reach host ({code}): {message}"),
                presented_identity: None,
            },
            Self::InvalidTarget(msg) | Self::ProtocolError(msg) => MappedHostError {
                error_code: HostCollectionErrorCode::ProtocolError,
                error_message: msg,
                presented_identity: None,
            },
        }
    }
}

/// Converts a [`PresentedCertificate`] into [`HostPresentedIdentity`].
pub fn presented_identity_from_vmware_cert(cert: &PresentedCertificate) -> HostPresentedIdentity {
    HostPresentedIdentity {
        kind: HostPresentedIdentityKind::TlsCertificate,
        fingerprint256: cert.fingerprint256.clone(),
        ssh_fingerprint: None,
        key_type: None,
        subject: (!cert.subject.is_empty()).then(|| cert.subject.clone()),
        issuer: (!cert.issuer.is_empty()).then(|| cert.issuer.clone()),
        valid_from: cert.valid_from.clone(),
        valid_to: cert.valid_to.clone(),
        subject_alt_name: cert.subject_alt_name.clone(),
        is_self_signed: Some(cert.is_self_signed),
        verification_error: cert.verification_error.clone(),
    }
}

fn map_pinned_error(host: &str, err: PinnedHttpError) -> HostTransportError {
    match err {
        PinnedHttpError::CertificateRejected(CertRejection::Untrusted { cert, reason }) => {
            let identity = Box::new(presented_identity_from_vmware_cert(&cert));
            let message = if cert.fingerprint256.is_empty() {
                format!("{host} presented no certificate.")
            } else {
                format!(
                    "{host}'s certificate is not trusted by the probe ({reason}), SHA-256 {}.",
                    cert.fingerprint256
                )
            };
            HostTransportError::CertificateUntrusted { message, identity }
        }
        PinnedHttpError::CertificateRejected(CertRejection::Changed {
            cert,
            expected_fingerprints,
        }) => {
            let identity = Box::new(presented_identity_from_vmware_cert(&cert));
            let expected = expected_fingerprints
                .first()
                .map(String::as_str)
                .unwrap_or_default();
            HostTransportError::CertificateChanged {
                message: format!(
                    "{host} presented a different certificate from the one trusted for it (SHA-256 {}, trusted {expected}). Nothing was sent.",
                    cert.fingerprint256
                ),
                identity,
            }
        }
        PinnedHttpError::ConnectionRefused {
            host, port, detail, ..
        } => HostTransportError::Unreachable {
            code: "ECONNREFUSED".to_string(),
            message: format!("{host}:{port} refused the connection: {detail}"),
        },
        PinnedHttpError::ConnectTimedOut {
            host,
            port,
            timeout,
        } => HostTransportError::Timeout(format!(
            "{host}:{port} did not connect within {} seconds.",
            timeout.as_secs().max(1)
        )),
        PinnedHttpError::RequestTimedOut {
            host,
            port,
            path,
            timeout,
        } => HostTransportError::Timeout(format!(
            "Request to {host}:{port}{path} timed out after {}ms.",
            timeout.as_millis()
        )),
        PinnedHttpError::ConnectionFailed { code, detail, .. } => HostTransportError::Unreachable {
            code: code.to_string(),
            message: detail,
        },
        PinnedHttpError::TlsFailed { host, port, detail } => HostTransportError::ProtocolError(
            format!("The secure connection to {host}:{port} failed: {detail}"),
        ),
        PinnedHttpError::InvalidRequest(msg) => HostTransportError::ProtocolError(msg),
        PinnedHttpError::ResponseTooLarge {
            host,
            port,
            path,
            max_bytes,
        } => HostTransportError::ProtocolError(format!(
            "Response from {host}:{port}{path} exceeded {max_bytes} bytes."
        )),
    }
}

/// Validates and resolves a host target address into DNS-pinned IPs (`resolvePinnedAddresses`).
pub async fn resolve_pinned_addresses(
    host: &str,
    port: u16,
) -> Result<Vec<IpAddr>, HostTransportError> {
    pinned_tls::resolve_pinned_addresses(host, port, Some(DEFAULT_HOST_CONNECT_TIMEOUT))
        .await
        .map_err(|err| match err {
            ResolveAddressError::EmptyHost => HostTransportError::InvalidTarget(
                "Host collection target address is empty.".to_string(),
            ),
            ResolveAddressError::ForbiddenAddress { host, ip: Some(ip) } => {
                HostTransportError::InvalidTarget(format!(
                    "Host collection target '{host}' resolved to forbidden IP {ip}."
                ))
            }
            ResolveAddressError::ForbiddenAddress { host, ip: None } => {
                HostTransportError::InvalidTarget(format!(
                    "Host collection target '{host}' is not allowed (loopback or metadata address)."
                ))
            }
            ResolveAddressError::TimedOut { host } => {
                HostTransportError::Timeout(format!("DNS lookup for {host} timed out."))
            }
            ResolveAddressError::NotFound { host, detail, .. } => HostTransportError::Unreachable {
                code: "ENOTFOUND".to_string(),
                message: format!("DNS lookup failed for {host}: {detail}"),
            },
        })
}

/// Abstract HTTP/HTTPS keep-alive client used by WinRM and Redfish host collectors.
#[async_trait]
pub trait HostHttpClient: Send + Sync + std::fmt::Debug {
    /// Sends one HTTP request on the underlying keep-alive session.
    async fn request(&self, req: HostHttpRequest) -> Result<HostHttpResponse, HostTransportError>;
}

/// Live HTTP/HTTPS keep-alive client matching `createHostHttpClient`, backed by
/// [`PinnedHttpClient`].
#[derive(Debug)]
pub struct LiveHostHttpClient {
    host: String,
    inner: PinnedHttpClient,
}

impl LiveHostHttpClient {
    /// Creates a live keep-alive client pinned to `pinned_addresses`.
    pub fn new(
        host: String,
        port: u16,
        use_tls: bool,
        pinned_addresses: Vec<IpAddr>,
        trusted_identity_fingerprint: Option<String>,
        trusted_cas: TrustedCas,
    ) -> Self {
        let clean_host = host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim()
            .to_string();
        let scheme = if use_tls {
            let normalized_pin =
                HostIdentityFingerprint::normalize(trusted_identity_fingerprint.as_deref());
            TransportScheme::Https {
                pin_policy: PinPolicy::from_optional(normalized_pin),
                trusted_cas,
                on_certificate: None,
            }
        } else {
            TransportScheme::PlainHttp
        };
        let inner = PinnedHttpClient::new(PinnedHttpConfig {
            host: clean_host.clone(),
            port,
            pinned_addresses,
            scheme,
            connect_timeout: DEFAULT_HOST_CONNECT_TIMEOUT,
            default_request_timeout: DEFAULT_HOST_REQUEST_TIMEOUT,
            max_response_bytes: DEFAULT_HOST_MAX_RESPONSE_BYTES,
            send_accept_encoding_identity: false,
            send_connection_keep_alive: !use_tls,
        });
        Self {
            host: clean_host,
            inner,
        }
    }
}

#[async_trait]
impl HostHttpClient for LiveHostHttpClient {
    async fn request(&self, req: HostHttpRequest) -> Result<HostHttpResponse, HostTransportError> {
        let resp = self
            .inner
            .send(&PinnedHttpRequest {
                method: req.method,
                path: req.path,
                headers: req.headers,
                body: req.body,
                timeout_override: None,
            })
            .await
            .map_err(|err| map_pinned_error(&self.host, err))?;
        Ok(HostHttpResponse {
            status_code: resp.status,
            headers: resp.headers,
            body: resp.body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resolve_pinned_addresses_refuses_loopback_and_metadata_allows_private() {
        assert!(resolve_pinned_addresses("127.0.0.1", 443).await.is_err());
        assert!(resolve_pinned_addresses("::1", 443).await.is_err());
        assert!(resolve_pinned_addresses("169.254.169.254", 443)
            .await
            .is_err());
        assert!(resolve_pinned_addresses("localhost", 5986).await.is_err());

        let ok = resolve_pinned_addresses("10.20.30.40", 5986).await;
        assert_eq!(ok.ok(), Some(vec![IpAddr::from([10, 20, 30, 40])]));
    }

    #[test]
    fn map_pinned_error_covers_every_pinned_http_error_variant() {
        let cert_with_fp = crate::pinned_tls::PresentedCertificate {
            fingerprint256: "AA:BB".to_string(),
            subject: "CN=host.local".to_string(),
            issuer: "CN=ca.local".to_string(),
            valid_from: None,
            valid_to: None,
            subject_alt_name: None,
            is_self_signed: false,
            verification_error: Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE".to_string()),
        };
        let empty_cert = crate::pinned_tls::PresentedCertificate {
            fingerprint256: String::new(),
            ..cert_with_fp.clone()
        };

        assert!(matches!(
            map_pinned_error(
                "srv",
                PinnedHttpError::CertificateRejected(CertRejection::Untrusted {
                    cert: Box::new(cert_with_fp.clone()),
                    reason: "untrusted".to_string(),
                })
            ),
            HostTransportError::CertificateUntrusted { message, .. } if message.contains("AA:BB")
        ));
        assert!(matches!(
            map_pinned_error(
                "srv",
                PinnedHttpError::CertificateRejected(CertRejection::Untrusted {
                    cert: Box::new(empty_cert),
                    reason: "missing".to_string(),
                })
            ),
            HostTransportError::CertificateUntrusted { message, .. } if message.contains("no certificate")
        ));
        assert!(matches!(
            map_pinned_error(
                "srv",
                PinnedHttpError::CertificateRejected(CertRejection::Changed {
                    cert: Box::new(cert_with_fp),
                    expected_fingerprints: vec!["CC:DD".to_string()],
                })
            ),
            HostTransportError::CertificateChanged { message, .. } if message.contains("CC:DD")
        ));
        assert!(matches!(
            map_pinned_error(
                "srv",
                PinnedHttpError::ConnectionRefused {
                    host: "srv".to_string(),
                    port: 5986,
                    detail: "refused".to_string(),
                }
            ),
            HostTransportError::Unreachable { code, .. } if code == "ECONNREFUSED"
        ));
        assert!(matches!(
            map_pinned_error(
                "srv",
                PinnedHttpError::ConnectTimedOut {
                    host: "srv".to_string(),
                    port: 5986,
                    timeout: Duration::from_secs(5),
                }
            ),
            HostTransportError::Timeout(msg) if msg.contains("5 seconds")
        ));
        assert!(matches!(
            map_pinned_error(
                "srv",
                PinnedHttpError::RequestTimedOut {
                    host: "srv".to_string(),
                    port: 5986,
                    path: "/wsman".to_string(),
                    timeout: Duration::from_millis(250),
                }
            ),
            HostTransportError::Timeout(msg) if msg.contains("250ms")
        ));
        assert!(matches!(
            map_pinned_error(
                "srv",
                PinnedHttpError::ConnectionFailed {
                    code: "EHOSTUNREACH",
                    host: "srv".to_string(),
                    port: 5986,
                    detail: "no route".to_string(),
                }
            ),
            HostTransportError::Unreachable { code, .. } if code == "EHOSTUNREACH"
        ));
        assert!(matches!(
            map_pinned_error(
                "srv",
                PinnedHttpError::TlsFailed {
                    host: "srv".to_string(),
                    port: 5986,
                    detail: "bad record mac".to_string(),
                }
            ),
            HostTransportError::ProtocolError(msg) if msg.contains("bad record mac")
        ));
        assert!(matches!(
            map_pinned_error("srv", PinnedHttpError::InvalidRequest("bad url".to_string())),
            HostTransportError::ProtocolError(msg) if msg == "bad url"
        ));
        assert!(matches!(
            map_pinned_error(
                "srv",
                PinnedHttpError::ResponseTooLarge {
                    host: "srv".to_string(),
                    port: 5986,
                    path: "/wsman".to_string(),
                    max_bytes: 1024,
                }
            ),
            HostTransportError::ProtocolError(msg) if msg.contains("1024 bytes")
        ));
    }
}
