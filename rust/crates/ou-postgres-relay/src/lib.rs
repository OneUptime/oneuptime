//! What stands between the PostgreSQL driver and a PostgreSQL server that a project named.
//!
//! The driver asks the server about each type it does not know, and keeps every type the server
//! describes, the one it is made of inside it. Once the connection is let go of, so are they, each
//! from within the one before, and the driver has no limit of its own. A server that describes
//! enough types, each made of the last, overflows the stack of the thread that lets go of them,
//! which ends the whole process. So a connection goes through a port of this machine and is taken
//! on to the server from there, and what the server says of its types is looked through (`types`)
//! before the driver hears of it. How long a row and an answer are is looked at as well: the
//! driver reads each row as a whole, however long it is.
//!
//! TLS begins here too (`way`), as the driver's options ask for it, and the settings of a session
//! that are the server's to give are left to it (`greeting`), its time zone above all.

mod greeting;
#[cfg(feature = "testing")]
pub mod testing;
mod types;
mod way;

use sqlx::postgres::{PgConnectOptions, PgConnection, PgSslMode};
use sqlx::ConnectOptions;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::pin::pin;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio::time::timeout;
use types::Types;
use way::Server;

/// How much is read at a time, at least.
const READ_BYTES: usize = 16 * 1024;
/// How long a server may take to accept what it is told. The driver gave up on it long before.
const PATIENCE: Duration = Duration::from_secs(60);
/// How long a relay may take to end that has hung up on the driver.
const MOMENT: Duration = Duration::from_secs(1);
/// PostgreSQL's code for a client that no line of its `pg_hba.conf` lets in.
const NOT_LET_IN: &str = "28000";

/// Connection options initialized with explicit defaults so nothing is inherited from `PG*`
/// environment variables or `.pgpass` files. Empty inline TLS placeholders overwrite any
/// `PGSSLROOTCERT`, `PGSSLCERT`, or `PGSSLKEY` values populated by
/// [`PgConnectOptions::new_without_pgpass`] and are treated as unset by this relay.
pub fn clean_options() -> PgConnectOptions {
    PgConnectOptions::new_without_pgpass()
        .host("")
        .port(5432)
        .username("")
        .password("")
        .database("")
        .application_name("")
        .ssl_mode(PgSslMode::Prefer)
        .ssl_root_cert_from_pem(Vec::new())
        .ssl_client_cert_from_pem(Vec::new())
        .ssl_client_key_from_pem(Vec::new())
}

/// Connects to the server `options` name as the driver does itself, and answers as it does when
/// that fails.
pub async fn connect(options: &PgConnectOptions) -> Result<PgConnection, sqlx::Error> {
    reach(options, None, false).await
}

/// The same at the first of `approved` that answers: addresses of the host `options` name, which
/// the caller looked up and may connect to. Never reads process `PGSSL*` files or sends process
/// `PGOPTIONS` settings.
pub async fn connect_at(
    options: &PgConnectOptions,
    approved: &[IpAddr],
) -> Result<PgConnection, sqlx::Error> {
    reach(options, Some(approved), true).await
}

/// Connects without inheriting process `PGHOSTADDR`, `PGSSL*` file paths, or `PGOPTIONS`,
/// dialing `approved` when given or resolving the host in `options` otherwise.
pub async fn connect_without_env(
    options: &PgConnectOptions,
    approved: Option<&[IpAddr]>,
) -> Result<PgConnection, sqlx::Error> {
    reach(options, approved, true).await
}

async fn reach(
    options: &PgConnectOptions,
    approved: Option<&[IpAddr]>,
    isolate_env: bool,
) -> Result<PgConnection, sqlx::Error> {
    // The driver goes to such a socket whatever host it is given. A path as the host is another
    // matter (`way`). When the caller pinned approved IP addresses (`connect_at`), refuse any
    // Unix domain socket so a URL authority socket path cannot bypass egress pinning or the relay.
    if options.get_socket().is_some() {
        if approved.is_some() {
            return Err(sqlx::Error::Configuration(
                "Unix domain socket connections are not allowed when connecting to approved addresses"
                    .into(),
            ));
        }
        return options.connect().await;
    }
    let is_preferred = matches!(options.get_ssl_mode(), PgSslMode::Prefer);
    match through_a_port(options, approved, isolate_env).await {
        Err(error) if is_preferred && is_because_of_tls(&error) => {
            through_a_port(
                &options.clone().ssl_mode(PgSslMode::Disable),
                approved,
                isolate_env,
            )
            .await
        }
        connected => connected,
    }
}

