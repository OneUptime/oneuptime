//! How the XCP-ng AI agent reaches Xen Orchestra (Node's `xoHttpsTransport`): one HTTPS
//! connection per call, of its own (never the proxy the agent reaches OneUptime through), no
//! redirect followed, the whole call bounded by its budget and the answer read up to a cap.
//!
//! The certificate is always verified, against the certificates of the agent's CA file alone,
//! and for the name it is checked against: the address the agent connects to, or
//! `XO_TLS_SERVER_NAME`. A certificate must name it in its subjectAltName, as the collector
//! requires. A certificate the CA file holds itself (Xen Orchestra's pinned certificate) is
//! trusted as it is, as OpenSSL trusts one, once it is valid now and names that name.

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, RootCertStore, SignatureScheme};
use rustls_pki_types::pem::PemObject;
use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// A method Xen Orchestra's REST API is called with.
pub use ou_resource_policy::xcp_ng::XenOrchestraApiMethod;

/// One HTTPS request exactly as it is sent (`XoHttpRequest`).
#[derive(Clone, PartialEq, Eq)]
pub struct XoHttpRequest {
    pub method: XenOrchestraApiMethod,
    pub hostname: String,
    pub port: u16,
    /// `/rest/v0/...`, query string included.
    pub path: String,
    pub headers: Vec<(String, String)>,
    /// A POST's JSON body; `None` for a GET.
    pub body: Option<String>,
    /// PEM: the only certificates trusted for this call.
    pub ca: String,
    /// The name the certificate must list in its subjectAltName.
    pub tls_server_name: String,
    pub timeout_in_ms: u64,
    pub max_response_bytes: usize,
}

impl XoHttpRequest {
    /// A header's value, by its name in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

// The cookie carries a token: never printed.
impl fmt::Debug for XoHttpRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("XoHttpRequest")
            .field("method", &self.method)
            .field("hostname", &self.hostname)
            .field("port", &self.port)
            .field("path", &self.path)
            .field("tls_server_name", &self.tls_server_name)
            .field("timeout_in_ms", &self.timeout_in_ms)
            .finish_non_exhaustive()
    }
}

/// Xen Orchestra's answer (`XoHttpResponse`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XoHttpResponse {
    pub status_code: u16,
    /// A redirect's target (never followed).
    pub location: Option<String>,
    pub content_type: Option<String>,
    /// At most `max_response_bytes` of the body.
    pub body: String,
    /// The body was longer than `max_response_bytes`.
    pub truncated: bool,
}

/// Why a call got no answer (`XoTransportFailureKind`):
/// - `Connect`: no connection (refused, unresolvable, unreachable), or none in time: the
///   request was never sent;
/// - `Tls`: the TLS handshake failed (an untrusted certificate, one that names no address, not
///   an HTTPS port): never sent;
/// - `Timeout`: connected and sent, no (complete) answer in time;
/// - `Reset`: connected and sent, the connection closed first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XoTransportFailureKind {
    Connect,
    Tls,
    Timeout,
    Reset,
}

/// A call without an answer (`XoTransportError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XoTransportError {
    pub kind: XoTransportFailureKind,
    pub message: String,
    /// What Node called the failure (`ECONNREFUSED`, `ERR_TLS_CERT_ALTNAME_INVALID`, ...).
    pub code: Option<String>,
}

impl XoTransportError {
    pub fn new(
        kind: XoTransportFailureKind,
        message: impl Into<String>,
        code: Option<&str>,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            code: code.map(str::to_string),
        }
    }

    /// The request may have reached Xen Orchestra (and a change may have landed).
    pub fn may_have_been_sent(&self) -> bool {
        matches!(
            self.kind,
            XoTransportFailureKind::Timeout | XoTransportFailureKind::Reset
        )
    }
}

impl fmt::Display for XoTransportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for XoTransportError {}

/// What the certificate check says when a certificate names no address at all: the one Xen
/// Orchestra makes for itself (autoCert), whose subject is empty and which has no
/// subjectAltName (`CERTIFICATE_NAMES_NO_ADDRESS`).
pub const CERTIFICATE_NAMES_NO_ADDRESS: &str =
    "the certificate names no address (it has no subjectAltName)";

