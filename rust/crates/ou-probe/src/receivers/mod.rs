//! Passive network telemetry receivers for `ou-probe`:
//! - `snmp_trap`: UDP SNMP v1/v2c/v3 Trap & Inform receiver, with `snmp_v3` and `recent_informs`
//! - `syslog`: UDP + TCP (RFC 6587) RFC 5424 & RFC 3164 Syslog receiver
//! - `netflow`: UDP NetFlow v5, NetFlow v9, IPFIX, and sFlow v5 collector + aggregator
//! - `flow_address_namer`: DNS names for the addresses in those flows
//!
//! What they share, as the Node probe's receivers did (`packages/Probe/Services/*Receiver.ts`):
//! - one limit a minute each, the probe's as it is set, whoever sends and on whichever port
//!   ([`RateLimiter`]);
//! - they forward beside their receiving, so that a slow OneUptime costs no datagram
//!   ([`receive_and_forward`]);
//! - a packet or a line that the probe's own code fails on is lost alone ([`take_one`]);
//! - a forward that fails fast is sent again, within the 30 seconds one forward gets
//!   ([`forward_with_retries`]);
//! - `waiting`: what OneUptime does not take now is kept and goes when it does;
//! - an IPv6 socket beside the IPv4 one on each port, where the host has IPv6 ([`bind_udp`],
//!   [`bind_tcp`]);
//! - `open_port`: ports below 1024, which the probe may not open itself;
//! - `closed_ports`: ports that do not open are tried again, and the probe's page names them.

pub mod closed_ports;
pub mod flow_address_namer;
pub mod netflow;
pub mod open_port;
mod recent_informs;
pub mod snmp_trap;
pub mod snmp_v3;
pub mod syslog;
mod waiting;

use crate::batcher::is_retryable_client_error;
use crate::client::{ProbeClientError, LONGEST_CONNECT};
use open_port::{open_port, Transport};
use ou_runtime::faults;
use parking_lot::Mutex;
use rand::Rng;
use socket2::Socket;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::time::Duration;
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::Notify;
use tokio::time::MissedTickBehavior;

/// How long one forward may take, every try and every wait included (Node's
/// `FLUSH_REQUEST_TIMEOUT_MS` and `FORWARD_REQUEST_TIMEOUT_MS`).
pub const FORWARD_BUDGET: Duration = Duration::from_secs(30);

/// How many times a forward that failed fast is sent again (`FLUSH_REQUEST_RETRIES`).
pub const FORWARD_RETRIES: u32 = 2;

/// How long a OneUptime that did not take a forward is left alone before the next one.
const AWAY_PAUSE: Duration = Duration::from_secs(5);

/// Unwraps IPv4-mapped IPv6 addresses (`::ffff:10.0.0.1` -> `"10.0.0.1"`).
pub fn normalize_source_ip(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => v6.to_string(),
        },
    }
}

/// What `take` makes of one `message` that `peer` sent, or nothing when the probe's own code
/// fails on it: the receiver goes on with the next.
pub(crate) async fn take_one<T>(
    message: &str,
    peer: SocketAddr,
    take: impl FnOnce() -> T,
) -> Option<T> {
    let taken = faults::caught(async { take() }).await;
    let lost = |panicked: &faults::Panicked| {
        tracing::error!("{message} from {peer} was lost: {}", panicked.with_place());
    };
    taken.inspect_err(lost).ok()
}

/// A receiver's limit a minute (`PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE`,
/// `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE`, `PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE`): the probe's, as
/// it is set, for every sender and every port, as the Node probe's `consumeRateLimitSlot` kept
/// it. A minute starts with the first slot asked for after the one before ended. The trap receiver
/// has a limit a second beside it, for the SNMPv3 messages it judges.
#[derive(Debug)]
pub struct RateLimiter {
    limit: u32,
    window_lasts: Duration,
    window: Mutex<RateWindow>,
}

#[derive(Debug, Default)]
struct RateWindow {
    started_at: Option<std::time::Instant>,
    taken: u32,
    dropped: u64,
    dropped_total: u64,
    /// Let past the limit in this window, on the allowance of the same size
    /// (`eventsKeptPastLimitThisMinute`).
    kept_past_limit: u32,
}

