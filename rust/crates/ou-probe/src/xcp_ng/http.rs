//! Verified HTTPS/1.1 transport and SSRF-checked DNS resolution for XCP-ng (Xen Orchestra & XAPI)
//! (`packages/Probe/Utils/XcpNg/XcpNgHttp.ts` and `VSphereTls.ts` at `9d77202ce4e`).
//!
//! Every request traverses a TLS 1.2+ connection whose certificate is verified BEFORE a single
//! HTTP byte (or bearer secret, cookie token, or XAPI password) is written:
//! - Without `trusted_fingerprint`, the peer certificate must chain to WebPKI + [`TrustedCas`]
//!   and match the target hostname.
//! - With `trusted_fingerprint`, the peer certificate's SHA-256 fingerprint must match that exact
//!   pinned fingerprint (even a CA-signed certificate with a different fingerprint is refused as
//!   `CertificateChanged`).

use crate::monitors::ssl::parse_x509_der;
use crate::trusted_ca::TrustedCas;
use crate::xcp_ng::address::{
    fingerprints_equal, is_forbidden_xcp_ng_ip, normalize_certificate_fingerprint,
};
use async_trait::async_trait;
use bytes::Bytes;
use chrono::SecondsFormat;
use http::header::{HeaderName, HeaderValue};
use http::{Method, Request};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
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
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::net::TcpStream;
use tokio::sync::Mutex as AsyncMutex;
use tokio_rustls::TlsConnector;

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
/// (`XcpNgPresentedCertificate`, identical shape to `VMwarePresentedCertificate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgPresentedCertificate {
    /// SHA-256 of the DER certificate as `"AB:CD:..."`.
    pub fingerprint256: String,
    /// Subject distinguished name.
    pub subject: String,
    /// Issuer distinguished name.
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

/// Resolves `host:port` via DNS and enforces SSRF rules (`resolveXcpNgAddress`):
/// permits RFC1918 / RFC4193 LAN targets while blocking loopback, link-local, unspecified,
/// multicast, and cloud metadata endpoints.
pub async fn resolve_xcp_ng_addresses(
    host: &str,
    port: u16,
    what: &str,
) -> Result<Vec<IpAddr>, XcpNgTransportError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_forbidden_xcp_ng_ip(ip) {
            return Err(XcpNgTransportError::AddressNotAllowed(format!(
                "The probe does not connect to {host}: it is, or resolves to, a loopback, link-local, cloud metadata or other reserved address. Enter the address {what} answers on in your network."
            )));
        }
        return Ok(vec![ip]);
    }

    let lookup = tokio::net::lookup_host((host, port)).await.map_err(|_| {
        XcpNgTransportError::AddressNotFound(format!(
            "The probe cannot find {host} in DNS (ENOTFOUND). Check the spelling, or use its IP address."
        ))
    })?;

    let mut addresses = Vec::new();
    for sock in lookup {
        let ip = sock.ip();
        if is_forbidden_xcp_ng_ip(ip) {
            return Err(XcpNgTransportError::AddressNotAllowed(format!(
                "The probe does not connect to {host}: it is, or resolves to, a loopback, link-local, cloud metadata or other reserved address. Enter the address {what} answers on in your network."
            )));
        }
        if !addresses.contains(&ip) {
            addresses.push(ip);
        }
    }

    if addresses.is_empty() {
        return Err(XcpNgTransportError::AddressNotFound(format!(
            "The probe cannot find {host} in DNS (EAI_NODATA). Check the spelling, or use its IP address."
        )));
    }
    Ok(addresses)
}

