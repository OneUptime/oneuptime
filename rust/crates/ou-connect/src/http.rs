//! The same for an HTTP client. Its library asks a resolver for the addresses of a name and
//! connects to them by itself: it gives each the same share of one time set for the client, and
//! tells why the first alone was not connected to. So it is given one address at a time:
//! [`one_by_one`] has it open each attempt, and the client's resolver answers through
//! [`addresses_for`].

use crate::{connect_in_turn, in_nodes_order, NotConnected};
use std::error::Error;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::time::Instant;

pub type BoxError = Box<dyn Error + Send + Sync>;

/// Whose addresses a resolver looks up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whose {
    /// The server's a request is for.
    Server,
    /// The outbound proxy's.
    Proxy,
}

/// What the resolver of a connection that is being opened answers.
#[derive(Clone)]
enum Asked {
    /// Nothing: the addresses it finds are left here.
    ForAll(Arc<OnceLock<(Whose, Vec<SocketAddr>)>>),
    /// This one, which it found before.
    ForOne(SocketAddr),
}

tokio::task_local! {
    static ASKED: Asked;
    static GIVEN_UP_AT: Instant;
}

/// Runs `request`, which its caller gives up after `limit`: when one address of its server fails
/// and another does not answer, the request fails a little before that and says so of each.
pub async fn given_up_after<F: Future>(limit: Duration, request: F) -> F::Output {
    match Instant::now().checked_add(limit) {
        Some(at) => GIVEN_UP_AT.scope(at, request).await,
        None => request.await,
    }
}

/// How long the caller of [`given_up_after`] still waits, if this runs inside of it.
pub fn time_left() -> Option<Duration> {
    let given_up_at = GIVEN_UP_AT.try_with(|at| *at).ok()?;
    Some(given_up_at.saturating_duration_since(Instant::now()))
}

/// What a resolver answers an HTTP library with, `look_up` finding the addresses of a name.
pub async fn addresses_for<E>(
    whose: Whose,
    look_up: impl Future<Output = Result<Vec<SocketAddr>, E>>,
) -> Result<Vec<SocketAddr>, E> {
    match ASKED.try_with(Clone::clone) {
        Ok(Asked::ForOne(address)) => Ok(vec![address]),
        Ok(Asked::ForAll(found)) => {
            // Set once: a connection looks one name up.
            let _ = found.set((whose, look_up.await?));
            Ok(Vec::new())
        }
        Err(_) => look_up.await,
    }
}

/// Opens a connection for an HTTP client: `connect` has the library open one to whatever the
/// client's resolver answers, on `port` where that says none.
///
/// # Errors
///
/// The library's own, unless the server has several addresses: then an [`io::Error`] with
/// [`NotConnected`] in it.
pub async fn one_by_one<T, C>(port: u16, mut connect: impl FnMut() -> C) -> Result<T, BoxError>
where
    C: Future<Output = Result<T, BoxError>>,
{
    let found = Arc::new(OnceLock::new());
    let connected = ASKED
        .scope(Asked::ForAll(Arc::clone(&found)), connect())
        .await;
    let Some((whose, found)) = found.get().filter(|(_, found)| !found.is_empty()) else {
        // The URL holds an address, or none was found.
        return connected;
    };
    let addresses = in_nodes_order(found.iter().map(|address| match address.port() {
        0 => SocketAddr::new(address.ip(), port),
        _ => *address,
    }));
    let mut connect_to = |address| ASKED.scope(Asked::ForOne(address), connect());
    if let [only] = addresses[..] {
        return connect_to(only).await;
    }
    let given_up_at = GIVEN_UP_AT.try_with(|at| *at).ok();
    let connected = connect_in_turn(&addresses, given_up_at, |address| {
        let attempt = connect_to(address);
        async move { attempt.await.map_err(as_the_system_said) }
    });
    connected.await.map_err(|unreached| {
        let whose = *whose;
        NotConnected { unreached, whose }.into_io().into()
    })
}

/// The error of the system in `error`, a library's of an address it did not connect to.
fn as_the_system_said(error: BoxError) -> io::Error {
    let mut cause: Option<&(dyn Error + 'static)> = Some(&*error);
    while let Some(inner) = cause {
        if let Some(io) = inner.downcast_ref::<io::Error>() {
            return match io.raw_os_error() {
                Some(code) => io::Error::from_raw_os_error(code),
                None => io::Error::new(io.kind(), io.to_string()),
            };
        }
        cause = inner.source();
    }
    io::Error::other(error)
}
