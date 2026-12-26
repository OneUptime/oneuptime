//! Network-layer monitor engines:
//! - `PortMonitor`: TCP connect with `PortMonitorTimings` (`dnsLookupInMs`, `tcpConnectInMs`, `totalConnectionInMs`)
//! - `NtpMonitor`: pure-Rust RFC 4330/5905 48-byte SNTP v4 codec + live UDP exchange
//! - `NetworkPathMonitor`: bounded concurrent DNS lookup + traceroute diagnostics (`NetworkPathTrace`)

use crate::monitors::check_budget::cap_attempt_timeout;
use crate::monitors::online_check::OnlineCheck;
use crate::monitors::smtp_egress::SmtpEgress;
use crate::monitors::step_limits::{can_retry, RETRY_PAUSE};
use crate::unreadable::{self, Unreadable};
use crate::wire::{
    DnsLookupResult, NetworkPathTrace, NtpLeapIndicator, NtpMonitorResponse, PortMonitorTimings,
    ProbeAttempt, RequestFailedDetails, RequestFailedPhase, TraceRoute, TraceRouteHop,
};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_http_kit::{classify_ip, AddressTier, SsrfPolicy};
use rand::Rng;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::net::{lookup_host, TcpStream, UdpSocket};
use tokio::sync::Semaphore;

/// Standard SNTP/NTP packet length (48 bytes).
pub const NTP_PACKET_LENGTH: usize = 48;
/// Seconds between NTP epoch (1900-01-01) and Unix epoch (1970-01-01).
pub const NTP_TO_UNIX_EPOCH_SECONDS: i64 = 2_208_988_800;
/// SNTP client version (v4).
pub const NTP_CLIENT_VERSION: u8 = 4;
/// NTP client mode (3).
pub const NTP_MODE_CLIENT: u8 = 3;
/// NTP server reply mode (4).
pub const NTP_MODE_SERVER: u8 = 4;
/// Executable used for path diagnostics.
const TRACEROUTE_PROGRAM: &str = "traceroute";

// ---------------------------------------------------------------------------
// Host resolution & sockets shared by the network monitors
// ---------------------------------------------------------------------------

/// Host name resolution used by the monitors (tests substitute fakes).
#[async_trait]
pub(crate) trait HostResolver: Send + Sync + std::fmt::Debug {
    /// Resolves `host` into socket addresses carrying `port`.
    async fn lookup(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>>;

    /// [`Self::lookup`] in at most `timeout`: an error of the kind `TimedOut` after it.
    async fn lookup_within(
        &self,
        timeout: Duration,
        host: &str,
        port: u16,
    ) -> std::io::Result<Vec<SocketAddr>> {
        tokio::time::timeout(timeout, self.lookup(host, port)).await?
    }
}

/// The operating system resolver (`getaddrinfo`).
#[derive(Debug)]
pub(crate) struct SystemResolver;

#[async_trait]
impl HostResolver for SystemResolver {
    async fn lookup(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(lookup_host((host, port)).await?.collect())
    }
}

/// Resolver returning a pre-validated list of IP addresses (pinning DNS against TOCTOU rebinding).
#[derive(Debug, Clone)]
pub(crate) struct PinnedHostResolver(pub(crate) Vec<IpAddr>);

#[async_trait]
impl HostResolver for PinnedHostResolver {
    async fn lookup(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(self.0.iter().map(|&ip| SocketAddr::new(ip, port)).collect())
    }
}

/// Wildcard local address (ephemeral port) of the same IP family as `peer`, for UDP clients.
pub(crate) fn wildcard_bind_addr(peer: SocketAddr) -> SocketAddr {
    if peer.is_ipv6() {
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
    } else {
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
    }
}

/// How long Node's `net.connect` gives each of a name's addresses but the last before it
/// moves on to the next: `net.getDefaultAutoSelectFamilyAttemptTimeout()` on Node 26, which
/// the TS probe ran on (`node:26-bookworm-slim`).
pub(crate) const CONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_millis(500);

/// The order Node's `net.connect` tries a name's addresses in (`lookupAndConnectMultiple`,
/// automatic family selection): each address once, the two families taking turns, starting
/// with the family of the resolver's first answer.
pub(crate) fn connection_order(addrs: &[SocketAddr]) -> Vec<SocketAddr> {
    let Some(first) = addrs.first() else {
        return Vec::new();
    };
    let mut first_family: Vec<SocketAddr> = Vec::new();
    let mut other_family: Vec<SocketAddr> = Vec::new();
    for addr in addrs {
        let family = if addr.is_ipv4() == first.is_ipv4() {
            &mut first_family
        } else {
            &mut other_family
        };
        if !family.iter().any(|seen| seen.ip() == addr.ip()) {
            family.push(*addr);
        }
    }
    let mut order = Vec::with_capacity(first_family.len() + other_family.len());
    let mut others = other_family.into_iter();
    for addr in first_family {
        order.push(addr);
        order.extend(others.next());
    }
    order.extend(others);
    order
}

/// An address a connect tried, and why it did not connect.
#[derive(Debug)]
pub(crate) struct ConnectAttemptError {
    /// The address tried.
    pub(crate) addr: SocketAddr,
    /// Why it did not connect (`TimedOut` when its attempt's time ran out).
    pub(crate) error: std::io::Error,
}

/// Connects to the first of `addrs` (in [`connection_order`]) that accepts, as Node's
/// `net.connect` does (`internalConnectMultiple`): a lone address gets a plain connect; of
/// several, each but the last gets `attempt_timeout`, and a refusal or any other error moves
/// straight on to the next address. The caller bounds the whole connect.
pub(crate) async fn connect_in_order(
    addrs: &[SocketAddr],
    attempt_timeout: Duration,
) -> Result<TcpStream, Vec<ConnectAttemptError>> {
    let mut errors = Vec::new();
    for (index, &addr) in addrs.iter().enumerate() {
        let attempt = TcpStream::connect(addr);
        let result = if index + 1 < addrs.len() {
            tokio::time::timeout(attempt_timeout, attempt)
                .await
                .unwrap_or_else(|_| {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("no answer within {} ms", attempt_timeout.as_millis()),
                    ))
                })
        } else {
            attempt.await
        };
        match result {
            Ok(stream) => return Ok(stream),
            Err(error) => errors.push(ConnectAttemptError { addr, error }),
        }
    }
    Err(errors)
}

/// Each failed attempt as Node says it (`connect ECONNREFUSED 192.0.2.7:443`), in the order they
/// were made.
pub(crate) fn describe_attempts(errors: &[ConnectAttemptError]) -> String {
    errors
        .iter()
        .map(
            |ConnectAttemptError { addr, error }| match io_error_code(error) {
                Some(code) if !code.starts_with("OS_") => format!("connect {code} {addr}"),
                _ => format!("connect {addr}: {error}"),
            },
        )
        .collect::<Vec<_>>()
        .join("; ")
}

/// Why connecting to a host's port failed.
#[derive(Debug)]
pub(crate) enum HostConnectError {
    /// The lookup of the host's name failed.
    Lookup(std::io::Error),
    /// The lookup answered no addresses.
    NoAddresses,
    /// The lookup did not finish before the deadline.
    LookupTimedOut,
    /// Every address failed, in the order tried.
    Refused(Vec<ConnectAttemptError>),
    /// The deadline passed while connecting; `addrs` are the addresses there were to try.
    TimedOut { addrs: Vec<SocketAddr> },
}

impl HostConnectError {
    /// The addresses of a host that did not answer at all; none when something else went wrong.
    fn unanswered(&self) -> Vec<IpAddr> {
        let went_silent =
            |attempt: &ConnectAttemptError| attempt.error.kind() == std::io::ErrorKind::TimedOut;
        match self {
            Self::TimedOut { addrs } => addrs.iter().map(SocketAddr::ip).collect(),
            Self::Refused(errors) if errors.iter().all(went_silent) => {
                errors.iter().map(|attempt| attempt.addr.ip()).collect()
            }
            _ => Vec::new(),
        }
    }
}

/// A connected stream and when each phase of getting it ended.
pub(crate) struct HostConnection {
    pub(crate) stream: TcpStream,
    /// When the lookup finished (`None` for an IP literal, which needs none).
    pub(crate) resolved_at: Option<Instant>,
    /// When the first connection attempt started.
    pub(crate) first_attempt_at: Instant,
}

/// Strips surrounding `[...]` brackets from an IPv6 literal (`HostAddressUtil.stripBrackets`).
pub(crate) fn strip_ipv6_brackets(host: &str) -> &str {
    host.trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .filter(|inner| inner.parse::<Ipv6Addr>().is_ok())
        .unwrap_or_else(|| host.trim())
}

