//! The words of a TLS failure, and the codes Node's checks gave (#17153).

use super::*;
use crate::test_support::{localhost_leaf, self_signed_localhost_leaf, BoxError, TestCa};
use rustls::pki_types::{ServerName, UnixTime};
use rustls::{InvalidMessage, PeerIncompatible};
use std::time::Duration;

type TestResult = Result<(), BoxError>;

const EXPIRED: &str = "SSL Certificate Expired.";
const SELF_SIGNED: &str = "Self Signed Certificate.";
const UNKNOWN_AUTHORITY: &str = "SSL Certificate Signed By Unknown Authority.";

#[test]
fn a_certificate_s_fault_has_plain_words_and_node_s_code() -> TestResult {
    let ca = TestCa::new()?;
    let root = ca.cert.clone();
    let signed = CertificateDer::from(localhost_leaf(&ca)?.0);
    let self_signed = CertificateDer::from(self_signed_localhost_leaf()?.0);
    let garbled = CertificateDer::from(vec![0x30, 0x7f]);
    let at = |seconds| UnixTime::since_unix_epoch(Duration::from_secs(seconds));
    let expired = CertificateError::ExpiredContext {
        time: at(2),
        not_after: at(1),
    };
    let early = CertificateError::NotValidYetContext {
        time: at(1),
        not_before: at(2),
    };
    let not_yet = (
        "CERT_NOT_YET_VALID",
        "SSL Certificate Not Yet Valid.",
        "certificate is not yet valid",
    );
    let unknown = CertificateError::UnknownIssuer;
    // The error, the server's certificate, those it sent with it; the code, what a person reads and
    // what OpenSSL says.
    for (error, leaf, others, code, words, raw) in [
        (
            &expired,
            &signed,
            &[][..],
            "CERT_HAS_EXPIRED",
            EXPIRED,
            "certificate has expired",
        ),
        // Renewing it is what helps, whoever signed it.
        (
            &CertificateError::Expired,
            &self_signed,
            &[],
            "CERT_HAS_EXPIRED",
            EXPIRED,
            "certificate has expired",
        ),
        (&early, &signed, &[], not_yet.0, not_yet.1, not_yet.2),
        (
            &CertificateError::NotValidYet,
            &signed,
            &[],
            not_yet.0,
            not_yet.1,
            not_yet.2,
        ),
        (
            &unknown,
            &signed,
            &[],
            "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
            UNKNOWN_AUTHORITY,
            "unable to verify the first certificate",
        ),
        (
            &unknown,
            &signed,
            std::slice::from_ref(&signed),
            "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
            UNKNOWN_AUTHORITY,
            "unable to get local issuer certificate",
        ),
        (
            &unknown,
            &signed,
            std::slice::from_ref(&root),
            "SELF_SIGNED_CERT_IN_CHAIN",
            SELF_SIGNED,
            "self-signed certificate in certificate chain",
        ),
        (
            &unknown,
            &self_signed,
            &[],
            "DEPTH_ZERO_SELF_SIGNED_CERT",
            SELF_SIGNED,
            "self-signed certificate",
        ),
        (
            &unknown,
            &garbled,
            &[],
            "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
            UNKNOWN_AUTHORITY,
            "unable to verify the first certificate",
        ),
        (
            &CertificateError::BadSignature,
            &signed,
            &[],
            "CERT_REJECTED",
            "The server's certificate is not one the probe can check (BadSignature).",
            "BadSignature",
        ),
    ] {
        let fault = CertificateFault::of(error, "localhost", Some(leaf), others);
        let expected = CertificateFault::new(code, words, raw);
        assert_eq!(fault, expected, "{error}");
    }
    Ok(())
}

#[test]
fn a_certificate_for_another_name_says_whose_it_is() -> TestResult {
    let ca = TestCa::new()?;
    let named = localhost_leaf(&ca)?.0;
    let nameless = ca.issue(
        "nameless",
        "/CN=shop.example.com",
        "basicConstraints=CA:FALSE\n",
    )?;
    for (name, leaf, reason) in [
        (
            "shop.example.com",
            Some(&named),
            ": Host: shop.example.com. is not in the cert's altnames: DNS:localhost, IP Address:127.0.0.1",
        ),
        (
            "192.0.2.7",
            Some(&named),
            ": IP: 192.0.2.7 is not in the cert's list: 127.0.0.1",
        ),
        (
            "shop.example.com",
            Some(&nameless.0),
            ": the certificate has no subject alternative name for a host",
        ),
        ("shop.example.com", None, "."),
    ] {
        let leaf = leaf.map(|der| CertificateDer::from(der.clone()));
        let words = format!("Hostname/IP does not match certificate's altnames{reason}");
        let in_context = CertificateError::NotValidForNameContext {
            expected: ServerName::try_from(name)?.to_owned(),
            presented: Vec::new(),
        };
        for error in [CertificateError::NotValidForName, in_context] {
            let fault = CertificateFault::of(&error, name, leaf.as_ref(), &[]);
            assert_eq!(fault.code, "ERR_TLS_CERT_ALTNAME_INVALID");
            assert_eq!(fault.words, words);
            assert_eq!(fault.raw, words);
        }
    }
    Ok(())
}

#[test]
fn a_handshake_that_failed_says_what_the_server_did() {
    let no_common_version =
        "The server offers no TLS version and cipher this probe accepts. It needs TLS 1.2 or 1.3.";
    for (error, words) in [
        (
            RustlsError::InvalidMessage(InvalidMessage::InvalidContentType),
            "The server did not answer in TLS. The port may be one for plain HTTP or another protocol.",
        ),
        (
            RustlsError::AlertReceived(AlertDescription::CertificateRequired),
            "The server asks for a client certificate.",
        ),
        (
            RustlsError::AlertReceived(AlertDescription::ProtocolVersion),
            no_common_version,
        ),
        (
            RustlsError::PeerIncompatible(PeerIncompatible::NoCipherSuitesInCommon),
            no_common_version,
        ),
        (
            RustlsError::AlertReceived(AlertDescription::HandshakeFailure),
            "The server refused the TLS handshake (HandshakeFailure).",
        ),
        (RustlsError::DecryptError, "cannot decrypt peer's message"),
    ] {
        assert_eq!(handshake_words(&error), words);
        let over_a_connection = std::io::Error::new(ErrorKind::InvalidData, error);
        assert_eq!(broken_handshake_words(&over_a_connection), words);
        // As the HTTP client passes it on.
        let passed_on = std::io::Error::other(over_a_connection);
        assert_eq!(broken_handshake_words(&passed_on), words);
    }
    for (error, words) in [
        (
            std::io::Error::new(ErrorKind::UnexpectedEof, "tls handshake eof"),
            CLOSED_IN_HANDSHAKE,
        ),
        (std::io::Error::from_raw_os_error(104), "Connection Reset."),
    ] {
        assert_eq!(broken_handshake_words(&error), words);
    }
}