/// The future a transport answers with.
pub type XoTransportFuture =
    Pin<Box<dyn Future<Output = Result<XoHttpResponse, XoTransportError>> + Send>>;

/// Sends one request (`XoTransport`). Tests put a fake of the same shape in its place.
pub type XoTransport = Arc<dyn Fn(XoHttpRequest) -> XoTransportFuture + Send + Sync>;

/// The real transport.
pub fn xo_https_transport() -> XoTransport {
    Arc::new(|request: XoHttpRequest| -> XoTransportFuture { Box::pin(send(request)) })
}

/// The certificates of a PEM bundle, each as its DER.
fn certificates_of(pem: &str) -> Vec<CertificateDer<'static>> {
    CertificateDer::pem_slice_iter(pem.as_bytes())
        .filter_map(Result::ok)
        .collect()
}

/// Whether a certificate lists any name or address in a subjectAltName.
fn names_an_address(certificate: &CertificateDer<'_>) -> bool {
    let Ok((_, parsed)) = x509_parser::parse_x509_certificate(certificate.as_ref()) else {
        return false;
    };
    parsed
        .subject_alternative_name()
        .ok()
        .flatten()
        .is_some_and(|names| !names.value.general_names.is_empty())
}

/// Whether a certificate is valid at this time: `None` when it is, else why not.
fn validity_problem(certificate: &CertificateDer<'_>, now: UnixTime) -> Option<CertificateError> {
    let (_, parsed) = x509_parser::parse_x509_certificate(certificate.as_ref()).ok()?;
    let now = x509_parser::time::ASN1Time::from_timestamp(
        i64::try_from(now.as_secs()).unwrap_or(i64::MAX),
    )
    .ok()?;
    let validity = parsed.validity();
    if now < validity.not_before {
        Some(CertificateError::NotValidYet)
    } else if now > validity.not_after {
        Some(CertificateError::Expired)
    } else {
        None
    }
}

/// The certificate check: the chain against the CA file's certificates (or the certificate
/// itself, when the file pins it), then the name, from the subjectAltName only.
#[derive(Debug)]
struct XoCertificateVerifier {
    trusted: Vec<CertificateDer<'static>>,
    chain: Arc<WebPkiServerVerifier>,
    server_name: ServerName<'static>,
}

impl ServerCertVerifier for XoCertificateVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let pinned = self
            .trusted
            .iter()
            .any(|trusted| trusted.as_ref() == end_entity.as_ref());
        if pinned {
            if let Some(problem) = validity_problem(end_entity, now) {
                return Err(rustls::Error::InvalidCertificate(problem));
            }
        } else {
            let checked = self.chain.verify_server_cert(
                end_entity,
                intermediates,
                &self.server_name,
                ocsp_response,
                now,
            );
            match checked {
                Ok(verified) => return Ok(verified),
                Err(rustls::Error::InvalidCertificate(
                    CertificateError::NotValidForName
                    | CertificateError::NotValidForNameContext { .. },
                )) => {}
                Err(other) => return Err(other),
            }
        }
        if !names_an_address(end_entity) {
            return Err(rustls::Error::General(
                CERTIFICATE_NAMES_NO_ADDRESS.to_string(),
            ));
        }
        let parsed = rustls::server::ParsedCertificate::try_from(end_entity)?;
        rustls::client::verify_server_name(&parsed, &self.server_name)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.chain.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.chain.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.chain.supported_verify_schemes()
    }
}