/// What a [`RateLimiter`] answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admission {
    /// Whether it may pass.
    pub allowed: bool,
    /// When it began a new window, how many the window before dropped, else 0: what the
    /// receiver says in its log, once a minute.
    pub dropped_before: u64,
    /// When it began a new window, how many the window before let past its limit (the syslog
    /// receiver's network events), else 0.
    pub kept_past_limit_before: u32,
}

impl RateLimiter {
    /// A limiter that lets `limit` pass a minute (at least one).
    pub fn per_minute(limit: u32) -> Self {
        Self::per(Duration::from_secs(60), limit)
    }

    /// A limiter that lets `limit` pass a second (at least one).
    pub fn per_second(limit: u32) -> Self {
        Self::per(Duration::from_secs(1), limit)
    }

    fn per(window_lasts: Duration, limit: u32) -> Self {
        Self {
            limit: limit.max(1),
            window_lasts,
            window: Mutex::new(RateWindow::default()),
        }
    }

    /// How many pass in a window.
    pub fn limit(&self) -> u32 {
        self.limit
    }

    /// Takes a slot of this window's, if one is left.
    pub fn take(&self) -> Admission {
        self.take_at(std::time::Instant::now(), || false)
    }

    /// Takes a slot of this window's; when none is left, one of an allowance of the same size
    /// for a message `may_pass` lets through. `may_pass` is only asked once the limit is spent:
    /// under it nothing is inspected (Node's syslog receiver, `consumeRateLimitSlot`).
    pub fn take_or_past_limit(&self, may_pass: impl FnOnce() -> bool) -> Admission {
        self.take_at(std::time::Instant::now(), may_pass)
    }

    fn take_at(&self, now: std::time::Instant, may_pass: impl FnOnce() -> bool) -> Admission {
        let mut window = self.window.lock();
        let mut dropped_before = 0;
        let mut kept_past_limit_before = 0;
        let starts_a_window = window.started_at.is_none_or(|started_at| {
            now.saturating_duration_since(started_at) >= self.window_lasts
        });
        if starts_a_window {
            dropped_before = window.dropped;
            kept_past_limit_before = window.kept_past_limit;
            window.started_at = Some(now);
            window.taken = 0;
            window.dropped = 0;
            window.kept_past_limit = 0;
        }
        let mut allowed = window.taken < self.limit;
        if allowed {
            window.taken += 1;
        } else if window.kept_past_limit < self.limit && may_pass() {
            window.kept_past_limit += 1;
            allowed = true;
        } else {
            window.dropped = window.dropped.saturating_add(1);
            window.dropped_total = window.dropped_total.saturating_add(1);
        }
        Admission {
            allowed,
            dropped_before,
            kept_past_limit_before,
        }
    }

    /// Everything dropped since the limiter was made.
    pub fn dropped_total(&self) -> u64 {
        self.window.lock().dropped_total
    }
}

/// Why a forward did not reach OneUptime.
#[derive(Debug)]
pub enum ForwardFailure {
    /// A try ran out of the forward's 30 seconds. OneUptime may have stored what it sent, so it
    /// is not sent again.
    TimedOut,
    /// What the last try came to.
    Refused(ProbeClientError),
}

impl std::fmt::Display for ForwardFailure {
    /// What the receiver's log says of it, as the Node probe's did: "OneUptime answered HTTP 503
    /// - <what it said>", or the transport's own words.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TimedOut => write!(
                f,
                "OneUptime did not answer within {} seconds",
                FORWARD_BUDGET.as_secs()
            ),
            Self::Refused(ProbeClientError::HttpStatus { status, stated, .. }) => {
                write!(f, "OneUptime answered HTTP {}", status.as_u16())?;
                if !stated.is_empty() {
                    write!(f, " - {stated}")?;
                }
                Ok(())
            }
            Self::Refused(error) => write!(f, "{error}"),
        }
    }
}

