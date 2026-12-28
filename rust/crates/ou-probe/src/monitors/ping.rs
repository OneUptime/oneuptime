//! The Ping and IP monitors' check (`PingMonitor.ts`).
//!
//! A check runs the system's `ping` as the TS probe's `ping` library runs it on Linux: five
//! echo requests a fifth of a second apart, each reply waited for as long as the step's
//! timeout, and reads its output as that library reads it. A host that does not answer is
//! tried again a second later as often as the step says, and so is one slower than ten
//! seconds to answer. A host that still does not answer is described as the TS probe
//! describes it, saying so when the failure is the probe's own; and a probe that cannot ping
//! the reference sites itself reports nothing. The poll of a network device pings the same way,
//! with two echo requests a second apart.

use crate::monitors::check_budget::cap_attempt_timeout;
use crate::monitors::network::HostResolver;
use crate::monitors::online_check::OnlineCheck;
use crate::monitors::sql::is_js_space;
use crate::monitors::step_limits::{can_retry, RETRY_PAUSE};
use crate::unreadable::{self, Unreadable};
use crate::wire::{PingMonitorResponse, ProbeAttempt};
use chrono::{DateTime, Utc};
use futures::future::{BoxFuture, FutureExt};
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv6Addr};
use std::path::PathBuf;
use std::time::Duration;

/// The echo requests of an attempt: how many, and the time from one to the next.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Echoes {
    pub(crate) count: u32,
    pub(crate) spacing: Duration,
}

impl Echoes {
    /// A check's, and those of a device's **Ping** button (`PING_PACKET_COUNT`,
    /// `PING_PACKET_SPACING_IN_MS`).
    pub(crate) const OF_A_CHECK: Self = Self {
        count: 5,
        spacing: Duration::from_millis(200),
    };

    /// Those of a network device's poll (`DEVICE_REACHABILITY_PACKET_COUNT`): few, as a probe
    /// polls many devices, and far enough apart for a device that is silent for a moment.
    pub(crate) const OF_A_POLL: Self = Self {
        count: 2,
        spacing: Duration::from_secs(1),
    };

    /// The time from the first to the last.
    fn span(self) -> Duration {
        self.spacing * self.count.saturating_sub(1)
    }
}

/// How often the poll of a network device tries again before the device is Down, one that did
/// not answer and one whose name was not found (`DEVICE_REACHABILITY_RETRIES`).
pub(crate) const DEVICE_RETRIES: u32 = 1;

/// The bytes of data in an echo request: the `ping` library's default `packetSize`.
const PING_PACKET_SIZE: &str = "56";

/// The reply wait of a check that sets none (`DEFAULT_PING_REQUEST_TIMEOUT_IN_MS`).
pub(crate) const DEFAULT_PING_TIMEOUT: Duration = Duration::from_secs(5);

/// The retries of a check that sets none, a reference site's
/// (`DEFAULT_PING_RETRIES_WHEN_UNSET`).
pub(crate) const DEFAULT_PING_RETRIES: u32 = 4;

/// A reply slower than this is tried again, to confirm it.
const SLOW_REPLY_RETRY_AFTER_MS: f64 = 10_000.0;

/// How long a ping still running after its last reply wait is waited for before it is
/// killed. The TS probe waits for it however long it takes; this only keeps a ping that
/// never ends from holding the check for good.
const PING_GRACE: Duration = Duration::from_secs(30);

/// Words in ping's output that mean pinging itself is broken (no ICMP privileges, no binary)
/// rather than that the host is down (`PING_INFRA_FAILURE_MARKERS`).
const PING_INFRA_FAILURE_MARKERS: [&str; 10] = [
    "operation not permitted",
    "permission denied",
    "must be superuser",
    "lacks privilege",
    "cap_net_raw",
    "enoent",
    "socket:",
    "not found",
    "no such file",
    "cannot open",
];

/// Words in ping's output that mean the name never resolved, so nothing was pinged
/// (`PING_NAME_RESOLUTION_MARKERS`).
const PING_NAME_RESOLUTION_MARKERS: [&str; 5] = [
    "name or service not known",
    "temporary failure in name resolution",
    "nodename nor servname provided",
    "unknown host",
    "cannot resolve",
];

/// What the `ping` library rejects with when ping could not be started.
const PING_DID_NOT_RUN: &str = "ping.probe: there was an error while executing the ping program. . Check the path or permissions...";

/// The programs a check runs: `ping` for IPv4 and `ping6` for IPv6, as the `ping` library
/// picks them on Linux, and `fping` for many network devices at once.
#[derive(Debug, Clone)]
pub(crate) struct PingProgram {
    ipv4: PathBuf,
    ipv6: PathBuf,
    many: PathBuf,
    grace: Duration,
}

impl Default for PingProgram {
    fn default() -> Self {
        Self {
            ipv4: PathBuf::from("ping"),
            ipv6: PathBuf::from("ping6"),
            many: PathBuf::from("fping"),
            grace: PING_GRACE,
        }
    }
}

impl PingProgram {
    /// The scripts `ping`, `ping6` and `fping` in `dir`; the first two are killed `grace` after
    /// their last reply wait.
    #[cfg(test)]
    pub(crate) fn in_dir(dir: &std::path::Path, grace: Duration) -> Self {
        Self {
            ipv4: dir.join("ping"),
            ipv6: dir.join("ping6"),
            many: dir.join("fping"),
            grace,
        }
    }

    /// The program that pings many devices at once.
    pub(crate) fn many(&self) -> PathBuf {
        self.many.clone()
    }

    /// What one run that sends `echoes` to `target`, waiting `reply_wait_secs` for each reply,
    /// printed: standard output then standard error. Nothing when ping could not be started,
    /// and an empty output when it was killed for running too long.
    async fn run(
        &self,
        target: &PingTarget,
        echoes: Echoes,
        reply_wait_secs: u64,
    ) -> Option<String> {
        let program = if target.is_ipv6 {
            &self.ipv6
        } else {
            &self.ipv4
        };
        let reply_wait = reply_wait_secs.to_string();
        let count = echoes.count.to_string();
        let spacing_secs = echoes.spacing.as_secs_f64().to_string();
        let mut command = tokio::process::Command::new(program);
        command
            .args([
                "-n",
                "-W",
                &reply_wait,
                "-c",
                &count,
                "-s",
                PING_PACKET_SIZE,
            ])
            .args(["-i", &spacing_secs]);
        #[cfg(target_os = "linux")]
        command.arg("--");
        let run = command
            .arg(&target.address)
            .env("LANG", "C")
            .kill_on_drop(true)
            .output();
        let bound = Duration::from_secs(reply_wait_secs) + echoes.span() + self.grace;
        match tokio::time::timeout(bound, run).await {
            Ok(Ok(output)) => Some(format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )),
            Ok(Err(_)) => None,
            Err(_) => Some(String::new()),
        }
    }
}

/// The address ping is handed, and whether it is an IPv6 one (`getPingTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PingTarget {
    address: String,
    is_ipv6: bool,
}