/// The TLS configuration of one call: the CA file's certificates alone, for this name.
fn tls_config(ca: &str, server_name: &ServerName<'static>) -> Result<rustls::ClientConfig, String> {
    let trusted = certificates_of(ca);
    let mut roots = RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(trusted.iter().cloned());
    if added == 0 {
        return Err("the CA file holds no certificate the agent can trust".to_string());
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let chain = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
        .build()
        .map_err(|err| err.to_string())?;
    let verifier = XoCertificateVerifier {
        trusted,
        chain,
        server_name: server_name.clone(),
    };
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| err.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

/// What Node calls a connection failure, from the error the system gave.
fn connect_code(err: &std::io::Error) -> Option<&'static str> {
    use std::io::ErrorKind;
    Some(match err.kind() {
        ErrorKind::ConnectionRefused => "ECONNREFUSED",
        ErrorKind::HostUnreachable => "EHOSTUNREACH",
        ErrorKind::NetworkUnreachable => "ENETUNREACH",
        ErrorKind::TimedOut => "ETIMEDOUT",
        ErrorKind::ConnectionReset => "ECONNRESET",
        ErrorKind::AddrNotAvailable => "EADDRNOTAVAIL",
        _ => return None,
    })
}

/// What Node calls a TLS failure, and how it says it, from rustls' reason.
fn tls_failure(err: &rustls::Error) -> (Option<&'static str>, String) {
    match err {
        rustls::Error::General(message) if message == CERTIFICATE_NAMES_NO_ADDRESS => (
            Some("ERR_TLS_CERT_ALTNAME_INVALID"),
            CERTIFICATE_NAMES_NO_ADDRESS.to_string(),
        ),
        rustls::Error::InvalidCertificate(problem) => match problem {
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                (
                    Some("ERR_TLS_CERT_ALTNAME_INVALID"),
                    "the certificate's altnames do not list the name it is checked against"
                        .to_string(),
                )
            }
            CertificateError::UnknownIssuer => (
                Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE"),
                "unable to verify the first certificate".to_string(),
            ),
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => (
                Some("CERT_HAS_EXPIRED"),
                "certificate has expired".to_string(),
            ),
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => (
                Some("CERT_NOT_YET_VALID"),
                "certificate is not yet valid".to_string(),
            ),
            CertificateError::BadSignature => (
                Some("CERT_SIGNATURE_FAILURE"),
                "certificate signature failure".to_string(),
            ),
            other => (
                Some("CERT_REJECTED"),
                format!("certificate rejected ({other:?})"),
            ),
        },
        other => (Some("EPROTO"), other.to_string()),
    }
}

/// The rustls reason inside an I/O error, when there is one.
fn rustls_error_of(err: &std::io::Error) -> Option<&rustls::Error> {
    err.get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
}

/// Aborts the task that drives a connection when the call is over.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The `Host` header: the address the agent connects to, IPv6 in brackets, the port unless it
/// is HTTPS' own.
fn host_header(hostname: &str, port: u16) -> String {
    let shown = if hostname.contains(':') {
        format!("[{hostname}]")
    } else {
        hostname.to_string()
    };
    if port == 443 {
        shown
    } else {
        format!("{shown}:{port}")
    }
}

async fn connect_tcp(hostname: &str, port: u16) -> Result<tokio::net::TcpStream, XoTransportError> {
    let addresses: Vec<SocketAddr> = match tokio::net::lookup_host((hostname, port)).await {
        Ok(addresses) => addresses.collect(),
        Err(err) => {
            return Err(XoTransportError::new(
                XoTransportFailureKind::Connect,
                format!("getaddrinfo ENOTFOUND {hostname} ({err})"),
                Some("ENOTFOUND"),
            ))
        }
    };
    let mut last: Option<std::io::Error> = None;
    for address in addresses {
        match tokio::net::TcpStream::connect(address).await {
            Ok(stream) => return Ok(stream),
            Err(err) => last = Some(err),
        }
    }
    Err(match last {
        Some(err) => XoTransportError::new(
            XoTransportFailureKind::Connect,
            format!("connect {err}"),
            connect_code(&err),
        ),
        None => XoTransportError::new(
            XoTransportFailureKind::Connect,
            format!("getaddrinfo ENOTFOUND {hostname}"),
            Some("ENOTFOUND"),
        ),
    })
}

