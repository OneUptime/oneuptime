//! Passive UDP + TCP (RFC 6587) Syslog receiver with RFC 5424 and RFC 3164 parsers,
//! facility/severity extraction, the probe's limit a minute, bounded memory buffer,
//! and batched forwarder to `POST /probe/syslog`. What OneUptime does not take now waits
//! ([`super::waiting`]).

use super::take_one;
use crate::client::ProbeApiClient;
use crate::receivers::waiting::{Forwarder, Forwards, Sent, Waiting};
use crate::receivers::{
    accept_any, forward_with_retries, normalize_source_ip, receive_and_forward, recv_from_any,
    DroppedInAWindow, ForwardFailure, RateLimiter,
};
use crate::wire::SyslogMessage;
use chrono::{DateTime, NaiveTime, Utc};
use ou_network_events::syslog::message::time_without_a_year;
use ou_network_events::syslog::normalizer::normalize as normalize_syslog;
use ou_network_events::syslog::vendor::SyslogParseInput;
use ou_runtime::ShutdownSignal;
use parking_lot::Mutex;
use socket2::{SockRef, TcpKeepalive};
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Notify, Semaphore};
use tokio::time::Instant;

/// Maximum `raw` line length preserved on `SyslogMessage` (`65536`).
pub const MAX_SYSLOG_RAW_LENGTH: usize = 65_536;
/// Maximum RFC 6587 octet-counted frame length accepted before closing the TCP stream (`10 MiB`).
pub const MAX_SYSLOG_OCTET_FRAME_LENGTH: usize = 10 * 1024 * 1024;
/// Default RFC 5424 facility when `<PRI>` is absent (`1` = user-level).
pub const DEFAULT_SYSLOG_FACILITY: u8 = 1;
/// Default RFC 5424 severity when `<PRI>` is absent (`5` = notice).
pub const DEFAULT_SYSLOG_SEVERITY: u8 = 5;
/// Maximum messages sent per `/probe/syslog` batch.
pub const SYSLOG_FLUSH_BATCH_SIZE: usize = 100;
/// Maximum buffered messages awaiting flush (`5000`).
pub const MAX_BUFFERED_SYSLOG_MESSAGES: usize = 5000;
/// The most TCP connections the receiver holds open at once from IPv4 addresses, and as many
/// from IPv6 ones (`MAX_TCP_CONNECTIONS`, the `maxConnections` of each of Node's two servers):
/// one past them is closed as soon as it is accepted. A device keeps one connection for as long
/// as it is up, so this is how many devices can send over TCP to one probe.
pub const MAX_SYSLOG_TCP_CONNECTIONS: usize = 512;
/// How long a TCP connection may be idle before its peer is asked whether it is still there
/// (`TCP_KEEP_ALIVE_INITIAL_DELAY_MS`). A device that is merely quiet stays connected.
pub const SYSLOG_TCP_KEEP_ALIVE_AFTER: Duration = Duration::from_secs(60);
/// How often a peer that does not answer is asked again, as Node's `setKeepAlive` asked: every
/// second, [`SYSLOG_TCP_KEEP_ALIVE_RETRIES`] times, then its connection is closed. A device that
/// was switched off frees its slot about 70 seconds after it fell silent.
pub const SYSLOG_TCP_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(1);
/// How many times a peer that does not answer is asked (see [`SYSLOG_TCP_KEEP_ALIVE_INTERVAL`]).
pub const SYSLOG_TCP_KEEP_ALIVE_RETRIES: u32 = 10;

/// Parses a single RFC 5424, RFC 3164, or PRI-less syslog line into `SyslogMessage`.
pub fn parse_syslog_line(
    raw_line: &str,
    source_ip: &str,
    received_at: DateTime<Utc>,
) -> Option<SyslogMessage> {
    let trimmed = raw_line.trim_matches(|c| c == '\r' || c == '\n' || c == '\0');
    if trimmed.is_empty() {
        return None;
    }

    let raw_capped: String = trimmed.chars().take(MAX_SYSLOG_RAW_LENGTH).collect();
    let (facility, severity, rest) = parse_pri_prefix(trimmed);

    // Try RFC 5424: VERSION SP TIMESTAMP SP HOSTNAME SP APP-NAME SP PROCID SP MSGID SP SD [SP MSG]
    if let Some(msg) = parse_rfc5424(
        rest,
        facility,
        severity,
        source_ip,
        received_at,
        &raw_capped,
    ) {
        return Some(msg);
    }

    // Try RFC 3164: Mmm dd hh:mm:ss HOSTNAME TAG: MSG
    if let Some(msg) = parse_rfc3164(
        rest,
        facility,
        severity,
        source_ip,
        received_at,
        &raw_capped,
    ) {
        return Some(msg);
    }

    // Fallback: keep raw text as message body with extracted or default facility/severity
    Some(SyslogMessage {
        source_ip_address: source_ip.to_string(),
        facility,
        severity,
        timestamp: received_at,
        hostname: None,
        app_name: None,
        message: rest.trim().to_string(),
        received_at,
        raw: Some(raw_capped),
    })
}

fn parse_pri_prefix(line: &str) -> (u8, u8, &str) {
    if let Some(after_lt) = line.strip_prefix('<') {
        if let Some(close) = after_lt.find('>') {
            if (1..=3).contains(&close) {
                if let Ok(pri) = after_lt[..close].parse::<u16>() {
                    if pri <= 191 {
                        return ((pri / 8) as u8, (pri % 8) as u8, &after_lt[close + 1..]);
                    }
                }
            }
        }
    }
    (DEFAULT_SYSLOG_FACILITY, DEFAULT_SYSLOG_SEVERITY, line)
}

fn parse_rfc5424(
    rest: &str,
    facility: u8,
    severity: u8,
    source_ip: &str,
    received_at: DateTime<Utc>,
    raw_capped: &str,
) -> Option<SyslogMessage> {
    let mut parts = rest.splitn(7, ' ');
    let version = parts.next()?;
    if version != "1" {
        return None;
    }
    let ts_str = parts.next()?;
    let host_str = parts.next()?;
    let app_str = parts.next()?;
    let _procid = parts.next()?;
    let _msgid = parts.next()?;
    let tail = parts.next().unwrap_or("");

    let timestamp = if ts_str == "-" {
        received_at
    } else {
        DateTime::parse_from_rfc3339(ts_str)
            .ok()?
            .with_timezone(&Utc)
    };
    let hostname = (host_str != "-").then(|| host_str.to_string());
    let app_name = (app_str != "-").then(|| app_str.to_string());

    // Skip STRUCTURED-DATA (`-` or `[...][...]`)
    let msg_body = strip_rfc5424_structured_data(tail).trim().to_string();

    Some(SyslogMessage {
        source_ip_address: source_ip.to_string(),
        facility,
        severity,
        timestamp,
        hostname,
        app_name,
        message: msg_body,
        received_at,
        raw: Some(raw_capped.to_string()),
    })
}

