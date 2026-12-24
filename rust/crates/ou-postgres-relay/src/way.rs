//! The way to a server, as the driver's options describe it.

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::ConnectOptions;
use std::error::Error;
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

/// What asks a server for TLS: how long the question is, and what it is known by.
const SSL_REQUEST: [u8; 8] = [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f];

/// A connection to a server.
pub(crate) type Server = Box<dyn Connection>;

pub(crate) trait Connection: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Connection for T {}

/// Connects to the server `options` name, with TLS as they ask for it. What fails does so with the
/// driver's own errors.
pub(crate) async fn to_server(options: &PgConnectOptions) -> Result<Server, sqlx::Error> {
    let way = Way::of(options);
    let (host, port) = (
        options.get_host().trim_matches(['[', ']']),
        options.get_port(),
    );
    let mut server = match way.address {
        Some(address) => TcpStream::connect((address, port)).await?,
        None => TcpStream::connect((host, port)).await?,
    };
    server.set_nodelay(true)?;
    let mode = options.get_ssl_mode();
    if matches!(mode, PgSslMode::Disable | PgSslMode::Allow) {
        return Ok(Box::new(server));
    }
    server.write_all(&SSL_REQUEST).await?;
    let mut answer = [0];
    if server.read(&mut answer).await? == 0 {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    match answer {
        [b'S'] => {}
        [b'N'] if matches!(mode, PgSslMode::Prefer) => return Ok(Box::new(server)),
        [b'N'] => return Err(tls_error("server does not support TLS")),
        [other] => {
            return Err(sqlx::Error::Protocol(format!(
                "unexpected response from SSLRequest: 0x{other:02x}"
            )))
        }
    }
    let connector = way.connector(mode).await?;
    let name = ServerName::try_from(host.to_string()).map_err(tls_error)?;
    Ok(Box::new(connector.connect(name, server).await?))
}

fn tls_error(error: impl Into<Box<dyn Error + Send + Sync>>) -> sqlx::Error {
    sqlx::Error::Tls(error.into())
}

/// What the options hold and tell again only as part of a URL.
struct Way {
    /// The address to connect to, in place of any the host has.
    address: Option<IpAddr>,
    /// Certificates that are trusted beside the public authorities, each of these [`pem`].
    authorities: Option<String>,
    certificate: Option<String>,
    key: Option<String>,
}

impl Way {
    fn of(options: &PgConnectOptions) -> Self {
        // Not every host and user can stand in a URL, and one that cannot ends in a panic.
        let url = options
            .clone()
            .host("localhost")
            .username("postgres")
            .password("")
            .to_url_lossy();
        let told = |name: &str| {
            let mut pairs = url.query_pairs();
            let told = pairs.find(|(key, _)| key == name);
            told.map(|(_, value)| value.into_owned())
        };
        Self {
            address: told("hostaddr").and_then(|address| address.parse().ok()),
            authorities: told("sslrootcert"),
            certificate: told("sslcert"),
            key: told("sslkey"),
        }
    }

    async fn connector(&self, mode: PgSslMode) -> Result<TlsConnector, sqlx::Error> {
        let checks_signature = matches!(mode, PgSslMode::VerifyCa | PgSslMode::VerifyFull);
        let mut trusted = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        if let Some(authorities) = self.authorities.as_deref().filter(|_| checks_signature) {
            for certificate in CertificateDer::pem_slice_iter(&pem(authorities).await?) {
                let certificate = certificate.map_err(tls_error)?;
                trusted.add(certificate).map_err(tls_error)?;
            }
        }
        let provider = Arc::new(aws_lc_rs::default_provider());
        let check = ServerCheck {
            web_pki: WebPkiServerVerifier::builder_with_provider(
                Arc::new(trusted),
                Arc::clone(&provider),
            )
            .build()
            .map_err(tls_error)?,
            checks_signature,
            checks_name: matches!(mode, PgSslMode::VerifyFull),
        };
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(tls_error)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(check));
        let config = match (&self.certificate, &self.key) {
            (Some(certificate), Some(key)) => {
                let certificate = pem(certificate).await?;
                let certificates = CertificateDer::pem_slice_iter(&certificate)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(tls_error)?;
                let key = PrivateKeyDer::from_pem_slice(&pem(key).await?)
                    .map_err(|error| sqlx::Error::Configuration(error.into()))?;
                config
                    .with_client_auth_cert(certificates, key)
                    .map_err(tls_error)?
            }
            (None, None) => config.with_no_client_auth(),
            _ => {
                return Err(sqlx::Error::Configuration(
                    "user auth key and certs must be given together".into(),
                ))
            }
        };
        Ok(TlsConnector::from(Arc::new(config)))
    }
}

/// The text an option for certificates or keys holds, or that of the file it names.
async fn pem(told: &str) -> io::Result<Vec<u8>> {
    match told.strip_prefix("file: ") {
        Some(path) => tokio::fs::read(path).await,
        None => Ok(told.as_bytes().to_vec()),
    }
}

/// How far the certificate a server shows is checked. It has to hold the certificate's key in any
/// case.
#[derive(Debug)]
struct ServerCheck {
    web_pki: Arc<WebPkiServerVerifier>,
    /// Whether somebody trusted has to have signed it.
    checks_signature: bool,
    /// Whether it has to be for the host the options name.
    checks_name: bool,
}

impl ServerCertVerifier for ServerCheck {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if !self.checks_signature {
            return Ok(ServerCertVerified::assertion());
        }
        // It looks at the name last.
        match self
            .web_pki
            .verify_server_cert(certificate, others, name, ocsp_response, now)
        {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) if !self.checks_name => Ok(ServerCertVerified::assertion()),
            checked => checked,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.web_pki
            .verify_tls12_signature(message, certificate, signature)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.web_pki
            .verify_tls13_signature(message, certificate, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.web_pki.supported_verify_schemes()
    }
}
