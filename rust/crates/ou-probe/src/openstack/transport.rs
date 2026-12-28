//! Verified multi-fingerprint HTTPS/1.1 keep-alive transport, Swift `/recon` plain-HTTP
//! exception, SSRF-checked DNS pinning, certificate expiry capture, and error classification
//! for OpenStack (`OpenStackTls.ts`, `OpenStackHttp.ts`, `OpenStackCollectionErrors.ts` at
//! `9d77202ce4e`).

use crate::openstack::types::{
    get_catalog_url_refusal, OpenStackCollectionErrorCode, OpenStackPresentedCertificate,
};
use crate::pinned_tls::{
    self, CertRejection, PinPolicy, PinnedHttpClient, PinnedHttpConfig, PinnedHttpError,
    PinnedHttpRequest, ResolveAddressError, TransportScheme,
};
use crate::trusted_ca::TrustedCas;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;
use url::Url;

/// HTTP request sent over [`OpenStackTransport`] (`OpenStackHttpRequest`).
#[derive(Clone)]
pub struct OpenStackHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
    pub timeout_in_ms: u64,
}

impl fmt::Debug for OpenStackHttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let header_names: Vec<&str> = self.headers.keys().map(String::as_str).collect();
        f.debug_struct("OpenStackHttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("header_names", &header_names)
            .field("body_len", &self.body.as_ref().map(String::len))
            .field("timeout_in_ms", &self.timeout_in_ms)
            .finish()
    }
}

/// HTTP response returned by [`OpenStackTransport`] (`OpenStackHttpResponse`).
#[derive(Clone)]
pub struct OpenStackHttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, Vec<String>>,
    pub body: String,
}

impl fmt::Debug for OpenStackHttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let header_names: Vec<&str> = self.headers.keys().map(String::as_str).collect();
        f.debug_struct("OpenStackHttpResponse")
            .field("status", &self.status)
            .field("header_names", &header_names)
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl OpenStackHttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .and_then(|vals| vals.first())
            .map(String::as_str)
    }
}

/// Callback invoked whenever a TLS handshake completes on a new OpenStack connection,
/// before the certificate trust decision (`onCertificate` in `OpenStackTls.ts`).
pub type CertificateObserver = Arc<dyn Fn(OpenStackPresentedCertificate) + Send + Sync>;

/// Alias for [`CertificateObserver`].
pub type OnCertificateFn = CertificateObserver;

/// Resolver hook (`(url: &str) -> Vec<IpAddr>`).
pub type OpenStackResolveFn = Arc<
    dyn Fn(
            String,
        )
            -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, OpenStackTransportError>> + Send>>
        + Send
        + Sync,
>;

/// Alias for [`OpenStackResolveFn`].
pub type ResolveFn = OpenStackResolveFn;

/// Structured transport/API error raised by OpenStack clients and transports.
#[derive(Debug, Clone)]
pub enum OpenStackTransportError {
    /// Collector-level explicit error (`OpenStackCollectionError`).
    Collection {
        code: OpenStackCollectionErrorCode,
        message: String,
    },
    /// OpenStack API error (`OpenStackApiError`).
    Api {
        kind: OpenStackApiErrorKind,
        status: u16,
        url: String,
        message: String,
    },
    /// Collection deadline exceeded (`OpenStackBudgetExceededError`).
    BudgetExceeded(String),
    /// Peer certificate is untrusted (`OpenStackCertificateError { kind: "untrusted" }`).
    CertificateUntrusted {
        message: String,
        cert: Box<OpenStackPresentedCertificate>,
    },
    /// Peer certificate does not match any pinned fingerprint (`OpenStackCertificateError { kind: "changed" }`).
    CertificateChanged {
        message: String,
        cert: Box<OpenStackPresentedCertificate>,
    },
    /// Catalog or target URL refused before sending (`OpenStackEndpointRefusedError`).
    EndpointRefused { kind: &'static str, message: String },
    /// DNS lookup failed.
    AddressNotFound { host: String, detail: String },
    /// Resolved IP is forbidden (loopback/link-local/metadata).
    AddressNotAllowed { host: String, detail: String },
    /// TCP connection refused.
    ConnectionRefused(String),
    /// TCP/TLS connect timed out (`OpenStackConnectTimeoutError`).
    ConnectTimedOut(String),
    /// Individual HTTP request timed out (`OpenStackRequestTimeoutError`).
    RequestTimedOut(String),
    /// Response body exceeded ceiling (`OpenStackResponseTooLargeError`).
    ResponseTooLarge(String),
    /// Other socket/network error.
    ConnectionFailed { code: String, message: String },
    /// TLS handshake/protocol error.
    TlsFailed(String),
}

impl fmt::Display for OpenStackTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Collection { message, .. }
            | Self::Api { message, .. }
            | Self::BudgetExceeded(message)
            | Self::CertificateUntrusted { message, .. }
            | Self::CertificateChanged { message, .. }
            | Self::EndpointRefused { message, .. }
            | Self::ConnectionRefused(message)
            | Self::ConnectTimedOut(message)
            | Self::RequestTimedOut(message)
            | Self::ResponseTooLarge(message)
            | Self::ConnectionFailed { message, .. }
            | Self::TlsFailed(message) => write!(f, "{message}"),
            Self::AddressNotFound { detail, .. } | Self::AddressNotAllowed { detail, .. } => {
                write!(f, "{detail}")
            }
        }
    }
}