fn strip_rfc5424_structured_data(tail: &str) -> &str {
    if let Some(after_nil) = tail.strip_prefix('-') {
        return after_nil.strip_prefix(' ').unwrap_or(after_nil);
    }
    if tail.starts_with('[') {
        let mut in_bracket = false;
        let mut escaped = false;
        for (idx, ch) in tail.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && in_bracket {
                escaped = true;
                continue;
            }
            if ch == '[' && !in_bracket {
                in_bracket = true;
            } else if ch == ']' && in_bracket {
                in_bracket = false;
                let end_idx = idx + 1;
                if !tail[end_idx..].starts_with('[') {
                    return tail[end_idx..].trim_start();
                }
            }
        }
    }
    tail
}

fn parse_rfc3164(
    rest: &str,
    facility: u8,
    severity: u8,
    source_ip: &str,
    received_at: DateTime<Utc>,
    raw_capped: &str,
) -> Option<SyslogMessage> {
    if rest.len() < 16 {
        return None;
    }
    // `get` (not indexing): a non-ASCII line must fall through to the plain-text
    // fallback instead of panicking on a byte offset inside a multi-byte character.
    let month = parse_bsd_month(rest.get(0..3)?)?;
    if rest.get(3..4)? != " " {
        return None;
    }
    let day: u32 = rest.get(4..6)?.trim().parse().ok()?;
    if rest.get(6..7)? != " " {
        return None;
    }
    let time = NaiveTime::parse_from_str(rest.get(7..15)?, "%H:%M:%S").ok()?;
    let timestamp = time_without_a_year(month, day, time, received_at)?;

    let after_ts = rest.get(15..)?.trim_start();
    let (hostname, after_host) = match after_ts.split_once(' ') {
        Some((h, r)) => (Some(h.to_string()), r.trim_start()),
        None => (None, after_ts),
    };

    let (app_name, message) = if let Some((tag_part, body)) = after_host.split_once(':') {
        let app = tag_part
            .split('[')
            .next()
            .unwrap_or(tag_part)
            .trim()
            .to_string();
        let app_opt = (!app.is_empty() && !app.contains(' ')).then_some(app);
        if app_opt.is_some() {
            (app_opt, body.trim().to_string())
        } else {
            (None, after_host.to_string())
        }
    } else {
        (None, after_host.to_string())
    };

    Some(SyslogMessage {
        source_ip_address: source_ip.to_string(),
        facility,
        severity,
        timestamp,
        hostname,
        app_name,
        message,
        received_at,
        raw: Some(raw_capped.to_string()),
    })
}

fn parse_bsd_month(m: &str) -> Option<u32> {
    match m {
        "Jan" => Some(1),
        "Feb" => Some(2),
        "Mar" => Some(3),
        "Apr" => Some(4),
        "May" => Some(5),
        "Jun" => Some(6),
        "Jul" => Some(7),
        "Aug" => Some(8),
        "Sep" => Some(9),
        "Oct" => Some(10),
        "Nov" => Some(11),
        "Dec" => Some(12),
        _ => None,
    }
}

/// Incremental RFC 6587 TCP syslog stream framer supporting BOTH octet-counting
/// (`<length> <message>`) and non-transparent newline-delimited framing.
#[derive(Debug, Default)]
pub struct SyslogStreamFramer {
    buf: Vec<u8>,
    /// Remaining trailing bytes to discard from an oversized RFC 6587 octet-counted
    /// frame whose first [`MAX_SYSLOG_RAW_LENGTH`] bytes were already emitted.
    discard_remaining: usize,
    /// Set when an RFC 6587 header declares a length above [`MAX_SYSLOG_OCTET_FRAME_LENGTH`],
    /// signalling the TCP connection loop to close the stream.
    protocol_error: bool,
}

impl SyslogStreamFramer {
    /// Creates an empty `SyslogStreamFramer`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if the peer sent an invalid RFC 6587 octet-counted length exceeding
    /// [`MAX_SYSLOG_OCTET_FRAME_LENGTH`] and the connection should be closed.
    pub fn has_protocol_error(&self) -> bool {
        self.protocol_error
    }

    /// Appends incoming TCP bytes and extracts all complete syslog frames.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        if self.protocol_error {
            return Vec::new();
        }
        let mut remaining_chunk = chunk;
        if self.discard_remaining > 0 {
            let skip = self.discard_remaining.min(remaining_chunk.len());
            self.discard_remaining -= skip;
            remaining_chunk = &remaining_chunk[skip..];
        }
        if !remaining_chunk.is_empty() {
            self.buf.extend_from_slice(remaining_chunk);
        }
        let mut frames = Vec::new();

        loop {
            if self.discard_remaining > 0 {
                let drop_n = self.discard_remaining.min(self.buf.len());
                if drop_n > 0 {
                    self.buf.drain(..drop_n);
                    self.discard_remaining -= drop_n;
                }
                if self.discard_remaining > 0 {
                    break;
                }
            }
            // Trim leading newlines between frames in a single O(n) drain.
            let leading_crlf = self
                .buf
                .iter()
                .take_while(|b| matches!(b, b'\n' | b'\r'))
                .count();
            if leading_crlf > 0 {
                self.buf.drain(..leading_crlf);
            }
            if self.buf.is_empty() {
                break;
            }
            // RFC 6587 octet-counting starts with ASCII digit (`1`..`9`)
            if self.buf[0].is_ascii_digit() {
                if let Some(space_pos) = self.buf.iter().position(|&b| b == b' ') {
                    if let Ok(len_str) = std::str::from_utf8(&self.buf[..space_pos]) {
                        if let Ok(frame_len) = len_str.parse::<usize>() {
                            if frame_len > MAX_SYSLOG_OCTET_FRAME_LENGTH {
                                self.protocol_error = true;
                                self.buf.clear();
                                break;
                            }
                            let bounded = frame_len.min(MAX_SYSLOG_RAW_LENGTH);
                            let total = space_pos + 1 + bounded;
                            if self.buf.len() < total {
                                break;
                            }
                            let frame = String::from_utf8_lossy(&self.buf[space_pos + 1..total])
                                .into_owned();
                            self.buf.drain(..total);
                            self.discard_remaining = frame_len - bounded;
                            frames.push(frame);
                            continue;
                        }
                    }
                }
            }
            // Non-transparent newline framing
            if let Some(nl_pos) = self.buf.iter().position(|&b| b == b'\n') {
                // Never empty: leading CR/LF bytes were trimmed above.
                let frame = String::from_utf8_lossy(&self.buf[..nl_pos])
                    .trim_end_matches('\r')
                    .to_string();
                self.buf.drain(..=nl_pos);
                frames.push(frame);
                continue;
            }
            // Protect against unbounded TCP frame without newline
            if self.buf.len() >= MAX_SYSLOG_RAW_LENGTH {
                let frame =
                    String::from_utf8_lossy(&self.buf[..MAX_SYSLOG_RAW_LENGTH]).into_owned();
                self.buf.drain(..MAX_SYSLOG_RAW_LENGTH);
                frames.push(frame);
                continue;
            }
            break;
        }
        frames
    }
}

