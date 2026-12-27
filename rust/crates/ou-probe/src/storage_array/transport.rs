//! Verified HTTPS transport, SSRF-checked DNS pinning, and error classification
//! for storage array pollers (`StorageArrayTransport.ts` & `StorageArrayCollectionErrors.ts`
//! at `9d77202ce4e`).

use crate::pinned_tls::{
    self, CertRejection, PinPolicy, PinnedHttpClient, PinnedHttpConfig, PinnedHttpError,
    PinnedHttpRequest, ResolveAddressError, TransportScheme,
};
use crate::storage_array::types::{
    StorageArrayAddress, StorageArrayCollectionErrorCode, StorageArrayPresentedCertificate,
    STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES, STORAGE_ARRAY_CONNECT_TIMEOUT,
    STORAGE_ARRAY_MAX_RESPONSE_BYTES, STORAGE_ARRAY_REQUEST_TIMEOUT,
};
use crate::trusted_ca::TrustedCas;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// HTTP request sent to a storage management server (`StorageArrayHttpRequest`).
#[derive(Debug, Clone)]
pub struct StorageArrayHttpRequest {
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

/// HTTP response returned by a storage management server (`StorageArrayHttpResponse`).
#[derive(Debug, Clone)]
pub struct StorageArrayHttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, Vec<String>>,
    pub body: String,
}

/// Transport/network/TLS error returned by [`StorageArrayTransport`].
#[derive(Debug, Clone)]
pub enum StorageArrayTransportError {
    AddressNotFound {
        host: String,
        detail: String,
    },
    AddressNotAllowed {
        host: String,
        detail: String,
    },
    CertificateUntrusted {
        message: String,
        presented: Box<StorageArrayPresentedCertificate>,
    },
    CertificateChanged {
        message: String,
        presented: Box<StorageArrayPresentedCertificate>,
    },
    ConnectionTimedOut(String),
    RequestTimedOut(String),
    ResponseTooLarge(String),
    ConnectionFailed {
        code: String,
        message: String,
    },
    TlsFailed(String),
}

fn map_pinned_error(host: &str, err: PinnedHttpError) -> StorageArrayTransportError {
    match err {
        PinnedHttpError::CertificateRejected(CertRejection::Untrusted { cert, reason }) => {
            let message = if cert.fingerprint256.is_empty() {
                format!("{host} presented no certificate.")
            } else {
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
                format!(
                    "{host}'s certificate is not trusted by the probe ({reason}). Issued to {subject_label} by {issuer_label}, SHA-256 {}. Nothing was sent. Check this fingerprint against vCenter's certificate and trust it.",
                    cert.fingerprint256
                )
            };
            StorageArrayTransportError::CertificateUntrusted {
                message,
                presented: cert,
            }
        }
        PinnedHttpError::CertificateRejected(CertRejection::Changed {
            cert,
            expected_fingerprints,
        }) => {
            let trusted_norm = expected_fingerprints
                .first()
                .map(String::as_str)
                .unwrap_or_default();
            StorageArrayTransportError::CertificateChanged {
                message: format!(
                    "{host} presented a different certificate from the one trusted for it (SHA-256 {}, trusted {trusted_norm}). Nothing was sent. If vCenter's certificate was renewed, check the new fingerprint and trust it.",
                    cert.fingerprint256
                ),
                presented: cert,
            }
        }
        PinnedHttpError::ConnectionRefused {
            host, port, detail, ..
        } => StorageArrayTransportError::ConnectionFailed {
            code: "ECONNREFUSED".to_string(),
            message: format!("{host}:{port} refused the connection: {detail}"),
        },
        PinnedHttpError::ConnectTimedOut {
            host,
            port,
            timeout,
        } => StorageArrayTransportError::ConnectionTimedOut(format!(
            "{host}:{port} did not complete a TLS connection within {} seconds.",
            timeout.as_secs().max(1)
        )),
        PinnedHttpError::RequestTimedOut { path, timeout, .. } => {
            StorageArrayTransportError::RequestTimedOut(format!(
                "vSphere did not answer {path} within {} seconds.",
                timeout.as_secs().max(1)
            ))
        }
        PinnedHttpError::ResponseTooLarge { max_bytes, .. } => {
            let mib = (max_bytes / (1024 * 1024)).max(1);
            StorageArrayTransportError::ResponseTooLarge(format!(
                "vSphere's answer is larger than {mib} MiB."
            ))
        }
        PinnedHttpError::ConnectionFailed { code, detail, .. } => {
            StorageArrayTransportError::ConnectionFailed {
                code: code.to_string(),
                message: detail,
            }
        }
        PinnedHttpError::TlsFailed { detail, .. } => StorageArrayTransportError::TlsFailed(detail),
        PinnedHttpError::InvalidRequest(message) => StorageArrayTransportError::ConnectionFailed {
            code: "EINVAL".to_string(),
            message,
        },
    }
}

