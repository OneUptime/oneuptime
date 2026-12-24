//! Syslog (Node's `SyslogDestination`): one RFC 5424 message per entry, over TLS or TCP, framed by
//! its length or by a line break, or over UDP with a datagram for each:
//!
//! ```text
//! <110>1 2026-10-24T09:15:03.000Z oneuptime.example.com oneuptime - audit-log - {"schemaVersion":3,...}
//! ```
//!
//! Syslog has no word for "I have it". What a receiver can say is that it took nothing: it resets
//! the connection, or its host answers that the port is closed. Both come a moment after the last
//! byte left, so that moment is waited for, and a batch refused so is sent again. A receiver that
//! says nothing has what it was sent.
//!
//! A datagram holds a limited number of bytes, and a receiver cuts a longer message wherever it
//! stops reading. An entry too long for one is therefore shortened here, its values first, and
//! every message is one whole JSON entry ([`message_within`]).

use super::delivery::AuditExportDestination;
use super::delivery::{without_brackets, AuditExportDeliveryError, AuditExportDeliveryReceipt};
use super::record::AuditExportRecord;
use crate::backup_engine::cfg_str;
use crate::pg_governance::entry_values::{counted, limit_text, size_of_json};
use chrono::SecondsFormat;
use ou_http_kit::tls::{node_tls_config, node_tls_config_trusting};
use ou_http_kit::{
    certificate_name_mismatch, certificate_problem, connect_to_one_of, tls_failure_code,
    CertificateCheck, NameMismatch,
};
use ou_runtime::job_places::WaitsOutside;
use ou_security::log_parsers::js::js_len;
use ou_security::log_parsers::json::{self, JsObject, JsValue};
use ou_workflow::builder::graph_changes::limit_lines;
use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::pin;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::UdpSocket;
use tokio::time::{sleep, timeout};

/// Facility 13 (log audit) and severity 6 (informational).
const PRIORITY: u8 = 13 * 8 + 6;

/// The receiver's port where the settings name none: over TLS, also over TCP, and over UDP.
const DEFAULT_PORT: u16 = 6514;
const DEFAULT_UDP_PORT: u16 = 514;

/// The longest message over UDP where the settings name none, and the shortest and longest they
/// can: more than the last fits no datagram.
const DEFAULT_DATAGRAM_BYTES: i64 = 8192;
const LEAST_DATAGRAM_BYTES: i64 = 1024;
const MOST_DATAGRAM_BYTES: i64 = 65_507;

/// Datagrams go out in bursts that a receiver's socket holds, with a pause after each: sent back
/// to back, a batch of long entries runs over it, and what does not fit is lost.
const BURST_DATAGRAMS: usize = 32;
const BURST_BYTES: usize = 64 * 1024;

/// How much of a batch is written at once: what gets nowhere for too long ends it.
const PART_BYTES: usize = 16 * 1024;

/// The characters each value of an entry keeps, step by step, until the entry fits a datagram.
const VALUE_LIMITS: [usize; 5] = [4096, 1024, 256, 64, 16];

/// The characters each name of an entry keeps once its values are being shortened.
const NAME_LIMIT: usize = 128;

/// What an entry holds as somebody typed it, rather than an id or a time.
const SHORTENED_NAMES: [&str; 8] = [
    "resourceName",
    "userName",
    "userEmail",
    "apiKeyName",
    "mcpClientName",
    "workflowName",
    "workflowRunAsCustomRoleName",
    "workflowRunAsGiverName",
];

/// `EMSGSIZE` as Linux numbers it. The standard library has no name for it.
const MESSAGE_TOO_LONG: i32 = 90;

/// How long each step of a delivery is waited for.
struct Waits {
    /// Getting to the receiver, and each part of a batch leaving.
    idle: Duration,
    /// The receiver closing its side once it has everything.
    close: Duration,
    /// A reset that comes after a receiver has closed: it closed before it had read.
    reset: Duration,
    /// The pause between two bursts of datagrams.
    pause: Duration,
    /// The answer of the receiver's host that nothing listens, after the last datagram.
    settle: Duration,
}

const WAITS: Waits = Waits {
    idle: Duration::from_secs(30),
    close: Duration::from_secs(5),
    reset: Duration::from_millis(200),
    pause: Duration::from_millis(10),
    settle: Duration::from_secs(1),
};

/// How a message names where it comes from: a host is printable ASCII without spaces, or `-`.
fn host_name(host: &str) -> &str {
    let host = host.trim();
    let is_one = (1..=255).contains(&host.len()) && host.bytes().all(|it| it.is_ascii_graphic());
    if is_one {
        host
    } else {
        "-"
    }
}

fn message(record: &AuditExportRecord, host_name: &str) -> String {
    let at = record.created_at();
    let at = at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let entry = record.line();
    format!("<{PRIORITY}>1 {at} {host_name} oneuptime - audit-log - {entry}")
}