/// What the receiver says, once a minute, of what its limit dropped, in Node's words.
fn dropped_warning(before: &DroppedInAWindow, limit_per_minute: u32) -> String {
    let past = match before.passed_as_urgent {
        0 => String::new(),
        events => format!("; forwarded {events} past the limit because they are network events"),
    };
    format!(
        "Syslog receiver dropped {} messages in the last minute (rate limit: {limit_per_minute}/min){past}. {}",
        before.dropped,
        before.who_took_most()
    )
}

/// Whether a vendor parser reads the line as something that happened (`isNetworkEvent`). The
/// parser split "tag: text" into the app name and the message; a vendor whose format starts at
/// the tag reads them together again.
fn is_network_event(msg: &SyslogMessage) -> bool {
    let app_name = msg.app_name.as_deref().filter(|name| !name.is_empty());
    let content = app_name.map(|name| format!("{name}: {}", msg.message));
    normalize_syslog(
        &SyslogParseInput {
            message: &msg.message,
            content: content.as_deref(),
            hostname: msg.hostname.as_deref(),
            app_name,
        },
        None,
    )
    .is_network_event()
}

/// What a message takes of the memory while it waits: its line.
fn bytes_of(msg: &SyslogMessage) -> usize {
    msg.raw.as_deref().map_or(msg.message.len(), str::len)
}

/// Stateful UDP + TCP Syslog receiver with rate limiting and batched forwarder.
#[derive(Debug, Clone)]
pub struct SyslogReceiver {
    client: ProbeApiClient,
    limiter: Arc<RateLimiter>,
    waiting: Arc<Mutex<Waiting<SyslogMessage>>>,
    batch_is_full: Arc<Notify>,
    forwarder: Arc<Forwarder<SyslogMessage>>,
    /// A slot for each TCP connection open from an IPv4 address, [`MAX_SYSLOG_TCP_CONNECTIONS`]
    /// of them.
    ipv4_tcp_connections: Arc<Semaphore>,
    /// The same for IPv6 addresses: each of Node's two servers held its own.
    ipv6_tcp_connections: Arc<Semaphore>,
    /// How many slots each of them has.
    max_tcp_connections: usize,
}

impl SyslogReceiver {
    /// Creates a new `SyslogReceiver`, which forwards `rate_limit_per_minute` messages a minute
    /// at most, whoever sends them.
    pub fn new(client: ProbeApiClient, rate_limit_per_minute: u32) -> Self {
        Self {
            client,
            limiter: Arc::new(RateLimiter::per_minute(rate_limit_per_minute)),
            waiting: Arc::new(Mutex::new(Waiting::new(
                MAX_BUFFERED_SYSLOG_MESSAGES,
                bytes_of,
            ))),
            batch_is_full: Arc::default(),
            forwarder: Arc::new(Forwarder::new("syslog messages", true)),
            ipv4_tcp_connections: Arc::new(Semaphore::new(MAX_SYSLOG_TCP_CONNECTIONS)),
            ipv6_tcp_connections: Arc::new(Semaphore::new(MAX_SYSLOG_TCP_CONNECTIONS)),
            max_tcp_connections: MAX_SYSLOG_TCP_CONNECTIONS,
        }
    }

    /// The same receiver, holding at most `max` TCP connections open at once from each address
    /// family.
    #[cfg(test)]
    fn with_max_tcp_connections(mut self, max: usize) -> Self {
        self.ipv4_tcp_connections = Arc::new(Semaphore::new(max));
        self.ipv6_tcp_connections = Arc::new(Semaphore::new(max));
        self.max_tcp_connections = max;
        self
    }

    /// Number of syslog messages that wait for OneUptime.
    pub fn buffered_count(&self) -> usize {
        self.waiting.lock().len() + self.forwarder.kept_count()
    }

    /// Ingests one syslog line from `peer`. A line that reads as syslog spends a slot of the
    /// probe's limit a minute, as the Node probe's did; past the limit it is dropped, and the
    /// next minute says how many were. A full buffer drops its oldest, and says so.
    pub fn ingest_line(&self, line: &str, peer: SocketAddr) -> bool {
        let src = normalize_source_ip(peer.ip());
        let Some(msg) = parse_syslog_line(line, &src, Utc::now()) else {
            tracing::debug!("Syslog receiver skipped malformed message from {src}");
            return false;
        };
        // Past the limit the probe still forwards what it reads as a network event, on an
        // allowance of the same size: the link that just went down is not shed as readily as
        // the thousand connection lines a firewall logs beside it.
        let admission = self.limiter.take_for(peer.ip(), || is_network_event(&msg));
        if let Some(before) = &admission.dropped_before {
            tracing::warn!("{}", dropped_warning(before, self.limiter.limit()));
        }
        if !admission.allowed {
            return false;
        }
        let (waiting, drops) = {
            let mut waiting = self.waiting.lock();
            waiting.push(msg);
            (waiting.len(), waiting.drops_to_say("messages"))
        };
        if waiting >= SYSLOG_FLUSH_BATCH_SIZE {
            self.batch_is_full.notify_one();
        }
        if let Some(drops) = drops {
            tracing::warn!("Syslog receiver: {drops}");
        }
        true
    }

    /// Sends OneUptime the messages that wait (`POST /probe/syslog`), as [`Forwarder::forward`]
    /// does: what it cannot take now waits on.
    pub async fn flush(&self) -> Result<usize, String> {
        self.forwarder.forward(self).await
    }

    /// Runs both UDP and TCP listeners plus periodic batch flush until `shutdown` fires.
    pub async fn run_udp_and_tcp(
        self,
        udp: UdpSocket,
        tcp: TcpListener,
        flush_interval: Duration,
        shutdown: ShutdownSignal,
    ) {
        self.run_on(vec![udp], vec![tcp], flush_interval, shutdown)
            .await;
    }

    /// Runs the receiver on `udp` and `tcp` (a port's IPv4 and IPv6 sockets and listeners) and a
    /// periodic batch flush beside it, until `shutdown` fires.
    pub async fn run_on(
        self,
        udp: Vec<UdpSocket>,
        mut tcp: Vec<TcpListener>,
        flush_interval: Duration,
        shutdown: ShutdownSignal,
    ) {
        let receive = async {
            let mut datagram = vec![0u8; 65_535];
            let mut shutdown = pin!(shutdown.wait());
            loop {
                tokio::select! {
                    () = &mut shutdown => return,
                    (_, received) = recv_from_any(&udp, &mut datagram) => {
                        // A failed receive is skipped.
                        if let Ok((length, peer)) = received {
                            let line = String::from_utf8_lossy(&datagram[..length]);
                            let take = || self.ingest_line(&line, peer);
                            take_one("A syslog message", peer, take).await;
                        }
                    }
                    (stream, peer) = accept_any(&mut tcp) => self.on_tcp_accept(stream, peer),
                }
            }
        };
        receive_and_forward(receive, flush_interval, &self.batch_is_full, || async {
            // What goes wrong is logged there.
            let _ = self.flush().await;
            !self.forwarder.is_away()
        })
        .await;
        self.forwarder.say_lost_at_the_end(&self);
    }

