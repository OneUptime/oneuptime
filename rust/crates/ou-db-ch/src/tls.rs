//! TLS to ClickHouse as the Node release sets it up
//! (`packages/Common/Server/Infrastructure/ClickhouseConfig.ts`). With a CA,
//! the server's certificate is checked against that CA alone, as Node's `ca`
//! option replaces the public CAs and `NODE_EXTRA_CA_CERTS`'s; without one,
//! against this process's roots, those two. With a certificate and key as
//! well, they are presented to the server. With `NODE_TLS_REJECT_UNAUTHORIZED=0`
//! any certificate is taken (#17957).

use crate::{ClickHouseConfig, ClickHouseError};
#[cfg(not(feature = "openssl"))]
use ou_http_kit::{with_process_roots, CertificateCheck};
#[cfg(feature = "openssl")]
use ou_tls::{Check, Connector, Identity, Options, Roots, TlsError};
use reqwest::ClientBuilder;
#[cfg(not(feature = "openssl"))]
use reqwest::{Certificate, Identity};
use std::error::Error;
#[cfg(feature = "openssl")]
use std::io;

/// `builder`, set up for the TLS `config` asks for.
#[cfg(feature = "openssl")]
pub(crate) fn with_tls(
    builder: ClientBuilder,
    config: &ClickHouseConfig,
) -> Result<ClientBuilder, ClickHouseError> {
    let mut roots = Roots::of_process();
    let mut options = Options {
        check: Check::of_process(),
        ..Options::default()
    };
    if let Some(ca) = &config.tls_ca_pem {
        roots = Roots::of_pem(ca.as_bytes());
        if roots.is_empty() {
            return Err(ClickHouseError::Http(
                "CLICKHOUSE_TLS_CA holds no PEM certificate".to_string(),
            ));
        }
        if let Some((cert, key)) = &config.tls_client_pem {
            let identity = Identity::from_pem(cert.as_bytes(), key.as_bytes(), None);
            options.identity = Some(identity.map_err(unusable_client_certificate)?);
        }
    }
    let connector = Connector::new(&roots, options).map_err(unusable_client_certificate)?;
    Ok(builder.use_preconfigured_tls(native_tls::TlsConnector::from(connector)))
}