/// API error classification (`OpenStackApiErrorKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenStackApiErrorKind {
    Refused,
    Absent,
    Overloaded,
    Failing,
    Malformed,
}

impl OpenStackTransportError {
    pub fn is_connection_reset(&self) -> bool {
        matches!(
            self,
            Self::ConnectionFailed { code, .. } if code == "ECONNRESET" || code == "EPIPE"
        )
    }
}

/// Classified OpenStack error (`ClassifiedOpenStackError`).
#[derive(Debug, Clone)]
pub struct ClassifiedOpenStackError {
    pub code: OpenStackCollectionErrorCode,
    pub message: String,
    pub presented_certificate: Option<OpenStackPresentedCertificate>,
}

impl ClassifiedOpenStackError {
    pub fn new(code: OpenStackCollectionErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            presented_certificate: None,
        }
    }
}

/// Classifies an [`OpenStackTransportError`] into Node's exact error code & message
/// (`classifyOpenStackError` in `OpenStackCollectionErrors.ts`).
pub fn classify_openstack_error(
    error: &OpenStackTransportError,
    host: &str,
    port: u16,
) -> ClassifiedOpenStackError {
    let where_str = format!("{host}:{port}");
    match error {
        OpenStackTransportError::Collection { code, message } => {
            ClassifiedOpenStackError::new(*code, message.clone())
        }
        OpenStackTransportError::CertificateUntrusted { message, cert } => {
            ClassifiedOpenStackError {
                code: OpenStackCollectionErrorCode::UntrustedCertificate,
                message: message.clone(),
                presented_certificate: Some((**cert).clone()),
            }
        }
        OpenStackTransportError::CertificateChanged { message, cert } => ClassifiedOpenStackError {
            code: OpenStackCollectionErrorCode::CertificateChanged,
            message: message.clone(),
            presented_certificate: Some((**cert).clone()),
        },
        OpenStackTransportError::EndpointRefused { kind, message } => {
            let code = match *kind {
                "forbidden" => OpenStackCollectionErrorCode::AddressNotAllowed,
                "insecure" => OpenStackCollectionErrorCode::InsecureEndpoint,
                _ => OpenStackCollectionErrorCode::InvalidAddress,
            };
            ClassifiedOpenStackError::new(code, message.clone())
        }
        OpenStackTransportError::Api { kind, message, .. } => {
            let code = match kind {
                OpenStackApiErrorKind::Refused => OpenStackCollectionErrorCode::NoPermission,
                OpenStackApiErrorKind::Overloaded => {
                    OpenStackCollectionErrorCode::ServiceOverloaded
                }
                _ => OpenStackCollectionErrorCode::ApiError,
            };
            ClassifiedOpenStackError::new(code, message.clone())
        }
        OpenStackTransportError::BudgetExceeded(msg) => {
            ClassifiedOpenStackError::new(OpenStackCollectionErrorCode::TimedOut, msg.clone())
        }
        OpenStackTransportError::ConnectTimedOut(msg) => ClassifiedOpenStackError::new(
            OpenStackCollectionErrorCode::ConnectionTimedOut,
            format!(
                "The probe got no answer from {where_str}: {msg} Allow the probe's machine to reach it on TCP {port}, or pick a probe in the cloud's network."
            ),
        ),
        OpenStackTransportError::RequestTimedOut(msg) => ClassifiedOpenStackError::new(
            OpenStackCollectionErrorCode::TimedOut,
            format!("{msg} It may be overloaded. Collect less often, or check its health."),
        ),
        OpenStackTransportError::ResponseTooLarge(msg) => {
            ClassifiedOpenStackError::new(OpenStackCollectionErrorCode::ApiError, msg.clone())
        }
        OpenStackTransportError::AddressNotFound { host: h, .. } => {
            let target = if h.is_empty() { host } else { h.as_str() };
            ClassifiedOpenStackError::new(
                OpenStackCollectionErrorCode::AddressNotFound,
                format!(
                    "The probe cannot find {target} in DNS. Check the spelling, or use an IP address."
                ),
            )
        }
        OpenStackTransportError::AddressNotAllowed { host: h, .. } => {
            let target = if h.is_empty() { host } else { h.as_str() };
            ClassifiedOpenStackError::new(
                OpenStackCollectionErrorCode::AddressNotAllowed,
                format!(
                    "The probe does not connect to {target}: it is, or resolves to, a loopback, link-local, cloud metadata or other reserved address. Use the address the API answers on in your network."
                ),
            )
        }
        OpenStackTransportError::ConnectionRefused(_) => ClassifiedOpenStackError::new(
            OpenStackCollectionErrorCode::ConnectionRefused,
            format!("{where_str} refused the connection: nothing listens on port {port} there."),
        ),
        OpenStackTransportError::TlsFailed(msg) => ClassifiedOpenStackError::new(
            OpenStackCollectionErrorCode::TlsFailed,
            format!("The secure connection to {where_str} failed: {msg}"),
        ),
        OpenStackTransportError::ConnectionFailed { code, message } => match code.as_str() {
            "ENOTFOUND" | "EAI_AGAIN" | "EAI_NONAME" | "EAI_NODATA" => {
                ClassifiedOpenStackError::new(
                    OpenStackCollectionErrorCode::AddressNotFound,
                    format!(
                        "The probe cannot find {host} in DNS ({code}). Check the spelling, or use an IP address."
                    ),
                )
            }
            "ECONNREFUSED" => ClassifiedOpenStackError::new(
                OpenStackCollectionErrorCode::ConnectionRefused,
                format!(
                    "{where_str} refused the connection: nothing listens on port {port} there."
                ),
            ),
            "ETIMEDOUT" | "ESOCKETTIMEDOUT" => ClassifiedOpenStackError::new(
                OpenStackCollectionErrorCode::ConnectionTimedOut,
                format!(
                    "The probe got no answer from {where_str} ({code}). Allow the probe's machine to reach it on TCP {port}, or pick a probe in the cloud's network."
                ),
            ),
            "EHOSTUNREACH" | "ENETUNREACH" | "ECONNRESET" | "EPIPE" | "ECONNABORTED"
            | "EADDRNOTAVAIL" => ClassifiedOpenStackError::new(
                OpenStackCollectionErrorCode::ConnectionFailed,
                format!("The probe could not connect to {where_str} ({code}): {message}"),
            ),
            other if other == "EPROTO" || other.starts_with("ERR_SSL") || other.starts_with("ERR_TLS") => {
                ClassifiedOpenStackError::new(
                    OpenStackCollectionErrorCode::TlsFailed,
                    format!(
                        "The secure connection to {where_str} failed ({code}): {message} Check that the address points at an HTTPS port."
                    ),
                )
            }
            _ => ClassifiedOpenStackError::new(
                OpenStackCollectionErrorCode::Internal,
                format!("The probe could not read {where_str}: {message}"),
            ),
        },
    }
}