/// Whether a try ran out of time, so that OneUptime may have what it sent: of the client's own
/// (`PROBE_API_REQUEST_TIMEOUT_IN_MS`), which reqwest reports as "operation timed out", or of a
/// proxy's before OneUptime.
fn ran_out_of_time(error: &ProbeClientError) -> bool {
    match error {
        ProbeClientError::Transport(text) => text.contains("timed out"),
        ProbeClientError::HttpStatus { status, .. } => matches!(status.as_u16(), 504 | 524),
        _ => false,
    }
}

/// How long to wait before the try after try `attempt` (0-based): the answer's `Retry-After`
/// when it has one, at least a second; else 2 and then 4 seconds, half of it at random (Node's
/// exponential backoff with equal jitter).
fn retry_delay(attempt: u32, error: &ProbeClientError) -> Duration {
    if let ProbeClientError::HttpStatus {
        retry_after: Some(wait),
        ..
    } = error
    {
        return (*wait).max(Duration::from_secs(1));
    }
    let backoff_ms = 2u64
        .saturating_pow(attempt.saturating_add(1))
        .saturating_mul(1000);
    let half_ms = backoff_ms / 2;
    Duration::from_millis(half_ms + rand::thread_rng().gen_range(0..=half_ms))
}

/// Sends one forward as the Node probe's receivers sent theirs (`retries: 2`,
/// `exponentialBackoff`, `retryOnlyOnRetryableErrors`, `totalTimeoutInMs: 30000`):
/// - a try that fails fast, refused or answered 408, 429 or 5xx, is made again, twice at most
///   ([`retry_delay`]);
/// - a refusal that sending again cannot change, a 4xx, is not;
/// - no try starts that the 30 seconds cannot pay for, the time it may take to connect included:
///   cut off before it is connected, it would look like one that OneUptime did not answer;
/// - a try that runs out of them, or out of the time of the client or a proxy, is the last:
///   OneUptime may have stored what it sent.
pub async fn forward_with_retries<T, F, Fut>(mut send: F) -> Result<T, ForwardFailure>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, ProbeClientError>>,
{
    let started = tokio::time::Instant::now();
    let mut attempt: u32 = 0;
    loop {
        let left = FORWARD_BUDGET.saturating_sub(started.elapsed());
        let error = match tokio::time::timeout(left, send()).await {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(error)) => error,
            Err(_) => return Err(ForwardFailure::TimedOut),
        };
        if attempt >= FORWARD_RETRIES
            || ran_out_of_time(&error)
            || !is_retryable_client_error(&error)
        {
            return Err(ForwardFailure::Refused(error));
        }
        let wait = retry_delay(attempt, &error);
        if started.elapsed() + wait + LONGEST_CONNECT >= FORWARD_BUDGET {
            return Err(ForwardFailure::Refused(error));
        }
        tokio::time::sleep(wait).await;
        attempt += 1;
    }
}

/// Where a receiver listens on `port`: on `bind_host`, and on every IPv6 address as well when
/// `bind_host` is every IPv4 address (`0.0.0.0`, the default), as the Node probe's receivers
/// listened on `udp4` and `udp6`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenAddresses {
    /// The address `BIND_HOST` names.
    pub primary: SocketAddr,
    /// `[::]:<port>`, IPv6 only, beside `0.0.0.0:<port>`.
    pub ipv6: Option<SocketAddr>,
}

impl ListenAddresses {
    /// The addresses for `bind_host` and `port`. A host name (`localhost`) is looked up, as a
    /// bind to `host:port` looked it up; one that names no address is refused with the reason.
    pub fn of(bind_host: &str, port: u16) -> io::Result<Self> {
        let host = bind_host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let ip: IpAddr = match host.parse() {
            Ok(ip) => ip,
            Err(_) => (host, port)
                .to_socket_addrs()?
                .next()
                .map(|address| address.ip())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("BIND_HOST {bind_host:?} names no address"),
                    )
                })?,
        };
        Ok(Self {
            primary: SocketAddr::new(ip, port),
            ipv6: (ip == IpAddr::V4(Ipv4Addr::UNSPECIFIED))
                .then(|| SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port)),
        })
    }
}