/// A message as it goes over a connection: its length before it, or a line break after it.
fn framed(message: &str, framing: &str) -> String {
    match framing {
        "newline" => format!("{message}\n"),
        _ => format!("{} {message}", message.len()),
    }
}

/// A text cut with how much is left out, JSON by its size.
fn shortened(value: &JsValue, limit: usize) -> JsValue {
    match value {
        JsValue::String(text) => JsValue::String(limit_text(text, limit)),
        JsValue::Array(_) | JsValue::Object(_) => match js_len(&json::stringify(value)) {
            length if length > limit => JsValue::String(size_of_json(length)),
            _ => value.clone(),
        },
        other => other.clone(),
    }
}

/// A change with each of its values shortened, and of its lines one for each 64 characters.
fn shortened_change(change: &JsValue, limit: usize) -> JsValue {
    let mut kept = JsObject::new();
    for (key, value) in change.as_object().iter().flat_map(|change| change.iter()) {
        let value = match value {
            JsValue::Array(lines) if key == "summary" => {
                let lines = lines.iter().filter_map(JsValue::as_str);
                let lines = lines.map(|line| limit_text(line, limit)).collect();
                let lines = limit_lines(lines, (limit / 64).max(1), "line");
                JsValue::Array(lines.into_iter().map(JsValue::String).collect())
            }
            value if key == "field" => value.clone(),
            value => shortened(value, limit),
        };
        kept.insert(key, value);
    }
    JsValue::Object(kept)
}

/// An entry as one message of at most `most` bytes: whole where it fits. Else its values are cut
/// shorter and shorter, then only as many changes stay as fit, with one more that counts the rest
/// (`[… 12 more changes]`). Every key of the entry stays.
fn message_within(record: &AuditExportRecord, host_name: &str, most: usize) -> String {
    let whole = message(record, host_name);
    if whole.len() <= most {
        return whole;
    }
    let mut named = record.clone().with_changes(Vec::new());
    for name in SHORTENED_NAMES {
        if let Some(JsValue::String(text)) = record.get(name) {
            named = named.with(name, JsValue::String(limit_text(text, NAME_LIMIT)));
        }
    }
    let with = |changes: Vec<JsValue>| message(&named.clone().with_changes(changes), host_name);
    let mut shortest = Vec::new();
    for limit in VALUE_LIMITS {
        let changes = record.changes().iter();
        shortest = changes.map(|it| shortened_change(it, limit)).collect();
        let message = with(shortest.clone());
        if message.len() <= most {
            return message;
        }
    }
    if shortest.is_empty() {
        return with(shortest);
    }
    let keeping = |kept: usize| {
        let (count, more) = (shortest.len() - kept, if kept > 0 { "more " } else { "" });
        let changes = if count == 1 { "change" } else { "changes" };
        let field = format!("[… {} {more}{changes}]", counted(count));
        let mut left_out = JsObject::new();
        left_out.insert("field".to_string(), JsValue::String(field));
        if record.has_summaries() {
            left_out.insert("summary".to_string(), JsValue::Null);
        }
        let kept = shortest.iter().take(kept).cloned();
        with(kept.chain([JsValue::Object(left_out)]).collect())
    };
    // A message grows with each change it keeps.
    let counts: Vec<usize> = (0..shortest.len()).collect();
    let fitting = counts.partition_point(|kept| keeping(*kept).len() <= most);
    keeping(fitting.saturating_sub(1))
}

/// The datagrams in the bursts they are sent in.
fn bursts(datagrams: &[String]) -> Vec<&[String]> {
    let (mut bursts, mut start, mut bytes) = (Vec::new(), 0, 0);
    for (at, datagram) in datagrams.iter().enumerate() {
        bytes += datagram.len();
        if at + 1 - start >= BURST_DATAGRAMS || bytes >= BURST_BYTES {
            bursts.push(&datagrams[start..=at]);
            (start, bytes) = (at + 1, 0);
        }
    }
    if start < datagrams.len() {
        bursts.push(&datagrams[start..]);
    }
    bursts
}

/// `work`, or that it took longer than `limit`.
async fn within<T>(limit: Duration, work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    let words = "the messages did not leave in time";
    let late = |_| io::Error::new(io::ErrorKind::TimedOut, words);
    timeout(limit, work).await.map_err(late)?
}

/// Where a batch goes.
struct Receiver<'a> {
    /// As the settings name it.
    host: &'a str,
    port: u16,
    protocol: &'a str,
}

