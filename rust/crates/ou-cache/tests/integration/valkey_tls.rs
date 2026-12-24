//! `ValkeyCacheBackend` over TLS, against a real TLS server: a listener each test starts on
//! a loopback port, with certificates made as the test runs, that hands what it decrypts on
//! to the Valkey in `OU_TEST_VALKEY_URL`. The connection settings come from
//! `CacheMode::from_env`, which reads them as `Redis.ts` hands them to ioredis
//! (`tls: { ca, cert, key }`).
//!
//! A test whose connection is refused during the handshake needs no Valkey. One that
//! connects does: without `OU_TEST_VALKEY_URL` it prints that it skipped and passes,
//! unless `OU_TEST_REQUIRE_SERVICES=1`, which makes it fail instead. A test that connects
//! touches only one key, under a prefix unique to the run, and removes it.

use fred::prelude::{Config, Expiration, KeysInterface};
use ou_cache::{CacheBackend, CacheError, CacheMode, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_http_kit::testing::run_again;
use ou_tls::testing::{accept, cases, Case, Server, Speaks, RSA_KEY_EXCHANGE};
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, CertifiedIssuer, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::WebPkiClientVerifier;
use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

type TestError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// What Node said of a certificate nothing trusted signed.
const UNVERIFIED: &str = "unable to verify the first certificate (UNABLE_TO_VERIFY_LEAF_SIGNATURE)";

/// The Valkey to test against, or `None` (after saying so) when there is none to use.
fn valkey_url(test: &str) -> Result<Option<String>, TestError> {
    match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => Ok(Some(url)),
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") => Err(format!(
            "{test}: OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1"
        )
        .into()),
        _ => {
            println!("skipped {test}: set OU_TEST_VALKEY_URL to run it against a real Valkey");
            Ok(None)
        }
    }
}

/// The test Valkey's address, and the settings that reach it as `url` does.
fn upstream(url: &str) -> Result<(String, Vec<(String, String)>), TestError> {
    let config = Config::from_url(url)?;
    let server = config
        .server
        .hosts()
        .into_iter()
        .next()
        .ok_or("OU_TEST_VALKEY_URL names no server")?;
    let mut settings = Vec::new();
    if let Some(username) = config.username {
        settings.push(("VALKEY_USERNAME".to_string(), username));
    }
    if let Some(password) = config.password {
        settings.push(("VALKEY_PASSWORD".to_string(), password));
    }
    if let Some(database) = config.database {
        settings.push(("VALKEY_DB".to_string(), database.to_string()));
    }
    Ok((format!("{}:{}", server.host, server.port), settings))
}

/// A certificate authority made for one test.
struct TestCa(CertifiedIssuer<'static, KeyPair>);

impl TestCa {
    fn new(name: &str) -> Result<Self, rcgen::Error> {
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        Ok(Self(CertifiedIssuer::self_signed(
            params,
            KeyPair::generate()?,
        )?))
    }

    fn pem(&self) -> String {
        self.0.pem()
    }

    fn der(&self) -> CertificateDer<'static> {
        self.0.der().clone()
    }

    /// A certificate for `names` (DNS names or addresses), for `purpose`, signed by this CA.
    fn issue(
        &self,
        names: &[&str],
        purpose: ExtendedKeyUsagePurpose,
    ) -> Result<Issued, rcgen::Error> {
        let key = KeyPair::generate()?;
        let mut params =
            CertificateParams::new(names.iter().map(ToString::to_string).collect::<Vec<_>>())?;
        params
            .distinguished_name
            .push(DnType::CommonName, names.join(" "));
        params.extended_key_usages = vec![purpose];
        let cert = params.signed_by(&key, &self.0)?;
        Ok(Issued { cert, key })
    }
}

/// A certificate a test CA issued, with its key.
struct Issued {
    cert: Certificate,
    key: KeyPair,
}

impl Issued {
    fn server(ca: &TestCa, names: &[&str]) -> Result<Self, rcgen::Error> {
        ca.issue(names, ExtendedKeyUsagePurpose::ServerAuth)
    }

    fn client(ca: &TestCa) -> Result<Self, rcgen::Error> {
        ca.issue(
            &["ou-cache-test-client"],
            ExtendedKeyUsagePurpose::ClientAuth,
        )
    }

    fn cert_pem(&self) -> String {
        self.cert.pem()
    }

    fn key_pem(&self) -> String {
        self.key.serialize_pem()
    }
}

