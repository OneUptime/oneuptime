//! Network-layer monitor engines:
//! - `PortMonitor`: TCP connect with `PortMonitorTimings` (`dnsLookupInMs`, `tcpConnectInMs`, `totalConnectionInMs`)
//! - `PingMonitor`: ICMP echo statistics (`PingMonitorResponse`) + automatic TCP port 80 fallback (`PingFallback`)
//! - `NtpMonitor`: pure-Rust RFC 4330/5905 48-byte SNTP v4 codec + live UDP exchange
//! - `NetworkPathMonitor`: bounded concurrent DNS lookup + traceroute diagnostics (`NetworkPathTrace`)

use crate::wire::{
    DnsLookupResult, NetworkPathTrace, NtpLeapIndicator, NtpMonitorResponse, PingFallback,
    PingFallbackCause, PingMonitorResponse, PortMonitorTimings, ProbeAttempt, RequestFailedDetails,
    RequestFailedPhase, TraceRoute, TraceRouteHop,
};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use rand::Rng;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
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
/// Default TCP port used when ICMP ping falls back to TCP (`80`).
pub const PING_FALLBACK_PORT: u16 = 80;
/// Executable used for native ICMP pings.
const PING_PROGRAM: &str = "ping";
/// How long the ping process may run past the probe timeout before it is abandoned.
const PING_GRACE: Duration = Duration::from_secs(2);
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