impl PingTarget {
    /// `host` trimmed, without URL brackets round an IPv6 address, and without a trailing
    /// `:port` (`HostAddressUtil.stripBrackets`, `PingMonitor.getPingTarget`); `None` when
    /// nothing is left or when the target starts with `-` or contains whitespace/control
    /// characters (blocking CLI option injection into `ping`).
    pub(crate) fn new(host: &str) -> Option<Self> {
        let trimmed = host.trim_matches(is_js_space);
        let stripped = if let Some((bracketed, rest)) =
            trimmed.strip_prefix('[').and_then(|s| s.split_once(']'))
        {
            // Accept `[2001:db8::1]` or `[2001:db8::1]:8080`.
            let valid_tail = rest.is_empty()
                || rest
                    .strip_prefix(':')
                    .is_some_and(|p| p.parse::<u16>().is_ok());
            if valid_tail && bracketed.parse::<Ipv6Addr>().is_ok() {
                bracketed
            } else {
                trimmed
            }
        } else if trimmed.parse::<Ipv6Addr>().is_ok() {
            trimmed
        } else if let Some((h, p)) = trimmed.rsplit_once(':') {
            // Strip `:port` from `host:port` / `1.2.3.4:8080`, leaving bare IPv6 intact.
            if !h.contains(':') && p.parse::<u16>().is_ok() {
                h
            } else {
                trimmed
            }
        } else {
            trimmed
        };
        if stripped.is_empty()
            || stripped.starts_with('-')
            || stripped
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || is_js_space(c))
        {
            return None;
        }
        Some(Self {
            is_ipv6: stripped.parse::<Ipv6Addr>().is_ok(),
            address: stripped.to_string(),
        })
    }

    /// Builds a `PingTarget` pinned to a pre-validated IP address.
    pub(crate) fn from_ip(ip: std::net::IpAddr) -> Self {
        Self {
            address: ip.to_string(),
            is_ipv6: ip.is_ipv6(),
        }
    }

    /// The address ping is handed.
    pub(crate) fn address(&self) -> &str {
        &self.address
    }
}

/// How a check pings: with what, how many echoes, waiting how long, trying how often, for which
/// monitor (`None` for a network device or a reference site), and whom it asks whether this
/// probe is online when the host does not answer (`None` for a reference site's ping,
/// `isOnlineCheckRequest`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct PingCheck<'a> {
    pub(crate) program: &'a PingProgram,
    /// Looks a target's name up before each attempt, which then pings the address it gave:
    /// `ping` would look the name up by itself, and ping whatever address it found. `None`
    /// leaves the lookup to `ping`, for a reference site.
    pub(crate) resolver: Option<&'a dyn HostResolver>,
    pub(crate) echoes: Echoes,
    pub(crate) timeout: Duration,
    pub(crate) retries: u32,
    pub(crate) monitor_id: Option<&'a str>,
    pub(crate) online_check: Option<&'a OnlineCheck>,
}

/// A check's outcome (`PingResponse`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PingOutcome {
    pub(crate) is_online: bool,
    /// Whether the probe could send its pings on every attempt and the host answered none. That
    /// another machine reports the host as unreachable is no answer of the host.
    pub(crate) is_timeout: bool,
    /// The average round trip, rounded up to whole milliseconds.
    pub(crate) response_time_in_ms: Option<f64>,
    pub(crate) failure_cause: String,
    pub(crate) probe_attempts: Vec<ProbeAttempt>,
    /// What the pings of the last attempt measured: of a host that answered none of them, that
    /// all were lost. `None` when the probe could not send them.
    pub(crate) ping_response: Option<PingMonitorResponse>,
    /// Numeric IP literal resolved by `ping` from its header line (even when dead).
    pub(crate) resolved_address: Option<String>,
    /// The packets of the last attempt (when `ping` executed), also of a host that answered
    /// none of them.
    pub(crate) statistics: Option<PingMonitorResponse>,
}

/// The wait for each reply of an attempt, in whole seconds (`getReplyWaitInSeconds`): its
/// timeout rounded up, or, when its check's time budget has less left after `echoes` were sent,
/// that rounded down.
fn reply_wait_secs(timeout: Duration, echoes: Echoes) -> u64 {
    let reply_wait = cap_attempt_timeout(timeout, echoes.span());
    if reply_wait >= timeout {
        u64::try_from(timeout.as_nanos().div_ceil(1_000_000_000)).unwrap_or(u64::MAX)
    } else {
        reply_wait.as_secs().max(1)
    }
}

/// Pings `target` as `check` says (`PingMonitor.ping`). `None` when the host did not answer
/// and this probe cannot ping the reference sites either: the check says nothing.
pub(crate) async fn ping(target: &PingTarget, check: PingCheck<'_>) -> Option<PingOutcome> {
    let monitor_id = check.monitor_id.unwrap_or("undefined");
    let host = target.address.as_str();
    let sent = check.echoes.count;
    let mut attempts = Vec::new();
    let mut attempt_number = 1u32;
    let mut last_resolved_address: Option<String> = None;
    let mut last_statistics: Option<PingMonitorResponse> = None;
    let mut is_timeout = true;
    loop {
        let message = format!("Pinging host: {monitor_id}  {host} - Retry: {attempt_number}");
        tracing::debug!("{message}");
        let reply_wait_secs = reply_wait_secs(check.timeout, check.echoes);
        let attempted_at = Utc::now();
        let mut unanswered = None;
        let ran = unreadable::attempt("The host", async {
            let address = address_to_ping(target, &check).await?;
            let run = check.program.run(&address, check.echoes, reply_wait_secs);
            let output = run.await;
            Ok(output.map(|output| (PingReading::of(&output), output)))
        });
        let dead = match ran.await {
            Ok(Some((reading, output))) => {
                if reading.numeric_host.is_some() {
                    last_resolved_address.clone_from(&reading.numeric_host);
                }
                if reading.is_alive() {
                    is_timeout = false;
                    let message = format!("Pinging host {monitor_id} {host} success: {output}");
                    tracing::debug!("{message}");
                    let statistics = reading.statistics(sent);
                    let response_time = statistics.avg_round_trip_time_in_ms.map(f64::ceil);
                    attempts.push(ProbeAttempt {
                        attempt_number,
                        attempted_at,
                        response_received_at: Utc::now(),
                        response_time_in_ms: response_time,
                        response_code: None,
                        is_online: true,
                        failure_cause: None,
                    });
                    if response_time.is_some_and(|ms| ms > SLOW_REPLY_RETRY_AFTER_MS)
                        && can_retry(attempt_number, check.retries)
                    {
                        attempt_number += 1;
                        tokio::time::sleep(RETRY_PAUSE).await;
                        continue;
                    }
                    return Some(PingOutcome {
                        is_online: true,
                        is_timeout,
                        response_time_in_ms: response_time,
                        failure_cause: String::new(),
                        probe_attempts: attempts,
                        ping_response: Some(statistics.clone()),
                        resolved_address: reading.numeric_host.or(last_resolved_address),
                        statistics: Some(statistics),
                    });
                }
                if reading.numeric_host.is_some() || reading.packet_loss.is_some() {
                    last_statistics = Some(reading.statistics(sent));
                }
                let dead = describe_dead_host(target, &output, sent);
                unanswered = dead.is_timeout.then(|| reading.statistics(sent));
                Some(dead)
            }
            Ok(None) => None,
            Err(dead) => Some(dead),
        };
        let is_permanent = dead.as_ref().is_some_and(|dead| dead.is_permanent);
        is_timeout &= dead.as_ref().is_some_and(|dead| dead.is_timeout);
        let error = match (dead, check.monitor_id) {
            (Some(dead), None) => dead.cause,
            (Some(dead), Some(id)) if dead.is_probe_side => {
                format!("{} Monitor ID: {id}", dead.cause)
            }
            (Some(dead), Some(id)) => {
                format!(
                    "Unable to reach host {host}. {} Monitor ID: {id}",
                    dead.cause
                )
            }
            (None, _) => PING_DID_NOT_RUN.to_string(),
        };
        // What the TS probe stores of a monitor: the thrown error's name and its message.
        let failure = match check.monitor_id {
            Some(_) => format!("Error: {error}"),
            None => error,
        };
        let message = format!("Pinging host {monitor_id} {host} error: {failure}");
        tracing::debug!("{message}");
        let response_received_at = Utc::now();
        attempts.push(ProbeAttempt {
            attempt_number,
            attempted_at,
            response_received_at,
            response_time_in_ms: Some(whole_ms_between(attempted_at, response_received_at)),
            response_code: None,
            is_online: false,
            failure_cause: Some(failure.clone()),
        });
        // A probe that cannot ping at all, or cannot send to this address, does not retry.
        if !is_permanent && can_retry(attempt_number, check.retries) {
            attempt_number += 1;
            tokio::time::sleep(RETRY_PAUSE).await;
            continue;
        }
        if let Some(online_check) = check.online_check {
            if !online_check.can_probe_ping_monitors().await {
                let message = format!(
                    "PingMonitor Monitor - Probe is not online. Cannot ping {monitor_id} {host} - ERROR: {failure}"
                );
                tracing::error!("{message}");
                return None;
            }
        }
        return Some(PingOutcome {
            is_online: false,
            is_timeout,
            response_time_in_ms: None,
            failure_cause: failure,
            probe_attempts: attempts,
            ping_response: unanswered,
            resolved_address: last_resolved_address,
            statistics: last_statistics,
        });
    }
}

