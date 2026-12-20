//! Verified TLS transport and SSRF-checked DNS resolution for vSphere SOAP API
//! (`packages/Probe/Utils/VMware/VSphereTls.ts` and `VSphereHttp.ts` at `9d77202ce4e`).
//!
//! Every connection completes a full TLS 1.2+ handshake and validates the peer certificate
//! BEFORE a single HTTP byte (or password) is transmitted:
//! - When `trusted_fingerprint` is absent, the peer certificate must chain to a trusted root
//!   (`webpki-roots` + [`TrustedCas`]) and match the target hostname.
//! - When `trusted_fingerprint` is present, the peer certificate's SHA-256 fingerprint must
//!   match that exact pinned fingerprint (a publicly signed certificate with a different
//!   fingerprint is refused as `CertificateChanged`).

use crate::monitors::ssl::parse_x509_der;
use crate::trusted_ca::TrustedCas;
use crate::vmware::address::{
    fingerprints_equal, is_forbidden_vcenter_ip, normalize_certificate_fingerprint,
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

/// Default TLS connect timeout (`VSPHERE_CONNECT_TIMEOUT_IN_MS`).
pub const VSPHERE_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default per-request SOAP timeout (`VSPHERE_REQUEST_TIMEOUT_IN_MS`).
pub const VSPHERE_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Maximum SOAP response size in bytes (`VSPHERE_MAX_RESPONSE_BYTES`: 64 MiB).
pub const VSPHERE_MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// Peer certificate details reported on `UntrustedCertificate` / `CertificateChanged`
/// (`VMwarePresentedCertificate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VMwarePresentedCertificate {
    /// SHA-256 of the DER certificate as 32 uppercase colon-separated hex pairs.
    pub fingerprint256: String,
    /// Subject distinguished name (`CN=..., OU=..., O=..., L=..., ST=..., C=...`).
    pub subject: String,
    /// Issuer distinguished name / summary.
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

/// Resolves `host:port` via DNS and enforces SSRF protection (`resolveVCenterAddress`):
/// allows RFC1918 / RFC4193 private LAN addresses, refuses loopback, link-local, unspecified,
/// multicast, and cloud metadata endpoints.
pub async fn resolve_vcenter_addresses(
    host: &str,
    port: u16,
) -> Result<Vec<IpAddr>, VSphereTransportError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_forbidden_vcenter_ip(ip) {
            return Err(VSphereTransportError::AddressNotAllowed(format!(
                "The probe does not connect to {host}: it is, or resolves to, a loopback, link-local, cloud metadata or other reserved address. Enter the address vCenter answers on in your network."
            )));
        }
        return Ok(vec![ip]);
    }

    let lookup = tokio::net::lookup_host((host, port)).await.map_err(|_| {
        VSphereTransportError::AddressNotFound(format!(
            "The probe cannot find {host} in DNS (ENOTFOUND). Check the spelling, or use vCenter's IP address."
        ))
    })?;

    let mut addresses: Vec<IpAddr> = Vec::new();
    for sock in lookup {
        let ip = sock.ip();
        if is_forbidden_vcenter_ip(ip) {
            return Err(VSphereTransportError::AddressNotAllowed(format!(
                "The probe does not connect to {host}: it is, or resolves to, a loopback, link-local, cloud metadata or other reserved address. Enter the address vCenter answers on in your network."
            )));
        }
        if !addresses.contains(&ip) {
            addresses.push(ip);
        }
    }

    if addresses.is_empty() {
        return Err(VSphereTransportError::AddressNotFound(format!(
            "The probe cannot find {host} in DNS (EAI_NODATA). Check the spelling, or use vCenter's IP address."
        )));
    }
    Ok(addresses)
}

