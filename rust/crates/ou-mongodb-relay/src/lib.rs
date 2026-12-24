//! What stands between the MongoDB driver and a MongoDB server that a project named.
//!
//! The driver reads a server's answer by calling itself for every document in a document, as deep
//! as they go. An answer nested deeply enough overflows the stack of the thread that reads it,
//! which ends the whole process. The driver has no limit of its own and shows nobody an answer
//! before it reads it, the very first one included. So its connections go through a
//! [`MongoRelay`]: each comes to a port of this machine and is taken on to the server from there,
//! and each answer is looked through with a loop (`answer`) before the driver gets it.
//!
//! TLS begins here too, and the server's certificate is checked against the host the connection
//! string names. The driver could not: it is given the address the guard approved.

mod answer;
#[cfg(feature = "testing")]
pub mod testing;

use answer::{Refusal, HEADER_BYTES, MAX_MESSAGE_BYTES};
use axum::serve::Listener;
use mongodb::error::ErrorKind;
use mongodb::options::{ClientOptions, ServerAddress, Tls, TlsOptions};
use ou_http_kit::{
    certificate_name_mismatch, certificate_problem, node_tls_config_with_options, CertificateCheck,
    TrustRoots,
};
use parking_lot::Mutex;
use rustls::pki_types::ServerName;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::TlsConnector;

/// The port of a server whose address names none.
const DEFAULT_PORT: u16 = 27017;
/// How long a connection to the server may take where the options do not say.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Carries one client's connections to its server, for as long as it is kept.
#[derive(Debug)]
pub struct MongoRelay {
    port: u16,
    server: String,
    trouble: Trouble,
    relaying: JoinHandle<()>,
}

/// What keeps the server's answers from the driver, if something does: nothing once one got there.
type Trouble = Arc<Mutex<Option<String>>>;

impl MongoRelay {
    /// Starts a relay to the one server `options` name, by the address approved for it, and sends
    /// them there: the client made of them connects through it. `host` is the server's name, which
    /// its certificate has to be for.
    pub async fn start(options: &mut ClientOptions, host: &str) -> Result<Self, String> {
        let server = Server::of(options, host)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
        let bound = listener.and_then(|listener| Ok((listener.local_addr()?.port(), listener)));
        let (port, listener) = bound.map_err(|error| {
            format!(
                "A connection to {} could not be prepared: {error}",
                server.name
            )
        })?;
        options.hosts = vec![ServerAddress::Tcp {
            host: Ipv4Addr::LOCALHOST.to_string(),
            port: Some(port),
        }];
        options.tls = Some(Tls::Disabled);
        let trouble = Trouble::new(Mutex::new(Some(format!("{} did not answer.", server.name))));
        Ok(Self {
            port,
            server: server.name.clone(),
            trouble: Arc::clone(&trouble),
            relaying: tokio::spawn(relay(listener, Arc::new(server), trouble)),
        })
    }

    /// What a person reads for `error`, one of the client's: where the driver only knows that its
    /// connection failed, why it did.
    pub fn explain(&self, error: &mongodb::error::Error) -> String {
        let said_by_the_server = matches!(
            *error.kind,
            ErrorKind::Command(_) | ErrorKind::Authentication { .. }
        );
        let trouble = self.trouble.lock().clone();
        match trouble.filter(|_| !said_by_the_server) {
            Some(trouble) => trouble,
            None => error.to_string().replace(
                &format!("{}:{}", Ipv4Addr::LOCALHOST, self.port),
                &self.server,
            ),
        }
    }
}

impl Drop for MongoRelay {
    fn drop(&mut self) {
        self.relaying.abort();
    }
}

/// Takes each connection of the driver's on to `server`, until it is stopped. One that cannot be
/// accepted is said in the log, and the next is tried a moment later.
async fn relay(mut listener: TcpListener, server: Arc<Server>, trouble: Trouble) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            (driver, _) = Listener::accept(&mut listener) => {
                let (server, trouble) = (Arc::clone(&server), Arc::clone(&trouble));
                connections.spawn(async move {
                    if let Err(why) = server.carry(driver, &trouble).await {
                        *trouble.lock() = Some(format!("{} {why}", server.name));
                    }
                });
            }
            Some(_) = connections.join_next() => {}
        }
    }
}

/// A server, as it is reached.
struct Server {
    /// What a person calls it.
    name: String,
    address: SocketAddr,
    /// TLS, when it is asked for, and the name the certificate has to be for.
    tls: Option<(TlsConnector, ServerName<'static>)>,
    connect_timeout: Duration,
}

impl Server {
    fn of(options: &ClientOptions, host: &str) -> Result<Self, String> {
        let [ServerAddress::Tcp { host: ip, port }] = options.hosts.as_slice() else {
            return Err("A MongoDB server is reached at one address.".to_string());
        };
        let ip: IpAddr = ip
            .parse()
            .map_err(|_| format!("{ip} is not the address of a MongoDB server."))?;
        let port = port.unwrap_or(DEFAULT_PORT);
        let tls = match &options.tls {
            Some(Tls::Enabled(tls)) => Some((
                connector(tls)?,
                ServerName::try_from(host.to_string())
                    .map_err(|_| format!("{host} is not a name a certificate can be for."))?,
            )),
            _ => None,
        };
        Ok(Self {
            name: format!("The MongoDB server at {host}:{port}"),
            address: SocketAddr::new(ip, port),
            tls,
            connect_timeout: options.connect_timeout.unwrap_or(CONNECT_TIMEOUT),
        })
    }

