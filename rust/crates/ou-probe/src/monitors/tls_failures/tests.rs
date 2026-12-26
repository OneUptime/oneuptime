//! The words of a TLS failure, and the codes Node's checks gave (#17153), as real servers cause
//! them.

use super::*;
use crate::test_support::BoxError;
use ou_tls::testing::{Certificate, Key, Server, Speaks, Valid, Wanted, HOST};
use ou_tls::{Connector, Options, Roots};
use std::io;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

type TestResult = Result<(), BoxError>;

const EXPIRED: &str = "SSL Certificate Expired.";
const SELF_SIGNED: &str = "Self Signed Certificate.";
const UNKNOWN_AUTHORITY: &str = "SSL Certificate Signed By Unknown Authority.";

/// How TLS ends with `server`, for a client that trusts `trusted`.
async fn ending(server: &Server, trusted: &Certificate) -> Result<io::Error, BoxError> {
    let roots = Roots::of_pem(trusted.pem()?.as_bytes());
    let connector = Connector::new(&roots, Options::default())?;
    let stream = TcpStream::connect(server.address).await?;
    let mut stream = match connector.connect(HOST, stream).await {
        Ok(stream) => stream,
        Err(error) => return Ok(error),
    };
    // A server of TLS 1.3 refuses a client after its handshake.
    let read = stream.read(&mut [0; 1]).await;
    Ok(read.err().ok_or("it did not fail")?)
}

#[tokio::test]
async fn a_certificate_s_fault_has_plain_words_and_node_s_code() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let between = other.sign(Wanted::authority("Other Intermediate"))?;
    let good = Wanted::default();
    let expired = Wanted {
        valid: Valid::Expired,
        ..good
    };
    let not_yet = Wanted {
        valid: Valid::NotYet,
        ..good
    };
    let elsewhere = Wanted {
        names: &["shop.example.com", "192.0.2.7"],
        ..good
    };
    let short = Wanted {
        key: Key::Rsa1024,
        ..good
    };
    let altnames = "Hostname/IP does not match certificate's altnames: Host: tls.example.com. is \
                    not in the cert's altnames: DNS:shop.example.com, IP Address:192.0.2.7";
    // The certificate; the code, what a person reads and what OpenSSL says.
    for (certificate, code, words, raw) in [
        (
            root.sign(expired)?,
            "CERT_HAS_EXPIRED",
            EXPIRED,
            "certificate has expired",
        ),
        // Renewing it is what helps, whoever signed it.
        (
            Certificate::self_signed(expired)?,
            "CERT_HAS_EXPIRED",
            EXPIRED,
            "certificate has expired",
        ),
        (
            root.sign(not_yet)?,
            "CERT_NOT_YET_VALID",
            "SSL Certificate Not Yet Valid.",
            "certificate is not yet valid or the system clock is incorrect",
        ),
        (
            other.sign(good)?,
            "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
            UNKNOWN_AUTHORITY,
            "unable to verify the first certificate",
        ),
        (
            between.sign(good)?.sent_with(&between),
            "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
            UNKNOWN_AUTHORITY,
            "unable to get local issuer certificate",
        ),
        (
            other.sign(good)?.sent_with(&other),
            "SELF_SIGNED_CERT_IN_CHAIN",
            SELF_SIGNED,
            "self-signed certificate in certificate chain",
        ),
        (
            Certificate::self_signed(good)?,
            "DEPTH_ZERO_SELF_SIGNED_CERT",
            SELF_SIGNED,
            "self-signed certificate",
        ),
        (
            root.sign(elsewhere)?,
            "ERR_TLS_CERT_ALTNAME_INVALID",
            altnames,
            altnames,
        ),
        (
            root.sign(short)?,
            "UNSPECIFIED",
            "The server's certificate is not one the probe takes (EE certificate key too weak).",
            "EE certificate key too weak",
        ),
    ] {
        let server = Server::answering(Speaks::Tls13.server(&certificate, None)?, "").await?;
        let ended = ending(&server, &root).await?;
        let fault = TlsError::of(&ended).and_then(CertificateFault::of);
        let expected = CertificateFault {
            code,
            words: words.to_string(),
            raw: raw.to_string(),
        };
        assert_eq!(fault, Some(expected), "{ended}");
    }
    Ok(())
}

#[tokio::test]
async fn a_handshake_that_failed_says_what_the_server_did() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(Wanted::default())?;
    let speaking = |speaks: Speaks, clients| -> Result<_, BoxError> {
        Ok(Server::answering(speaks.server(&certificate, clients)?, ""))
    };
    let saying = |answer: &'static [u8]| {
        Server::start(move |mut stream| async move {
            let _ = stream.read(&mut [0; 4096]).await;
            let _ = stream.write_all(answer).await;
            let _ = stream.shutdown().await;
        })
    };
    for (server, words) in [
        (
            saying(b"HTTP/1.1 400 Bad Request\r\n\r\n").await?,
            "The server did not answer in TLS. The port may be one for plain HTTP or another protocol.",
        ),
        (saying(b"").await?, CLOSED_IN_HANDSHAKE),
        (
            speaking(Speaks::Tls13, Some(&root))?.await?,
            "The server asks for a client certificate.",
        ),
        (
            speaking(Speaks::Tls11, None)?.await?,
            "The server offers no TLS version and cipher this probe accepts. It needs TLS 1.2 or 1.3.",
        ),
        (
            speaking(Speaks::Tls12("AES128-CCM8"), None)?.await?,
            "The server and this probe have no TLS cipher in common, or the server has no site under this name.",
        ),
        (
            speaking(Speaks::Tls12("AES128-GCM-SHA256"), Some(&root))?.await?,
            "The server refused the TLS handshake (alert 40, handshake failure).",
        ),
    ] {
        let ended = ending(&server, &root).await?;
        assert_eq!(broken_handshake_words(&ended), words, "{ended}");
        let of_a_certificate = TlsError::of(&ended).and_then(CertificateFault::of);
        assert_eq!(of_a_certificate, None);
    }
    let reset = io::Error::from_raw_os_error(104);
    assert_eq!(broken_handshake_words(&reset), "Connection Reset.");
    Ok(())
}