/// The UDP sockets for `addresses`: the primary, which must open, and the IPv6 one beside it,
/// best effort. A host with no IPv6 still gets the primary, with the reason the other did not
/// open.
pub async fn bind_udp(
    addresses: ListenAddresses,
) -> io::Result<(Vec<UdpSocket>, Option<io::Error>)> {
    bind(Transport::Udp, addresses, |socket| {
        UdpSocket::from_std(socket.into())
    })
    .await
}

/// The TCP listeners for `addresses`, as [`bind_udp`] opens its sockets.
pub async fn bind_tcp(
    addresses: ListenAddresses,
) -> io::Result<(Vec<TcpListener>, Option<io::Error>)> {
    bind(Transport::Tcp, addresses, |socket| {
        TcpListener::from_std(socket.into())
    })
    .await
}

async fn bind<S>(
    transport: Transport,
    addresses: ListenAddresses,
    of: impl Fn(Socket) -> io::Result<S>,
) -> io::Result<(Vec<S>, Option<io::Error>)> {
    let primary = of(open_port(transport, addresses.primary, false).await?)?;
    let Some(ipv6) = addresses.ipv6 else {
        return Ok((vec![primary], None));
    };
    Ok(match open_port(transport, ipv6, true).await.and_then(of) {
        Ok(ipv6) => (vec![primary, ipv6], None),
        Err(error) => (vec![primary], Some(error)),
    })
}

/// Receives from whichever of `sockets` has a datagram first (one or two: IPv4 and IPv6).
pub(crate) async fn recv_from_any(
    sockets: &[UdpSocket],
    buf: &mut [u8],
) -> (usize, io::Result<(usize, SocketAddr)>) {
    match sockets {
        [] => std::future::pending().await,
        [only] => (0, only.recv_from(buf).await),
        [first, second, ..] => loop {
            // Readiness first, so a datagram is read from one socket only, into one buffer.
            let index = tokio::select! {
                ready = first.readable() => match ready {
                    Ok(()) => 0,
                    Err(error) => return (0, Err(error)),
                },
                ready = second.readable() => match ready {
                    Ok(()) => 1,
                    Err(error) => return (1, Err(error)),
                },
            };
            let socket = if index == 0 { first } else { second };
            match socket.try_recv_from(buf) {
                // Readiness that was not: wait for the next.
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                received => return (index, received),
            }
        },
    }
}

/// Runs `receive`, which ends when the receiver is to stop, and `forward` beside it: every
/// `interval`, and at once when `batch_is_full` tells that a whole batch waits. A forward that
/// OneUptime takes its time for keeps no datagram waiting on a socket, where the next ones would
/// be lost. `forward` answers whether OneUptime took what waited; if not, it is left alone for a
/// while ([`AWAY_PAUSE`]), however much comes in. At the end the forward that runs is not cut off,
/// and what is left is forwarded.
pub(crate) async fn receive_and_forward<F>(
    receive: impl Future<Output = ()>,
    interval: Duration,
    batch_is_full: &Notify,
    forward: impl Fn() -> F,
) where
    F: Future<Output = bool>,
{
    let received_all = Notify::new();
    let receiving = async {
        receive.await;
        received_all.notify_one();
    };
    let forwarding = async {
        let first = tokio::time::Instant::now() + interval;
        let mut tick = tokio::time::interval_at(first, interval);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = received_all.notified() => break,
                _ = tick.tick() => {}
                () = batch_is_full.notified() => {}
            }
            if forward().await {
                continue;
            }
            tokio::select! {
                () = received_all.notified() => break,
                () = tokio::time::sleep(AWAY_PAUSE) => {}
            }
        }
        forward().await;
    };
    tokio::join!(receiving, forwarding);
}