/// A TLS server presenting `server`, and, given `client_ca`, requiring a client
/// certificate that CA issued.
fn server_config(
    server: &Issued,
    client_ca: Option<&TestCa>,
) -> Result<rustls::ServerConfig, TestError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?;
    let builder = match client_ca {
        Some(ca) => {
            let mut roots = rustls::RootCertStore::empty();
            roots.add(ca.der())?;
            builder.with_client_cert_verifier(
                WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider).build()?,
            )
        }
        None => builder.with_no_client_auth(),
    };
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(server.key.serialize_der()));
    Ok(builder.with_single_cert(vec![server.cert.der().clone()], key)?)
}

/// Starts a TLS server on `bind` (a loopback address and port 0) that hands each
/// connection whose handshake succeeds on to `upstream`, or closes it when there is
/// none. Returns the port it listens on.
async fn start_tls_server(
    bind: &str,
    config: rustls::ServerConfig,
    upstream: Option<String>,
) -> Result<u16, TestError> {
    let listener = TcpListener::bind(bind).await?;
    let port = listener.local_addr()?.port();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let upstream = upstream.clone();
            tokio::spawn(async move {
                let Ok(mut client) = acceptor.accept(client).await else {
                    return;
                };
                let Some(upstream) = upstream else {
                    return;
                };
                if let Ok(mut valkey) = TcpStream::connect(upstream).await {
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut valkey).await;
                }
            });
        }
    });
    Ok(port)
}

/// What `ValkeyCacheBackend::connect_with_tls` returns for the mode `settings` make.
async fn connect(
    settings: Vec<(String, String)>,
) -> Result<Result<ValkeyCacheBackend, CacheError>, TestError> {
    let CacheMode::Valkey { url, tls } = CacheMode::from_env(&EnvSource::from_pairs(settings))?
    else {
        return Err("the settings name no Valkey".into());
    };
    Ok(timeout(
        Duration::from_secs(10),
        ValkeyCacheBackend::connect_with_tls(&url, &tls),
    )
    .await?)
}

/// The settings for a cache at `host`:`port`, with `extra`.
fn settings(host: &str, port: u16, extra: &[(&str, String)]) -> Vec<(String, String)> {
    let mut settings = vec![
        ("VALKEY_HOST".to_string(), host.to_string()),
        ("VALKEY_PORT".to_string(), port.to_string()),
    ];
    settings.extend(
        extra
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone())),
    );
    settings
}

/// The error a connection that should have failed returned.
fn refusal(connected: Result<ValkeyCacheBackend, CacheError>) -> Result<String, TestError> {
    match connected {
        Ok(_) => Err("the connection was expected to fail".into()),
        Err(CacheError::Backend(error) | CacheError::Away(error)) => Ok(error),
    }
}

/// Sets, reads back and deletes a key through `valkey`, as `test`.
async fn assert_round_trip(valkey: &ValkeyCacheBackend, test: &str) -> TestResult {
    let key = format!("ou-cache-test:{}:{test}:key", Uuid::new_v4());
    valkey
        .set(&key, "over-tls".to_string(), Duration::from_secs(30))
        .await?;
    assert_eq!(valkey.get(&key).await?.as_deref(), Some("over-tls"));
    valkey.delete(&key).await?;
    assert_eq!(valkey.get(&key).await?, None);
    Ok(())
}

#[tokio::test]
async fn the_tls_setting_alone_checks_the_server_against_the_web_pki_roots() -> TestResult {
    let ca = TestCa::new("ou-cache test CA")?;
    let server = Issued::server(&ca, &["127.0.0.1"])?;
    let port = start_tls_server("127.0.0.1:0", server_config(&server, None)?, None).await?;
    let connected = connect(settings(
        "127.0.0.1",
        port,
        &[("VALKEY_TLS_ENABLED", "true".to_string())],
    ))
    .await?;
    // A real handshake took place, and no web PKI root vouches for a test CA.
    let error = refusal(connected)?;
    assert!(error.contains(UNVERIFIED), "{error}");
    Ok(())
}

/// Set in the child: the port of the TLS server the test's CA signed for, and
/// whether its certificate must be trusted.
const CHILD_PORT: &str = "OU_CACHE_PROCESS_ROOTS_CHILD_PORT";
const CHILD_TRUSTED: &str = "OU_CACHE_PROCESS_ROOTS_CHILD_TRUSTED";

