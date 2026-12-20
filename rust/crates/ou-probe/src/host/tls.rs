//! Shared verified HTTPS/HTTP keep-alive transport and SSRF-checked DNS pinning
//! for agentless host collectors (`packages/Probe/Utils/Host/HostTlsHelper.ts` at `9d77202ce4e`).
//!
//! Reuses [`crate::vmware::tls::VSphereHttpTransport`] for TLS targets so full
//! certificate chain/hostname validation or exact SHA-256 fingerprint pinning runs
//! BEFORE a single HTTP byte or credential is written to the socket.

use crate::host::types::{
    HostCollectionErrorCode, HostIdentityFingerprint, HostPresentedIdentity,
    HostPresentedIdentityKind,
};
use crate::trusted_ca::TrustedCas;
use crate::vmware::address::is_forbidden_vcenter_ip;
use crate::vmware::tls::{
    VMwarePresentedCertificate, VSphereHttpRequest, VSphereHttpTransport, VSphereTransport,
    VSphereTransportError,
};
use async_trait::async_trait;
use bytes::Bytes;
use http::header::{HeaderName, HeaderValue};
use http::{Method, Request};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use thiserror::Error;
use tokio::net::TcpStream;
use tokio::sync::Mutex as AsyncMutex;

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

/// Converts a [`VMwarePresentedCertificate`] into [`HostPresentedIdentity`].
pub fn presented_identity_from_vmware_cert(
    cert: &VMwarePresentedCertificate,
) -> HostPresentedIdentity {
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

/// Maps a [`VSphereTransportError`] into a [`HostTransportError`].
pub fn map_vsphere_transport_error(err: VSphereTransportError) -> HostTransportError {
    match err {
        VSphereTransportError::CertificateUntrusted { message, cert } => {
            HostTransportError::CertificateUntrusted {
                message,
                identity: Box::new(presented_identity_from_vmware_cert(&cert)),
            }
        }
        VSphereTransportError::CertificateChanged { message, cert } => {
            HostTransportError::CertificateChanged {
                message,
                identity: Box::new(presented_identity_from_vmware_cert(&cert)),
            }
        }
        VSphereTransportError::ConnectionTimedOut(msg)
        | VSphereTransportError::RequestTimedOut(msg) => HostTransportError::Timeout(msg),
        VSphereTransportError::AddressNotFound(msg) => HostTransportError::Unreachable {
            code: "ENOTFOUND".to_string(),
            message: msg,
        },
        VSphereTransportError::ConnectionRefused(msg) => HostTransportError::Unreachable {
            code: "ECONNREFUSED".to_string(),
            message: msg,
        },
        VSphereTransportError::ConnectionFailed { code, message } => {
            HostTransportError::Unreachable {
                code: code.to_string(),
                message,
            }
        }
        VSphereTransportError::AddressNotAllowed(msg) => HostTransportError::InvalidTarget(msg),
        VSphereTransportError::TlsFailed(msg) | VSphereTransportError::ResponseTooLarge(msg) => {
            HostTransportError::ProtocolError(msg)
        }
    }
}

/// Validates and resolves a host target address into DNS-pinned IPs (`resolvePinnedAddresses`).
///
/// Blocks loopback (`127/8`, `::1`), link-local/cloud metadata (`169.254/16`, `fe80::/10`),
/// unspecified (`0.0.0.0`, `::`), multicast, and IPv4-mapped equivalents while allowing
/// RFC-1918 / ULA private network hosts.
pub async fn resolve_pinned_addresses(
    host: &str,
    port: u16,
) -> Result<Vec<IpAddr>, HostTransportError> {
    let clean = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    if clean.is_empty() {
        return Err(HostTransportError::InvalidTarget(
            "Host collection target address is empty.".to_string(),
        ));
    }
    let lower = clean.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "metadata.google.internal"
        || lower == "metadata"
        || lower == "instance-data"
    {
        return Err(HostTransportError::InvalidTarget(format!(
            "Host collection target '{clean}' is not allowed (loopback or metadata address)."
        )));
    }

    if let Ok(ip) = clean.parse::<IpAddr>() {
        if is_forbidden_vcenter_ip(ip) {
            return Err(HostTransportError::InvalidTarget(format!(
                "Host collection target IP {ip} is not allowed (loopback, link-local, or metadata)."
            )));
        }
        return Ok(vec![ip]);
    }

    let lookup = tokio::time::timeout(
        DEFAULT_HOST_CONNECT_TIMEOUT,
        tokio::net::lookup_host((clean, port)),
    )
    .await
    .map_err(|_| HostTransportError::Timeout(format!("DNS lookup for {clean} timed out.")))?
    .map_err(|err| HostTransportError::Unreachable {
        code: "ENOTFOUND".to_string(),
        message: format!("DNS lookup failed for {clean}: {err}"),
    })?;

    let mut unique = Vec::new();
    for sock in lookup {
        let ip = sock.ip();
        if is_forbidden_vcenter_ip(ip) {
            return Err(HostTransportError::InvalidTarget(format!(
                "Host collection target '{clean}' resolved to forbidden IP {ip}."
            )));
        }
        if !unique.contains(&ip) {
            unique.push(ip);
        }
    }

    if unique.is_empty() {
        return Err(HostTransportError::Unreachable {
            code: "ENOTFOUND".to_string(),
            message: format!("DNS lookup returned no addresses for {clean}."),
        });
    }

    Ok(unique)
}

/// Abstract HTTP/HTTPS keep-alive client used by WinRM and Redfish host collectors.
#[async_trait]
pub trait HostHttpClient: Send + Sync + std::fmt::Debug {
    /// Sends one HTTP request on the underlying keep-alive session.
    async fn request(&self, req: HostHttpRequest) -> Result<HostHttpResponse, HostTransportError>;
}

/// Live HTTP/HTTPS keep-alive client matching `createHostHttpClient`.
pub struct LiveHostHttpClient {
    inner: LiveHostHttpInner,
}

enum LiveHostHttpInner {
    Https(VSphereHttpTransport),
    PlainHttp(PlainHttpKeepAliveClient),
}

impl std::fmt::Debug for LiveHostHttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.inner {
            LiveHostHttpInner::Https(t) => {
                f.debug_tuple("LiveHostHttpClient::Https").field(t).finish()
            }
            LiveHostHttpInner::PlainHttp(t) => f
                .debug_tuple("LiveHostHttpClient::PlainHttp")
                .field(t)
                .finish(),
        }
    }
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
        if use_tls {
            let normalized_pin =
                HostIdentityFingerprint::normalize(trusted_identity_fingerprint.as_deref());
            let transport = VSphereHttpTransport::new(
                clean_host,
                port,
                pinned_addresses,
                normalized_pin,
                trusted_cas,
            )
            .with_limits(
                DEFAULT_HOST_CONNECT_TIMEOUT,
                DEFAULT_HOST_REQUEST_TIMEOUT,
                DEFAULT_HOST_MAX_RESPONSE_BYTES,
            );
            Self {
                inner: LiveHostHttpInner::Https(transport),
            }
        } else {
            Self {
                inner: LiveHostHttpInner::PlainHttp(PlainHttpKeepAliveClient {
                    host: clean_host,
                    port,
                    pinned_addresses,
                    connect_timeout: DEFAULT_HOST_CONNECT_TIMEOUT,
                    request_timeout: DEFAULT_HOST_REQUEST_TIMEOUT,
                    max_response_bytes: DEFAULT_HOST_MAX_RESPONSE_BYTES,
                    sender: AsyncMutex::new(None),
                }),
            }
        }
    }
}