/// What `cause`, one of the causes of a request that failed, says: a refusal of TLS in full.
#[cfg(feature = "openssl")]
pub(crate) fn words(cause: &(dyn Error + 'static)) -> String {
    let refusal = cause.downcast_ref::<native_tls::Error>();
    // An I/O error may hold it, and does not name it as its source.
    let held = || cause.downcast_ref::<io::Error>()?.get_ref()?.downcast_ref();
    match refusal.or_else(held) {
        Some(refusal) => format!("{refusal:?}"),
        None => cause.to_string(),
    }
}

#[cfg(not(feature = "openssl"))]
pub(crate) fn words(cause: &(dyn Error + 'static)) -> String {
    cause.to_string()
}

#[cfg(feature = "openssl")]
fn unusable_client_certificate(error: TlsError) -> ClickHouseError {
    ClickHouseError::Http(format!(
        "CLICKHOUSE_TLS_CERT and CLICKHOUSE_TLS_KEY cannot be used: {error}"
    ))
}

/// `builder`, set up for the TLS `config` asks for.
#[cfg(not(feature = "openssl"))]
pub(crate) fn with_tls(
    builder: ClientBuilder,
    config: &ClickHouseConfig,
) -> Result<ClientBuilder, ClickHouseError> {
    let Some(ca) = &config.tls_ca_pem else {
        return Ok(with_process_roots(builder));
    };
    let authorities = Certificate::from_pem_bundle(ca.as_bytes())?;
    if authorities.is_empty() {
        return Err(ClickHouseError::Http(
            "CLICKHOUSE_TLS_CA holds no PEM certificate".to_string(),
        ));
    }
    let checks = CertificateCheck::of_process() == CertificateCheck::Required;
    let builder = authorities.into_iter().fold(
        builder
            .danger_accept_invalid_certs(!checks)
            .tls_built_in_root_certs(false),
        ClientBuilder::add_root_certificate,
    );
    match &config.tls_client_pem {
        Some((cert, key)) => {
            Ok(builder.identity(Identity::from_pem(format!("{cert}\n{key}").as_bytes())?))
        }
        None => Ok(builder),
    }
}

/// A CA, a certificate it signs for `127.0.0.1` and one it signs for a
/// client, made when a test asks, and a server that answers ClickHouse's
/// `/ping` with them: TLS to ClickHouse tested without keys in the
/// repository or a ClickHouse that speaks it.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
        KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
    };
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use rustls::server::WebPkiClientVerifier;
    use rustls::{RootCertStore, ServerConfig};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    /// Why the certificates or the server could not be set up.
    pub type TestTlsError = Box<dyn std::error::Error + Send + Sync>;

    /// What an install would be configured with, and the server's side.
    #[derive(Debug)]
    pub struct TestTls {
        /// The CA's certificate (`CLICKHOUSE_TLS_CA`).
        pub ca_pem: String,
        /// The client's certificate (`CLICKHOUSE_TLS_CERT`).
        pub client_cert_pem: String,
        /// The client's key (`CLICKHOUSE_TLS_KEY`).
        pub client_key_pem: String,
        ca: CertificateDer<'static>,
        server: CertificateDer<'static>,
        server_key: Vec<u8>,
    }

    impl TestTls {
        /// A new CA and the certificates it signs.
        pub fn generate() -> Result<Self, TestTlsError> {
            let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
            let mut ca = CertificateParams::new(Vec::<String>::new())?;
            ca.distinguished_name
                .push(DnType::CommonName, "OneUptime test ClickHouse CA");
            ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
            let ca_cert = ca.self_signed(&ca_key)?;
            let issuer = Issuer::new(ca, ca_key);

            let server_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
            let mut server = CertificateParams::new(vec!["127.0.0.1".to_string()])?;
            server.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
            let server_cert = server.signed_by(&server_key, &issuer)?;

            let client_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
            let mut client = CertificateParams::new(Vec::<String>::new())?;
            client
                .distinguished_name
                .push(DnType::CommonName, "oneuptime");
            client.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
            let client_cert = client.signed_by(&client_key, &issuer)?;

            Ok(Self {
                ca_pem: ca_cert.pem(),
                client_cert_pem: client_cert.pem(),
                client_key_pem: client_key.serialize_pem(),
                ca: ca_cert.der().clone(),
                server: server_cert.der().clone(),
                server_key: server_key.serialize_der(),
            })
        }

        /// The URL of a server on 127.0.0.1 that answers one connection's
        /// `GET /ping` as ClickHouse does, over TLS with the certificate the
        /// CA signed. With `client_certificate`, it asks for the client's and
        /// refuses a connection without one the CA signed.
        pub async fn serve_once(&self, client_certificate: bool) -> Result<String, TestTlsError> {
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let versions = ServerConfig::builder_with_provider(Arc::clone(&provider))
                .with_safe_default_protocol_versions()?;
            let mut roots = RootCertStore::empty();
            roots.add(self.ca.clone())?;
            let config = if client_certificate {
                let verifier =
                    WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
                        .build()?;
                versions.with_client_cert_verifier(verifier)
            } else {
                versions.with_no_client_auth()
            };
            let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.server_key.clone()));
            let config = config.with_single_cert(vec![self.server.clone()], key)?;
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let url = format!("https://127.0.0.1:{}", listener.local_addr()?.port());
            tokio::spawn(answer_once(TlsAcceptor::from(Arc::new(config)), listener));
            Ok(url)
        }
    }

    /// ClickHouse's answer to `GET /ping`, on a connection it then closes.
    pub(super) const PONG: &[u8] =
        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nOk.\n";

    /// Answers the first connection. Written and flushed in one poll, so the
    /// task ends before the client has its answer and a test that stops
    /// then cuts nothing off.
    async fn answer_once(acceptor: TlsAcceptor, listener: TcpListener) -> std::io::Result<()> {
        let (tcp, _) = listener.accept().await?;
        let mut tls = acceptor.accept(tcp).await?;
        let mut request = [0_u8; 1024];
        let _ = tls.read(&mut request).await?;
        tls.write_all(PONG).await?;
        tls.flush().await
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{TestTls, TestTlsError, PONG};
    use crate::{ClickHouseClient, ClickHouseConfig};
    use ou_http_kit::testing::run_again;
    use ou_tls::testing::{cases, Server, Speaks, RSA_KEY_EXCHANGE};
    use std::ffi::OsString;

    /// A client of `url` as an install with `tls` configured would make it.
    fn client(url: &str, ca: Option<&TestTls>, identity: Option<&TestTls>) -> ClickHouseConfig {
        let mut config = ClickHouseConfig::new(url);
        config.tls_ca_pem = ca.map(|tls| tls.ca_pem.clone());
        config.tls_client_pem =
            identity.map(|tls| (tls.client_cert_pem.clone(), tls.client_key_pem.clone()));
        config
    }

    async fn pings(config: ClickHouseConfig) -> Result<bool, TestTlsError> {
        Ok(ClickHouseClient::new(config)?.ping().await.is_ok())
    }

    #[test]
    fn a_ca_that_is_pem_but_no_certificate_is_refused_when_the_client_is_made() {
        // Base64 that a PEM block holds, but bytes that are no X.509 certificate:
        // the bundle reads, and the client refuses to trust it.
        let mut config = ClickHouseConfig::new("https://127.0.0.1:8443");
        config.tls_ca_pem = Some(
            "-----BEGIN CERTIFICATE-----\nbm90IGEgY2VydGlmaWNhdGU=\n-----END CERTIFICATE-----\n"
                .to_string(),
        );
        assert!(matches!(
            ClickHouseClient::new(config),
            Err(crate::ClickHouseError::Http(_))
        ));
    }

    /// The certificates people make themselves are taken, and the others refused with their
    /// reason (#17370), from a server of TLS 1.3 and from one that knows the RSA key exchange
    /// alone (#17371).
    #[tokio::test]
    async fn a_certificate_is_taken_or_refused_as_node_did() -> Result<(), TestTlsError> {
        for case in cases()? {
            for speaks in [Speaks::Tls13, RSA_KEY_EXCHANGE] {
                let context = speaks.server(&case.certificate, None)?;
                let server = Server::answering(context, PONG).await?;
                let mut config =
                    ClickHouseConfig::new(format!("https://localhost:{}", server.port()));
                config.tls_ca_pem = Some(case.ca.pem()?);
                let came = match ClickHouseClient::new(config)?.ping().await {
                    Ok(()) => "an answer".to_string(),
                    Err(error) => error.to_string(),
                };
                let expected = case.refused.unwrap_or("an answer");
                assert!(came.contains(expected), "{}, {speaks:?}: {came}", case.kind);
                // The server's log has to say whose certificate it is.
                let of_ca = "certificate has expired, the CA's (CERT_HAS_EXPIRED)";
                assert_eq!(came.contains(of_ca), case.kind == "under an expired CA");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_private_ca_is_trusted_when_it_is_given() -> Result<(), TestTlsError> {
        let tls = TestTls::generate()?;
        // The public CAs do not sign it.
        assert!(!pings(client(&tls.serve_once(false).await?, None, None)).await?);
        assert!(pings(client(&tls.serve_once(false).await?, Some(&tls), None)).await?);
        Ok(())
    }

    /// Set in the child: the URL of a ClickHouse the test's CA signed for, the
    /// CA the client is given, if any, and whether the ping must get through.
    const CHILD_URL: &str = "OU_DB_CH_PROCESS_ROOTS_CHILD_URL";
    const CHILD_CA: &str = "OU_DB_CH_PROCESS_ROOTS_CHILD_CA";
    const CHILD_TRUSTED: &str = "OU_DB_CH_PROCESS_ROOTS_CHILD_TRUSTED";

    /// Without a CA of its own, the client trusts what Node's does: the public
    /// CAs and the certificates of the file `NODE_EXTRA_CA_CERTS` names, which a
    /// process reads once, so each case is a child process of its own. A CA of
    /// its own replaces both.
    #[tokio::test]
    async fn without_a_ca_the_client_trusts_the_certificates_node_extra_ca_certs_names(
    ) -> Result<(), TestTlsError> {
        if let Some(url) = std::env::var_os(CHILD_URL) {
            let url = url.into_string().map_err(|_| "not text")?;
            let mut config = ClickHouseConfig::new(&url);
            config.tls_ca_pem = std::env::var(CHILD_CA).ok();
            let trusted = std::env::var_os(CHILD_TRUSTED).is_some();
            assert_eq!(pings(config).await?, trusted);
            return Ok(());
        }
        let test =
            "tls::tests::without_a_ca_the_client_trusts_the_certificates_node_extra_ca_certs_names";
        let (tls, other) = (TestTls::generate()?, TestTls::generate()?);
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("ca.pem");
        std::fs::write(&file, &tls.ca_pem)?;
        let url = |url: String| (CHILD_URL, OsString::from(url));
        let trusted = (CHILD_TRUSTED, OsString::from("1"));
        let extra = ("NODE_EXTRA_CA_CERTS", OsString::from(&file));
        run_again(
            test,
            &[url(tls.serve_once(false).await?), trusted, extra.clone()],
            &[],
        )
        .await?;
        let unset = ["NODE_EXTRA_CA_CERTS"];
        run_again(test, &[url(tls.serve_once(false).await?)], &unset).await?;
        // A file that cannot be read leaves the public CAs alone.
        let gone = (
            "NODE_EXTRA_CA_CERTS",
            OsString::from(dir.path().join("gone")),
        );
        run_again(test, &[url(tls.serve_once(false).await?), gone], &[]).await?;
        // A CA of the client's own is the only one it trusts.
        let own = (CHILD_CA, OsString::from(&other.ca_pem));
        let set = [url(tls.serve_once(false).await?), own.clone(), extra];
        run_again(test, &set, &[]).await?;
        // Where no certificate is checked, neither of them counts (#17957).
        for of_its_own in [None, Some(own)] {
            let mut set = vec![
                url(tls.serve_once(false).await?),
                (CHILD_TRUSTED, OsString::from("1")),
                ("NODE_TLS_REJECT_UNAUTHORIZED", OsString::from("0")),
            ];
            set.extend(of_its_own);
            run_again(test, &set, &unset).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn only_the_given_ca_is_trusted() -> Result<(), TestTlsError> {
        let (tls, other) = (TestTls::generate()?, TestTls::generate()?);
        let url = other.serve_once(false).await?;
        assert!(!pings(client(&url, Some(&tls), None)).await?);
        Ok(())
    }

    #[tokio::test]
    async fn the_client_certificate_goes_with_the_ca() -> Result<(), TestTlsError> {
        let tls = TestTls::generate()?;
        assert!(!pings(client(&tls.serve_once(true).await?, Some(&tls), None)).await?);
        let both = client(&tls.serve_once(true).await?, Some(&tls), Some(&tls));
        assert!(pings(both).await?);
        Ok(())
    }

    #[test]
    fn pem_that_holds_no_certificate_or_key_is_refused() -> Result<(), TestTlsError> {
        let mut no_ca = ClickHouseConfig::new("https://127.0.0.1:1");
        no_ca.tls_ca_pem = Some("not a certificate".to_string());
        let refused = ClickHouseClient::new(no_ca)
            .err()
            .map(|err| err.to_string());
        assert_eq!(
            refused.as_deref(),
            Some("ClickHouse HTTP error: CLICKHOUSE_TLS_CA holds no PEM certificate")
        );

        let tls = TestTls::generate()?;
        let mut no_key = client("https://127.0.0.1:1", Some(&tls), None);
        no_key.tls_client_pem = Some((tls.client_cert_pem.clone(), String::new()));
        assert!(ClickHouseClient::new(no_key).is_err());
        Ok(())
    }

    #[test]
    fn debug_output_names_no_secret() -> Result<(), TestTlsError> {
        let tls = TestTls::generate()?;
        let mut config = client("https://ch.internal:8443", Some(&tls), Some(&tls));
        config.password = "s3cret-password".to_string();
        let shown = format!("{config:?}");
        assert!(shown.contains("tls_client_pem: true"), "{shown}");
        assert!(!shown.contains("s3cret-password"), "{shown}");
        assert!(!shown.contains("PRIVATE KEY"), "{shown}");
        Ok(())
    }
}
