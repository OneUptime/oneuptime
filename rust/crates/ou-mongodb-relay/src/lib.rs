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
use mongodb::error::{ErrorKind, WriteFailure};
use mongodb::options::{ClientOptions, ServerAddress, Tls, TlsOptions};
use ou_tls::{Check, Connector, Identity, Options, Roots};
use parking_lot::Mutex;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

/// The port of a server whose address names none.
const DEFAULT_PORT: u16 = 27017;
/// How long a connection to the server may take where the options do not say.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A connection string's option that has the server's certificate taken whatever name it is for.
const ANY_NAME: &str = "tlsAllowInvalidHostnames";
/// Options that Node's driver took and ours refuses, and that change nothing in what is read: how
/// an answer is packed on its way, how a write is answered, and a time limit beside our own.
const WITHOUT_EFFECT: [&str; 6] = [
    "compressors",
    "zlibCompressionLevel",
    "fsync",
    "j",
    "wtimeout",
    "timeoutMS",
];

/// The options of a connection string. The driver has `tlsAllowInvalidHostnames` among its
/// options and refuses a string that names it, so it is read here, as Node's driver read it.
pub async fn read_connection_string(text: &str) -> mongodb::error::Result<ClientOptions> {
    let (text, any_name) = without_any_name(text.trim());
    let mut options = ClientOptions::parse(text).await?;
    if let (Some(_), Some(Tls::Enabled(tls))) = (any_name, &mut options.tls) {
        tls.allow_invalid_hostnames = any_name;
    }
    Ok(options)
}

/// The connection string without [`ANY_NAME`] and what [`is_passed_over`], and what the first
/// said. The driver is left to refuse it where it says neither "true" nor "false", twice, and
/// beside `tlsInsecure`.
fn without_any_name(text: &str) -> (String, Option<bool>) {
    let Some((address, query)) = text.split_once('?') else {
        return (text.to_string(), None);
    };
    let with = |options: &[&str]| {
        if options.is_empty() {
            return address.to_string();
        }
        format!("{address}?{}", options.join("&"))
    };
    let options: Vec<&str> = query
        .split('&')
        .filter(|option| !is_passed_over(option))
        .collect();
    let mut any_name = None;
    let mut kept = Vec::new();
    for option in options.iter().copied() {
        let (name, value) = option.split_once('=').unwrap_or((option, ""));
        if name.eq_ignore_ascii_case("tlsInsecure") {
            return (with(&options), None);
        }
        let is_first = any_name.is_none() && name.eq_ignore_ascii_case(ANY_NAME);
        match value.parse::<bool>() {
            Ok(said) if is_first => any_name = Some(said),
            _ => kept.push(option),
        }
    }
    (with(&kept), any_name)
}

/// Whether the driver, which would refuse it, is not told of `option`: an empty one, as after a
/// last `&`, `authMechanism=DEFAULT`, which leaves the sign-in to the server as no option does,
/// and one [`WITHOUT_EFFECT`].
fn is_passed_over(option: &str) -> bool {
    let (name, value) = option.split_once('=').unwrap_or((option, ""));
    let is = |other: &str| name.eq_ignore_ascii_case(other);
    option.is_empty()
        || (is("authMechanism") && value == "DEFAULT")
        || WITHOUT_EFFECT.into_iter().any(is)
}

/// What a person reads for a MongoDB driver `error`: the server's own error text from the error
/// kind without the driver's debug wrapper (`Kind: ...`, `labels: {}`, `source: Some(...)`, or hex
/// `RawDocumentBuf` payloads).
pub fn describe_mongo_error(error: &mongodb::error::Error) -> String {
    describe_mongo_error_kind(error.kind.as_ref())
}

fn describe_mongo_error_kind(kind: &ErrorKind) -> String {
    match kind {
        ErrorKind::Command(command) if !command.message.is_empty() => command.message.clone(),
        ErrorKind::Authentication { message, .. } if !message.is_empty() => message.clone(),
        ErrorKind::Write(WriteFailure::WriteError(write)) if !write.message.is_empty() => {
            write.message.clone()
        }
        ErrorKind::Write(WriteFailure::WriteConcernError(wc)) if !wc.message.is_empty() => {
            wc.message.clone()
        }
        ErrorKind::BulkWrite(bulk) => {
            if let Some(first) = bulk
                .write_errors
                .iter()
                .min_by_key(|(idx, _)| *idx)
                .map(|(_, err)| err.message.as_str())
                .filter(|msg| !msg.is_empty())
            {
                return first.to_string();
            }
            if let Some(first) = bulk
                .write_concern_errors
                .iter()
                .map(|err| err.message.as_str())
                .find(|msg| !msg.is_empty())
            {
                return first.to_string();
            }
            kind.to_string()
        }
        other => other.to_string(),
    }
}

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
            None => describe_mongo_error(error).replace(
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
    tls: Option<(Connector, String)>,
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
            Some(Tls::Enabled(tls)) => Some((connector(tls)?, host.to_string())),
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
            .map_err(|error| format!("could not be reached: {error}"))?;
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
                let connection = tls.connect(name, connection).await?;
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

/// TLS as the connection string asks for it. The authorities it names are trusted alone, as Node's
/// driver did. Where it says nothing of the check, the installation does (#17957).
fn connector(options: &TlsOptions) -> Result<Connector, String> {
    let read = |path: &PathBuf| {
        std::fs::read(path)
            .map_err(|error| format!("The file {} could not be read: {error}", path.display()))
    };
    let authorities = options.ca_file_path.as_ref().map(read).transpose()?;
    let certificate_and_key = options.cert_key_file_path.as_ref().map(read).transpose()?;
    let password = options.tls_certificate_key_file_password.as_deref();
    let password = password.map(String::from_utf8_lossy);
    let identity = certificate_and_key
        .map(|pem| Identity::from_pem(&pem, &pem, password.as_deref()))
        .transpose()
        .map_err(|error| error.to_string())?;
    let check = match (
        options.allow_invalid_certificates,
        options.allow_invalid_hostnames,
    ) {
        (Some(true), _) => Check::Skipped,
        (None, _) if Check::of_process() == Check::Skipped => Check::Skipped,
        (_, Some(true)) => Check::ChainOnly,
        _ => Check::Required,
    };
    let roots = authorities.map_or_else(Roots::of_process, |pem| Roots::of_pem(&pem));
    let options = Options {
        check,
        identity,
        ..Options::default()
    };
    Connector::new(&roots, options).map_err(|error| error.to_string())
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
        let (failing, listener) = ou_testkit::or_skip!(FailingListener::new()?);
        let relaying = tokio::spawn(relay(listener, server, Trouble::default()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!relaying.is_finished());

        let _driver = TcpStream::connect(failing.recovers()?).await?;
        tokio::time::timeout(Duration::from_secs(10), database.accept()).await??;
        relaying.abort();
        Ok(())
    }

    #[tokio::test]
    async fn describe_mongo_error_omits_driver_wrapper_on_parse_error(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let parse_err = read_connection_string("mongodb://")
            .await
            .err()
            .ok_or("expected parse error")?;
        let parse_text = describe_mongo_error(&parse_err);
        assert!(
            !parse_text.contains("Kind:")
                && !parse_text.contains("labels:")
                && !parse_text.contains("server response:"),
            "parse error leaked driver internals: {parse_text}"
        );
        Ok(())
    }
}