#[async_trait]
impl HostHttpClient for LiveHostHttpClient {
    async fn request(&self, req: HostHttpRequest) -> Result<HostHttpResponse, HostTransportError> {
        match &self.inner {
            LiveHostHttpInner::Https(transport) => {
                let resp = transport
                    .send(VSphereHttpRequest {
                        method: req.method,
                        path: req.path,
                        headers: req.headers,
                        body: req.body,
                    })
                    .await
                    .map_err(map_vsphere_transport_error)?;
                Ok(HostHttpResponse {
                    status_code: resp.status,
                    headers: resp.headers,
                    body: resp.body,
                })
            }
            LiveHostHttpInner::PlainHttp(plain) => plain.request(req).await,
        }
    }
}

struct PlainHttpKeepAliveClient {
    host: String,
    port: u16,
    pinned_addresses: Vec<IpAddr>,
    connect_timeout: Duration,
    request_timeout: Duration,
    max_response_bytes: usize,
    sender: AsyncMutex<Option<http1::SendRequest<Full<Bytes>>>>,
}

impl std::fmt::Debug for PlainHttpKeepAliveClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlainHttpKeepAliveClient")
            .field("host", &self.host)
            .field("port", &self.port)
            .finish()
    }
}

impl PlainHttpKeepAliveClient {
    async fn open_sender(&self) -> Result<http1::SendRequest<Full<Bytes>>, HostTransportError> {
        let mut last_err: Option<HostTransportError> = None;
        for ip in &self.pinned_addresses {
            let addr = SocketAddr::new(*ip, self.port);
            let tcp =
                match tokio::time::timeout(self.connect_timeout, TcpStream::connect(addr)).await {
                    Ok(Ok(stream)) => stream,
                    Ok(Err(io_err)) => {
                        last_err = Some(classify_io_error(&io_err));
                        continue;
                    }
                    Err(_) => {
                        last_err = Some(HostTransportError::Timeout(format!(
                            "Timed out connecting to {}:{}",
                            self.host, self.port
                        )));
                        continue;
                    }
                };
            let _ = tcp.set_nodelay(true);
            let io = TokioIo::new(tcp);
            let (sender, conn) = http1::handshake(io)
                .await
                .map_err(|e| HostTransportError::ProtocolError(e.to_string()))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            return Ok(sender);
        }
        Err(last_err.unwrap_or_else(|| HostTransportError::Unreachable {
            code: "EHOSTUNREACH".to_string(),
            message: format!("Could not connect to {}:{}", self.host, self.port),
        }))
    }