/// What an attempt pings: `target`, or the address the check's resolver finds for its name.
/// A name without one is the failure it is when `ping` cannot look the name up.
async fn address_to_ping(
    target: &PingTarget,
    check: &PingCheck<'_>,
) -> Result<PingTarget, DeadHost> {
    let host = target.address.as_str();
    let Some(resolver) = check.resolver.filter(|_| host.parse::<IpAddr>().is_err()) else {
        return Ok(target.clone());
    };
    let unresolved = |why: &str| {
        let output = format!("ping: {host}: {why}");
        describe_dead_host(target, &output, check.echoes.count)
    };
    match resolver.lookup_within(check.timeout, host, 0).await {
        Ok(addrs) => addrs
            .first()
            .map(|addr| PingTarget::from_ip(addr.ip()))
            .ok_or_else(|| unresolved("Name or service not known")),
        Err(error) if error.kind() == ErrorKind::TimedOut => {
            Err(unresolved("Temporary failure in name resolution"))
        }
        // An address this probe may not ping: that is not a name that does not exist.
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Err(DeadHost {
            cause: error.to_string(),
            is_probe_side: false,
            is_permanent: true,
            is_timeout: false,
        }),
        Err(error) => {
            tracing::debug!("Could not look up {host}: {error}");
            Err(unresolved("Name or service not known"))
        }
    }
}

/// Whether a reference site answers a ping (`OnlineCheck.canProbeMonitorPingMonitors`): the
/// check a monitor's ping makes, for no monitor and asking no one.
pub(crate) fn ping_reference_site(
    program: PingProgram,
    site: String,
    timeout: Duration,
    retries: u32,
) -> BoxFuture<'static, bool> {
    async move {
        let Some(target) = PingTarget::new(&site) else {
            return false;
        };
        let check = PingCheck {
            program: &program,
            resolver: None,
            echoes: Echoes::OF_A_CHECK,
            timeout,
            retries,
            monitor_id: None,
            online_check: None,
        };
        ping(&target, check)
            .await
            .is_some_and(|outcome| outcome.is_online)
    }
    .boxed()
}

/// The milliseconds between two times as JavaScript dates subtract.
fn whole_ms_between(from: DateTime<Utc>, to: DateTime<Utc>) -> f64 {
    (to.timestamp_millis() - from.timestamp_millis()) as f64
}

/// What a run of ping printed, read as the `ping` library reads it on Linux.
#[derive(Debug, Clone, Default, PartialEq)]
struct PingReading {
    /// Resolved IP literal parsed from ping's header line (`PING host (1.2.3.4) ...`).
    numeric_host: Option<String>,
    /// The round trip of every reply line, in order (`times`).
    times: Vec<f64>,
    /// The summary's packet loss, to three decimals.
    packet_loss: Option<f64>,
    /// The summary's minimum, average, maximum and deviation, to three decimals.
    summary: Option<[f64; 4]>,
}

/// Extracts the resolved numeric IP literal from a `ping`/`ping6` header line
/// (e.g. `PING core-sw-01.corp (10.20.0.1) 56(84) bytes of data.`).
fn parse_ping_header_ip(line: &str) -> Option<String> {
    // 1. Check parenthesized tokens: `PING host (10.20.0.1) ...` or `PING host(2001:db8::1 (2001:db8::1))`
    let mut rest = line;
    while let Some(open) = rest.find('(') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(')') else {
            break;
        };
        let inside = &after_open[..close];
        for part in inside.split([' ', '\t', '(', ')']) {
            let trimmed = part.trim_end_matches(':');
            if trimmed.parse::<IpAddr>().is_ok() {
                return Some(trimmed.to_string());
            }
        }
        rest = &after_open[close + 1..];
    }
    // 2. Fallback for BSD/macOS `PING6(...) ::1 --> 2001:db8::1`
    if let Some((_, rhs)) = line.split_once("-->") {
        if let Some(tok) = rhs.split_whitespace().next() {
            let trimmed = tok.trim_end_matches([',', ':']);
            if trimmed.parse::<IpAddr>().is_ok() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Where the `ping` library is in ping's output.
enum ReadingState {
    Header,
    Body,
    Footer,
    End,
}

impl PingReading {
    fn of(output: &str) -> Self {
        let mut reading = Self::default();
        let mut state = ReadingState::Header;
        for line in output.split('\n') {
            let line = line
                .strip_suffix('\r')
                .unwrap_or(line)
                .trim_end_matches(' ');
            if line.is_empty() {
                continue;
            }
            match state {
                ReadingState::Header => {
                    reading.numeric_host = parse_ping_header_ip(line);
                    state = ReadingState::Body;
                }
                ReadingState::Body => {
                    if line.matches('=').count() >= 3 {
                        if let Some(time) = round_trip(line) {
                            reading.times.push(time);
                        }
                    }
                    if line.contains("---") {
                        state = ReadingState::Footer;
                    }
                }
                ReadingState::Footer => {
                    if let Some(loss) = packet_loss(line) {
                        reading.packet_loss = Some(loss);
                    }
                    if line.matches('/').count() >= 3 {
                        let figures: Vec<f64> =
                            number_runs(line).take(4).map(parse_float_prefix).collect();
                        if let [min, avg, max, deviation] = figures[..] {
                            reading.summary = Some([min, avg, max, deviation]);
                        }
                        state = ReadingState::End;
                    }
                }
                ReadingState::End => {}
            }
        }
        reading
    }

    /// Whether any reply was read (`alive`).
    fn is_alive(&self) -> bool {
        !self.times.is_empty()
    }

    /// The packet statistics of an attempt that sent `packets_sent` (`getPacketStatistics`):
    /// the summary's figures where it gave them, else worked out from the replies.
    fn statistics(&self, packets_sent: u32) -> PingMonitorResponse {
        let times: Vec<f64> = self
            .times
            .iter()
            .copied()
            .filter(|t| t.is_finite())
            .collect();
        let received = times.len();
        let summary = |index: usize| {
            self.summary
                .map(|figures| to_three_decimals(figures[index]))
                .filter(|figure| figure.is_finite())
        };
        let packet_loss = self
            .packet_loss
            .map(to_three_decimals)
            .filter(|loss| loss.is_finite())
            .unwrap_or_else(|| {
                (f64::from(packets_sent) - received as f64) / f64::from(packets_sent) * 100.0
            });
        let mean = (!times.is_empty()).then(|| times.iter().sum::<f64>() / received as f64);
        let avg = summary(1).or(mean);
        let deviation = summary(3).or_else(|| {
            avg.filter(|_| !times.is_empty()).map(|avg| {
                let variance =
                    times.iter().map(|t| (t - avg).powi(2)).sum::<f64>() / received as f64;
                variance.sqrt()
            })
        });
        PingMonitorResponse {
            packets_sent,
            packets_received: u32::try_from(received).unwrap_or(u32::MAX),
            packet_loss_percent: round_to_hundredths(packet_loss),
            min_round_trip_time_in_ms: summary(0)
                .or_else(|| times.iter().copied().reduce(f64::min)),
            max_round_trip_time_in_ms: summary(2)
                .or_else(|| times.iter().copied().reduce(f64::max)),
            avg_round_trip_time_in_ms: avg,
            jitter_in_ms: deviation.map(round_to_hundredths),
            is_reachable: None,
            failure_cause: None,
        }
    }
}

/// The round trip a reply line gives: the first run of digits and dots followed by "ms".
fn round_trip(line: &str) -> Option<f64> {
    let bytes = line.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if !is_number_byte(bytes[at]) {
            at += 1;
            continue;
        }
        let end = at
            + bytes[at..]
                .iter()
                .take_while(|b| is_number_byte(**b))
                .count();
        if line[end..].trim_start_matches(' ').starts_with("ms") {
            return Some(parse_float_prefix(&line[at..end]));
        }
        at = end;
    }
    None
}

/// The packet loss a summary line gives: the run of digits and dots between a space and "%".
fn packet_loss(line: &str) -> Option<f64> {
    let bytes = line.as_bytes();
    (0..bytes.len())
        .filter(|at| bytes[*at] == b' ')
        .find_map(|space| {
            let run = bytes[space + 1..]
                .iter()
                .take_while(|b| is_number_byte(**b))
                .count();
            let end = space + 1 + run;
            (run > 0 && bytes.get(end) == Some(&b'%'))
                .then(|| parse_float_prefix(&line[space + 1..end]))
        })
}

/// Every run of digits and dots in `line`, in order.
fn number_runs(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|run| !run.is_empty())
}