/// Extracts an OpenStack API error message from JSON body (`readErrorMessage`, max 300 chars).
pub fn read_error_message(body: &str) -> Option<String> {
    const MAX_LEN: usize = 300;
    if body.is_empty() || body.len() > 1024 * 1024 {
        return None;
    }
    let parsed: Value = serde_json::from_str(body).ok()?;
    let record = parsed.as_object()?;

    let shorten = |text: &str| -> String {
        let trimmed = text.trim();
        let chars: Vec<char> = trimmed.chars().collect();
        if chars.len() > MAX_LEN {
            let prefix: String = chars[..MAX_LEN - 1].iter().collect();
            format!("{prefix}…")
        } else {
            trimmed.to_string()
        }
    };

    if let Some(detail) = record
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_object)
        .and_then(|e| e.get("detail"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Some(shorten(detail));
    }

    if let Some(msg) = record
        .get("message")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Some(shorten(msg));
    }

    for val in record.values() {
        if let Some(msg) = val
            .as_object()
            .and_then(|o| o.get("message"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return Some(shorten(msg));
        }
    }

    None
}

/// Swift `/recon/` plain-HTTP exception (`isSwiftReconRequest` in `OpenStackHttp.ts`).
/// Allows ONLY tokenless `GET http://<host>/recon/...` with no body.
pub fn is_swift_recon_request(request: &OpenStackHttpRequest) -> bool {
    let Ok(parsed) = Url::parse(&request.url) else {
        return false;
    };
    parsed.scheme() == "http"
        && request.method.eq_ignore_ascii_case("GET")
        && request.body.as_deref().is_none_or(str::is_empty)
        && parsed.path().starts_with("/recon/")
        && !request
            .headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("x-auth-token"))
}

