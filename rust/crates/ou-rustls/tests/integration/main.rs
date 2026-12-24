//! What a [`ou_rustls::Connector`] takes and refuses, against servers of every kind in this
//! process: the same as `ou-tls`, the twin on OpenSSL, which is asked beside it. The few places
//! where the two differ say so.

mod certificates;
mod connections;
mod names;
mod roots;

use ou_rustls::{Check, Connector, Options, Roots, TlsError};
use ou_tls::testing::{Certificate, Server, Speaks, TestError};
use std::io;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;

type TestResult = Result<(), TestError>;

/// What comes of a connection that stands.
const TAKEN: &str = "taken";

/// How long a connection may take.
const LONGEST: Duration = Duration::from_secs(20);

/// A client that trusts the certificates of `authorities` alone.
fn trusting(authorities: &[&Certificate], check: Check) -> Result<Connector, TestError> {
    let options = Options {
        check,
        ..Options::default()
    };
    Ok(Connector::new(&Roots::of_pem(&pem(authorities)?), options)?)
}

/// The certificates of `authorities` in one PEM text.
fn pem(authorities: &[&Certificate]) -> Result<Vec<u8>, TestError> {
    let mut pem = String::new();
    for authority in authorities {
        pem.push_str(&authority.pem()?);
    }
    Ok(pem.into_bytes())
}

/// A server that speaks as `speaks` says, shows `certificate` and answers `ok`.
async fn serving(speaks: Speaks, certificate: &Certificate) -> Result<Server, TestError> {
    Server::answering(speaks.server(certificate, None)?, "ok").await
}

/// What comes of a connection of `client` to `server`, made for `host`: that it stands, or why
/// not.
async fn reach(server: &Server, client: &Connector, host: &str) -> Result<String, TestError> {
    let stream = TcpStream::connect(server.address).await?;
    let connected = timeout(LONGEST, client.connect(host, stream)).await?;
    Ok(match connected {
        Ok(_) => TAKEN.to_string(),
        Err(error) => told(&error),
    })
}

/// What `ou-tls` makes of a server whose certificate a client that trusts `authorities` sees.
async fn by_openssl(
    server: &Server,
    authorities: &[&Certificate],
    host: &str,
) -> Result<String, TestError> {
    let roots = ou_tls::Roots::of_pem(&pem(authorities)?);
    let client = ou_tls::Connector::new(&roots, ou_tls::Options::default())?;
    let stream = TcpStream::connect(server.address).await?;
    let connected = timeout(LONGEST, client.connect(host, stream)).await?;
    Ok(match connected {
        Ok(_) => TAKEN.to_string(),
        Err(error) => match ou_tls::TlsError::of(&error) {
            Some(reason) => format!("{}: {reason}", reason.code().unwrap_or_default()),
            None => format!("{:?}: {error}", error.kind()),
        },
    })
}

/// `error` as Node told it: the code, if it had one, and the words.
fn told(error: &io::Error) -> String {
    match TlsError::of(error) {
        Some(reason) => match reason.code() {
            Some(code) => format!("{code}: {reason}"),
            None => reason.to_string(),
        },
        None => format!("{:?}: {error}", error.kind()),
    }
}