    /// Serves an accepted TCP syslog connection on its own task.
    ///
    /// As each of Node's two servers' `maxConnections` held them, at most
    /// [`MAX_SYSLOG_TCP_CONNECTIONS`] are open at once from IPv4 addresses and as many from IPv6
    /// ones: one past them is closed at once, so a sender that opens connections and leaves them
    /// idle cannot take every file descriptor the probe's checks need. Each is kept alive as Node
    /// kept it, so a peer that went away frees its slot.
    fn on_tcp_accept(&self, stream: TcpStream, peer: SocketAddr) {
        let slots = if peer.is_ipv4() {
            &self.ipv4_tcp_connections
        } else {
            &self.ipv6_tcp_connections
        };
        let Ok(slot) = Arc::clone(slots).try_acquire_owned() else {
            tracing::debug!(
                "Syslog receiver closed a TCP connection from {peer}: {} are open from its address family, the most it holds.",
                self.max_tcp_connections
            );
            return;
        };
        let keep_alive = TcpKeepalive::new()
            .with_time(SYSLOG_TCP_KEEP_ALIVE_AFTER)
            .with_interval(SYSLOG_TCP_KEEP_ALIVE_INTERVAL)
            .with_retries(SYSLOG_TCP_KEEP_ALIVE_RETRIES);
        if let Err(error) = SockRef::from(&stream).set_tcp_keepalive(&keep_alive) {
            tracing::debug!(
                "Syslog receiver could not turn on keep-alive for a TCP connection from {peer}: {error}."
            );
        }
        let receiver = self.clone();
        tokio::spawn(async move {
            handle_tcp_syslog_connection(receiver, stream, peer).await;
            drop(slot);
        });
    }
}

impl Forwards for SyslogReceiver {
    type Item = SyslogMessage;

    fn next_batch(&self) -> Vec<SyslogMessage> {
        self.waiting.lock().take(SYSLOG_FLUSH_BATCH_SIZE)
    }

    async fn send(&self, batch: &[SyslogMessage]) -> Result<Sent, ForwardFailure> {
        forward_with_retries(|| self.client.send_syslog_batch(batch)).await?;
        Ok(Sent::Whole)
    }

    fn lost(&self, batch: &[SyslogMessage], failure: &ForwardFailure) -> String {
        let count = batch.len();
        format!("Syslog receiver failed to forward a batch of {count} message(s): {failure}.")
    }

    fn last_taken_at(&self) -> Option<Instant> {
        self.client.last_taken_at()
    }
}