fn is_number_byte(byte: u8) -> bool {
    byte.is_ascii_digit() || byte == b'.'
}

/// `parseFloat` of a run of digits and dots: its longest leading number, or NaN.
fn parse_float_prefix(run: &str) -> f64 {
    let integer = run.bytes().take_while(u8::is_ascii_digit).count();
    let fraction = run[integer..].strip_prefix('.').map_or(0, |rest| {
        1 + rest.bytes().take_while(u8::is_ascii_digit).count()
    });
    run[..integer + fraction].parse().unwrap_or(f64::NAN)
}

/// `Number(value.toFixed(3))`.
fn to_three_decimals(value: f64) -> f64 {
    format!("{value:.3}").parse().unwrap_or(f64::NAN)
}

/// `Math.round(value * 100) / 100`.
fn round_to_hundredths(value: f64) -> f64 {
    let scaled = value * 100.0;
    let floor = scaled.floor();
    let rounded = if scaled - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    };
    rounded / 100.0
}

/// Why a host did not answer (`DeadHostDescription`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct DeadHost {
    cause: String,
    /// The cause is certainly this probe's, so it is not worded as a verdict on the host.
    is_probe_side: bool,
    /// The probe cannot ping, or cannot send to this address, and retrying will not change
    /// that.
    is_permanent: bool,
    /// The probe could send the pings, and the host answered none of them.
    is_timeout: bool,
}

impl From<Unreadable> for DeadHost {
    fn from(unreadable: Unreadable) -> Self {
        Self {
            cause: unreadable.to_string(),
            is_probe_side: true,
            is_permanent: false,
            is_timeout: false,
        }
    }
}

/// Why ping's run at `target` saw no reply (`describeDeadHost`): the probe's failure where
/// its output says the probe could not send or cannot ping, else the name not resolving,
/// else no reply to any of the `sent` echoes.
fn describe_dead_host(target: &PingTarget, output: &str, sent: u32) -> DeadHost {
    let host = target.address.as_str();
    let output = output.trim_matches(is_js_space);
    let told = without_host(output, host).to_lowercase();
    let has_marker = |markers: &[&str]| markers.iter().any(|marker| told.contains(marker));
    let failure = SendFailure::in_output(output);
    if let Some(failure) = failure.as_ref().filter(|_| target.is_ipv6) {
        return DeadHost {
            cause: failure.describe_for_ipv6(host),
            is_probe_side: true,
            is_permanent: true,
            is_timeout: false,
        };
    }
    if has_marker(&PING_INFRA_FAILURE_MARKERS) {
        return DeadHost {
            cause: format!(
                "ICMP ping is not usable on this probe: {}",
                js_prefix(output, 200)
            ),
            is_probe_side: true,
            is_permanent: true,
            is_timeout: false,
        };
    }
    if let Some(failure) = failure {
        return DeadHost {
            cause: failure.describe_for_ipv4(host),
            is_probe_side: failure.is_certain(),
            is_permanent: failure.is_certain(),
            is_timeout: !failure.is_certain(),
        };
    }
    if has_marker(&PING_NAME_RESOLUTION_MARKERS) {
        return DeadHost {
            cause: format!(
                "This probe could not resolve {host}: {}",
                js_prefix(output, 200)
            ),
            is_probe_side: false,
            is_permanent: false,
            is_timeout: false,
        };
    }
    DeadHost {
        cause: format!("No ICMP echo reply from {host} ({sent} sent)"),
        is_probe_side: false,
        is_permanent: false,
        is_timeout: could_send(output),
    }
}

/// `output` without the words that name `host`: "ping: websocket: Name or service not known" is
/// not about a socket.
fn without_host(output: &str, host: &str) -> String {
    let bare = |word: &str| {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric());
        word.to_lowercase()
    };
    let host = bare(host);
    let words = output.split_whitespace().filter(|word| bare(word) != host);
    words.collect::<Vec<_>>().join(" ")
}

/// Whether ping, which printed `output` and no reply, tells of no failure of its own. A warning,
/// such as "ping: warning: got ICMP 3 (Destination Unreachable)", is none.
fn could_send(output: &str) -> bool {
    !output.lines().any(|line| {
        let line = line.trim().to_lowercase();
        ["ping: ", "ping6: "]
            .iter()
            .filter_map(|name| line.strip_prefix(name))
            .any(|failure| !failure.starts_with("warning: "))
    })
}

/// What kept ping or traceroute from sending, as its output says (`ProbeNetworkFailureKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendFailureKind {
    /// No local address of the destination's family to send from.
    NoSourceAddress,
    /// The probe's kernel has the address family switched off.
    AddressFamilyNotSupported,
    /// No route for the destination's network.
    NetworkUnreachable,
    /// "No route to host", which a dead host on the probe's own network also gets.
    NoRouteToHost,
}

/// The words in the output that show each kind, most specific first (`OUTPUT_MARKERS`).
const SEND_FAILURE_MARKERS: [(&str, SendFailureKind); 7] = [
    (
        "cannot assign requested address",
        SendFailureKind::NoSourceAddress,
    ),
    (
        "can't assign requested address",
        SendFailureKind::NoSourceAddress,
    ),
    (
        "address family not supported",
        SendFailureKind::AddressFamilyNotSupported,
    ),
    (
        "network is unreachable",
        SendFailureKind::NetworkUnreachable,
    ),
    ("no route to host", SendFailureKind::NoRouteToHost),
    // The same in the words of another C library.
    ("host is unreachable", SendFailureKind::NoRouteToHost),
    ("unreachable host", SendFailureKind::NoRouteToHost),
];

/// The longest line of output quoted.
const MAX_DETAIL_CHARS: usize = 200;

/// A failure to send that the output of ping or traceroute shows
/// (`ProbeNetworkFailureUtil.classifyOutput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SendFailure {
    kind: SendFailureKind,
    /// The line of output that shows it.
    detail: String,
}

impl SendFailure {
    pub(super) fn in_output(output: &str) -> Option<Self> {
        let lower = output.to_lowercase();
        SEND_FAILURE_MARKERS
            .iter()
            .find(|(marker, _)| lower.contains(marker))
            .map(|(marker, kind)| Self {
                kind: *kind,
                detail: detail_line(output, marker),
            })
    }

    /// Whether only the probe can have failed so: anything but "no route to host".
    fn is_certain(&self) -> bool {
        self.kind != SendFailureKind::NoRouteToHost
    }