pub(super) fn format_cert_rejection(
    host: &str,
    port: u16,
    rejection: CertRejection,
) -> OpenStackTransportError {
    match rejection {
        CertRejection::Changed { cert, .. } => {
            let presented =
                OpenStackPresentedCertificate::from_vmware(*cert, host.to_string(), port);
            OpenStackTransportError::CertificateChanged {
                message: format!(
                    "{host}:{port} presented a certificate that is not one of those trusted for this cloud (SHA-256 {}). Nothing was sent. If it was renewed, or this service has a certificate of its own, check the new fingerprint and trust it.",
                    presented.fingerprint256
                ),
                cert: Box::new(presented),
            }
        }
        CertRejection::Untrusted { cert, reason } => {
            if cert.fingerprint256.is_empty() {
                let presented =
                    OpenStackPresentedCertificate::from_vmware(*cert, host.to_string(), port);
                return OpenStackTransportError::CertificateUntrusted {
                    message: format!("{host}:{port} presented no certificate."),
                    cert: Box::new(presented),
                };
            }
            let presented =
                OpenStackPresentedCertificate::from_vmware(*cert, host.to_string(), port);
            let subject_text = if presented.subject.is_empty() {
                "an unnamed subject"
            } else {
                presented.subject.as_str()
            };
            let issuer_text = if presented.issuer.is_empty() {
                "an unnamed issuer"
            } else {
                presented.issuer.as_str()
            };
            OpenStackTransportError::CertificateUntrusted {
                message: format!(
                    "{host}:{port}'s certificate is not trusted by the probe ({reason}). Issued to {subject_text} by {issuer_text}, SHA-256 {}. Nothing was sent. Check this fingerprint against the API's certificate and trust it.",
                    presented.fingerprint256
                ),
                cert: Box::new(presented),
            }
        }
    }
}