/// Maps a `std::io::Error` to Node/POSIX's standard symbolic error code (e.g. `"ECONNREFUSED"`),
/// falling back to `"OS_<errno>"` only for unrecognized OS error numbers.
pub(crate) fn io_error_code(error: &std::io::Error) -> Option<String> {
    if error.raw_os_error() == Some(EAFNOSUPPORT) {
        return Some("EAFNOSUPPORT".to_string());
    }
    #[cfg(target_os = "linux")]
    if error.raw_os_error() == Some(100) {
        return Some("ENETDOWN".to_string());
    }
    #[cfg(not(target_os = "linux"))]
    if error.raw_os_error() == Some(50) {
        return Some("ENETDOWN".to_string());
    }
    let sym = match error.kind() {
        std::io::ErrorKind::ConnectionRefused => Some("ECONNREFUSED"),
        std::io::ErrorKind::ConnectionReset => Some("ECONNRESET"),
        std::io::ErrorKind::ConnectionAborted => Some("ECONNABORTED"),
        std::io::ErrorKind::BrokenPipe => Some("EPIPE"),
        std::io::ErrorKind::TimedOut => Some("ETIMEDOUT"),
        std::io::ErrorKind::AddrNotAvailable => Some("EADDRNOTAVAIL"),
        std::io::ErrorKind::NetworkUnreachable => Some("ENETUNREACH"),
        std::io::ErrorKind::HostUnreachable => Some("EHOSTUNREACH"),
        _ => None,
    };
    sym.map(ToString::to_string)
        .or_else(|| error.raw_os_error().map(|c| format!("OS_{c}")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeSideKind {
    NoSourceAddress,
    AddressFamilyNotSupported,
    NetworkUnreachable,
}

fn classify_probe_side_io_error(error: &std::io::Error) -> Option<ProbeSideKind> {
    if error.raw_os_error() == Some(EAFNOSUPPORT) {
        return Some(ProbeSideKind::AddressFamilyNotSupported);
    }
    match error.kind() {
        std::io::ErrorKind::AddrNotAvailable => Some(ProbeSideKind::NoSourceAddress),
        std::io::ErrorKind::NetworkUnreachable => Some(ProbeSideKind::NetworkUnreachable),
        _ => None,
    }
}

/// Formats Node's `ProbeNetworkFailureUtil.describe` sentence when a socket error shows the
/// failure happened on the probe itself (e.g. a probe with no usable IPv6).
pub(crate) fn describe_probe_network_failure(
    host: &str,
    error: &std::io::Error,
    target_addr: Option<SocketAddr>,
    is_tcp: bool,
) -> Option<String> {
    let kind = classify_probe_side_io_error(error)?;
    let is_certain = !is_tcp || !matches!(kind, ProbeSideKind::NetworkUnreachable);
    let is_cause_ambiguous = is_tcp && matches!(kind, ProbeSideKind::NoSourceAddress);
    let is_ipv6 = target_addr.map_or_else(
        || strip_ipv6_brackets(host).parse::<Ipv6Addr>().is_ok(),
        |sa| sa.is_ipv6(),
    );
    let detail_raw = error.to_string();
    let detail = detail_raw.trim().trim_end_matches('.');
    let detail: String = detail.chars().take(200).collect();
    if is_ipv6 {
        if is_certain && is_cause_ambiguous {
            return Some(format!(
                "This probe could not open an IPv6 connection from its own side ({detail}), so {host} was never contacted. This usually means the probe has no usable IPv6 address or route (less often, that it has run out of local ports); this says nothing about whether {host} is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity."
            ));
        }
        if is_certain {
            return Some(format!(
                "This probe cannot send IPv6 traffic ({detail}), so {host} was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether {host} is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity."
            ));
        }
        return Some(format!(
            "This probe could not reach {host} over IPv6 ({detail}). Most likely this probe has no IPv6 route rather than {host} being down. Monitor IPv6 destinations from a probe that has IPv6 connectivity."
        ));
    }
    if matches!(kind, ProbeSideKind::NetworkUnreachable) {
        if !is_certain {
            return Some(format!(
                "This probe may have no route to {host} ({detail}); {host} itself may also be down."
            ));
        }
        return Some(format!("This probe has no route to {host}: {detail}."));
    }
    Some(format!(
        "This probe could not send traffic to {host} ({detail}), so {host} was never contacted. The failure is on the probe, not on {host}."
    ))
}

/// What the Port check says a failed connection means, word for word as the dashboard knows it
/// (`RequestFailureDescriptions.ts`), which shows it in the reader's language.
const PORT_NAME_NOT_RESOLVED: &str =
    "DNS resolution failed before a TCP connection could be attempted.";
const PORT_TIMED_OUT: &str =
    "The DNS and TCP connection attempt did not finish before the deadline.";
const PORT_NOT_CONNECTED: &str =
    "TCP connection establishment failed before the port could be reached.";
const PORT_PROBE_COULD_NOT_CONNECT: &str = "The probe could not open the TCP connection from its own side, so the destination port was never contacted. The failure is on the probe, not on the destination.";
const PORT_PROBE_COULD_NOT_CONNECT_IPV6: &str = "The probe could not open the IPv6 connection from its own side, so the TCP connection was never attempted and the destination port was never contacted. The failure is on the probe, not on the destination.";
const PORT_PROBE_CANNOT_SEND_IPV6: &str = "The probe cannot send IPv6 traffic, so the TCP connection was never attempted and the destination port was never contacted. The failure is on the probe, not on the destination.";
const PORT_NO_IPV6_ROUTE: &str = "There was no IPv6 route for the TCP connection. Most likely the probe has no IPv6 route rather than the destination being down.";

/// What a connect to `host` says when every address failed on the probe's own side, which tells
/// nothing about the host: the sentence for a person, and what it means for the port checked.
/// `None` when an address failed otherwise.
pub(crate) fn probe_side_failure(
    host: &str,
    errors: &[ConnectAttemptError],
) -> Option<(String, &'static str)> {
    let kinds = errors
        .iter()
        .map(|attempt| classify_probe_side_io_error(&attempt.error))
        .collect::<Option<Vec<_>>>()?;
    // The least certain of them stands for all.
    let least_certain = kinds
        .iter()
        .position(|kind| *kind == ProbeSideKind::NetworkUnreachable)
        .unwrap_or(0);
    let (kind, attempt) = (kinds.get(least_certain)?, errors.get(least_certain)?);
    let is_ipv6 = attempt.addr.is_ipv6();
    let is_one_family = errors.iter().all(|other| other.addr.is_ipv6() == is_ipv6);
    let addr = is_one_family.then_some(attempt.addr);
    let sentence = describe_probe_network_failure(host, &attempt.error, addr, true)?;
    let meaning = match (kind, is_one_family && is_ipv6) {
        (ProbeSideKind::NoSourceAddress, true) => PORT_PROBE_COULD_NOT_CONNECT_IPV6,
        (ProbeSideKind::AddressFamilyNotSupported, true) => PORT_PROBE_CANNOT_SEND_IPV6,
        (ProbeSideKind::NetworkUnreachable, true) => PORT_NO_IPV6_ROUTE,
        (ProbeSideKind::NetworkUnreachable, false) => PORT_NOT_CONNECTED,
        (_, false) => PORT_PROBE_COULD_NOT_CONNECT,
    };
    Some((sentence, meaning))
}

/// The addresses of `host` (an IP literal, or a name resolved through `resolver` by
/// `deadline`), in the order Node's `net.connect` tries them, and when a lookup gave them.
pub(crate) async fn addresses_of(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    deadline: tokio::time::Instant,
) -> Result<(Vec<SocketAddr>, Option<Instant>), HostConnectError> {
    let clean_host = strip_ipv6_brackets(host);
    let (addrs, resolved_at) = match clean_host.parse::<IpAddr>() {
        Ok(ip) => (vec![SocketAddr::new(ip, port)], None),
        Err(_) => {
            match tokio::time::timeout_at(deadline, resolver.lookup(clean_host, port)).await {
                Ok(Ok(addrs)) => (addrs, Some(Instant::now())),
                Ok(Err(e)) => return Err(HostConnectError::Lookup(e)),
                Err(_) => return Err(HostConnectError::LookupTimedOut),
            }
        }
    };
    let order = connection_order(&addrs);
    if order.is_empty() {
        return Err(HostConnectError::NoAddresses);
    }
    Ok((order, resolved_at))
}

/// Connects to `host` (an IP literal, or a name resolved through `resolver`) on `port` by
/// `deadline`, trying its addresses as Node's `net.connect` does.
pub(crate) async fn connect_host(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    deadline: tokio::time::Instant,
) -> Result<HostConnection, HostConnectError> {
    let (order, resolved_at) = addresses_of(resolver, host, port, deadline).await?;
    let first_attempt_at = Instant::now();
    match tokio::time::timeout_at(deadline, connect_in_order(&order, CONNECT_ATTEMPT_TIMEOUT)).await
    {
        Ok(Ok(stream)) => Ok(HostConnection {
            stream,
            resolved_at,
            first_attempt_at,
        }),
        Ok(Err(errors)) => Err(HostConnectError::Refused(errors)),
        Err(_) => Err(HostConnectError::TimedOut { addrs: order }),
    }
}

/// `elapsed` in whole milliseconds, rounded up, as the TS probe's `durationInMilliseconds`.
fn whole_ms(elapsed: Duration) -> f64 {
    (elapsed.as_nanos() as f64 / 1_000_000.0).ceil()
}

// ---------------------------------------------------------------------------
// PortMonitor
// ---------------------------------------------------------------------------

/// Result of a `PortMonitor` TCP connection check.
#[derive(Debug, Clone)]
pub struct PortMonitorOutcome {
    /// Whether TCP handshake succeeded.
    pub is_online: bool,
    /// Whether check timed out.
    pub is_timeout: bool,
    /// Total connection time in ms, when the port accepted.
    pub response_time_in_ms: Option<f64>,
    /// Phase timings when the port accepted (`dnsLookupInMs` absent for IP literals).
    pub port_timings: Option<PortMonitorTimings>,
    /// Failure summary string.
    pub failure_cause: String,
    /// Structured failure phase metadata.
    pub request_failed_details: Option<RequestFailedDetails>,
    /// Per-attempt history.
    pub probe_attempts: Vec<ProbeAttempt>,
    /// Total attempts made.
    pub total_attempts: u32,
}

/// A connection slower than this is made again, to confirm it (`PortMonitor.ping`).
const SLOW_CONNECT_RETRY_AFTER: Duration = Duration::from_secs(10);

/// Checks TCP reachability of `host:port`, capturing DNS, TCP, and total timings, as the TS
/// probe's `PortMonitor.ping` does: a port that refuses, or a connection slower than ten
/// seconds, is tried again a second later, `retries` times.
pub async fn check_port(
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
) -> PortMonitorOutcome {
    check_port_with(
        &SystemResolver,
        host,
        port,
        timeout,
        retries,
        SLOW_CONNECT_RETRY_AFTER,
    )
    .await
}

/// What counts as an answer besides a connection that is taken.
#[derive(Clone, Copy)]
pub(crate) enum AlsoAnswers<'a> {
    Nothing,
    /// The silence of a mail server, when a block by the probe's provider can be the reason
    /// (`PortMonitor.ts:381-545`).
    BlockedMail(&'a SmtpEgress),
    /// A refusal: the connection stands in for a ping, which is to say whether the host is there.
    Refusal,
}

/// [`check_port`] resolving `host` through `resolver`.
pub(crate) async fn check_port_with_resolver(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
    also: AlsoAnswers<'_>,
) -> PortMonitorOutcome {
    run_port_check(
        resolver,
        host,
        port,
        timeout,
        retries,
        SLOW_CONNECT_RETRY_AFTER,
        also,
    )
    .await
}

/// Why one port-check attempt did not connect.
struct PortFailure {
    cause: String,
    /// What it means, in one of the sentences the dashboard knows.
    meaning: &'static str,
    raw_error_message: Option<String>,
    is_timeout: bool,
    phase: RequestFailedPhase,
    error_code: Option<String>,
    /// The host's addresses, when none of them answered.
    unanswered: Vec<IpAddr>,
    /// Whether one of its addresses refused.
    has_refused: bool,
    /// Whether nobody answered for one of its addresses, or a router said that it cannot be
    /// reached.
    is_unreachable: bool,
}

impl From<Unreadable> for PortFailure {
    fn from(unreadable: Unreadable) -> Self {
        Self {
            cause: unreadable.to_string(),
            meaning: PORT_NOT_CONNECTED,
            raw_error_message: None,
            is_timeout: false,
            phase: RequestFailedPhase::Unknown,
            error_code: None,
            unanswered: Vec::new(),
            has_refused: false,
            is_unreachable: false,
        }
    }
}

impl PortFailure {
    /// The attempt's failure for `error`, connecting to `host:port`.
    fn new(host: &str, port: u16, error: HostConnectError) -> Self {
        let unanswered = error.unanswered();
        let timed_out = |cause: String, raw: Option<String>| Self {
            cause,
            meaning: PORT_TIMED_OUT,
            raw_error_message: raw,
            is_timeout: true,
            phase: RequestFailedPhase::RequestTimeout,
            error_code: Some("ETIMEDOUT".to_string()),
            unanswered: unanswered.clone(),
            has_refused: false,
            is_unreachable: false,
        };
        let dns_failure = |cause: String, raw: Option<String>, code: Option<String>| Self {
            cause,
            meaning: PORT_NAME_NOT_RESOLVED,
            raw_error_message: raw,
            is_timeout: false,
            phase: RequestFailedPhase::DnsResolution,
            error_code: code,
            unanswered: Vec::new(),
            has_refused: false,
            is_unreachable: false,
        };
        match error {
            HostConnectError::Lookup(e) => {
                let raw = e.to_string();
                let code = io_error_code(&e).or_else(|| Some("ENOTFOUND".to_string()));
                dns_failure(
                    format!("DNS resolution failed for '{host}': {raw}"),
                    Some(raw),
                    code,
                )
            }
            HostConnectError::NoAddresses => {
                let msg = format!("DNS returned no addresses for '{host}'");
                dns_failure(msg.clone(), Some(msg), Some("ENOTFOUND".to_string()))
            }
            HostConnectError::LookupTimedOut => {
                let msg = format!("DNS resolution timed out for '{host}'");
                Self {
                    error_code: None,
                    ..timed_out(msg.clone(), Some(msg))
                }
            }
            HostConnectError::TimedOut { addrs } => {
                let msg = format!("TCP connect to {} timed out", target(host, port, &addrs));
                timed_out(msg.clone(), Some(msg))
            }
            HostConnectError::Refused(errors) => {
                let raw = format!("Error: {}", describe_attempts(&errors));
                // The first attempt's error stands for them all, as Node's AggregateError
                // classification takes its first child's.
                let first = errors.first().map(|attempt| &attempt.error);
                let has = |kind: std::io::ErrorKind| errors.iter().any(|e| e.error.kind() == kind);
                let has_refused = has(std::io::ErrorKind::ConnectionRefused);
                if first.is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut) {
                    return Self {
                        has_refused,
                        ..timed_out(raw.clone(), Some(raw))
                    };
                }
                let (cause, meaning) = probe_side_failure(host, &errors)
                    .unwrap_or_else(|| (raw.clone(), PORT_NOT_CONNECTED));
                Self {
                    cause,
                    meaning,
                    raw_error_message: Some(raw),
                    is_timeout: false,
                    phase: RequestFailedPhase::TcpConnection,
                    error_code: first.and_then(io_error_code),
                    unanswered: Vec::new(),
                    has_refused,
                    is_unreachable: has(std::io::ErrorKind::HostUnreachable),
                }
            }
        }
    }

    /// Whether the check says of it that it timed out. Where the connection stands in for a ping,
    /// a host reported as unreachable has: a ping of it is not answered either.
    fn is_timeout_of(&self, also: AlsoAnswers<'_>) -> bool {
        self.is_timeout || (self.is_unreachable && matches!(also, AlsoAnswers::Refusal))
    }
}

/// How a connect to `host:port` that had `addrs` to try names its target: the address when
/// there was one, the host and port when there were several.
fn target(host: &str, port: u16, addrs: &[SocketAddr]) -> String {
    match addrs {
        [only] => only.to_string(),
        _ => format!("{host}:{port}"),
    }
}

/// One port-check attempt: the lookup and every connection attempt share one deadline, as in
/// the TS `PortMonitor`. Timings are measured as it measures them: DNS up to the first
/// connection attempt, TCP from there to the connect (across every address tried).
async fn port_attempt(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    timeout: Duration,
    also: AlsoAnswers<'_>,
) -> Result<PortMonitorTimings, PortFailure> {
    let started = Instant::now();
    let deadline = tokio::time::Instant::now() + timeout;
    let HostConnection {
        stream,
        resolved_at,
        first_attempt_at,
    } = connect_host(resolver, host, port, deadline)
        .await
        .map_err(|error| PortFailure::new(host, port, error))?;
    let connected = Instant::now();
    if let (AlsoAnswers::BlockedMail(smtp), Ok(address)) = (also, stream.peer_addr()) {
        smtp.note_connection(address.ip());
    }
    // The check only needed the handshake.
    drop(stream);
    Ok(PortMonitorTimings {
        dns_lookup_in_ms: resolved_at.map(|_| whole_ms(first_attempt_at - started)),
        tcp_connect_in_ms: Some(whole_ms(connected - first_attempt_at)),
        total_connection_in_ms: Some(whole_ms(connected - started)),
    })
}

/// [`check_port`] resolving `host` through `resolver`, a connection slower than `slow_after`
/// being made again.
async fn check_port_with(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
    slow_after: Duration,
) -> PortMonitorOutcome {
    let also = AlsoAnswers::Nothing;
    run_port_check(resolver, host, port, timeout, retries, slow_after, also).await
}

async fn run_port_check(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
    slow_after: Duration,
    also: AlsoAnswers<'_>,
) -> PortMonitorOutcome {
    let mut attempts = Vec::new();
    let mut attempt_number = 1u32;
    loop {
        let attempted_at = Utc::now();
        let started = Instant::now();
        let attempt_timeout = cap_attempt_timeout(timeout, Duration::ZERO);
        let attempt = port_attempt(resolver, host, port, attempt_timeout, also);
        let result = unreadable::attempt("The server", attempt).await;
        let elapsed = started.elapsed();
        // How long the host took when it did not take the connection and is online all the same.
        let online_after = match (&result, also) {
            (Err(failure), AlsoAnswers::BlockedMail(smtp)) if !failure.unanswered.is_empty() => {
                let may_be_blocked = smtp.may_be_blocked(&failure.unanswered).await;
                may_be_blocked.then_some(attempt_timeout)
            }
            (Err(failure), AlsoAnswers::Refusal) => failure.has_refused.then_some(elapsed),
            _ => None,
        };
        match (result, online_after) {
            (Ok(timings), _) => {
                attempts.push(ProbeAttempt {
                    attempt_number,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: timings.total_connection_in_ms,
                    response_code: None,
                    is_online: true,
                    failure_cause: None,
                });
                if elapsed > slow_after && can_retry(attempt_number, retries) {
                    tokio::time::sleep(RETRY_PAUSE).await;
                    attempt_number += 1;
                    continue;
                }
                return PortMonitorOutcome {
                    is_online: true,
                    is_timeout: false,
                    response_time_in_ms: timings.total_connection_in_ms,
                    port_timings: Some(timings),
                    failure_cause: String::new(),
                    request_failed_details: None,
                    probe_attempts: attempts,
                    total_attempts: attempt_number,
                };
            }
            (Err(_), Some(took)) => {
                let response_time_in_ms = Some(whole_ms(took));
                attempts.push(ProbeAttempt {
                    attempt_number,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms,
                    response_code: None,
                    is_online: true,
                    failure_cause: None,
                });
                return PortMonitorOutcome {
                    is_online: true,
                    is_timeout: false,
                    response_time_in_ms,
                    port_timings: None,
                    failure_cause: String::new(),
                    request_failed_details: None,
                    probe_attempts: attempts,
                    total_attempts: attempt_number,
                };
            }
            (Err(failure), None) => {
                attempts.push(ProbeAttempt {
                    attempt_number,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: Some(whole_ms(elapsed)),
                    response_code: None,
                    is_online: false,
                    failure_cause: Some(failure.cause.clone()),
                });
                if can_retry(attempt_number, retries) {
                    tokio::time::sleep(RETRY_PAUSE).await;
                    attempt_number += 1;
                    continue;
                }
                return PortMonitorOutcome {
                    is_online: false,
                    is_timeout: failure.is_timeout_of(also),
                    response_time_in_ms: None,
                    port_timings: None,
                    failure_cause: failure.cause,
                    request_failed_details: Some(RequestFailedDetails {
                        failed_phase: failure.phase,
                        error_code: failure.error_code,
                        error_description: failure.meaning.to_string(),
                        raw_error_message: failure.raw_error_message,
                    }),
                    probe_attempts: attempts,
                    total_attempts: attempt_number,
                };
            }
        }
    }
}

// ---------------------------------------------------------------------------
// NtpMonitor (RFC 4330 / RFC 5905 48-byte SNTP v4 packet codec + UDP client)
// ---------------------------------------------------------------------------

/// Errors decoding or validating an NTP reply packet.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum NtpError {
    /// Datagram shorter than 48 bytes.
    #[error("NTP packet shorter than 48 bytes ({0} bytes)")]
    TooShort(usize),
    /// Packet mode was not Server (4).
    #[error("unexpected NTP mode {0} (expected server mode 4)")]
    UnexpectedMode(u8),
    /// NTP version out of supported range `1..=4`.
    #[error("unsupported NTP version {0}")]
    UnsupportedVersion(u8),
    /// Origin timestamp did not match client transmit nonce (stale or spoofed packet).
    #[error("NTP origin timestamp mismatch")]
    OriginMismatch,
}

/// Decoded raw fields of an NTP server reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NtpPacket {
    /// 2-bit leap indicator (`0..=3`).
    pub leap_indicator: NtpLeapIndicator,
    /// 3-bit NTP version (`1..=4`).
    pub version: u8,
    /// 3-bit mode (`4` for server reply).
    pub mode: u8,
    /// Stratum (`0` KoD, `1..=15` synced, `16` unsynced).
    pub stratum: u8,
    /// Signed log2 poll exponent.
    pub poll: i8,
    /// Signed log2 precision exponent.
    pub precision: i8,
    /// Raw 32-bit signed short-format root delay.
    pub root_delay_raw: u32,
    /// Raw 32-bit unsigned short-format root dispersion.
    pub root_dispersion_raw: u32,
    /// 4-byte reference identifier.
    pub reference_id: [u8; 4],
    /// 64-bit reference timestamp.
    pub reference_timestamp: [u8; 8],
    /// 64-bit origin timestamp (must echo client transmit nonce).
    pub origin_timestamp: [u8; 8],
    /// 64-bit server receive timestamp (T2).
    pub receive_timestamp: [u8; 8],
    /// 64-bit server transmit timestamp (T3).
    pub transmit_timestamp: [u8; 8],
}