/// Without `VALKEY_TLS_CA`, a TLS connection trusts what Node's `tls.connect` does:
/// the web PKI's roots and the certificates of the file `NODE_EXTRA_CA_CERTS` names,
/// which a process reads once, so each case is a child process of its own.
#[tokio::test]
async fn the_tls_setting_alone_trusts_the_certificates_node_extra_ca_certs_names() -> TestResult {
    let test = "the_tls_setting_alone_trusts_the_certificates_node_extra_ca_certs_names";
    if let Some(port) = std::env::var_os(CHILD_PORT) {
        let port: u16 = port.into_string().map_err(|_| "not text")?.parse()?;
        let url = valkey_url(test)?.ok_or("the parent had a Valkey")?;
        let (_, mut valkey_settings) = upstream(&url)?;
        valkey_settings.extend(settings(
            "127.0.0.1",
            port,
            &[("VALKEY_TLS_ENABLED", "true".to_string())],
        ));
        let connected = connect(valkey_settings).await?;
        if std::env::var_os(CHILD_TRUSTED).is_none() {
            let error = refusal(connected)?;
            assert!(error.contains(UNVERIFIED), "{error}");
            return Ok(());
        }
        return assert_round_trip(&connected?, test).await;
    }
    let Some(url) = valkey_url(test)? else {
        return Ok(());
    };
    let (valkey, _) = upstream(&url)?;
    let ca = TestCa::new("ou-cache internal CA")?;
    let server = Issued::server(&ca, &["127.0.0.1"])?;
    let port = start_tls_server("127.0.0.1:0", server_config(&server, None)?, Some(valkey)).await?;
    let port = OsString::from(port.to_string());
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("ca.pem");
    std::fs::write(&file, ca.pem())?;
    let full_test = format!("valkey_tls::{test}");
    run_again(
        &full_test,
        &[
            (CHILD_PORT, port.clone()),
            (CHILD_TRUSTED, OsString::from("1")),
            ("NODE_EXTRA_CA_CERTS", file.into()),
        ],
        &[],
    )
    .await?;
    // Where no certificate is checked, none has to be trusted (#17957).
    run_again(
        &full_test,
        &[
            (CHILD_PORT, port.clone()),
            (CHILD_TRUSTED, OsString::from("1")),
            ("NODE_TLS_REJECT_UNAUTHORIZED", "0".into()),
        ],
        &["NODE_EXTRA_CA_CERTS"],
    )
    .await?;
    // A file that cannot be read leaves the web PKI's roots alone.
    run_again(
        &full_test,
        &[
            (CHILD_PORT, port),
            ("NODE_EXTRA_CA_CERTS", dir.path().join("gone.pem").into()),
        ],
        &[],
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_valkeys_url_connects_with_tls() -> TestResult {
    let ca = TestCa::new("ou-cache test CA")?;
    let server = Issued::server(&ca, &["127.0.0.1"])?;
    let port = start_tls_server("127.0.0.1:0", server_config(&server, None)?, None).await?;
    let connected = timeout(
        Duration::from_secs(10),
        ValkeyCacheBackend::connect(&format!("VALKEYS://127.0.0.1:{port}")),
    )
    .await?;
    let error = refusal(connected)?;
    assert!(error.contains(UNVERIFIED), "{error}");
    Ok(())
}

#[tokio::test]
async fn a_configured_ca_is_trusted_for_the_server_certificate() -> TestResult {
    let test = "a_configured_ca_is_trusted_for_the_server_certificate";
    let Some(url) = valkey_url(test)? else {
        return Ok(());
    };
    let (valkey, mut valkey_settings) = upstream(&url)?;
    let ca = TestCa::new("ou-cache test CA")?;
    let server = Issued::server(&ca, &["127.0.0.1"])?;
    let port = start_tls_server("127.0.0.1:0", server_config(&server, None)?, Some(valkey)).await?;
    valkey_settings.extend(settings("127.0.0.1", port, &[("VALKEY_TLS_CA", ca.pem())]));
    let valkey = connect(valkey_settings).await??;
    assert_round_trip(&valkey, test).await
}

/// A TLS server that speaks as `speaks` says, shows the certificate of `case`, and hands
/// each connection on to the Valkey at `upstream`.
async fn in_front_of(upstream: &str, case: &Case, speaks: Speaks) -> Result<Server, TestError> {
    let context = speaks.server(&case.certificate, None)?;
    let upstream = upstream.to_string();
    Server::start(move |client| {
        let (context, upstream) = (context.clone(), upstream.clone());
        async move {
            let Ok(mut client) = accept(&context, client).await else {
                return;
            };
            if let Ok(mut valkey) = TcpStream::connect(upstream).await {
                let _ = tokio::io::copy_bidirectional(&mut client, &mut valkey).await;
            }
        }
    })
    .await
}

/// The certificates people make themselves are taken, and the others refused with their
/// reason (#17370), from a server of TLS 1.3 and from one that knows the RSA key exchange
/// alone (#17371).
#[tokio::test]
async fn a_certificate_is_taken_or_refused_as_node_did() -> TestResult {
    let test = "a_certificate_is_taken_or_refused_as_node_did";
    let Some(url) = valkey_url(test)? else {
        return Ok(());
    };
    let (valkey, of_valkey) = upstream(&url)?;
    for case in cases()? {
        for speaks in [Speaks::Tls13, RSA_KEY_EXCHANGE] {
            let server = in_front_of(&valkey, &case, speaks).await?;
            let ca = [("VALKEY_TLS_CA", case.ca.pem()?)];
            let mut given = settings("localhost", server.port(), &ca);
            given.extend(of_valkey.clone());
            let connected = connect(given).await?;
            match case.refused {
                None => {
                    let valkey =
                        connected.map_err(|error| format!("{}, {speaks:?}: {error}", case.kind))?;
                    assert_round_trip(&valkey, test).await?;
                }
                Some(reason) => {
                    let error = refusal(connected)?;
                    assert!(error.contains(reason), "{}, {speaks:?}: {error}", case.kind);
                    // The server's log has to say whose certificate it is.
                    let of_ca = "certificate has expired, the CA's (CERT_HAS_EXPIRED)";
                    assert_eq!(error.contains(of_ca), case.kind == "under an expired CA");
                }
            }
        }
    }
    Ok(())
}

/// The cache's client is the cache's own connection, TLS and all: what one
/// writes the other reads, through the one TLS server.
#[tokio::test]
async fn the_caches_client_is_its_tls_connection() -> TestResult {
    let test = "the_caches_client_is_its_tls_connection";
    let Some(url) = valkey_url(test)? else {
        return Ok(());
    };
    let (valkey, mut valkey_settings) = upstream(&url)?;
    let ca = TestCa::new("ou-cache test CA")?;
    let server = Issued::server(&ca, &["127.0.0.1"])?;
    let port = start_tls_server("127.0.0.1:0", server_config(&server, None)?, Some(valkey)).await?;
    valkey_settings.extend(settings("127.0.0.1", port, &[("VALKEY_TLS_CA", ca.pem())]));
    let cache = connect(valkey_settings).await??;
    let client = cache.client().clone();

    let key = format!("ou-cache-test:{}:{test}:key", Uuid::new_v4());
    cache
        .set(&key, "from-the-cache".to_string(), Duration::from_secs(30))
        .await?;
    let read: Option<String> = client.get(&key).await?;
    assert_eq!(read.as_deref(), Some("from-the-cache"));
    let (): () = client
        .set(
            &key,
            "from-the-client",
            Some(Expiration::EX(30)),
            None,
            false,
        )
        .await?;
    assert_eq!(cache.get(&key).await?.as_deref(), Some("from-the-client"));
    let removed: i64 = client.del(&key).await?;
    assert_eq!(removed, 1);
    assert_eq!(cache.get(&key).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_configured_ca_that_did_not_sign_the_server_certificate_is_refused() -> TestResult {
    let ca = TestCa::new("ou-cache test CA")?;
    let other_ca = TestCa::new("another ou-cache test CA")?;
    let server = Issued::server(&ca, &["127.0.0.1"])?;
    let port = start_tls_server("127.0.0.1:0", server_config(&server, None)?, None).await?;
    let connected = connect(settings(
        "127.0.0.1",
        port,
        &[("VALKEY_TLS_CA", other_ca.pem())],
    ))
    .await?;
    let error = refusal(connected)?;
    assert!(error.contains(UNVERIFIED), "{error}");
    Ok(())
}

#[tokio::test]
async fn a_ca_holding_no_pem_certificate_fails_connect_with_a_clear_error() -> TestResult {
    let key_only = KeyPair::generate()?.serialize_pem();
    for ca in ["not a certificate".to_string(), key_only] {
        // Refused before anything is dialled: no server listens on port 9.
        let connected = connect(settings("127.0.0.1", 9, &[("REDIS_TLS_CA", ca)])).await?;
        assert_eq!(
            refusal(connected)?,
            "TLS Error: VALKEY_TLS_CA holds no PEM certificate"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_client_certificate_or_key_holding_no_pem_fails_connect_with_a_clear_error() -> TestResult
{
    let ca = TestCa::new("ou-cache test CA")?;
    let client = Issued::client(&ca)?;
    let connected = connect(settings(
        "127.0.0.1",
        9,
        &[
            ("VALKEY_TLS_CERT", client.key_pem()),
            ("VALKEY_TLS_KEY", client.key_pem()),
        ],
    ))
    .await?;
    assert_eq!(
        refusal(connected)?,
        "TLS Error: VALKEY_TLS_CERT holds no PEM certificate"
    );
    let connected = connect(settings(
        "127.0.0.1",
        9,
        &[
            ("VALKEY_TLS_CERT", client.cert_pem()),
            ("VALKEY_TLS_KEY", client.cert_pem()),
        ],
    ))
    .await?;
    assert_eq!(
        refusal(connected)?,
        "TLS Error: VALKEY_TLS_KEY holds no PEM private key"
    );
    Ok(())
}

#[tokio::test]
async fn a_key_that_is_not_the_client_certificates_fails_connect() -> TestResult {
    let ca = TestCa::new("ou-cache test CA")?;
    let client = Issued::client(&ca)?;
    let other_client = Issued::client(&ca)?;
    let connected = connect(settings(
        "127.0.0.1",
        9,
        &[
            ("VALKEY_TLS_CERT", client.cert_pem()),
            ("VALKEY_TLS_KEY", other_client.key_pem()),
        ],
    ))
    .await?;
    assert_eq!(
        refusal(connected)?,
        "TLS Error: VALKEY_TLS_CERT and VALKEY_TLS_KEY cannot be used: key values mismatch"
    );
    Ok(())
}

#[tokio::test]
async fn a_client_certificate_is_presented_with_its_key() -> TestResult {
    let test = "a_client_certificate_is_presented_with_its_key";
    let Some(url) = valkey_url(test)? else {
        return Ok(());
    };
    let (valkey, mut valkey_settings) = upstream(&url)?;
    let ca = TestCa::new("ou-cache test CA")?;
    let client_ca = TestCa::new("ou-cache test client CA")?;
    let server = Issued::server(&ca, &["localhost"])?;
    let client = Issued::client(&client_ca)?;
    let config = server_config(&server, Some(&client_ca))?;
    let port = start_tls_server("127.0.0.1:0", config, Some(valkey)).await?;
    valkey_settings.extend(settings(
        "localhost",
        port,
        &[
            ("VALKEY_TLS_CA", ca.pem()),
            ("VALKEY_TLS_CERT", client.cert_pem()),
            ("VALKEY_TLS_KEY", client.key_pem()),
        ],
    ));
    // The server refuses any connection that does not present a certificate its client
    // CA issued, so a round trip shows the client presented one.
    let valkey = connect(valkey_settings).await??;
    assert_round_trip(&valkey, test).await
}

#[tokio::test]
async fn a_server_requiring_a_client_certificate_refuses_a_client_without_both_halves() -> TestResult
{
    let ca = TestCa::new("ou-cache test CA")?;
    let server = Issued::server(&ca, &["127.0.0.1"])?;
    let client = Issued::client(&ca)?;
    for client_settings in [
        vec![],
        // OpenSSL, under Node, presents no certificate without its key.
        vec![("VALKEY_TLS_CERT", client.cert_pem())],
    ] {
        let config = server_config(&server, Some(&ca))?;
        let port = start_tls_server("127.0.0.1:0", config, None).await?;
        let mut extra = vec![("VALKEY_TLS_CA", ca.pem())];
        extra.extend(client_settings);
        let error = refusal(connect(settings("127.0.0.1", port, &extra)).await?)?;
        assert!(error.contains("certificate required"), "{error}");
    }
    Ok(())
}

#[tokio::test]
async fn an_ipv6_server_is_checked_against_its_address() -> TestResult {
    let test = "an_ipv6_server_is_checked_against_its_address";
    let Some(url) = valkey_url(test)? else {
        return Ok(());
    };
    let (valkey, mut valkey_settings) = upstream(&url)?;
    let ca = TestCa::new("ou-cache test CA")?;
    let server = Issued::server(&ca, &["::1"])?;
    let port = start_tls_server("[::1]:0", server_config(&server, None)?, Some(valkey)).await?;
    // The URL holds the host as [::1]; the certificate names the address ::1.
    valkey_settings.extend(settings("::1", port, &[("VALKEY_TLS_CA", ca.pem())]));
    let valkey = connect(valkey_settings).await??;
    assert_round_trip(&valkey, test).await
}