impl Receiver<'_> {
    /// `error` as the person who set the export up reads it, with what to change.
    fn failure(&self, error: &io::Error) -> AuditExportDeliveryError {
        let (host, target) = (self.host, format!("{}:{}", self.host, self.port));
        if certificate_name_mismatch(error).is_some() {
            return AuditExportDeliveryError::permanent(format!("The syslog receiver's certificate is not for {host} ({}). Use the host name the certificate names.", NameMismatch::CODE));
        }
        if let Some(problem) = certificate_problem(error) {
            let problem = problem.code();
            return AuditExportDeliveryError::permanent(format!("The syslog receiver's certificate is not trusted ({problem}). If a private CA signed it, paste that CA's certificate in CA certificate."));
        }
        // One that ended while its TLS was being set up has another code: it was reset.
        let tls = tls_failure_code(error).filter(|code| code.starts_with("ERR_SSL"));
        if let Some(code) = tls {
            return AuditExportDeliveryError::permanent(format!("The TLS connection to {target} failed ({code}). Check that the receiver takes TLS on this port."));
        }
        let code = match error.kind() {
            io::ErrorKind::ConnectionRefused => "ECONNREFUSED",
            // A connection that ends while its TLS is being set up is one that was reset.
            io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof => "ECONNRESET",
            io::ErrorKind::BrokenPipe => "EPIPE",
            io::ErrorKind::TimedOut => "ETIMEDOUT",
            io::ErrorKind::NetworkUnreachable => "ENETUNREACH",
            io::ErrorKind::HostUnreachable => "EHOSTUNREACH",
            _ if error.raw_os_error() == Some(MESSAGE_TOO_LONG) => "EMSGSIZE",
            _ => "",
        };
        // The code stands for the number that the system's words end with.
        let words = error.to_string();
        let words = words.split(" (os error").next().unwrap_or_default();
        let why = match code {
            "" => format!("failed: {words}"),
            code => format!("failed ({code}): {words}"),
        };
        AuditExportDeliveryError::transient(match (self.protocol, code) {
            ("udp", "ECONNREFUSED") => format!("Nothing receives syslog over UDP at {target}: its host answered that the port is closed (ECONNREFUSED). Check the host, the port and the protocol. It is retried automatically."),
            ("udp", "EMSGSIZE") => return AuditExportDeliveryError::permanent(format!("A message was too long to send over UDP to {target} (EMSGSIZE). Lower Maximum message size.")),
            ("udp", _) => format!("Sending syslog over UDP to {target} {why}. It is retried automatically."),
            (_, "ECONNREFUSED") => format!("Nothing accepted the connection at {target} (ECONNREFUSED). Check the host, the port and the protocol. It is retried automatically."),
            (_, "ETIMEDOUT") => format!("The syslog receiver at {target} did not answer in time (ETIMEDOUT). It is retried automatically."),
            _ => format!("The connection to the syslog receiver at {target} {why}. It is retried automatically."),
        })
    }
}

/// Writes `batch` over a connection and ends it. Whether the receiver ended its side too, rather
/// than leaving it open; an error where it took no more.
async fn write_and_end(
    connection: impl AsyncRead + AsyncWrite,
    batch: &str,
    waits: &Waits,
) -> io::Result<bool> {
    let (mut from, mut to) = tokio::io::split(connection);
    let write = async {
        for part in batch.as_bytes().chunks(PART_BYTES) {
            within(waits.idle, to.write_all(part)).await?;
        }
        within(waits.idle, to.shutdown()).await
    };
    // Whatever a receiver answers is ignored, but read, so that it can go on reading itself. Over
    // TLS its end may come without the word for it.
    let read = async {
        match tokio::io::copy(&mut from, &mut tokio::io::sink()).await {
            Err(error) if error.kind() != io::ErrorKind::UnexpectedEof => Err(error),
            _ => Ok(()),
        }
    };
    let (mut write, mut read) = (pin!(write), pin!(read));
    tokio::select! {
        ended = &mut read => {
            ended?;
            write.await?;
            Ok(true)
        }
        written = &mut write => {
            written?;
            let ended = timeout(waits.close, read).await;
            ended.map_or(Ok(false), |ended| ended.map(|()| true))
        }
    }
}