/// Accepts a connection on whichever of `listeners` has one first.
pub(crate) async fn accept_any(
    listeners: &[TcpListener],
) -> io::Result<(tokio::net::TcpStream, SocketAddr)> {
    match listeners {
        [] => std::future::pending().await,
        [only] => only.accept().await,
        [first, second, ..] => {
            tokio::select! {
                accepted = first.accept() => accepted,
                accepted = second.accept() => accepted,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::capture_logs;
    use axum::http::StatusCode;
    use std::net::Ipv4Addr;

    const MINUTE: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn a_message_that_cannot_be_read_is_lost_alone() {
        let (logs, _guard) = capture_logs();
        let peer = SocketAddr::from(([192, 0, 2, 7], 162));
        let damaged = || -> u8 { std::panic::resume_unwind(Box::new("index 9 of 8")) };
        assert_eq!(take_one("An SNMP message", peer, damaged).await, None);
        assert_eq!(take_one("An SNMP message", peer, || 7).await, Some(7));
        let said = "An SNMP message from 192.0.2.7:162 was lost: an error in OneUptime's code: \
                    index 9 of 8";
        assert_eq!(logs.count(said), 1, "{logs:?}");
        assert_eq!(logs.count("was lost"), 1, "{logs:?}");
    }

    #[test]
    fn unwraps_ipv4_mapped_addresses() {
        let mapped = Ipv4Addr::new(10, 0, 0, 5).to_ipv6_mapped();
        assert_eq!(normalize_source_ip(IpAddr::V6(mapped)), "10.0.0.5");
        assert_eq!(normalize_source_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)), "::1");
    }

    #[test]
    fn the_limit_is_the_probe_s_whoever_sends() {
        let limiter = RateLimiter::per_minute(3);
        let start = std::time::Instant::now();
        // The old limiter let one sender have half: here one sender may take all of it.
        for _ in 0..3 {
            assert!(limiter.take_at(start, || false).allowed);
        }
        let past = limiter.take_at(start + Duration::from_secs(1), || false);
        assert!(!past.allowed);
        assert_eq!(past.dropped_before, 0);
        assert_eq!(limiter.dropped_total(), 1);
        assert_eq!(limiter.limit(), 3);
    }

    #[test]
    fn a_new_minute_says_what_the_minute_before_dropped_once() {
        let limiter = RateLimiter::per_minute(1);
        let start = std::time::Instant::now();
        assert!(limiter.take_at(start, || false).allowed);
        assert!(!limiter.take_at(start, || false).allowed);
        assert!(
            !limiter
                .take_at(start + Duration::from_secs(59), || false)
                .allowed
        );

        let next = limiter.take_at(start + MINUTE, || false);
        assert!(next.allowed);
        assert_eq!(next.dropped_before, 2);
        // Said once: the rest of this minute says nothing of the last one.
        let again = limiter.take_at(start + MINUTE, || false);
        assert!(!again.allowed);
        assert_eq!(again.dropped_before, 0);

        // A minute that dropped nothing has nothing to say.
        let later = limiter.take_at(start + MINUTE * 3, || false);
        assert_eq!(later.dropped_before, 1);
        let quiet = limiter.take_at(start + MINUTE * 5, || false);
        assert_eq!(quiet.dropped_before, 0);
        assert_eq!(limiter.dropped_total(), 3);
    }

    #[test]
    fn past_the_limit_what_may_pass_has_an_allowance_of_the_same_size() {
        let limiter = RateLimiter::per_minute(2);
        let start = std::time::Instant::now();
        let asked = std::cell::Cell::new(0u32);
        let event = || {
            asked.set(asked.get() + 1);
            true
        };
        // Under the limit nothing is inspected.
        assert!(limiter.take_at(start, event).allowed);
        assert!(limiter.take_at(start, event).allowed);
        assert_eq!(asked.get(), 0);
        // Past it, what may pass does, as many times again; anything else is dropped.
        assert!(!limiter.take_at(start, || false).allowed);
        assert!(limiter.take_at(start, event).allowed);
        assert!(limiter.take_at(start, event).allowed);
        assert!(!limiter.take_at(start, event).allowed);
        // Once the allowance is spent too, nothing more is read either.
        assert_eq!(asked.get(), 2);
        assert_eq!(limiter.dropped_total(), 2);
        // The next minute says what the last one dropped and let past its limit, once.
        let next = limiter.take_at(start + MINUTE, || false);
        assert!(next.allowed);
        assert_eq!((next.dropped_before, next.kept_past_limit_before), (2, 2));
        let again = limiter.take_at(start + MINUTE, || false);
        assert_eq!((again.dropped_before, again.kept_past_limit_before), (0, 0));
    }

    #[test]
    fn a_limit_a_second_begins_anew_each_second() {
        let limiter = RateLimiter::per_second(2);
        let start = std::time::Instant::now();
        let allowed = |after: u64| {
            let at = start + Duration::from_millis(after);
            limiter.take_at(at, || false).allowed
        };
        let answers = [0, 10, 20, 999, 1000, 1010, 1020].map(allowed);
        assert_eq!(answers, [true, true, false, false, true, true, false]);
        assert_eq!(limiter.dropped_total(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_forward_that_takes_its_time_holds_up_no_receiving() {
        let started = tokio::time::Instant::now();
        let batch_is_full = Notify::new();
        let received_until = Mutex::new(Duration::ZERO);
        let receive = async {
            tokio::time::sleep(Duration::from_secs(63)).await;
            batch_is_full.notify_one();
            tokio::time::sleep(Duration::from_secs(1)).await;
            *received_until.lock() = started.elapsed();
        };
        let forwards = Mutex::new(Vec::new());
        receive_and_forward(receive, Duration::from_secs(60), &batch_is_full, || async {
            forwards.lock().push(started.elapsed().as_secs());
            tokio::time::sleep(Duration::from_secs(2)).await;
            true
        })
        .await;
        assert_eq!(*received_until.lock(), Duration::from_secs(64));
        // After the interval, with the full batch, and what is left once that forward is through.
        assert_eq!(*forwards.lock(), [60, 63, 65]);
        assert_eq!(started.elapsed(), Duration::from_secs(67));
    }

    /// While OneUptime takes nothing it is asked every five seconds, however much comes in, and
    /// once more at the end.
    #[tokio::test(start_paused = true)]
    async fn a_oneuptime_that_takes_nothing_is_left_alone_for_a_while() {
        let started = tokio::time::Instant::now();
        let batch_is_full = Notify::new();
        let receive = async {
            for _ in 0..200 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                batch_is_full.notify_one();
            }
        };
        let forwards = Mutex::new(Vec::new());
        receive_and_forward(receive, Duration::from_secs(1), &batch_is_full, || async {
            forwards.lock().push(started.elapsed().as_millis());
            false
        })
        .await;
        assert_eq!(*forwards.lock(), [100, 5_100, 10_100, 15_100, 20_000]);
    }

    #[test]
    fn a_limit_below_one_lets_one_pass() {
        let limiter = RateLimiter::per_minute(0);
        assert!(limiter.take().allowed);
        assert!(!limiter.take().allowed);
    }

    fn answered(
        status: StatusCode,
        stated: &str,
        retry_after: Option<Duration>,
    ) -> ProbeClientError {
        ProbeClientError::HttpStatus {
            status,
            message: String::new(),
            retry_after,
            stated: stated.to_string(),
            retry_after_value: None,
        }
    }

    /// Runs `forward_with_retries` over scripted answers, on paused time; returns its outcome,
    /// the tries made and when each started.
    async fn forward_over(
        answers: Vec<(Duration, Result<(), ProbeClientError>)>,
    ) -> (Result<(), ForwardFailure>, Vec<Duration>) {
        let answers = Mutex::new(std::collections::VecDeque::from(answers));
        let started = tokio::time::Instant::now();
        let tries = Mutex::new(Vec::new());
        let outcome = forward_with_retries(|| {
            tries.lock().push(started.elapsed());
            let next = answers.lock().pop_front();
            async move {
                match next {
                    Some((takes, answer)) => {
                        tokio::time::sleep(takes).await;
                        answer
                    }
                    None => Ok(()),
                }
            }
        })
        .await;
        let tries = tries.lock().clone();
        (outcome, tries)
    }

    #[tokio::test(start_paused = true)]
    async fn a_batch_answered_503_is_sent_twice_more_then_given_up() {
        let unavailable = || answered(StatusCode::SERVICE_UNAVAILABLE, "try later", None);
        let (outcome, tries) = forward_over(vec![
            (Duration::ZERO, Err(unavailable())),
            (Duration::ZERO, Err(unavailable())),
            (Duration::ZERO, Err(unavailable())),
        ])
        .await;
        assert_eq!(tries.len(), 3);
        // 1 to 2 seconds, then 2 to 4.
        assert!(tries[1] >= Duration::from_secs(1) && tries[1] <= Duration::from_secs(2));
        let second_wait = tries[2] - tries[1];
        assert!(second_wait >= Duration::from_secs(2) && second_wait <= Duration::from_secs(4));
        let failure = outcome.err().map(|failure| failure.to_string());
        assert_eq!(
            failure.as_deref(),
            Some("OneUptime answered HTTP 503 - try later")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_batch_stored_on_a_later_try_is_not_lost() {
        let (outcome, tries) = forward_over(vec![
            (
                Duration::ZERO,
                Err(ProbeClientError::Transport("connection refused".into())),
            ),
            (Duration::ZERO, Ok(())),
        ])
        .await;
        assert!(outcome.is_ok());
        assert_eq!(tries.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_sending_again_cannot_change_is_not_sent_again() {
        let (outcome, tries) = forward_over(vec![(
            Duration::ZERO,
            Err(answered(StatusCode::BAD_REQUEST, "", None)),
        )])
        .await;
        assert_eq!(tries.len(), 1);
        let failure = outcome.err().map(|failure| failure.to_string());
        assert_eq!(failure.as_deref(), Some("OneUptime answered HTTP 400"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_try_that_runs_out_of_the_30_seconds_is_the_last() {
        let (outcome, tries) = forward_over(vec![
            (
                Duration::ZERO,
                Err(answered(StatusCode::SERVICE_UNAVAILABLE, "", None)),
            ),
            // Never answers: the forward's 30 seconds end it.
            (Duration::from_secs(120), Ok(())),
        ])
        .await;
        assert_eq!(tries.len(), 2);
        assert!(matches!(outcome, Err(ForwardFailure::TimedOut)));
        assert_eq!(
            ForwardFailure::TimedOut.to_string(),
            "OneUptime did not answer within 30 seconds"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_try_that_ran_out_of_the_client_s_time_is_not_sent_again() {
        let (outcome, tries) = forward_over(vec![(
            Duration::from_secs(5),
            Err(ProbeClientError::Transport(
                "error sending request: operation timed out".into(),
            )),
        )])
        .await;
        assert_eq!(tries.len(), 1);
        assert!(matches!(outcome, Err(ForwardFailure::Refused(_))));
    }

    /// A proxy that did not hear from OneUptime in time says nothing of what OneUptime has.
    #[tokio::test(start_paused = true)]
    async fn a_try_that_ran_out_of_a_proxy_s_time_is_not_sent_again() -> io::Result<()> {
        for status in [504, 524] {
            let status = StatusCode::from_u16(status).map_err(io::Error::other)?;
            let (outcome, tries) =
                forward_over(vec![(Duration::ZERO, Err(answered(status, "", None)))]).await;
            assert_eq!(tries.len(), 1, "{status}");
            assert!(outcome.is_err());
        }
        Ok(())
    }

    /// A try that is cut off before it is connected would look like one without an answer. So none
    /// starts without the time for both.
    #[tokio::test(start_paused = true)]
    async fn a_connection_that_took_all_the_time_it_may_is_the_last_try() {
        let (outcome, tries) = forward_over(vec![(
            LONGEST_CONNECT,
            Err(ProbeClientError::NotDelivered("operation timed out".into())),
        )])
        .await;
        assert_eq!(tries.len(), 1);
        assert!(matches!(
            outcome,
            Err(ForwardFailure::Refused(ProbeClientError::NotDelivered(_)))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_slow_to_come_back_is_not_sent_again() {
        let (outcome, tries) = forward_over(vec![(
            Duration::from_secs(29),
            Err(answered(StatusCode::BAD_GATEWAY, "", None)),
        )])
        .await;
        // A wait of a second or more would start the next try past the 30 seconds.
        assert_eq!(tries.len(), 1);
        assert!(outcome.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_retry_after_is_waited_for_at_least_a_second() {
        let (outcome, tries) = forward_over(vec![
            (
                Duration::ZERO,
                Err(answered(
                    StatusCode::TOO_MANY_REQUESTS,
                    "",
                    Some(Duration::from_secs(7)),
                )),
            ),
            (
                Duration::ZERO,
                Err(answered(
                    StatusCode::TOO_MANY_REQUESTS,
                    "",
                    Some(Duration::ZERO),
                )),
            ),
            (Duration::ZERO, Ok(())),
        ])
        .await;
        assert!(outcome.is_ok());
        assert_eq!(tries[1], Duration::from_secs(7));
        assert_eq!(tries[2], Duration::from_secs(8));
    }

    #[test]
    fn the_default_bind_host_listens_on_ipv6_too() -> io::Result<()> {
        let every = ListenAddresses::of("0.0.0.0", 2055)?;
        assert_eq!(
            every.primary,
            "0.0.0.0:2055".parse().map_err(io::Error::other)?
        );
        assert_eq!(
            every.ipv6,
            Some("[::]:2055".parse().map_err(io::Error::other)?)
        );

        let one = ListenAddresses::of("127.0.0.1", 2055)?;
        assert_eq!(one.ipv6, None);
        let v6 = ListenAddresses::of("[::1]", 2055)?;
        assert_eq!(v6.primary, "[::1]:2055".parse().map_err(io::Error::other)?);
        assert_eq!(v6.ipv6, None);
        // A name is looked up, as binding to it did.
        let named = ListenAddresses::of("localhost", 2055)?;
        assert!(named.primary.ip().is_loopback());
        assert_eq!(named.ipv6, None);
        assert!(ListenAddresses::of("", 2055).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn the_ipv6_socket_beside_the_ipv4_one_hears_both() -> io::Result<()> {
        let Some(port) = crate::test_support::port_free_on_both_loopbacks() else {
            eprintln!("skipped: this host has no IPv6 loopback");
            return Ok(());
        };
        let (sockets, ipv6_error) = bind_udp(ListenAddresses::of("0.0.0.0", port)?).await?;
        assert!(ipv6_error.is_none(), "{ipv6_error:?}");
        assert_eq!(sockets.len(), 2);

        let v4 = UdpSocket::bind("127.0.0.1:0").await?;
        v4.send_to(b"from v4", ("127.0.0.1", port)).await?;
        let v6 = UdpSocket::bind("[::1]:0").await?;
        v6.send_to(b"from v6", ("::1", port)).await?;

        let mut heard = Vec::new();
        let mut buf = [0u8; 64];
        for _ in 0..2 {
            let (_, received) =
                tokio::time::timeout(Duration::from_secs(5), recv_from_any(&sockets, &mut buf))
                    .await
                    .map_err(io::Error::other)?;
            let (len, from) = received?;
            heard.push((
                String::from_utf8_lossy(&buf[..len]).to_string(),
                from.is_ipv6(),
            ));
        }
        heard.sort();
        assert_eq!(
            heard,
            vec![
                ("from v4".to_string(), false),
                ("from v6".to_string(), true)
            ]
        );

        let (listeners, ipv6_error) = bind_tcp(ListenAddresses::of("0.0.0.0", port)?).await?;
        assert!(ipv6_error.is_none(), "{ipv6_error:?}");
        assert_eq!(listeners.len(), 2);
        let _client = tokio::net::TcpStream::connect(("::1", port)).await?;
        let (_, peer) = tokio::time::timeout(Duration::from_secs(5), accept_any(&listeners))
            .await
            .map_err(io::Error::other)??;
        assert!(peer.is_ipv6());
        Ok(())
    }

    #[tokio::test]
    async fn a_host_without_the_ipv6_port_still_listens_on_ipv4() -> io::Result<()> {
        let v4 = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let port = v4.local_addr()?.port();
        drop(v4);
        // Something else holds the IPv6 port (IPv6 only, as ours would): the IPv4 socket opens
        // all the same.
        let ipv6_port = SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port);
        let Ok(_taken) = open_port(Transport::Udp, ipv6_port, true).await else {
            eprintln!("skipped: this host has no IPv6");
            return Ok(());
        };
        let addresses = ListenAddresses {
            primary: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
            ipv6: Some(ipv6_port),
        };
        let (sockets, ipv6_error) = bind_udp(addresses).await?;
        assert_eq!(sockets.len(), 1);
        assert!(ipv6_error.is_some());
        Ok(())
    }
}