/// Whether a connection might succeed without TLS: the server's cannot be used, or the server
/// lets nobody in over it. libpq tries again without it then where TLS is only preferred.
fn is_because_of_tls(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Tls(_) => true,
        sqlx::Error::Database(refusal) => refusal.code().as_deref() == Some(NOT_LET_IN),
        _ => false,
    }
}

async fn through_a_port(
    options: &PgConnectOptions,
    approved: Option<&[IpAddr]>,
    isolate_env: bool,
) -> Result<PgConnection, sqlx::Error> {
    let server = way::to_server(options, approved, isolate_env).await?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let through = options
        .clone()
        .host("127.0.0.1")
        .hostaddr(Ipv4Addr::LOCALHOST)
        .port(listener.local_addr()?.port())
        .ssl_mode(PgSslMode::Disable)
        // How many digits of a number the driver would ask for. What stands between it and a
        // server, like PgBouncer, may not know the setting and refuse the connection.
        .extra_float_digits(None);
    let inherited_options = isolate_env
        .then(|| std::env::var("PGOPTIONS").ok())
        .flatten()
        .filter(|value| !value.is_empty());
    // Given up on before the driver is signed in, the relay ends with this.
    let mut relaying = JoinSet::new();
    relaying.spawn(relay(listener, server, inherited_options));
    match through.connect().await {
        Ok(connection) => {
            relaying.detach_all();
            Ok(connection)
        }
        // Where the server's side broke off, the driver knows only that the relay did.
        Err(sqlx::Error::Io(error)) => match timeout(MOMENT, relaying.join_next()).await {
            Ok(Some(Ok(Err(broken)))) => Err(way::broken(broken)),
            _ => Err(error.into()),
        },
        Err(error) => Err(error),
    }
}

/// Carries what the driver says to `server`, and the answers back, until one of them is gone: why
/// the server is, if its connection broke off.
async fn relay(
    listener: TcpListener,
    server: Server,
    inherited_options: Option<String>,
) -> io::Result<()> {
    let (driver, _) = listener.accept().await?;
    drop(listener);
    // An answer goes on at once, as it comes on a connection of the driver's own.
    let _ = driver.set_nodelay(true);
    let (from_driver, to_driver) = driver.into_split();
    let (from_server, to_server) = tokio::io::split(server);
    let mut answering = pin!(answer(from_server, to_driver));
    let asked = tokio::select! {
        answered = &mut answering => return answered,
        asked = ask(from_driver, to_server, inherited_options.as_deref()) => asked,
    };
    match asked {
        // The driver hung up.
        Ok(()) => Ok(()),
        // The server did. What it said last may still be on its way.
        Err(_) => timeout(PATIENCE, answering).await?,
    }
}

/// Tells the server what the driver says, until the driver hangs up.
async fn ask(
    mut driver: impl AsyncRead + Unpin,
    mut server: impl AsyncWrite + Unpin,
    inherited_options: Option<&str>,
) -> io::Result<()> {
    // A driver that cannot be read, now or later, has hung up as well.
    let mut said = greeting::from(&mut driver, inherited_options)
        .await
        .unwrap_or_default();
    while !said.is_empty() {
        let told = async {
            server.write_all(&said).await?;
            server.flush().await
        };
        timeout(PATIENCE, told).await??;
        said.clear();
        said.reserve(READ_BYTES);
        let _ = driver.read_buf(&mut said).await;
    }
    timeout(PATIENCE, server.shutdown()).await?
}

/// Hands the driver what the server sends, message by message, each looked at first, until the
/// server hangs up.
async fn answer(
    mut server: impl AsyncRead + Unpin,
    mut driver: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let mut types = Types::default();
    let mut received = Vec::new();
    loop {
        received.reserve(READ_BYTES);
        if server.read_buf(&mut received).await? == 0 {
            return Ok(());
        }
        let (passed, refusal) = types.pass(&received);
        driver.write_all(&received[..passed]).await?;
        if let Some(refusal) = refusal {
            return driver.write_all(&refusal.message()).await;
        }
        received.drain(..passed);
    }
}