    async fn request(&self, req: HostHttpRequest) -> Result<HostHttpResponse, HostTransportError> {
        let mut guard = self.sender.lock().await;
        let reuse = guard.as_ref().is_some_and(|s| !s.is_closed());
        if !reuse {
            *guard = Some(self.open_sender().await?);
        }
        let sender = match guard.as_mut() {
            Some(s) => s,
            None => {
                return Err(HostTransportError::ProtocolError(
                    "HTTP sender missing".to_string(),
                ));
            }
        };

        let method = Method::from_bytes(req.method.as_bytes())
            .map_err(|e| HostTransportError::ProtocolError(e.to_string()))?;
        let host_header = if self.port == 80 {
            self.host.clone()
        } else if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        };
        let body_bytes = Bytes::from(req.body.unwrap_or_default().into_bytes());
        let mut builder = Request::builder()
            .method(method)
            .uri(&req.path)
            .header("Host", host_header)
            .header("Connection", "keep-alive")
            .header("Content-Length", body_bytes.len().to_string());

        for (k, v) in &req.headers {
            let name = HeaderName::from_bytes(k.as_bytes())
                .map_err(|e| HostTransportError::ProtocolError(e.to_string()))?;
            let val = HeaderValue::from_str(v)
                .map_err(|e| HostTransportError::ProtocolError(e.to_string()))?;
            builder = builder.header(name, val);
        }

        let http_req = builder
            .body(Full::new(body_bytes))
            .map_err(|e| HostTransportError::ProtocolError(e.to_string()))?;

        let response = tokio::time::timeout(self.request_timeout, sender.send_request(http_req))
            .await
            .map_err(|_| {
                *guard = None;
                HostTransportError::Timeout(format!(
                    "Request to {}:{}{} timed out after {}ms.",
                    self.host,
                    self.port,
                    req.path,
                    self.request_timeout.as_millis()
                ))
            })?
            .map_err(|e| {
                *guard = None;
                HostTransportError::Unreachable {
                    code: "ECONNRESET".to_string(),
                    message: e.to_string(),
                }
            })?;

        let status_code = response.status().as_u16();
        let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, val) in response.headers() {
            if let Ok(s) = val.to_str() {
                headers
                    .entry(name.as_str().to_ascii_lowercase())
                    .or_default()
                    .push(s.to_string());
            }
        }

        let mut body_buf = Vec::new();
        let mut body_stream = response.into_body();
        while let Some(frame_res) = tokio::time::timeout(self.request_timeout, body_stream.frame())
            .await
            .map_err(|_| {
                *guard = None;
                HostTransportError::Timeout(format!(
                    "Reading response from {}:{}{} timed out.",
                    self.host, self.port, req.path
                ))
            })?
        {
            let frame = frame_res.map_err(|e| {
                *guard = None;
                HostTransportError::ProtocolError(e.to_string())
            })?;
            if let Ok(data) = frame.into_data() {
                if body_buf.len() + data.len() > self.max_response_bytes {
                    *guard = None;
                    return Err(HostTransportError::ProtocolError(format!(
                        "Response from {}:{}{} exceeded {} bytes.",
                        self.host, self.port, req.path, self.max_response_bytes
                    )));
                }
                body_buf.extend_from_slice(&data);
            }
        }

        let body = String::from_utf8_lossy(&body_buf).into_owned();
        Ok(HostHttpResponse {
            status_code,
            headers,
            body,
        })
    }
}

fn classify_io_error(err: &std::io::Error) -> HostTransportError {
    let code = match err.kind() {
        ErrorKind::ConnectionRefused => "ECONNREFUSED",
        ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof => "ECONNRESET",
        ErrorKind::TimedOut => return HostTransportError::Timeout(err.to_string()),
        ErrorKind::HostUnreachable => "EHOSTUNREACH",
        ErrorKind::NetworkUnreachable => "ENETUNREACH",
        _ => "EHOSTUNREACH",
    };
    HostTransportError::Unreachable {
        code: code.to_string(),
        message: err.to_string(),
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
}
