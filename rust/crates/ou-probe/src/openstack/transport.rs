//! Verified multi-fingerprint HTTPS/1.1 keep-alive transport, Swift `/recon` plain-HTTP
//! exception, SSRF-checked DNS pinning, certificate expiry capture, and error classification
//! for OpenStack (`OpenStackTls.ts`, `OpenStackHttp.ts`, `OpenStackCollectionErrors.ts` at
//! `9d77202ce4e`).

use crate::openstack::types::{
    get_catalog_url_refusal, OpenStackCollectionErrorCode, OpenStackPresentedCertificate,
};
use crate::trusted_ca::TrustedCas;
use crate::vmware::address::fingerprints_equal;
use crate::vmware::tls::{
    describe_der_certificate, resolve_vcenter_addresses, VSphereTransportError,
};
use async_trait::async_trait;
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1::{self, SendRequest};
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::Mutex as AsyncMutex;
use tokio_rustls::TlsConnector;
use url::Url;

/// HTTP request sent over [`OpenStackTransport`] (`OpenStackHttpRequest`).
#[derive(Debug, Clone)]
pub struct OpenStackHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
    pub timeout_in_ms: u64,
}

/// HTTP response returned by [`OpenStackTransport`] (`OpenStackHttpResponse`).
#[derive(Debug, Clone)]
pub struct OpenStackHttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, Vec<String>>,
    pub body: String,
}

impl OpenStackHttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .and_then(|vals| vals.first())
            .map(String::as_str)
    }

    pub fn header_values(&self, name: &str) -> Option<&[String]> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(Vec::as_slice)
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

    /// Whether the failure says the API was never reached (`isNoAnswer` in `OpenStackCollectionErrors.ts`).
    pub fn is_no_answer(&self) -> bool {
        !matches!(self, Self::Api { .. })
    }

    pub fn presented_certificate(&self) -> Option<&OpenStackPresentedCertificate> {
        match self {
            Self::CertificateUntrusted { cert, .. } | Self::CertificateChanged { cert, .. } => {
                Some(cert)
            }
            _ => None,
        }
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

/// Evaluates whether a peer certificate is acceptable under OpenStack's multi-fingerprint rule
/// (`judgeOpenStackCertificate` in `OpenStackTls.ts`).
pub fn judge_openstack_certificate(
    der: &[u8],
    authorized: bool,
    authorization_error: Option<&str>,
    trusted_fingerprints: &[String],
    host: &str,
    port: u16,
) -> Result<(), OpenStackTransportError> {
    if der.is_empty() {
        return Err(OpenStackTransportError::CertificateUntrusted {
            message: format!("{host}:{port} presented no certificate."),
            cert: Box::new(OpenStackPresentedCertificate {
                fingerprint256: String::new(),
                subject: String::new(),
                issuer: String::new(),
                valid_from: None,
                valid_to: None,
                subject_alt_name: None,
                is_self_signed: false,
                verification_error: Some(
                    authorization_error.unwrap_or("no certificate").to_string(),
                ),
                host: Some(host.to_string()),
                port: Some(port),
            }),
        });
    }

    let vmware_desc = describe_der_certificate(
        der,
        if authorized {
            None
        } else {
            authorization_error
        },
    );
    let presented = OpenStackPresentedCertificate::from_vmware(vmware_desc, host.to_string(), port);

    if !trusted_fingerprints.is_empty() {
        let is_trusted = trusted_fingerprints
            .iter()
            .any(|fp| fingerprints_equal(Some(fp), Some(&presented.fingerprint256)));
        if is_trusted {
            return Ok(());
        }
        return Err(OpenStackTransportError::CertificateChanged {
            message: format!(
                "{host}:{port} presented a certificate that is not one of those trusted for this cloud (SHA-256 {}). Nothing was sent. If it was renewed, or this service has a certificate of its own, check the new fingerprint and trust it.",
                presented.fingerprint256
            ),
            cert: Box::new(presented),
        });
    }

    if authorized {
        return Ok(());
    }

    let reason = authorization_error.unwrap_or("verification failed");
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
    Err(OpenStackTransportError::CertificateUntrusted {
        message: format!(
            "{host}:{port}'s certificate is not trusted by the probe ({reason}). Issued to {subject_text} by {issuer_text}, SHA-256 {}. Nothing was sent. Check this fingerprint against the API's certificate and trust it.",
            presented.fingerprint256
        ),
        cert: Box::new(presented),
    })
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
    resolve_vcenter_addresses(&host, port)
        .await
        .map_err(|err| match err {
            VSphereTransportError::AddressNotFound(detail) => {
                OpenStackTransportError::AddressNotFound { host, detail }
            }
            VSphereTransportError::AddressNotAllowed(detail) => {
                OpenStackTransportError::AddressNotAllowed { host, detail }
            }
            other => OpenStackTransportError::ConnectionFailed {
                code: "EIO".to_string(),
                message: other.to_string(),
            },
        })
}

#[derive(Debug, Clone)]
struct CapturedPeerCert {
    der: Vec<u8>,
    authorized: bool,
    authorization_error: Option<String>,
}

struct OpenStackCertVerifier {
    webpki: Arc<WebPkiServerVerifier>,
    captured: Arc<Mutex<Option<CapturedPeerCert>>>,
}

impl fmt::Debug for OpenStackCertVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenStackCertVerifier").finish()
    }
}

