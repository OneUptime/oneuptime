//! Connecting to a server that has several addresses, of which one may not answer: a machine that
//! is down stays in the DNS for minutes or hours, and in a network without IPv6 an IPv6 address
//! leads nowhere (#17559).
//!
//! The next address is tried half a second after the one before, as Node does, or at once when
//! one fails. None is given up for it: the first that answers is taken (RFC 8305), so a slow one
//! is reached although the others are dead.

mod http;
mod names;
mod server_name;
mod tunnel;

pub use self::http::{addresses_for, given_up_after, one_by_one, time_left, BoxError, Whose};
pub use names::{got_no_answer, look_up};
pub use server_name::{is_for, AltName, CertificateNames, Host, NameMismatch};
pub use tunnel::{Tunnel, TunnelRefused};

use futures::stream::{FuturesUnordered, StreamExt};
use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::time::Instant;

/// How long an address has to itself before the next one is tried as well
/// (`net.getDefaultAutoSelectFamilyAttemptTimeout()` of Node 26).
const HEAD_START: Duration = Duration::from_millis(500);

/// How long the last address has to answer once another one has refused: something is down there,
/// and a person waits for the reason. A lost packet is sent again after one second and after
/// three.
const PATIENCE: Duration = Duration::from_secs(5);

/// An address that was not connected to, and why: `TimedOut` when it did not answer in time.
#[derive(Debug)]
pub struct Unreached {
    pub address: SocketAddr,
    pub error: io::Error,
}

/// Why none of a server's several addresses was connected to.
#[derive(Debug)]
pub struct NotConnected {
    unreached: Vec<Unreached>,
    whose: Whose,
}

impl NotConnected {
    /// As the error of a connection, of the kind that tells the most.
    fn into_io(self) -> io::Error {
        let kind = most_telling(&self.unreached).map(|one| one.error.kind());
        io::Error::new(kind.unwrap_or(io::ErrorKind::NotFound), self)
    }

    /// The one inside `error`, if it is one.
    pub fn inside<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a Self> {
        error.downcast_ref::<io::Error>()?.get_ref()?.downcast_ref()
    }

    /// Whether the addresses are those of the outbound proxy.
    pub fn is_of_the_proxy(&self) -> bool {
        self.whose == Whose::Proxy
    }

    /// Why each address was not connected to, in the order they were tried.
    pub fn unreached(&self) -> &[Unreached] {
        &self.unreached
    }
}

impl fmt::Display for NotConnected {
    /// Each address with its reason. Where the outbound proxy is, is nothing to the person who
    /// sent a request: of that one the reason alone.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_of_the_proxy() {
            let reason = most_telling(&self.unreached).map(|one| in_words(&one.error));
            return f.write_str(&reason.unwrap_or_default());
        }
        for (index, Unreached { address, error }) in self.unreached.iter().enumerate() {
            let between = if index == 0 { "" } else { "; " };
            write!(f, "{between}{address}: {}", in_words(error))?;
        }
        Ok(())
    }
}

impl Error for NotConnected {}

/// `error` without the number the system has for it, which says nothing to a person.
fn in_words(error: &io::Error) -> String {
    let words = error.to_string();
    match words.split_once(" (os error ") {
        Some((words, _)) => words.to_string(),
        None => words,
    }
}

/// Which address says the most about its server: one that refused, as something answered there,
/// and least of all one that this machine has no way to. Of several, the last.
pub fn most_telling<U: Borrow<Unreached>>(unreached: impl IntoIterator<Item = U>) -> Option<U> {
    unreached
        .into_iter()
        .max_by_key(|one| match one.borrow().error.kind() {
            io::ErrorKind::ConnectionRefused => 2,
            io::ErrorKind::NetworkUnreachable | io::ErrorKind::AddrNotAvailable => 0,
            _ if one.borrow().error.raw_os_error() == Some(NO_SUCH_FAMILY) => 0,
            _ => 1,
        })
}

/// `EAFNOSUPPORT`, the system's error for an IPv6 address where IPv6 is switched off. It has no
/// kind of its own.
const NO_SUCH_FAMILY: i32 = if cfg!(windows) {
    10047
} else if cfg!(target_os = "linux") {
    97
} else {
    47
};

