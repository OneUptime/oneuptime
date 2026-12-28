//! The way to a server, as the driver's options describe it.

use library::{Check, Connector, Identity, Options, Roots, TlsError};
use ou_http_kit::connect_to_one_of;
#[cfg(not(feature = "openssl"))]
use ou_rustls as library;
#[cfg(feature = "openssl")]
use ou_tls as library;
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::ConnectOptions;
use std::error::Error;
use std::io;
use std::net::{IpAddr, SocketAddr};
#[cfg(unix)]
use std::path::Path;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::lookup_host;
#[cfg(unix)]
use tokio::net::UnixStream;

/// What asks a server for TLS: how long the question is, and what it is known by.
const SSL_REQUEST: [u8; 8] = [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f];

/// A connection to a server.
pub(crate) type Server = Box<dyn Connection>;

pub(crate) trait Connection: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Connection for T {}

/// Connects to the server `options` name, at one of the addresses `approved` where the caller has
/// some, with TLS as they ask for it. When `isolate_env` is true, file-based TLS certificates and
/// keys (such as process `PGSSLROOTCERT`/`PGSSLCERT`/`PGSSLKEY`) and `hostaddr` (`PGHOSTADDR`) are
/// ignored. What fails does so with the driver's own errors.
pub(crate) async fn to_server(
    options: &PgConnectOptions,
    approved: Option<&[IpAddr]>,
    isolate_env: bool,
) -> Result<Server, sqlx::Error> {
    let way = Way::of(options, isolate_env);
    let (host, port) = (
        options.get_host().trim_matches(['[', ']']),
        options.get_port(),
    );
    // A server of this machine's own, by the folder its socket is in. There is no TLS over it.
    #[cfg(unix)]
    if approved.is_none() && host.starts_with('/') {
        let socket = Path::new(host).join(format!(".s.PGSQL.{port}"));
        return Ok(Box::new(UnixStream::connect(socket).await?));
    }
    let addresses: Vec<SocketAddr> = match (approved, way.address) {
        (Some(approved), _) => approved.iter().map(|&at| (at, port).into()).collect(),
        (None, Some(address)) => vec![(address, port).into()],
        (None, None) => lookup_host((host, port)).await?.collect(),
    };
    let mut server = connect_to_one_of(&addresses).await?;
    server.set_nodelay(true)?;
    let mode = options.get_ssl_mode();
    if matches!(mode, PgSslMode::Disable | PgSslMode::Allow) {
        return Ok(Box::new(server));
    }
    server.write_all(&SSL_REQUEST).await?;
    let mut answer = [0];
    if server.read(&mut answer).await? == 0 {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    match answer {
        [b'S'] => {}
        [b'N'] if matches!(mode, PgSslMode::Prefer) => return Ok(Box::new(server)),
        [b'N'] => return Err(tls_error("server does not support TLS")),
        [other] => {
            return Err(sqlx::Error::Protocol(format!(
                "unexpected response from SSLRequest: 0x{other:02x}"
            )))
        }
    }
    let connector = way.tls(mode).await?;
    let connection = connector.connect(host, server).await.map_err(tls_error)?;
    Ok(Box::new(connection))
}

fn tls_error(error: impl Into<Box<dyn Error + Send + Sync>>) -> sqlx::Error {
    sqlx::Error::Tls(error.into())
}

/// `error`, which ended a connection to a server, as one of TLS where it is. With TLS 1.3 a
/// server says what it has against the client's certificate only after the handshake.
pub(crate) fn broken(error: io::Error) -> sqlx::Error {
    match TlsError::of(&error) {
        Some(_) => tls_error(error),
        None => error.into(),
    }
}

/// What the options hold and tell again only as part of a URL.
struct Way {
    /// The address to connect to, in place of any the host has.
    address: Option<IpAddr>,
    /// Certificates of authorities that are trusted, each of these [`pem`].
    authorities: Option<String>,
    certificate: Option<String>,
    key: Option<String>,
}

impl Way {
    fn of(options: &PgConnectOptions, isolate_env: bool) -> Self {
        // Not every host and user can stand in a URL, and one that cannot ends in a panic.
        let url = options
            .clone()
            .host("localhost")
            .username("postgres")
            .password("")
            .to_url_lossy();
        let told = |name: &str| {
            let mut pairs = url.query_pairs();
            let told = pairs.find(|(key, _)| key == name);
            told.map(|(_, value)| value.into_owned())
                .filter(|value| !value.is_empty())
        };
        let tls_entry =
            |name: &str| told(name).filter(|value| !isolate_env || !value.starts_with("file: "));
        Self {
            address: (!isolate_env)
                .then(|| told("hostaddr").and_then(|address| address.parse().ok()))
                .flatten(),
            authorities: tls_entry("sslrootcert"),
            certificate: tls_entry("sslcert"),
            key: tls_entry("sslkey"),
        }
    }

    /// The TLS that `mode` asks for, its files read. The authorities that are given are trusted
    /// alone, as Node did; without them, this process's are.
    async fn tls(&self, mode: PgSslMode) -> Result<Connector, sqlx::Error> {
        let check = match mode {
            PgSslMode::VerifyFull => Check::Required,
            PgSslMode::VerifyCa => Check::ChainOnly,
            _ => Check::Skipped,
        };
        let roots = match self.authorities.as_deref() {
            Some(authorities) if check != Check::Skipped => Roots::of_pem(&pem(authorities).await?),
            _ => Roots::of_process(),
        };
        if roots.is_empty() {
            let reason = "the CA given holds no certificate that can be read".to_string();
            return Err(tls_error(TlsError::Setup(reason)));
        }
        let identity = match (&self.certificate, &self.key) {
            (Some(certificate), Some(key)) => {
                let (certificate, key) = (pem(certificate).await?, pem(key).await?);
                Some(Identity::from_pem(&certificate, &key, None).map_err(tls_error)?)
            }
            (None, None) => None,
            _ => {
                return Err(sqlx::Error::Configuration(
                    "user auth key and certs must be given together".into(),
                ))
            }
        };
        let options = Options {
            check,
            identity,
            ..Options::default()
        };
        Connector::new(&roots, options).map_err(tls_error)
    }
}

/// The text an option for certificates or keys holds, or that of the file it names.
async fn pem(told: &str) -> io::Result<Vec<u8>> {
    match told.strip_prefix("file: ") {
        Some(path) => tokio::fs::read(path).await,
        None => Ok(told.as_bytes().to_vec()),
    }
}