/// One call, up to its answer or the first failure; `secured` is set once the handshake is
/// done, which is when the request may be sent.
async fn exchange(
    request: &XoHttpRequest,
    secured: &AtomicBool,
) -> Result<XoHttpResponse, XoTransportError> {
    let server_name = ServerName::try_from(request.tls_server_name.clone()).map_err(|err| {
        XoTransportError::new(
            XoTransportFailureKind::Connect,
            format!(
                "\"{}\" is not a name a certificate can list ({err})",
                request.tls_server_name
            ),
            None,
        )
    })?;
    let config = tls_config(&request.ca, &server_name).map_err(|problem| {
        XoTransportError::new(XoTransportFailureKind::Tls, problem, Some("EPROTO"))
    })?;
    let stream = connect_tcp(&request.hostname, request.port).await?;
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let tls = connector
        .connect(server_name, stream)
        .await
        .map_err(|err| {
            let (code, message) = match rustls_error_of(&err) {
                Some(reason) => tls_failure(reason),
                None => (
                    connect_code(&err).or(Some("ECONNRESET")),
                    format!("the connection closed during the TLS handshake ({err})"),
                ),
            };
            XoTransportError::new(XoTransportFailureKind::Tls, message, code)
        })?;
    secured.store(true, Ordering::SeqCst);

    let reset = |err: &dyn fmt::Display| {
        XoTransportError::new(
            XoTransportFailureKind::Reset,
            err.to_string(),
            Some("ECONNRESET"),
        )
    };
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake::<_, Full<Bytes>>(TokioIo::new(tls))
            .await
            .map_err(|err| reset(&err))?;
    let _driver = AbortOnDrop(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let method = match request.method {
        XenOrchestraApiMethod::Get => http::Method::GET,
        XenOrchestraApiMethod::Post => http::Method::POST,
    };
    let mut builder = http::Request::builder()
        .method(method)
        .uri(request.path.as_str())
        .header(
            http::header::HOST,
            host_header(&request.hostname, request.port),
        )
        .header(http::header::CONNECTION, "close");
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let body = Full::new(Bytes::from(request.body.clone().unwrap_or_default()));
    let outgoing = builder.body(body).map_err(|err| {
        XoTransportError::new(XoTransportFailureKind::Connect, err.to_string(), None)
    })?;
    let response = sender
        .send_request(outgoing)
        .await
        .map_err(|err| reset(&err))?;
    let header = |name: http::header::HeaderName| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    let status_code = response.status().as_u16();
    let location = header(http::header::LOCATION);
    let content_type = header(http::header::CONTENT_TYPE);
    let mut body = response.into_body();
    let mut received: Vec<u8> = Vec::new();
    let mut truncated = false;
    while let Some(frame) = body.frame().await {
        let frame =
            frame.map_err(|_| reset(&"the connection closed before the whole answer arrived"))?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        let room = request.max_response_bytes.saturating_sub(received.len());
        if data.len() > room {
            received.extend_from_slice(data.get(..room).unwrap_or_default());
            truncated = true;
            break;
        }
        received.extend_from_slice(&data);
    }
    Ok(XoHttpResponse {
        status_code,
        location,
        content_type,
        body: String::from_utf8_lossy(&received).into_owned(),
        truncated,
    })
}

/// The real call (Node's `xoHttpsTransport`), bounded by `timeout_in_ms` as a whole.
pub async fn send(request: XoHttpRequest) -> Result<XoHttpResponse, XoTransportError> {
    let secured = AtomicBool::new(false);
    let budget = Duration::from_millis(request.timeout_in_ms.max(1));
    match tokio::time::timeout(budget, exchange(&request, &secured)).await {
        Ok(answer) => answer,
        Err(_) => {
            let sent = secured.load(Ordering::SeqCst);
            Err(XoTransportError::new(
                if sent {
                    XoTransportFailureKind::Timeout
                } else {
                    XoTransportFailureKind::Connect
                },
                if sent {
                    format!("no answer within {}ms", request.timeout_in_ms)
                } else {
                    format!("no connection within {}ms", request.timeout_in_ms)
                },
                None,
            ))
        }
    }
}
