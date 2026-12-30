//! Connecting to a server that has several addresses, of which one may not answer (#17559): see
//! [`ou_connect`].
//!
//! What opens its connections itself uses [`connect_to_one_of`]. An HTTP client opens them inside
//! reqwest. The server's and the probe's try the addresses in the same way: their TLS is
//! `native-tls`, and with it reqwest connects through the workspace's own `hyper-tls`. The
//! agent's and the CLI's leave it to reqwest, which gives each address the same share of the
//! time a client has for connecting, and starts with both families at once.

use crate::proxy::{ProxyConfig, ProxyNames};
use async_trait::async_trait;
use ou_connect::{addresses_for, most_telling, BoxError, Unreached, Whose};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::ClientBuilder;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::Instant;
use tower::timeout::TimeoutLayer;

/// How long an HTTP client may take to connect, the TLS handshake and an outbound proxy's
/// tunnel included: about as long as the system tries to reach one address.
#[cfg(feature = "openssl")]
const HTTP_CONNECT_TIME: Duration = Duration::from_secs(120);

/// The same where reqwest shares it out among a server's addresses.
#[cfg(not(feature = "openssl"))]
const HTTP_CONNECT_TIME: Duration = Duration::from_secs(30);

/// How long a request that is sent to one address after the other waits for each but the last,
/// at most, the TLS handshake included.
pub(crate) const HTTP_ADDRESS_TIME: Duration = Duration::from_secs(2);

/// Who says where the hosts of a server are that somebody names. It is asked again for each host
/// that the server sends its client on to, and may refuse any.
#[async_trait]
pub trait Hosts: Send + Sync {
    /// The addresses `host` may be connected to at, or why it may not be.
    async fn addresses(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String>;
}

/// Connects to the first of a server's `addresses`, all with one port, that answers. When none
/// does, the error is the one that says the most. The caller bounds the whole. What is written to
/// the connection is sent at once: a small message does not wait until the server has confirmed
/// the one before it, which can take 40 ms.
pub async fn connect_to_one_of(addresses: &[SocketAddr]) -> io::Result<TcpStream> {
    let connected = connect_in_turn(addresses, None).await;
    let stream = connected.map_err(|unreached| {
        let no_address = || io::Error::new(io::ErrorKind::NotFound, "the name has no address");
        most_telling(unreached).map_or_else(no_address, |one| one.error)
    })?;
    // A connection that does not take the setting works without it.
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// The same, telling why of each address in the order they were tried, which is Node's. A caller
/// that says when it gives up is told a little before.
pub async fn connect_in_turn(
    addresses: &[SocketAddr],
    given_up_at: Option<Instant>,
) -> Result<TcpStream, Vec<Unreached>> {
    ou_connect::connect_in_turn(addresses, given_up_at, TcpStream::connect).await
}

/// `builder`, whose client goes on to a server's next address when one does not answer. A
/// resolver set on it later answers through [`resolved`], and a shorter time for connecting is
/// set with [`connecting_within`].
#[expect(
    clippy::disallowed_methods,
    reason = "each address is to have a part of it"
)]
pub(crate) fn going_through_addresses(builder: ClientBuilder) -> ClientBuilder {
    builder
        .connect_timeout(HTTP_CONNECT_TIME)
        .dns_resolver(Arc::new(SystemResolver))
}

/// `builder`, whose client may take `limit` to connect. `ClientBuilder::connect_timeout` would
/// shorten the time each of several addresses has as well.
pub fn connecting_within(builder: ClientBuilder, limit: Duration) -> ClientBuilder {
    builder.connector_layer(TimeoutLayer::new(limit))
}

/// What the resolver of an HTTP client answers: the addresses `look_up` finds.
pub(crate) fn resolved<E>(
    whose: Whose,
    look_up: impl Future<Output = Result<Vec<SocketAddr>, E>> + Send + 'static,
) -> Resolving
where
    E: Into<BoxError> + Send + 'static,
{
    Box::pin(async move {
        let found = addresses_for(whose, look_up).await.map_err(Into::into)?;
        Ok(Box::new(found.into_iter()) as Addrs)
    })
}

/// The system's resolver, as reqwest's own.
pub(crate) struct SystemResolver;

impl Resolve for SystemResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let proxies = ProxyNames::of(&ProxyConfig::of_process().all());
        let whose = match proxies.is_one(name.as_str()) {
            true => Whose::Proxy,
            false => Whose::Server,
        };
        resolved(whose, async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            Ok::<_, io::Error>(found.collect())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{SilentAddress, TestError};
    use std::net::Ipv4Addr;
    use std::time::Instant;
    use tokio::net::TcpListener;

    /// How long the first address has to itself.
    const HEAD_START: Duration = Duration::from_millis(500);

    #[tokio::test]
    async fn the_next_address_is_taken_when_one_does_not_answer() -> Result<(), TestError> {
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let alive = server.local_addr()?;
        let silent = SilentAddress::on(alive.port()).await?;
        let started = Instant::now();
        let stream = connect_to_one_of(&[silent.address(), alive]).await?;
        assert_eq!(stream.peer_addr()?, alive);
        assert!(started.elapsed() >= HEAD_START, "{:?}", started.elapsed());
        // What is written to it is sent at once.
        assert!(stream.nodelay()?);

        // A single one is waited for as long as the caller does.
        let waited =
            tokio::time::timeout(HEAD_START * 3, connect_to_one_of(&[silent.address()])).await;
        assert!(waited.is_err());

        // A refusal is not waited out.
        let port = alive.port();
        drop((server, stream));
        let started = Instant::now();
        let refused = connect_to_one_of(&[alive, SocketAddr::from(([127, 0, 0, 3], port))]).await;
        let refused = refused.err().ok_or("connected")?;
        assert_eq!(refused.kind(), io::ErrorKind::ConnectionRefused);
        assert!(started.elapsed() < HEAD_START, "{:?}", started.elapsed());
        Ok(())
    }

    /// A caller that gives up soon learns of each address why, before it does.
    #[tokio::test]
    async fn a_caller_is_told_of_each_address_in_time() -> Result<(), TestError> {
        let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let refusing = closed.local_addr()?;
        drop(closed);
        let silent = SilentAddress::on(refusing.port()).await?;
        let given_up_at = tokio::time::Instant::now() + Duration::from_secs(1);
        let addresses = [silent.address(), refusing];
        let connecting = connect_in_turn(&addresses, Some(given_up_at));
        let unreached = tokio::time::timeout_at(given_up_at, connecting).await?;
        let unreached = unreached.err().ok_or("connected")?;
        let said: Vec<_> = unreached
            .iter()
            .map(|one| (one.address, one.error.kind()))
            .collect();
        assert_eq!(
            said,
            [
                (silent.address(), io::ErrorKind::TimedOut),
                (refusing, io::ErrorKind::ConnectionRefused),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_name_without_an_address_is_an_error() {
        let error = connect_to_one_of(&[])
            .await
            .err()
            .map(|error| error.to_string());
        assert_eq!(error.as_deref(), Some("the name has no address"));
    }
}