impl NtpPacket {
    /// Encodes a 48-byte SNTP v4 client request carrying `transmit_nonce` at bytes `40..48`.
    pub fn build_client_request(transmit_nonce: [u8; 8]) -> [u8; NTP_PACKET_LENGTH] {
        let mut buf = [0u8; NTP_PACKET_LENGTH];
        buf[0] = (NTP_CLIENT_VERSION << 3) | NTP_MODE_CLIENT;
        buf[40..48].copy_from_slice(&transmit_nonce);
        buf
    }

    /// Generates a non-zero random 64-bit transmit nonce (RFC 5905 / data minimization).
    pub fn random_transmit_nonce() -> [u8; 8] {
        rand::thread_rng().gen_range(1..=u64::MAX).to_be_bytes()
    }

    /// Parses and validates an NTP server reply against `expected_nonce`.
    pub fn parse_server_reply(packet: &[u8], expected_nonce: &[u8; 8]) -> Result<Self, NtpError> {
        if packet.len() < NTP_PACKET_LENGTH {
            return Err(NtpError::TooShort(packet.len()));
        }
        let first = packet[0];
        let leap_indicator = NtpLeapIndicator::from_bits(first >> 6);
        let version = (first >> 3) & 0x07;
        let mode = first & 0x07;

        if mode != NTP_MODE_SERVER {
            return Err(NtpError::UnexpectedMode(mode));
        }
        if !(1..=NTP_CLIENT_VERSION).contains(&version) {
            return Err(NtpError::UnsupportedVersion(version));
        }

        let mut origin = [0u8; 8];
        origin.copy_from_slice(&packet[24..32]);
        if &origin != expected_nonce {
            return Err(NtpError::OriginMismatch);
        }

        let mut reference_id = [0u8; 4];
        reference_id.copy_from_slice(&packet[12..16]);
        let mut reference_timestamp = [0u8; 8];
        reference_timestamp.copy_from_slice(&packet[16..24]);
        let mut receive_timestamp = [0u8; 8];
        receive_timestamp.copy_from_slice(&packet[32..40]);
        let mut transmit_timestamp = [0u8; 8];
        transmit_timestamp.copy_from_slice(&packet[40..48]);

        Ok(Self {
            leap_indicator,
            version,
            mode,
            stratum: packet[1],
            poll: packet[2] as i8,
            precision: packet[3] as i8,
            root_delay_raw: u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]),
            root_dispersion_raw: u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]),
            reference_id,
            reference_timestamp,
            origin_timestamp: origin,
            receive_timestamp,
            transmit_timestamp,
        })
    }

    /// Encodes a Unix timestamp in milliseconds as an 8-byte RFC 5905 NTP timestamp.
    pub fn unix_ms_to_ntp_timestamp(unix_ms: i64) -> [u8; 8] {
        let total_secs = unix_ms.div_euclid(1000) + NTP_TO_UNIX_EPOCH_SECONDS;
        let rem_ms = unix_ms.rem_euclid(1000) as u64;
        let secs_u32 = total_secs as u32;
        let frac_u32 = ((rem_ms << 32) / 1000) as u32;
        let mut out = [0u8; 8];
        out[0..4].copy_from_slice(&secs_u32.to_be_bytes());
        out[4..8].copy_from_slice(&frac_u32.to_be_bytes());
        out
    }

    /// Decodes an 8-byte NTP timestamp into Unix milliseconds (era 0 for 1968–2036, era 1 for 2036–2104).
    pub fn ntp_timestamp_to_unix_ms(ts: &[u8; 8]) -> Option<f64> {
        if *ts == [0u8; 8] {
            return None;
        }
        let secs = u32::from_be_bytes([ts[0], ts[1], ts[2], ts[3]]);
        let frac = u32::from_be_bytes([ts[4], ts[5], ts[6], ts[7]]);
        let ntp_secs = if (secs & 0x8000_0000) != 0 {
            i64::from(secs)
        } else {
            i64::from(secs) + (1i64 << 32)
        };
        let unix_secs = ntp_secs - NTP_TO_UNIX_EPOCH_SECONDS;
        let frac_ms = (f64::from(frac) / 4_294_967_296.0) * 1000.0;
        Some((unix_secs as f64) * 1000.0 + frac_ms)
    }
}

/// Client-side timing and endpoint context for [`NtpPacket::evaluate`].
#[derive(Debug, Clone)]
pub struct NtpEvaluationContext<'a> {
    pub expected_nonce: &'a [u8; 8],
    pub t1_unix_ms: f64,
    pub t4_unix_ms: f64,
    pub response_time_in_ms: f64,
    pub server_address: String,
    pub port: u16,
    pub dns_lookup_in_ms: Option<f64>,
}

impl NtpPacket {
    /// Evaluates clock offset, round-trip delay, reference ID, and synchronization status.
    pub fn evaluate(&self, ctx: NtpEvaluationContext<'_>) -> NtpMonitorResponse {
        let NtpEvaluationContext {
            expected_nonce,
            t1_unix_ms,
            t4_unix_ms,
            response_time_in_ms,
            server_address,
            port,
            dns_lookup_in_ms,
        } = ctx;
        let kiss_code = if self.stratum == 0 {
            Some(
                self.reference_id
                    .iter()
                    .filter(|b| b.is_ascii_graphic())
                    .map(|&b| b as char)
                    .collect::<String>(),
            )
        } else {
            None
        };

        let reference_id_str = if self.stratum <= 1 {
            self.reference_id
                .iter()
                .take_while(|&&b| b != 0)
                .filter(|b| b.is_ascii_graphic())
                .map(|&b| b as char)
                .collect::<String>()
        } else {
            format!(
                "{}.{}.{}.{}",
                self.reference_id[0],
                self.reference_id[1],
                self.reference_id[2],
                self.reference_id[3]
            )
        };

        let t2 = Self::ntp_timestamp_to_unix_ms(&self.receive_timestamp);
        let t3 = Self::ntp_timestamp_to_unix_ms(&self.transmit_timestamp);
        let has_usable_time = t2.is_some()
            && t3.is_some()
            && self.receive_timestamp != *expected_nonce
            && self.transmit_timestamp != *expected_nonce;

        let (clock_offset_in_ms, round_trip_delay_in_ms, server_time) =
            if let (true, Some(t2_ms), Some(t3_ms)) = (has_usable_time, t2, t3) {
                let offset = ((t2_ms - t1_unix_ms) + (t3_ms - t4_unix_ms)) / 2.0;
                let delay = (t4_unix_ms - t1_unix_ms) - (t3_ms - t2_ms);
                let srv_iso = DateTime::<Utc>::from_timestamp_millis(t3_ms.round() as i64)
                    .map(|d| d.to_rfc3339_opts(SecondsFormat::Millis, true));
                (Some(offset), Some(delay), srv_iso)
            } else {
                (None, None, None)
            };

        let reference_time = Self::ntp_timestamp_to_unix_ms(&self.reference_timestamp)
            .and_then(|ms| DateTime::<Utc>::from_timestamp_millis(ms.round() as i64))
            .map(|d| d.to_rfc3339_opts(SecondsFormat::Millis, true));

        let is_synchronized = (1..=15).contains(&self.stratum)
            && self.leap_indicator != NtpLeapIndicator::Unsynchronized
            && has_usable_time;

        let root_delay_in_ms = if self.stratum > 0 {
            Some((f64::from(self.root_delay_raw) / 65536.0) * 1000.0)
        } else {
            None
        };
        let root_dispersion_in_ms = if self.stratum > 0 {
            Some((f64::from(self.root_dispersion_raw) / 65536.0) * 1000.0)
        } else {
            None
        };

        NtpMonitorResponse {
            is_online: true,
            is_synchronized,
            response_time_in_ms,
            failure_cause: String::new(),
            is_timeout: Some(false),
            request_failed_details: None,
            server_address: Some(server_address),
            port: Some(port),
            dns_lookup_in_ms,
            version: Some(self.version),
            leap_indicator: Some(self.leap_indicator),
            stratum: Some(self.stratum),
            kiss_code,
            reference_id: Some(reference_id_str),
            poll_interval_in_seconds: Some(2f64.powi(i32::from(self.poll))),
            precision_in_ms: Some(2f64.powi(i32::from(self.precision)) * 1000.0),
            root_delay_in_ms,
            root_dispersion_in_ms,
            reference_time,
            server_time,
            clock_offset_in_ms,
            round_trip_delay_in_ms,
            probe_attempts: None,
            total_attempts: Some(1),
        }
    }
}

/// Checks the NTP server at `host:port`, its name resolved through `resolver`, as the TS probe's
/// `NtpMonitor.query` does: a server that does not answer is asked again a second later,
/// `retries` times; one that still does not answer is reported with the number of attempts,
/// unless `online_check` says this probe itself is offline (`canProbeMonitorPortMonitors`),
/// when nothing is reported.
pub(crate) async fn query_ntp(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
    online_check: Option<&OnlineCheck>,
) -> Option<NtpMonitorResponse> {
    let mut attempts: Vec<ProbeAttempt> = Vec::new();
    loop {
        let attempt_number = attempts.len() as u32 + 1;
        let attempted_at = Utc::now();
        let started = Instant::now();
        let mut response = check_ntp_with(resolver, host, port, timeout).await;
        attempts.push(ProbeAttempt {
            attempt_number,
            attempted_at,
            response_received_at: Utc::now(),
            response_time_in_ms: Some(if response.is_online {
                response.response_time_in_ms
            } else {
                (started.elapsed().as_secs_f64() * 1_000_000.0).round() / 1000.0
            }),
            response_code: None,
            is_online: response.is_online,
            failure_cause: (!response.is_online).then(|| response.failure_cause.clone()),
        });
        if !response.is_online {
            if can_retry(attempt_number, retries) {
                tokio::time::sleep(RETRY_PAUSE).await;
                continue;
            }
            // A probe that lost its own network fails every check at once: nothing is
            // reported rather than the time server blamed for it.
            if let Some(online_check) = online_check {
                if !online_check.can_probe_port_monitors().await {
                    return None;
                }
            }
            // `withAttemptCount`: the attempts are counted from two on.
            if attempt_number > 1 {
                response.failure_cause =
                    format!("{} Tried {attempt_number} times.", response.failure_cause);
            }
            response.port = Some(port);
        }
        response.total_attempts = Some(attempt_number);
        response.probe_attempts = Some(attempts);
        return Some(response);
    }
}

/// One SNTP exchange with `host:port`, resolving `host` through `resolver`.
async fn check_ntp_with(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    timeout: Duration,
) -> NtpMonitorResponse {
    let exchange = ntp_exchange(resolver, host, port, timeout);
    match unreadable::attempt("The time server", exchange).await {
        Ok(response) => response,
        Err(failure) => ntp_error_response(
            failure.cause,
            failure.is_timeout,
            failure.phase,
            failure.error_code,
            failure.raw_error_message,
        ),
    }
}

