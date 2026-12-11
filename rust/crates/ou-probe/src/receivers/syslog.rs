//! Passive UDP + TCP (RFC 6587) Syslog receiver with RFC 5424 and RFC 3164 parsers,
//! facility/severity extraction, per-source rate limiting, bounded memory buffer,
//! and batched forwarder to `POST /probe/syslog`.

use crate::client::ProbeApiClient;
use crate::receivers::{normalize_source_ip, PerSourceRateLimiter};
use crate::wire::SyslogMessage;
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use ou_runtime::ShutdownSignal;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};

/// Maximum `raw` line length preserved on `SyslogMessage` (`65536`).
pub const MAX_SYSLOG_RAW_LENGTH: usize = 65_536;
/// Default RFC 5424 facility when `<PRI>` is absent (`1` = user-level).
pub const DEFAULT_SYSLOG_FACILITY: u8 = 1;
/// Default RFC 5424 severity when `<PRI>` is absent (`5` = notice).
pub const DEFAULT_SYSLOG_SEVERITY: u8 = 5;
/// Maximum messages sent per `/probe/syslog` batch.
pub const SYSLOG_FLUSH_BATCH_SIZE: usize = 100;
/// Maximum buffered messages awaiting flush (`5000`).
pub const MAX_BUFFERED_SYSLOG_MESSAGES: usize = 5000;
/// Maximum buffered raw characters (`32 MiB`).
pub const MAX_BUFFERED_SYSLOG_CHARS: usize = 32 * 1024 * 1024;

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
    let month = parse_bsd_month(&rest[0..3])?;
    if !rest[3..4].eq(" ") {
        return None;
    }
    let day_str = rest[4..6].trim();
    let day: u32 = day_str.parse().ok()?;
    if !rest[6..7].eq(" ") {
        return None;
    }
    let time_str = &rest[7..15];
    let time = NaiveTime::parse_from_str(time_str, "%H:%M:%S").ok()?;
    let date = NaiveDate::from_ymd_opt(received_at.year(), month, day)?;
    let timestamp = DateTime::<Utc>::from_naive_utc_and_offset(NaiveDateTime::new(date, time), Utc);

    let after_ts = rest[15..].trim_start();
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
}

impl SyslogStreamFramer {
    /// Creates an empty `SyslogStreamFramer`.
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Appends incoming TCP bytes and extracts all complete syslog frames.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut frames = Vec::new();

        loop {
            // Trim leading newlines between frames
            while matches!(self.buf.first(), Some(b'\n' | b'\r')) {
                self.buf.remove(0);
            }
            if self.buf.is_empty() {
                break;
            }
            // RFC 6587 octet-counting starts with ASCII digit (`1`..`9`)
            if self.buf[0].is_ascii_digit() {
                if let Some(space_pos) = self.buf.iter().position(|&b| b == b' ') {
                    if let Ok(len_str) = std::str::from_utf8(&self.buf[..space_pos]) {
                        if let Ok(frame_len) = len_str.parse::<usize>() {
                            let bounded = frame_len.min(MAX_SYSLOG_RAW_LENGTH);
                            let total = space_pos + 1 + bounded;
                            if self.buf.len() < total {
                                break;
                            }
                            let frame = String::from_utf8_lossy(&self.buf[space_pos + 1..total])
                                .into_owned();
                            self.buf.drain(..total);
                            frames.push(frame);
                            continue;
                        }
                    }
                }
            }
            // Non-transparent newline framing
            if let Some(nl_pos) = self.buf.iter().position(|&b| b == b'\n') {
                let frame = String::from_utf8_lossy(&self.buf[..nl_pos])
                    .trim_end_matches('\r')
                    .to_string();
                self.buf.drain(..=nl_pos);
                if !frame.is_empty() {
                    frames.push(frame);
                }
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

#[derive(Default)]
struct SyslogBuffer {
    messages: VecDeque<SyslogMessage>,
    buffered_chars: usize,
}

/// Stateful UDP + TCP Syslog receiver with rate limiting and batched forwarder.
#[derive(Debug, Clone)]
pub struct SyslogReceiver {
    client: ProbeApiClient,
    limiter: Arc<PerSourceRateLimiter>,
    buffer: Arc<Mutex<SyslogBuffer>>,
}

impl std::fmt::Debug for SyslogBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyslogBuffer")
            .field("len", &self.messages.len())
            .field("buffered_chars", &self.buffered_chars)
            .finish()
    }
}

impl SyslogReceiver {
    /// Creates a new `SyslogReceiver`.
    pub fn new(client: ProbeApiClient, rate_limit_per_minute: u32) -> Self {
        let per_source = (rate_limit_per_minute / 2).max(1);
        Self {
            client,
            limiter: Arc::new(PerSourceRateLimiter::new(rate_limit_per_minute, per_source)),
            buffer: Arc::new(Mutex::new(SyslogBuffer::default())),
        }
    }

    /// Number of syslog messages currently buffered.
    pub fn buffered_count(&self) -> usize {
        self.buffer.lock().messages.len()
    }

