//! A client that reads whatever certificate a server presents, as Node's
//! `tls.connect` with `rejectUnauthorized: false` reads it
//! (`node_tls_config_reading`): the handshake goes on whatever the chain is,
//! and what the server presented is kept with the code Node's
//! `TLSSocket.authorizationError` would have given it. Each server here is
//! one this test starts, with certificates made as it runs.

use std::net::Ipv4Addr;
use std::sync::Arc;

use ou_http_kit::{node_tls_config_reading, PresentedCertificate, TrustRoots};
use rcgen::{
    date_time_ymd, BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

type TestError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// A certificate authority of the test's own.
fn authority(name: &str) -> Result<CertifiedIssuer<'static, KeyPair>, TestError> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    Ok(CertifiedIssuer::self_signed(params, KeyPair::generate()?)?)
}

/// What a server presents: its chain, its own first, and its key.
struct Served {
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
}

/// A certificate for `names` that `issuer` signed, valid from `from` to `to`
/// (years), and the certificates `with` after it.
fn signed(
    names: &[&str],
    issuer: &CertifiedIssuer<'static, KeyPair>,
    years: (i32, i32),
    with: &[CertificateDer<'static>],
) -> Result<Served, TestError> {
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::new(
        names
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>(),
    )?;
    params.not_before = date_time_ymd(years.0, 1, 1);
    params.not_after = date_time_ymd(years.1, 1, 1);
    let leaf = params.signed_by(&key, issuer)?;
    let mut chain = vec![leaf.der().clone()];
    chain.extend(with.iter().cloned());
    Ok(Served {
        chain,
        key: PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
    })
}

/// A server on 127.0.0.1 that presents `served` to each connection; its port.
async fn serve(served: Served) -> Result<u16, TestError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(served.chain, served.key)?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    drop(tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            drop(tokio::spawn(async move {
                let _ = acceptor.accept(socket).await;
            }));
        }
    }));
    Ok(port)
}

/// What the server on `port` presented when opened as `name`, trusting
/// `roots`: the handshake must succeed whatever it presented.
async fn read(
    port: u16,
    name: &str,
    roots: &TrustRoots,
) -> Result<PresentedCertificate, TestError> {
    let (config, presented) = node_tls_config_reading(roots)?;
    assert!(
        config.alpn_protocols.is_empty(),
        "Node's tls.connect asks for no ALPN"
    );
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    let server_name = ServerName::try_from(name.to_string())?;
    let tls = TlsConnector::from(Arc::new(config))
        .connect(server_name, stream)
        .await?;
    drop(tls);
    Ok(presented
        .take()
        .ok_or("the handshake kept what the server presented")?)
}

#[tokio::test]
async fn whatever_a_server_presents_is_read_with_nodes_code_for_it() -> TestResult {
    let root = authority("Reading Test Root")?;
    let unknown = authority("Reading Test Unknown Root")?;
    let trusted = TrustRoots::web_pki().with_extra([root.der().clone()]);

    // A certificate that signs itself.
    let mut own = CertificateParams::new(vec!["localhost".to_string()])?;
    own.distinguished_name.push(DnType::CommonName, "localhost");
    let own_key = KeyPair::generate()?;
    let own_certificate = own.self_signed(&own_key)?;
    let self_signed = serve(Served {
        chain: vec![own_certificate.der().clone()],
        key: PrivateKeyDer::from(PrivatePkcs8KeyDer::from(own_key.serialize_der())),
    })
    .await?;
    let presented = read(self_signed, "localhost", &trusted).await?;
    assert_eq!(presented.chain, vec![own_certificate.der().clone()]);
    assert_eq!(
        presented.authorization_error.as_deref(),
        Some("DEPTH_ZERO_SELF_SIGNED_CERT")
    );

    // One an authority nobody trusts signed, alone, and with that
    // authority's own certificate after it.
    let alone = serve(signed(&["localhost"], &unknown, (2020, 2090), &[])?).await?;
    let with_root = serve(signed(
        &["localhost"],
        &unknown,
        (2020, 2090),
        &[unknown.der().clone()],
    )?)
    .await?;
    let cases = [
        (alone, "UNABLE_TO_VERIFY_LEAF_SIGNATURE", 1),
        (with_root, "SELF_SIGNED_CERT_IN_CHAIN", 2),
    ];
    for (port, code, length) in cases {
        let presented = read(port, "localhost", &trusted).await?;
        assert_eq!(presented.authorization_error.as_deref(), Some(code));
        assert_eq!(presented.chain.len(), length, "{code}");
    }

    // One a trusted authority signed: taken for its name, refused for
    // another, and for its dates.
    let valid = serve(signed(&["localhost"], &root, (2020, 2090), &[])?).await?;
    assert_eq!(
        read(valid, "localhost", &trusted)
            .await?
            .authorization_error,
        None
    );
    assert_eq!(
        read(valid, "other.test", &trusted)
            .await?
            .authorization_error
            .as_deref(),
        Some("ERR_TLS_CERT_ALTNAME_INVALID")
    );
    let expired = serve(signed(&["localhost"], &root, (2020, 2021), &[])?).await?;
    let early = serve(signed(&["localhost"], &root, (2098, 2099), &[])?).await?;
    for (port, code) in [(expired, "CERT_HAS_EXPIRED"), (early, "CERT_NOT_YET_VALID")] {
        assert_eq!(
            read(port, "localhost", &trusted)
                .await?
                .authorization_error
                .as_deref(),
            Some(code)
        );
    }

    // Trusting nothing but the web PKI, the same certificate is untrusted.
    assert_eq!(
        read(valid, "localhost", &TrustRoots::web_pki())
            .await?
            .authorization_error
            .as_deref(),
        Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE")
    );
    Ok(())
}

#[test]
fn nothing_is_kept_before_a_handshake() -> TestResult {
    let (_config, presented) = node_tls_config_reading(&TrustRoots::web_pki())?;
    assert_eq!(presented.take(), None);
    Ok(())
}
