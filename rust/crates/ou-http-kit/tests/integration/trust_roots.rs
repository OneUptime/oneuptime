//! The certificates a client trusts as Node's Runner did (#14099): Node ran
//! with `--use-openssl-ca`, trusting OpenSSL's store (`SSL_CERT_FILE`,
//! `SSL_CERT_DIR`, else the system's), and the certificates of the file
//! `NODE_EXTRA_CA_CERTS` names. Every warning here is the one Node printed for
//! the same file.
//!
//! OpenSSL's store is read from the environment. A test may not set this
//! process's (that is `unsafe`, which the workspace forbids), so the test that
//! needs it runs itself again as a child process with `SSL_CERT_FILE` set.

use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::{HeaderMap, Method};
use ou_http_kit::{
    node_tls_config_with, AllowlistEntry, CertificateCheck, PinnedRequest, RetryConfig, SsrfPolicy,
    TlsOptions, TrustRoots,
};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

type TestError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// Set in the child: the ports of the servers whose certificates the CA in
/// `SSL_CERT_FILE` and the CA in this file signed, and the file.
const CHILD_STORE_PORT: &str = "OU_HTTP_KIT_TRUST_CHILD_STORE_PORT";
const CHILD_EXTRA_PORT: &str = "OU_HTTP_KIT_TRUST_CHILD_EXTRA_PORT";
const CHILD_EXTRA_FILE: &str = "OU_HTTP_KIT_TRUST_CHILD_EXTRA_FILE";

/// What Node said of a server whose certificate no root it trusts signed.
const UNTRUSTED: &str = "unable to verify the first certificate; if the root CA is installed locally, try running Node.js with --use-system-ca";

/// A CA of the test's own, made as it runs: no key is committed.
struct TestCa {
    issuer: CertifiedIssuer<'static, KeyPair>,
}

impl TestCa {
    fn new(name: &str) -> Result<Self, rcgen::Error> {
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        Ok(Self {
            issuer: CertifiedIssuer::self_signed(params, KeyPair::generate()?)?,
        })
    }

    fn pem(&self) -> String {
        self.issuer.pem()
    }

    /// A server on 127.0.0.1 presenting a certificate for `localhost` this
    /// CA signed, answering each connection with "tls ok"; its port.
    async fn serve(&self) -> Result<u16, TestError> {
        let key = KeyPair::generate()?;
        let leaf =
            CertificateParams::new(vec!["localhost".to_string()])?.signed_by(&key, &self.issuer)?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let leaf_key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![leaf.der().clone()], leaf_key)?;
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        drop(tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                drop(tokio::spawn(async move {
                    let Ok(mut stream) = acceptor.accept(socket).await else {
                        return;
                    };
                    let mut request = [0u8; 1024];
                    let _ = stream.read(&mut request).await;
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\ntls ok")
                        .await;
                    let _ = stream.shutdown().await;
                }));
            }
        }));
        Ok(port)
    }
}

/// What a GET of the server on `port` got, trusting `roots`: its body, or
/// what the request failed with, as a client of its own sends it.
async fn get(roots: &TrustRoots, port: u16) -> Result<String, String> {
    let tls = node_tls_config_with(CertificateCheck::Required, roots)?;
    let client = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|error| error.to_string())?;
    let answer = client
        .get(format!("https://localhost:{port}/"))
        .send()
        .await
        .map_err(|error| error.to_string())?;
    answer.text().await.map_err(|error| error.to_string())
}

