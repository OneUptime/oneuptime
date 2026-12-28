//! What stands between the driver and the listeners of a database that a project named.
//!
//! A listener may answer a client with another address, and the driver connects to any it is
//! given. So the driver knows only ports of this machine, one for each address the connect string
//! names. A connection to one of them is taken on to that address from here, and where its
//! listener sends the client on, that is followed here: each host is asked for of the caller's
//! [`Hosts`], who looks it up and may refuse it.
//!
//! TLS is made here too. The driver would check the server's certificate for the address it was
//! given, and trust nobody but its own list of authorities.

use crate::connect_string::{Address, ConnectString, Security};
use crate::packet::{self, Connect, Packet};
use axum::serve::Listener;
use futures::future::join_all;
use ou_http_kit::{connect_to_one_of, Hosts};
use ou_tls::{Check, Connector, Identity, Options, Roots, TlsStream};
use parking_lot::Mutex;
use std::convert::Infallible;
use std::fmt::Display;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;
use tokio::io::{copy_bidirectional, AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

/// The most answers a listener and those it sends a client on to may give before one accepts or
/// refuses the client.
const MAX_ANSWERS: usize = 8;
/// The file of a wallet that can be read: the authorities it trusts, and maybe the client's own
/// certificate with its key.
const WALLET: &str = "ewallet.pem";

const NO_ADDRESS: &str = "The Oracle connect string names no address.";

/// A port of this machine for each address of a database.
pub(crate) struct Relay {
    ways: Vec<Way>,
    /// Those ports, and the addresses they stand for.
    places: Vec<(u16, Address)>,
    descriptor: String,
}

impl Relay {
    /// Looks up the hosts that `place` names. Where none of them may be connected to, the first
    /// one's reason is the error.
    pub(crate) async fn start(place: &ConnectString, hosts: &dyn Hosts) -> Result<Self, String> {
        let found = place
            .addresses()
            .map(|at| hosts.addresses(&at.host, at.port));
        let found = join_all(found).await;
        if found.iter().all(Result::is_err) {
            let why = found.into_iter().find_map(Result::err);
            return Err(why.unwrap_or_else(|| NO_ADDRESS.to_string()));
        }
        let mut ways = Vec::new();
        let mut places = Vec::new();
        for ((address, security), found) in place.ways().zip(found) {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
            let bound = listener.and_then(|listener| Ok((listener.local_addr()?.port(), listener)));
            let (port, listener) = bound.map_err(|error| {
                format!("A connection to {address} could not be prepared: {error}")
            })?;
            places.push((port, address.clone()));
            ways.push(Way {
                listener,
                to: Destination {
                    address: address.clone(),
                    found,
                    security: security.clone(),
                },
            });
        }
        Ok(Self {
            descriptor: place.descriptor(places.iter().map(|(port, _)| *port)),
            ways,
            places,
        })
    }

    /// Where the driver is to connect to.
    pub(crate) fn descriptor(&self) -> &str {
        &self.descriptor
    }

    /// Takes the driver's connections on until `signed_in` says how its signing in went. What is
    /// returned carries the one that stands, for as long as it is kept. Each address has `limit`
    /// to accept the driver.
    pub(crate) async fn carry(
        self,
        signed_in: impl Future<Output = Result<(), String>>,
        hosts: &dyn Hosts,
        limit: Duration,
    ) -> Result<JoinSet<()>, String> {
        let carried = Mutex::new(JoinSet::new());
        let trouble = Mutex::new(None);
        let (mut ways, places) = (self.ways, self.places);
        let serving = ways
            .iter_mut()
            .map(|way| way.serve(&places, hosts, limit, &carried, &trouble));
        let answer = tokio::select! {
            answer = signed_in => answer,
            never = join_all(serving) => match never.first() {
                Some(never) => match *never {},
                None => Err(NO_ADDRESS.to_string()),
            },
        };
        answer.map_err(|why| {
            let trouble = trouble.lock().take();
            trouble.unwrap_or_else(|| with_real_names(&why, &places))
        })?;
        Ok(carried.into_inner())
    }
}

/// What the driver says of a port of this machine, said of the address it stands for.
fn with_real_names(why: &str, places: &[(u16, Address)]) -> String {
    places.iter().fold(why.to_string(), |why, (port, address)| {
        let here = format!("host \"{}\" port {port}", Ipv4Addr::LOCALHOST);
        let real = format!("host \"{}\" port {}", address.host, address.port);
        why.replace(&here, &real)
    })
}

struct Way {
    listener: TcpListener,
    to: Destination,
}

impl Way {
    /// Takes the driver's connections on, one after the other. The last one that got nowhere is
    /// the `trouble`, unless the driver has heard from the listener why.
    async fn serve(
        &mut self,
        places: &[(u16, Address)],
        hosts: &dyn Hosts,
        limit: Duration,
        carried: &Mutex<JoinSet<()>>,
        trouble: &Mutex<Option<String>>,
    ) -> Infallible {
        loop {
            let (mut driver, _) = Listener::accept(&mut self.listener).await;
            let _ = driver.set_nodelay(true);
            let accepting = accept(&mut driver, &self.to, places, hosts);
            let accepted = tokio::time::timeout(limit, accepting).await;
            let accepted = accepted.unwrap_or_else(|_| {
                let name = &self.to.address;
                Err(format!(
                    "The Oracle listener at {name} did not answer in time."
                ))
            });
            *trouble.lock() = accepted.as_ref().err().cloned();
            if let Ok(Some(mut database)) = accepted {
                carried.lock().spawn(async move {
                    let _ = copy_bidirectional(&mut driver, &mut database.stream).await;
                });
            }
        }
    }
}

/// An address the connect string names.
struct Destination {
    address: Address,
    /// Where its host is, or why it may not be connected to.
    found: Result<Vec<IpAddr>, String>,
    /// What is asked of the certificate there.
    security: Security,
}

/// Says to the listener at `to` what `driver` says, follows where it sends the client on, and
/// tells `driver` whether it is accepted: the connection to the database where it is.
async fn accept(
    driver: &mut TcpStream,
    to: &Destination,
    places: &[(u16, Address)],
    hosts: &dyn Hosts,
) -> Result<Option<Database>, String> {
    let mut client = Connect::read(driver)
        .await
        .map_err(|error| format!("The Oracle driver could not be understood: {error}"))?;
    for (port, address) in places {
        client.wants = address.put_back(*port, &client.wants);
    }
    let mut at = to.address.clone();
    let mut database = Database::reach(&at, &to.found, to).await?;
    for _ in 0..MAX_ANSWERS {
        let answer = database.answer_to(&client).await;
        let answer = answer.map_err(|error| hung_up(&at, &error))?;
        match answer.kind {
            packet::ACCEPT | packet::REFUSE => {
                let told = match answer.bytes() {
                    Ok(bytes) => driver.write_all(&bytes).await,
                    Err(error) => Err(error),
                };
                // Without the driver nobody is left to be accepted.
                let is_accepted = told.is_ok() && answer.kind == packet::ACCEPT;
                return Ok(is_accepted.then_some(database));
            }
            packet::RESEND if answer.flags & packet::ANEW != 0 => {
                database = database.with_tls_anew(&at, to).await?;
            }
            packet::RESEND => {}
            packet::REDIRECT => {
                let sent_on = packet::sent_on_to(&answer, &mut database.stream).await;
                let (address, wants) = sent_on.map_err(|error| hung_up(&at, &error))?;
                let next = Address::read(&address)
                    .filter(|next| next.is_tls || !at.is_tls)
                    .ok_or_else(|| {
                        format!("The Oracle listener at {at} sent the connection on to an address that cannot be used.")
                    })?;
                let found = hosts.addresses(&next.host, next.port).await;
                let reached = Database::reach(&next, &found, to).await;
                database = reached.map_err(|why| {
                    format!("The Oracle listener at {at} sent the connection on. {why}")
                })?;
                client = client.sent_on(wants);
                at = next;
            }
            _ => return Err(format!("What answers at {at} is no Oracle listener.")),
        }
    }
    Err(format!(
        "The Oracle listener at {} neither accepted nor refused the connection.",
        to.address
    ))
}

fn hung_up(at: &Address, error: &io::Error) -> String {
    format!("The Oracle listener at {at} hung up: {error}")
}

/// A connection to a listener, or to the database it belongs to.
struct Database {
    stream: Box<dyn Connection>,
    /// The connection underneath TLS, which can begin anew on it.
    underneath: std::net::TcpStream,
    /// The name its certificate is for.
    name: String,
}

trait Connection: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Connection for T {}

impl Database {
    /// Connects to `at`, whose host was `found`, and where the listener of `named` may have sent
    /// the client. Then the certificate may be for either of the two: the databases of a cluster
    /// share one.
    async fn reach(
        at: &Address,
        found: &Result<Vec<IpAddr>, String>,
        named: &Destination,
    ) -> Result<Self, String> {
        let found = found.as_ref().map_err(String::clone)?;
        let addresses: Vec<SocketAddr> = found.iter().map(|ip| (*ip, at.port).into()).collect();
        let reached = Self::reach_as(&at.host, at, &addresses, named).await;
        if !at.is_tls || reached.is_ok() || at.host == named.address.host {
            return reached;
        }
        let name = &named.address.host;
        let shared = Self::reach_as(name, at, &addresses, named).await;
        shared.or(reached)
    }

    async fn reach_as(
        name: &str,
        at: &Address,
        addresses: &[SocketAddr],
        named: &Destination,
    ) -> Result<Self, String> {
        let connected = async {
            let connection = connect_to_one_of(addresses).await?.into_std()?;
            let underneath = connection.try_clone()?;
            io::Result::Ok((TcpStream::from_std(connection)?, underneath))
        };
        let (connection, underneath) = connected.await.map_err(|error| {
            format!("The Oracle listener at {at} could not be reached: {error}")
        })?;
        let stream: Box<dyn Connection> = if at.is_tls {
            Box::new(over_tls(connection, name, at, &named.security).await?)
        } else {
            Box::new(connection)
        };
        Ok(Self {
            stream,
            underneath,
            name: name.to_string(),
        })
    }

    async fn answer_to(&mut self, client: &Connect) -> io::Result<Packet> {
        self.stream.write_all(&client.bytes()?).await?;
        self.stream.flush().await?;
        Packet::read(&mut self.stream).await
    }

    /// The same connection, where TLS begins again: the listener has handed it to the database.
    async fn with_tls_anew(self, at: &Address, named: &Destination) -> Result<Self, String> {
        let Self {
            stream,
            underneath,
            name,
        } = self;
        drop(stream);
        let again = underneath.try_clone().and_then(TcpStream::from_std);
        let connection = again.map_err(|error| hung_up(at, &error))?;
        let stream = over_tls(connection, &name, at, &named.security).await?;
        Ok(Self {
            stream: Box::new(stream),
            underneath,
            name,
        })
    }
}

/// TLS over `connection`, which leads to `at`, with a certificate for `name` or for whom
/// `security` says.
async fn over_tls(
    connection: TcpStream,
    name: &str,
    at: &Address,
    security: &Security,
) -> Result<TlsStream<TcpStream>, String> {
    let failed = |why: &dyn Display| format!("TLS with the Oracle database at {at} failed: {why}");
    let subject = security.subject.as_deref();
    let subject = subject.filter(|_| !security.is_for_anybody);
    let check = match Check::of_process() {
        Check::Required if security.is_for_anybody || subject.is_some() => Check::ChainOnly,
        check => check,
    };
    let (roots, identity) = match &security.wallet {
        Some(folder) => wallet(folder).await?,
        None => (Roots::of_process(), None),
    };
    let options = Options {
        check,
        identity,
        ..Options::default()
    };
    let connector = Connector::new(&roots, options).map_err(|error| failed(&error))?;
    let connecting = connector.connect(name, connection).await;
    let stream = connecting.map_err(|error| failed(&error))?;
    match subject.filter(|_| check == Check::ChainOnly) {
        Some(asked) if !is_subject(asked, stream.session().subject()) => {
            Err(failed(&format!("its certificate is not for {asked}")))
        }
        _ => Ok(stream),
    }
}

/// Whether `asked`, as in `CN=db.example.com,O=Example`, is `subject`, whatever the order.
fn is_subject(asked: &str, subject: Vec<(String, String)>) -> bool {
    let sorted = |parts: Vec<(&str, &str)>| {
        let parts = parts.iter();
        let mut parts: Vec<_> = parts
            .map(|(name, value)| (name.trim().to_uppercase(), value.trim().to_string()))
            .collect();
        parts.sort_unstable();
        parts
    };
    let asked: Option<Vec<_>> = asked.split(',').map(|part| part.split_once('=')).collect();
    let subject = subject.iter().map(|(name, value)| (&**name, &**value));
    asked.is_some_and(|asked| sorted(asked) == sorted(subject.collect()))
}

/// The authorities the wallet in `folder` trusts, which are trusted alone, and the client's
/// certificate if it has one.
async fn wallet(folder: &Path) -> Result<(Roots, Option<Identity>), String> {
    let file = folder.join(WALLET);
    let unusable =
        |why: &dyn Display| format!("The Oracle wallet {} cannot be used: {why}", file.display());
    let pem = tokio::fs::read(&file)
        .await
        .map_err(|error| unusable(&error))?;
    let has_key = pem.windows(KEY.len()).any(|part| part == KEY);
    let identity = has_key.then(|| Identity::from_pem(&pem, &pem, None));
    let identity = identity.transpose().map_err(|error| unusable(&error))?;
    Ok((Roots::of_pem(&pem), identity))
}

/// How the line ends that a private key in a file begins with.
const KEY: &[u8] = b"PRIVATE KEY-----";

#[cfg(test)]
mod tests;