/// Why an SNTP exchange failed (reported through [`ntp_error_response`]).
struct NtpFailure {
    cause: String,
    is_timeout: bool,
    phase: RequestFailedPhase,
    error_code: Option<String>,
    raw_error_message: Option<String>,
    /// The request could not leave this probe (`EADDRNOTAVAIL`, `EAFNOSUPPORT`,
    /// `ENETUNREACH`): the only failure the TS `NtpMonitor` tries another address after.
    could_not_send: bool,
}

impl From<Unreadable> for NtpFailure {
    fn from(unreadable: Unreadable) -> Self {
        Self::new(unreadable.to_string(), false, RequestFailedPhase::Unknown)
    }
}

impl NtpFailure {
    fn new(cause: String, is_timeout: bool, phase: RequestFailedPhase) -> Self {
        let error_code = is_timeout.then(|| "ETIMEDOUT".to_string());
        let raw_error_message = Some(cause.clone());
        Self {
            cause,
            is_timeout,
            phase,
            error_code,
            raw_error_message,
            could_not_send: false,
        }
    }
}

/// `EAFNOSUPPORT`, which `std::io::ErrorKind` has no kind for.
#[cfg(target_os = "linux")]
const EAFNOSUPPORT: i32 = 97;
/// `EAFNOSUPPORT`, which `std::io::ErrorKind` has no kind for.
#[cfg(not(target_os = "linux"))]
const EAFNOSUPPORT: i32 = 47;

/// Whether `error` means the request could not leave this probe rather than that the
/// server did not take it: the TS `NtpMonitor`'s `PROBE_SIDE_ERROR_CODES`.
fn could_not_send(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::NetworkUnreachable
    ) || error.raw_os_error() == Some(EAFNOSUPPORT)
}

/// The addresses an NTP request goes to, in order, as the TS `NtpMonitor.getCandidates`
/// picks them: the resolver's first, then the first of the other family, if there is one.
fn ntp_candidates(addrs: &[SocketAddr]) -> Vec<SocketAddr> {
    let Some(first) = addrs.first() else {
        return Vec::new();
    };
    let other_family = addrs.iter().find(|addr| addr.is_ipv4() != first.is_ipv4());
    std::iter::once(*first)
        .chain(other_family.copied())
        .collect()
}

/// Formats a timeout in seconds matching Node's `writeProbeSeconds` in `ProbeFailureCauses.ts`
/// (`"1 second"`, `"2.5 seconds"`, `"5 seconds"`).
pub(crate) fn write_probe_seconds(timeout: Duration) -> String {
    let ms = timeout.as_secs_f64() * 1000.0;
    let tenths = ((ms / 100.0) + 0.5).floor() as u64;
    let whole = tenths / 10;
    let frac = tenths % 10;
    if tenths == 10 {
        "1 second".to_string()
    } else if frac == 0 {
        format!("{whole} seconds")
    } else {
        format!("{whole}.{frac} seconds")
    }
}