async fn handle_tcp_syslog_connection(
    receiver: SyslogReceiver,
    mut stream: TcpStream,
    peer: SocketAddr,
) {
    let mut framer = SyslogStreamFramer::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                for frame in framer.push(&chunk[..n]) {
                    let take = || receiver.ingest_line(&frame, peer);
                    take_one("A syslog message", peer, take).await;
                }
                if framer.has_protocol_error() {
                    tracing::debug!(
                        "Syslog receiver closed a TCP connection from {peer}: RFC 6587 frame length exceeded {MAX_SYSLOG_OCTET_FRAME_LENGTH} bytes."
                    );
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProbeConfig;
    use crate::receivers::{bind_tcp, bind_udp, ListenAddresses};
    use crate::test_support::{
        capture_logs, failing_socket, joined, probe_client, spawn_changing_collector,
        spawn_ingest_collector, wait_until,
    };
    use axum::http::StatusCode;
    use ou_config::EnvSource;
    use ou_runtime::ShutdownController;
    use ou_testkit::FailingListener;
    use tokio::io::AsyncWriteExt;

    const SYSLOG_ROUTE: &str = "/probe-ingest/probe/syslog";

    #[test]
    fn parses_rfc5424_rfc3164_priless_and_rfc6587_framing() -> Result<(), Box<dyn std::error::Error>>
    {
        let now = Utc::now();

        // RFC 5424 with structured data
        let m5424 = parse_syslog_line(
            r#"<165>1 2026-12-11T22:14:15.003Z myrouter.example.com evntslog 1234 ID47 [exampleSDID@32473 iut="3"] Interface Gi0/1 down"#,
            "10.0.0.1",
            now,
        )
        .ok_or("rfc5424")?;
        assert_eq!(m5424.facility, 20); // 165 / 8 = 20 (local4)
        assert_eq!(m5424.severity, 5); // 165 % 8 = 5 (notice)
        assert_eq!(m5424.hostname.as_deref(), Some("myrouter.example.com"));
        assert_eq!(m5424.app_name.as_deref(), Some("evntslog"));
        assert_eq!(m5424.message, "Interface Gi0/1 down");

        // RFC 3164 BSD
        let m3164 = parse_syslog_line(
            "<34>Oct 11 22:14:15 core-sw su[421]: 'su root' failed for lonvick",
            "10.0.0.2",
            now,
        )
        .ok_or("rfc3164")?;
        assert_eq!(m3164.facility, 4); // auth
        assert_eq!(m3164.severity, 2); // crit
        assert_eq!(m3164.hostname.as_deref(), Some("core-sw"));
        assert_eq!(m3164.app_name.as_deref(), Some("su"));
        assert_eq!(m3164.message, "'su root' failed for lonvick");

        // PRI-less fallback
        let plain =
            parse_syslog_line("just a plain syslog message", "10.0.0.3", now).ok_or("plain")?;
        assert_eq!(plain.facility, DEFAULT_SYSLOG_FACILITY);
        assert_eq!(plain.severity, DEFAULT_SYSLOG_SEVERITY);
        assert_eq!(plain.message, "just a plain syslog message");

        // Empty returns None
        assert!(parse_syslog_line("\r\n", "10.0.0.3", now).is_none());

        // RFC 6587 octet-counting + newline framing
        let mut framer = SyslogStreamFramer::new();
        let frame1 = "<13>hello world";
        let stream_bytes = format!("{} {}<14>second line\n", frame1.len(), frame1);
        let frames = framer.push(stream_bytes.as_bytes());
        assert_eq!(frames, vec!["<13>hello world", "<14>second line"]);
        Ok(())
    }

    #[tokio::test]
    async fn syslog_udp_and_tcp_receivers_batch_forward() -> Result<(), Box<dyn std::error::Error>>
    {
        let (base_url, received) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::OK).await?;
        let receiver = SyslogReceiver::new(probe_client(&base_url)?, 100);

        let udp = UdpSocket::bind("127.0.0.1:0").await?;
        let udp_addr = udp.local_addr()?;
        let tcp = TcpListener::bind("127.0.0.1:0").await?;
        let tcp_addr = tcp.local_addr()?;

        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let task = tokio::spawn(async move {
            receiver
                .run_udp_and_tcp(udp, tcp, Duration::from_millis(40), sig)
                .await;
        });

        // Send over UDP
        let udp_client = UdpSocket::bind("127.0.0.1:0").await?;
        udp_client
            .send_to(
                b"<134>1 2026-12-11T22:00:00Z gw-1 bgpd - - - BGP peer up",
                udp_addr,
            )
            .await?;

        // Send over TCP (RFC 6587 octet-counting + newline)
        let mut tcp_client = TcpStream::connect(tcp_addr).await?;
        let msg = "<131>Dec 11 22:00:01 fw-1 kernel: dropped packet";
        tcp_client
            .write_all(format!("{} {}\n", msg.len(), msg).as_bytes())
            .await?;
        tcp_client.shutdown().await?;

        tokio::time::sleep(Duration::from_millis(120)).await;
        let gate = ou_runtime::StartupGate::new("OneUptime", "done");
        shutdown.trigger(&gate);
        joined(task).await?;

        let got = received.lock().clone();
        assert_eq!(got.len(), 2);
        Ok(())
    }

    #[test]
    fn a_time_without_a_year_is_in_the_year_nearest_to_when_the_probe_received_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (written, received_at, year) in [
            ("Dec 31 23:59:58", "2027-01-01T00:00:03Z", 2026),
            ("Jan  1 00:01:00", "2026-12-31T23:59:30Z", 2027),
            ("Jan  1 00:01:00", "2027-01-01T00:01:02Z", 2027),
            ("Feb 29 23:59:59", "2028-03-01T00:00:01Z", 2028),
        ] {
            let line = format!("<14>{written} fw-1 app: text");
            let read =
                parse_syslog_line(&line, "10.0.0.1", received_at.parse()?).ok_or("not read")?;
            let time = read.timestamp.format("%Y %b %e %H:%M:%S").to_string();
            assert_eq!(time, format!("{year} {written}"), "{received_at}");
        }
        Ok(())
    }

    #[test]
    fn syslog_covers_all_months_escaped_sd_framer_limits_and_buffer_eviction(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        // All 12 BSD months + invalid month + short/malformed RFC 3164 lines
        for m in [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ] {
            let line = format!("<14>{m}  5 10:20:30 host1 msg without colon");
            let parsed = parse_syslog_line(&line, "10.0.0.1", now).ok_or("month")?;
            assert_eq!(parsed.hostname.as_deref(), Some("host1"));
            assert!(parsed.app_name.is_none());
        }
        assert!(parse_bsd_month("Xyz").is_none());

        // RFC 5424 with escaped bracket in SD + multiple SD blocks + nil fields + bad PRI > 191
        let esc = parse_syslog_line(
            r#"<134>1 - - - - - [sd1 k="a\]b"][sd2 x="1"] body after sd"#,
            "10.0.0.2",
            now,
        )
        .ok_or("esc")?;
        assert_eq!(esc.message, "body after sd");
        assert!(esc.hostname.is_none());
        let bad_pri =
            parse_syslog_line("<999>fallback message", "10.0.0.2", now).ok_or("bad_pri")?;
        assert_eq!(bad_pri.facility, DEFAULT_SYSLOG_FACILITY);

        // RFC 3164 with spaced tag before colon (ignored as app_name) and single token host
        let sp_tag = parse_syslog_line("<14>Oct 11 10:20:30 h1 two words: body", "10.0.0.2", now)
            .ok_or("sp_tag")?;
        assert!(sp_tag.app_name.is_none());
        let only_host =
            parse_syslog_line("<14>Oct 11 10:20:30 onlytoken", "10.0.0.2", now).ok_or("oh")?;
        assert!(only_host.hostname.is_none());

        // SyslogStreamFramer: partial octet-counted frame, non-numeric prefix, oversized line without \n
        let mut framer = SyslogStreamFramer::new();
        assert!(framer.push(b"20 <13>partial").is_empty());
        let done = framer.push(b" rest of20");
        assert_eq!(done.len(), 1);
        let huge = vec![b'x'; MAX_SYSLOG_RAW_LENGTH + 10];
        let huge_frames = framer.push(&huge);
        assert_eq!(huge_frames.len(), 1);
        assert_eq!(huge_frames[0].len(), MAX_SYSLOG_RAW_LENGTH);

        // SyslogReceiver rate-limiting + empty line rejection + Debug formatting
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:3002"),
            ("PROBE_ID", "probe-sys-dbg"),
            ("PROBE_KEY", "a-strong-random-key-for-syslog-dbg"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let recv = SyslogReceiver::new(client, 2); // the probe's two a minute
        let peer: SocketAddr = "127.0.0.1:5000".parse()?;
        assert!(recv.ingest_line("<14>first ok", peer));
        assert!(recv.ingest_line("<14>second ok, from the same sender", peer));
        assert!(!recv.ingest_line("<14>rate limited", peer));
        assert!(!recv.ingest_line("\r\n", "127.0.0.2:5000".parse()?));
        // How many wait, and not what they say.
        let shown = format!("{recv:?}");
        assert!(shown.contains("Waiting { len: 2, "), "{shown}");
        assert!(!shown.contains("first ok"), "{shown}");
        Ok(())
    }

    #[test]
    fn malformed_pri_prefixes_are_kept_as_part_of_the_message() {
        let now = Utc::now();
        // Not a number, empty, longer than three digits, and never closed.
        for line in ["<ab>hello", "<>hello", "<1234>hello", "<13 hello"] {
            let msg = parse_syslog_line(line, "10.0.0.1", now);
            let msg = msg.as_ref();
            assert_eq!(
                msg.map(|m| m.facility),
                Some(DEFAULT_SYSLOG_FACILITY),
                "{line}"
            );
            assert_eq!(
                msg.map(|m| m.severity),
                Some(DEFAULT_SYSLOG_SEVERITY),
                "{line}"
            );
            assert_eq!(msg.map(|m| m.message.as_str()), Some(line), "{line}");
        }
    }

    #[test]
    fn rfc5424_without_a_well_formed_structured_data_block_keeps_the_whole_tail(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let unterminated =
            parse_syslog_line(r#"<14>1 - host app - - [sd k="v" body"#, "10.0.0.1", now)
                .ok_or("unterminated SD")?;
        assert_eq!(unterminated.message, r#"[sd k="v" body"#);
        let missing = parse_syslog_line("<14>1 - host app - - plain body", "10.0.0.1", now)
            .ok_or("missing SD")?;
        assert_eq!(missing.message, "plain body");
        assert_eq!(missing.app_name.as_deref(), Some("app"));
        Ok(())
    }

    #[test]
    fn rfc3164_lines_with_misplaced_separators_fall_back_to_plain_text(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        for line in ["Octo 11 10:20:30 host1 m", "Oct 11_10:20:30 host1 m"] {
            let msg = parse_syslog_line(line, "10.0.0.1", now).ok_or("fallback")?;
            assert!(msg.hostname.is_none(), "{line}");
            assert_eq!(msg.message, line);
        }
        Ok(())
    }

    #[test]
    fn non_ascii_lines_do_not_panic_the_rfc3164_parser() -> Result<(), Box<dyn std::error::Error>> {
        // Regression: byte-offset slicing panicked inside the two-byte `é`.
        let line = "<14>éééééééééééééééé";
        let msg = parse_syslog_line(line, "10.0.0.1", Utc::now()).ok_or("fallback")?;
        assert_eq!(msg.message, "éééééééééééééééé");
        assert_eq!(msg.severity, 6);
        Ok(())
    }

    #[test]
    fn framer_falls_back_to_newlines_when_the_octet_count_is_unusable() {
        let mut framer = SyslogStreamFramer::new();
        // Digits that overflow `usize`, then a prefix that is not UTF-8.
        let frames = framer.push(b"99999999999999999999999 big\n1\xff x\n");
        assert_eq!(frames, vec!["99999999999999999999999 big", "1\u{fffd} x"]);
    }

    #[test]
    fn the_oldest_message_is_evicted_once_the_buffer_is_full(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (logs, _guard) = capture_logs();
        let receiver = SyslogReceiver::new(probe_client("http://127.0.0.1:9")?, u32::MAX);
        let peer: SocketAddr = "10.0.0.1:514".parse()?;
        for i in 0..=MAX_BUFFERED_SYSLOG_MESSAGES {
            assert!(receiver.ingest_line(&format!("<14>message {i}"), peer));
        }
        assert_eq!(
            logs.count(
                "Syslog receiver: too many messages waited for OneUptime, so the oldest 1 were dropped. This probe holds 5000 at most, fewer when they are large."
            ),
            1
        );
        assert_eq!(receiver.buffered_count(), MAX_BUFFERED_SYSLOG_MESSAGES);
        let oldest = receiver.waiting.lock().take(1);
        assert_eq!(oldest[0].message, "message 1");
        Ok(())
    }

    /// Issue #17705: a device sends a message once. One that comes in while OneUptime is away is
    /// there once it is back.
    #[tokio::test]
    async fn messages_wait_for_a_oneuptime_that_is_away() -> Result<(), Box<dyn std::error::Error>>
    {
        let answer = Arc::new(Mutex::new(StatusCode::SERVICE_UNAVAILABLE));
        let (base_url, taken) =
            spawn_changing_collector(SYSLOG_ROUTE, "syslogMessages", Arc::clone(&answer)).await?;
        let receiver = SyslogReceiver::new(probe_client(&base_url)?, 100);
        let peer: SocketAddr = "10.0.0.1:514".parse()?;
        assert!(receiver.ingest_line("<14>first", peer));
        assert!(receiver.flush().await.is_err());
        assert!(receiver.ingest_line("<14>second", peer));
        assert_eq!(receiver.buffered_count(), 2);

        *answer.lock() = StatusCode::OK;
        assert_eq!(receiver.flush().await?, 2);
        assert_eq!(receiver.buffered_count(), 0);
        let taken = taken.lock().clone();
        let texts: Vec<_> = taken.iter().map(|message| &message["message"]).collect();
        assert_eq!(texts, ["first", "second"]);
        Ok(())
    }

    /// A message that OneUptime may have goes again.
    #[tokio::test]
    async fn a_message_that_oneuptime_may_have_is_kept() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::GATEWAY_TIMEOUT)
                .await?;
        let receiver = SyslogReceiver::new(probe_client(&base_url)?, 100);
        assert!(receiver.ingest_line("<14>hello", "10.0.0.1:514".parse()?));
        assert!(receiver.flush().await.is_err());
        assert_eq!(receiver.buffered_count(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn flush_reports_a_rejected_upload() -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::BAD_REQUEST).await?;
        let receiver = SyslogReceiver::new(probe_client(&base_url)?, 100);
        assert!(receiver.ingest_line("<14>hello", "10.0.0.1:514".parse()?));
        let err = receiver.flush().await.err().ok_or("flush should fail")?;
        assert_eq!(
            err,
            "Syslog receiver failed to forward a batch of 1 message(s): OneUptime answered HTTP 400."
        );
        assert_eq!(receiver.buffered_count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_full_udp_batch_is_flushed_immediately_and_failed_io_is_skipped(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, received) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::OK).await?;
        let receiver = SyslogReceiver::new(probe_client(&base_url)?, u32::MAX);
        let peer: SocketAddr = "10.0.0.1:514".parse()?;
        // One is missing, and the first flush by the clock would be an hour later.
        for i in 1..SYSLOG_FLUSH_BATCH_SIZE {
            assert!(receiver.ingest_line(&format!("<14>message {i}"), peer));
        }
        assert_eq!(receiver.buffered_count(), SYSLOG_FLUSH_BATCH_SIZE - 1);
        let (udp, address, refused_at) = failing_socket().await?;
        let tcp = TcpListener::bind("127.0.0.1:0").await?;
        let shutdown = ShutdownController::new();
        let running = receiver.clone().run_udp_and_tcp(
            udp,
            tcp,
            Duration::from_secs(3_600),
            shutdown.subscribe(),
        );
        let running = tokio::spawn(running);

        let sender = UdpSocket::bind(refused_at).await?;
        let last = b"<14>the batch-completing message";
        sender.send_to(last, address).await?;
        wait_until(&|| received.lock().len() == SYSLOG_FLUSH_BATCH_SIZE).await?;
        assert_eq!(receiver.buffered_count(), 0);
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(running).await?;
        Ok(())
    }

    /// The system can fail to hand a connection over, as while the probe has too many files open.
    /// That is said once and waited out, and the devices that connect after it are heard.
    #[tokio::test]
    async fn a_connection_that_cannot_be_accepted_is_not_the_last(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (logs, _guard) = capture_logs();
        let (base_url, received) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::OK).await?;
        let receiver = SyslogReceiver::new(probe_client(&base_url)?, 100);
        let (failing, tcp) = ou_testkit::or_skip!(FailingListener::new()?);
        let shutdown = ShutdownController::new();
        let running = receiver.run_on(
            Vec::new(),
            vec![tcp],
            Duration::from_millis(40),
            shutdown.subscribe(),
        );
        let running = tokio::spawn(running);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(logs.count("accept error"), 1, "{logs:?}");

        let mut device = TcpStream::connect(failing.recovers()?).await?;
        let line = b"<131>Dec 11 22:00:01 fw-1 kernel: after the failure\n";
        device.write_all(line).await?;
        wait_until(&|| !received.lock().is_empty()).await?;
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(running).await?;
        Ok(())
    }

    #[test]
    fn one_sender_may_take_the_whole_limit_and_does_not_silence_the_others(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let receiver = SyslogReceiver::new(probe_client("http://127.0.0.1:9")?, 2);
        let firewall: SocketAddr = "10.0.0.1:514".parse()?;
        let switch: SocketAddr = "10.0.0.2:514".parse()?;
        assert!(!receiver.ingest_line("\r\n", firewall));
        assert!(receiver.ingest_line("<14>one", firewall));
        assert!(receiver.ingest_line("<14>two", firewall));
        // The probe's limit is spent. Issue #17779: the switch was not heard any more either.
        assert!(!receiver.ingest_line("<14>three", firewall));
        assert!(receiver.ingest_line("<14>one", switch));
        assert!(!receiver.ingest_line("<14>two", switch));
        assert_eq!(receiver.limiter.dropped_total(), 2);
        assert_eq!(receiver.buffered_count(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn syslog_from_an_ipv6_sender_is_heard_beside_ipv4_over_udp_and_tcp(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(port) = crate::test_support::port_free_on_both_loopbacks() else {
            eprintln!("skipped: this host has no IPv6 loopback");
            return Ok(());
        };
        let (base_url, received) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::OK).await?;
        let receiver = SyslogReceiver::new(probe_client(&base_url)?, 100);
        let addresses = ListenAddresses::of("0.0.0.0", port)?;
        let ((udp, _), (tcp, _)) = (bind_udp(addresses).await?, bind_tcp(addresses).await?);
        assert_eq!((udp.len(), tcp.len()), (2, 2));
        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let task = tokio::spawn(async move {
            receiver
                .run_on(udp, tcp, Duration::from_millis(40), sig)
                .await;
        });

        UdpSocket::bind("127.0.0.1:0")
            .await?
            .send_to(
                b"<134>1 2026-12-11T22:00:00Z gw-1 bgpd - - - over IPv4",
                ("127.0.0.1", port),
            )
            .await?;
        UdpSocket::bind("[::1]:0")
            .await?
            .send_to(
                b"<134>1 2026-12-11T22:00:00Z gw-2 bgpd - - - over IPv6",
                ("::1", port),
            )
            .await?;
        let mut tcp_client = TcpStream::connect(("::1", port)).await?;
        tcp_client
            .write_all(b"<131>Dec 11 22:00:01 fw-1 kernel: over TCP and IPv6\n")
            .await?;
        tcp_client.shutdown().await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(task).await?;

        let mut senders: Vec<String> = received
            .lock()
            .iter()
            .map(|message| {
                message["sourceIpAddress"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        senders.sort();
        assert_eq!(senders, vec!["127.0.0.1", "::1", "::1"]);
        Ok(())
    }

    #[test]
    fn the_dropped_warning_says_what_passed_as_network_events_and_who_sent_most(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut before = DroppedInAWindow {
            dropped: 12,
            passed_as_urgent: 0,
            busiest: ("192.0.2.7".parse()?, 590),
        };
        assert_eq!(
            dropped_warning(&before, 600),
            "Syslog receiver dropped 12 messages in the last minute (rate limit: 600/min). 192.0.2.7 had the largest share of those it took: 590."
        );
        before.passed_as_urgent = 3;
        assert_eq!(
            dropped_warning(&before, 600),
            "Syslog receiver dropped 12 messages in the last minute (rate limit: 600/min); forwarded 3 past the limit because they are network events. 192.0.2.7 had the largest share of those it took: 590."
        );
        Ok(())
    }

    #[tokio::test]
    async fn past_its_limit_the_receiver_still_forwards_network_events_as_many_again(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, received) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::OK).await?;
        let receiver = SyslogReceiver::new(probe_client(&base_url)?, 2);
        let limiter = Arc::clone(&receiver.limiter);
        let udp = UdpSocket::bind("127.0.0.1:0").await?;
        let address = udp.local_addr()?;
        let tcp = TcpListener::bind("127.0.0.1:0").await?;
        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let task = tokio::spawn(async move {
            receiver
                .run_udp_and_tcp(udp, tcp, Duration::from_millis(40), sig)
                .await;
        });

        let sender = UdpSocket::bind("127.0.0.1:0").await?;
        let link_down = |port: u8| {
            format!("<187>Dec 11 22:00:01 core-sw-1 %LINK-3-UPDOWN: Interface Gi0/{port}, changed state to down")
        };
        for line in [
            "<14>Dec 11 22:00:00 app-1 billing: invoice 1 sent".to_string(),
            "<14>Dec 11 22:00:00 app-1 billing: invoice 2 sent".to_string(),
            // The limit is spent: an ordinary line is dropped...
            "<14>Dec 11 22:00:00 app-1 billing: invoice 3 sent".to_string(),
            // ...and network events pass, as many again as the limit,
            link_down(1),
            link_down(2),
            // and no more.
            link_down(3),
            "<14>Dec 11 22:00:00 app-1 billing: invoice 4 sent".to_string(),
        ] {
            sender.send_to(line.as_bytes(), address).await?;
            // One at a time, so the receiver reads them in this order.
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        wait_until(&|| limiter.dropped_total() == 3 && received.lock().len() == 4).await?;
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(task).await?;

        let messages: Vec<String> = received
            .lock()
            .iter()
            .map(|message| message["message"].as_str().unwrap_or("").to_string())
            .collect();
        assert_eq!(
            messages,
            vec![
                "invoice 1 sent",
                "invoice 2 sent",
                "Interface Gi0/1, changed state to down",
                "Interface Gi0/2, changed state to down",
            ]
        );
        Ok(())
    }

    /// Whether `stream` was closed by the other end: it reads the end, or a reset, at once.
    async fn closed_by_the_receiver(
        stream: &mut TcpStream,
    ) -> Result<bool, tokio::time::error::Elapsed> {
        let mut byte = [0u8; 1];
        let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte)).await?;
        Ok(matches!(read, Ok(0) | Err(_)))
    }

    #[tokio::test]
    async fn a_connection_past_the_most_is_closed_and_a_freed_slot_is_taken_again(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, received) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::OK).await?;
        let receiver =
            SyslogReceiver::new(probe_client(&base_url)?, 100).with_max_tcp_connections(2);
        let slots = Arc::clone(&receiver.ipv4_tcp_connections);
        let udp = UdpSocket::bind("127.0.0.1:0").await?;
        let tcp = TcpListener::bind("127.0.0.1:0").await?;
        let address = tcp.local_addr()?;
        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let task = tokio::spawn(async move {
            receiver
                .run_udp_and_tcp(udp, tcp, Duration::from_millis(40), sig)
                .await;
        });

        let mut first = TcpStream::connect(address).await?;
        let _second = TcpStream::connect(address).await?;
        wait_until(&|| slots.available_permits() == 0).await?;
        // The third is closed as soon as it is accepted.
        let mut third = TcpStream::connect(address).await?;
        assert!(closed_by_the_receiver(&mut third).await?);

        // The first says its line and closes; its slot is taken by the next.
        first.write_all(b"<14>from the first\n").await?;
        first.shutdown().await?;
        drop(first);
        wait_until(&|| slots.available_permits() == 1).await?;
        let mut fourth = TcpStream::connect(address).await?;
        fourth.write_all(b"<14>from the fourth\n").await?;
        fourth.shutdown().await?;
        wait_until(&|| received.lock().len() == 2).await?;
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(task).await?;

        let mut messages: Vec<String> = received
            .lock()
            .iter()
            .map(|message| message["message"].as_str().unwrap_or("").to_string())
            .collect();
        messages.sort();
        assert_eq!(messages, vec!["from the first", "from the fourth"]);
        Ok(())
    }

    #[tokio::test]
    async fn ipv4_and_ipv6_senders_each_have_their_own_connections(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(port) = crate::test_support::port_free_on_both_loopbacks() else {
            eprintln!("skipped: this host has no IPv6 loopback");
            return Ok(());
        };
        let (base_url, received) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::OK).await?;
        let receiver =
            SyslogReceiver::new(probe_client(&base_url)?, 100).with_max_tcp_connections(1);
        let ipv4_slots = Arc::clone(&receiver.ipv4_tcp_connections);
        let ipv6_slots = Arc::clone(&receiver.ipv6_tcp_connections);
        let addresses = ListenAddresses::of("0.0.0.0", port)?;
        let ((udp, _), (tcp, _)) = (bind_udp(addresses).await?, bind_tcp(addresses).await?);
        let shutdown = ShutdownController::new();
        let sig = shutdown.subscribe();
        let task = tokio::spawn(async move {
            receiver
                .run_on(udp, tcp, Duration::from_millis(40), sig)
                .await;
        });

        let mut over_ipv4 = TcpStream::connect(("127.0.0.1", port)).await?;
        wait_until(&|| ipv4_slots.available_permits() == 0).await?;
        // IPv4's one slot is taken; IPv6 has its own.
        let mut over_ipv6 = TcpStream::connect(("::1", port)).await?;
        wait_until(&|| ipv6_slots.available_permits() == 0).await?;
        let mut another_over_ipv4 = TcpStream::connect(("127.0.0.1", port)).await?;
        assert!(closed_by_the_receiver(&mut another_over_ipv4).await?);

        over_ipv4.write_all(b"<14>over IPv4\n").await?;
        over_ipv4.shutdown().await?;
        over_ipv6.write_all(b"<14>over IPv6\n").await?;
        over_ipv6.shutdown().await?;
        wait_until(&|| received.lock().len() == 2).await?;
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(task).await?;

        let mut senders: Vec<String> = received
            .lock()
            .iter()
            .map(|message| {
                message["sourceIpAddress"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        senders.sort();
        assert_eq!(senders, vec!["127.0.0.1", "::1"]);
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_accepted_connection_is_kept_alive_as_node_kept_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let receiver = SyslogReceiver::new(probe_client("http://127.0.0.1:9")?, 100);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let _sender = TcpStream::connect(listener.local_addr()?).await?;
        let (accepted, peer) = listener.accept().await?;
        let accepted = accepted.into_std()?;
        // The same socket, to read its options once the receiver serves the connection.
        let same_socket = accepted.try_clone()?;
        receiver.on_tcp_accept(TcpStream::from_std(accepted)?, peer);

        let socket = SockRef::from(&same_socket);
        assert!(socket.keepalive()?);
        assert_eq!(socket.tcp_keepalive_time()?, Duration::from_secs(60));
        assert_eq!(socket.tcp_keepalive_interval()?, Duration::from_secs(1));
        assert_eq!(socket.tcp_keepalive_retries()?, 10);
        Ok(())
    }

    #[test]
    fn oversized_rfc6587_octet_frame_discards_tail_and_preserves_next_frame_alignment() {
        let oversized_len = 70_000usize;
        let mut payload = String::with_capacity(oversized_len);
        payload.push_str("<134>1 2026-12-11T22:14:15Z host1 app - - ");
        while payload.len() < oversized_len {
            payload.push('A');
        }
        payload.truncate(oversized_len);
        let next_msg = "<134>1 2026-12-11T22:14:16Z host2 app - - valid next";

        let mut wire = Vec::new();
        wire.extend_from_slice(format!("{oversized_len} {payload}").as_bytes());
        wire.extend_from_slice(format!("{} {next_msg}", next_msg.len()).as_bytes());

        // Single-shot push
        let mut single = SyslogStreamFramer::new();
        let single_frames = single.push(&wire);
        assert!(!single.has_protocol_error());
        assert_eq!(single_frames.len(), 2);
        assert_eq!(single_frames[0].len(), MAX_SYSLOG_RAW_LENGTH);
        assert!(single_frames[0].starts_with("<134>1 2026-12-11T22:14:15Z host1"));
        assert_eq!(single_frames[1], next_msg);

        // Multi-chunk push crossing both MAX_SYSLOG_RAW_LENGTH and the discarded tail boundary
        let mut chunked = SyslogStreamFramer::new();
        let mut collected = Vec::new();
        for piece in wire.chunks(4_096) {
            collected.extend(chunked.push(piece));
        }
        assert!(!chunked.has_protocol_error());
        assert_eq!(collected.len(), 2);
        assert_eq!(collected[0].len(), MAX_SYSLOG_RAW_LENGTH);
        assert_eq!(collected[1], next_msg);
    }

    #[test]
    fn rfc6587_header_above_max_octet_frame_length_triggers_protocol_error() {
        let mut framer = SyslogStreamFramer::new();
        let too_big = MAX_SYSLOG_OCTET_FRAME_LENGTH + 1;
        let frames = framer.push(format!("{too_big} <134>boom").as_bytes());
        assert!(frames.is_empty());
        assert!(framer.has_protocol_error());
        // Subsequent bytes on a closed framer are ignored.
        assert!(framer.push(b"<14>ignored\n").is_empty());
    }

    #[tokio::test]
    async fn tcp_syslog_receiver_closes_connection_on_absurd_rfc6587_header(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let receiver = SyslogReceiver::new(probe_client("http://127.0.0.1:9")?, 100);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let udp = UdpSocket::bind("127.0.0.1:0").await?;
        let shutdown = ShutdownController::new();
        let task = tokio::spawn(receiver.clone().run_udp_and_tcp(
            udp,
            listener,
            Duration::from_secs(60),
            shutdown.subscribe(),
        ));

        let mut client = TcpStream::connect(addr).await?;
        let absurd = MAX_SYSLOG_OCTET_FRAME_LENGTH + 42;
        client
            .write_all(format!("{absurd} <134>huge").as_bytes())
            .await?;
        assert!(
            closed_by_the_receiver(&mut client).await?,
            "receiver must close TCP connection when RFC 6587 length exceeds 10 MiB"
        );
        assert_eq!(receiver.buffered_count(), 0);

        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(task).await?;
        Ok(())
    }
}