/// Abstract HTTP transport for OpenStack clients (live verified TLS + test mocks).
#[async_trait]
pub trait OpenStackTransport: Send + Sync + fmt::Debug {
    async fn send(
        &self,
        request: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError>;
}

/// Resolves an OpenStack URL's origin and SSRF-validates every IP (`resolveOpenStackAddress`).
pub async fn resolve_openstack_url(url_str: &str) -> Result<Vec<IpAddr>, OpenStackTransportError> {
    let parsed = Url::parse(url_str).map_err(|_| OpenStackTransportError::EndpointRefused {
        kind: "invalid",
        message: format!("Invalid URL: {url_str}"),
    })?;
    let host = parsed
        .host_str()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let port = parsed
        .port()
        .unwrap_or(if parsed.scheme() == "http" { 80 } else { 443 });
    pinned_tls::resolve_pinned_addresses(&host, port, None)
        .await
        .map_err(|err| match err {
            ResolveAddressError::EmptyHost | ResolveAddressError::ForbiddenAddress { .. } => {
                OpenStackTransportError::AddressNotAllowed {
                    detail: format!(
                        "The probe does not connect to {host}: it is, or resolves to, a loopback, link-local, cloud metadata or other reserved address."
                    ),
                    host,
                }
            }
            ResolveAddressError::NotFound { code, .. } => {
                OpenStackTransportError::AddressNotFound {
                    detail: format!("The probe cannot find {host} in DNS ({code})."),
                    host,
                }
            }
            ResolveAddressError::TimedOut { .. } => OpenStackTransportError::AddressNotFound {
                detail: format!("The probe cannot find {host} in DNS (ETIMEDOUT)."),
                host,
            },
        })
}

fn map_pinned_error(
    host: &str,
    port: u16,
    host_display: &str,
    err: PinnedHttpError,
) -> OpenStackTransportError {
    match err {
        PinnedHttpError::CertificateRejected(rejection) => {
            format_cert_rejection(host, port, rejection)
        }
        PinnedHttpError::ConnectionRefused { host, port, .. } => {
            OpenStackTransportError::ConnectionRefused(format!(
                "{host}:{port} refused the connection: nothing listens on port {port} there."
            ))
        }
        PinnedHttpError::ConnectTimedOut {
            host,
            port,
            timeout,
        } => OpenStackTransportError::ConnectTimedOut(format!(
            "{host}:{port} did not complete a TLS connection within {} seconds.",
            timeout.as_secs().max(1)
        )),
        PinnedHttpError::ConnectionFailed { code, detail, .. } => {
            OpenStackTransportError::ConnectionFailed {
                code: code.to_string(),
                message: detail,
            }
        }
        PinnedHttpError::TlsFailed { detail, .. } => OpenStackTransportError::TlsFailed(detail),
        PinnedHttpError::InvalidRequest(message) => OpenStackTransportError::EndpointRefused {
            kind: "invalid",
            message,
        },
        PinnedHttpError::RequestTimedOut { timeout, .. } => {
            let secs = (timeout.as_millis() as f64 / 1000.0).round().max(1.0) as u64;
            OpenStackTransportError::RequestTimedOut(format!(
                "{host_display} did not answer within {secs} seconds."
            ))
        }
        PinnedHttpError::ResponseTooLarge { max_bytes, .. } => {
            let mib = (max_bytes / (1024 * 1024)).max(1);
            OpenStackTransportError::ResponseTooLarge(format!(
                "{host_display} answered with more than {mib} MiB."
            ))
        }
    }
}

/// Live verified multi-host HTTPS/1.1 keep-alive transport (`createOpenStackTransport`),
/// backed by [`PinnedHttpClient`].
pub struct LiveOpenStackTransport {
    trusted_fingerprints: Vec<String>,
    resolve: OpenStackResolveFn,
    connect_timeout: Duration,
    max_response_bytes: usize,
    trusted_cas: TrustedCas,
    on_certificate: Option<CertificateObserver>,
    /// Cached DNS resolution per lowercase origin (`https://host:port`).
    resolved_cache: AsyncMutex<HashMap<String, Result<Vec<IpAddr>, OpenStackTransportError>>>,
    /// Verified HTTPS keep-alive client per lowercase `host:port`.
    clients: AsyncMutex<HashMap<String, Arc<PinnedHttpClient>>>,
}

impl fmt::Debug for LiveOpenStackTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveOpenStackTransport")
            .field(
                "trusted_fingerprints_count",
                &self.trusted_fingerprints.len(),
            )
            .field("connect_timeout", &self.connect_timeout)
            .field("max_response_bytes", &self.max_response_bytes)
            .finish()
    }
}

impl LiveOpenStackTransport {
    pub fn new(
        trusted_fingerprints: Vec<String>,
        resolve: OpenStackResolveFn,
        connect_timeout: Duration,
        max_response_bytes: usize,
        trusted_cas: TrustedCas,
        on_certificate: Option<CertificateObserver>,
    ) -> Self {
        Self {
            trusted_fingerprints,
            resolve,
            connect_timeout,
            max_response_bytes,
            trusted_cas,
            on_certificate,
            resolved_cache: AsyncMutex::new(HashMap::new()),
            clients: AsyncMutex::new(HashMap::new()),
        }
    }

    async fn resolve_origin(&self, origin: &str) -> Result<Vec<IpAddr>, OpenStackTransportError> {
        let key = origin.to_ascii_lowercase();
        {
            let guard = self.resolved_cache.lock().await;
            if let Some(cached) = guard.get(&key) {
                return cached.clone();
            }
        }
        let result = (self.resolve)(origin.to_string()).await;
        self.resolved_cache.lock().await.insert(key, result.clone());
        result
    }