/// A socket pointed at `address`, which hears it when nothing listens there.
async fn pointed_at(address: SocketAddr) -> io::Result<UdpSocket> {
    let own: SocketAddr = match address {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let socket = UdpSocket::bind(own).await?;
    socket.connect(address).await?;
    Ok(socket)
}

/// Sends each datagram, a burst at a time, to the first address that a socket can be pointed at:
/// one this host cannot reach (IPv6 where it has none) gives way to the next. Once one was sent, a
/// failure is the batch's, as sending elsewhere would send twice.
async fn send_datagrams(to: &[SocketAddr], datagrams: &[String], waits: &Waits) -> io::Result<()> {
    let mut why = io::Error::other("the host has no address to send to");
    for address in to {
        let socket = match pointed_at(*address).await {
            Ok(socket) => socket,
            Err(error) => {
                why = error;
                continue;
            }
        };
        for burst in bursts(datagrams) {
            for datagram in burst {
                socket.send(datagram.as_bytes()).await?;
            }
            sleep(waits.pause).await;
        }
        sleep(waits.settle).await;
        return socket.take_error()?.map_or(Ok(()), Err);
    }
    Err(why)
}

impl AuditExportDestination<'_> {
    /// A whole number among the settings, whether it was saved as one or as text.
    fn whole_number(&self, key: &str) -> Option<i64> {
        let value = self.config.get(key)?;
        let text = || value.as_str()?.trim().parse().ok();
        let number: f64 = value.as_f64().or_else(text)?;
        (number.fract() == 0.0).then_some(number as i64)
    }

    /// How the receiver is spoken to, and at which port.
    fn port(&self) -> (&str, u16) {
        let protocol = cfg_str(self.config, "protocol").unwrap_or("tls");
        let default = match protocol {
            "udp" => DEFAULT_UDP_PORT,
            _ => DEFAULT_PORT,
        };
        let port = self.whole_number("port");
        let port = port.and_then(|port| u16::try_from(port).ok());
        (protocol, port.filter(|port| *port > 0).unwrap_or(default))
    }

    /// The longest message over UDP.
    fn datagram_bytes(&self) -> usize {
        let bytes = self.whole_number("maxMessageSize");
        let bytes = bytes.unwrap_or(DEFAULT_DATAGRAM_BYTES);
        let bytes = bytes.clamp(LEAST_DATAGRAM_BYTES, MOST_DATAGRAM_BYTES);
        usize::try_from(bytes).unwrap_or_default()
    }

    pub(super) async fn send_syslog(
        &self,
        records: &[AuditExportRecord],
    ) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
        self.send_syslog_waiting(records, &WAITS).await
    }

    async fn send_syslog_waiting(
        &self,
        records: &[AuditExportRecord],
        waits: &Waits,
    ) -> Result<AuditExportDeliveryReceipt, AuditExportDeliveryError> {
        let host = cfg_str(self.config, "host").unwrap_or_default();
        let (protocol, port) = self.port();
        let receiver = Receiver {
            host,
            port,
            protocol,
        };
        let to = self.allowed_addresses(host).await?;
        let to: Vec<SocketAddr> = to.into_iter().map(|ip| (ip, port).into()).collect();
        let own_name = host_name(&self.host);
        let (sent, scheme) = match protocol {
            "udp" => {
                let most = self.datagram_bytes();
                let datagrams = records.iter().map(|it| message_within(it, own_name, most));
                let datagrams: Vec<String> = datagrams.collect();
                let sending = within(waits.idle, send_datagrams(&to, &datagrams, waits));
                (sending.outside().await, "syslog+udp")
            }
            _ => {
                let framing = cfg_str(self.config, "framing").unwrap_or_default();
                let batch = records
                    .iter()
                    .map(|it| framed(&message(it, own_name), framing));
                let batch: String = batch.collect();
                let scheme = if protocol == "tls" {
                    "syslog+tls"
                } else {
                    "syslog"
                };
                let sending = self.send_over_connection(&receiver, &to, &batch, waits);
                (sending.outside().await, scheme)
            }
        };
        sent.map_err(|error| receiver.failure(&error))?;
        Ok(AuditExportDeliveryReceipt {
            location: format!("{scheme}://{host}:{port}"),
            is_unconfirmed: protocol == "udp",
        })
    }

    /// Sends a batch over one connection, which TLS checks against the host's name.
    async fn send_over_connection(
        &self,
        receiver: &Receiver<'_>,
        to: &[SocketAddr],
        batch: &str,
        waits: &Waits,
    ) -> io::Result<()> {
        let mut socket = within(waits.idle, connect_to_one_of(to)).await?;
        let is_ended = if receiver.protocol == "tls" {
            let trusted = CertificateCheck::Required;
            let tls = match cfg_str(self.config, "caCertificate") {
                Some(ca) => node_tls_config_trusting(trusted, ca),
                None => node_tls_config(trusted),
            };
            // No protocol is offered: a receiver that names its own would refuse those of HTTP.
            let tls = tls.and_then(|tls| tls.offering(&[]));
            let tls = tls.map_err(io::Error::other)?;
            let connecting = tls.connect(without_brackets(receiver.host), &mut socket);
            let connection = within(waits.idle, connecting).await?;
            write_and_end(connection, batch, waits).await?
        } else {
            write_and_end(&mut socket, batch, waits).await?
        };
        if is_ended {
            sleep(waits.reset).await;
        }
        socket.take_error()?.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{failure, items, node, records_of, text, Export, TestResult};
    use super::*;
    use rcgen::{
        BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose,
        IsCa, KeyPair, KeyUsagePurpose,
    };
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use serde_json::{json, Value};
    use std::error::Error;
    use std::sync::Arc;
    use std::time::Instant;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;
    use tokio_rustls::TlsAcceptor;

    /// Short enough for a test, and long enough for this machine to answer itself.
    const SHORT: Waits = Waits {
        idle: Duration::from_secs(5),
        close: Duration::from_millis(300),
        reset: Duration::from_millis(100),
        pause: Duration::from_millis(10),
        settle: Duration::from_millis(100),
    };

    /// Each entry is the message Node wrote for it, framed as the receiver reads it.
    #[test]
    fn an_entry_is_the_message_node_wrote() -> TestResult {
        let node = node()?;
        let records = records_of(&node["rows"], 3);
        for wrote in items(&node["framed"]) {
            let framing = text(&wrote["framing"]);
            let records = records.iter();
            let sent = records.map(|it| framed(&message(it, "oneuptime.example.com"), framing));
            assert_eq!(sent.collect::<String>(), text(&wrote["sent"]));
        }
        for host in items(&node["hosts"]) {
            assert_eq!(host_name(text(&host["host"])), text(&host["name"]));
        }
        Ok(())
    }

    /// An entry too long for a datagram is shortened as Node shortened it: its names and values,
    /// then the list of its changes. It stays one whole JSON entry.
    #[test]
    fn a_long_entry_is_shortened_as_node_shortened_it() -> TestResult {
        let node = node()?;
        for wrote in items(&node["datagrams"]) {
            let number = |key: &str| usize::try_from(wrote[key].as_u64().unwrap_or_default());
            let (version, entry) = (number("version")?, number("entry")?);
            let records = records_of(&node["long"], u8::try_from(version)?);
            let host = text(&wrote["hostName"]);
            let sent = message_within(&records[entry], host, number("maxBytes")?);
            assert_eq!(sent, text(&wrote["message"]));
            let entry = sent.split_once(" - audit-log - ").map(|(_, entry)| entry);
            assert!(entry.is_some_and(|it| serde_json::from_str::<Value>(it).is_ok()));
        }
        for size in items(&node["sizes"]) {
            let export = Export::new(
                "syslog",
                json!({ "maxMessageSize": size["size"] }),
                json!({}),
            );
            assert_eq!(
                json!(export.destination().datagram_bytes()),
                size["most"],
                "{size}"
            );
        }
        for (size, most) in [
            (json!(9000), 9000),
            (json!(2048.5), 8192),
            (Value::Null, 8192),
        ] {
            let export = Export::new("syslog", json!({ "maxMessageSize": size }), json!({}));
            assert_eq!(export.destination().datagram_bytes(), most);
        }
        Ok(())
    }

    /// Whatever a receiver's connection fails with is told in Node's words, with what to change
    /// and whether trying again can help.
    #[test]
    fn a_failure_says_what_to_change() -> TestResult {
        for told in items(&node()?["syslogErrors"]) {
            let receiver = Receiver {
                host: "siem.example.com",
                port: 6514,
                protocol: text(&told["protocol"]),
            };
            let number = i32::try_from(told["number"].as_i64().unwrap_or_default())?;
            let error = receiver.failure(&io::Error::from_raw_os_error(number));
            assert_eq!(error.message, text(&told["message"]));
            assert_eq!(json!(error.retryable), told["retryable"], "{told}");
        }
        Ok(())
    }

    /// Datagrams go out as Node spread them: 32 at a time, or 64 KB.
    #[test]
    fn datagrams_go_out_in_bursts() {
        let of = |bytes: usize, count: usize| vec!["x".repeat(bytes); count];
        let counts = |datagrams: &[String]| -> Vec<usize> {
            bursts(datagrams).iter().map(|burst| burst.len()).collect()
        };
        assert_eq!(counts(&of(1000, 1)), [1]);
        assert_eq!(counts(&of(1000, 70)), [32, 32, 6]);
        assert_eq!(counts(&of(32 * 1024, 5)), [2, 2, 1]);
        assert_eq!(counts(&of(65_507, 2)), [2]);
        assert_eq!(counts(&of(65_507, 3)), [2, 1]);
        assert_eq!(
            (WAITS.pause, WAITS.settle),
            (Duration::from_millis(10), Duration::from_secs(1))
        );
    }

    /// What a receiver of the test does with a connection.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Does {
        /// Reads until the end, then closes.
        Takes,
        /// Closes its side first, and reads all the same.
        TakesInSilence,
        /// Reads everything and leaves the connection open.
        StaysOpen,
        /// Resets the connection as soon as it has it, before any TLS.
        ResetsAtOnce,
        /// Reads a few bytes and resets.
        ResetsLater,
        /// Closes the connection without a look at it.
        Closes,
    }

    struct Listening {
        port: u16,
        got: JoinHandle<io::Result<String>>,
    }

    /// Takes one connection, over TLS where there is an `acceptor`, and does with it as told.
    async fn listen(does: Does, acceptor: Option<TlsAcceptor>) -> io::Result<Listening> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let got = tokio::spawn(async move {
            let (socket, _) = listener.accept().await?;
            if does == Does::ResetsAtOnce {
                socket.set_zero_linger()?;
                return Ok(String::new());
            }
            match acceptor {
                Some(acceptor) => {
                    let mut stream = acceptor.accept(socket).await?;
                    let got = take(&mut stream, does).await?;
                    if does == Does::ResetsLater {
                        stream.get_ref().0.set_zero_linger()?;
                    }
                    Ok(got)
                }
                None => {
                    let mut socket = socket;
                    let got = take(&mut socket, does).await?;
                    if does == Does::ResetsLater {
                        socket.set_zero_linger()?;
                    }
                    Ok(got)
                }
            }
        });
        Ok(Listening { port, got })
    }

    async fn take<S: AsyncRead + AsyncWrite + Unpin>(
        from: &mut S,
        does: Does,
    ) -> io::Result<String> {
        let mut got = Vec::new();
        match does {
            Does::Closes | Does::ResetsAtOnce => {}
            Does::ResetsLater => {
                got = vec![0; 10];
                from.read_exact(&mut got).await?;
            }
            Does::StaysOpen => {
                from.read_to_end(&mut got).await?;
                sleep(Duration::from_secs(2)).await;
            }
            Does::TakesInSilence => {
                from.shutdown().await?;
                from.read_to_end(&mut got).await?;
            }
            Does::Takes => {
                from.write_all(b"welcome").await?;
                from.read_to_end(&mut got).await?;
            }
        }
        Ok(String::from_utf8_lossy(&got).into_owned())
    }

    /// The certificate of a CA of the test's own, each with a name of its own, and a receiver that
    /// shows one it signed for `names`, for the use of a server.
    fn certified(names: &[&str]) -> Result<(String, TlsAcceptor), Box<dyn Error>> {
        certified_for(ExtendedKeyUsagePurpose::ServerAuth, names)
    }

    /// The same, with the certificate for `usage`.
    fn certified_for(
        usage: ExtendedKeyUsagePurpose,
        names: &[&str],
    ) -> Result<(String, TlsAcceptor), Box<dyn Error>> {
        let mut ca = CertificateParams::new(Vec::<String>::new())?;
        let name = format!("The CA of {}", names.join(", "));
        ca.distinguished_name.push(DnType::CommonName, name);
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let ca = CertifiedIssuer::self_signed(ca, KeyPair::generate()?)?;
        let key = KeyPair::generate()?;
        let names: Vec<String> = names.iter().map(ToString::to_string).collect();
        let mut leaf = CertificateParams::new(names)?;
        leaf.extended_key_usages = vec![usage];
        let leaf = CertificateDer::from(leaf.signed_by(&key, &ca)?.der().to_vec());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![leaf], key)?;
        Ok((ca.pem(), TlsAcceptor::from(Arc::new(config))))
    }

    /// Every entry arrives, over TCP and over TLS, in either framing, at a receiver that closes
    /// when it has them, before it, or never.
    #[tokio::test]
    async fn every_entry_arrives() -> TestResult {
        let records = records_of(&node()?["rows"], 3);
        let sent = |framing: &str| -> String {
            let records = records.iter();
            let sent = records.map(|it| framed(&message(it, "oneuptime.example.com"), framing));
            sent.collect()
        };
        let (ca, acceptor) = certified(&["localhost"])?;
        for (scheme, protocol) in [("syslog", "tcp"), ("syslog+tls", "tls")] {
            let acceptor = (protocol == "tls").then_some(acceptor.clone());
            for (does, framing) in [
                (Does::Takes, "octet-counting"),
                (Does::TakesInSilence, "newline"),
                (Does::StaysOpen, "octet-counting"),
            ] {
                let receiver = listen(does, acceptor.clone()).await?;
                let port = receiver.port;
                let config = json!({
                    "host": "localhost",
                    "port": if does == Does::Takes { json!(port) } else { json!(port.to_string()) },
                    "protocol": protocol,
                    "framing": framing,
                    "caCertificate": ca,
                });
                let export = Export::new("syslog", config, json!({}));
                let start = Instant::now();
                let arrived = export
                    .destination()
                    .send_syslog_waiting(&records, &SHORT)
                    .await;
                let receipt =
                    AuditExportDeliveryReceipt::at(format!("{scheme}://localhost:{port}"));
                assert_eq!(arrived, Ok(receipt), "{protocol} {does:?}");
                let waited = start.elapsed();
                assert!(
                    does != Does::StaysOpen || waited >= SHORT.close,
                    "{waited:?}"
                );
                assert!(waited < Duration::from_secs(2), "{does:?} took {waited:?}");
                assert_eq!(receiver.got.await??, sent(framing), "{protocol} {does:?}");
            }
        }
        // One that ends its side while most of the batch is still on its way, and one that has the
        // whole batch before it ends.
        let batch = sent("newline");
        for (does, holds) in [(Does::TakesInSilence, 64), (Does::Takes, batch.len())] {
            let (ours, mut theirs) = tokio::io::duplex(holds);
            let got = tokio::spawn(async move { take(&mut theirs, does).await });
            assert!(write_and_end(ours, &batch, &SHORT).await?, "{does:?}");
            assert_eq!(got.await??, batch, "{does:?}");
        }
        // A receiver that says nothing has five seconds, as it had on Node.
        assert_eq!(
            (WAITS.idle, WAITS.close),
            (Duration::from_secs(30), Duration::from_secs(5))
        );
        Ok(())
    }

    /// A receiver that takes nothing (a load balancer with no server behind it) or that goes away
    /// while it is sent to is a failure, to be tried again, over TCP as over TLS. The entries of
    /// a batch that nobody has are not counted as sent.
    #[tokio::test]
    async fn a_receiver_that_takes_nothing_is_a_failure() -> TestResult {
        // More than a receiver's TLS can have read along with the handshake.
        let records = records_of(&node()?["rows"], 3);
        let records: Vec<_> = records.iter().cycle().take(500).cloned().collect();
        let (ca, acceptor) = certified(&["localhost"])?;
        for protocol in ["tcp", "tls"] {
            for does in [Does::ResetsAtOnce, Does::ResetsLater, Does::Closes] {
                let acceptor = (protocol == "tls").then_some(acceptor.clone());
                let receiver = listen(does, acceptor).await?;
                let config = json!({
                    "host": "localhost",
                    "port": receiver.port,
                    "protocol": protocol,
                    "caCertificate": ca,
                });
                let export = Export::new("syslog", config, json!({}));
                let sent = export
                    .destination()
                    .send_syslog_waiting(&records, &SHORT)
                    .await;
                assert!(sent.is_err(), "{protocol} {does:?}: it was delivered");
                let error = failure(sent)?;
                let target = format!("localhost:{}", receiver.port);
                let starts = format!("The connection to the syslog receiver at {target} failed (E");
                assert!(
                    error.message.starts_with(&starts),
                    "{protocol} {does:?}: {error:?}"
                );
                let ends = ". It is retried automatically.";
                assert!(error.message.ends_with(ends), "{error:?}");
                assert!(error.retryable, "{error:?}");
                receiver.got.await??;
            }
            // One that is not there.
            let closed = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
            let config = json!({ "host": "127.0.0.1", "port": closed, "protocol": protocol });
            let export = Export::new("syslog", config, json!({}));
            let error = failure(export.destination().deliver(&records, false).await)?;
            assert_eq!(error.message, format!("Nothing accepted the connection at 127.0.0.1:{closed} (ECONNREFUSED). Check the host, the port and the protocol. It is retried automatically."));
            assert!(error.retryable);
        }
        Ok(())
    }

    /// A certificate nobody trusts, one of another host and a receiver that speaks no TLS are
    /// settings to change; one that does not answer is tried again.
    #[tokio::test]
    async fn a_receiver_that_is_not_the_one_named_is_sent_nothing() -> TestResult {
        let node = node()?;
        let told = |code: &str| {
            let mut told = items(&node["certificates"]).iter();
            told.find(|it| it["code"] == code)
                .map(|it| text(&it["message"]))
        };
        let records = records_of(&node["rows"], 3);
        let (_ca, acceptor) = certified(&["localhost"])?;
        let (other_ca, other) = certified(&["other.example.com"])?;
        for (acceptor, trusted, code) in [
            (
                acceptor.clone(),
                json!(other_ca),
                "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
            ),
            (acceptor, Value::Null, "UNABLE_TO_VERIFY_LEAF_SIGNATURE"),
            (other, json!(other_ca), "ERR_TLS_CERT_ALTNAME_INVALID"),
        ] {
            let receiver = listen(Does::Takes, Some(acceptor)).await?;
            let config =
                json!({ "host": "localhost", "port": receiver.port, "caCertificate": trusted });
            let export = Export::new("syslog", config, json!({}));
            let sent = export
                .destination()
                .send_syslog_waiting(&records, &SHORT)
                .await;
            let error = failure(sent)?;
            assert_eq!(Some(error.message.as_str()), told(code));
            assert!(!error.retryable, "{error:?}");
            assert!(receiver.got.await?.is_err(), "it was sent the entries");
        }

        // One that may only be a client's is as little a matter of trying again.
        let (ca, acceptor) = certified_for(ExtendedKeyUsagePurpose::ClientAuth, &["localhost"])?;
        let receiver = listen(Does::Takes, Some(acceptor)).await?;
        let config = json!({ "host": "localhost", "port": receiver.port, "caCertificate": ca });
        let export = Export::new("syslog", config, json!({}));
        let error = failure(export.destination().deliver(&records, false).await)?;
        assert_eq!(error.message, "The syslog receiver's certificate is not trusted (INVALID_PURPOSE). If a private CA signed it, paste that CA's certificate in CA certificate.");
        assert!(!error.retryable);

        // One that answers in plain text, and one that does not answer at all.
        for (does, starts, ends, retryable) in [
            (
                Does::Takes,
                "The TLS connection to 127.0.0.1:",
                " failed (ERR_SSL_WRONG_VERSION_NUMBER). Check that the receiver takes TLS on this port.",
                false,
            ),
            (
                Does::StaysOpen,
                "The syslog receiver at 127.0.0.1:",
                " did not answer in time (ETIMEDOUT). It is retried automatically.",
                true,
            ),
        ] {
            let receiver = listen(does, None).await?;
            let config = json!({ "host": "127.0.0.1", "port": receiver.port, "caCertificate": ca });
            let export = Export::new("syslog", config, json!({}));
            let waits = Waits {
                idle: Duration::from_millis(300),
                ..SHORT
            };
            let sent = export
                .destination()
                .send_syslog_waiting(&records, &waits)
                .await;
            let error = failure(sent)?;
            assert!(error.message.starts_with(starts), "{error:?}");
            assert!(error.message.ends_with(ends), "{error:?}");
            assert_eq!(error.retryable, retryable, "{error:?}");
        }
        Ok(())
    }

    /// Over UDP each entry is a datagram, and a port that nobody listens on is a failure, also
    /// where there is only one entry to hear it by.
    #[tokio::test]
    async fn a_closed_udp_port_is_a_failure() -> TestResult {
        let records = records_of(&node()?["rows"], 3);
        let receiver = UdpSocket::bind("127.0.0.1:0").await?;
        let port = receiver.local_addr()?.port();
        let config = json!({ "host": "127.0.0.1", "port": port, "protocol": "udp" });
        let export = Export::new("syslog", config, json!({}));
        let start = Instant::now();
        let many: Vec<AuditExportRecord> = records.iter().cycle().take(70).cloned().collect();
        let count = many.len();
        let reading = tokio::spawn(async move {
            let (mut got, mut datagram) = (Vec::new(), vec![0; 65_535]);
            while got.len() < count {
                let length = within(SHORT.idle, receiver.recv(&mut datagram)).await?;
                got.push(String::from_utf8_lossy(&datagram[..length]).into_owned());
            }
            io::Result::Ok(got)
        });
        let sent = export
            .destination()
            .send_syslog_waiting(&many, &SHORT)
            .await;
        let receipt = AuditExportDeliveryReceipt {
            location: format!("syslog+udp://127.0.0.1:{port}"),
            is_unconfirmed: true,
        };
        assert_eq!(sent, Ok(receipt));
        // Three bursts with a pause after each, then the wait for an answer.
        assert!(start.elapsed() >= SHORT.pause * 3 + SHORT.settle);
        let wrote = many.iter().map(|it| message(it, "oneuptime.example.com"));
        assert_eq!(reading.await??, wrote.collect::<Vec<_>>());

        // Nobody listens there any more.
        for count in [1, records.len()] {
            let sent = export
                .destination()
                .send_syslog_waiting(&records[..count], &SHORT)
                .await;
            let error = failure(sent)?;
            assert_eq!(error.message, format!("Nothing receives syslog over UDP at 127.0.0.1:{port}: its host answered that the port is closed (ECONNREFUSED). Check the host, the port and the protocol. It is retried automatically."));
            assert!(error.retryable);
        }
        Ok(())
    }

    /// An address this host has no way to gives way to the next one, of either kind.
    #[tokio::test]
    async fn datagrams_go_to_an_address_that_can_be_reached() -> TestResult {
        // A socket is only pointed at the address of everybody on the network when it asks for that.
        let nowhere: SocketAddr = "255.255.255.255:9".parse()?;
        let datagrams = ["an entry".to_string()];
        for own in ["127.0.0.1:0", "[::1]:0"] {
            let receiver = UdpSocket::bind(own).await?;
            let there = receiver.local_addr()?;
            send_datagrams(&[nowhere, there], &datagrams, &SHORT).await?;
            let mut datagram = [0; 64];
            let length = receiver.recv(&mut datagram).await?;
            assert_eq!(&datagram[..length], b"an entry");
        }
        assert!(send_datagrams(&[nowhere], &datagrams, &SHORT)
            .await
            .is_err());
        let error = send_datagrams(&[], &datagrams, &SHORT).await.err();
        let words = "the host has no address to send to";
        assert_eq!(error.map(|error| error.to_string()).as_deref(), Some(words));

        // The port where the settings name none, and none that is no port.
        for (protocol, port, asked) in [
            ("udp", Value::Null, 514),
            ("udp", json!(0), 514),
            ("tcp", json!(70_000), 6514),
            ("tls", json!("none"), 6514),
        ] {
            let config = json!({ "host": "10.0.0.1", "protocol": protocol, "port": port });
            let export = Export::new("syslog", config, json!({}));
            let (_, found) = export.destination().port();
            assert_eq!(found, asked, "{protocol}");
        }
        Ok(())
    }
}