/// Context used when formatting user-facing error messages (`StorageArrayErrorContext`).
#[derive(Debug, Clone, Copy)]
pub struct StorageArrayErrorContext<'a> {
    pub host: &'a str,
    pub port: u16,
    pub username: &'a str,
    pub server_name: &'a str,
}

/// Classified storage array error (`ClassifiedStorageArrayError`).
#[derive(Debug, Clone)]
pub struct ClassifiedStorageArrayError {
    pub code: StorageArrayCollectionErrorCode,
    pub message: String,
    pub presented_certificate: Option<Box<StorageArrayPresentedCertificate>>,
}

impl ClassifiedStorageArrayError {
    pub fn new(code: StorageArrayCollectionErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            presented_certificate: None,
        }
    }
}

/// Classifies a transport/TLS/DNS failure into Node's exact error code and message
/// (`classifyStorageArrayError`).
pub fn classify_transport_error(
    error: StorageArrayTransportError,
    ctx: StorageArrayErrorContext<'_>,
) -> ClassifiedStorageArrayError {
    let where_str = format!("{}:{}", ctx.host, ctx.port);
    let server = ctx.server_name;
    match error {
        StorageArrayTransportError::CertificateUntrusted { message, presented } => {
            ClassifiedStorageArrayError {
                code: StorageArrayCollectionErrorCode::UntrustedCertificate,
                message: message.replace("vCenter", server),
                presented_certificate: Some(presented),
            }
        }
        StorageArrayTransportError::CertificateChanged { message, presented } => {
            ClassifiedStorageArrayError {
                code: StorageArrayCollectionErrorCode::CertificateChanged,
                message: message.replace("vCenter", server),
                presented_certificate: Some(presented),
            }
        }
        StorageArrayTransportError::ConnectionTimedOut(_) => ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::ConnectionTimedOut,
            format!(
                "The probe got no answer from {where_str}. Allow the probe's machine to reach {server} on TCP {}, or pick a probe in {server}'s network.",
                ctx.port
            ),
        ),
        StorageArrayTransportError::RequestTimedOut(msg) => ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::TimedOut,
            format!(
                "{server} at {where_str} did not answer in time ({}). It may be overloaded: read it every 10 minutes, or check its health.",
                msg.replace("vSphere", server)
            ),
        ),
        StorageArrayTransportError::ResponseTooLarge(msg) => ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::ApiError,
            format!(
                "{server} at {where_str} answered with more than the probe reads ({}).",
                msg.replace("vSphere", server)
            ),
        ),
        StorageArrayTransportError::AddressNotFound { host, .. } => {
            let target = if host.is_empty() { ctx.host } else { &host };
            ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::AddressNotFound,
                format!(
                    "The probe cannot find {target} in DNS. Check the spelling, or use {server}'s IP address."
                ),
            )
        }
        StorageArrayTransportError::AddressNotAllowed { host, .. } => {
            let target = if host.is_empty() { ctx.host } else { &host };
            ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::AddressNotAllowed,
                format!(
                    "The probe does not connect to {target}: it is, or resolves to, a loopback, link-local, cloud metadata or other reserved address. Enter the address {server} answers on in your network."
                ),
            )
        }
        StorageArrayTransportError::TlsFailed(msg) => ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::TlsFailed,
            format!(
                "The secure connection to {where_str} failed: {msg} Check that the address points at {server}'s HTTPS port."
            ),
        ),
        StorageArrayTransportError::ConnectionFailed { code, message } => match code.as_str() {
            "ENOTFOUND" | "EAI_AGAIN" | "EAI_NONAME" | "EAI_NODATA" => {
                ClassifiedStorageArrayError::new(
                    StorageArrayCollectionErrorCode::AddressNotFound,
                    format!(
                        "The probe cannot find {} in DNS ({code}). Check the spelling, or use {server}'s IP address.",
                        ctx.host
                    ),
                )
            }
            "ECONNREFUSED" => ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::ConnectionRefused,
                format!(
                    "{where_str} refused the connection: nothing listens on port {} there. Check the port {server} serves its REST API on.",
                    ctx.port
                ),
            ),
            "ETIMEDOUT" | "ESOCKETTIMEDOUT" => ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::ConnectionTimedOut,
                format!(
                    "The probe got no answer from {where_str} ({code}). Allow the probe's machine to reach {server} on TCP {}, or pick a probe in {server}'s network.",
                    ctx.port
                ),
            ),
            "EHOSTUNREACH" | "ENETUNREACH" | "ECONNRESET" | "EPIPE" | "ECONNABORTED"
            | "EADDRNOTAVAIL" => ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::ConnectionFailed,
                format!("The probe could not connect to {where_str} ({code}): {message}"),
            ),
            other if other == "EPROTO" || other.starts_with("ERR_SSL") || other.starts_with("ERR_TLS") => {
                ClassifiedStorageArrayError::new(
                    StorageArrayCollectionErrorCode::TlsFailed,
                    format!(
                        "The secure connection to {where_str} failed ({code}): {message} Check that the address points at {server}'s HTTPS port."
                    ),
                )
            }
            _ => ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::ConnectionFailed,
                format!("The probe could not connect to {where_str}: {message}"),
            ),
        },
    }
}

