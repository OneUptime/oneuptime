//! Node's code for each certificate a pinned request refuses, finding the
//! refusal among an error's causes, and Node's words for a certificate that
//! names another host.

use std::net::Ipv4Addr;
use std::sync::Arc;

use ou_http_kit::testing::{TestCa, TestError};
use ou_http_kit::{
    certificate_name_mismatch, certificate_problem, node_tls_config, node_tls_config_trusting,
    tls_failure_code, CertificateCheck, CertificateProblem, ClientTls, NameMismatch, TlsStream,
};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

#[test]
fn each_refusal_has_nodes_code() {
    let codes = [
        (
            CertificateProblem::SelfSigned,
            "DEPTH_ZERO_SELF_SIGNED_CERT",
        ),
        (
            CertificateProblem::FirstUnverified,
            "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
        ),
        (
            CertificateProblem::SelfSignedInChain,
            "SELF_SIGNED_CERT_IN_CHAIN",
        ),
        (
            CertificateProblem::IssuerUnknown,
            "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
        ),
        (CertificateProblem::Expired, "CERT_HAS_EXPIRED"),
        (CertificateProblem::NotYetValid, "CERT_NOT_YET_VALID"),
    ];
    for (problem, code) in codes {
        assert_eq!(problem.code(), code);
    }
}

/// Opens the server on `port` as `host` with `tls`.
async fn open(tls: &ClientTls, host: &str, port: u16) -> std::io::Result<TlsStream<TcpStream>> {
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    tls.connect(host, stream).await
}

#[tokio::test]
async fn a_refusal_is_found_among_the_causes_of_an_error() -> Result<(), TestError> {
    let ca = TestCa::new("Lab Root")?;
    let port = serve(ca.server_config(&["other.test", "10.1.2.3"])?).await?;
    let trusting = node_tls_config_trusting(CertificateCheck::Required, &ca.pem())?;
    let refused = |tls: ClientTls, host: &'static str| async move {
        // As reqwest holds it: an I/O error wrapping the TLS error.
        let error = open(&tls, host, port).await.err()?;
        Some(std::io::Error::other(error))
    };

    let unknown = refused(node_tls_config(CertificateCheck::Required)?, "other.test");
    let unknown = unknown.await.ok_or("it was taken")?;
    assert_eq!(
        certificate_problem(&unknown),
        Some(CertificateProblem::FirstUnverified)
    );
    assert_eq!(certificate_name_mismatch(&unknown), None);
    let said = tls_failure_code(&unknown);
    assert_eq!(said.as_deref(), Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE"));

    let named = refused(trusting, "localhost").await.ok_or("it was taken")?;
    assert_eq!(certificate_problem(&named), None);
    let mismatch = certificate_name_mismatch(&named).map(|mismatch| mismatch.to_string());
    assert_eq!(
        mismatch.as_deref(),
        Some("Hostname/IP does not match certificate's altnames: Host: localhost. is not in the cert's altnames: DNS:other.test, IP Address:10.1.2.3")
    );
    assert_eq!(
        tls_failure_code(&named).as_deref(),
        Some(NameMismatch::CODE)
    );
    assert_eq!(NameMismatch::CODE, "ERR_TLS_CERT_ALTNAME_INVALID");

    // Another error is none of TLS.
    let other = std::io::Error::other(std::io::Error::other("no route"));
    assert_eq!(certificate_problem(&other), None);
    assert_eq!(tls_failure_code(&other), None);
    Ok(())
}

/// The protocol an HTTPS client asks for, unless told another.
#[tokio::test]
async fn http_1_1_is_offered_unless_told_otherwise() -> Result<(), TestError> {
    let ca = TestCa::new("Lab Root")?;
    let mut config = ca.server_config(&["localhost"])?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let port = serve(config).await?;
    let tls = node_tls_config_trusting(CertificateCheck::Required, &ca.pem())?;
    for (tls, chosen) in [
        (tls.clone(), Some(b"http/1.1".as_slice())),
        (tls.offering(&[b"h2", b"http/1.1"])?, Some(b"h2".as_slice())),
        (tls.offering(&[])?, None),
    ] {
        assert_eq!(open(&tls, "localhost", port).await?.alpn(), chosen);
    }
    Ok(())
}

/// One that holds no certificate trusts nothing, as Node's does.
#[tokio::test]
async fn a_ca_is_trusted_as_node_trusts_one() -> Result<(), TestError> {
    let ca = TestCa::new("Lab Root")?;
    let port = serve(ca.server_config(&["localhost"])?).await?;
    for (pem, is_taken) in [(ca.pem(), true), ("garbage".to_string(), false)] {
        let tls = node_tls_config_trusting(CertificateCheck::Required, &pem)?;
        let opened = open(&tls, "localhost", port).await;
        assert_eq!(opened.is_ok(), is_taken, "{pem}");
    }
    Ok(())
}

/// A server on 127.0.0.1 that shakes hands with each client; its port.
async fn serve(config: rustls::ServerConfig) -> Result<u16, TestError> {
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    drop(tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let _ = acceptor.accept(socket).await;
        }
    }));
    Ok(port)
}
