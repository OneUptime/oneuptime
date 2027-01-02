//! Passive UDP + TCP (RFC 6587) Syslog receiver, with the probe's limit a minute, bounded memory
//! buffer, and batched forwarder to `POST /probe/syslog`. A line is read as OneUptime reads it
//! ([`ou_network_events::syslog::message`]). What OneUptime does not take now waits
//! ([`super::waiting`]).

mod stream_framer;

use super::take_one;
use crate::client::ProbeApiClient;
use crate::receivers::receive_times::ReceiveTimes;
use crate::receivers::waiting::{Forwarder, Forwards, Sent, Waiting};
use crate::receivers::{
    accept_any, forward_with_retries, normalize_source_ip, receive_and_forward, recv_from_any,
    DroppedInAWindow, ForwardFailure, RateLimiter,
};
use crate::wire::SyslogMessage;
use chrono::{DateTime, Utc};
use ou_network_events::syslog::message::{
    parse_syslog_message_received_at, ParsedSyslogMessage, MAX_SYSLOG_RAW_LENGTH,
};
use ou_network_events::syslog::normalizer::normalize as normalize_syslog;
use ou_network_events::syslog::vendor::SyslogParseInput;
use ou_network_events::text::js_prefix;
use ou_runtime::ShutdownSignal;
use parking_lot::Mutex;
use socket2::{SockRef, TcpKeepalive};
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;
use stream_framer::SyslogStreamFramer;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Notify, Semaphore};
use tokio::time::Instant;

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

/// Reads a line, without the NULs and the white space that some senders put around it.
fn read_line(line: &str, received_at: DateTime<Utc>) -> Option<ParsedSyslogMessage> {
    let line = line.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    parse_syslog_message_received_at(js_prefix(line, MAX_SYSLOG_RAW_LENGTH), received_at)
}

/// What OneUptime is told of a line. One without a priority is a notice of a user's process, as
/// RFC 3164 has a relay take it, and one without a time has the time it came in.
fn message_of(
    read: ParsedSyslogMessage,
    source_ip_address: String,
    received_at: DateTime<Utc>,
) -> SyslogMessage {
    let code = |read: Option<u16>| read.and_then(|code| u8::try_from(code).ok());
    SyslogMessage {
        source_ip_address,
        facility: code(read.facility).unwrap_or(DEFAULT_SYSLOG_FACILITY),
        severity: code(read.severity).unwrap_or(DEFAULT_SYSLOG_SEVERITY),
        timestamp: read.timestamp.unwrap_or(received_at),
        hostname: read.hostname,
        app_name: read.app_name,
        message: read.message,
        received_at,
        raw: Some(read.raw),
    }
}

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