/// Formats `host` and `port` matching Node's `HostAddressUtil.formatHostAndPort`
/// (IPv6 literals get brackets).
fn format_host_and_port(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Builds Node's `NtpNoReply` or `NtpNoReplyIgnoredPackets` failure cause.
fn ntp_no_reply_cause(target: &str, timeout: Duration, ignored_replies: &[String]) -> String {
    let seconds = write_probe_seconds(timeout);
    match ignored_replies {
        [] => format!("No NTP reply from {target} within {seconds}."),
        [first] => format!(
            "No NTP reply from {target} within {seconds}. The probe ignored a packet that did not answer its request: {first}."
        ),
        [first, ..] => format!(
            "No NTP reply from {target} within {seconds}. The probe ignored {} packets that did not answer its request: {first}.",
            ignored_replies.len()
        ),
    }
}

/// Asks `candidates` in turn until `deadline`, as the TS `NtpMonitor.exchange` does: the next
/// one only when the request could not even leave this probe for the one before. A missing
/// reply, a refusal or a bad answer ends the attempt.
async fn first_answer<T, F, Fut>(
    host: &str,
    port: u16,
    full_timeout: Duration,
    candidates: &[SocketAddr],
    deadline: tokio::time::Instant,
    mut exchange: F,
) -> Result<T, NtpFailure>
where
    F: FnMut(SocketAddr) -> Fut,
    Fut: std::future::Future<Output = Result<T, NtpFailure>>,
{
    let mut last_failure = None;
    for &candidate in candidates {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        match exchange(candidate).await {
            Ok(answer) => return Ok(answer),
            Err(failure) if failure.could_not_send => last_failure = Some(failure),
            Err(failure) => return Err(failure),
        }
    }
    let target = format_host_and_port(host, port);
    Err(last_failure.unwrap_or_else(|| {
        NtpFailure::new(
            ntp_no_reply_cause(&target, full_timeout, &[]),
            true,
            RequestFailedPhase::RequestTimeout,
        )
    }))
}

/// Resolves `host` and runs one SNTP exchange; the lookup and the exchange share `timeout`.
async fn ntp_exchange(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<NtpMonitorResponse, NtpFailure> {
    let started = Instant::now();
    let deadline = tokio::time::Instant::now() + timeout;
    let (addrs, dns_ms) = if let Ok(ip) = host.parse::<IpAddr>() {
        (vec![SocketAddr::new(ip, port)], None)
    } else {
        match tokio::time::timeout_at(deadline, resolver.lookup(host, port)).await {
            Ok(Ok(addrs)) => (addrs, Some(started.elapsed().as_secs_f64() * 1000.0)),
            Ok(Err(e)) => {
                let raw = e.to_string();
                let mut f = NtpFailure::new(
                    format!("DNS resolution failed for '{host}': {raw}"),
                    false,
                    RequestFailedPhase::DnsResolution,
                );
                f.error_code = io_error_code(&e).or_else(|| Some("ENOTFOUND".to_string()));
                f.raw_error_message = Some(raw);
                return Err(f);
            }
            Err(_) => {
                return Err(NtpFailure::new(
                    format!(
                        "Looking up {host} did not finish within {}.",
                        write_probe_seconds(timeout)
                    ),
                    true,
                    RequestFailedPhase::DnsResolution,
                ));
            }
        }
    };
    let candidates = ntp_candidates(&addrs);
    if candidates.is_empty() {
        let mut f = NtpFailure::new(
            format!("DNS returned no addresses for '{host}'"),
            false,
            RequestFailedPhase::DnsResolution,
        );
        f.error_code = Some("ENOTFOUND".to_string());
        return Err(f);
    }
    let target_label = format_host_and_port(host, port);
    first_answer(host, port, timeout, &candidates, deadline, |target| {
        ntp_exchange_with(host, target, &target_label, timeout, deadline, dns_ms)
    })
    .await
}

/// One SNTP exchange with `target` until `deadline`, on a connected UDP socket as in the TS
/// `NtpMonitor`: the kernel then delivers only the server's datagrams, and reports an ICMP
/// port unreachable as a refusal instead of leaving the check to wait out its time.
async fn ntp_exchange_with(
    host: &str,
    target: SocketAddr,
    target_label: &str,
    full_timeout: Duration,
    deadline: tokio::time::Instant,
    dns_ms: Option<f64>,
) -> Result<NtpMonitorResponse, NtpFailure> {
    let socket = UdpSocket::bind(wildcard_bind_addr(target))
        .await
        .map_err(ntp_socket_error(host, "bind", target))?;
    socket
        .connect(target)
        .await
        .map_err(ntp_socket_error(host, "connect", target))?;

    let nonce = NtpPacket::random_transmit_nonce();
    let req_bytes = NtpPacket::build_client_request(nonce);
    let t1_ms = Utc::now().timestamp_millis() as f64;
    let send_start = Instant::now();

    socket
        .send(&req_bytes)
        .await
        .map_err(ntp_socket_error(host, "send", target))?;

    let mut recv_buf = [0u8; 256];
    let mut ignored_replies: Vec<String> = Vec::new();
    loop {
        let len = tokio::time::timeout_at(deadline, socket.recv(&mut recv_buf))
            .await
            .map_err(|_| {
                NtpFailure::new(
                    ntp_no_reply_cause(target_label, full_timeout, &ignored_replies),
                    true,
                    RequestFailedPhase::RequestTimeout,
                )
            })?
            .map_err(ntp_socket_error(host, "recv", target))?;
        let t4_ms = Utc::now().timestamp_millis() as f64;
        let rtt_ms = send_start.elapsed().as_secs_f64() * 1000.0;
        match NtpPacket::parse_server_reply(&recv_buf[..len], &nonce) {
            Ok(reply) => {
                return Ok(reply.evaluate(NtpEvaluationContext {
                    expected_nonce: &nonce,
                    t1_unix_ms: t1_ms,
                    t4_unix_ms: t4_ms,
                    response_time_in_ms: rtt_ms,
                    server_address: target.ip().to_string(),
                    port: target.port(),
                    dns_lookup_in_ms: dns_ms,
                }));
            }
            Err(reason) => {
                // Not this request's reply: keep waiting for the real one until the deadline.
                ignored_replies.push(reason.to_string());
            }
        }
    }
}

/// Maps a UDP socket error during `step` (`bind`, `connect`, `send`, `recv`) with `target` to
/// an NTP failure.
fn ntp_socket_error(
    host: &str,
    step: &'static str,
    target: SocketAddr,
) -> impl FnOnce(std::io::Error) -> NtpFailure {
    let host_owned = host.to_string();
    move |e| {
        let raw = e.to_string();
        let error_code = io_error_code(&e);
        let cause = if e.kind() == std::io::ErrorKind::ConnectionRefused {
            format!(
                "{target} refused the request: nothing is listening for NTP on UDP port {} there (ICMP port unreachable)",
                target.port()
            )
        } else if let Some(probe_side) =
            describe_probe_network_failure(&host_owned, &e, Some(target), false)
        {
            probe_side
        } else {
            format!("UDP {step} failed: {raw}")
        };
        NtpFailure {
            could_not_send: could_not_send(&e),
            error_code,
            raw_error_message: Some(raw),
            ..NtpFailure::new(cause, false, RequestFailedPhase::NetworkError)
        }
    }
}

fn ntp_error_response(
    cause: String,
    is_timeout: bool,
    phase: RequestFailedPhase,
    error_code: Option<String>,
    raw_error_message: Option<String>,
) -> NtpMonitorResponse {
    NtpMonitorResponse {
        is_online: false,
        is_synchronized: false,
        response_time_in_ms: 0.0,
        failure_cause: cause.clone(),
        is_timeout: Some(is_timeout),
        request_failed_details: Some(RequestFailedDetails {
            failed_phase: phase,
            error_code,
            error_description: cause,
            raw_error_message,
        }),
        server_address: None,
        port: None,
        dns_lookup_in_ms: None,
        version: None,
        leap_indicator: None,
        stratum: None,
        kiss_code: None,
        reference_id: None,
        poll_interval_in_seconds: None,
        precision_in_ms: None,
        root_delay_in_ms: None,
        root_dispersion_in_ms: None,
        reference_time: None,
        server_time: None,
        clock_offset_in_ms: None,
        round_trip_delay_in_ms: None,
        probe_attempts: None,
        total_attempts: Some(1),
    }
}

// ---------------------------------------------------------------------------
// NetworkPathMonitor (bounded concurrent DNS + traceroute diagnostics)
// ---------------------------------------------------------------------------

/// Bounded concurrent DNS + traceroute path diagnostics runner.
#[derive(Debug, Clone)]
pub struct NetworkPathMonitor {
    concurrency_sem: Arc<Semaphore>,
    max_concurrent_traces: usize,
    traceroute_program: PathBuf,
}

impl NetworkPathMonitor {
    /// Creates a new `NetworkPathMonitor` bounded to `max_concurrent_traces`.
    pub fn new(max_concurrent_traces: usize) -> Self {
        let cap = max_concurrent_traces.max(1);
        Self {
            concurrency_sem: Arc::new(Semaphore::new(cap)),
            max_concurrent_traces: cap,
            traceroute_program: PathBuf::from(TRACEROUTE_PROGRAM),
        }
    }

    /// Overrides the traceroute binary path (used in tests).
    #[cfg(test)]
    pub(crate) fn with_traceroute_program(mut self, program: PathBuf) -> Self {
        self.traceroute_program = program;
        self
    }

    /// Runs a bounded path diagnostic against already-validated, pinned IP addresses without
    /// performing any DNS lookup (closing TOCTOU DNS-rebinding SSRF on failed checks and
    /// on-demand diagnostics).
    pub async fn diagnose_pinned(
        &self,
        destination: &str,
        pinned_ips: &[IpAddr],
        run_traceroute: bool,
        timeout: Duration,
    ) -> NetworkPathTrace {
        self.diagnose_pinned_with(
            &self.traceroute_program,
            destination,
            pinned_ips,
            run_traceroute,
            timeout,
        )
        .await
    }

    async fn diagnose_pinned_with(
        &self,
        traceroute: &Path,
        destination: &str,
        pinned_ips: &[IpAddr],
        run_traceroute: bool,
        timeout: Duration,
    ) -> NetworkPathTrace {
        let _permit = if run_traceroute {
            match self.concurrency_sem.try_acquire() {
                Ok(p) => Some(p),
                Err(_) => {
                    ou_runtime::app_metrics::probe::TRACEROUTE_SKIPPED_COUNT.add(1.0, &[]);
                    return NetworkPathTrace {
                        dns_lookup: None,
                        trace_route: Some(TraceRoute {
                            hops: Vec::new(),
                            destination_address: destination.to_string(),
                            destination_host_name: None,
                            is_complete: false,
                            total_hops: 0,
                            failed_hop: None,
                            failure_message: Some(format!(
                                "Network path trace skipped: probe reached its limit of {} concurrent traceroutes.",
                                self.max_concurrent_traces
                            )),
                        }),
                        timestamp: Utc::now(),
                    };
                }
            }
        } else {
            self.concurrency_sem.acquire().await.ok()
        };

        // Order IPv4 before IPv6 (matching Debian traceroute DEFAULT_AF) and deduplicate.
        let (ipv4, ipv6): (Vec<IpAddr>, Vec<IpAddr>) =
            pinned_ips.iter().copied().partition(IpAddr::is_ipv4);
        let mut ips: Vec<String> = Vec::new();
        for ip in ipv4.into_iter().chain(ipv6) {
            let s = ip.to_string();
            if !ips.contains(&s) {
                ips.push(s);
            }
        }

        let dns_lookup = DnsLookupResult {
            host_name: destination.to_string(),
            is_success: !ips.is_empty(),
            error_message: if ips.is_empty() {
                Some("No permitted target addresses available".to_string())
            } else {
                None
            },
            resolved_addresses: ips,
            resolved_in_ms: 0.0,
        };

        let trace_route = match dns_lookup.resolved_addresses.first() {
            Some(dest_ip) if run_traceroute => {
                let out = tokio::time::timeout(
                    timeout,
                    tokio::process::Command::new(traceroute)
                        .arg("-n")
                        .arg("-m")
                        .arg("15")
                        .arg("-w")
                        .arg("1")
                        .arg(dest_ip)
                        .kill_on_drop(true)
                        .output(),
                )
                .await;
                match out {
                    Ok(Ok(cmd_out)) => Some(parse_traceroute_output(
                        &String::from_utf8_lossy(&cmd_out.stdout),
                        dest_ip,
                        Some(destination.to_string()),
                    )),
                    _ => None,
                }
            }
            _ => None,
        };

        NetworkPathTrace {
            dns_lookup: Some(dns_lookup),
            trace_route,
            timestamp: Utc::now(),
        }
    }

    /// Looks `destination` up through `resolver` and, if asked, runs a traceroute to its address.
    pub(crate) async fn diagnose(
        &self,
        resolver: &dyn HostResolver,
        destination: &str,
        run_traceroute: bool,
        timeout: Duration,
    ) -> NetworkPathTrace {
        self.diagnose_with(
            resolver,
            &self.traceroute_program,
            destination,
            run_traceroute,
            timeout,
        )
        .await
    }

    /// [`Self::diagnose`] running `traceroute` as traceroute.
    async fn diagnose_with(
        &self,
        resolver: &dyn HostResolver,
        traceroute: &Path,
        destination: &str,
        run_traceroute: bool,
        timeout: Duration,
    ) -> NetworkPathTrace {
        let _permit = if run_traceroute {
            match self.concurrency_sem.try_acquire() {
                Ok(p) => Some(p),
                Err(_) => {
                    ou_runtime::app_metrics::probe::TRACEROUTE_SKIPPED_COUNT.add(1.0, &[]);
                    return NetworkPathTrace {
                        dns_lookup: None,
                        trace_route: Some(TraceRoute {
                            hops: Vec::new(),
                            destination_address: destination.to_string(),
                            destination_host_name: None,
                            is_complete: false,
                            total_hops: 0,
                            failed_hop: None,
                            failure_message: Some(format!(
                                "Network path trace skipped: probe reached its limit of {} concurrent traceroutes.",
                                self.max_concurrent_traces
                            )),
                        }),
                        timestamp: Utc::now(),
                    };
                }
            }
        } else {
            self.concurrency_sem.acquire().await.ok()
        };
        let dns_start = Instant::now();
        let dns_lookup = if let Ok(ip) = destination.parse::<IpAddr>() {
            DnsLookupResult {
                host_name: destination.to_string(),
                resolved_addresses: vec![ip.to_string()],
                resolved_in_ms: 0.0,
                is_success: true,
                error_message: None,
            }
        } else {
            match tokio::time::timeout(timeout, resolver.lookup(destination, 80)).await {
                Ok(Ok(addrs)) => {
                    // The TS probe lists a name's A records, then its AAAA records, and hands
                    // the name to traceroute, which traces an IPv4 address when there is one
                    // (DEFAULT_AF in Debian's traceroute): the first address listed here.
                    let (ipv4, ipv6): (Vec<SocketAddr>, Vec<SocketAddr>) =
                        addrs.into_iter().partition(SocketAddr::is_ipv4);
                    let mut ips: Vec<String> = Vec::new();
                    for sa in ipv4.into_iter().chain(ipv6) {
                        let s = sa.ip().to_string();
                        if !ips.contains(&s) {
                            ips.push(s);
                        }
                    }
                    DnsLookupResult {
                        host_name: destination.to_string(),
                        is_success: !ips.is_empty(),
                        error_message: if ips.is_empty() {
                            Some("DNS returned no addresses".to_string())
                        } else {
                            None
                        },
                        resolved_addresses: ips,
                        resolved_in_ms: dns_start.elapsed().as_secs_f64() * 1000.0,
                    }
                }
                Ok(Err(e)) => DnsLookupResult {
                    host_name: destination.to_string(),
                    resolved_addresses: Vec::new(),
                    resolved_in_ms: dns_start.elapsed().as_secs_f64() * 1000.0,
                    is_success: false,
                    error_message: Some(e.to_string()),
                },
                Err(_) => DnsLookupResult {
                    host_name: destination.to_string(),
                    resolved_addresses: Vec::new(),
                    resolved_in_ms: dns_start.elapsed().as_secs_f64() * 1000.0,
                    is_success: false,
                    error_message: Some("DNS lookup timed out".to_string()),
                },
            }
        };

        // A successful lookup always has at least one address to trace.
        let trace_route = match dns_lookup.resolved_addresses.first() {
            Some(dest_ip) if run_traceroute => {
                let out = tokio::time::timeout(
                    timeout,
                    tokio::process::Command::new(traceroute)
                        .arg("-n")
                        .arg("-m")
                        .arg("15")
                        .arg("-w")
                        .arg("1")
                        .arg(dest_ip)
                        .kill_on_drop(true)
                        .output(),
                )
                .await;
                match out {
                    Ok(Ok(cmd_out)) => Some(parse_traceroute_output(
                        &String::from_utf8_lossy(&cmd_out.stdout),
                        dest_ip,
                        Some(destination.to_string()),
                    )),
                    _ => None,
                }
            }
            _ => None,
        };

        NetworkPathTrace {
            dns_lookup: Some(dns_lookup),
            trace_route,
            timestamp: Utc::now(),
        }
    }
}

/// Redacts non-public intermediate traceroute hop addresses when private networks are
/// disallowed (e.g. on global probes), preventing internal VPC/Kubernetes network topology
/// disclosure while preserving hop timing and public hops.
pub(crate) fn sanitize_trace_route_hops(trace: &mut TraceRoute, policy: &SsrfPolicy) {
    if policy.allow_private_networks {
        return;
    }
    for hop in &mut trace.hops {
        let Some(ref raw_addr) = hop.address else {
            continue;
        };
        let Ok(ip) = raw_addr.parse::<IpAddr>() else {
            continue;
        };
        let allowlisted = policy.allowlist.iter().any(|entry| entry.matches_ip(ip));
        if !allowlisted && classify_ip(ip) != AddressTier::Public {
            hop.address = None;
            hop.host_name = None;
        }
    }
}

/// Parses standard numeric `traceroute -n` output into a structured `TraceRoute`.
pub fn parse_traceroute_output(
    stdout: &str,
    destination_address: &str,
    destination_host_name: Option<String>,
) -> TraceRoute {
    let mut hops = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("traceroute") {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        let Some(hop_num) = tokens.first().and_then(|t| t.parse::<u32>().ok()) else {
            continue;
        };
        let rest = &tokens[1..];
        if rest.is_empty() || rest.iter().all(|&t| t == "*") {
            hops.push(TraceRouteHop {
                hop_number: hop_num,
                address: None,
                host_name: None,
                round_trip_time_in_ms: None,
                is_timeout: true,
            });
            continue;
        }
        let addr = rest
            .iter()
            .find(|&&t| t.parse::<IpAddr>().is_ok())
            .map(|s| (*s).to_string());
        let rtt = rest.windows(2).find_map(|w| {
            if w[1].eq_ignore_ascii_case("ms") {
                w[0].parse::<f64>().ok()
            } else {
                None
            }
        });
        hops.push(TraceRouteHop {
            hop_number: hop_num,
            address: addr,
            host_name: None,
            round_trip_time_in_ms: rtt,
            is_timeout: false,
        });
    }

    let is_complete = hops
        .iter()
        .any(|h| h.address.as_deref() == Some(destination_address));
    let failed_hop = if is_complete {
        None
    } else {
        hops.iter()
            .rev()
            .find(|h| h.is_timeout)
            .map(|h| h.hop_number)
    };
    let failure_message = if is_complete {
        None
    } else {
        Some(format!("traceroute did not reach {destination_address}"))
    };

    TraceRoute {
        total_hops: hops.len(),
        hops,
        destination_address: destination_address.to_string(),
        destination_host_name,
        is_complete,
        failed_hop,
        failure_message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        hanging_script_fifo, joined, read_until_script_exits, saturated_listener, write_script,
        FakeResolver, HANGING_SCRIPT,
    };
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    #[test]
    fn udp_clients_bind_a_wildcard_socket_of_the_peer_family() -> TestResult {
        assert_eq!(
            wildcard_bind_addr("192.0.2.53:53".parse()?),
            "0.0.0.0:0".parse::<SocketAddr>()?
        );
        assert_eq!(
            wildcard_bind_addr("[2001:db8::53]:53".parse()?),
            "[::]:0".parse::<SocketAddr>()?
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_traceroute_past_the_probes_limit_is_skipped_and_counted() -> TestResult {
        let paths = NetworkPathMonitor::new(1);
        let _running = paths.concurrency_sem.try_acquire()?;
        let trace = paths
            .diagnose(&SystemResolver, "127.0.0.1", true, Duration::from_secs(1))
            .await;
        let failure = trace.trace_route.and_then(|route| route.failure_message);
        assert!(
            failure
                .as_deref()
                .is_some_and(|message| message.contains("limit of 1")),
            "{failure:?}"
        );
        assert_eq!(
            ou_runtime::app_metrics::probe::TRACEROUTE_SKIPPED_COUNT.sum_of(&[]),
            1.0
        );
        Ok(())
    }

    #[tokio::test]
    async fn system_resolver_returns_ip_literals_with_the_port() -> TestResult {
        assert_eq!(
            SystemResolver.lookup("127.0.0.1", 8080).await?,
            vec![SocketAddr::from(([127, 0, 0, 1], 8080))]
        );
        Ok(())
    }

    // -- PortMonitor ---------------------------------------------------------------------

    /// A port on `ip` that nothing listens on (the kernel just handed it out and took it back).
    async fn closed_port(ip: IpAddr) -> std::io::Result<u16> {
        let listener = TcpListener::bind(SocketAddr::new(ip, 0)).await?;
        Ok(listener.local_addr()?.port())
    }

    #[test]
    fn connection_order_alternates_families_from_the_first_answer() -> TestResult {
        let parsed: Result<Vec<SocketAddr>, _> = [
            "[2001:db8::1]:443",
            "[2001:db8::2]:443",
            "192.0.2.1:443",
            "192.0.2.1:443",
            "[2001:db8::1]:443",
            "192.0.2.2:443",
            "192.0.2.3:443",
        ]
        .iter()
        .map(|addr| addr.parse())
        .collect();
        let addrs = parsed?;
        let order: Vec<String> = connection_order(&addrs)
            .iter()
            .map(ToString::to_string)
            .collect();
        // Node: each address once, families taking turns, IPv6 first because it came first.
        assert_eq!(
            order,
            [
                "[2001:db8::1]:443",
                "192.0.2.1:443",
                "[2001:db8::2]:443",
                "192.0.2.2:443",
                "192.0.2.3:443"
            ]
        );
        assert_eq!(connection_order(&addrs[2..4]), vec![addrs[2]]);
        assert!(connection_order(&[]).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn check_port_reports_open_ports_with_timings() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let ok = check_port("127.0.0.1", port, Duration::from_secs(5), 1).await;
        assert!(ok.is_online, "{}", ok.failure_cause);
        assert!(!ok.is_timeout);
        assert_eq!(ok.total_attempts, 1);
        let timings = ok.port_timings.ok_or("missing port timings")?;
        // IP literals skip DNS.
        assert_eq!(timings.dns_lookup_in_ms, None);
        assert!(timings.tcp_connect_in_ms.is_some());
        assert_eq!(ok.response_time_in_ms, timings.total_connection_in_ms);
        assert_eq!(ok.probe_attempts.len(), 1);
        assert!(ok.probe_attempts[0].is_online);
        assert_eq!(
            ok.probe_attempts[0].response_time_in_ms,
            timings.total_connection_in_ms
        );
        Ok(())
    }

    #[tokio::test]
    async fn check_port_times_the_lookup_up_to_the_first_connection_attempt() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let res = check_port_with(
            &FakeResolver::answering_after(Duration::from_millis(60), &[LOOPBACK]),
            "db.internal",
            port,
            Duration::from_secs(5),
            0,
            SLOW_CONNECT_RETRY_AFTER,
        )
        .await;
        assert!(res.is_online, "{}", res.failure_cause);
        let timings = res.port_timings.ok_or("missing port timings")?;
        let dns = timings.dns_lookup_in_ms.ok_or("missing DNS time")?;
        let tcp = timings.tcp_connect_in_ms.ok_or("missing TCP time")?;
        let total = timings.total_connection_in_ms.ok_or("missing total time")?;
        assert!(dns >= 60.0, "{dns}");
        // Whole milliseconds, each rounded up, as the TS probe reports them.
        for ms in [dns, tcp, total] {
            assert_eq!(ms.fract(), 0.0);
        }
        // DNS and TCP split the total between them (up to the rounding of each).
        assert!(
            dns + tcp - 1.0 <= total && total <= dns + tcp,
            "{dns} + {tcp} vs {total}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_dual_stack_name_whose_ipv6_refuses_is_reached_over_ipv4() -> TestResult {
        // GitHub's runners resolve localhost to ::1 first; Node then falls back to 127.0.0.1.
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let res = check_port_with(
            &FakeResolver::answering(&[IpAddr::V6(Ipv6Addr::LOCALHOST), LOOPBACK]),
            "localhost",
            port,
            Duration::from_secs(5),
            0,
            SLOW_CONNECT_RETRY_AFTER,
        )
        .await;
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.total_attempts, 1);
        assert_eq!(res.probe_attempts.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn an_address_that_does_not_answer_is_left_after_500_ms_for_the_next() -> TestResult {
        let (silent, _queued) = saturated_listener().await?;
        let port = silent.local_addr()?.port();
        let _open = TcpListener::bind(("127.0.0.2", port)).await?;
        let res = check_port_with(
            &FakeResolver::answering(&[LOOPBACK, "127.0.0.2".parse()?]),
            "db.internal",
            port,
            Duration::from_secs(5),
            0,
            SLOW_CONNECT_RETRY_AFTER,
        )
        .await;
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.total_attempts, 1);
        let timings = res.port_timings.ok_or("missing port timings")?;
        // TCP time runs from the first attempt, so it includes the one that was given up on.
        let tcp = timings.tcp_connect_in_ms.ok_or("missing TCP time")?;
        assert!((500.0..5000.0).contains(&tcp), "{tcp}");
        assert!(timings.dns_lookup_in_ms.is_some_and(|dns| dns < 500.0));
        Ok(())
    }

    #[tokio::test]
    async fn check_port_lists_every_address_when_all_of_them_refuse() -> TestResult {
        let port = closed_port(LOOPBACK).await?;
        let res = check_port_with(
            &FakeResolver::answering(&[LOOPBACK, "127.0.0.2".parse()?]),
            "db.internal",
            port,
            Duration::from_secs(5),
            0,
            SLOW_CONNECT_RETRY_AFTER,
        )
        .await;
        assert!(!res.is_online);
        assert!(!res.is_timeout);
        assert_eq!(
            res.failure_cause,
            format!(
                "Error: connect ECONNREFUSED 127.0.0.1:{port}; connect ECONNREFUSED 127.0.0.2:{port}"
            )
        );
        let details = res
            .request_failed_details
            .ok_or("missing failure details")?;
        assert_eq!(details.failed_phase, RequestFailedPhase::TcpConnection);
        assert_eq!(details.error_code.as_deref(), Some("ECONNREFUSED"));
        assert!(details.raw_error_message.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn a_first_address_that_timed_out_makes_the_failure_a_timeout() -> TestResult {
        let (silent, _queued) = saturated_listener().await?;
        let port = silent.local_addr()?.port();
        let res = check_port_with(
            &FakeResolver::answering(&[LOOPBACK, "127.0.0.2".parse()?]),
            "db.internal",
            port,
            Duration::from_secs(5),
            0,
            SLOW_CONNECT_RETRY_AFTER,
        )
        .await;
        assert!(!res.is_online);
        assert!(res.is_timeout);
        assert_eq!(
            res.failure_cause,
            format!(
                "Error: connect ETIMEDOUT 127.0.0.1:{port}; connect ECONNREFUSED 127.0.0.2:{port}"
            )
        );
        let details = res
            .request_failed_details
            .ok_or("missing failure details")?;
        assert_eq!(details.failed_phase, RequestFailedPhase::RequestTimeout);
        assert_eq!(details.error_code.as_deref(), Some("ETIMEDOUT"));
        Ok(())
    }

    #[tokio::test]
    async fn check_port_retries_refused_connections() -> TestResult {
        let started = Instant::now();
        let closed = check_port("127.0.0.1", 1, Duration::from_secs(5), 1).await;
        // A second apart, as the TS probe's retries.
        assert!(started.elapsed() >= RETRY_PAUSE);
        assert!(
            closed.probe_attempts[1].attempted_at >= closed.probe_attempts[0].response_received_at
        );
        assert!(!closed.is_online);
        assert!(!closed.is_timeout);
        assert_eq!(closed.total_attempts, 2);
        assert_eq!(closed.probe_attempts.len(), 2);
        let refused = "Error: connect ECONNREFUSED 127.0.0.1:1";
        assert_eq!(closed.failure_cause, refused);
        // A port that did not connect has no response time or timings, as in the TS probe.
        assert_eq!(closed.response_time_in_ms, None);
        assert!(closed.port_timings.is_none());
        let details = closed
            .request_failed_details
            .ok_or("missing failure details")?;
        assert_eq!(details.failed_phase, RequestFailedPhase::TcpConnection);
        assert_eq!(details.error_code.as_deref(), Some("ECONNREFUSED"));
        assert_eq!(
            details.error_description,
            "TCP connection establishment failed before the port could be reached."
        );
        assert_eq!(details.raw_error_message.as_deref(), Some(refused));
        Ok(())
    }

    /// The connection stands in for a ping (#17751).
    #[tokio::test]
    async fn a_host_that_refuses_the_connection_answers_what_a_ping_asks() -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let check = async |resolver: &FakeResolver, port: u16, also: AlsoAnswers<'_>| {
            let timeout = Duration::from_secs(1);
            check_port_with_resolver(resolver, "router.example.com", port, timeout, 1, also).await
        };
        let router = FakeResolver::answering(&[LOOPBACK]);
        let answered = check(&router, closed.port(), AlsoAnswers::Refusal).await;
        assert!(answered.is_online && !answered.is_timeout);
        assert_eq!((answered.total_attempts, &*answered.failure_cause), (1, ""));
        assert!(answered.response_time_in_ms.is_some());
        assert!(answered.request_failed_details.is_none());
        assert!(answered.probe_attempts[0].is_online);
        let as_a_port = check(&router, closed.port(), AlsoAnswers::Nothing).await;
        assert!(!as_a_port.is_online);

        // Of its two addresses one is silent.
        let (silent, _queued) = saturated_listener().await?;
        let port = silent.local_addr()?.port();
        let refuses = IpAddr::from([127, 0, 0, 2]);
        let either = FakeResolver::answering(&[LOOPBACK, refuses]);
        assert!(check(&either, port, AlsoAnswers::Refusal).await.is_online);
        let silent = check(&router, port, AlsoAnswers::Refusal).await;
        assert!(!silent.is_online && silent.is_timeout);
        assert_eq!(silent.total_attempts, 2);
        Ok(())
    }

    /// What the check of the mail server that `resolver` finds says on a probe that knows `smtp`.
    async fn check_mail_server(
        resolver: FakeResolver,
        port: u16,
        smtp: &SmtpEgress,
    ) -> PortMonitorOutcome {
        run_port_check(
            &resolver,
            "mail.example.com",
            port,
            Duration::from_millis(60),
            0,
            SLOW_CONNECT_RETRY_AFTER,
            AlsoAnswers::BlockedMail(smtp),
        )
        .await
    }

    #[tokio::test]
    async fn a_silent_mail_server_counts_as_online_only_where_the_provider_may_block_it(
    ) -> TestResult {
        let (silent, _queued) = saturated_listener().await?;
        let port = silent.local_addr()?.port();
        let server = || FakeResolver::answering(&[LOOPBACK]);

        // No mail server on the internet answers this probe.
        let blocked = SmtpEgress::trying(Vec::new(), |_| true);
        let out = check_mail_server(server(), port, &blocked).await;
        assert!(out.is_online && !out.is_timeout);
        assert_eq!(out.response_time_in_ms, Some(60.0));

        // A lookup that does not end has nothing to do with the port.
        let out = check_mail_server(FakeResolver::hanging(), port, &blocked).await;
        assert!(!out.is_online && out.is_timeout);

        // No provider blocks the port inside a private network.
        let private = SmtpEgress::trying(Vec::new(), |_| false);
        let out = check_mail_server(server(), port, &private).await;
        assert!(!out.is_online && out.is_timeout);
        Ok(())
    }

    #[tokio::test]
    async fn a_silent_mail_server_is_down_when_the_probe_reaches_another_one() -> TestResult {
        let (silent, _queued) = saturated_listener().await?;
        let silent_port = silent.local_addr()?.port();
        let open = TcpListener::bind("127.0.0.1:0").await?;
        let open_port = open.local_addr()?.port();
        let server = || FakeResolver::answering(&[LOOPBACK]);

        // One of those that are always there answers.
        let smtp = SmtpEgress::trying(vec![("127.0.0.1".to_string(), open_port)], |_| true);
        let out = check_mail_server(server(), silent_port, &smtp).await;
        assert!(!out.is_online && out.is_timeout);

        // One that another monitor of the probe checks has answered.
        let smtp = SmtpEgress::trying(Vec::new(), |_| true);
        assert!(
            check_mail_server(server(), open_port, &smtp)
                .await
                .is_online
        );
        let out = check_mail_server(server(), silent_port, &smtp).await;
        assert!(!out.is_online && out.is_timeout);
        Ok(())
    }

    #[test]
    fn an_ipv6_connection_that_fails_on_the_probes_side_says_so() -> TestResult {
        // IPv6 probe-side EADDRNOTAVAIL produces Node's ProbeNetworkFailureUtil sentence.
        let err = std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            "Cannot assign requested address",
        );
        let msg = describe_probe_network_failure("2001:db8::1", &err, None, true)
            .ok_or("expected probe-side IPv6 message")?;
        assert!(msg.starts_with("This probe could not open an IPv6 connection"));
        assert_eq!(io_error_code(&err).as_deref(), Some("EADDRNOTAVAIL"));
        Ok(())
    }

    #[tokio::test]
    async fn a_slow_connection_is_made_again_to_confirm_it() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let slow_lookup = FakeResolver::answering_after(Duration::from_millis(60), &[LOOPBACK]);
        let started = Instant::now();
        let res = check_port_with(
            &slow_lookup,
            "db.internal",
            port,
            Duration::from_secs(5),
            1,
            Duration::from_millis(50),
        )
        .await;
        assert!(started.elapsed() >= RETRY_PAUSE);
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.total_attempts, 2);
        assert!(res.probe_attempts.iter().all(|attempt| attempt.is_online));
        // Without a retry left, the slow connection stands.
        let res = check_port_with(
            &slow_lookup,
            "db.internal",
            port,
            Duration::from_secs(5),
            0,
            Duration::from_millis(50),
        )
        .await;
        assert!(res.is_online && res.total_attempts == 1);
        Ok(())
    }

    #[tokio::test]
    async fn check_port_times_out_connecting_to_an_unresponsive_server() -> TestResult {
        let (listener, _queued) = saturated_listener().await?;
        let addr = listener.local_addr()?;
        let res = check_port("127.0.0.1", addr.port(), Duration::from_millis(100), 1).await;
        assert!(!res.is_online);
        assert!(res.is_timeout);
        assert_eq!(res.total_attempts, 2);
        assert_eq!(
            res.failure_cause,
            format!("TCP connect to {addr} timed out")
        );
        assert!(res.port_timings.is_none());
        let details = res
            .request_failed_details
            .ok_or("missing failure details")?;
        assert_eq!(details.failed_phase, RequestFailedPhase::RequestTimeout);
        assert_eq!(details.error_code.as_deref(), Some("ETIMEDOUT"));
        Ok(())
    }

    #[tokio::test]
    async fn one_deadline_covers_the_lookup_and_every_connection_attempt() -> TestResult {
        let (silent, _queued) = saturated_listener().await?;
        let port = silent.local_addr()?.port();
        let started = Instant::now();
        let res = check_port_with(
            &FakeResolver::answering_after(Duration::from_millis(400), &[LOOPBACK, LOOPBACK]),
            "slow-dns.example",
            port,
            Duration::from_millis(600),
            0,
            SLOW_CONNECT_RETRY_AFTER,
        )
        .await;
        // The lookup took 400 ms of the 600 ms, so connecting got the other 200 ms.
        assert!(started.elapsed() < Duration::from_millis(1000));
        assert!(res.is_timeout);
        assert_eq!(
            res.failure_cause,
            format!("TCP connect to 127.0.0.1:{port} timed out")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_name_whose_addresses_all_hang_times_out_naming_the_host() -> TestResult {
        let (silent, _queued) = saturated_listener().await?;
        let port = silent.local_addr()?.port();
        let res = check_port_with(
            &FakeResolver::answering(&[LOOPBACK, "127.0.0.2".parse()?]),
            "db.internal",
            port,
            Duration::from_millis(200),
            0,
            SLOW_CONNECT_RETRY_AFTER,
        )
        .await;
        assert!(res.is_timeout);
        assert_eq!(
            res.failure_cause,
            format!("TCP connect to db.internal:{port} timed out")
        );
        Ok(())
    }

    #[tokio::test]
    async fn check_port_retries_failed_dns_lookups() {
        let res = check_port_with(
            &FakeResolver::failing("Name or service not known"),
            "nx.invalid",
            80,
            Duration::from_secs(5),
            1,
            SLOW_CONNECT_RETRY_AFTER,
        )
        .await;
        assert!(!res.is_online);
        assert!(!res.is_timeout);
        assert_eq!(res.total_attempts, 2);
        assert_eq!(
            res.failure_cause,
            "DNS resolution failed for 'nx.invalid': Name or service not known"
        );
        assert!(res.port_timings.is_none());
        assert_eq!(
            res.request_failed_details.map(|d| d.failed_phase),
            Some(RequestFailedPhase::DnsResolution)
        );
    }

    #[tokio::test]
    async fn check_port_treats_an_empty_dns_answer_as_a_failure() {
        let res = check_port_with(
            &FakeResolver::answering(&[]),
            "empty.example",
            80,
            Duration::from_secs(5),
            0,
            SLOW_CONNECT_RETRY_AFTER,
        )
        .await;
        assert!(!res.is_online);
        assert_eq!(
            res.failure_cause,
            "DNS returned no addresses for 'empty.example'"
        );
        assert_eq!(
            res.request_failed_details.map(|d| d.failed_phase),
            Some(RequestFailedPhase::DnsResolution)
        );
    }

    #[tokio::test]
    async fn check_port_times_out_slow_dns_lookups() {
        let res = check_port_with(
            &FakeResolver::hanging(),
            "slow.example",
            80,
            Duration::from_millis(50),
            0,
            SLOW_CONNECT_RETRY_AFTER,
        )
        .await;
        assert!(!res.is_online);
        assert!(res.is_timeout);
        assert_eq!(
            res.failure_cause,
            "DNS resolution timed out for 'slow.example'"
        );
        let details = res.request_failed_details;
        assert_eq!(
            details.as_ref().map(|d| d.failed_phase),
            Some(RequestFailedPhase::RequestTimeout)
        );
        assert_eq!(details.and_then(|d| d.error_code), None);
    }

    // -- NtpMonitor ----------------------------------------------------------------------

    /// Reply of a stratum-1 "GPS" server running 25 ms ahead to client `request`.
    fn ntp_server_reply(request: &[u8]) -> Vec<u8> {
        let mut reply = vec![0u8; NTP_PACKET_LENGTH];
        reply[0] = (4 << 3) | NTP_MODE_SERVER;
        reply[1] = 1; // Stratum 1
        reply[2] = 6; // Poll 2^6 = 64s
        reply[3] = (-20i8) as u8;
        reply[12..16].copy_from_slice(b"GPS\0");
        let ntp_now = NtpPacket::unix_ms_to_ntp_timestamp(Utc::now().timestamp_millis() + 25);
        reply[16..24].copy_from_slice(&ntp_now);
        reply[24..32].copy_from_slice(&request[40..48]); // echo the client transmit nonce
        reply[32..40].copy_from_slice(&ntp_now);
        reply[40..48].copy_from_slice(&ntp_now);
        reply
    }

    fn valid_reply(request: &[u8]) -> Vec<Vec<u8>> {
        vec![ntp_server_reply(request)]
    }

    /// A datagram too short to be an NTP packet.
    fn runt_reply(_request: &[u8]) -> Vec<Vec<u8>> {
        vec![vec![0u8; 10]]
    }

    /// Receives one SNTP request and sends `datagrams(request)` back in order.
    async fn serve_ntp(
        socket: UdpSocket,
        datagrams: fn(&[u8]) -> Vec<Vec<u8>>,
    ) -> std::io::Result<()> {
        let mut buf = [0u8; 64];
        let (len, peer) = socket.recv_from(&mut buf).await?;
        for datagram in datagrams(&buf[..len]) {
            socket.send_to(&datagram, peer).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn check_ntp_measures_a_synchronized_server() -> TestResult {
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let port = socket.local_addr()?.port();
        let server = tokio::spawn(serve_ntp(socket, valid_reply));

        let ntp_res = query_ntp(
            &SystemResolver,
            "127.0.0.1",
            port,
            Duration::from_secs(5),
            3,
            None,
        )
        .await
        .ok_or("no result")?;

        joined(server).await??;
        assert!(ntp_res.is_online, "{}", ntp_res.failure_cause);
        // A server that answers the first time is not asked again.
        assert_eq!(ntp_res.total_attempts, Some(1));
        let attempts = ntp_res.probe_attempts.clone().ok_or("no attempts")?;
        assert_eq!(attempts.len(), 1);
        assert!(attempts[0].is_online && attempts[0].failure_cause.is_none());
        assert_eq!(
            attempts[0].response_time_in_ms,
            Some(ntp_res.response_time_in_ms)
        );
        assert_eq!(ntp_res.port, Some(port));
        assert!(ntp_res.is_synchronized);
        assert_eq!(ntp_res.stratum, Some(1));
        assert_eq!(ntp_res.reference_id.as_deref(), Some("GPS"));
        assert_eq!(ntp_res.leap_indicator, Some(NtpLeapIndicator::NoWarning));
        assert_eq!(ntp_res.server_address.as_deref(), Some("127.0.0.1"));
        assert_eq!(ntp_res.dns_lookup_in_ms, None);
        assert!(ntp_res.clock_offset_in_ms.is_some());
        assert!(ntp_res.round_trip_delay_in_ms.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn check_ntp_resolves_host_names_and_times_the_lookup() -> TestResult {
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let port = socket.local_addr()?.port();
        let server = tokio::spawn(serve_ntp(socket, valid_reply));

        let ntp_res = check_ntp_with(
            &FakeResolver::answering(&[LOOPBACK]),
            "time.example",
            port,
            Duration::from_secs(5),
        )
        .await;

        joined(server).await??;
        assert!(ntp_res.is_online, "{}", ntp_res.failure_cause);
        assert!(ntp_res.dns_lookup_in_ms.is_some());
        assert_eq!(ntp_res.server_address.as_deref(), Some("127.0.0.1"));
        Ok(())
    }

    #[tokio::test]
    async fn check_ntp_ignores_invalid_datagrams_until_the_timeout() -> TestResult {
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = socket.local_addr()?;
        let server = tokio::spawn(serve_ntp(socket, runt_reply));

        let ntp_res = check_ntp_with(
            &SystemResolver,
            "127.0.0.1",
            addr.port(),
            Duration::from_millis(100),
        )
        .await;

        joined(server).await??;
        assert!(!ntp_res.is_online);
        assert_eq!(ntp_res.is_timeout, Some(true));
        assert_eq!(
            ntp_res.failure_cause,
            format!(
                "No NTP reply from {addr} within 0.1 seconds. The probe ignored a packet that did not answer its request: NTP packet shorter than 48 bytes (10 bytes)."
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_silent_server_is_asked_again_a_second_later() -> TestResult {
        let silent = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = silent.local_addr()?;
        let started = Instant::now();

        let ntp_res = query_ntp(
            &SystemResolver,
            "127.0.0.1",
            addr.port(),
            Duration::from_millis(100),
            1,
            None,
        )
        .await
        .ok_or("no result")?;

        assert!(started.elapsed() >= RETRY_PAUSE);
        assert!(!ntp_res.is_online);
        assert_eq!(ntp_res.is_timeout, Some(true));
        let cause = format!("No NTP reply from {addr} within 0.1 seconds.");
        assert_eq!(ntp_res.failure_cause, format!("{cause} Tried 2 times."));
        assert_eq!(ntp_res.port, Some(addr.port()));
        assert_eq!(ntp_res.total_attempts, Some(2));
        let attempts = ntp_res.probe_attempts.ok_or("no attempts")?;
        let numbered: Vec<(u32, bool, Option<&str>)> = attempts
            .iter()
            .map(|a| (a.attempt_number, a.is_online, a.failure_cause.as_deref()))
            .collect();
        assert_eq!(
            numbered,
            [
                (1, false, Some(cause.as_str())),
                (2, false, Some(cause.as_str()))
            ]
        );
        assert!(attempts[1].attempted_at >= attempts[0].response_received_at);
        assert!(attempts
            .iter()
            .all(|a| a.response_time_in_ms.is_some_and(|ms| ms >= 100.0)));
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_cannot_connect_anywhere_reports_no_ntp_result() -> TestResult {
        let silent = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = silent.local_addr()?;
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let offline = OnlineCheck::asking(Vec::new())
            .connecting(vec![("127.0.0.1".to_string(), closed.port())]);
        let ntp_res = query_ntp(
            &SystemResolver,
            "127.0.0.1",
            addr.port(),
            Duration::from_millis(50),
            0,
            Some(&offline),
        )
        .await;
        assert!(ntp_res.is_none());

        // A probe that can connect out reports the failure, of one attempt without a count.
        let open = TcpListener::bind("127.0.0.1:0").await?;
        let online = OnlineCheck::asking(Vec::new())
            .connecting(vec![("127.0.0.1".to_string(), open.local_addr()?.port())]);
        let ntp_res = query_ntp(
            &SystemResolver,
            "127.0.0.1",
            addr.port(),
            Duration::from_millis(50),
            0,
            Some(&online),
        )
        .await
        .ok_or("no result")?;
        assert_eq!(
            ntp_res.failure_cause,
            format!("No NTP reply from {addr} within 0.1 seconds.")
        );
        assert_eq!(ntp_res.total_attempts, Some(1));
        Ok(())
    }

    #[tokio::test]
    async fn check_ntp_with_no_time_left_reports_no_reply() -> TestResult {
        let silent = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = silent.local_addr()?;
        let ntp_res =
            check_ntp_with(&SystemResolver, "127.0.0.1", addr.port(), Duration::ZERO).await;
        assert_eq!(ntp_res.is_timeout, Some(true));
        assert_eq!(
            ntp_res.failure_cause,
            format!("No NTP reply from {addr} within 0 seconds.")
        );
        Ok(())
    }

    #[tokio::test]
    async fn check_ntp_reports_send_failures() {
        // The limited broadcast address without SO_BROADCAST is refused locally.
        let ntp_res = check_ntp_with(
            &SystemResolver,
            "255.255.255.255",
            123,
            Duration::from_secs(5),
        )
        .await;
        assert!(!ntp_res.is_online);
        assert_eq!(ntp_res.is_timeout, Some(false));
        assert_eq!(
            ntp_res.failure_cause,
            "UDP connect failed: Permission denied (os error 13)"
        );
        assert_eq!(
            ntp_res.request_failed_details.map(|d| d.failed_phase),
            Some(RequestFailedPhase::NetworkError)
        );
    }

    #[test]
    fn ntp_candidates_are_the_first_answer_and_the_first_of_the_other_family() -> TestResult {
        let v6a: SocketAddr = "[2001:db8::1]:123".parse()?;
        let v6b: SocketAddr = "[2001:db8::2]:123".parse()?;
        let v4a: SocketAddr = "192.0.2.1:123".parse()?;
        let v4b: SocketAddr = "192.0.2.2:123".parse()?;
        assert_eq!(ntp_candidates(&[v6a, v6b, v4a, v4b]), [v6a, v4a]);
        assert_eq!(ntp_candidates(&[v4b, v6b, v6a]), [v4b, v6b]);
        assert_eq!(ntp_candidates(&[v4a, v4b]), [v4a]);
        assert!(ntp_candidates(&[]).is_empty());
        Ok(())
    }

    #[test]
    fn only_errors_that_keep_a_request_on_the_probe_count_as_not_sent() {
        for (error, expected) in [
            (
                std::io::Error::from(std::io::ErrorKind::AddrNotAvailable),
                true,
            ),
            (
                std::io::Error::from(std::io::ErrorKind::NetworkUnreachable),
                true,
            ),
            (std::io::Error::from_raw_os_error(EAFNOSUPPORT), true),
            (
                std::io::Error::from(std::io::ErrorKind::ConnectionRefused),
                false,
            ),
            (std::io::Error::from(std::io::ErrorKind::TimedOut), false),
        ] {
            assert_eq!(could_not_send(&error), expected, "{error}");
        }
    }

    /// A failed exchange, `could_not_send` or not.
    fn ntp_failure(could_not_send: bool) -> NtpFailure {
        NtpFailure {
            could_not_send,
            ..NtpFailure::new(String::new(), false, RequestFailedPhase::NetworkError)
        }
    }

    #[tokio::test]
    async fn an_ntp_request_tries_the_other_family_only_after_failing_to_send() -> TestResult {
        let v6: SocketAddr = "[2001:db8::123]:123".parse()?;
        let v4: SocketAddr = "192.0.2.123:123".parse()?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let answering_over_v4 = |v6_could_not_send: bool| {
            move |addr: SocketAddr| {
                std::future::ready(if addr.is_ipv6() {
                    Err(ntp_failure(v6_could_not_send))
                } else {
                    Ok(addr)
                })
            }
        };

        // The IPv6 request never left the probe: the IPv4 address is asked and answers.
        let answered = first_answer(
            "ntp.example",
            123,
            Duration::from_secs(5),
            &[v6, v4],
            deadline,
            answering_over_v4(true),
        )
        .await;
        assert_eq!(answered.ok(), Some(v4));

        // The IPv6 request went out and was refused or met silence: that is the verdict.
        let mut asked = Vec::new();
        let v6_exchange = answering_over_v4(false);
        let answered = first_answer(
            "ntp.example",
            123,
            Duration::from_secs(5),
            &[v6, v4],
            deadline,
            |addr| {
                asked.push(addr);
                v6_exchange(addr)
            },
        )
        .await;
        assert!(answered.is_err_and(|failure| !failure.could_not_send));
        assert_eq!(asked, [v6]);

        // Neither could be sent: the last failure is the verdict.
        let answered: Result<SocketAddr, NtpFailure> = first_answer(
            "ntp.example",
            123,
            Duration::from_secs(5),
            &[v6, v4],
            deadline,
            |_| std::future::ready(Err(ntp_failure(true))),
        )
        .await;
        assert!(answered.is_err_and(|failure| failure.could_not_send));
        Ok(())
    }

    #[tokio::test]
    async fn check_ntp_asks_the_first_address_of_a_dual_stack_name() -> TestResult {
        let socket = UdpSocket::bind("[::1]:0").await?;
        let port = socket.local_addr()?.port();
        let server = tokio::spawn(serve_ntp(socket, valid_reply));

        let ntp_res = check_ntp_with(
            &FakeResolver::answering(&[IpAddr::V6(Ipv6Addr::LOCALHOST), LOOPBACK]),
            "time.example",
            port,
            Duration::from_secs(5),
        )
        .await;

        joined(server).await??;
        assert!(ntp_res.is_online, "{}", ntp_res.failure_cause);
        assert_eq!(ntp_res.server_address.as_deref(), Some("::1"));
        Ok(())
    }

    #[tokio::test]
    async fn a_refusal_from_the_first_address_is_the_answer() -> TestResult {
        // Nothing listens on ::1, so its request is refused; like the TS probe, the check
        // does not go on to ask 127.0.0.1.
        let ipv4_server = UdpSocket::bind("127.0.0.1:0").await?;
        let port = ipv4_server.local_addr()?.port();

        let ntp_res = check_ntp_with(
            &FakeResolver::answering(&[IpAddr::V6(Ipv6Addr::LOCALHOST), LOOPBACK]),
            "time.example",
            port,
            Duration::from_secs(5),
        )
        .await;

        assert!(!ntp_res.is_online);
        assert_eq!(ntp_res.is_timeout, Some(false));
        assert_eq!(
            ntp_res.failure_cause,
            format!(
                "[::1]:{port} refused the request: nothing is listening for NTP on UDP port \
                 {port} there (ICMP port unreachable)"
            )
        );
        let mut buf = [0u8; 64];
        let asked = tokio::time::timeout(Duration::from_millis(100), ipv4_server.recv(&mut buf));
        assert!(asked.await.is_err(), "the IPv4 server was asked too");
        Ok(())
    }

    #[tokio::test]
    async fn check_ntp_reports_dns_failures() {
        for (resolver, timeout, cause, is_timeout, phase) in [
            (
                FakeResolver::answering(&[]),
                Duration::from_secs(5),
                "DNS returned no addresses for 'time.example'",
                false,
                RequestFailedPhase::DnsResolution,
            ),
            (
                FakeResolver::failing("Name or service not known"),
                Duration::from_secs(5),
                "DNS resolution failed for 'time.example': Name or service not known",
                false,
                RequestFailedPhase::DnsResolution,
            ),
            (
                FakeResolver::hanging(),
                Duration::from_millis(50),
                "Looking up time.example did not finish within 0.1 seconds.",
                true,
                RequestFailedPhase::DnsResolution,
            ),
        ] {
            let res = check_ntp_with(&resolver, "time.example", 123, timeout).await;
            assert!(!res.is_online);
            assert_eq!(res.failure_cause, cause);
            assert_eq!(res.is_timeout, Some(is_timeout));
            assert_eq!(
                res.request_failed_details.map(|d| d.failed_phase),
                Some(phase)
            );
        }
    }

    #[test]
    fn ntp_packet_validation_kiss_of_death_and_reference_ids() -> TestResult {
        let nonce = [1, 2, 3, 4, 5, 6, 7, 8];
        assert!(matches!(
            NtpPacket::parse_server_reply(&[0u8; 10], &nonce),
            Err(NtpError::TooShort(10))
        ));
        let mut bad_mode = [0u8; 48];
        bad_mode[0] = (4 << 3) | NTP_MODE_CLIENT;
        assert!(matches!(
            NtpPacket::parse_server_reply(&bad_mode, &nonce),
            Err(NtpError::UnexpectedMode(3))
        ));
        let mut bad_ver = [0u8; 48];
        bad_ver[0] = (5 << 3) | NTP_MODE_SERVER;
        assert!(matches!(
            NtpPacket::parse_server_reply(&bad_ver, &nonce),
            Err(NtpError::UnsupportedVersion(5))
        ));
        let mut wrong_origin = [0u8; 48];
        wrong_origin[0] = (4 << 3) | NTP_MODE_SERVER;
        assert!(matches!(
            NtpPacket::parse_server_reply(&wrong_origin, &nonce),
            Err(NtpError::OriginMismatch)
        ));

        // Kiss-o'-Death (stratum 0)
        let mut kod = [0u8; 48];
        kod[0] = (3 << 6) | (4 << 3) | NTP_MODE_SERVER;
        kod[1] = 0;
        kod[12..16].copy_from_slice(b"RATE");
        kod[24..32].copy_from_slice(&nonce);
        let parsed_kod = NtpPacket::parse_server_reply(&kod, &nonce)?;
        let kod_res = parsed_kod.evaluate(NtpEvaluationContext {
            expected_nonce: &nonce,
            t1_unix_ms: 1000.0,
            t4_unix_ms: 1010.0,
            response_time_in_ms: 10.0,
            server_address: "1.2.3.4".into(),
            port: 123,
            dns_lookup_in_ms: None,
        });
        assert!(kod_res.is_online);
        assert!(!kod_res.is_synchronized);
        assert_eq!(kod_res.kiss_code.as_deref(), Some("RATE"));

        // Stratum 2: the reference ID is the upstream server's IPv4 address
        let nonce = [9u8; 8];
        let mut s2 = [0u8; 48];
        s2[0] = (4 << 3) | NTP_MODE_SERVER;
        s2[1] = 2;
        s2[12..16].copy_from_slice(&[10, 20, 30, 40]);
        s2[24..32].copy_from_slice(&nonce);
        let ts = NtpPacket::unix_ms_to_ntp_timestamp(Utc::now().timestamp_millis());
        s2[32..40].copy_from_slice(&ts);
        s2[40..48].copy_from_slice(&ts);
        let parsed_s2 = NtpPacket::parse_server_reply(&s2, &nonce)?;
        let eval_s2 = parsed_s2.evaluate(NtpEvaluationContext {
            expected_nonce: &nonce,
            t1_unix_ms: 1000.0,
            t4_unix_ms: 1005.0,
            response_time_in_ms: 5.0,
            server_address: "127.0.0.1".into(),
            port: 123,
            dns_lookup_in_ms: None,
        });
        assert_eq!(eval_s2.reference_id.as_deref(), Some("10.20.30.40"));
        Ok(())
    }

    #[test]
    fn ntp_timestamps_and_nonces() {
        // Era 1 timestamp (MSB=0, year > 2036)
        let era1_ms = NtpPacket::ntp_timestamp_to_unix_ms(&[0x00, 0x00, 0x00, 0x10, 0, 0, 0, 0]);
        assert!(era1_ms.is_some_and(|ms| ms > 2_000_000_000_000.0));
        assert!(NtpPacket::ntp_timestamp_to_unix_ms(&[0u8; 8]).is_none());
        // The all-zero nonce means "no timestamp" and is never used.
        assert_ne!(NtpPacket::random_transmit_nonce(), [0u8; 8]);
    }

    // -- NetworkPathMonitor --------------------------------------------------------------

    #[tokio::test]
    async fn diagnose_uses_ip_literals_without_dns_or_traceroute() -> TestResult {
        // Zero concurrency is clamped to one permit.
        let trace = NetworkPathMonitor::new(0)
            .diagnose(&SystemResolver, "127.0.0.1", false, Duration::from_secs(1))
            .await;
        let dns = trace.dns_lookup.ok_or("missing DNS lookup")?;
        assert!(dns.is_success);
        assert_eq!(dns.resolved_addresses, vec!["127.0.0.1".to_string()]);
        assert_eq!(dns.resolved_in_ms, 0.0);
        assert!(trace.trace_route.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn diagnose_traces_the_first_ipv4_address_of_a_dual_stack_name() -> TestResult {
        let dir = tempfile::tempdir()?;
        let traceroute = write_script(
            dir.path(),
            "traceroute",
            "printf '%s\\n' \"$*\" > \"$0.args\"\n\
             echo 'traceroute to 10.0.0.9 (10.0.0.9), 15 hops max, 60 byte packets'\n\
             echo ' 1  192.168.1.1  0.512 ms  0.433 ms  0.401 ms'\n\
             echo ' 2  10.0.0.9  1.234 ms  1.100 ms  1.050 ms'",
        )?;
        // IPv6 first, as a dual-stack name often resolves; IPv4 is what gets traced.
        let resolver = FakeResolver::answering(&[
            "2001:db8::9".parse()?,
            "10.0.0.9".parse()?,
            "10.0.0.9".parse()?,
        ]);

        let trace = NetworkPathMonitor::new(1)
            .diagnose_with(
                &resolver,
                &traceroute,
                "app.example",
                true,
                Duration::from_secs(5),
            )
            .await;

        let dns = trace.dns_lookup.ok_or("missing DNS lookup")?;
        assert!(dns.is_success);
        // IPv4 addresses first, and each address once.
        assert_eq!(
            dns.resolved_addresses,
            vec!["10.0.0.9".to_string(), "2001:db8::9".to_string()]
        );
        let route = trace.trace_route.ok_or("missing trace route")?;
        assert!(route.is_complete);
        assert_eq!(route.total_hops, 2);
        assert_eq!(route.destination_address, "10.0.0.9");
        assert_eq!(route.destination_host_name.as_deref(), Some("app.example"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("traceroute.args"))?.trim(),
            "-n -m 15 -w 1 10.0.0.9"
        );
        Ok(())
    }

    #[tokio::test]
    async fn diagnose_gives_up_on_a_hung_traceroute_and_kills_it() -> TestResult {
        let dir = tempfile::tempdir()?;
        let traceroute = write_script(dir.path(), "traceroute", HANGING_SCRIPT)?;
        let mut fifo = hanging_script_fifo(&traceroute)?;

        let trace = NetworkPathMonitor::new(1)
            .diagnose_with(
                &SystemResolver,
                &traceroute,
                "127.0.0.1",
                true,
                Duration::from_secs(1),
            )
            .await;

        assert!(trace.dns_lookup.is_some_and(|d| d.is_success));
        assert!(trace.trace_route.is_none());
        // Regression: abandoned traceroutes kept running past the concurrency bound.
        assert_eq!(read_until_script_exits(&mut fifo).await?, "started\n");
        Ok(())
    }

    #[tokio::test]
    async fn diagnose_reports_dns_failures_without_tracing() -> TestResult {
        let monitor = NetworkPathMonitor::new(1);
        let traceroute = Path::new(TRACEROUTE_PROGRAM);
        for (resolver, timeout, error) in [
            (
                FakeResolver::answering(&[]),
                Duration::from_secs(5),
                "DNS returned no addresses",
            ),
            (
                FakeResolver::failing("Name or service not known"),
                Duration::from_secs(5),
                "Name or service not known",
            ),
            (
                FakeResolver::hanging(),
                Duration::from_millis(50),
                "DNS lookup timed out",
            ),
        ] {
            let trace = monitor
                .diagnose_with(&resolver, traceroute, "nx.example", true, timeout)
                .await;
            let dns = trace.dns_lookup.ok_or("missing DNS lookup")?;
            assert!(!dns.is_success);
            assert!(dns.resolved_addresses.is_empty());
            assert_eq!(dns.error_message.as_deref(), Some(error));
            assert!(trace.trace_route.is_none());
        }
        Ok(())
    }

    #[test]
    fn traceroute_output_parsing() {
        let parsed_tr = parse_traceroute_output(
            "traceroute to 8.8.8.8 (8.8.8.8), 15 hops max\n 1 10.0.0.1 1.123 ms 1.200 ms\n 2 * * *\n 3 8.8.8.8 12.5 ms\n",
            "8.8.8.8",
            Some("dns.google".to_string()),
        );
        assert!(parsed_tr.is_complete);
        assert_eq!(parsed_tr.total_hops, 3);
        assert!(parsed_tr.hops[1].is_timeout);
        assert_eq!(parsed_tr.hops[2].round_trip_time_in_ms, Some(12.5));

        let incomplete_tr = parse_traceroute_output(
            " 1 10.0.0.1 1.0 ms\nnot-a-hop line\n 2 * * *\n",
            "8.8.8.8",
            None,
        );
        assert!(!incomplete_tr.is_complete);
        assert_eq!(incomplete_tr.failed_hop, Some(2));
    }

    #[test]
    fn probe_network_failure_descriptions_cover_ipv6_and_ipv4_variants() {
        let v6_addr: SocketAddr = "[2001:db8::1]:443"
            .parse()
            .ok()
            .unwrap_or_else(|| SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), 443));
        let v4_addr: SocketAddr =
            SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 1)), 443);

        // IPv6 AddrNotAvailable (certain + ambiguous)
        let e_addr = std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "no ipv6 addr");
        let msg_v6_amb = describe_probe_network_failure("ex.com", &e_addr, Some(v6_addr), true)
            .unwrap_or_default();
        assert!(msg_v6_amb.contains("IPv6"));

        // IPv6 NetworkUnreachable (is_tcp=false -> certain, is_tcp=true -> uncertain)
        let e_net = std::io::Error::new(std::io::ErrorKind::NetworkUnreachable, "no route");
        let msg_v6_certain = describe_probe_network_failure("ex.com", &e_net, Some(v6_addr), false)
            .unwrap_or_default();
        assert!(msg_v6_certain.contains("cannot send IPv6"));
        let msg_v6_uncert = describe_probe_network_failure("ex.com", &e_net, Some(v6_addr), true)
            .unwrap_or_default();
        assert!(msg_v6_uncert.contains("over IPv6"));

        // IPv4 NetworkUnreachable (is_tcp=true -> uncertain, is_tcp=false -> certain) + AddrNotAvailable
        let msg_v4_uncert = describe_probe_network_failure("ex.com", &e_net, Some(v4_addr), true)
            .unwrap_or_default();
        assert!(msg_v4_uncert.contains("may have no route"));
        let msg_v4_certain = describe_probe_network_failure("ex.com", &e_net, Some(v4_addr), false)
            .unwrap_or_default();
        assert!(msg_v4_certain.contains("has no route"));
        let msg_v4_addr = describe_probe_network_failure("ex.com", &e_addr, Some(v4_addr), true)
            .unwrap_or_default();
        assert!(msg_v4_addr.contains("could not send traffic"));

        // PortFailure::new covering Lookup, NoAddresses, LookupTimedOut, TimedOut, and probe-side Refused
        let f1 = PortFailure::new("ex.com", 443, HostConnectError::NoAddresses);
        assert_eq!(f1.error_code.as_deref(), Some("ENOTFOUND"));
        let f2 = PortFailure::new("ex.com", 443, HostConnectError::LookupTimedOut);
        assert!(f2.is_timeout);
        let f3 = PortFailure::new(
            "ex.com",
            443,
            HostConnectError::TimedOut {
                addrs: vec![v4_addr],
            },
        );
        assert!(f3.is_timeout);
        let f4 = PortFailure::new(
            "ex.com",
            443,
            HostConnectError::Refused(vec![
                ConnectAttemptError {
                    addr: v6_addr,
                    error: std::io::Error::new(std::io::ErrorKind::NetworkUnreachable, "no route"),
                },
                ConnectAttemptError {
                    addr: v6_addr,
                    error: std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "no addr"),
                },
            ]),
        );
        assert!(f4.cause.contains("IPv6"));
    }

    #[test]
    fn a_connection_in_place_of_a_ping_times_out_at_a_host_reported_as_unreachable() {
        use std::io::ErrorKind::{HostUnreachable, NetworkUnreachable, TimedOut};
        for (kinds, for_a_ping, for_a_port) in [
            (vec![HostUnreachable], true, false),
            (vec![NetworkUnreachable, HostUnreachable], true, false),
            (vec![NetworkUnreachable], false, false),
            (vec![TimedOut], true, true),
        ] {
            let errors = kinds.iter().map(|kind| Unreached {
                address: SocketAddr::from(([192, 0, 2, 1], 80)),
                error: std::io::Error::from(*kind),
            });
            let error = HostConnectError::Refused(errors.collect());
            let failure = PortFailure::new("host.example", 80, error);
            let timed_out = [AlsoAnswers::Refusal, AlsoAnswers::Nothing]
                .map(|also| failure.is_timeout_of(also));
            assert_eq!(timed_out, [for_a_ping, for_a_port], "{kinds:?}");
        }
    }
}