    fn build_https_client(&self, host: &str, port: u16, pinned: Vec<IpAddr>) -> PinnedHttpClient {
        let observer = self.on_certificate.as_ref().map(|cb| {
            let cb = Arc::clone(cb);
            let host_owned = host.to_string();
            let adapted: pinned_tls::CertificateObserver = Arc::new(move |cert| {
                cb(OpenStackPresentedCertificate::from_vmware(
                    cert.clone(),
                    host_owned.clone(),
                    port,
                ));
            });
            adapted
        });
        PinnedHttpClient::new(PinnedHttpConfig {
            host: host.to_string(),
            port,
            pinned_addresses: pinned,
            scheme: TransportScheme::Https {
                pin_policy: PinPolicy::from_list(self.trusted_fingerprints.clone()),
                trusted_cas: self.trusted_cas.clone(),
                on_certificate: observer,
            },
            connect_timeout: self.connect_timeout,
            default_request_timeout: Duration::from_secs(30),
            max_response_bytes: self.max_response_bytes,
            send_accept_encoding_identity: true,
            send_connection_keep_alive: false,
        })
    }

    fn build_pinned_request(url: &Url, request: OpenStackHttpRequest) -> PinnedHttpRequest {
        let path = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        };
        PinnedHttpRequest {
            method: request.method,
            path,
            headers: request.headers,
            body: request.body,
            timeout_override: Some(Duration::from_millis(request.timeout_in_ms.max(1))),
        }
    }

    fn host_display(url: &Url) -> String {
        match url.port() {
            Some(p) => format!("{}:{p}", url.host_str().unwrap_or_default()),
            None => url.host_str().unwrap_or_default().to_string(),
        }
    }

    async fn send_plain_swift_recon(
        &self,
        url: &Url,
        request: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        let origin = url.origin().ascii_serialization();
        let pinned = self.resolve_origin(&origin).await?;
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let port = url.port().unwrap_or(80);
        let host_display = Self::host_display(url);
        let client = PinnedHttpClient::new(PinnedHttpConfig {
            host: host.to_string(),
            port,
            pinned_addresses: pinned,
            scheme: TransportScheme::PlainHttp,
            connect_timeout: self.connect_timeout,
            default_request_timeout: Duration::from_secs(30),
            max_response_bytes: self.max_response_bytes,
            send_accept_encoding_identity: true,
            send_connection_keep_alive: false,
        });
        let resp = client
            .send(&Self::build_pinned_request(url, request))
            .await
            .map_err(|err| map_pinned_error(host, port, &host_display, err))?;
        Ok(OpenStackHttpResponse {
            status: resp.status,
            headers: resp.headers,
            body: resp.body,
        })
    }
}