    /// Connects to the server and carries what `driver` says to it, and its answers back, until
    /// one of them ends the connection: why the server's side of it failed, if it did.
    async fn carry(&self, driver: TcpStream, trouble: &Trouble) -> Result<(), String> {
        let connected = tokio::time::timeout(self.connect_timeout, self.connect()).await;
        let (from_server, mut to_server) = connected
            .map_err(|_| "did not answer.".to_string())?
            .map_err(|error| format!("could not be reached: {}", reason(&error)))?;
        // An answer goes on at once, as the driver's own connections send what they have.
        let _ = driver.set_nodelay(true);
        let (mut from_driver, to_driver) = driver.into_split();
        tokio::select! {
            _ = tokio::io::copy(&mut from_driver, &mut to_server) => Ok(()),
            answered = answer_driver(from_server, to_driver, trouble) => answered,
        }
    }

    async fn connect(&self) -> io::Result<(FromServer, ToServer)> {
        let connection = TcpStream::connect(self.address).await?;
        connection.set_nodelay(true)?;
        Ok(match &self.tls {
            Some((tls, name)) => {
                let connection = tls.connect(name.clone(), connection).await?;
                let (from, to) = tokio::io::split(connection);
                (Box::new(from), Box::new(to))
            }
            None => {
                let (from, to) = connection.into_split();
                (Box::new(from), Box::new(to))
            }
        })
    }
}

type FromServer = Box<dyn AsyncRead + Send + Unpin>;
type ToServer = Box<dyn AsyncWrite + Send + Unpin>;

/// Hands each of the server's messages to the driver, once it is there as a whole and checked.
async fn answer_driver(
    mut server: FromServer,
    mut driver: impl AsyncWrite + Unpin,
    trouble: &Trouble,
) -> Result<(), String> {
    loop {
        let message = match read_message(&mut server).await {
            Ok(Some(message)) => message,
            Ok(None) => return Ok(()),
            Err(Broken::Connection(error)) => return Err(format!("hung up: {error}")),
            Err(Broken::Answer(refusal)) => return Err(format!("{refusal}.")),
        };
        *trouble.lock() = None;
        if driver.write_all(&message).await.is_err() {
            return Ok(());
        }
    }
}

/// Why no more is read from a server.
enum Broken {
    Connection(io::Error),
    Answer(Refusal),
}

/// The server's next message, checked; `None` when it sends no more.
async fn read_message(server: &mut FromServer) -> Result<Option<Vec<u8>>, Broken> {
    let mut message = Vec::new();
    if !read_up_to(server, &mut message, 4).await? {
        return Ok(None);
    }
    let length = message
        .first_chunk::<4>()
        .and_then(|length| usize::try_from(i32::from_le_bytes(*length)).ok())
        .filter(|length| (HEADER_BYTES..=MAX_MESSAGE_BYTES).contains(length))
        .ok_or(Broken::Answer(Refusal::Unreadable))?;
    if !read_up_to(server, &mut message, length).await? {
        return Ok(None);
    }
    answer::check(&message).map_err(Broken::Answer)?;
    Ok(Some(message))
}

/// Reads on until `message` has `length` bytes: whether as many came.
async fn read_up_to(
    server: &mut FromServer,
    message: &mut Vec<u8>,
    length: usize,
) -> Result<bool, Broken> {
    let missing = length.saturating_sub(message.len()) as u64;
    let read = server.take(missing).read_to_end(message).await;
    read.map(|read| read as u64 == missing)
        .map_err(Broken::Connection)
}

/// Why a connection failed: a refused certificate in the words other clients use for it.
fn reason(error: &io::Error) -> String {
    if let Some(problem) = certificate_problem(error) {
        return problem.to_string();
    }
    certificate_name_mismatch(error).map_or_else(|| error.to_string(), |names| names.to_string())
}

/// TLS as the connection string asks for it.
fn connector(options: &TlsOptions) -> Result<TlsConnector, String> {
    let read = |path: &Path| {
        std::fs::read_to_string(path)
            .map_err(|error| format!("The file {} could not be read: {error}", path.display()))
    };
    let identity = options
        .cert_key_file_path
        .as_deref()
        .map(read)
        .transpose()?;
    let authorities = options.ca_file_path.as_deref().map(read).transpose()?;
    let check = match options.allow_invalid_certificates {
        Some(true) => CertificateCheck::Skipped,
        _ => CertificateCheck::Required,
    };
    let mut config = node_tls_config_with_options(
        check,
        &TrustRoots::of_process(),
        &ou_http_kit::TlsOptions {
            ca_pems: authorities.map(|pem| vec![pem]),
            cert_pems: identity.iter().cloned().collect(),
            key_pems: identity.into_iter().collect(),
            ..ou_http_kit::TlsOptions::default()
        },
    )?;
    // What an HTTPS client asks for.
    config.alpn_protocols.clear();
    Ok(TlsConnector::from(Arc::new(config)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_testkit::FailingListener;

    /// The system can fail to hand a connection over, as while the program has too many files open.
    #[tokio::test]
    async fn a_connection_that_cannot_be_accepted_is_not_the_last(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let database = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let mut options = ClientOptions::default();
        options.hosts = vec![ServerAddress::Tcp {
            host: Ipv4Addr::LOCALHOST.to_string(),
            port: Some(database.local_addr()?.port()),
        }];
        let server = Arc::new(Server::of(&options, "db.example.com")?);
        let (failing, listener) = FailingListener::new()?;
        let relaying = tokio::spawn(relay(listener, server, Trouble::default()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!relaying.is_finished());

        failing.recovers()?;
        let _driver = TcpStream::connect(failing.address()).await?;
        tokio::time::timeout(Duration::from_secs(10), database.accept()).await??;
        relaying.abort();
        Ok(())
    }
}
