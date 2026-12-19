//! The one connection a Redis or MongoDB command is sent on: TCP to the configured address, TLS
//! when the collector's switches say so (Node's `buildTlsOptions`): never "accept anything"
//! unless asked to, SNI for a host name and never for an address, the CA file's certificates
//! alone when it is given (else Mozilla's, as Node's bundle). Failures carry the names Node's
//! sockets gave them (`ECONNREFUSED`, `ENOTFOUND`, a certificate's problem), so the executor
//! says what to change the way Node's did.

use super::settings::DatabaseTlsMode;
use super::types::DbError;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::{CertificateError, DigitallySignedStruct, RootCertStore, SignatureScheme};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

/// How a connection speaks TLS, with the CA bundle read for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseTlsOptions {
    pub mode: DatabaseTlsMode,
    /// The PEM CA bundle (`ONEUPTIME_AI_DATABASE_CA_FILE`'s contents), or `None`.
    pub ca: Option<String>,
}

/// A byte stream to the server, plain or TLS.
pub trait DatabaseStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> DatabaseStream for T {}

/// What Node calls a connection failure, from the error the system gave.
pub fn io_code(err: &std::io::Error) -> Option<&'static str> {
    use std::io::ErrorKind;
    Some(match err.kind() {
        ErrorKind::ConnectionRefused => "ECONNREFUSED",
        ErrorKind::HostUnreachable => "EHOSTUNREACH",
        ErrorKind::NetworkUnreachable => "ENETUNREACH",
        ErrorKind::TimedOut => "ETIMEDOUT",
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => "ECONNRESET",
        ErrorKind::BrokenPipe => "EPIPE",
        ErrorKind::AddrNotAvailable => "EADDRNOTAVAIL",
        _ => return None,
    })
}

/// What Node calls a TLS failure, and how it says it, from rustls' reason.
pub fn tls_failure(err: &rustls::Error) -> DbError {
    let (code, message) = match err {
        rustls::Error::InvalidCertificate(problem) => match problem {
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                (
                    "ERR_TLS_CERT_ALTNAME_INVALID",
                    "Hostname/IP does not match certificate's altnames".to_string(),
                )
            }
            CertificateError::UnknownIssuer => (
                "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
                "unable to get local issuer certificate".to_string(),
            ),
            CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
                ("CERT_HAS_EXPIRED", "certificate has expired".to_string())
            }
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => (
                "CERT_NOT_YET_VALID",
                "certificate is not yet valid".to_string(),
            ),
            other => (
                "CERT_UNTRUSTED",
                format!("certificate not trusted ({other:?})"),
            ),
        },
        rustls::Error::InvalidMessage(_) | rustls::Error::InappropriateMessage { .. } => {
            ("EPROTO", format!("{err} (wrong version number)"))
        }
        other => ("EPROTO", other.to_string()),
    };
    DbError::coded(code, message)
}

/// The rustls reason inside an I/O error, when there is one.
fn rustls_error_of(err: &std::io::Error) -> Option<&rustls::Error> {
    err.get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
}

/// An I/O failure on the connection to `endpoint`, as Node's socket would have named it.
pub fn io_failure(err: &std::io::Error, endpoint: &str) -> DbError {
    if let Some(tls) = rustls_error_of(err) {
        return tls_failure(tls);
    }
    match io_code(err) {
        Some(code @ ("ECONNREFUSED" | "EHOSTUNREACH" | "ENETUNREACH" | "ETIMEDOUT")) => {
            DbError::coded(code, format!("connect {code} {endpoint}"))
        }
        Some(code @ "ECONNRESET") => DbError::coded(code, format!("read {code}")),
        Some(code @ "EPIPE") => DbError::coded(code, format!("write {code}")),
        Some(code) => DbError::coded(code, format!("{code}: {err}")),
        None if err.kind() == std::io::ErrorKind::UnexpectedEof => {
            DbError::message("Connection is closed (the server closed it).")
        }
        None => DbError::message(err.to_string()),
    }
}