/// Abstract HTTPS transport for storage array pollers (live TLS + test mocks).
#[async_trait]
pub trait StorageArrayTransport: Send + Sync + fmt::Debug {
    async fn send(
        &self,
        request: StorageArrayHttpRequest,
    ) -> Result<StorageArrayHttpResponse, StorageArrayTransportError>;
}

/// Live verified HTTPS/1.1 keep-alive transport backed by [`PinnedHttpClient`].
#[derive(Debug)]
pub struct LiveStorageArrayTransport {
    host: String,
    inner: PinnedHttpClient,
}

impl LiveStorageArrayTransport {
    pub fn new(
        address: &StorageArrayAddress,
        pinned_addresses: Vec<IpAddr>,
        trusted_fingerprint: Option<String>,
        trusted_cas: TrustedCas,
    ) -> Self {
        let inner = PinnedHttpClient::new(PinnedHttpConfig {
            host: address.host.clone(),
            port: address.port,
            pinned_addresses,
            scheme: TransportScheme::Https {
                pin_policy: PinPolicy::from_optional(trusted_fingerprint),
                trusted_cas,
                on_certificate: None,
            },
            connect_timeout: STORAGE_ARRAY_CONNECT_TIMEOUT,
            default_request_timeout: STORAGE_ARRAY_REQUEST_TIMEOUT,
            max_response_bytes: STORAGE_ARRAY_MAX_RESPONSE_BYTES,
            send_accept_encoding_identity: false,
            send_connection_keep_alive: false,
        });
        Self {
            host: address.host.clone(),
            inner,
        }
    }
}

#[async_trait]
impl StorageArrayTransport for LiveStorageArrayTransport {
    async fn send(
        &self,
        request: StorageArrayHttpRequest,
    ) -> Result<StorageArrayHttpResponse, StorageArrayTransportError> {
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
        Ok(StorageArrayHttpResponse {
            status: resp.status,
            headers: resp.headers,
            body: resp.body,
        })
    }
}

/// Resolves and SSRF-validates a storage management server host (allowing RFC1918 private
/// networks while refusing loopback, link-local, and cloud metadata addresses).
pub async fn resolve_storage_array_addresses(
    host: &str,
    port: u16,
) -> Result<Vec<IpAddr>, StorageArrayTransportError> {
    pinned_tls::resolve_pinned_addresses(host, port, None)
        .await
        .map_err(|err| match err {
            ResolveAddressError::EmptyHost | ResolveAddressError::ForbiddenAddress { .. } => {
                StorageArrayTransportError::AddressNotAllowed {
                    host: host.to_string(),
                    detail: format!("{host} resolved to a forbidden address."),
                }
            }
            ResolveAddressError::NotFound { detail, .. } => {
                StorageArrayTransportError::AddressNotFound {
                    host: host.to_string(),
                    detail,
                }
            }
            ResolveAddressError::TimedOut { .. } => StorageArrayTransportError::AddressNotFound {
                host: host.to_string(),
                detail: format!("DNS lookup for {host} timed out."),
            },
        })
}

pub type ResolveStorageArrayFn = Arc<
    dyn Fn(
            String,
            u16,
        )
            -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, StorageArrayTransportError>> + Send>>
        + Send
        + Sync,
>;