    /// The cause for an IPv6 address (`describe` with `isIPv6Destination`).
    fn describe_for_ipv6(&self, host: &str) -> String {
        let detail = &self.detail;
        if self.is_certain() {
            format!("This probe cannot send IPv6 traffic ({detail}), so {host} was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether {host} is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.")
        } else {
            format!("This probe could not reach {host} over IPv6 ({detail}). Most likely this probe has no IPv6 route rather than {host} being down. Monitor IPv6 destinations from a probe that has IPv6 connectivity.")
        }
    }

    /// The cause for an IPv4 address or a name (`describe`).
    fn describe_for_ipv4(&self, host: &str) -> String {
        let detail = &self.detail;
        match self.kind {
            SendFailureKind::NoRouteToHost => format!(
                "This probe may have no route to {host} ({detail}); {host} itself may also be down."
            ),
            SendFailureKind::NetworkUnreachable => {
                format!("This probe has no route to {host}: {detail}.")
            }
            SendFailureKind::NoSourceAddress | SendFailureKind::AddressFamilyNotSupported => {
                format!("This probe could not send traffic to {host} ({detail}), so {host} was never contacted. The failure is on the probe, not on {host}.")
            }
        }
    }

    /// The cause as a part of the sentence about a traceroute (`describeClause`).
    pub(super) fn clause(&self, host: &str, is_ipv6: bool) -> String {
        let detail = &self.detail;
        match self.kind {
            _ if is_ipv6 && self.is_certain() => {
                format!("this probe cannot send IPv6 traffic ({detail})")
            }
            _ if is_ipv6 => format!("this probe most likely has no IPv6 route ({detail})"),
            SendFailureKind::NoRouteToHost => format!(
                "this probe may have no route to {host} ({detail}); {host} itself may also be down"
            ),
            SendFailureKind::NetworkUnreachable => {
                format!("this probe has no route to {host} ({detail})")
            }
            SendFailureKind::NoSourceAddress | SendFailureKind::AddressFamilyNotSupported => {
                format!("this probe could not send traffic to {host} ({detail})")
            }
        }
    }
}

/// The first line of `text` holding `marker` (`getDetail`), trimmed, without trailing dots,
/// and at most 200 characters long.
fn detail_line(text: &str, marker: &str) -> String {
    let line = text
        .split('\n')
        .map(|line| line.trim_matches(is_js_space))
        .filter(|line| !line.is_empty())
        .find(|line| line.to_lowercase().contains(marker))
        .unwrap_or_default();
    js_prefix(line.trim_end_matches('.'), MAX_DETAIL_CHARS)
}