/// What a pinned request to the server on `port` got, trusting `roots`.
async fn get_pinned(roots: &TrustRoots, port: u16) -> Result<String, String> {
    let request = PinnedRequest {
        method: Method::GET,
        url: &format!("https://localhost:{port}/"),
        resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        headers: HeaderMap::new(),
        body: None,
        certificate_check: CertificateCheck::Required,
        tls_options: TlsOptions::default(),
    };
    let policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("localhost".to_string())],
        ..SsrfPolicy::default()
    };
    let retry = RetryConfig {
        max_attempts: 1,
        request_timeout: Duration::from_secs(20),
        ..RetryConfig::default()
    };
    match request
        .send_direct_trusting(&policy, &retry, roots, None)
        .await
    {
        Ok(answer) => Ok(String::from_utf8_lossy(&answer.body).into_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// A directory of the test's own, gone when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> std::io::Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let dir =
            std::env::temp_dir().join(format!("ou-http-kit-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn file(&self, name: &str, contents: &str) -> std::io::Result<PathBuf> {
        let path = self.0.join(name);
        std::fs::write(&path, contents)?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The warning Node printed for `path`, ending as given.
fn ignored(path: &Path, reason: &str) -> Option<String> {
    Some(format!(
        "Warning: Ignoring extra certs from `{}`, load failed: {reason}",
        path.display()
    ))
}

#[tokio::test]
async fn openssls_store_and_the_extra_certificates_are_trusted_as_node_trusted_them() -> TestResult
{
    if let Some((store_port, extra_port, extra)) = child_settings()? {
        // The CA in SSL_CERT_FILE, and the one in NODE_EXTRA_CA_CERTS.
        let (roots, warning) = TrustRoots::openssl_store(Some(&extra));
        assert_eq!(warning, None);
        assert_eq!(get(&roots, store_port).await, Ok("tls ok".to_string()));
        assert_eq!(
            get_pinned(&roots, extra_port).await,
            Ok("tls ok".to_string())
        );

        // Without the extra file, only OpenSSL's store.
        let (store_only, _) = TrustRoots::openssl_store(None);
        assert_eq!(get(&store_only, store_port).await, Ok("tls ok".to_string()));
        let refused = get_pinned(&store_only, extra_port).await;
        assert_eq!(refused, Err(UNTRUSTED.to_string()));

        // The web PKI's roots trust neither.
        let web_pki = TrustRoots::web_pki();
        assert_eq!(
            get_pinned(&web_pki, store_port).await,
            Err(UNTRUSTED.to_string())
        );
        return Ok(());
    }

    let in_store = TestCa::new("Store Root")?;
    let extra = TestCa::new("Extra Root")?;
    let scratch = Scratch::new("trust")?;
    let store_file = scratch.file("store.pem", &in_store.pem())?;
    let extra_file = scratch.file("extra.pem", &extra.pem())?;
    let store_port = in_store.serve().await?;
    let extra_port = extra.serve().await?;

    let mut child = std::process::Command::new(std::env::current_exe()?);
    child
        .args([
            "trust_roots::openssls_store_and_the_extra_certificates_are_trusted_as_node_trusted_them",
            "--exact",
            "--nocapture",
        ])
        .env("SSL_CERT_FILE", &store_file)
        .env_remove("SSL_CERT_DIR")
        .env(CHILD_STORE_PORT, store_port.to_string())
        .env(CHILD_EXTRA_PORT, extra_port.to_string())
        .env(CHILD_EXTRA_FILE, &extra_file);
    let output = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::task::spawn_blocking(move || child.output()),
    )
    .await???;
    assert!(
        output.status.success(),
        "the child failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[tokio::test]
async fn a_store_that_holds_no_certificate_trusts_nothing_as_nodes_did() -> TestResult {
    if let Some((store_port, ..)) = child_settings()? {
        let (roots, warning) = TrustRoots::openssl_store(None);
        assert_eq!(warning, None);
        assert_eq!(
            get_pinned(&roots, store_port).await,
            Err(UNTRUSTED.to_string())
        );
        return Ok(());
    }

    let ca = TestCa::new("Unknown Root")?;
    let scratch = Scratch::new("empty-store")?;
    let empty = scratch.file("empty.pem", "")?;
    let port = ca.serve().await?;
    let mut child = std::process::Command::new(std::env::current_exe()?);
    child
        .args([
            "trust_roots::a_store_that_holds_no_certificate_trusts_nothing_as_nodes_did",
            "--exact",
            "--nocapture",
        ])
        .env("SSL_CERT_FILE", &empty)
        .env_remove("SSL_CERT_DIR")
        .env(CHILD_STORE_PORT, port.to_string())
        .env(CHILD_EXTRA_PORT, "0")
        .env(CHILD_EXTRA_FILE, &empty);
    let output = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::task::spawn_blocking(move || child.output()),
    )
    .await???;
    assert!(
        output.status.success(),
        "the child failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[tokio::test]
async fn the_extra_certificates_are_read_as_node_reads_them() -> TestResult {
    let ca = TestCa::new("Extra Root")?;
    let port = ca.serve().await?;
    let scratch = Scratch::new("extra")?;
    let missing = scratch.0.join("missing.pem");
    let broken = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    let cases = [
        (
            missing.clone(),
            ignored(
                &missing,
                "error:80000002:system library::No such file or directory",
            ),
        ),
        // A directory, or a file with no certificate, adds none, silently.
        (scratch.0.clone(), None),
        (scratch.file("text.pem", "not a pem")?, None),
        (
            scratch.file("start.pem", "-----BEGIN CERTIFICATE\nAAAA\n")?,
            None,
        ),
    ];
    for (path, warning) in cases {
        let (roots, said) = TrustRoots::openssl_store(Some(&path));
        assert_eq!(said, warning, "{}", path.display());
        assert_eq!(
            get_pinned(&roots, port).await,
            Err(UNTRUSTED.to_string()),
            "{}",
            path.display()
        );
    }

    // The certificates before the first that cannot be read are trusted.
    let readable = ca.pem();
    for (name, rest, reason) in [
        (
            "base64.pem",
            "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n",
            "error:04800064:PEM routines::bad base64 decode",
        ),
        (
            "end.pem",
            "-----BEGIN CERTIFICATE-----\nAAAA\n",
            "error:04800066:PEM routines::bad end line",
        ),
        ("asn1.pem", broken, "error:0488000D:PEM routines::ASN1 lib"),
    ] {
        let path = scratch.file(name, &format!("{readable}{rest}"))?;
        let (roots, said) = TrustRoots::openssl_store(Some(&path));
        assert_eq!(said, ignored(&path, reason), "{name}");
        assert_eq!(get_pinned(&roots, port).await, Ok("tls ok".to_string()));
    }
    Ok(())
}

/// The child's settings: the two servers' ports and the extra file.
fn child_settings() -> Result<Option<(u16, u16, PathBuf)>, TestError> {
    let Some(store_port) = std::env::var_os(CHILD_STORE_PORT) else {
        return Ok(None);
    };
    let port = |value: std::ffi::OsString| -> Result<u16, TestError> {
        Ok(value.into_string().map_err(|_| "not text")?.parse()?)
    };
    let extra_port = std::env::var_os(CHILD_EXTRA_PORT).ok_or("no extra port")?;
    let extra = std::env::var_os(CHILD_EXTRA_FILE).ok_or("no extra file")?;
    Ok(Some((
        port(store_port)?,
        port(extra_port)?,
        PathBuf::from(extra),
    )))
}