impl ServerCertVerifier for OpenStackCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let res = self.webpki.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        );
        let (authorized, authorization_error) = match res {
            Ok(_) => (true, None),
            Err(err) => (false, Some(err.to_string())),
        };
        *self.captured.lock() = Some(CapturedPeerCert {
            der: end_entity.as_ref().to_vec(),
            authorized,
            authorization_error,
        });
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.webpki.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.webpki.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.webpki.supported_verify_schemes()
    }
}

type HostSenderSlot = Arc<AsyncMutex<Option<SendRequest<Full<Bytes>>>>>;

/// Live verified multi-host HTTPS/1.1 keep-alive transport (`createOpenStackTransport`).
pub struct LiveOpenStackTransport {
    trusted_fingerprints: Vec<String>,
    resolve: OpenStackResolveFn,
    connect_timeout: Duration,
    max_response_bytes: usize,
    trusted_cas: TrustedCas,
    on_certificate: Option<CertificateObserver>,
    /// Cached DNS resolution per lowercase origin (`https://host:port`).
    resolved_cache: AsyncMutex<HashMap<String, Result<Vec<IpAddr>, OpenStackTransportError>>>,
    /// Verified HTTPS keep-alive sender per lowercase `host:port`.
    senders: AsyncMutex<HashMap<String, HostSenderSlot>>,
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
            senders: AsyncMutex::new(HashMap::new()),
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

    async fn open_https_sender(
        &self,
        host: &str,
        port: u16,
        pinned: &[IpAddr],
    ) -> Result<SendRequest<Full<Bytes>>, OpenStackTransportError> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        for cert in self.trusted_cas.certificates() {
            let _ = root_store.add(cert.clone());
        }
        let webpki = WebPkiServerVerifier::builder_with_provider(
            Arc::new(root_store),
            Arc::clone(&provider),
        )
        .build()
        .map_err(|e| OpenStackTransportError::TlsFailed(e.to_string()))?;

        let server_name = ServerName::try_from(host.to_string()).map_err(|_| {
            OpenStackTransportError::TlsFailed(format!("invalid TLS server name: {host}"))
        })?;