/// The first `units` UTF-16 code units of `text` (`substring(0, units)`), never splitting a
/// character.
pub(crate) fn js_prefix(text: &str, units: usize) -> String {
    let mut taken = 0;
    text.chars()
        .take_while(|c| {
            taken += c.len_utf16();
            taken <= units
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        capture_logs, fake_ping, hanging_script_fifo, read_until_script_exits, write_script,
        HANGING_SCRIPT, PING_ANSWERED as ANSWERED, PING_UNANSWERED as UNANSWERED,
    };
    use tokio::time::Instant;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What ping prints when a router answers in place of the host.
    const UNREACHABLE: &str = "PING 192.0.2.1 (192.0.2.1) 56(84) bytes of data.
From 10.0.0.1 icmp_seq=1 Destination Host Unreachable
From 10.0.0.1 icmp_seq=2 Destination Host Unreachable

--- 192.0.2.1 ping statistics ---
5 packets transmitted, 0 received, +2 errors, 100% packet loss, time 820ms
";

    #[tokio::test]
    async fn the_reply_wait_is_cut_to_what_the_check_has_left() {
        // Uncut, the timeout rounded up to whole seconds.
        let echoes = Echoes::OF_A_CHECK;
        assert_eq!(reply_wait_secs(Duration::from_millis(1_500), echoes), 2);
        // Cut, what is left after the packets' spacing, rounded down, at least a second.
        let wait = |budget: u64| {
            crate::monitors::check_budget::run(Some(Duration::from_secs(budget)), async {
                reply_wait_secs(Duration::from_secs(5), echoes)
            })
        };
        assert_eq!(wait(3).await, 2);
        assert_eq!(wait(1).await, 1);
    }

    #[test]
    fn a_failure_to_send_is_told_in_the_words_the_dashboard_knows() {
        for (output, is_ipv6, expected) in [
            (
                "connect: Address family not supported by protocol.",
                true,
                "this probe cannot send IPv6 traffic (connect: Address family not supported by protocol)",
            ),
            (
                "connect: No route to host",
                true,
                "this probe most likely has no IPv6 route (connect: No route to host)",
            ),
            (
                "connect: No route to host",
                false,
                "this probe may have no route to db.example.com (connect: No route to host); db.example.com itself may also be down",
            ),
            (
                "connect: Network is unreachable",
                false,
                "this probe has no route to db.example.com (connect: Network is unreachable)",
            ),
            (
                "bind: Cannot assign requested address",
                false,
                "this probe could not send traffic to db.example.com (bind: Cannot assign requested address)",
            ),
        ] {
            let failure = SendFailure::in_output(output);
            let clause = failure.map(|failure| failure.clause("db.example.com", is_ipv6));
            assert_eq!(clause.as_deref(), Some(expected));
        }
        assert_eq!(
            SendFailure::in_output("send: Operation not permitted"),
            None
        );
    }

    fn check(program: &PingProgram, retries: u32) -> PingCheck<'_> {
        PingCheck {
            program,
            resolver: None,
            echoes: Echoes::OF_A_CHECK,
            timeout: Duration::from_millis(1500),
            retries,
            monitor_id: Some("mon-1"),
            online_check: None,
        }
    }

    fn target(host: &str) -> Result<PingTarget, Box<dyn std::error::Error>> {
        Ok(PingTarget::new(host).ok_or("no target")?)
    }

    async fn bounded(
        future: impl std::future::Future<Output = Option<PingOutcome>>,
    ) -> Result<PingOutcome, Box<dyn std::error::Error>> {
        Ok(tokio::time::timeout(Duration::from_secs(20), future)
            .await?
            .ok_or("the check reported nothing")?)
    }

    /// A cloud probe's online check whose ping round pings 127.0.0.1 with a ping in `dir`
    /// that answers.
    fn online(dir: &std::path::Path) -> Result<OnlineCheck, Box<dyn std::error::Error>> {
        fake_ping(dir, "ping", ANSWERED, 0)?;
        let program = PingProgram::in_dir(dir, Duration::from_secs(5));
        Ok(OnlineCheck::asking(Vec::new()).pinging(vec!["127.0.0.1".into()], program))
    }

    #[tokio::test]
    async fn a_host_that_answers_reports_its_round_trips() -> TestResult {
        let dir = tempfile::tempdir()?;
        fake_ping(dir.path(), "ping", ANSWERED, 0)?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        let res = bounded(ping(&target(" 127.0.0.1 ")?, check(&program, 3))).await?;
        #[cfg(target_os = "linux")]
        let expected_args = "-n -W 2 -c 5 -s 56 -i 0.2 -- 127.0.0.1 LANG=C\n";
        #[cfg(not(target_os = "linux"))]
        let expected_args = "-n -W 2 -c 5 -s 56 -i 0.2 127.0.0.1 LANG=C\n";
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ping.args"))?,
            expected_args
        );
        assert!(res.is_online);
        assert!(!res.is_timeout);
        assert_eq!(res.failure_cause, "");
        assert_eq!(res.response_time_in_ms, Some(1.0));
        assert_eq!(
            res.ping_response,
            Some(PingMonitorResponse {
                packets_sent: 5,
                packets_received: 5,
                packet_loss_percent: 0.0,
                min_round_trip_time_in_ms: Some(0.041),
                max_round_trip_time_in_ms: Some(0.06),
                avg_round_trip_time_in_ms: Some(0.05),
                jitter_in_ms: Some(0.01),
                is_reachable: None,
                failure_cause: None,
            })
        );
        assert_eq!(res.probe_attempts.len(), 1);
        let attempt = res.probe_attempts.first().ok_or("no attempt")?;
        assert_eq!(attempt.attempt_number, 1);
        assert!(attempt.is_online);
        assert_eq!(attempt.response_time_in_ms, Some(1.0));
        assert_eq!(attempt.failure_cause, None);
        Ok(())
    }

    #[tokio::test]
    async fn an_ipv6_address_is_pinged_with_ping6_without_its_brackets() -> TestResult {
        let dir = tempfile::tempdir()?;
        fake_ping(
            dir.path(),
            "ping6",
            &ANSWERED.replace("127.0.0.1", "::1"),
            0,
        )?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        let check = PingCheck {
            timeout: Duration::from_millis(1),
            ..check(&program, 0)
        };
        let res = bounded(ping(&target("[::1]")?, check)).await?;
        assert!(res.is_online);
        #[cfg(target_os = "linux")]
        let expected_args = "-n -W 1 -c 5 -s 56 -i 0.2 -- ::1 LANG=C\n";
        #[cfg(not(target_os = "linux"))]
        let expected_args = "-n -W 1 -c 5 -s 56 -i 0.2 ::1 LANG=C\n";
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ping6.args"))?,
            expected_args
        );
        Ok(())
    }

    #[test]
    fn targets_lose_their_brackets_only_round_an_ipv6_address() {
        let address = |host: &str| PingTarget::new(host).map(|t| (t.address, t.is_ipv6));
        assert_eq!(address("[2001:db8::1]"), Some(("2001:db8::1".into(), true)));
        assert_eq!(address("2001:db8::1"), Some(("2001:db8::1".into(), true)));
        assert_eq!(
            address("[example.com]"),
            Some(("[example.com]".into(), false))
        );
        assert_eq!(
            address("example.com:8080"),
            Some(("example.com".into(), false))
        );
        assert_eq!(
            address("[2001:db8::1]:8080"),
            Some(("2001:db8::1".into(), true))
        );
        assert_eq!(address(" \t"), None);
        assert_eq!(address("[]"), Some(("[]".into(), false)));
    }

    #[tokio::test]
    async fn option_like_and_whitespace_ping_targets_are_rejected_without_spawning_ping(
    ) -> TestResult {
        let dir = tempfile::tempdir()?;
        fake_ping(dir.path(), "ping", ANSWERED, 0)?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));

        for bad in [
            "-f",
            "-c999999",
            "--version",
            " -Ieth0",
            "-Ieth0:80",
            "1.1.1.1 -f",
            "example.com\t-f",
            "example.com\n-f",
            "example.com\x00evil",
            "127.0.0.1\u{00a0}-f",
        ] {
            assert_eq!(
                PingTarget::new(bad),
                None,
                "expected PingTarget::new({bad:?}) to reject option/whitespace/control input"
            );
            assert!(
                !ping_reference_site(program.clone(), bad.to_string(), DEFAULT_PING_TIMEOUT, 0)
                    .await,
                "expected ping_reference_site({bad:?}) to fail without spawning ping"
            );
        }

        // Proof that `ping` was never executed for any rejected target.
        assert!(
            !dir.path().join("ping.args").exists(),
            "ping executable must not be spawned for rejected targets"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_host_that_does_not_answer_is_tried_again_a_second_later() -> TestResult {
        let dir = tempfile::tempdir()?;
        fake_ping(dir.path(), "ping", UNANSWERED, 1)?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        let reference = tempfile::tempdir()?;
        let online_check = online(reference.path())?;
        let started = Instant::now();
        let check = PingCheck {
            online_check: Some(&online_check),
            ..check(&program, 1)
        };
        let res = bounded(ping(&target("192.0.2.1")?, check)).await?;
        assert!(started.elapsed() >= RETRY_PAUSE);
        let cause = "Error: Unable to reach host 192.0.2.1. No ICMP echo reply from 192.0.2.1 (5 sent) Monitor ID: mon-1";
        assert!(!res.is_online);
        assert!(res.is_timeout);
        assert_eq!(res.failure_cause, cause);
        assert_eq!(res.response_time_in_ms, None);
        // It lost every packet, and there is no reply to time.
        assert_eq!(
            res.ping_response,
            Some(PingMonitorResponse {
                packets_sent: 5,
                packets_received: 0,
                packet_loss_percent: 100.0,
                min_round_trip_time_in_ms: None,
                max_round_trip_time_in_ms: None,
                avg_round_trip_time_in_ms: None,
                jitter_in_ms: None,
                is_reachable: None,
                failure_cause: None,
            })
        );
        let numbers: Vec<u32> = res
            .probe_attempts
            .iter()
            .map(|a| a.attempt_number)
            .collect();
        assert_eq!(numbers, [1, 2]);
        for attempt in &res.probe_attempts {
            assert!(!attempt.is_online);
            assert_eq!(attempt.failure_cause.as_deref(), Some(cause));
            assert!(attempt.response_time_in_ms.is_some_and(|ms| ms >= 0.0));
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_cannot_ping_does_not_retry() -> TestResult {
        let dir = tempfile::tempdir()?;
        fake_ping(
            dir.path(),
            "ping",
            "ping: socket: Operation not permitted",
            2,
        )?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        let res = bounded(ping(&target("192.0.2.1")?, check(&program, 3))).await?;
        assert_eq!(
            res.failure_cause,
            "Error: ICMP ping is not usable on this probe: ping: socket: Operation not permitted Monitor ID: mon-1"
        );
        assert_eq!(res.ping_response, None);
        assert_eq!(res.probe_attempts.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_ping_that_could_not_start_is_tried_again() -> TestResult {
        let dir = tempfile::tempdir()?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        let res = bounded(ping(&target("192.0.2.1")?, check(&program, 1))).await?;
        assert_eq!(res.failure_cause, format!("Error: {PING_DID_NOT_RUN}"));
        assert_eq!(res.ping_response, None);
        assert_eq!(res.probe_attempts.len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_reply_slower_than_ten_seconds_is_tried_again() -> TestResult {
        let dir = tempfile::tempdir()?;
        let slow = ANSWERED.replace("0.041/0.050/", "0.041/10000.250/");
        // The first run answers slowly, the second quickly.
        write_script(
            dir.path(),
            "ping",
            &format!(
                "if [ -e \"$0.ran\" ]; then cat <<'OUTPUT'\n{ANSWERED}\nOUTPUT\nelse touch \"$0.ran\"; cat <<'OUTPUT'\n{slow}\nOUTPUT\nfi"
            ),
        )?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        let res = bounded(ping(&target("127.0.0.1")?, check(&program, 1))).await?;
        assert_eq!(res.response_time_in_ms, Some(1.0));
        let times: Vec<Option<f64>> = res
            .probe_attempts
            .iter()
            .map(|a| a.response_time_in_ms)
            .collect();
        assert_eq!(times, [Some(10_001.0), Some(1.0)]);

        // Without a retry left, the slow answer stands.
        std::fs::remove_file(dir.path().join("ping.ran"))?;
        let res = bounded(ping(&target("127.0.0.1")?, check(&program, 0))).await?;
        assert_eq!(res.response_time_in_ms, Some(10_001.0));
        assert_eq!(res.probe_attempts.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_cannot_ping_the_reference_sites_reports_nothing() -> TestResult {
        let dir = tempfile::tempdir()?;
        fake_ping(dir.path(), "ping", UNANSWERED, 1)?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        // The reference site is pinged with the same program, and does not answer either.
        let online_check =
            OnlineCheck::asking(Vec::new()).pinging(vec!["192.0.2.9".to_string()], program.clone());
        let (logs, _guard) = capture_logs();
        let check = PingCheck {
            online_check: Some(&online_check),
            ..check(&program, 0)
        };
        let res = tokio::time::timeout(Duration::from_secs(20), ping(&target("192.0.2.1")?, check))
            .await?;
        assert_eq!(res, None);
        assert_eq!(
            logs.count("PingMonitor Monitor - Probe is not online. Cannot ping mon-1 192.0.2.1 - ERROR: Error: Unable to reach host 192.0.2.1."),
            1
        );
        // A reference site that answers: the check is reported.
        fake_ping(dir.path(), "ping", ANSWERED, 0)?;
        assert!(
            ping_reference_site(program.clone(), "127.0.0.1".into(), DEFAULT_PING_TIMEOUT, 0).await
        );
        assert!(!ping_reference_site(program, " ".into(), DEFAULT_PING_TIMEOUT, 0).await);
        Ok(())
    }

    #[tokio::test]
    async fn a_check_is_timed_out_when_the_host_answered_no_ping_of_any_attempt() -> TestResult {
        // Beside that, the packet loss of the last attempt: none when that could not send a ping.
        let slow = ANSWERED.replace("0.041/0.050/", "0.041/10000.250/");
        let not_sent = "ping: sendmsg: Invalid argument";
        let runs = [
            (UNANSWERED, UNANSWERED, false, true, Some(100.0)),
            (UNANSWERED, UNREACHABLE, false, true, Some(100.0)),
            (UNREACHABLE, UNANSWERED, false, true, Some(100.0)),
            (UNANSWERED, not_sent, false, false, None),
            (not_sent, UNANSWERED, false, false, Some(100.0)),
            (UNANSWERED, ANSWERED, true, false, Some(0.0)),
            (slow.as_str(), UNANSWERED, false, false, Some(100.0)),
        ];
        let checks = runs.map(|(first, second, is_online, is_timeout, loss)| async move {
            let dir = tempfile::tempdir()?;
            let script = format!(
                "if [ -e \"$0.ran\" ]; then cat <<'OUTPUT'\n{second}\nOUTPUT\nelse touch \"$0.ran\"; cat <<'OUTPUT'\n{first}\nOUTPUT\nfi"
            );
            write_script(dir.path(), "ping", &script)?;
            let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
            let res = bounded(ping(&target("192.0.2.1")?, check(&program, 1))).await?;
            let said = (res.is_online, res.is_timeout, res.probe_attempts.len());
            assert_eq!(said, (is_online, is_timeout, 2), "{first}\n{second}");
            let lost = res.ping_response.map(|packets| packets.packet_loss_percent);
            assert_eq!(lost, loss, "{first}\n{second}");
            TestResult::Ok(())
        });
        futures::future::try_join_all(checks).await?;
        Ok(())
    }

    #[test]
    fn a_ping_without_an_answer_of_the_host_has_timed_out_when_the_probe_could_send() -> TestResult
    {
        let host = target("192.0.2.1")?;
        for output in [
            // Silence, in the words of two kinds of ping.
            UNANSWERED,
            "PING 192.0.2.1: 56 data bytes\nRequest timeout for icmp_seq 0\n",
            // Nobody answered for the address, or a router answered in place of the host.
            UNREACHABLE,
            "ping: sendmsg: No route to host",
            "ping: sendto: Host is unreachable",
            "From 10.0.0.1 icmp_seq=1 Destination Net Unreachable",
            "From 10.0.0.1 icmp_seq=1 Time to live exceeded",
            "92 bytes from 10.0.0.1: Destination Net Unreachable",
            "ping: warning: got ICMP 3 (Destination Unreachable)",
        ] {
            assert!(describe_dead_host(&host, output, 5).is_timeout, "{output}");
        }
        for output in [
            "ping: socket: Operation not permitted",
            "ping: sendmsg: Operation not permitted",
            "ping: connect: Network is unreachable",
            "ping: sendmsg: Cannot assign requested address",
            "ping: sendmsg: Invalid argument",
            "ping: host.example: Name or service not known",
            "ping: bad address 'host.example'",
        ] {
            assert!(!describe_dead_host(&host, output, 5).is_timeout, "{output}");
        }
        // "No route to host" for an IPv6 address says that the probe has no IPv6 route.
        let host = target("2001:db8::1")?;
        for (output, is_timeout) in [
            (
                "From 2001:db8::9 icmp_seq=1 Destination unreachable: Address unreachable",
                true,
            ),
            ("ping: sendmsg: No route to host", false),
            ("ping: connect: Network is unreachable", false),
        ] {
            let dead = describe_dead_host(&host, output, 5);
            assert_eq!(dead.is_timeout, is_timeout, "{output}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_host_s_name_does_not_say_how_its_ping_failed() -> TestResult {
        let dir = tempfile::tempdir()?;
        fake_ping(dir.path(), "ping", "ping: sendmsg: Invalid argument", 1)?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        let res = bounded(ping(
            &target("timeout.exceeded.example")?,
            check(&program, 0),
        ))
        .await?;
        assert!(!res.is_online);
        assert!(!res.is_timeout);
        assert_eq!(
            res.failure_cause,
            "Error: Unable to reach host timeout.exceeded.example. No ICMP echo reply from timeout.exceeded.example (5 sent) Monitor ID: mon-1"
        );

        let res = bounded(ping(&target("AggregateError.example")?, check(&program, 0))).await?;
        assert!(!res.is_online);
        assert!(!res.is_timeout);
        assert_eq!(
            res.failure_cause,
            "Error: Unable to reach host AggregateError.example. No ICMP echo reply from AggregateError.example (5 sent) Monitor ID: mon-1"
        );

        // A name that ends like the "socket:" of a probe that may not ping: it is tried again.
        let unknown = "ping: websocket: Name or service not known";
        fake_ping(dir.path(), "ping", unknown, 2)?;
        let res = bounded(ping(&target("websocket")?, check(&program, 1))).await?;
        assert_eq!(res.ping_response, None);
        assert_eq!(res.probe_attempts.len(), 2);
        assert_eq!(
            res.failure_cause,
            format!("Error: Unable to reach host websocket. This probe could not resolve websocket: {unknown} Monitor ID: mon-1")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_ping_that_never_ends_is_killed() -> TestResult {
        let dir = tempfile::tempdir()?;
        let script = write_script(dir.path(), "ping", HANGING_SCRIPT)?;
        let mut fifo = hanging_script_fifo(&script)?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_millis(100));
        let check = PingCheck {
            timeout: Duration::from_millis(1),
            ..check(&program, 0)
        };
        let res = bounded(ping(&target("192.0.2.1")?, check)).await?;
        assert_eq!(
            res.failure_cause,
            "Error: Unable to reach host 192.0.2.1. No ICMP echo reply from 192.0.2.1 (5 sent) Monitor ID: mon-1"
        );
        assert_eq!(read_until_script_exits(&mut fifo).await?, "started\n");
        Ok(())
    }

    #[test]
    fn output_is_read_as_the_ping_library_reads_it() {
        assert_eq!(
            PingReading::of(ANSWERED),
            PingReading {
                numeric_host: Some("127.0.0.1".to_string()),
                times: vec![0.041, 0.052, 0.048, 0.060, 0.049],
                packet_loss: Some(0.0),
                summary: Some([0.041, 0.050, 0.060, 0.006]),
            }
        );
        // The first line is the header whatever it says, a reply line needs three "=", and
        // its round trip is the first number followed by "ms".
        let reading = PingReading::of(
            "64 bytes from a: icmp_seq=1 ttl=64 time=9 ms\r\n\
             64 bytes from 10.0.0.1 ms: icmp_seq=1 ttl=64 time=1.5.2 ms  \n\
             64 bytes: icmp_seq=2 time=3 ms\n\
             64 bytes: icmp_seq=3 ttl=64 time=4 xs\n\
             64 bytes: a=b=c time=.\tms\n\
             64 bytes: a=b=c time=.  ms\n\
             --- statistics ---\n\
             2 packets transmitted, 1 received, +1 errors, 50.5% packet loss\n\
             no / summary / here / 1\n\
             rtt min/avg/max/mdev = 1/2/3/4 ms\n",
        );
        assert_eq!(reading.times.len(), 2);
        assert_eq!(reading.times[0], 10.0);
        assert!(reading.times[1].is_nan());
        assert_eq!(reading.packet_loss, Some(50.5));
        // The line with three "/" but too few figures ends the reading.
        assert_eq!(reading.summary, None);
        assert!(reading.is_alive());
        assert!(!PingReading::of(UNANSWERED).is_alive());
        assert_eq!(PingReading::of(UNANSWERED).packet_loss, Some(100.0));
        assert_eq!(packet_loss("loss 5%"), Some(5.0));
        assert_eq!(packet_loss("a %, b 7x%, c 9%"), Some(9.0));
        assert_eq!(packet_loss("100%"), None);
        assert_eq!(parse_float_prefix("12.5.1"), 12.5);
        assert_eq!(parse_float_prefix(".5"), 0.5);
        assert!(parse_float_prefix(".").is_nan());
    }

    #[test]
    fn statistics_come_from_the_summary_or_else_the_replies() {
        // No summary: worked out from the replies (the NaN one not counted).
        let reading = PingReading {
            numeric_host: None,
            times: vec![10.0, 20.0, f64::NAN, 30.0],
            packet_loss: None,
            summary: None,
        };
        let stats = reading.statistics(5);
        assert_eq!(stats.packets_received, 3);
        assert_eq!(stats.packet_loss_percent, 40.0);
        assert_eq!(stats.min_round_trip_time_in_ms, Some(10.0));
        assert_eq!(stats.max_round_trip_time_in_ms, Some(30.0));
        assert_eq!(stats.avg_round_trip_time_in_ms, Some(20.0));
        assert_eq!(stats.jitter_in_ms, Some(8.16));

        // A summary that gives not-a-number figures counts as none.
        let reading = PingReading {
            numeric_host: None,
            times: vec![f64::NAN],
            packet_loss: Some(f64::NAN),
            summary: Some([f64::NAN; 4]),
        };
        let stats = reading.statistics(5);
        assert_eq!(stats.packets_received, 0);
        assert_eq!(stats.packet_loss_percent, 100.0);
        assert_eq!(stats.avg_round_trip_time_in_ms, None);
        assert_eq!(stats.min_round_trip_time_in_ms, None);
        assert_eq!(stats.jitter_in_ms, None);

        // Figures to three decimals, loss and deviation to two.
        let reading = PingReading {
            numeric_host: None,
            times: vec![1.0],
            packet_loss: Some(33.33349),
            summary: Some([1.00049, 2.0, 3.0, 0.125]),
        };
        let stats = reading.statistics(5);
        assert_eq!(stats.min_round_trip_time_in_ms, Some(1.0));
        assert_eq!(stats.packet_loss_percent, 33.33);
        assert_eq!(stats.jitter_in_ms, Some(0.13));
        assert_eq!(round_to_hundredths(-0.125), -0.12);
    }

    #[test]
    fn a_dead_host_is_described_as_the_ts_probe_describes_it() -> TestResult {
        let ipv4 = target("10.0.0.1")?;
        let ipv6 = target("2001:db8::1")?;
        let dead = |target: &PingTarget, output: &str| {
            let dead = describe_dead_host(target, output, 5);
            (dead.cause, dead.is_probe_side, dead.is_permanent)
        };
        // The probe could not send: certain, except "no route to host".
        assert_eq!(
            dead(
                &ipv4,
                "PING 10.0.0.1\nping: connect: Network is unreachable...\n"
            ),
            (
                "This probe has no route to 10.0.0.1: ping: connect: Network is unreachable."
                    .into(),
                true,
                true
            )
        );
        assert_eq!(
            dead(&ipv4, "ping: sendmsg: Cannot assign requested address"),
            ("This probe could not send traffic to 10.0.0.1 (ping: sendmsg: Cannot assign requested address), so 10.0.0.1 was never contacted. The failure is on the probe, not on 10.0.0.1.".into(), true, true)
        );
        assert_eq!(
            dead(&ipv4, "From 10.0.0.9 icmp_seq=1 No route to host"),
            ("This probe may have no route to 10.0.0.1 (From 10.0.0.9 icmp_seq=1 No route to host); 10.0.0.1 itself may also be down.".into(), false, false)
        );
        // For an IPv6 address, before the ICMP markers: "socket:" is the family switched off.
        assert_eq!(
            dead(&ipv6, "ping6: socket: Address family not supported by protocol"),
            ("This probe cannot send IPv6 traffic (ping6: socket: Address family not supported by protocol), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.".into(), true, true)
        );
        assert_eq!(
            dead(&ipv6, "ping6: connect: Unreachable host"),
            ("This probe could not reach 2001:db8::1 over IPv6 (ping6: connect: Unreachable host). Most likely this probe has no IPv6 route rather than 2001:db8::1 being down. Monitor IPv6 destinations from a probe that has IPv6 connectivity.".into(), true, true)
        );
        assert_eq!(
            dead(&ipv4, " ping: socket: Operation not permitted \n"),
            (
                "ICMP ping is not usable on this probe: ping: socket: Operation not permitted"
                    .into(),
                true,
                true
            )
        );
        assert_eq!(
            dead(&ipv4, "ping: nosuch: Temporary failure in name resolution"),
            ("This probe could not resolve 10.0.0.1: ping: nosuch: Temporary failure in name resolution".into(), false, false)
        );
        assert_eq!(
            dead(&ipv4, ""),
            (
                "No ICMP echo reply from 10.0.0.1 (5 sent)".into(),
                false,
                false
            )
        );
        // Quoted output stops at 200 characters (UTF-16 code units).
        let long = format!("ping: {}é😀 unknown host", "x".repeat(192));
        let (cause, _, _) = dead(&ipv4, &long);
        assert_eq!(
            cause,
            format!(
                "This probe could not resolve 10.0.0.1: ping: {}é",
                "x".repeat(192)
            )
        );
        Ok(())
    }

    #[test]
    fn a_failure_is_permanent_when_retrying_cannot_change_it() -> TestResult {
        for (host, output, is_permanent) in [
            ("10.0.0.1", "ping: socket: Permission denied", true),
            ("10.0.0.1", "connect: Network is unreachable", true),
            ("10.0.0.1", "connect: No route to host", false),
            ("2001:db8::1", "connect: No route to host", true),
            // Whatever the host is called.
            ("socket", "ping: socket: Operation not permitted", true),
            (
                "socket",
                "ping: socket: Temporary failure in name resolution",
                false,
            ),
            (
                "enoent.example",
                "PING enoent.example (192.0.2.1) 56(84) bytes of data.",
                false,
            ),
        ] {
            let dead = describe_dead_host(&target(host)?, output, 5);
            assert_eq!(dead.is_permanent, is_permanent, "{host}: {output}");
        }
        Ok(())
    }

    #[test]
    fn parse_ping_header_ip_extracts_ipv4_and_ipv6_addresses() {
        assert_eq!(
            parse_ping_header_ip("PING core-sw-01.corp (10.20.0.1) 56(84) bytes of data."),
            Some("10.20.0.1".to_string())
        );
        assert_eq!(
            parse_ping_header_ip("PING example.com(2001:db8::1 (2001:db8::1)) 56 data bytes"),
            Some("2001:db8::1".to_string())
        );
        assert_eq!(
            parse_ping_header_ip("PING6(56=40+8+8 bytes) ::1 --> 2001:db8::9"),
            Some("2001:db8::9".to_string())
        );
        assert_eq!(
            parse_ping_header_ip("ping: bogus.invalid: Name or service not known"),
            None
        );
    }
}