/// `addresses` in the order Node tries them: each once, the two families in turn, beginning with
/// that of the first.
pub fn in_nodes_order(addresses: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut families: [Vec<SocketAddr>; 2] = Default::default();
    let mut first_is_v6 = None;
    for address in addresses {
        let first_is_v6 = *first_is_v6.get_or_insert(address.is_ipv6());
        let family = &mut families[usize::from(address.is_ipv6() != first_is_v6)];
        if !family.contains(&address) {
            family.push(address);
        }
    }
    let [first, other] = families;
    (0..first.len().max(other.len()))
        .flat_map(|turn| first.get(turn).into_iter().chain(other.get(turn)))
        .copied()
        .collect()
}

/// Connects to the first of `addresses` that answers, `connect_to` making each attempt, or says
/// of each why it was not connected to, in the order they were tried, which is Node's.
///
/// It ends when all have failed. Those that say nothing are waited for as long as the caller
/// waits, but only for [`PATIENCE`] once another one has refused. The caller gives up at
/// `given_up_at`, if it knows when: the addresses share the time until then, and if one has
/// failed, that is told a little before.
pub async fn connect_in_turn<T, A>(
    addresses: &[SocketAddr],
    given_up_at: Option<Instant>,
    mut connect_to: impl FnMut(SocketAddr) -> A,
) -> Result<T, Vec<Unreached>>
where
    A: Future<Output = io::Result<T>>,
{
    let addresses = in_nodes_order(addresses.iter().copied());
    let began = Instant::now();
    let left = given_up_at.map(|at| ending_before(at.saturating_duration_since(began)));
    let several = u32::try_from(addresses.len()).unwrap_or(u32::MAX).max(1);
    let head_start = left.map_or(HEAD_START, |left| HEAD_START.min(left / several));

    let mut attempts = FuturesUnordered::new();
    let mut started: Vec<Instant> = Vec::new();
    let mut failed: BTreeMap<usize, io::Error> = BTreeMap::new();
    let mut next_at = began;
    while failed.len() < addresses.len() {
        let now = Instant::now();
        let next = addresses.get(started.len()).filter(|_| next_at <= now);
        if let Some(&address) = next {
            let (turn, attempt) = (started.len(), connect_to(address));
            attempts.push(async move { (turn, attempt.await) });
            started.push(now);
            next_at = now + head_start;
        }
        let are_some_left = started.len() < addresses.len();
        let ends = if are_some_left || failed.is_empty() {
            None
        } else {
            let is_refusal = |error: &io::Error| error.kind() == io::ErrorKind::ConnectionRefused;
            let is_refused = failed.values().any(is_refusal);
            let patience = started.last().filter(|_| is_refused);
            let patience = patience.map(|&last| last + PATIENCE);
            patience
                .into_iter()
                .chain(left.map(|left| began + left))
                .min()
        };
        tokio::select! {
            biased;
            Some((turn, outcome)) = attempts.next() => match outcome {
                Ok(connected) => return Ok(connected),
                Err(error) => {
                    failed.insert(turn, error);
                    next_at = Instant::now();
                }
            },
            () = tokio::time::sleep_until(next_at), if are_some_left => {}
            () = tokio::time::sleep_until(ends.unwrap_or(began)), if ends.is_some() => break,
        }
    }

    let unreached = addresses.into_iter().zip(started).enumerate();
    Err(unreached
        .map(|(turn, (address, since))| Unreached {
            address,
            error: failed
                .remove(&turn)
                .unwrap_or_else(|| no_answer(since.elapsed())),
        })
        .collect())
}

/// How long to wait of the time `left` until a caller gives up, for it to be told why in time.
pub fn ending_before(left: Duration) -> Duration {
    left - (left / 10).min(Duration::from_millis(200))
}

/// An address that has said nothing for `waited`.
fn no_answer(waited: Duration) -> io::Error {
    let words = format!("no answer within {:.1} seconds", waited.as_secs_f64());
    io::Error::new(io::ErrorKind::TimedOut, words)
}

#[cfg(test)]
mod tests;
