//! Verified HTTPS transport, SSRF-checked DNS pinning, and error classification
//! for storage array pollers (`StorageArrayTransport.ts` & `StorageArrayCollectionErrors.ts`
//! at `9d77202ce4e`).

use crate::storage_array::types::{
    StorageArrayAddress, StorageArrayCollectionErrorCode, StorageArrayPresentedCertificate,
    STORAGE_ARRAY_COLLECTION_MAX_PAYLOAD_BYTES, STORAGE_ARRAY_CONNECT_TIMEOUT,
    STORAGE_ARRAY_MAX_RESPONSE_BYTES, STORAGE_ARRAY_REQUEST_TIMEOUT,
};
use crate::trusted_ca::TrustedCas;
use crate::vmware::tls::{
    resolve_vcenter_addresses, VSphereHttpRequest, VSphereHttpTransport, VSphereTransport,
    VSphereTransportError,
};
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

impl From<VSphereTransportError> for StorageArrayTransportError {
    fn from(err: VSphereTransportError) -> Self {
        match err {
            VSphereTransportError::AddressNotFound(detail) => Self::AddressNotFound {
                host: String::new(),
                detail,
            },
            VSphereTransportError::AddressNotAllowed(detail) => Self::AddressNotAllowed {
                host: String::new(),
                detail,
            },
            VSphereTransportError::CertificateUntrusted { message, cert } => {
                Self::CertificateUntrusted {
                    message,
                    presented: cert,
                }
            }
            VSphereTransportError::CertificateChanged { message, cert } => {
                Self::CertificateChanged {
                    message,
                    presented: cert,
                }
            }
            VSphereTransportError::ConnectionRefused(message) => Self::ConnectionFailed {
                code: "ECONNREFUSED".to_string(),
                message,
            },
            VSphereTransportError::ConnectionTimedOut(msg) => Self::ConnectionTimedOut(msg),
            VSphereTransportError::RequestTimedOut(msg) => Self::RequestTimedOut(msg),
            VSphereTransportError::ResponseTooLarge(msg) => Self::ResponseTooLarge(msg),
            VSphereTransportError::ConnectionFailed { code, message } => Self::ConnectionFailed {
                code: code.to_string(),
                message,
            },
            VSphereTransportError::TlsFailed(msg) => Self::TlsFailed(msg),
        }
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

/// Live verified HTTPS/1.1 keep-alive transport reusing [`VSphereHttpTransport`].
#[derive(Debug)]
pub struct LiveStorageArrayTransport {
    inner: VSphereHttpTransport,
}

impl LiveStorageArrayTransport {
    pub fn new(
        address: &StorageArrayAddress,
        pinned_addresses: Vec<IpAddr>,
        trusted_fingerprint: Option<String>,
        trusted_cas: TrustedCas,
    ) -> Self {
        let inner = VSphereHttpTransport::new(
            address.host.clone(),
            address.port,
            pinned_addresses,
            trusted_fingerprint,
            trusted_cas,
        )
        .with_limits(
            STORAGE_ARRAY_CONNECT_TIMEOUT,
            STORAGE_ARRAY_REQUEST_TIMEOUT,
            STORAGE_ARRAY_MAX_RESPONSE_BYTES,
        );
        Self { inner }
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
            .send(VSphereHttpRequest {
                method: request.method,
                path: request.path,
                headers: request.headers,
                body: request.body,
            })
            .await
            .map_err(StorageArrayTransportError::from)?;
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
    resolve_vcenter_addresses(host, port)
        .await
        .map_err(StorageArrayTransportError::from)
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