        let mut last_err: Option<OpenStackTransportError> = None;
        for &ip in pinned {
            let captured = Arc::new(Mutex::new(None));
            let verifier = Arc::new(OpenStackCertVerifier {
                webpki: Arc::clone(&webpki),
                captured: Arc::clone(&captured),
            });
            let mut cfg = ClientConfig::builder_with_provider(Arc::clone(&provider))
                .with_safe_default_protocol_versions()
                .map_err(|e| OpenStackTransportError::TlsFailed(e.to_string()))?
                .dangerous()
                .with_custom_certificate_verifier(verifier)
                .with_no_client_auth();
            cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
            let connector = TlsConnector::from(Arc::new(cfg));

            let sock_addr = SocketAddr::new(ip, port);
            let connect_secs = self.connect_timeout.as_secs().max(1);
            let tcp = match tokio::time::timeout(
                self.connect_timeout,
                TcpStream::connect(sock_addr),
            )
            .await
            {
                Ok(Ok(stream)) => stream,
                Ok(Err(io_err)) => {
                    last_err = Some(classify_io_error(host, port, &io_err));
                    continue;
                }
                Err(_) => {
                    last_err = Some(OpenStackTransportError::ConnectTimedOut(format!(
                        "{host}:{port} did not complete a TLS connection within {connect_secs} seconds."
                    )));
                    continue;
                }
            };

            let tls_stream = match tokio::time::timeout(
                self.connect_timeout,
                connector.connect(server_name.clone(), tcp),
            )
            .await
            {
                Ok(Ok(s)) => s,
                Ok(Err(io_err)) => {
                    last_err = Some(OpenStackTransportError::TlsFailed(io_err.to_string()));
                    continue;
                }
                Err(_) => {
                    last_err = Some(OpenStackTransportError::ConnectTimedOut(format!(
                        "{host}:{port} did not complete a TLS connection within {connect_secs} seconds."
                    )));
                    continue;
                }
            };

            // Notify certificate observer BEFORE judging so expired/untrusted certs are recorded!
            let cert_info = captured.lock().clone();
            if let Some(info) = cert_info.as_ref() {
                if let Some(observer) = self.on_certificate.as_ref() {
                    if !info.der.is_empty() {
                        let desc = describe_der_certificate(
                            &info.der,
                            if info.authorized {
                                None
                            } else {
                                info.authorization_error.as_deref()
                            },
                        );
                        observer(OpenStackPresentedCertificate::from_vmware(
                            desc,
                            host.to_string(),
                            port,
                        ));
                    }
                }
            }

            // Judge certificate BEFORE any HTTP bytes are written!
            let verdict = match cert_info {
                Some(info) => judge_openstack_certificate(
                    &info.der,
                    info.authorized,
                    info.authorization_error.as_deref(),
                    &self.trusted_fingerprints,
                    host,
                    port,
                ),
                None => judge_openstack_certificate(
                    &[],
                    false,
                    Some("no certificate"),
                    &self.trusted_fingerprints,
                    host,
                    port,
                ),
            };
            if let Err(cert_err) = verdict {
                drop(tls_stream);
                return Err(cert_err);
            }

            let (sender, conn) = http1::handshake(TokioIo::new(tls_stream))
                .await
                .map_err(|e| OpenStackTransportError::ConnectionFailed {
                    code: "ECONNRESET".to_string(),
                    message: e.to_string(),
                })?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            return Ok(sender);
        }

