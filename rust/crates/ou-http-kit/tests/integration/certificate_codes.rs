//! Node's code for each certificate a pinned request refuses, finding the
//! refusal among an error's causes, and Node's words for a certificate that
//! names another host.

use std::sync::Arc;

use ou_http_kit::{
    certificate_name_mismatch, certificate_problem, node_tls_config, node_tls_config_trusting,
    CertificateCheck, CertificateProblem, NameMismatch,
};
use rustls::pki_types::ServerName;
use rustls::{CertificateError, OtherError};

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

#[test]
fn a_refusal_is_found_among_the_causes_of_an_error() -> Result<(), String> {
    let refused = rustls::Error::InvalidCertificate(CertificateError::Other(OtherError(Arc::new(
        CertificateProblem::Expired,
    ))));
    // As reqwest holds it: an I/O error wrapping the TLS error.
    let wrapped = std::io::Error::new(std::io::ErrorKind::InvalidData, refused);
    assert_eq!(
        certificate_problem(&wrapped),
        Some(CertificateProblem::Expired)
    );
    let other = std::io::Error::new(std::io::ErrorKind::InvalidData, rustls::Error::DecryptError);
    assert_eq!(certificate_problem(&other), None);
    assert!(node_tls_config(CertificateCheck::Required)?.alpn_protocols == [b"http/1.1".to_vec()]);
    Ok(())
}

/// What webpki says a certificate with these names presents.
const PRESENTED: &[&str] = &[
    "DnsName(\"other.test\")",
    "IpAddress(10.1.2.3)",
    "IpAddress(2001:db8::1)",
    "DnsName(\"*.example.org\")",
];

/// Node's words for the certificate `presented` names, asked for as `host`,
/// as an I/O error wrapping rustls's holds them.
fn mismatch(host: &str, presented: &[&str]) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let refused = rustls::Error::InvalidCertificate(CertificateError::NotValidForNameContext {
        expected: ServerName::try_from(host)?.to_owned(),
        presented: presented.iter().map(|name| (*name).to_string()).collect(),
    });
    let wrapped = std::io::Error::new(std::io::ErrorKind::InvalidData, refused);
    Ok(certificate_name_mismatch(&wrapped).map(|mismatch| mismatch.to_string()))
}

#[test]
fn a_certificate_for_another_host_is_refused_in_nodes_words(
) -> Result<(), Box<dyn std::error::Error>> {
    // What Node said of each (`tls.checkServerIdentity`).
    let cases: [(&str, &[&str], &str); 5] = [
        (
            "127.0.0.1",
            PRESENTED,
            "Hostname/IP does not match certificate's altnames: IP: 127.0.0.1 is not in the cert's list: 10.1.2.3, 2001:db8::1",
        ),
        (
            "localhost",
            PRESENTED,
            "Hostname/IP does not match certificate's altnames: Host: localhost. is not in the cert's altnames: DNS:other.test, IP Address:10.1.2.3, IP Address:2001:DB8:0:0:0:0:0:1, DNS:*.example.org",
        ),
        (
            "localhost.",
            PRESENTED,
            "Hostname/IP does not match certificate's altnames: Host: localhost. is not in the cert's altnames: DNS:other.test, IP Address:10.1.2.3, IP Address:2001:DB8:0:0:0:0:0:1, DNS:*.example.org",
        ),
        (
            "127.0.0.1",
            &[],
            "Hostname/IP does not match certificate's altnames: IP: 127.0.0.1 is not in the cert's list: ",
        ),
        (
            "127.0.0.1",
            &["IpAddress(::1)"],
            "Hostname/IP does not match certificate's altnames: IP: 127.0.0.1 is not in the cert's list: ::1",
        ),
    ];
    for (host, presented, words) in cases {
        assert_eq!(mismatch(host, presented)?.as_deref(), Some(words), "{host}");
    }
    // A certificate with no DNS name: Node words it by its Common Name, which
    // rustls does not read.
    assert_eq!(
        mismatch("localhost", &["IpAddress(::1)"])?.as_deref(),
        Some("Hostname/IP does not match certificate's altnames: Cert does not contain a DNS name")
    );
    // Names Node lists as OpenSSL does: a URI as OpenSSL words it, the rest as
    // webpki does.
    assert_eq!(
        mismatch("b.test", &["DnsName(\"a.test\")", "UniformResourceIdentifier(\"spiffe://x\")", "DirectoryName"])?.as_deref(),
        Some("Hostname/IP does not match certificate's altnames: Host: b.test. is not in the cert's altnames: DNS:a.test, URI:spiffe://x, DirectoryName")
    );
    assert_eq!(NameMismatch::CODE, "ERR_TLS_CERT_ALTNAME_INVALID");
    // Another refusal is no mismatch.
    let other = std::io::Error::new(std::io::ErrorKind::InvalidData, rustls::Error::DecryptError);
    assert_eq!(certificate_name_mismatch(&other), None);
    Ok(())
}

#[test]
fn a_ca_is_trusted_as_node_trusts_one() -> Result<(), Box<dyn std::error::Error>> {
    let ca = rcgen::generate_simple_self_signed(vec!["ca.test".to_string()])?;
    // One that holds a certificate, and one that holds none (which trusts
    // nothing, as Node's does).
    for pem in [ca.cert.pem(), "garbage".to_string()] {
        let config = node_tls_config_trusting(CertificateCheck::Required, &pem)?;
        assert_eq!(config.alpn_protocols, [b"http/1.1".to_vec()]);
    }
    Ok(())
}
