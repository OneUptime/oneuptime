//! The TLS of the agents: rustls, as the driver's own there.

use super::{tls_error, Check, Server, Tls};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
};
use std::io;
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

/// Makes `server`, a connection to `host`, one of TLS. A CA that is given is trusted beside the
/// public ones.
pub(super) async fn connect(
    tls: Tls,
    host: &str,
    server: TcpStream,
) -> Result<Server, sqlx::Error> {
    let mut trusted = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for certificate in CertificateDer::pem_slice_iter(&tls.authorities.unwrap_or_default()) {
        let certificate = certificate.map_err(tls_error)?;
        trusted.add(certificate).map_err(tls_error)?;
    }
    let provider = Arc::new(aws_lc_rs::default_provider());
    let check = ServerCheck {
        web_pki: WebPkiServerVerifier::builder_with_provider(
            Arc::new(trusted),
            Arc::clone(&provider),
        )
        .build()
        .map_err(tls_error)?,
        check: tls.check,
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(tls_error)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(check));
    let config = match tls.client {
        Some((certificate, key)) => {
            let certificates = CertificateDer::pem_slice_iter(&certificate)
                .collect::<Result<Vec<_>, _>>()
                .map_err(tls_error)?;
            let key = PrivateKeyDer::from_pem_slice(&key)
                .map_err(|error| sqlx::Error::Configuration(error.into()))?;
            config
                .with_client_auth_cert(certificates, key)
                .map_err(tls_error)?
        }
        None => config.with_no_client_auth(),
    };
    let name = ServerName::try_from(host.to_string()).map_err(tls_error)?;
    let connector = TlsConnector::from(Arc::new(config));
    Ok(Box::new(connector.connect(name, server).await?))
}

/// Whether `error` is one of TLS, and not of the network.
pub(super) fn is_of_tls(error: &io::Error) -> bool {
    (error.get_ref()).is_some_and(|error| error.is::<rustls::Error>())
}

/// Checks the certificate a server shows as far as [`Check`] says.
#[derive(Debug)]
struct ServerCheck {
    web_pki: Arc<WebPkiServerVerifier>,
    check: Check,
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
        if self.check == Check::Nothing {
            return Ok(ServerCertVerified::assertion());
        }
        // It looks at the name last.
        match self
            .web_pki
            .verify_server_cert(certificate, others, name, ocsp_response, now)
        {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) if self.check == Check::Signature => Ok(ServerCertVerified::assertion()),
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