pub type CreateStorageArrayTransportFn = Arc<
    dyn Fn(&StorageArrayAddress, Vec<IpAddr>, Option<String>) -> Arc<dyn StorageArrayTransport>
        + Send
        + Sync,
>;

/// Injectable dependencies for storage array pollers (`StorageArrayPollerDependencies`).
pub struct StorageArrayPollerDeps {
    pub resolve: ResolveStorageArrayFn,
    pub create_transport: CreateStorageArrayTransportFn,
    pub now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    pub scope_version: String,
    pub max_payload_bytes: usize,
    pub collection_timeout: Option<Duration>,
    pub test_timeout: Option<Duration>,
}

impl fmt::Debug for StorageArrayPollerDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageArrayPollerDeps")
            .field("scope_version", &self.scope_version)
            .field("max_payload_bytes", &self.max_payload_bytes)
            .field("collection_timeout", &self.collection_timeout)
            .field("test_timeout", &self.test_timeout)
            .finish()
    }
}

impl StorageArrayPollerDeps {
    /// Production dependencies wired to SSRF-checked DNS resolution and pinned HTTPS TLS.
    pub fn production(trusted_cas: TrustedCas, probe_version: impl Into<String>) -> Self {
        let cas = trusted_cas;
        Self {
            resolve: Arc::new(|host, port| {
                Box::pin(async move { resolve_storage_array_addresses(&host, port).await })
            }),
            create_transport: Arc::new(move |address, pinned, fingerprint| {
                Arc::new(LiveStorageArrayTransport::new(
                    address,
                    pinned,
                    fingerprint,
                    cas.clone(),
                ))
            }),
            now: Arc::new(Utc::now),
            scope_version: probe_version.into(),
            max_payload_bytes: STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: None,
            test_timeout: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pinned_tls::PresentedCertificate;

    #[test]
    fn from_pinned_error_and_production_deps_cover_all_variants() {
        let deps = StorageArrayPollerDeps::production(TrustedCas::default(), "18.8.0");
        assert!(format!("{deps:?}").contains("StorageArrayPollerDeps"));

        let pc = PresentedCertificate {
            fingerprint256: "AA:BB".into(),
            subject: "CN=arr".into(),
            issuer: "CN=arr".into(),
            valid_from: None,
            valid_to: None,
            subject_alt_name: None,
            is_self_signed: true,
            verification_error: None,
        };
        let cases: Vec<PinnedHttpError> = vec![
            PinnedHttpError::CertificateRejected(CertRejection::Untrusted {
                cert: Box::new(pc.clone()),
                reason: "self-signed".into(),
            }),
            PinnedHttpError::CertificateRejected(CertRejection::Changed {
                cert: Box::new(pc),
                expected_fingerprints: vec!["00:11".into()],
            }),
            PinnedHttpError::ConnectionRefused {
                host: "h".into(),
                port: 8443,
                detail: "ref".into(),
            },
            PinnedHttpError::ConnectTimedOut {
                host: "h".into(),
                port: 8443,
                timeout: Duration::from_secs(5),
            },
            PinnedHttpError::RequestTimedOut {
                host: "h".into(),
                port: 8443,
                path: "/v".into(),
                timeout: Duration::from_secs(5),
            },
            PinnedHttpError::ResponseTooLarge {
                host: "h".into(),
                port: 8443,
                path: "/v".into(),
                max_bytes: 2 * 1024 * 1024,
            },
            PinnedHttpError::ConnectionFailed {
                code: "ECONNRESET",
                host: "h".into(),
                port: 8443,
                detail: "rst".into(),
            },
            PinnedHttpError::TlsFailed {
                host: "h".into(),
                port: 8443,
                detail: "tls".into(),
            },
            PinnedHttpError::InvalidRequest("bad".into()),
        ];
        let ctx = StorageArrayErrorContext {
            host: "h",
            port: 8443,
            username: "u",
            server_name: "Unisphere",
        };
        for err in cases {
            let mapped = map_pinned_error("h", err);
            let classified = classify_transport_error(mapped, ctx);
            assert!(!classified.message.is_empty());
        }
    }

    #[tokio::test]
    async fn resolve_storage_array_addresses_maps_forbidden_and_not_found() {
        assert!(matches!(
            resolve_storage_array_addresses("127.0.0.1", 8443).await,
            Err(StorageArrayTransportError::AddressNotAllowed { .. })
        ));
        assert!(matches!(
            resolve_storage_array_addresses("nonexistent.invalid.oneuptime.test", 8443).await,
            Err(StorageArrayTransportError::AddressNotFound { .. })
        ));
    }
}