        Err(
            last_err.unwrap_or_else(|| OpenStackTransportError::ConnectionFailed {
                code: "ENOADDR".to_string(),
                message: format!("{host} has no address to connect to."),
            }),
        )
    }

    async fn send_on_sender(
        &self,
        sender: &mut SendRequest<Full<Bytes>>,
        url: &Url,
        request: &OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        let method = Method::from_bytes(request.method.as_bytes()).map_err(|_| {
            OpenStackTransportError::EndpointRefused {
                kind: "invalid",
                message: format!("invalid HTTP method: {}", request.method),
            }
        })?;
        let path_and_query = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        };
        let host_header = match url.port() {
            Some(p) => format!("{}:{p}", url.host_str().unwrap_or_default()),
            None => url.host_str().unwrap_or_default().to_string(),
        };
        let body_bytes = request
            .body
            .as_deref()
            .map(|s| Bytes::copy_from_slice(s.as_bytes()))
            .unwrap_or_default();

        let mut builder = http::Request::builder()
            .method(method)
            .uri(if path_and_query.is_empty() {
                "/"
            } else {
                path_and_query.as_str()
            })
            .header(http::header::HOST, &host_header)
            .header(http::header::ACCEPT_ENCODING, "identity");
        if request.body.is_some() {
            builder = builder.header(http::header::CONTENT_LENGTH, body_bytes.len());
        }
        for (k, v) in &request.headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                builder = builder.header(name, val);
            }
        }
        let req = builder.body(Full::new(body_bytes)).map_err(|e| {
            OpenStackTransportError::ConnectionFailed {
                code: "EINVAL".to_string(),
                message: e.to_string(),
            }
        })?;

        let timeout_dur = Duration::from_millis(request.timeout_in_ms.max(1));
        let timeout_secs = (request.timeout_in_ms as f64 / 1000.0).round().max(1.0) as u64;
        let max_bytes = self.max_response_bytes;
        let host_display = host_header.clone();

        tokio::time::timeout(timeout_dur, async {
            let resp = sender.send_request(req).await.map_err(|e| {
                OpenStackTransportError::ConnectionFailed {
                    code: "ECONNRESET".to_string(),
                    message: e.to_string(),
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
            let mut collected: Vec<u8> = Vec::new();
            while let Some(frame_res) = body_stream.frame().await {
                let frame = frame_res.map_err(|e| OpenStackTransportError::ConnectionFailed {
                    code: "ECONNRESET".to_string(),
                    message: e.to_string(),
                })?;
                if let Some(chunk) = frame.data_ref() {
                    if collected.len().saturating_add(chunk.len()) > max_bytes {
                        let mib = (max_bytes / (1024 * 1024)).max(1);
                        return Err(OpenStackTransportError::ResponseTooLarge(format!(
                            "{host_display} answered with more than {mib} MiB."
                        )));
                    }
                    collected.extend_from_slice(chunk);
                }
            }
            Ok(OpenStackHttpResponse {
                status,
                headers,
                body: String::from_utf8_lossy(&collected).into_owned(),
            })
        })
        .await
        .map_err(|_| {
            OpenStackTransportError::RequestTimedOut(format!(
                "{host_display} did not answer within {timeout_secs} seconds."
            ))
        })?
    }

    async fn send_plain_swift_recon(
        &self,
        url: &Url,
        request: &OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        let origin = url.origin().ascii_serialization();
        let pinned = self.resolve_origin(&origin).await?;
        let Some(&ip) = pinned.first() else {
            return Err(OpenStackTransportError::ConnectionFailed {
                code: "ENOADDR".to_string(),
                message: "Swift recon host resolved to no address.".to_string(),
            });
        };
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let port = url.port().unwrap_or(80);
        let tcp = tokio::time::timeout(
            self.connect_timeout,
            TcpStream::connect(SocketAddr::new(ip, port)),
        )
        .await
        .map_err(|_| {
            OpenStackTransportError::ConnectTimedOut(format!(
                "{host}:{port} did not connect in time."
            ))
        })?
        .map_err(|e| classify_io_error(host, port, &e))?;

        let (mut sender, conn) = http1::handshake(TokioIo::new(tcp)).await.map_err(|e| {
            OpenStackTransportError::ConnectionFailed {
                code: "ECONNRESET".to_string(),
                message: e.to_string(),
            }
        })?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        self.send_on_sender(&mut sender, url, request).await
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
            return self.send_plain_swift_recon(&url, &request).await;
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

        let slot = {
            let mut map = self.senders.lock().await;
            Arc::clone(
                map.entry(pool_key)
                    .or_insert_with(|| Arc::new(AsyncMutex::new(None))),
            )
        };

        let mut guard = slot.lock().await;
        if let Some(existing) = guard.as_mut() {
            if !existing.is_closed() {
                match self.send_on_sender(existing, &url, &request).await {
                    Ok(resp) => return Ok(resp),
                    Err(OpenStackTransportError::ConnectionFailed { .. }) => {
                        *guard = None;
                    }
                    Err(err) => return Err(err),
                }
            } else {
                *guard = None;
            }
        }

        let mut fresh = self.open_https_sender(&host, port, &pinned).await?;
        let res = self.send_on_sender(&mut fresh, &url, &request).await;
        if res.is_ok() && !fresh.is_closed() {
            *guard = Some(fresh);
        }
        res
    }
}

fn classify_io_error(host: &str, port: u16, err: &std::io::Error) -> OpenStackTransportError {
    let where_str = format!("{host}:{port}");
    match err.kind() {
        ErrorKind::ConnectionRefused => OpenStackTransportError::ConnectionRefused(format!(
            "{where_str} refused the connection: nothing listens on port {port} there."
        )),
        ErrorKind::TimedOut => {
            OpenStackTransportError::ConnectTimedOut(format!("{where_str} timed out (ETIMEDOUT)."))
        }
        ErrorKind::ConnectionReset => OpenStackTransportError::ConnectionFailed {
            code: "ECONNRESET".to_string(),
            message: err.to_string(),
        },
        ErrorKind::ConnectionAborted => OpenStackTransportError::ConnectionFailed {
            code: "ECONNABORTED".to_string(),
            message: err.to_string(),
        },
        ErrorKind::BrokenPipe => OpenStackTransportError::ConnectionFailed {
            code: "EPIPE".to_string(),
            message: err.to_string(),
        },
        ErrorKind::HostUnreachable => OpenStackTransportError::ConnectionFailed {
            code: "EHOSTUNREACH".to_string(),
            message: err.to_string(),
        },
        ErrorKind::NetworkUnreachable => OpenStackTransportError::ConnectionFailed {
            code: "ENETUNREACH".to_string(),
            message: err.to_string(),
        },
        _ => OpenStackTransportError::ConnectionFailed {
            code: "ECONNRESET".to_string(),
            message: err.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
