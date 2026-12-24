//! The TLS of the server and the probe: OpenSSL, through `ou-tls`, as the driver's own there.

use super::{tls_error, Check, Server, Tls};
use ou_tls::{Connector, Identity, Options, Roots, TlsError};
use std::io;
use tokio::net::TcpStream;

/// Makes `server`, a connection to `host`, one of TLS. A CA that is given is trusted alone, as
/// Node did; without one, this process's roots are.
pub(super) async fn connect(
    tls: Tls,
    host: &str,
    server: TcpStream,
) -> Result<Server, sqlx::Error> {
    let roots = match &tls.authorities {
        None => Roots::of_process(),
        Some(authorities) => Roots::of_pem(authorities),
    };
    if roots.is_empty() {
        let reason = "the CA given holds no certificate that can be read".to_string();
        return Err(tls_error(TlsError::Setup(reason)));
    }
    let identity = tls
        .client
        .map(|(certificate, key)| Identity::from_pem(&certificate, &key, None))
        .transpose()
        .map_err(tls_error)?;
    let options = Options {
        check: match tls.check {
            Check::Name => ou_tls::Check::Required,
            Check::Signature => ou_tls::Check::ChainOnly,
            Check::Nothing => ou_tls::Check::Skipped,
        },
        identity,
        ..Options::default()
    };
    let connector = Connector::new(&roots, options).map_err(tls_error)?;
    let connection = connector.connect(host, server).await.map_err(tls_error)?;
    Ok(Box::new(connection))
}

/// Whether `error` is one of TLS, and not of the network.
pub(super) fn is_of_tls(error: &io::Error) -> bool {
    TlsError::of(error).is_some()
}