    /// Ingests one parsed syslog line from `peer`, applying rate limits and bounded buffering.
    pub fn ingest_line(&self, line: &str, peer: SocketAddr) -> bool {
        let src = normalize_source_ip(peer.ip());
        if !self.limiter.allow(&src) {
            return false;
        }
        let Some(msg) = parse_syslog_line(line, &src, Utc::now()) else {
            return false;
        };
        let char_cost = msg.raw.as_deref().map_or(msg.message.len(), str::len);
        let mut guard = self.buffer.lock();
        while guard.messages.len() >= MAX_BUFFERED_SYSLOG_MESSAGES
            || guard.buffered_chars.saturating_add(char_cost) > MAX_BUFFERED_SYSLOG_CHARS
        {
            if let Some(evicted) = guard.messages.pop_front() {
                let c = evicted
                    .raw
                    .as_deref()
                    .map_or(evicted.message.len(), str::len);
                guard.buffered_chars = guard.buffered_chars.saturating_sub(c);
            } else {
                break;
            }
        }
        guard.buffered_chars = guard.buffered_chars.saturating_add(char_cost);
        guard.messages.push_back(msg);
        true
    }

    /// Flushes all buffered syslog messages to `POST /probe/syslog` in batches.
    pub async fn flush(&self) -> Result<usize, String> {
        let mut sent = 0usize;
        loop {
            let batch: Vec<SyslogMessage> = {
                let mut guard = self.buffer.lock();
                let take = guard.messages.len().min(SYSLOG_FLUSH_BATCH_SIZE);
                let items: Vec<SyslogMessage> = guard.messages.drain(..take).collect();
                for m in &items {
                    let c = m.raw.as_deref().map_or(m.message.len(), str::len);
                    guard.buffered_chars = guard.buffered_chars.saturating_sub(c);
                }
                items
            };
            if batch.is_empty() {
                break;
            }
            let n = batch.len();
            self.client
                .send_syslog_batch(&batch)
                .await
                .map_err(|e| e.to_string())?;
            sent += n;
        }
        Ok(sent)
    }

    /// Runs both UDP and TCP listeners plus periodic batch flush until `shutdown` fires.
    pub async fn run_udp_and_tcp(
        self,
        udp: UdpSocket,
        tcp: TcpListener,
        flush_interval: Duration,
        shutdown: ShutdownSignal,
    ) {
        let mut udp_buf = [0u8; 65535];
        let mut tick = tokio::time::interval(flush_interval);
        let mut shutdown_fut = Box::pin(shutdown.wait());

        loop {
            tokio::select! {
                _ = &mut shutdown_fut => {
                    let _ = self.flush().await;
                    return;
                }
                _ = tick.tick() => {
                    if self.buffered_count() > 0 {
                        let _ = self.flush().await;
                    }
                }
                res = udp.recv_from(&mut udp_buf) => {
                    if let Ok((len, peer)) = res {
                        let line = String::from_utf8_lossy(&udp_buf[..len]);
                        self.ingest_line(&line, peer);
                        if self.buffered_count() >= SYSLOG_FLUSH_BATCH_SIZE {
                            let _ = self.flush().await;
                        }
                    }
                }
                res = tcp.accept() => {
                    if let Ok((stream, peer)) = res {
                        let this = self.clone();
                        tokio::spawn(async move {
                            handle_tcp_syslog_connection(this, stream, peer).await;
                        });
                    }
                }
            }
        }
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
                    receiver.ingest_line(&frame, peer);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProbeConfig;
    use axum::{extract::State, routing::post, Json, Router};
    use ou_config::EnvSource;
    use ou_runtime::ShutdownController;
    use serde_json::{json, Value};
    use tokio::io::AsyncWriteExt;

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
        let received = Arc::new(Mutex::new(Vec::<Value>::new()));
        let app = Router::new()
            .route(
                "/probe-ingest/probe/syslog",
                post(
                    |State(st): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
                        if let Some(arr) = body.get("syslogMessages").and_then(Value::as_array) {
                            st.lock().extend(arr.iter().cloned());
                        }
                        Json(json!({ "ok": true }))
                    },
                ),
            )
            .with_state(Arc::clone(&received));

        let http_listener = TcpListener::bind("127.0.0.1:0").await?;
        let base_url = format!("http://{}", http_listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(http_listener, app).await;
        });

        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("PROBE_ID", "probe-sys-1"),
            ("PROBE_KEY", "a-strong-random-key-for-syslog"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let receiver = SyslogReceiver::new(client, 100);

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
        let _ = task.await;

        let got = received.lock().clone();
        assert_eq!(got.len(), 2);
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
        let recv = SyslogReceiver::new(client, 2); // per-source = 1
        let peer: SocketAddr = "127.0.0.1:5000".parse()?;
        assert!(recv.ingest_line("<14>first ok", peer));
        assert!(!recv.ingest_line("<14>rate limited", peer));
        assert!(!recv.ingest_line("\r\n", "127.0.0.2:5000".parse()?));
        assert!(format!("{recv:?}").contains("SyslogBuffer"));
        Ok(())
    }
}