/// A name lookup failure, as Node's `getaddrinfo` names it.
pub fn lookup_failure(host: &str, err: &std::io::Error) -> DbError {
    let text = err.to_string().to_lowercase();
    if text.contains("temporary failure") || text.contains("try again") {
        DbError::coded("EAI_AGAIN", format!("getaddrinfo EAI_AGAIN {host}"))
    } else {
        DbError::coded("ENOTFOUND", format!("getaddrinfo ENOTFOUND {host}"))
    }
}

/// TCP to `host:port`: every address the name resolves to, in turn.
pub async fn connect_tcp(host: &str, port: u16) -> Result<tokio::net::TcpStream, DbError> {
    let endpoint = super::settings::format_database_endpoint(host, port);
    let addresses: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => match tokio::net::lookup_host((host, port)).await {
            Ok(addresses) => addresses.collect(),
            Err(err) => return Err(lookup_failure(host, &err)),
        },
    };
    let mut last: Option<std::io::Error> = None;
    for address in addresses {
        match tokio::net::TcpStream::connect(address).await {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(err) => last = Some(err),
        }
    }
    Err(match last {
        Some(err) => io_failure(&err, &endpoint),
        None => DbError::coded("ENOTFOUND", format!("getaddrinfo ENOTFOUND {host}")),
    })
}

/// Accepts any certificate, as Node's `rejectUnauthorized: false` does, while the handshake's
/// own signatures are still checked.
#[derive(Debug)]
struct AcceptAnyCertificate {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for AcceptAnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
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
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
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

/// The TLS configuration for `tls` (`None` when it is off).
pub fn tls_client_config(
    tls: &DatabaseTlsOptions,
) -> Result<Option<rustls::ClientConfig>, DbError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|err| DbError::coded("EPROTO", err.to_string()))?;
    match tls.mode {
        DatabaseTlsMode::Off => Ok(None),
        DatabaseTlsMode::NoVerify => Ok(Some(
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate { provider }))
                .with_no_client_auth(),
        )),
        DatabaseTlsMode::Verify => {
            let roots = match &tls.ca {
                Some(pem) => {
                    let mut roots = RootCertStore::empty();
                    let certificates: Vec<CertificateDer<'static>> =
                        CertificateDer::pem_slice_iter(pem.as_bytes())
                            .filter_map(Result::ok)
                            .collect();
                    roots.add_parsable_certificates(certificates);
                    roots
                }
                None => RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
            };
            Ok(Some(
                builder.with_root_certificates(roots).with_no_client_auth(),
            ))
        }
    }
}

/// The connection to `host:port`, TLS as `tls` says.
pub async fn connect_stream(
    host: &str,
    port: u16,
    tls: &DatabaseTlsOptions,
) -> Result<Box<dyn DatabaseStream>, DbError> {
    let config = tls_client_config(tls)?;
    let tcp = connect_tcp(host, port).await?;
    let Some(config) = config else {
        return Ok(Box::new(tcp));
    };
    // SNI takes a host name, never an IP address: rustls sends none for an address.
    let server_name = match host.parse::<IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(host.to_string())
            .map_err(|err| DbError::coded("ERR_INVALID_ARG_VALUE", err.to_string()))?,
    };
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let endpoint = super::settings::format_database_endpoint(host, port);
    match connector.connect(server_name, tcp).await {
        Ok(stream) => Ok(Box::new(stream)),
        Err(err) => Err(match rustls_error_of(&err) {
            Some(tls) => tls_failure(tls),
            // A server that does not speak TLS hangs up on the hello, or answers in plain text.
            None if err.kind() == std::io::ErrorKind::UnexpectedEof => DbError::coded(
                "ECONNRESET",
                "Client network socket disconnected before secure TLS connection was established",
            ),
            None => io_failure(&err, &endpoint),
        }),
    }
}
