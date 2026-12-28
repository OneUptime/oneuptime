//! What a [`Connector`] takes and refuses, against servers of every kind in this process. What
//! is expected is what Node 26 (OpenSSL 3.5) did with the same servers, measured in the image
//! OneUptime 18.8.0 ran in. The few places where more is taken, or something else is said, say so.

mod blocking;
mod certificates;
mod client_certificates;
mod first_message;
mod names;
mod roots;
mod servers;
mod streams;

use ou_tls::testing::{Certificate, Server, Speaks, TestError};
use ou_tls::{Check, Connector, Options, Roots, TlsError};
use std::io;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;

type TestResult = Result<(), TestError>;
/// Extensions of a certificate: the name (OID) of each and its content.
type Extensions = &'static [(&'static str, &'static [u8])];

/// The extension `subjectAltName`.
const ALTNAMES: &str = "2.5.29.17";
/// What the certificate of a Kerberos service has there: its principal alone (`otherName`).
const PRINCIPAL: Extensions = &[(
    ALTNAMES,
    b"\x30\x22\xa0\x20\x06\x0a\x2b\x06\x01\x04\x01\x82\x37\x14\x02\x03\xa0\x12\x0c\x10\
      http@EXAMPLE.COM",
)];

/// What a server says over TLS 1.3 that wants a certificate of the client's, and gets none.
const NO_CERTIFICATE_SHOWN: &str = "ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED: the server ended \
                                    the TLS connection (alert 116, certificate required)";

/// A client that trusts `authority` alone.
fn trusting(authority: &Certificate) -> Result<Connector, TestError> {
    client(authority, Options::default())
}

/// A client that trusts `authority` alone and takes any certificate all the same.
fn taking_any(authority: &Certificate) -> Result<Connector, TestError> {
    let options = Options {
        check: Check::Skipped,
        ..Options::default()
    };
    client(authority, options)
}

fn client(authority: &Certificate, options: Options) -> Result<Connector, TestError> {
    let roots = Roots::of_pem(authority.pem()?.as_bytes());
    Ok(Connector::new(&roots, options)?)
}

/// A server that speaks as `speaks` says, shows `certificate` and answers `ok`.
async fn serving(speaks: Speaks, certificate: &Certificate) -> Result<Server, TestError> {
    Server::answering(speaks.server(certificate, None)?, "ok").await
}

/// What comes of a connection of `client` to `server`, made for `host`: the cipher in use, or why
/// there is none.
async fn reach(server: &Server, client: &Connector, host: &str) -> Result<String, TestError> {
    let stream = TcpStream::connect(server.address).await?;
    let connected = timeout(Duration::from_secs(20), client.connect(host, stream)).await?;
    Ok(match connected {
        Ok(stream) => stream.session().cipher().unwrap_or("no cipher").to_string(),
        Err(error) => told(&error),
    })
}

/// `error` as Node told it: the code, if it had one, and the words.
fn told(error: &io::Error) -> String {
    match TlsError::of(error) {
        Some(reason) => told_reason(reason),
        None => format!("{:?}: {error}", error.kind()),
    }
}

fn told_reason(reason: &TlsError) -> String {
    match reason.code() {
        Some(code) => format!("{code}: {reason}"),
        None => reason.to_string(),
    }
}