/// Whether a vendor parser reads the line as something that happened (`isNetworkEvent`).
fn is_network_event(read: &ParsedSyslogMessage) -> bool {
    normalize_syslog(
        &SyslogParseInput {
            message: &read.message,
            content: read.content.as_deref(),
            hostname: read.hostname.as_deref(),
            app_name: read.app_name.as_deref(),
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
    times: Arc<ReceiveTimes>,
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
            times: Arc::default(),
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
    #[cfg(test)]
    pub fn buffered_count(&self) -> usize {
        self.waiting.lock().len() + self.forwarder.kept_count()
    }

    /// Takes a message that `peer` sent, over UDP or TCP.
    async fn hear(&self, line: &str, peer: SocketAddr) {
        take_one("A syslog message", peer, || self.ingest_line(line, peer)).await;
    }

    /// Ingests one syslog line from `peer`. A line that reads as syslog spends a slot of the
    /// probe's limit a minute, as the Node probe's did; past the limit it is dropped, and the
    /// next minute says how many were. A full buffer drops its oldest, and says so.
    pub fn ingest_line(&self, line: &str, peer: SocketAddr) -> bool {
        let src = normalize_source_ip(peer.ip());
        let now = Utc::now();
        let Some(read) = read_line(line, now) else {
            tracing::debug!("Syslog receiver skipped malformed message from {src}");
            return false;
        };
        // Past the limit the probe still forwards what it reads as a network event, on an
        // allowance of the same size: the link that just went down is not shed as readily as
        // the thousand connection lines a firewall logs beside it.
        let admission = self.limiter.take_for(peer.ip(), || is_network_event(&read));
        if let Some(before) = &admission.dropped_before {
            tracing::warn!("{}", dropped_warning(before, self.limiter.limit()));
        }
        if !admission.allowed {
            return false;
        }
        let (waiting, drops) = {
            let mut waiting = self.waiting.lock();
            waiting.push(message_of(read, src, self.times.next(now)));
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
                            self.hear(&line, peer).await;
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

/// Hears one device's connection until it closes it, it breaks off, or what it sends is no syslog.
async fn handle_tcp_syslog_connection(
    receiver: SyslogReceiver,
    mut stream: TcpStream,
    peer: SocketAddr,
) {
    let mut framer = SyslogStreamFramer::default();
    let mut chunk = [0u8; 8192];
    while let Ok(length) = stream.read(&mut chunk).await {
        if length == 0 {
            if let Some(line) = framer.end() {
                receiver.hear(&line, peer).await;
            }
            return;
        }
        for line in framer.push(&chunk[..length]) {
            receiver.hear(&line, peer).await;
        }
        if framer.is_broken() {
            tracing::debug!(
                "Syslog receiver closed a TCP connection from {peer}: what it sent is not syslog."
            );
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::receivers::{bind_tcp, bind_udp, ListenAddresses};
    use crate::test_support::{
        capture_logs, failing_socket, joined, probe_client, spawn_changing_collector,
        spawn_ingest_collector, wait_until, Collected,
    };
    use axum::http::StatusCode;
    use ou_runtime::ShutdownController;
    use ou_testkit::FailingListener;
    use tokio::io::AsyncWriteExt;

    impl SyslogReceiver {
        /// Runs both UDP and TCP listeners plus periodic batch flush until `shutdown` fires.
        async fn run_udp_and_tcp(
            self,
            udp: UdpSocket,
            tcp: TcpListener,
            flush_interval: Duration,
            shutdown: ShutdownSignal,
        ) {
            self.run_on(vec![udp], vec![tcp], flush_interval, shutdown)
                .await;
        }
    }

    const SYSLOG_ROUTE: &str = "/probe-ingest/probe/syslog";

    /// What OneUptime is told of a line that `10.0.0.1` sent.
    fn told(line: &str, received_at: DateTime<Utc>) -> Option<SyslogMessage> {
        let read = read_line(line, received_at)?;
        Some(message_of(read, "10.0.0.1".to_string(), received_at))
    }

    #[test]
    fn a_line_is_told_with_what_its_header_says() -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        for (line, facility, severity, host, app, text) in [
            (
                r#"<165>1 2026-12-11T22:14:15.003Z router.example.com evntslog 1234 ID47 [a@32473 iut="3"] Gi0/1 down"#,
                20,
                5,
                Some("router.example.com"),
                Some("evntslog"),
                "Gi0/1 down",
            ),
            (
                "<34>Oct 11 22:14:15 core-sw su[421]: 'su root' failed for lonvick",
                4,
                2,
                Some("core-sw"),
                Some("su"),
                "'su root' failed for lonvick",
            ),
            ("<14>éééééééééééééééé", 1, 6, None, None, "éééééééééééééééé"),
            // Without a priority, or with something else in its place, it is a notice.
            ("a plain message", 1, 5, None, None, "a plain message"),
            ("<ab>hello", 1, 5, None, None, "<ab>hello"),
            ("<>hello", 1, 5, None, None, "<>hello"),
            ("<1234>hello", 1, 5, None, None, "<1234>hello"),
            ("<13 hello", 1, 5, None, None, "<13 hello"),
        ] {
            let told = told(line, now).ok_or(line)?;
            assert_eq!(
                (told.facility, told.severity),
                (facility, severity),
                "{line}"
            );
            assert_eq!(told.hostname.as_deref(), host, "{line}");
            assert_eq!(told.app_name.as_deref(), app, "{line}");
            assert_eq!(told.message, text);
            assert_eq!(told.raw.as_deref(), Some(line));
        }
        let timed = told("<14>1 2026-12-11T22:14:15.003Z - - - - - text", now).ok_or("timed")?;
        assert_eq!(
            timed.timestamp.to_rfc3339(),
            "2026-12-11T22:14:15.003+00:00"
        );
        let untimed = told("<14>text", now).ok_or("untimed")?;
        assert_eq!((untimed.timestamp, untimed.received_at), (now, now));
        Ok(())
    }

    #[test]
    fn what_senders_put_around_a_line_is_no_part_of_it() {
        let now = Utc::now();
        let raw = |line: &str| told(line, now).and_then(|told| told.raw);
        assert_eq!(raw(" \t<14>text\r\n\0\0").as_deref(), Some("<14>text"));
        for nothing in ["", "\r\n", "\0\0", " \t "] {
            assert_eq!(raw(nothing), None, "{nothing:?}");
        }
        let longer = "x".repeat(MAX_SYSLOG_RAW_LENGTH + 10);
        assert_eq!(
            raw(&longer).map(|raw| raw.len()),
            Some(MAX_SYSLOG_RAW_LENGTH)
        );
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

    /// A device may send a line in any letters, in those of another encoding too, or cut inside
    /// one: each is heard and passed on, whichever byte of it is no character's first, and so is
    /// what comes after it.
    #[tokio::test]
    async fn a_line_is_heard_wherever_its_characters_begin(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, received) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::OK).await?;
        let receiver = SyslogReceiver::new(probe_client(&base_url)?, 100);
        let (udp, tcp) = (
            UdpSocket::bind("127.0.0.1:0").await?,
            TcpListener::bind("127.0.0.1:0").await?,
        );
        let (udp_address, tcp_address) = (udp.local_addr()?, tcp.local_addr()?);
        let shutdown = ShutdownController::new();
        let running =
            receiver.run_udp_and_tcp(udp, tcp, Duration::from_millis(40), shutdown.subscribe());
        let running = tokio::spawn(running);

        let lines: [&[u8]; 6] = [
            "<13>Größe der Datei überschritten".as_bytes(),
            "<13>Поток закрыт по таймауту".as_bytes(),
            // The same letters as Latin-1 writes them, and a character cut short.
            b"<13>Gr\xf6\xdfe der Datei \xfcberschritten",
            b"<13>ab\xe2\x82 is cut inside its third",
            b"<13>\xff\xfe\xfd\xfc\xfb\xfa\xf9\xf8\xf7\xf6\xf5\xf4\xf3\xf2\xf1\xf0",
            b"<13>after all of them",
        ];
        let device = UdpSocket::bind("127.0.0.1:0").await?;
        let mut connection = TcpStream::connect(tcp_address).await?;
        for line in lines {
            device.send_to(line, udp_address).await?;
            connection.write_all(&[line, b"\n"].concat()).await?;
        }
        wait_until(&|| received.lock().len() == 2 * lines.len()).await?;
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(running).await?;

        let heard = received.lock().clone();
        for line in lines {
            let line = String::from_utf8_lossy(line);
            let as_sent = heard.iter().filter(|heard| heard["raw"] == line.as_ref());
            assert_eq!(as_sent.count(), 2, "{line}: {heard:?}");
        }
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
            let told = told(&line, received_at.parse()?).ok_or("not read")?;
            let time = told.timestamp.format("%Y %b %e %H:%M:%S").to_string();
            assert_eq!(time, format!("{year} {written}"), "{received_at}");
        }
        Ok(())
    }

    #[test]
    fn past_the_limit_a_minute_lines_are_dropped_and_what_waits_is_not_shown(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let recv = SyslogReceiver::new(probe_client("http://127.0.0.1:9")?, 2);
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

        assert_eq!(
            texts_of(&received),
            vec![
                "invoice 1 sent",
                "invoice 2 sent",
                "Interface Gi0/1, changed state to down",
                "Interface Gi0/2, changed state to down",
            ]
        );
        Ok(())
    }

    /// OneUptime is told the time in milliseconds, and orders a device's messages by it.
    #[tokio::test]
    async fn each_message_of_a_burst_has_a_later_time_than_the_one_before(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, received) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::OK).await?;
        let receiver = SyslogReceiver::new(probe_client(&base_url)?, 100);
        let peer: SocketAddr = "10.0.0.1:514".parse()?;
        for number in 0..50 {
            assert!(receiver.ingest_line(&format!("<14>message {number}"), peer));
        }
        assert_eq!(receiver.flush().await?, 50);

        let received = received.lock().clone();
        let times: Vec<&str> = received
            .iter()
            .filter_map(|message| message["receivedAt"].as_str())
            .collect();
        assert_eq!(times.len(), 50);
        assert!(
            times.is_sorted_by(|before, after| before < after),
            "{times:?}"
        );
        // A message without a time of its own has the time it came in.
        assert!(received
            .iter()
            .all(|message| message["timestamp"] == message["receivedAt"]));
        Ok(())
    }

    /// The texts of the messages that OneUptime was sent.
    fn texts_of(sent: &Collected) -> Vec<String> {
        sent.lock()
            .iter()
            .map(|message| message["message"].as_str().unwrap_or("").to_string())
            .collect()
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

        let mut messages = texts_of(&received);
        messages.sort();
        assert_eq!(messages, vec!["from the first", "from the fourth"]);
        Ok(())
    }

    #[tokio::test]
    async fn what_a_device_said_before_it_closed_its_connection_is_forwarded(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, received) =
            spawn_ingest_collector(SYSLOG_ROUTE, "syslogMessages", StatusCode::OK).await?;
        let receiver = SyslogReceiver::new(probe_client(&base_url)?, 100);
        let udp = UdpSocket::bind("127.0.0.1:0").await?;
        let tcp = TcpListener::bind("127.0.0.1:0").await?;
        let address = tcp.local_addr()?;
        let shutdown = ShutdownController::new();
        let task = tokio::spawn(receiver.run_udp_and_tcp(
            udp,
            tcp,
            Duration::from_millis(40),
            shutdown.subscribe(),
        ));

        // The bytes of two connections are never mixed.
        let mut first = TcpStream::connect(address).await?;
        let mut second = TcpStream::connect(address).await?;
        first
            .write_all(b"<14>ended by a NUL\0<14>the first")
            .await?;
        second.write_all(b"<14>the second").await?;
        first.write_all(b" is not ended").await?;
        second.write_all(b" is not either").await?;
        first.shutdown().await?;
        second.shutdown().await?;
        wait_until(&|| received.lock().len() == 3).await?;
        shutdown.trigger(&ou_runtime::StartupGate::new("OneUptime", "done"));
        joined(task).await?;

        let mut messages = texts_of(&received);
        messages.sort();
        assert_eq!(
            messages,
            [
                "ended by a NUL",
                "the first is not ended",
                "the second is not either"
            ]
        );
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
        let absurd = stream_framer::MAX_SYSLOG_OCTET_FRAME_LENGTH + 42;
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