/// Formats a DER-encoded X.509 certificate into [`XcpNgPresentedCertificate`].
pub fn describe_der_certificate(
    der: &[u8],
    verification_error: Option<&str>,
) -> XcpNgPresentedCertificate {
    let fallback_fp = Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");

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

            XcpNgPresentedCertificate {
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
        Err(_) => XcpNgPresentedCertificate {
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

/// Evaluates a presented peer certificate against WebPKI and optional pinned fingerprint.
pub fn judge_peer_certificate(
    host: &str,
    der: &[u8],
    authorized: bool,
    authorization_error: Option<&str>,
    trusted_fingerprint: Option<&str>,
) -> Result<(), XcpNgTransportError> {
    if der.is_empty() {
        return Err(XcpNgTransportError::CertificateUntrusted {
            message: format!("{host} presented no certificate."),
            cert: Box::new(XcpNgPresentedCertificate {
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
            }),
        });
    }

    let presented =
        describe_der_certificate(der, (!authorized).then_some(authorization_error).flatten());

    if let Some(trusted) = trusted_fingerprint.filter(|s| !s.trim().is_empty()) {
        if fingerprints_equal(Some(trusted), Some(&presented.fingerprint256)) {
            return Ok(());
        }
        let trusted_norm = normalize_certificate_fingerprint(trusted)
            .unwrap_or_else(|| trusted.trim().to_string());
        return Err(XcpNgTransportError::CertificateChanged {
            message: format!(
                "{host} presented a different certificate from the one trusted for it (SHA-256 {}, trusted {trusted_norm}). Nothing was sent.",
                presented.fingerprint256
            ),
            cert: Box::new(presented),
        });
    }

    if authorized {
        return Ok(());
    }

    let auth_err = authorization_error.unwrap_or("verification failed");
    Err(XcpNgTransportError::CertificateUntrusted {
        message: format!(
            "{host}'s certificate is not trusted by the probe ({auth_err}), SHA-256 {}.",
            presented.fingerprint256
        ),
        cert: Box::new(presented),
    })
}

#[derive(Debug)]
struct XcpNgCertVerifier {
    host: String,
    trusted_fingerprint: Option<String>,
    strict: Arc<WebPkiServerVerifier>,
    provider: Arc<rustls::crypto::CryptoProvider>,
    verdict_error: Arc<Mutex<Option<XcpNgTransportError>>>,
}

impl ServerCertVerifier for XcpNgCertVerifier {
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
            &self.host,
            end_entity.as_ref(),
            authorized,
            auth_err.as_deref(),
            self.trusted_fingerprint.as_deref(),
        ) {
            Ok(()) => Ok(ServerCertVerified::assertion()),
            Err(verdict) => {
                *self.verdict_error.lock() = Some(verdict);
                Err(RustlsError::General(
                    "XCP-ng peer certificate rejected by probe verifier".to_string(),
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

/// Real verified HTTPS/1.1 transport with keep-alive reuse, SSRF IP pinning, strict certificate
/// pinning / WebPKI verification, per-request timeout, and bounded response size.
pub struct XcpNgHttpTransport {
    host: String,
    port: u16,
    pinned_addresses: Vec<IpAddr>,
    trusted_fingerprint: Option<String>,
    trusted_cas: TrustedCas,
    connect_timeout: Duration,
    request_timeout: Duration,
    max_response_bytes: usize,
    sender: AsyncMutex<Option<http1::SendRequest<Full<Bytes>>>>,
}

impl std::fmt::Debug for XcpNgHttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XcpNgHttpTransport")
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
        Self {
            host,
            port,
            pinned_addresses,
            trusted_fingerprint,
            trusted_cas,
            connect_timeout: XCP_NG_CONNECT_TIMEOUT,
            request_timeout: request_timeout.unwrap_or(XCP_NG_REQUEST_TIMEOUT),
            max_response_bytes: XCP_NG_MAX_RESPONSE_BYTES,
            sender: AsyncMutex::new(None),
        }
    }

    async fn open_sender(&self) -> Result<http1::SendRequest<Full<Bytes>>, XcpNgTransportError> {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut root_store =
            RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        for cert in self.trusted_cas.certificates() {
            let _ = root_store.add(cert.clone());
        }
        let strict = WebPkiServerVerifier::builder_with_provider(
            Arc::new(root_store),
            Arc::clone(&provider),
        )
        .build()
        .map_err(|e| XcpNgTransportError::TlsFailed(e.to_string()))?;

        let verdict_error: Arc<Mutex<Option<XcpNgTransportError>>> = Arc::new(Mutex::new(None));
        let verifier = Arc::new(XcpNgCertVerifier {
            host: self.host.clone(),
            trusted_fingerprint: self.trusted_fingerprint.clone(),
            strict,
            provider: Arc::clone(&provider),
            verdict_error: Arc::clone(&verdict_error),
        });

        let mut tls_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| XcpNgTransportError::TlsFailed(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        tls_config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let connector = TlsConnector::from(Arc::new(tls_config));

        let server_name = if let Ok(ip) = self.host.parse::<IpAddr>() {
            ServerName::IpAddress(ip.into())
        } else {
            ServerName::try_from(self.host.clone())
                .map_err(|e| XcpNgTransportError::TlsFailed(e.to_string()))?
        };

        let mut last_error: Option<XcpNgTransportError> = None;
        for &ip in &self.pinned_addresses {
            *verdict_error.lock() = None;
            let addr = SocketAddr::new(ip, self.port);
            let connect_res = tokio::time::timeout(self.connect_timeout, async {
                let tcp = TcpStream::connect(addr)
                    .await
                    .map_err(|e| classify_io_error(&self.host, self.port, &e))?;
                let _ = tcp.set_nodelay(true);
                let tls = connector
                    .connect(server_name.clone(), tcp)
                    .await
                    .map_err(|e| {
                        if let Some(cert_err) = verdict_error.lock().take() {
                            return cert_err;
                        }
                        if e.kind() == ErrorKind::TimedOut {
                            return XcpNgTransportError::ConnectionTimedOut(format!(
                                "{}:{} did not complete a TLS connection within {} seconds.",
                                self.host,
                                self.port,
                                self.connect_timeout.as_secs().max(1)
                            ));
                        }
                        XcpNgTransportError::TlsFailed(format!(
                            "The secure connection to {}:{} failed: {e}",
                            self.host, self.port
                        ))
                    })?;
                let (send_req, conn) = http1::handshake(TokioIo::new(tls)).await.map_err(|e| {
                    XcpNgTransportError::ConnectionFailed {
                        code: "ECONNRESET",
                        message: e.to_string(),
                    }
                })?;
                tokio::spawn(async move {
                    let _ = conn.await;
                });
                Ok::<_, XcpNgTransportError>(send_req)
            })
            .await;

            match connect_res {
                Ok(Ok(sender)) => return Ok(sender),
                Ok(Err(err)) => {
                    if matches!(
                        err,
                        XcpNgTransportError::CertificateUntrusted { .. }
                            | XcpNgTransportError::CertificateChanged { .. }
                    ) {
                        return Err(err);
                    }
                    last_error = Some(err);
                }
                Err(_) => {
                    last_error = Some(XcpNgTransportError::ConnectionTimedOut(format!(
                        "{}:{} did not complete a TLS connection within {} seconds.",
                        self.host,
                        self.port,
                        self.connect_timeout.as_secs().max(1)
                    )));
                }
            }
        }

        Err(
            last_error.unwrap_or_else(|| XcpNgTransportError::ConnectionFailed {
                code: "EHOSTUNREACH",
                message: format!("No reachable address for {}:{}", self.host, self.port),
            }),
        )
    }

    fn host_header(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == 443 {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }
}

fn classify_io_error(host: &str, port: u16, err: &std::io::Error) -> XcpNgTransportError {
    match err.kind() {
        ErrorKind::ConnectionRefused => {
            XcpNgTransportError::ConnectionRefused(format!("{host}:{port} refused the connection"))
        }
        ErrorKind::TimedOut => {
            XcpNgTransportError::ConnectionTimedOut(format!("{host}:{port} timed out"))
        }
        ErrorKind::ConnectionReset => XcpNgTransportError::ConnectionFailed {
            code: "ECONNRESET",
            message: err.to_string(),
        },
        ErrorKind::ConnectionAborted => XcpNgTransportError::ConnectionFailed {
            code: "ECONNABORTED",
            message: err.to_string(),
        },
        ErrorKind::BrokenPipe => XcpNgTransportError::ConnectionFailed {
            code: "EPIPE",
            message: err.to_string(),
        },
        ErrorKind::AddrNotAvailable => XcpNgTransportError::ConnectionFailed {
            code: "EADDRNOTAVAIL",
            message: err.to_string(),
        },
        _ => XcpNgTransportError::ConnectionFailed {
            code: "EHOSTUNREACH",
            message: err.to_string(),
        },
    }
}

#[async_trait]
impl XcpNgTransport for XcpNgHttpTransport {
    async fn send(
        &self,
        request: XcpNgHttpRequest,
    ) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
        let mut sender_guard = self.sender.lock().await;
        let mut sender = match sender_guard.take() {
            Some(s) if !s.is_closed() => s,
            _ => self.open_sender().await?,
        };

        let method = Method::from_bytes(request.method.as_bytes()).map_err(|_| {
            XcpNgTransportError::ConnectionFailed {
                code: "EINVAL",
                message: format!("Invalid HTTP method {}", request.method),
            }
        })?;
        let body_bytes = request
            .body
            .as_deref()
            .map(|b| Bytes::copy_from_slice(b.as_bytes()))
            .unwrap_or_default();

        let mut builder = Request::builder()
            .method(method)
            .uri(&request.path)
            .header(http::header::HOST, self.host_header());

        let mut has_content_length = false;
        for (name, val) in &request.headers {
            if name.eq_ignore_ascii_case("content-length") {
                has_content_length = true;
            }
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(val),
            ) {
                builder = builder.header(hn, hv);
            }
        }
        if !body_bytes.is_empty() && !has_content_length {
            builder = builder.header(http::header::CONTENT_LENGTH, body_bytes.len().to_string());
        }

        let http_req = builder.body(Full::new(body_bytes)).map_err(|e| {
            XcpNgTransportError::ConnectionFailed {
                code: "EINVAL",
                message: e.to_string(),
            }
        })?;

        let max_bytes = self.max_response_bytes;
        let timeout_secs = self.request_timeout.as_secs().max(1);
        let path_for_err = request.path.clone();

        let res = tokio::time::timeout(self.request_timeout, async {
            let mut resp = sender.send_request(http_req).await.map_err(|e| {
                XcpNgTransportError::ConnectionFailed {
                    code: "ECONNRESET",
                    message: e.to_string(),
                }
            })?;
            let status = resp.status().as_u16();
            let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for (k, v) in resp.headers() {
                if let Ok(s) = v.to_str() {
                    headers
                        .entry(k.as_str().to_ascii_lowercase())
                        .or_default()
                        .push(s.to_string());
                }
            }

            let mut collected = Vec::new();
            while let Some(frame_res) = resp.body_mut().frame().await {
                let frame = frame_res.map_err(|e| XcpNgTransportError::ConnectionFailed {
                    code: "ECONNRESET",
                    message: e.to_string(),
                })?;
                if let Some(chunk) = frame.data_ref() {
                    if collected.len().saturating_add(chunk.len()) > max_bytes {
                        return Err(XcpNgTransportError::ResponseTooLarge(format!(
                            "{path_for_err} exceeded the {max_bytes}-byte response limit."
                        )));
                    }
                    collected.extend_from_slice(chunk);
                }
            }

            let body = String::from_utf8_lossy(&collected).into_owned();
            Ok::<_, XcpNgTransportError>(XcpNgHttpResponse {
                status,
                headers,
                body,
            })
        })
        .await;

        match res {
            Ok(Ok(response)) => {
                if !sender.is_closed() {
                    *sender_guard = Some(sender);
                }
                Ok(response)
            }
            Ok(Err(err)) => Err(err),
            Err(_) => Err(XcpNgTransportError::RequestTimedOut(format!(
                "{path_for_err} did not answer within {timeout_secs} seconds."
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let fp = Sha256::digest(fake_der)
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":");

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
        // Unpinned and unauthorized fails as UntrustedCertificate.
        assert!(matches!(
            judge_peer_certificate("xo.lab", fake_der, false, Some("unknown CA"), None),
            Err(XcpNgTransportError::CertificateUntrusted { .. })
        ));
    }
}