/// Formats a DER-encoded X.509 certificate into [`VMwarePresentedCertificate`]
/// (`describePeerCertificate` in `VSphereTls.ts`).
pub fn describe_der_certificate(
    der: &[u8],
    verification_error: Option<&str>,
) -> VMwarePresentedCertificate {
    let fallback_fp = {
        let digest = Sha256::digest(der);
        digest
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    };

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

            VMwarePresentedCertificate {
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
        Err(_) => VMwarePresentedCertificate {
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

/// Evaluates whether a peer certificate is acceptable (`judgePeerCertificate` in `VSphereTls.ts`).
pub fn judge_peer_certificate(
    host: &str,
    der: &[u8],
    authorized: bool,
    authorization_error: Option<&str>,
    trusted_fingerprint: Option<&str>,
) -> Result<(), VSphereTransportError> {
    if der.is_empty() {
        return Err(VSphereTransportError::CertificateUntrusted {
            message: format!("{host} presented no certificate."),
            cert: Box::new(VMwarePresentedCertificate {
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
        return Err(VSphereTransportError::CertificateChanged {
            message: format!(
                "{host} presented a different certificate from the one trusted for it (SHA-256 {}, trusted {trusted_norm}). Nothing was sent. If vCenter's certificate was renewed, check the new fingerprint and trust it.",
                presented.fingerprint256
            ),
            cert: Box::new(presented),
        });
    }

    if authorized {
        return Ok(());
    }

    let subject_label = if presented.subject.is_empty() {
        "an unnamed subject"
    } else {
        presented.subject.as_str()
    };
    let issuer_label = if presented.issuer.is_empty() {
        "an unnamed issuer"
    } else {
        presented.issuer.as_str()
    };
    let auth_err = authorization_error.unwrap_or("verification failed");
    Err(VSphereTransportError::CertificateUntrusted {
        message: format!(
            "{host}'s certificate is not trusted by the probe ({auth_err}). Issued to {subject_label} by {issuer_label}, SHA-256 {}. Nothing was sent. Check this fingerprint against vCenter's certificate and trust it.",
            presented.fingerprint256
        ),
        cert: Box::new(presented),
    })
}

#[derive(Debug)]
struct VSphereCertVerifier {
    host: String,
    trusted_fingerprint: Option<String>,
    strict: Arc<WebPkiServerVerifier>,
    provider: Arc<rustls::crypto::CryptoProvider>,
    verdict_error: Arc<Mutex<Option<VSphereTransportError>>>,
}

impl ServerCertVerifier for VSphereCertVerifier {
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
            Err(err) => {
                *self.verdict_error.lock() = Some(err);
                Err(RustlsError::General(
                    "peer certificate rejected by vSphere verifier".to_string(),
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
    sender: AsyncMutex<Option<http1::SendRequest<Full<Bytes>>>>,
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
        Self {
            host,
            port,
            pinned_addresses,
            trusted_fingerprint,
            trusted_cas,
            connect_timeout: VSPHERE_CONNECT_TIMEOUT,
            request_timeout: VSPHERE_REQUEST_TIMEOUT,
            max_response_bytes: VSPHERE_MAX_RESPONSE_BYTES,
            sender: AsyncMutex::new(None),
        }
    }

    /// Overrides timeouts and response ceiling (for sibling agentless transports and tests).
    pub fn with_limits(
        mut self,
        connect_timeout: Duration,
        request_timeout: Duration,
        max_response_bytes: usize,
    ) -> Self {
        self.connect_timeout = connect_timeout;
        self.request_timeout = request_timeout;
        self.max_response_bytes = max_response_bytes;
        self
    }

    async fn open_sender(&self) -> Result<http1::SendRequest<Full<Bytes>>, VSphereTransportError> {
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
        .map_err(|e| VSphereTransportError::TlsFailed(e.to_string()))?;

        let verdict_error: Arc<Mutex<Option<VSphereTransportError>>> = Arc::new(Mutex::new(None));
        let verifier = Arc::new(VSphereCertVerifier {
            host: self.host.clone(),
            trusted_fingerprint: self.trusted_fingerprint.clone(),
            strict,
            provider: Arc::clone(&provider),
            verdict_error: Arc::clone(&verdict_error),
        });

        let mut tls_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| VSphereTransportError::TlsFailed(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        tls_config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let connector = TlsConnector::from(Arc::new(tls_config));

        let server_name = if let Ok(ip) = self.host.parse::<IpAddr>() {
            ServerName::IpAddress(ip.into())
        } else {
            ServerName::try_from(self.host.clone())
                .map_err(|e| VSphereTransportError::TlsFailed(e.to_string()))?
        };

        let mut last_error: Option<VSphereTransportError> = None;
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
                            return VSphereTransportError::ConnectionTimedOut(format!(
                                "{}:{} did not complete a TLS connection within {} seconds.",
                                self.host,
                                self.port,
                                self.connect_timeout.as_secs().max(1)
                            ));
                        }
                        VSphereTransportError::TlsFailed(format!(
                            "The secure connection to {}:{} failed: {e}",
                            self.host, self.port
                        ))
                    })?;
                Ok::<_, VSphereTransportError>(tls)
            })
            .await;

            match connect_res {
                Ok(Ok(tls_stream)) => {
                    let io = TokioIo::new(tls_stream);
                    let (sender, conn) = http1::handshake(io).await.map_err(|e| {
                        VSphereTransportError::ConnectionFailed {
                            code: "ECONNRESET",
                            message: e.to_string(),
                        }
                    })?;
                    tokio::spawn(async move {
                        let _ = conn.await;
                    });
                    return Ok(sender);
                }
                Ok(Err(err @ VSphereTransportError::CertificateUntrusted { .. }))
                | Ok(Err(err @ VSphereTransportError::CertificateChanged { .. })) => {
                    return Err(err);
                }
                Ok(Err(err)) => {
                    last_error = Some(err);
                }
                Err(_) => {
                    last_error = Some(VSphereTransportError::ConnectionTimedOut(format!(
                        "{}:{} did not complete a TLS connection within {} seconds.",
                        self.host,
                        self.port,
                        self.connect_timeout.as_secs().max(1)
                    )));
                }
            }
        }

        Err(
            last_error.unwrap_or_else(|| VSphereTransportError::ConnectionFailed {
                code: "EADDRNOTAVAIL",
                message: format!("{} has no address to connect to.", self.host),
            }),
        )
    }

    async fn send_once(
        &self,
        sender: &mut http1::SendRequest<Full<Bytes>>,
        request: &VSphereHttpRequest,
    ) -> Result<VSphereHttpResponse, VSphereTransportError> {
        let method = Method::from_bytes(request.method.as_bytes()).map_err(|e| {
            VSphereTransportError::ConnectionFailed {
                code: "EINVAL",
                message: e.to_string(),
            }
        })?;
        let host_header = if self.port == 443 {
            self.host.clone()
        } else if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        };
        let body_bytes = request
            .body
            .as_deref()
            .map(|b| Bytes::copy_from_slice(b.as_bytes()))
            .unwrap_or_default();

        let mut builder = Request::builder()
            .method(method)
            .uri(request.path.as_str())
            .header(http::header::HOST, host_header);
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
            VSphereTransportError::ConnectionFailed {
                code: "EINVAL",
                message: e.to_string(),
            }
        })?;

        let timeout_secs = self.request_timeout.as_secs().max(1);
        let max_bytes = self.max_response_bytes;
        let path = request.path.clone();

        tokio::time::timeout(self.request_timeout, async {
            let resp = sender.send_request(req).await.map_err(|e| {
                VSphereTransportError::ConnectionFailed {
                    code: "ECONNRESET",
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
                let frame = frame_res.map_err(|e| VSphereTransportError::ConnectionFailed {
                    code: "ECONNRESET",
                    message: e.to_string(),
                })?;
                if let Some(chunk) = frame.data_ref() {
                    if collected.len().saturating_add(chunk.len()) > max_bytes {
                        let mib = (max_bytes / (1024 * 1024)).max(1);
                        return Err(VSphereTransportError::ResponseTooLarge(format!(
                            "vSphere's answer is larger than {mib} MiB."
                        )));
                    }
                    collected.extend_from_slice(chunk);
                }
            }

            let body = String::from_utf8_lossy(&collected).into_owned();
            Ok(VSphereHttpResponse {
                status,
                headers,
                body,
            })
        })
        .await
        .map_err(|_| {
            VSphereTransportError::RequestTimedOut(format!(
                "vSphere did not answer {path} within {timeout_secs} seconds."
            ))
        })?
    }
}

#[async_trait]
impl VSphereTransport for VSphereHttpTransport {
    async fn send(
        &self,
        request: VSphereHttpRequest,
    ) -> Result<VSphereHttpResponse, VSphereTransportError> {
        let mut guard = self.sender.lock().await;
        // Reuse verified keep-alive connection if still open.
        if let Some(existing) = guard.as_mut() {
            if !existing.is_closed() {
                match self.send_once(existing, &request).await {
                    Ok(resp) => return Ok(resp),
                    Err(VSphereTransportError::ConnectionFailed { .. }) => {
                        *guard = None;
                    }
                    Err(err) => return Err(err),
                }
            } else {
                *guard = None;
            }
        }

        let mut fresh = self.open_sender().await?;
        let res = self.send_once(&mut fresh, &request).await;
        if res.is_ok() && !fresh.is_closed() {
            *guard = Some(fresh);
        }
        res
    }
}

fn classify_io_error(host: &str, port: u16, err: &std::io::Error) -> VSphereTransportError {
    let where_str = format!("{host}:{port}");
    match err.kind() {
        ErrorKind::ConnectionRefused => VSphereTransportError::ConnectionRefused(format!(
            "{where_str} refused the connection: nothing listens on port {port} there. vCenter serves its API on HTTPS port 443 unless it was changed."
        )),
        ErrorKind::TimedOut => VSphereTransportError::ConnectionTimedOut(format!(
            "The probe got no answer from {where_str} (ETIMEDOUT). Allow the probe's machine to reach vCenter on TCP {port}, or pick a probe in vCenter's network."
        )),
        ErrorKind::ConnectionReset => VSphereTransportError::ConnectionFailed {
            code: "ECONNRESET",
            message: format!("The probe could not connect to {where_str} (ECONNRESET): {err}"),
        },
        ErrorKind::ConnectionAborted => VSphereTransportError::ConnectionFailed {
            code: "ECONNABORTED",
            message: format!("The probe could not connect to {where_str} (ECONNABORTED): {err}"),
        },
        ErrorKind::BrokenPipe => VSphereTransportError::ConnectionFailed {
            code: "EPIPE",
            message: format!("The probe could not connect to {where_str} (EPIPE): {err}"),
        },
        ErrorKind::HostUnreachable => VSphereTransportError::ConnectionFailed {
            code: "EHOSTUNREACH",
            message: format!("The probe could not connect to {where_str} (EHOSTUNREACH): {err}"),
        },
        ErrorKind::NetworkUnreachable => VSphereTransportError::ConnectionFailed {
            code: "ENETUNREACH",
            message: format!("The probe could not connect to {where_str} (ENETUNREACH): {err}"),
        },
        _ => VSphereTransportError::ConnectionFailed {
            code: "ECONNRESET",
            message: format!("The probe could not connect to {where_str}: {err}"),
        },
    }
}