#[async_trait]
impl OpenStackTransport for LiveOpenStackTransport {
    async fn send(
        &self,
        request: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        if is_swift_recon_request(&request) {
            let url =
                Url::parse(&request.url).map_err(|_| OpenStackTransportError::EndpointRefused {
                    kind: "invalid",
                    message: format!("Invalid URL: {}", request.url),
                })?;
            return self.send_plain_swift_recon(&url, request).await;
        }

        if let Some(refusal) = get_catalog_url_refusal(&request.url) {
            return Err(OpenStackTransportError::EndpointRefused {
                kind: refusal.code,
                message: refusal.message,
            });
        }

        let url =
            Url::parse(&request.url).map_err(|_| OpenStackTransportError::EndpointRefused {
                kind: "invalid",
                message: format!("Invalid URL: {}", request.url),
            })?;
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        let port = url.port().unwrap_or(443);
        let origin = url.origin().ascii_serialization();
        let pinned = self.resolve_origin(&origin).await?;
        let pool_key = format!("{host}:{port}");
        let host_display = Self::host_display(&url);

        let client = {
            let mut map = self.clients.lock().await;
            Arc::clone(
                map.entry(pool_key)
                    .or_insert_with(|| Arc::new(self.build_https_client(&host, port, pinned))),
            )
        };

        let resp = client
            .send(&Self::build_pinned_request(&url, request))
            .await
            .map_err(|err| map_pinned_error(&host, port, &host_display, err))?;
        Ok(OpenStackHttpResponse {
            status: resp.status,
            headers: resp.headers,
            body: resp.body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pinned_tls::PresentedCertificate;

    #[test]
    fn swift_recon_exception_blocks_tokens_and_non_recon_paths() {
        let ok = OpenStackHttpRequest {
            method: "GET".to_string(),
            url: "http://10.0.0.5:6200/recon/ringmd5".to_string(),
            headers: BTreeMap::new(),
            body: None,
            timeout_in_ms: 5000,
        };
        assert!(is_swift_recon_request(&ok));

        let mut with_token = ok.clone();
        with_token
            .headers
            .insert("X-Auth-Token".to_string(), "tok".to_string());
        assert!(!is_swift_recon_request(&with_token));

        let mut bad_path = ok.clone();
        bad_path.url = "http://10.0.0.5:6200/v1/AUTH_1".to_string();
        assert!(!is_swift_recon_request(&bad_path));
    }

    #[test]
    fn read_error_message_handles_all_openstack_error_envelopes() {
        assert_eq!(
            read_error_message(r#"{"errors":[{"detail":"No such resource"}]}"#).as_deref(),
            Some("No such resource")
        );
        assert_eq!(
            read_error_message(r#"{"NeutronError":{"message":"Quota exceeded"}}"#).as_deref(),
            Some("Quota exceeded")
        );
        assert_eq!(
            read_error_message(r#"{"error":{"message":"Invalid token"}}"#).as_deref(),
            Some("Invalid token")
        );
        assert_eq!(read_error_message("<html>502 Bad Gateway</html>"), None);
    }

    #[test]
    fn map_pinned_error_covers_every_pinned_http_error_variant() {
        let pc = Box::new(PresentedCertificate {
            fingerprint256: "AA:BB".into(),
            subject: "CN=os".into(),
            issuer: "CN=os".into(),
            valid_from: None,
            valid_to: None,
            subject_alt_name: None,
            is_self_signed: true,
            verification_error: None,
        });
        let cases = vec![
            PinnedHttpError::CertificateRejected(CertRejection::Untrusted {
                cert: pc.clone(),
                reason: "self-signed".into(),
            }),
            PinnedHttpError::CertificateRejected(CertRejection::Changed {
                cert: pc,
                expected_fingerprints: vec!["00:11".into()],
            }),
            PinnedHttpError::ConnectionRefused {
                host: "os".into(),
                port: 443,
                detail: "ref".into(),
            },
            PinnedHttpError::ConnectTimedOut {
                host: "os".into(),
                port: 443,
                timeout: Duration::from_secs(5),
            },
            PinnedHttpError::ConnectionFailed {
                code: "ECONNRESET",
                host: "os".into(),
                port: 443,
                detail: "rst".into(),
            },
            PinnedHttpError::TlsFailed {
                host: "os".into(),
                port: 443,
                detail: "tls".into(),
            },
            PinnedHttpError::InvalidRequest("bad".into()),
            PinnedHttpError::RequestTimedOut {
                host: "os".into(),
                port: 443,
                path: "/v3".into(),
                timeout: Duration::from_secs(5),
            },
            PinnedHttpError::ResponseTooLarge {
                host: "os".into(),
                port: 443,
                path: "/v3".into(),
                max_bytes: 2 * 1024 * 1024,
            },
        ];
        for err in cases {
            let mapped = map_pinned_error("os", 443, "os:443", err);
            assert!(!classify_openstack_error(&mapped, "os", 443)
                .message
                .is_empty());
        }
    }

    #[test]
    fn http_request_and_response_debug_redact_headers_and_bodies() {
        let mut req_headers = BTreeMap::new();
        req_headers.insert("X-Auth-Token".to_string(), "secret-token-value".to_string());
        let req = OpenStackHttpRequest {
            method: "POST".to_string(),
            url: "https://keystone.example/v3/auth/tokens".to_string(),
            headers: req_headers,
            body: Some("{\"password\":\"super-secret-pass\"}".to_string()),
            timeout_in_ms: 5_000,
        };
        let req_dbg = format!("{req:?}");
        assert!(!req_dbg.contains("secret-token-value"));
        assert!(!req_dbg.contains("super-secret-pass"));

        let mut resp_headers = BTreeMap::new();
        resp_headers.insert(
            "x-subject-token".to_string(),
            vec!["issued-token-secret".to_string()],
        );
        let resp = OpenStackHttpResponse {
            status: 201,
            headers: resp_headers,
            body: "sensitive-response-body".to_string(),
        };
        let resp_dbg = format!("{resp:?}");
        assert!(!resp_dbg.contains("issued-token-secret"));
        assert!(!resp_dbg.contains("sensitive-response-body"));
    }
}