/// Each failed attempt as `address: error`, in the order they were made.
pub(crate) fn describe_attempts(errors: &[ConnectAttemptError]) -> String {
    errors
        .iter()
        .map(|attempt| format!("{}: {}", attempt.addr, attempt.error))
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

/// A connected stream and when each phase of getting it ended.
pub(crate) struct HostConnection {
    pub(crate) stream: TcpStream,
    /// When the lookup finished (`None` for an IP literal, which needs none).
    pub(crate) resolved_at: Option<Instant>,
    /// When the first connection attempt started.
    pub(crate) first_attempt_at: Instant,
}

/// Connects to `host` (an IP literal, or a name resolved through `resolver`) on `port` by
/// `deadline`, trying its addresses as Node's `net.connect` does.
pub(crate) async fn connect_host(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    deadline: tokio::time::Instant,
) -> Result<HostConnection, HostConnectError> {
    let (addrs, resolved_at) = match host.parse::<IpAddr>() {
        Ok(ip) => (vec![SocketAddr::new(ip, port)], None),
        Err(_) => match tokio::time::timeout_at(deadline, resolver.lookup(host, port)).await {
            Ok(Ok(addrs)) => (addrs, Some(Instant::now())),
            Ok(Err(e)) => return Err(HostConnectError::Lookup(e)),
            Err(_) => return Err(HostConnectError::LookupTimedOut),
        },
    };
    let order = connection_order(&addrs);
    if order.is_empty() {
        return Err(HostConnectError::NoAddresses);
    }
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

/// Checks TCP reachability of `host:port`, capturing DNS, TCP, and total timings.
pub async fn check_port(
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
) -> PortMonitorOutcome {
    check_port_with(&SystemResolver, host, port, timeout, retries).await
}

/// Why one port-check attempt did not connect.
struct PortFailure {
    cause: String,
    is_timeout: bool,
    phase: RequestFailedPhase,
    error_code: Option<String>,
}

impl PortFailure {
    /// The attempt's failure for `error`, connecting to `host:port`.
    fn new(host: &str, port: u16, error: HostConnectError) -> Self {
        let timed_out = |cause: String| Self {
            cause,
            is_timeout: true,
            phase: RequestFailedPhase::RequestTimeout,
            error_code: Some("ETIMEDOUT".to_string()),
        };
        let dns_failure = |cause: String| Self {
            cause,
            is_timeout: false,
            phase: RequestFailedPhase::DnsResolution,
            error_code: None,
        };
        match error {
            HostConnectError::Lookup(e) => {
                dns_failure(format!("DNS resolution failed for '{host}': {e}"))
            }
            HostConnectError::NoAddresses => {
                dns_failure(format!("DNS returned no addresses for '{host}'"))
            }
            HostConnectError::LookupTimedOut => Self {
                error_code: None,
                ..timed_out(format!("DNS resolution timed out for '{host}'"))
            },
            HostConnectError::TimedOut { addrs } => timed_out(format!(
                "TCP connect to {} timed out",
                target(host, port, &addrs)
            )),
            HostConnectError::Refused(errors) => {
                let cause = match errors.as_slice() {
                    [only] => format!("TCP connect to {} failed: {}", only.addr, only.error),
                    _ => format!(
                        "TCP connect to {host}:{port} failed on every address: {}",
                        describe_attempts(&errors)
                    ),
                };
                // The first attempt's error stands for them all, as Node's AggregateError
                // classification takes its first child's.
                let first = errors.first().map(|attempt| &attempt.error);
                if first.is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut) {
                    timed_out(cause)
                } else {
                    Self {
                        cause,
                        is_timeout: false,
                        phase: RequestFailedPhase::TcpConnection,
                        error_code: first
                            .and_then(std::io::Error::raw_os_error)
                            .map(|c| format!("OS_{c}")),
                    }
                }
            }
        }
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
    // The check only needed the handshake.
    drop(stream);
    Ok(PortMonitorTimings {
        dns_lookup_in_ms: resolved_at.map(|_| whole_ms(first_attempt_at - started)),
        tcp_connect_in_ms: Some(whole_ms(connected - first_attempt_at)),
        total_connection_in_ms: Some(whole_ms(connected - started)),
    })
}

async fn check_port_with(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
) -> PortMonitorOutcome {
    let max_attempts = retries.saturating_add(1);
    let mut attempts = Vec::new();
    let mut attempt_number = 1u32;
    loop {
        let attempted_at = Utc::now();
        let started = Instant::now();
        let result = port_attempt(resolver, host, port, timeout).await;
        let elapsed_ms = whole_ms(started.elapsed());
        match result {
            Ok(timings) => {
                attempts.push(ProbeAttempt {
                    attempt_number,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: timings.total_connection_in_ms,
                    response_code: None,
                    is_online: true,
                    failure_cause: None,
                });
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
            Err(failure) => {
                attempts.push(ProbeAttempt {
                    attempt_number,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: Some(elapsed_ms),
                    response_code: None,
                    is_online: false,
                    failure_cause: Some(failure.cause.clone()),
                });
                if attempt_number < max_attempts {
                    attempt_number += 1;
                    continue;
                }
                return PortMonitorOutcome {
                    is_online: false,
                    is_timeout: failure.is_timeout,
                    response_time_in_ms: None,
                    port_timings: None,
                    failure_cause: failure.cause.clone(),
                    request_failed_details: Some(RequestFailedDetails {
                        failed_phase: failure.phase,
                        error_code: failure.error_code,
                        error_description: failure.cause,
                        raw_error_message: None,
                    }),
                    probe_attempts: attempts,
                    total_attempts: attempt_number,
                };
            }
        }
    }
}

// ---------------------------------------------------------------------------
// PingMonitor + TCP port 80 fallback
// ---------------------------------------------------------------------------

/// Result of a `PingMonitor` execution (native ICMP or automatic TCP fallback).
#[derive(Debug, Clone)]
pub struct PingMonitorOutcome {
    /// Whether destination responded.
    pub is_online: bool,
    /// Whether check timed out.
    pub is_timeout: bool,
    /// Representative RTT in ms (none when the TCP fallback did not connect).
    pub response_time_in_ms: Option<f64>,
    /// Failure summary string.
    pub failure_cause: String,
    /// Packet-level ICMP statistics (present on native ICMP pings).
    pub ping_response: Option<PingMonitorResponse>,
    /// Populated when ICMP was unavailable/blocked and TCP fallback ran.
    pub ping_fallback: Option<PingFallback>,
    /// Port timings captured when TCP fallback ran.
    pub port_timings: Option<PortMonitorTimings>,
}

/// Computes `PingMonitorResponse` packet loss, min/max/avg RTT, and jitter (population std-dev)
/// from a sequence of sent probe count and observed RTT samples in milliseconds.
pub fn summarize_icmp_samples(packets_sent: u32, rtt_samples_ms: &[f64]) -> PingMonitorResponse {
    let sent = packets_sent.max(1);
    let received = u32::try_from(rtt_samples_ms.len())
        .unwrap_or(sent)
        .min(sent);
    let lost = sent.saturating_sub(received);
    let loss_pct = (f64::from(lost) / f64::from(sent)) * 100.0;

    if rtt_samples_ms.is_empty() {
        return PingMonitorResponse {
            packets_sent: sent,
            packets_received: 0,
            packet_loss_percent: 100.0,
            min_round_trip_time_in_ms: None,
            max_round_trip_time_in_ms: None,
            avg_round_trip_time_in_ms: None,
            jitter_in_ms: None,
            is_reachable: None,
            failure_cause: None,
        };
    }

    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    let mut sum = 0.0;
    for &v in rtt_samples_ms {
        if v < min_v {
            min_v = v;
        }
        if v > max_v {
            max_v = v;
        }
        sum += v;
    }
    let avg = sum / (rtt_samples_ms.len() as f64);
    let variance = rtt_samples_ms
        .iter()
        .map(|&v| {
            let d = v - avg;
            d * d
        })
        .sum::<f64>()
        / (rtt_samples_ms.len() as f64);
    let jitter = variance.sqrt();

    PingMonitorResponse {
        packets_sent: sent,
        packets_received: received,
        packet_loss_percent: loss_pct,
        min_round_trip_time_in_ms: Some(min_v),
        max_round_trip_time_in_ms: Some(max_v),
        avg_round_trip_time_in_ms: Some(avg),
        jitter_in_ms: Some(jitter),
        is_reachable: None,
        failure_cause: None,
    }
}

/// Parses standard Linux/macOS `ping` stdout lines (e.g. `time=1.23 ms`) into RTT samples.
pub fn parse_ping_stdout_rtts(stdout: &str) -> Vec<f64> {
    let mut samples = Vec::new();
    for line in stdout.lines() {
        if let Some(pos) = line.find("time=") {
            let rest = &line[pos + 5..];
            let token = rest
                .split(|c: char| c.is_whitespace() || c == 'm')
                .next()
                .unwrap_or("");
            if let Ok(ms) = token.parse::<f64>() {
                if ms.is_finite() && ms >= 0.0 {
                    samples.push(ms);
                }
            }
        }
    }
    samples
}

/// Executes a Ping check: attempts native ICMP via system `ping` when `icmp_enabled` is true;
/// falls back automatically to TCP `fallback_port` (default 80) emitting `PingFallback` when
/// ICMP is disabled/unavailable (`no-icmp-on-probe`) or permission-denied.
pub async fn check_ping(
    host: &str,
    count: u32,
    timeout: Duration,
    icmp_enabled: bool,
    fallback_port: u16,
) -> PingMonitorOutcome {
    check_ping_with(
        Path::new(PING_PROGRAM),
        PING_GRACE,
        host,
        count,
        timeout,
        icmp_enabled,
        fallback_port,
    )
    .await
}

/// [`check_ping`] running `program` as `ping`, abandoned (and killed) `grace` after `timeout`.
async fn check_ping_with(
    program: &Path,
    grace: Duration,
    host: &str,
    count: u32,
    timeout: Duration,
    icmp_enabled: bool,
    fallback_port: u16,
) -> PingMonitorOutcome {
    let packet_count = count.clamp(1, 10);
    if !icmp_enabled {
        return ping_tcp_fallback(
            host,
            fallback_port,
            timeout,
            PingFallbackCause::NoIcmpOnProbe,
            "ICMP capability disabled or unavailable on probe; checked TCP fallback port",
        )
        .await;
    }

    let timeout_secs = timeout.as_secs().max(1);
    let cmd_res = tokio::time::timeout(
        timeout + grace,
        tokio::process::Command::new(program)
            .arg("-n")
            .arg("-c")
            .arg(packet_count.to_string())
            .arg("-W")
            .arg(timeout_secs.to_string())
            .arg(host)
            .kill_on_drop(true)
            .output(),
    )
    .await;

    match cmd_res {
        Ok(Ok(output)) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            match classify_ping_output(
                host,
                packet_count,
                output.status.success(),
                &stdout,
                &stderr,
            ) {
                Some(outcome) => outcome,
                None => {
                    ping_tcp_fallback(
                        host,
                        fallback_port,
                        timeout,
                        PingFallbackCause::NoIcmpOnProbe,
                        stderr.trim(),
                    )
                    .await
                }
            }
        }
        Ok(Err(e)) => {
            ping_tcp_fallback(
                host,
                fallback_port,
                timeout,
                PingFallbackCause::NoIcmpOnProbe,
                &format!("ping binary unavailable: {e}"),
            )
            .await
        }
        Err(_) => PingMonitorOutcome {
            is_online: false,
            is_timeout: true,
            response_time_in_ms: Some(timeout.as_secs_f64() * 1000.0),
            failure_cause: format!("ICMP ping to {host} timed out"),
            ping_response: Some(summarize_icmp_samples(packet_count, &[])),
            ping_fallback: None,
            port_timings: None,
        },
    }
}

fn classify_ping_output(
    host: &str,
    packet_count: u32,
    success: bool,
    stdout: &str,
    stderr: &str,
) -> Option<PingMonitorOutcome> {
    let stderr_lower = stderr.to_ascii_lowercase();
    if !success
        && (stderr_lower.contains("operation not permitted")
            || stderr_lower.contains("socket:")
            || stderr_lower.contains("permission denied"))
    {
        return None;
    }

    let samples = parse_ping_stdout_rtts(stdout);
    let stats = summarize_icmp_samples(packet_count, &samples);
    let is_online = stats.packets_received > 0;
    let avg_ms = stats.avg_round_trip_time_in_ms.unwrap_or(0.0);
    Some(PingMonitorOutcome {
        is_online,
        is_timeout: !is_online && stderr.trim().is_empty(),
        response_time_in_ms: Some(avg_ms),
        failure_cause: if is_online {
            String::new()
        } else if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            format!("100% packet loss pinging {host}")
        },
        ping_response: Some(stats),
        ping_fallback: None,
        port_timings: None,
    })
}

async fn ping_tcp_fallback(
    host: &str,
    port: u16,
    timeout: Duration,
    cause: PingFallbackCause,
    reason: &str,
) -> PingMonitorOutcome {
    let port_res = check_port(host, port, timeout, 0).await;
    PingMonitorOutcome {
        is_online: port_res.is_online,
        is_timeout: port_res.is_timeout,
        response_time_in_ms: port_res.response_time_in_ms,
        failure_cause: port_res.failure_cause,
        ping_response: None,
        ping_fallback: Some(PingFallback {
            port,
            cause,
            reason: reason.chars().take(500).collect(),
        }),
        port_timings: port_res.port_timings,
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

    /// Evaluates clock offset, round-trip delay, reference ID, and synchronization status.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate(
        &self,
        expected_nonce: &[u8; 8],
        t1_unix_ms: f64,
        t4_unix_ms: f64,
        response_time_in_ms: f64,
        server_address: String,
        port: u16,
        dns_lookup_in_ms: Option<f64>,
    ) -> NtpMonitorResponse {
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

/// Executes a live UDP SNTP v4 query against `host:port` (default 123).
pub async fn check_ntp(host: &str, port: u16, timeout: Duration) -> NtpMonitorResponse {
    check_ntp_with(&SystemResolver, host, port, timeout).await
}

async fn check_ntp_with(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    timeout: Duration,
) -> NtpMonitorResponse {
    match ntp_exchange(resolver, host, port, timeout).await {
        Ok(response) => response,
        Err(failure) => ntp_error_response(failure.cause, failure.is_timeout, failure.phase),
    }
}

/// Why an SNTP exchange failed (reported through [`ntp_error_response`]).
struct NtpFailure {
    cause: String,
    is_timeout: bool,
    phase: RequestFailedPhase,
    /// The request could not leave this probe (`EADDRNOTAVAIL`, `EAFNOSUPPORT`,
    /// `ENETUNREACH`): the only failure the TS `NtpMonitor` tries another address after.
    could_not_send: bool,
}

impl NtpFailure {
    fn new(cause: String, is_timeout: bool, phase: RequestFailedPhase) -> Self {
        Self {
            cause,
            is_timeout,
            phase,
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

/// Asks `candidates` in turn until `deadline`, as the TS `NtpMonitor.exchange` does: the next
/// one only when the request could not even leave this probe for the one before. A missing
/// reply, a refusal or a bad answer ends the attempt.
async fn first_answer<T, F, Fut>(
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
    let first = candidates.iter().map(ToString::to_string).next();
    Err(last_failure.unwrap_or_else(|| {
        NtpFailure::new(
            format!(
                "NTP server {} did not reply within timeout",
                first.unwrap_or_default()
            ),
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
                return Err(NtpFailure::new(
                    format!("DNS resolution failed for '{host}': {e}"),
                    false,
                    RequestFailedPhase::DnsResolution,
                ));
            }
            Err(_) => {
                return Err(NtpFailure::new(
                    format!("DNS resolution timed out for '{host}'"),
                    true,
                    RequestFailedPhase::RequestTimeout,
                ));
            }
        }
    };
    let candidates = ntp_candidates(&addrs);
    if candidates.is_empty() {
        return Err(NtpFailure::new(
            format!("DNS returned no addresses for '{host}'"),
            false,
            RequestFailedPhase::DnsResolution,
        ));
    }
    first_answer(&candidates, deadline, |target| {
        ntp_exchange_with(target, deadline, dns_ms)
    })
    .await
}

/// One SNTP exchange with `target` until `deadline`, on a connected UDP socket as in the TS
/// `NtpMonitor`: the kernel then delivers only the server's datagrams, and reports an ICMP
/// port unreachable as a refusal instead of leaving the check to wait out its time.
async fn ntp_exchange_with(
    target: SocketAddr,
    deadline: tokio::time::Instant,
    dns_ms: Option<f64>,
) -> Result<NtpMonitorResponse, NtpFailure> {
    let socket = UdpSocket::bind(wildcard_bind_addr(target))
        .await
        .map_err(ntp_socket_error("bind", target))?;
    socket
        .connect(target)
        .await
        .map_err(ntp_socket_error("connect", target))?;

    let nonce = NtpPacket::random_transmit_nonce();
    let req_bytes = NtpPacket::build_client_request(nonce);
    let t1_ms = Utc::now().timestamp_millis() as f64;
    let send_start = Instant::now();

    socket
        .send(&req_bytes)
        .await
        .map_err(ntp_socket_error("send", target))?;

    let mut recv_buf = [0u8; 256];
    loop {
        let len = tokio::time::timeout_at(deadline, socket.recv(&mut recv_buf))
            .await
            .map_err(|_| {
                NtpFailure::new(
                    format!("NTP server {target} timed out"),
                    true,
                    RequestFailedPhase::RequestTimeout,
                )
            })?
            .map_err(ntp_socket_error("recv", target))?;
        let t4_ms = Utc::now().timestamp_millis() as f64;
        let rtt_ms = send_start.elapsed().as_secs_f64() * 1000.0;
        if let Ok(reply) = NtpPacket::parse_server_reply(&recv_buf[..len], &nonce) {
            return Ok(reply.evaluate(
                &nonce,
                t1_ms,
                t4_ms,
                rtt_ms,
                target.ip().to_string(),
                target.port(),
                dns_ms,
            ));
        }
        // Not this request's reply: keep waiting for the real one until the deadline.
    }
}

/// Maps a UDP socket error during `step` (`bind`, `connect`, `send`, `recv`) with `target` to
/// an NTP failure.
fn ntp_socket_error(
    step: &'static str,
    target: SocketAddr,
) -> impl FnOnce(std::io::Error) -> NtpFailure {
    move |e| {
        let cause = if e.kind() == std::io::ErrorKind::ConnectionRefused {
            format!(
                "{target} refused the request: nothing is listening for NTP on UDP port {} there (ICMP port unreachable)",
                target.port()
            )
        } else {
            format!("UDP {step} failed: {e}")
        };
        NtpFailure {
            could_not_send: could_not_send(&e),
            ..NtpFailure::new(cause, false, RequestFailedPhase::NetworkError)
        }
    }
}

fn ntp_error_response(
    cause: String,
    is_timeout: bool,
    phase: RequestFailedPhase,
) -> NtpMonitorResponse {
    NtpMonitorResponse {
        is_online: false,
        is_synchronized: false,
        response_time_in_ms: 0.0,
        failure_cause: cause.clone(),
        is_timeout: Some(is_timeout),
        request_failed_details: Some(RequestFailedDetails {
            failed_phase: phase,
            error_code: None,
            error_description: cause,
            raw_error_message: None,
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
}

impl NetworkPathMonitor {
    /// Creates a new `NetworkPathMonitor` bounded to `max_concurrent_traces`.
    pub fn new(max_concurrent_traces: usize) -> Self {
        Self {
            concurrency_sem: Arc::new(Semaphore::new(max_concurrent_traces.max(1))),
        }
    }

    /// Runs a DNS lookup and optional traceroute diagnostic for `destination`.
    pub async fn diagnose(
        &self,
        destination: &str,
        run_traceroute: bool,
        timeout: Duration,
    ) -> NetworkPathTrace {
        self.diagnose_with(
            &SystemResolver,
            Path::new(TRACEROUTE_PROGRAM),
            destination,
            run_traceroute,
            timeout,
        )
        .await
    }

    /// [`Self::diagnose`] resolving through `resolver` and running `traceroute` as traceroute.
    async fn diagnose_with(
        &self,
        resolver: &dyn HostResolver,
        traceroute: &Path,
        destination: &str,
        run_traceroute: bool,
        timeout: Duration,
    ) -> NetworkPathTrace {
        let _permit = self.concurrency_sem.acquire().await.ok();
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
    use crate::test_support::{joined, FakeResolver};
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use tokio::io::AsyncReadExt;
    use tokio::net::unix::pipe;
    use tokio::net::{TcpListener, TcpSocket};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    /// A listener whose accept queue (backlog 0) is already full: Linux drops further SYNs,
    /// so a new connection attempt hangs until the caller gives up. Keep both values alive.
    async fn saturated_listener() -> std::io::Result<(TcpListener, TcpStream)> {
        let socket = TcpSocket::new_v4()?;
        socket.bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
        let listener = socket.listen(0)?;
        let queued = TcpStream::connect(listener.local_addr()?).await?;
        Ok((listener, queued))
    }

    /// Writes an executable `/bin/sh` script `name` into `dir`.
    ///
    /// A child process writes it, so this process never holds it open for writing:
    /// exec'ing a file fails with ETXTBSY ("Text file busy") while any process has it
    /// open for writing, and a child another test thread forks right then keeps a copy
    /// of every descriptor open here until it execs.
    fn write_script(dir: &Path, name: &str, body: &str) -> std::io::Result<PathBuf> {
        let path = dir.join(name);
        std::process::Command::new("/bin/sh")
            .args(["-c", r#"printf '%s' "$1" > "$0""#])
            .arg(&path)
            .arg(format!("#!/bin/sh\n{body}\n"))
            .status()?
            .success()
            .then_some(())
            .ok_or(std::io::Error::other("could not write the script"))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        Ok(path)
    }

    /// A script that announces itself on the FIFO `$0.fifo`, then hangs holding it open.
    const HANGING_SCRIPT: &str = "exec 3> \"$0.fifo\"\necho started >&3\nexec sleep 30";

    /// Creates the FIFO of a [`HANGING_SCRIPT`] at `script` and opens its read end, which
    /// reaches end-of-file once the script has started and its process is gone.
    fn hanging_script_fifo(script: &Path) -> std::io::Result<pipe::Receiver> {
        let fifo = PathBuf::from(format!("{}.fifo", script.display()));
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()?
            .success()
            .then_some(())
            .ok_or(std::io::Error::other("mkfifo failed"))?;
        pipe::OpenOptions::new().open_receiver(&fifo)
    }

    /// Reads everything a [`HANGING_SCRIPT`] wrote to `fifo`, waiting up to 10 s for its exit.
    async fn read_until_script_exits(
        fifo: &mut pipe::Receiver,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let mut announced = String::new();
        tokio::time::timeout(Duration::from_secs(10), fifo.read_to_string(&mut announced))
            .await
            .ok()
            .ok_or("the script process outlived the check")??;
        Ok(announced)
    }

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
        )
        .await;
        assert!(!res.is_online);
        assert!(!res.is_timeout);
        assert_eq!(
            res.failure_cause,
            format!(
                "TCP connect to db.internal:{port} failed on every address: \
                 127.0.0.1:{port}: Connection refused (os error 111); \
                 127.0.0.2:{port}: Connection refused (os error 111)"
            )
        );
        let details = res
            .request_failed_details
            .ok_or("missing failure details")?;
        assert_eq!(details.failed_phase, RequestFailedPhase::TcpConnection);
        assert_eq!(details.error_code.as_deref(), Some("OS_111"));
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
        )
        .await;
        assert!(!res.is_online);
        assert!(res.is_timeout);
        assert_eq!(
            res.failure_cause,
            format!(
                "TCP connect to db.internal:{port} failed on every address: \
                 127.0.0.1:{port}: no answer within 500 ms; \
                 127.0.0.2:{port}: Connection refused (os error 111)"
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
        let closed = check_port("127.0.0.1", 1, Duration::from_secs(5), 1).await;
        assert!(!closed.is_online);
        assert!(!closed.is_timeout);
        assert_eq!(closed.total_attempts, 2);
        assert_eq!(closed.probe_attempts.len(), 2);
        assert_eq!(
            closed.failure_cause,
            "TCP connect to 127.0.0.1:1 failed: Connection refused (os error 111)"
        );
        // A port that did not connect has no response time or timings, as in the TS probe.
        assert_eq!(closed.response_time_in_ms, None);
        assert!(closed.port_timings.is_none());
        let details = closed
            .request_failed_details
            .ok_or("missing failure details")?;
        assert_eq!(details.failed_phase, RequestFailedPhase::TcpConnection);
        assert_eq!(details.error_code.as_deref(), Some("OS_111"));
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

    // -- PingMonitor ---------------------------------------------------------------------

    #[test]
    fn ping_output_parsing_and_statistics() {
        let parsed_rtts = parse_ping_stdout_rtts(
            "64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=10.0 ms\n64 bytes from 1.1.1.1: icmp_seq=2 ttl=57 time=20.0 ms\n",
        );
        assert_eq!(parsed_rtts, vec![10.0, 20.0]);
        // Non-finite, negative and unparsable times are ignored.
        assert!(parse_ping_stdout_rtts("time=NaN ms\ntime=-1 ms\ntime=<1 ms\n").is_empty());

        let stats = summarize_icmp_samples(3, &parsed_rtts);
        assert_eq!(stats.packets_sent, 3);
        assert_eq!(stats.packets_received, 2);
        assert!((stats.avg_round_trip_time_in_ms.unwrap_or(0.0) - 15.0).abs() < 0.01);
        assert!((stats.jitter_in_ms.unwrap_or(0.0) - 5.0).abs() < 0.01);
        assert_eq!(summarize_icmp_samples(2, &[]).packet_loss_percent, 100.0);
    }

    #[test]
    fn icmp_statistics_find_extremes_in_unordered_samples() {
        let stats = summarize_icmp_samples(4, &[20.0, 10.0, 30.0]);
        assert_eq!(stats.min_round_trip_time_in_ms, Some(10.0));
        assert_eq!(stats.max_round_trip_time_in_ms, Some(30.0));
        assert_eq!(stats.avg_round_trip_time_in_ms, Some(20.0));
        assert_eq!(stats.packets_received, 3);
        assert_eq!(stats.packet_loss_percent, 25.0);
    }

    #[test]
    fn ping_output_classification() -> TestResult {
        // Missing ICMP permission -> None (the caller falls back to TCP)
        assert!(classify_ping_output(
            "1.1.1.1",
            1,
            false,
            "",
            "ping: socket: Operation not permitted"
        )
        .is_none());
        let loss = classify_ping_output("1.1.1.1", 2, false, "0 received", "").ok_or("loss")?;
        assert!(
            !loss.is_online && loss.is_timeout && loss.failure_cause.contains("100% packet loss")
        );
        let stderr_err = classify_ping_output("bad", 1, false, "", "Name or service not known")
            .ok_or("stderr")?;
        assert!(!stderr_err.is_online && stderr_err.failure_cause.contains("Name or service"));
        Ok(())
    }

    #[tokio::test]
    async fn ping_falls_back_to_tcp_when_icmp_is_disabled() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let fb = check_ping("127.0.0.1", 3, Duration::from_secs(5), false, port).await;
        assert!(fb.is_online, "{}", fb.failure_cause);
        assert!(fb.ping_response.is_none());
        assert!(fb.port_timings.is_some());
        let meta = fb.ping_fallback.ok_or("missing pingFallback")?;
        assert_eq!(meta.port, port);
        assert_eq!(meta.cause, PingFallbackCause::NoIcmpOnProbe);
        Ok(())
    }

    #[tokio::test]
    async fn ping_reports_round_trip_statistics_from_the_ping_command() -> TestResult {
        let dir = tempfile::tempdir()?;
        let ping = write_script(
            dir.path(),
            "ping",
            "printf '%s\\n' \"$*\" > \"$0.args\"\n\
             echo 'PING 127.0.0.1 (127.0.0.1) 56(84) bytes of data.'\n\
             echo '64 bytes from 127.0.0.1: icmp_seq=1 ttl=64 time=0.040 ms'\n\
             echo '64 bytes from 127.0.0.1: icmp_seq=2 ttl=64 time=0.060 ms'",
        )?;

        let res = check_ping_with(
            &ping,
            Duration::from_secs(5),
            "127.0.0.1",
            2,
            Duration::from_millis(1500),
            true,
            1,
        )
        .await;

        assert!(res.is_online, "{}", res.failure_cause);
        assert!(res.ping_fallback.is_none());
        let rtt = res.response_time_in_ms.ok_or("missing round trip time")?;
        assert!((rtt - 0.05).abs() < 1e-9);
        let stats = res.ping_response.ok_or("missing ping statistics")?;
        assert_eq!(stats.packets_received, 2);
        assert_eq!(stats.packet_loss_percent, 0.0);
        // Numeric output, the packet count, and the timeout in whole seconds.
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ping.args"))?.trim(),
            "-n -c 2 -W 1 127.0.0.1"
        );
        Ok(())
    }

    #[tokio::test]
    async fn ping_falls_back_to_tcp_when_icmp_sockets_are_not_permitted() -> TestResult {
        let dir = tempfile::tempdir()?;
        let ping = write_script(
            dir.path(),
            "ping",
            "echo 'ping: socket: Operation not permitted' >&2\nexit 2",
        )?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();

        let res = check_ping_with(
            &ping,
            Duration::from_secs(5),
            "127.0.0.1",
            1,
            Duration::from_secs(5),
            true,
            port,
        )
        .await;

        assert!(res.is_online, "{}", res.failure_cause);
        assert!(res.ping_response.is_none());
        let meta = res.ping_fallback.ok_or("missing pingFallback")?;
        assert_eq!(meta.port, port);
        assert_eq!(meta.reason, "ping: socket: Operation not permitted");
        Ok(())
    }

    #[tokio::test]
    async fn ping_falls_back_to_tcp_when_the_ping_binary_is_missing() -> TestResult {
        let dir = tempfile::tempdir()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();

        let res = check_ping_with(
            &dir.path().join("no-such-ping"),
            Duration::from_secs(5),
            "127.0.0.1",
            1,
            Duration::from_secs(5),
            true,
            port,
        )
        .await;

        assert!(res.is_online, "{}", res.failure_cause);
        let meta = res.ping_fallback.ok_or("missing pingFallback")?;
        assert!(
            meta.reason.starts_with("ping binary unavailable: "),
            "{}",
            meta.reason
        );
        Ok(())
    }

    #[tokio::test]
    async fn ping_gives_up_on_a_hung_ping_command_and_kills_it() -> TestResult {
        let dir = tempfile::tempdir()?;
        let ping = write_script(dir.path(), "ping", HANGING_SCRIPT)?;
        let mut fifo = hanging_script_fifo(&ping)?;

        let res = check_ping_with(
            &ping,
            Duration::from_millis(900),
            "127.0.0.1",
            1,
            Duration::from_millis(100),
            true,
            1,
        )
        .await;

        assert!(!res.is_online);
        assert!(res.is_timeout);
        assert_eq!(res.failure_cause, "ICMP ping to 127.0.0.1 timed out");
        assert_eq!(
            res.ping_response.map(|r| r.packet_loss_percent),
            Some(100.0)
        );
        // Regression: the abandoned ping process used to keep running.
        assert_eq!(read_until_script_exits(&mut fifo).await?, "started\n");
        Ok(())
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

        let ntp_res = check_ntp("127.0.0.1", port, Duration::from_secs(5)).await;

        joined(server).await??;
        assert!(ntp_res.is_online, "{}", ntp_res.failure_cause);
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

        let ntp_res = check_ntp("127.0.0.1", addr.port(), Duration::from_millis(100)).await;

        joined(server).await??;
        assert!(!ntp_res.is_online);
        assert_eq!(ntp_res.is_timeout, Some(true));
        assert_eq!(
            ntp_res.failure_cause,
            format!("NTP server {addr} timed out")
        );
        Ok(())
    }

    #[tokio::test]
    async fn check_ntp_with_no_time_left_reports_no_reply() -> TestResult {
        let silent = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = silent.local_addr()?;
        let ntp_res = check_ntp("127.0.0.1", addr.port(), Duration::ZERO).await;
        assert_eq!(ntp_res.is_timeout, Some(true));
        assert_eq!(
            ntp_res.failure_cause,
            format!("NTP server {addr} did not reply within timeout")
        );
        Ok(())
    }

    #[tokio::test]
    async fn check_ntp_reports_send_failures() {
        // The limited broadcast address without SO_BROADCAST is refused locally.
        let ntp_res = check_ntp("255.255.255.255", 123, Duration::from_secs(5)).await;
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
        let answered = first_answer(&[v6, v4], deadline, answering_over_v4(true)).await;
        assert_eq!(answered.ok(), Some(v4));

        // The IPv6 request went out and was refused or met silence: that is the verdict.
        let mut asked = Vec::new();
        let v6_exchange = answering_over_v4(false);
        let answered = first_answer(&[v6, v4], deadline, |addr| {
            asked.push(addr);
            v6_exchange(addr)
        })
        .await;
        assert!(answered.is_err_and(|failure| !failure.could_not_send));
        assert_eq!(asked, [v6]);

        // Neither could be sent: the last failure is the verdict.
        let answered: Result<SocketAddr, NtpFailure> = first_answer(&[v6, v4], deadline, |_| {
            std::future::ready(Err(ntp_failure(true)))
        })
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
                "DNS resolution timed out for 'time.example'",
                true,
                RequestFailedPhase::RequestTimeout,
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
        let kod_res =
            parsed_kod.evaluate(&nonce, 1000.0, 1010.0, 10.0, "1.2.3.4".into(), 123, None);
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
        let eval_s2 =
            parsed_s2.evaluate(&nonce, 1000.0, 1005.0, 5.0, "127.0.0.1".into(), 123, None);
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
            .diagnose("127.0.0.1", false, Duration::from_secs(1))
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
}
