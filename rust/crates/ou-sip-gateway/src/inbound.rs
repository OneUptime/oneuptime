//! The inbound SIP server and B2BUA (`SipInboundServer.ts`), over UDP and TCP.
//!
//! It answers calls a PBX (Wazo Platform, Asterisk, FreePBX, Cisco CUCM,
//! Avaya Aura, 3CX, FreeSWITCH, Kamailio) sends it, asks OneUptime's
//! Incoming Call Policy webhook (`/notification/incoming-call/voice`) what to
//! do with a signed request, and does it: speaks a greeting, dials the
//! on-call responder and bridges the audio (with a ring timeout and the next
//! responder when one does not answer), and hangs up with BYE or CANCEL.

use std::collections::{HashMap, HashSet};
use std::future::{pending, Future};
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::serve::Listener;
use chrono::{SecondsFormat, Utc};
use ou_i18n::ServerTranslator;
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{Notify, OnceCell};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{sleep, timeout, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use ou_config::js::is_whitespace;

use crate::calls::CallsInProgress;
use crate::client::{
    random_branch, random_tag, BridgeStatus, SipBridgeLegInput, SipBridgeLegResult, SipClient,
};
use crate::js;
use crate::rtp::RtpSession;
use crate::sdp::{
    format_sdp_crypto_line, generate_sdp_crypto_attribute, parse_sdp_answer, NegotiatedCodec,
    ParsedSdpAnswer, SdpCryptoAttribute,
};
use crate::sip_message::{
    extract_sip_stream_messages, parse_cseq_header, parse_sip_message, serialize_sip_request,
    serialize_sip_response, SipMessage, MAX_SIP_STREAM_BUFFER_BYTES,
};
use crate::srtp::{SipSrtpMode, SrtpContext};
use crate::transaction::{AnswersGiven, Repeats, RequestId, SipTimers};
use crate::transport::{detect_local_ip, SipEndpointConfig};
use crate::tts::TtsEngine;
use crate::webhook::{NoAnswer, Patience, Question, Report, Reports};
use crate::GatewayError;

/// `SIP_LISTEN_TRANSPORT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SipInboundTransportMode {
    Udp,
    Tcp,
    #[default]
    Both,
}

impl SipInboundTransportMode {
    /// `udp` or `tcp` in any case; anything else is both.
    pub fn parse_lenient(value: &str) -> Self {
        match value.to_lowercase().as_str() {
            "udp" => Self::Udp,
            "tcp" => Self::Tcp,
            _ => Self::Both,
        }
    }
}

/// How the inbound server is made (`SipInboundServerConfig`).
#[derive(Debug, Clone)]
pub struct SipInboundServerConfig {
    pub listen_host: Option<String>,
    pub listen_port: u16,
    pub transport: SipInboundTransportMode,
    pub local_ip: Option<String>,
    pub allowed_ips: Vec<String>,
    pub incoming_call_webhook_url: String,
    pub gateway_secret: Option<String>,
    pub outbound_sip: Option<SipEndpointConfig>,
    pub rtp_port_min: Option<f64>,
    pub rtp_port_max: Option<f64>,
    pub srtp_mode: Option<SipSrtpMode>,
    pub frame_interval_ms: Option<f64>,
    pub tts: Arc<TtsEngine>,
}

/// One step of what the Incoming Call Policy says to do (`InboundCallAction`).
#[derive(Debug, Clone, PartialEq)]
pub enum InboundCallAction {
    Say {
        text: String,
        language: Option<String>,
    },
    Dial {
        to: String,
        from: Option<String>,
        timeout_seconds: Option<f64>,
        status_callback_url: Option<String>,
    },
    Hangup,
}

/// The steps of a webhook's answer (`parseActionArray`): a JSON array of
/// `say`, `dial` and `hangup` objects. `None` for anything else.
pub(crate) fn parse_action_array(raw_text: &str) -> Option<Vec<InboundCallAction>> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw_text) else {
        return None;
    };
    let string = |item: &serde_json::Map<String, Value>, key: &str| {
        item.get(key).and_then(Value::as_str).map(str::to_string)
    };
    let mut actions = Vec::new();
    for item in &items {
        let Value::Object(record) = item else {
            continue;
        };
        let kind = record
            .get("action")
            .filter(|action| js::truthy(action))
            .map(js::string_of)
            .unwrap_or_default()
            .to_lowercase();
        match kind.as_str() {
            "say" => {
                if let Some(text) = string(record, "text") {
                    actions.push(InboundCallAction::Say {
                        text,
                        language: string(record, "language"),
                    });
                }
            }
            "dial" => {
                if let Some(to) = string(record, "to") {
                    actions.push(InboundCallAction::Dial {
                        to,
                        from: string(record, "from"),
                        timeout_seconds: record.get("timeoutSeconds").and_then(Value::as_f64),
                        status_callback_url: string(record, "statusCallbackUrl"),
                    });
                }
            }
            "hangup" => actions.push(InboundCallAction::Hangup),
            _ => {}
        }
    }
    Some(actions)
}

/// The user part of a SIP URI or header (`extractSipUser`): what is between
/// `sip:` or `sips:` (any case) and `@`.
pub fn extract_sip_user(header_or_uri: &str) -> String {
    let raw = ou_config::js::trim(header_or_uri);
    for start in sip_scheme_starts(raw) {
        let rest = &raw[start..];
        let end = rest
            .find(|ch: char| ch == '@' || ch == ';' || ch == '>' || is_whitespace(ch))
            .unwrap_or(rest.len());
        if end > 0 && rest[end..].starts_with('@') {
            return js::trim_string(&rest[..end]);
        }
    }
    String::new()
}

/// Where each `sip:` or `sips:` (any case) in `text` ends, in order; the
/// position of a scheme as `sips?:` matches it (`sips:` before `sip` + `s`).
fn sip_scheme_starts(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut starts = Vec::new();
    for index in 0..bytes.len() {
        let Some(prefix) = bytes.get(index..index + 3) else {
            break;
        };
        if !prefix.eq_ignore_ascii_case(b"sip") {
            continue;
        }
        match (bytes.get(index + 3), bytes.get(index + 4)) {
            (Some(b's' | b'S'), Some(b':')) => starts.push(index + 5),
            (Some(b':'), _) => starts.push(index + 4),
            _ => {}
        }
    }
    starts
}

/// Where a `sip:` or `sips:` (any case) that `text` starts with ends.
fn scheme_at_start(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if !bytes.get(..3)?.eq_ignore_ascii_case(b"sip") {
        return None;
    }
    match (bytes.get(3), bytes.get(4)) {
        (Some(b's' | b'S'), Some(b':')) => Some(5),
        (Some(b':'), _) => Some(4),
        _ => None,
    }
}

/// The URI a Contact or From names (`extractSipContactUri`): the one in
/// angle brackets, else the first bare `sip:` or `sips:` URI.
fn extract_sip_contact_uri(header_value: &str) -> String {
    let raw = ou_config::js::trim(header_value);
    // /<(sips?:[^>]+)>/i
    for (index, _) in raw.match_indices('<') {
        let inner = &raw[index + 1..];
        let Some(scheme_end) = scheme_at_start(inner) else {
            continue;
        };
        let rest = &inner[scheme_end..];
        if let Some(close) = rest.find('>').filter(|close| *close > 0) {
            return js::trim_string(&inner[..scheme_end + close]);
        }
    }
    // /(sips?:[^\s;>]+)/i
    for (index, _) in raw.char_indices() {
        let rest = &raw[index..];
        let Some(scheme_end) = scheme_at_start(rest) else {
            continue;
        };
        let uri = &rest[scheme_end..];
        let end = uri
            .find(|ch: char| ch == ';' || ch == '>' || is_whitespace(ch))
            .unwrap_or(uri.len());
        if end > 0 {
            return js::trim_string(&rest[..scheme_end + end]);
        }
    }
    String::new()
}

/// An address without the `::ffff:` IPv4-mapped prefix.
fn normalize_ip(raw: &str) -> String {
    let trimmed = ou_config::js::trim(raw);
    match trimmed.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("::ffff:") => trimmed[7..].to_string(),
        _ => trimmed.to_string(),
    }
}

fn peer_ip_of(addr: &SocketAddr) -> String {
    match addr.ip() {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => normalize_ip(&ip.to_string()),
    }
}

/// The SDP answer to an inbound offer (`buildNegotiatedSdpAnswer`): the
/// codec the offer chose, its telephone-event, and our key when SRTP was agreed.
fn build_negotiated_sdp_answer(
    local_ip: &str,
    local_rtp_port: u16,
    offer: &ParsedSdpAnswer,
    local_crypto: Option<&SdpCryptoAttribute>,
) -> String {
    let sid = crate::sdp::unix_seconds();
    let mut payload_types = vec![offer.codec_payload_type.to_string()];
    if let Some(te) = offer.telephone_event_payload_type {
        payload_types.push(te.to_string());
    }
    let media_profile = match local_crypto {
        Some(_) if offer.media_protocol == "RTP/SAVP" || offer.media_protocol == "RTP/SAVPF" => {
            offer.media_protocol.as_str()
        }
        _ => "RTP/AVP",
    };
    let mut lines = vec![
        "v=0".to_string(),
        format!("o=oneuptime {sid} {sid} IN IP4 {local_ip}"),
        "s=OneUptime Inbound SIP Gateway".to_string(),
        format!("c=IN IP4 {local_ip}"),
        "t=0 0".to_string(),
        format!(
            "m=audio {local_rtp_port} {media_profile} {}",
            payload_types.join(" ")
        ),
        if offer.codec == NegotiatedCodec::Pcma {
            "a=rtpmap:8 PCMA/8000".to_string()
        } else {
            "a=rtpmap:0 PCMU/8000".to_string()
        },
    ];
    if let Some(te) = offer.telephone_event_payload_type {
        lines.push(format!("a=rtpmap:{te} telephone-event/8000"));
        lines.push(format!("a=fmtp:{te} 0-15"));
    }
    if let Some(crypto) = local_crypto {
        lines.push(format_sdp_crypto_line(crypto));
    }
    lines.push("a=ptime:20".to_string());
    lines.push("a=sendrecv".to_string());
    lines.push(String::new());
    lines.join("\r\n")
}

const MAX_ACTION_ROUNDS: u32 = 25;

/// How long a gateway that stops waits for the telephone systems to hear that their calls are over.
const TAKES_LEAVE_FOR: Duration = Duration::from_secs(2);

/// What the caller hears while OneUptime does not answer, and when it still does not. The
/// server's locales word both in the call's language (`IncomingCallMessages.ts`).
const HOLD_THE_LINE: &str = "Please hold the line.";
const CANNOT_BE_PUT_THROUGH: &str =
    "Your call cannot be put through right now. Please try again later.";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// A TCP connection a PBX opened.
struct TcpConnection {
    writer: tokio::sync::Mutex<OwnedWriteHalf>,
    closed: AtomicBool,
    reader: Mutex<Option<JoinHandle<()>>>,
}

impl TcpConnection {
    async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(reader) = lock(&self.reader).take() {
            reader.abort();
        }
        let _ = self.writer.lock().await.shutdown().await;
    }
}

/// Where a response or request to a peer goes.
#[derive(Clone)]
enum PacketSender {
    Udp {
        inner: std::sync::Weak<InboundInner>,
        peer: SocketAddr,
    },
    Tcp(Arc<TcpConnection>),
}

impl PacketSender {
    /// Whether messages can be lost on the way, and are therefore sent again.
    fn is_udp(&self) -> bool {
        matches!(self, Self::Udp { .. })
    }

    /// Sends, ignoring failures, as the Node.js gateway's `sendPacket` did.
    async fn send(&self, buf: &[u8]) {
        match self {
            Self::Udp { inner, peer } => {
                let socket = inner
                    .upgrade()
                    .and_then(|inner| lock(&inner.udp_socket).clone());
                if let Some(socket) = socket {
                    let _ = socket.send_to(buf, peer).await;
                }
            }
            Self::Tcp(connection) => {
                if connection.closed.load(Ordering::SeqCst) {
                    return;
                }
                let mut writer = connection.writer.lock().await;
                let _ = writer.write_all(buf).await;
                let _ = writer.flush().await;
            }
        }
    }
}

/// An answered inbound call (`ActiveInboundDialog`).
struct ActiveInboundDialog {
    call_id: String,
    from_header: String,
    to_header_with_tag: String,
    remote_contact_uri: String,
    via_transport: &'static str,
    local_ip: String,
    local_sip_port: u16,
    sender: PacketSender,
    rtp: RtpSession,
    /// Cancelled when the caller hangs up.
    hung_up: CancellationToken,
    /// Cancelled when the call is over: the caller hung up, or the gateway stops.
    abort: CancellationToken,
    /// Set once the caller was told that the call is over.
    told: OnceCell<()>,
    cseq: AtomicU64,
}

impl ActiveInboundDialog {
    fn has_ended(&self) -> bool {
        self.abort.is_cancelled()
    }
}

/// What the telephone system has yet to confirm or to answer: a request's Call-ID, its number and
/// its method.
type Unheard = (String, u64, &'static str);

struct InboundInner {
    config: SipInboundServerConfig,
    patience: Patience,
    allowed_ips: HashSet<String>,
    calls: CallsInProgress,
    /// The calls OneUptime did not hear of.
    reports: Arc<Reports>,
    reports_task: Mutex<Option<JoinHandle<()>>>,
    /// The language each called number was last answered in, as OneUptime said.
    languages: Mutex<HashMap<String, String>>,
    udp_socket: Mutex<Option<Arc<UdpSocket>>>,
    udp_task: Mutex<Option<JoinHandle<()>>>,
    tcp_task: Mutex<Option<JoinHandle<()>>>,
    tcp_connections: Mutex<HashMap<u64, Arc<TcpConnection>>>,
    next_connection: AtomicU64,
    udp_port: AtomicU16,
    tcp_port: AtomicU16,
    dialogs: Mutex<HashMap<String, Arc<ActiveInboundDialog>>>,
    in_progress_invites: Mutex<HashSet<String>>,
    /// What requests that come again are answered.
    given: AnswersGiven,
    /// What is sent until the telephone system has heard it. Cancelled then.
    unheard: Mutex<HashMap<Unheard, CancellationToken>>,
}

/// Releases an in-progress INVITE reservation automatically on any exit path.
struct InviteReservation<'a> {
    inner: &'a InboundInner,
    call_id: String,
}

impl Drop for InviteReservation<'_> {
    fn drop(&mut self) {
        lock(&self.inner.in_progress_invites).remove(&self.call_id);
    }
}

/// The inbound SIP server (`SipInboundServer`).
pub struct SipInboundServer {
    inner: Arc<InboundInner>,
}

impl std::fmt::Debug for SipInboundServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SipInboundServer")
            .field("udp_port", &self.udp_port())
            .field("tcp_port", &self.tcp_port())
            .finish()
    }
}

/// What OneUptime is told later about a call, because it did not answer then.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToldLater<'a, T: Serialize> {
    #[serde(flatten)]
    about: &'a T,
    /// When it did not say what to do with the call: nobody else was called.
    #[serde(skip_serializing_if = "Option::is_none")]
    missed_at: Option<String>,
    /// When the call ended, which needed nothing more of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    ended_at: Option<String>,
}

/// How long the telephone system is waited for.
fn timers_of(config: &SipInboundServerConfig) -> SipTimers {
    let sip = config.outbound_sip.as_ref();
    sip.map(|sip| sip.timers).unwrap_or_default()
}

fn time_now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// What the Incoming Call Policy webhook is told of a new call.
#[derive(Serialize)]
struct IncomingCallPayload<'a> {
    #[serde(rename = "callId")]
    call_id: &'a str,
    from: &'a str,
    to: &'a str,
}

/// What a dial step's status callback is told.
#[derive(Serialize)]
struct DialStatusPayload<'a> {
    #[serde(rename = "callId")]
    call_id: &'a str,
    status: BridgeStatus,
    duration: u64,
    #[serde(rename = "callerHungUp")]
    caller_hung_up: bool,
}

impl SipInboundServer {
    pub fn new(config: SipInboundServerConfig) -> Self {
        Self::with_patience(config, Patience::default())
    }

    /// One whose calls wait for OneUptime as `patience` says.
    pub fn with_patience(config: SipInboundServerConfig, patience: Patience) -> Self {
        let allowed_ips = config
            .allowed_ips
            .iter()
            .map(|ip| normalize_ip(ip))
            .filter(|ip| !ip.is_empty())
            .collect();
        Self {
            inner: Arc::new(InboundInner {
                given: AnswersGiven::new(&timers_of(&config)),
                unheard: Mutex::default(),
                config,
                patience,
                allowed_ips,
                calls: CallsInProgress::default(),
                reports: Arc::default(),
                reports_task: Mutex::new(None),
                languages: Mutex::new(HashMap::new()),
                udp_socket: Mutex::new(None),
                udp_task: Mutex::new(None),
                tcp_task: Mutex::new(None),
                tcp_connections: Mutex::new(HashMap::new()),
                next_connection: AtomicU64::new(0),
                udp_port: AtomicU16::new(0),
                tcp_port: AtomicU16::new(0),
                dialogs: Mutex::new(HashMap::new()),
                in_progress_invites: Mutex::new(HashSet::new()),
            }),
        }
    }

    pub fn udp_port(&self) -> u16 {
        self.inner.udp_port.load(Ordering::SeqCst)
    }

    pub fn tcp_port(&self) -> u16 {
        self.inner.tcp_port.load(Ordering::SeqCst)
    }

    /// Listens (`start`); the UDP and TCP ports bound, 0 for one not listened on.
    pub async fn start(&self) -> Result<(u16, u16), GatewayError> {
        let bind_host = self
            .inner
            .config
            .listen_host
            .clone()
            .filter(|host| !host.is_empty())
            .unwrap_or_else(|| "0.0.0.0".to_string());
        let mode = self.inner.config.transport;
        let port = self.inner.config.listen_port;

        if matches!(
            mode,
            SipInboundTransportMode::Udp | SipInboundTransportMode::Both
        ) {
            let socket = Arc::new(UdpSocket::bind((bind_host.as_str(), port)).await?);
            self.inner
                .udp_port
                .store(socket.local_addr()?.port(), Ordering::SeqCst);
            *lock(&self.inner.udp_socket) = Some(Arc::clone(&socket));
            let weak = Arc::downgrade(&self.inner);
            let task = tokio::spawn(async move {
                let mut buf = vec![0_u8; 65_536];
                loop {
                    let Ok((len, peer)) = socket.recv_from(&mut buf).await else {
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                        continue;
                    };
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    // Datagrams that are no SIP are ignored.
                    let Ok(message) = parse_sip_message(buf.get(..len).unwrap_or_default()) else {
                        continue;
                    };
                    let sender = PacketSender::Udp {
                        inner: Arc::downgrade(&inner),
                        peer,
                    };
                    let local_port = inner.udp_port.load(Ordering::SeqCst);
                    tokio::spawn(InboundInner::handle_sip_message(
                        inner,
                        message,
                        peer_ip_of(&peer),
                        "UDP",
                        local_port,
                        sender,
                    ));
                }
            });
            *lock(&self.inner.udp_task) = Some(task);
        }

        if matches!(
            mode,
            SipInboundTransportMode::Tcp | SipInboundTransportMode::Both
        ) {
            let mut listener = TcpListener::bind((bind_host.as_str(), port)).await?;
            self.inner
                .tcp_port
                .store(listener.local_addr()?.port(), Ordering::SeqCst);
            let weak = Arc::downgrade(&self.inner);
            let task = tokio::spawn(async move {
                loop {
                    // One that cannot be accepted is said in the log, and the next is tried a
                    // moment later.
                    let (stream, peer) = Listener::accept(&mut listener).await;
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    inner.accept_tcp(stream, peer);
                }
            });
            *lock(&self.inner.tcp_task) = Some(task);
        }

        let (reports, pause) = (
            Arc::clone(&self.inner.reports),
            self.inner.patience.reports_every,
        );
        let task = tokio::spawn(async move { reports.deliver(pause).await });
        *lock(&self.inner.reports_task) = Some(task);

        Ok((self.udp_port(), self.tcp_port()))
    }

    /// Takes no new call from now on, lets those in progress come to their end for up to
    /// `within`, and stops.
    pub async fn finish(&self, within: Duration) {
        let left = self.inner.calls.finish(within).await;
        if left > 0 {
            tracing::warn!(
                "The gateway stops with {left} inbound calls or reports of missed calls in progress"
            );
        }
        self.stop().await;
    }

    /// Ends every call and stops listening (`stop`).
    pub async fn stop(&self) {
        self.inner.calls.take_no_more();
        // A caller who is still there is told that the call is over.
        let mut leave = JoinSet::new();
        for (_, dialog) in lock(&self.inner.dialogs).drain() {
            dialog.abort.cancel();
            dialog.rtp.close();
            let inner = Arc::clone(&self.inner);
            leave.spawn(async move { inner.hang_up(&dialog).await });
        }
        let _ = timeout(TAKES_LEAVE_FOR, leave.join_all()).await;
        if let Some(task) = lock(&self.inner.reports_task).take() {
            task.abort();
        }
        for report in self.inner.reports.give_up() {
            tracing::error!(
                "Inbound call {}: OneUptime does not hear of this missed call, because the gateway stops",
                report.call_id
            );
        }
        let connections: Vec<Arc<TcpConnection>> = lock(&self.inner.tcp_connections)
            .drain()
            .map(|(_, connection)| connection)
            .collect();
        for connection in connections {
            connection.close().await;
        }
        if let Some(task) = lock(&self.inner.udp_task).take() {
            task.abort();
        }
        *lock(&self.inner.udp_socket) = None;
        if let Some(task) = lock(&self.inner.tcp_task).take() {
            task.abort();
        }
    }
}

impl Drop for SipInboundServer {
    fn drop(&mut self) {
        if let Some(task) = lock(&self.inner.udp_task).take() {
            task.abort();
        }
        if let Some(task) = lock(&self.inner.tcp_task).take() {
            task.abort();
        }
        if let Some(task) = lock(&self.inner.reports_task).take() {
            task.abort();
        }
    }
}

/// A SIP request, and where its answers go.
struct SipRequest {
    id: RequestId,
    via: String,
    from: String,
    to: String,
    call_id: String,
    cseq: String,
    sender: PacketSender,
}

impl SipRequest {
    fn of(msg: &SipMessage, method: &str, sender: PacketSender) -> Self {
        let header = |name: &str| msg.header(name).filter(|value| !value.is_empty());
        let text = |name: &str| header(name).unwrap_or_default().to_string();
        Self {
            id: RequestId::of(msg),
            via: text("via"),
            from: text("from"),
            to: text("to"),
            call_id: header("call-id").map_or_else(|| Uuid::new_v4().to_string(), str::to_string),
            cseq: header("cseq").map_or_else(|| format!("1 {method}"), str::to_string),
            sender,
        }
    }

    /// What the confirmation of its final answer names, when it is an INVITE.
    fn invite(&self) -> Unheard {
        let (number, _) = parse_cseq_header(Some(&self.cseq)).unwrap_or_default();
        (self.call_id.clone(), number, "INVITE")
    }

    /// Its To, with a tag of the gateway's.
    fn tagged_to(&self) -> String {
        format!("{};tag={}", self.to, random_tag())
    }

    /// Words an answer to it.
    fn answer(
        &self,
        (code, reason): (u16, &str),
        to: &str,
        extra: &[(&str, &str)],
        body: Option<&str>,
    ) -> Vec<u8> {
        let mut headers = vec![
            ("Via", self.via.as_str()),
            ("From", self.from.as_str()),
            ("To", to),
            ("Call-ID", self.call_id.as_str()),
            ("CSeq", self.cseq.as_str()),
        ];
        headers.extend_from_slice(extra);
        serialize_sip_response(code, reason, &headers, body)
    }
}

type Status = (u16, &'static str);
const OK: Status = (200, "OK");
const NOT_ACCEPTABLE_HERE: Status = (488, "Not Acceptable Here");
/// Without a Retry-After: the PBX would not ask again before that time, also once a new gateway
/// answers.
const SERVICE_UNAVAILABLE: Status = (503, "Service Unavailable");

impl InboundInner {
    fn accept_tcp(self: &Arc<Self>, stream: tokio::net::TcpStream, peer: SocketAddr) {
        let peer_ip = peer_ip_of(&peer);
        if !self.is_peer_allowed(&peer_ip) {
            tracing::warn!("Dropping inbound SIP TCP connection from disallowed peer {peer_ip}");
            return;
        }
        let (mut read_half, write_half) = stream.into_split();
        let connection = Arc::new(TcpConnection {
            writer: tokio::sync::Mutex::new(write_half),
            closed: AtomicBool::new(false),
            reader: Mutex::new(None),
        });
        let id = self.next_connection.fetch_add(1, Ordering::SeqCst);
        lock(&self.tcp_connections).insert(id, Arc::clone(&connection));

        let weak = Arc::downgrade(self);
        let reader_connection = Arc::clone(&connection);
        let reader = tokio::spawn(async move {
            let mut stream_buf: Vec<u8> = Vec::new();
            let mut chunk = vec![0_u8; 16 * 1024];
            loop {
                let len = match read_half.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(len) => len,
                };
                if stream_buf.len().saturating_add(len) > MAX_SIP_STREAM_BUFFER_BYTES {
                    tracing::warn!(
                        "Closing inbound SIP TCP connection from {peer_ip} after exceeding {MAX_SIP_STREAM_BUFFER_BYTES} byte buffer cap"
                    );
                    break;
                }
                stream_buf.extend_from_slice(chunk.get(..len).unwrap_or_default());
                let (messages, remainder) = extract_sip_stream_messages(&stream_buf);
                if remainder.len() > MAX_SIP_STREAM_BUFFER_BYTES {
                    break;
                }
                stream_buf = remainder;
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                let local_port = inner.tcp_port.load(Ordering::SeqCst);
                for message in messages {
                    tokio::spawn(Self::handle_sip_message(
                        Arc::clone(&inner),
                        message,
                        peer_ip.clone(),
                        "TCP",
                        local_port,
                        PacketSender::Tcp(Arc::clone(&reader_connection)),
                    ));
                }
            }
            reader_connection.closed.store(true, Ordering::SeqCst);
            if let Some(inner) = weak.upgrade() {
                lock(&inner.tcp_connections).remove(&id);
            }
        });
        *lock(&connection.reader) = Some(reader);
    }

    fn is_peer_allowed(&self, peer_ip: &str) -> bool {
        self.allowed_ips.is_empty() || self.allowed_ips.contains(&normalize_ip(peer_ip))
    }

    async fn handle_sip_message(
        self: Arc<Self>,
        msg: SipMessage,
        peer_ip: String,
        transport: &'static str,
        local_sip_port: u16,
        sender: PacketSender,
    ) {
        let is_allowed = self.is_peer_allowed(&peer_ip);
        if msg.is_response {
            if is_allowed && msg.code() >= 200 {
                self.is_heard(&msg, "BYE");
            }
            return;
        }
        let Some(method) = msg.method.clone() else {
            return;
        };
        let request = SipRequest::of(&msg, &method, sender);
        if !is_allowed {
            let forbidden = request.answer((403, "Forbidden"), &request.tagged_to(), &[], None);
            request.sender.send(&forbidden).await;
            return;
        }
        if method == "ACK" {
            self.is_heard(&msg, "INVITE");
            return;
        }
        if let Some(answer) = self.given.to(&request.id) {
            if !answer.is_empty() {
                request.sender.send(&answer).await;
            }
            return;
        }

        match method.as_str() {
            // A PBX that asks sends its calls elsewhere while the gateway stops.
            "OPTIONS" if self.calls.are_ending() => {
                let to = request.tagged_to();
                self.give(&request, SERVICE_UNAVAILABLE, &to, &[]).await;
            }
            "OPTIONS" => {
                let allow = [("Allow", "INVITE, ACK, BYE, CANCEL, OPTIONS")];
                self.give(&request, OK, &request.tagged_to(), &allow).await;
            }
            "BYE" | "CANCEL" => {
                let existing = lock(&self.dialogs).get(&request.call_id).cloned();
                if let Some(existing) = existing.as_ref() {
                    existing.hung_up.cancel();
                    existing.rtp.stop_playback();
                }
                let to = existing
                    .as_ref()
                    .map_or(request.to.as_str(), |dialog| &dialog.to_header_with_tag);
                self.give(&request, OK, to, &[]).await;
            }
            "INVITE" => {
                let Some(_reservation) = self.reserve(&request.call_id) else {
                    return;
                };
                let taken = self
                    .take_call(&msg, &request, &peer_ip, transport, local_sip_port)
                    .await;
                if let Err(status) = taken {
                    self.refuse_call(&request, status).await;
                }
            }
            _ => {
                let to = request.tagged_to();
                self.give(&request, (405, "Method Not Allowed"), &to, &[])
                    .await;
            }
        }
    }

    /// Gives `request` its answer, and the same one each time it comes again.
    async fn give(
        &self,
        request: &SipRequest,
        status: (u16, &str),
        to: &str,
        extra: &[(&str, &str)],
    ) {
        let answer = request.answer(status, to, extra, None);
        self.given.keep(&request.id, &answer);
        request.sender.send(&answer).await;
    }

    /// Refuses a call, until the telephone system confirms that it has heard it (RFC 3261,
    /// 17.2.1).
    async fn refuse_call(&self, request: &SipRequest, status: Status) {
        let refusal = request.answer(status, &request.tagged_to(), &[], None);
        self.given.keep(&request.id, &refusal);
        self.send_until_heard(&request.sender, &refusal, request.invite(), pending())
            .await;
    }

    /// The telephone system has confirmed or answered the request of `message`'s number.
    fn is_heard(&self, message: &SipMessage, method: &'static str) {
        let call_id = message.header("call-id").unwrap_or_default().to_string();
        let (number, of) = parse_cseq_header(message.header("cseq")).unwrap_or_default();
        if message.is_response && of != method {
            return;
        }
        if let Some(heard) = lock(&self.unheard).get(&(call_id, number, method)) {
            heard.cancel();
        }
    }

    /// Sends `message`, over UDP again and again, until the telephone system has heard it or `or`
    /// is done: whether that was in time.
    async fn send_until_heard(
        &self,
        sender: &PacketSender,
        message: &[u8],
        request: Unheard,
        or: impl Future<Output = ()>,
    ) -> bool {
        let is_heard = CancellationToken::new();
        lock(&self.unheard).insert(request.clone(), is_heard.clone());
        sender.send(message).await;
        let timers = timers_of(&self.config);
        let mut repeats = Repeats::of_message(&timers, sender.is_udp());
        let (mut or, mut gives_up) = (pin!(or), pin!(sleep(timers.waits_for)));
        let is_in_time = loop {
            tokio::select! {
                () = is_heard.cancelled() => break true,
                () = &mut or => break true,
                () = &mut gives_up => break false,
                () = repeats.due() => sender.send(message).await,
            }
        };
        lock(&self.unheard).remove(&request);
        is_in_time
    }

    /// Reserves `call_id`, before anything is waited for, so that an INVITE that comes twice at
    /// once does not become two calls. `None` when there is such a call.
    fn reserve(&self, call_id: &str) -> Option<InviteReservation<'_>> {
        let dialogs = lock(&self.dialogs);
        if dialogs.contains_key(call_id) {
            return None;
        }
        lock(&self.in_progress_invites)
            .insert(call_id.to_string())
            .then(|| InviteReservation {
                inner: self,
                call_id: call_id.to_string(),
            })
    }

    /// Answers an INVITE, and runs the called number's policy on the call.
    /// When it is not taken, it is the status that says why.
    async fn take_call(
        self: &Arc<Self>,
        msg: &SipMessage,
        request: &SipRequest,
        peer_ip: &str,
        transport: &'static str,
        local_sip_port: u16,
    ) -> Result<(), Status> {
        let (from, to, call_id) = (&request.from, &request.to, &request.call_id);
        let call = self.calls.begin().ok_or(SERVICE_UNAVAILABLE)?;

        // 1. 100 Trying.
        let trying = request.answer((100, "Trying"), to, &[], None);
        request.sender.send(&trying).await;

        let sdp_offer = parse_sdp_answer(&msg.body).map_err(|_| NOT_ACCEPTABLE_HERE)?;

        // SDES-SRTP for the caller's leg, as SIP_SRTP_MODE says.
        let srtp_mode = self
            .config
            .srtp_mode
            .or(self
                .config
                .outbound_sip
                .as_ref()
                .and_then(|sip| sip.srtp_mode))
            .unwrap_or_default();
        let remote_crypto = sdp_offer.crypto_attributes.first();
        let offer_requires_srtp =
            sdp_offer.media_protocol == "RTP/SAVP" || sdp_offer.media_protocol == "RTP/SAVPF";

        let mut local_answer_crypto: Option<SdpCryptoAttribute> = None;
        let mut inbound_srtp: Option<(SrtpContext, SrtpContext)> = None;
        let not_acceptable = match (srtp_mode, remote_crypto) {
            (SipSrtpMode::Off, _) => offer_requires_srtp,
            (_, Some(remote)) => {
                let local = generate_sdp_crypto_attribute(remote.tag, remote.suite);
                match (
                    SrtpContext::new(local.suite, &local.master_key, &local.master_salt, None),
                    SrtpContext::new(remote.suite, &remote.master_key, &remote.master_salt, None),
                ) {
                    (Ok(send), Ok(receive)) => {
                        inbound_srtp = Some((send, receive));
                        local_answer_crypto = Some(local);
                        false
                    }
                    _ => true,
                }
            }
            (mode, None) => mode == SipSrtpMode::Required || offer_requires_srtp,
        };
        if not_acceptable {
            return Err(NOT_ACCEPTABLE_HERE);
        }

        let local_ip = match self.config.local_ip.as_deref().filter(|ip| !ip.is_empty()) {
            Some(ip) => ip.to_string(),
            None => detect_local_ip(peer_ip).await,
        };
        let to_with_tag = if to.contains(";tag=") {
            to.clone()
        } else {
            format!("{to};tag={}", random_tag())
        };

        let rtp = RtpSession::new();
        let bind_ip = if peer_ip == "127.0.0.1" {
            "127.0.0.1"
        } else {
            "0.0.0.0"
        };
        let local_rtp_port = rtp
            .open(bind_ip, self.config.rtp_port_min, self.config.rtp_port_max)
            .await
            .map_err(|error| {
                tracing::warn!("Inbound call {call_id}: no RTP port could be opened: {error}");
                SERVICE_UNAVAILABLE
            })?;
        if let Some((send, receive)) = inbound_srtp {
            rtp.configure_srtp(send, receive);
        }
        rtp.configure_remote(
            &sdp_offer.remote_ip,
            sdp_offer.remote_rtp_port,
            sdp_offer.codec,
            sdp_offer.codec_payload_type,
            sdp_offer.telephone_event_payload_type,
        )
        .await;

        let caller_user = Some(extract_sip_user(from))
            .filter(|user| !user.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        let called_user = [msg.request_uri.as_deref().unwrap_or_default(), to.as_str()]
            .into_iter()
            .map(extract_sip_user)
            .find(|user| !user.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        let remote_contact_uri = [msg.header("contact").unwrap_or_default(), from.as_str()]
            .into_iter()
            .map(extract_sip_contact_uri)
            .find(|uri| !uri.is_empty())
            .unwrap_or_else(|| format!("sip:{caller_user}@{peer_ip}"));

        let hung_up = CancellationToken::new();
        let dialog = Arc::new(ActiveInboundDialog {
            call_id: call_id.clone(),
            from_header: from.clone(),
            to_header_with_tag: to_with_tag.clone(),
            remote_contact_uri,
            via_transport: transport,
            local_ip: local_ip.clone(),
            local_sip_port,
            sender: request.sender.clone(),
            rtp,
            abort: hung_up.child_token(),
            hung_up,
            told: OnceCell::new(),
            cseq: AtomicU64::new(1),
        });
        lock(&self.dialogs).insert(call_id.clone(), Arc::clone(&dialog));

        // 2. 180 Ringing, then 200 OK with the SDP answer.
        let ringing = request.answer((180, "Ringing"), &to_with_tag, &[], None);
        request.sender.send(&ringing).await;
        let sdp_answer = build_negotiated_sdp_answer(
            &local_ip,
            local_rtp_port,
            &sdp_offer,
            local_answer_crypto.as_ref(),
        );
        let contact = format!("<sip:{called_user}@{local_ip}:{local_sip_port}>");
        let ok_headers = [
            ("Contact", contact.as_str()),
            ("Content-Type", "application/sdp"),
        ];
        let answer = request.answer(OK, &to_with_tag, &ok_headers, Some(&sdp_answer));
        // An INVITE that comes again needs nothing: the 200 OK is sent until it is confirmed.
        self.given.keep(&request.id, &[]);

        // 3. The Incoming Call Policy, and what it says to do.
        let (inner, invite) = (Arc::clone(self), request.invite());
        tokio::spawn(async move {
            let _call = call;
            if inner.is_confirmed(&dialog, &answer, invite).await {
                inner
                    .run_inbound_call_policy(&dialog, &caller_user, &called_user)
                    .await;
            }
            dialog.rtp.close();
            if !dialog.has_ended() {
                inner.hang_up(&dialog).await;
            }
            lock(&inner.dialogs).remove(&dialog.call_id);
        });
        Ok(())
    }

    /// Sends the 200 OK that takes the call until the telephone system confirms it (RFC 3261,
    /// 13.3.1.4): whether there is a call. A caller who is heard, or who hangs up, has it too.
    async fn is_confirmed(
        &self,
        dialog: &ActiveInboundDialog,
        answer: &[u8],
        invite: Unheard,
    ) -> bool {
        let has_it = async {
            tokio::select! {
                () = dialog.rtp.heard() => {}
                () = dialog.abort.cancelled() => {}
            }
        };
        let is_confirmed = self
            .send_until_heard(&dialog.sender, answer, invite, has_it)
            .await;
        if !is_confirmed {
            tracing::error!(
                "Inbound call {} is ended: its telephone system did not confirm for {} seconds that it was answered. It has to reach the gateway at {}:{}",
                dialog.call_id,
                timers_of(&self.config).waits_for.as_secs(),
                dialog.local_ip,
                dialog.local_sip_port
            );
        }
        is_confirmed
    }

    fn question(&self, url: &str, about: &impl Serialize) -> Option<Question> {
        Some(Question {
            url: url.to_string(),
            raw_body: serde_json::to_string(about).ok()?,
            secret: self.config.gateway_secret.clone(),
        })
    }

    /// Says `text` to the caller, who may hang up meanwhile.
    async fn say(&self, dialog: &ActiveInboundDialog, text: &str, language: Option<&str>) {
        let pcm = self
            .config
            .tts
            .synthesize_to_pcm16_mono8k(text, language)
            .await;
        if !dialog.has_ended() {
            let _ = dialog
                .rtp
                .stream_pcm16_audio(&pcm, self.config.frame_interval_ms)
                .await;
        }
    }

    /// The language a call to this number is spoken in before OneUptime has named one: the last
    /// one it named, else that of the voice there is.
    fn language_of(&self, called_number: &str) -> String {
        let named = lock(&self.languages).get(called_number).cloned();
        named
            .or_else(|| self.config.tts.voice_language())
            .unwrap_or_else(|| "en".to_string())
    }

    /// Asks the caller to hold the line while OneUptime does not answer `asking`. `None` when they
    /// hung up.
    async fn hold_the_line<T>(
        &self,
        dialog: &ActiveInboundDialog,
        language: &str,
        unanswered: &Notify,
        asking: impl Future<Output = T>,
    ) -> Option<T> {
        let mut asking = pin!(asking);
        tokio::select! {
            answer = &mut asking => return Some(answer),
            () = unanswered.notified() => {}
            () = sleep(self.patience.quiet_for) => {}
        }
        let words = ServerTranslator::plain(Some(language)).translate_text(HOLD_THE_LINE);
        loop {
            // A sentence that has begun is said to its end.
            let mut said = pin!(self.say(dialog, &words, Some(language)));
            let mut answer = None;
            loop {
                tokio::select! {
                    () = dialog.abort.cancelled() => return answer,
                    () = &mut said => break,
                    given = &mut asking, if answer.is_none() => answer = Some(given),
                }
            }
            if answer.is_some() {
                return answer;
            }
            tokio::select! {
                () = dialog.abort.cancelled() => return None,
                answer = &mut asking => return Some(answer),
                () = sleep(self.patience.says_again_after) => {}
            }
        }
    }

    /// Asks OneUptime what to do with the call, for as long as the gateway's patience lasts. When
    /// it does not say, the caller hears that the call cannot be put through now, and OneUptime
    /// hears of the missed call once it answers again.
    async fn ask_for_steps(
        &self,
        dialog: &ActiveInboundDialog,
        url: &str,
        about: &impl Serialize,
        language: &str,
    ) -> Vec<InboundCallAction> {
        let hang_up = vec![InboundCallAction::Hangup];
        let asked_at = time_now();
        let Some(question) = self.question(url, about) else {
            return hang_up;
        };
        let unanswered = Notify::new();
        let asking = question.ask(&self.patience, &unanswered);
        let answer = self
            .hold_the_line(dialog, language, &unanswered, asking)
            .await;

        let call_id = &dialog.call_id;
        let is_missed = match &answer {
            Some(Ok(steps)) => return steps.clone(),
            Some(Err(refused)) if refused.is_refusal => {
                tracing::error!(
                    "Inbound call {call_id} could not be put through: OneUptime refused to say what to do with it: {}",
                    refused.why
                );
                false
            }
            Some(Err(no_answer)) => {
                tracing::error!(
                    "Inbound call {call_id} could not be put through: OneUptime did not say for {} seconds what to do with it: {}. OneUptime hears of the missed call once it answers",
                    self.patience.asks_for.as_secs(),
                    no_answer.why
                );
                true
            }
            None => {
                tracing::error!(
                    "Inbound call {call_id} was not put through: the caller hung up while OneUptime did not say what to do with it. OneUptime hears of the missed call once it answers"
                );
                true
            }
        };
        if is_missed {
            let missed = ToldLater {
                about,
                missed_at: Some(asked_at),
                ended_at: None,
            };
            self.report(dialog, self.question(url, &missed));
        }
        if answer.is_some() {
            let words =
                ServerTranslator::plain(Some(language)).translate_text(CANNOT_BE_PUT_THROUGH);
            self.say(dialog, &words, Some(language)).await;
        }
        hang_up
    }

    /// Tells OneUptime how a call ended that needs nothing more of it: now, or once it answers.
    async fn tell_of_the_end(
        &self,
        dialog: &ActiveInboundDialog,
        url: &str,
        ended: &DialStatusPayload<'_>,
    ) -> Vec<InboundCallAction> {
        let later = ToldLater {
            about: ended,
            missed_at: None,
            ended_at: Some(time_now()),
        };
        let Some(question) = self.question(url, ended) else {
            return vec![InboundCallAction::Hangup];
        };
        match timeout(self.patience.quiet_for, question.ask_once()).await {
            Ok(Ok(steps)) => return steps,
            Ok(Err(NoAnswer {
                why,
                is_refusal: true,
            })) => tracing::error!(
                "Inbound call {}: OneUptime refused to hear how it ended: {why}",
                dialog.call_id
            ),
            _ => self.report(dialog, self.question(url, &later)),
        }
        vec![InboundCallAction::Hangup]
    }

    /// Has OneUptime told of the call once it answers again.
    fn report(&self, dialog: &ActiveInboundDialog, question: Option<Question>) {
        if let Some(question) = question {
            self.reports.add(Report {
                call_id: dialog.call_id.clone(),
                question,
                since: Instant::now(),
                _call: self.calls.go_on(),
            });
        }
    }

    async fn run_inbound_call_policy(
        &self,
        dialog: &ActiveInboundDialog,
        caller_number: &str,
        called_number: &str,
    ) {
        let mut language = self.language_of(called_number);
        let came_in = IncomingCallPayload {
            call_id: &dialog.call_id,
            from: caller_number,
            to: called_number,
        };
        let policy_url = &self.config.incoming_call_webhook_url;
        let mut actions = self
            .ask_for_steps(dialog, policy_url, &came_in, &language)
            .await;

        let mut round = 0;
        while !actions.is_empty() && round < MAX_ACTION_ROUNDS {
            round += 1;
            let mut next_round_actions = Vec::new();
            let mut should_hangup = false;

            for step in &actions {
                if dialog.has_ended() {
                    should_hangup = true;
                    break;
                }
                match step {
                    InboundCallAction::Say {
                        text,
                        language: named,
                    } => {
                        if let Some(named) = named {
                            language.clone_from(named);
                            lock(&self.languages).insert(called_number.to_string(), named.clone());
                        }
                        self.say(dialog, text, named.as_deref()).await;
                    }
                    InboundCallAction::Dial {
                        to,
                        from,
                        timeout_seconds,
                        status_callback_url,
                    } => {
                        let result = self
                            .execute_dial_action(dialog, to, from.as_deref(), *timeout_seconds)
                            .await;
                        let ended = DialStatusPayload {
                            call_id: &dialog.call_id,
                            status: result.status,
                            duration: result.duration_seconds,
                            caller_hung_up: result.caller_hung_up || dialog.has_ended(),
                        };
                        let is_over =
                            ended.caller_hung_up || result.status == BridgeStatus::Completed;
                        match status_callback_url {
                            Some(url) if is_over => {
                                next_round_actions =
                                    self.tell_of_the_end(dialog, url, &ended).await;
                            }
                            Some(url) => {
                                next_round_actions =
                                    self.ask_for_steps(dialog, url, &ended, &language).await;
                            }
                            None => should_hangup = true,
                        }
                        break;
                    }
                    InboundCallAction::Hangup => {
                        should_hangup = true;
                        break;
                    }
                }
            }

            if should_hangup || dialog.has_ended() {
                break;
            }
            actions = next_round_actions;
        }
    }

    async fn execute_dial_action(
        &self,
        dialog: &ActiveInboundDialog,
        to: &str,
        from: Option<&str>,
        timeout_seconds: Option<f64>,
    ) -> SipBridgeLegResult {
        let Some(outbound) = self.config.outbound_sip.clone() else {
            return SipBridgeLegResult {
                status: BridgeStatus::Failed,
                sip_status_code: 503,
                duration_seconds: 0,
                caller_hung_up: dialog.hung_up.is_cancelled(),
            };
        };
        let client = SipClient::new(outbound, Arc::clone(&self.config.tts)).among(&self.calls);
        client
            .dial_bridge_leg(SipBridgeLegInput {
                to: to.to_string(),
                from: from.map(str::to_string),
                timeout_seconds: timeout_seconds.unwrap_or(30.0),
                caller_rtp: &dialog.rtp,
                abort: Some(dialog.abort.clone()),
            })
            .await
    }

    /// Tells the caller's telephone system that the call is over, until it has heard it, unless
    /// the caller hangs up.
    async fn hang_up(&self, dialog: &ActiveInboundDialog) {
        if !dialog.hung_up.is_cancelled() {
            dialog.told.get_or_init(|| self.send_bye(dialog)).await;
        }
    }

    async fn send_bye(&self, dialog: &ActiveInboundDialog) {
        let number = dialog.cseq.fetch_add(1, Ordering::SeqCst);
        let via = format!(
            "SIP/2.0/{} {}:{};branch={};rport",
            dialog.via_transport,
            dialog.local_ip,
            dialog.local_sip_port,
            random_branch()
        );
        let cseq = format!("{number} BYE");
        let bye = serialize_sip_request(
            "BYE",
            &dialog.remote_contact_uri,
            &[
                ("Via", &via),
                ("Max-Forwards", "70"),
                ("From", &dialog.to_header_with_tag),
                ("To", &dialog.from_header),
                ("Call-ID", &dialog.call_id),
                ("CSeq", &cseq),
            ],
            None,
        );
        let request = (dialog.call_id.clone(), number, "BYE");
        self.send_until_heard(&dialog.sender, &bye, request, dialog.hung_up.cancelled())
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_and_contacts() {
        assert_eq!(
            extract_sip_user("\"Alice\" <sip:+14155550100@wazo.corp.local>;tag=123"),
            "+14155550100"
        );
        assert_eq!(extract_sip_user("sips:1001@pbx.internal:5061"), "1001");
        assert_eq!(extract_sip_user("SIP:Bob@x"), "Bob");
        assert_eq!(extract_sip_user("sip:alice;x@host"), "");
        assert_eq!(extract_sip_user("invalid"), "");
        assert_eq!(
            extract_sip_contact_uri("\"A\" <sip:a@10.0.0.1:5060;transport=tcp>;expires=60"),
            "sip:a@10.0.0.1:5060;transport=tcp"
        );
        assert_eq!(
            extract_sip_contact_uri("sip:a@10.0.0.1;tag=x"),
            "sip:a@10.0.0.1"
        );
        assert_eq!(extract_sip_contact_uri("<mailto:a@b> sips:z@q"), "sips:z@q");
        assert_eq!(extract_sip_contact_uri("nothing"), "");
        assert_eq!(normalize_ip("::ffff:10.0.0.1"), "10.0.0.1");
        assert_eq!(
            SipInboundTransportMode::parse_lenient("udp"),
            SipInboundTransportMode::Udp
        );
        assert_eq!(
            SipInboundTransportMode::parse_lenient("tcp"),
            SipInboundTransportMode::Tcp
        );
        assert_eq!(
            SipInboundTransportMode::parse_lenient("both"),
            SipInboundTransportMode::Both
        );
    }

    #[test]
    fn action_arrays() {
        assert_eq!(
            parse_action_array(
                r#"[{"action":"SAY","text":"hi","language":"en"},{"action":"dial","to":"+1","timeoutSeconds":5},{"action":"hangup"},{"action":"say"},[1],"x",{"action":["dial"],"to":"2"}]"#
            ),
            Some(vec![
                InboundCallAction::Say {
                    text: "hi".to_string(),
                    language: Some("en".to_string())
                },
                InboundCallAction::Dial {
                    to: "+1".to_string(),
                    from: None,
                    timeout_seconds: Some(5.0),
                    status_callback_url: None
                },
                InboundCallAction::Hangup,
                InboundCallAction::Dial {
                    to: "2".to_string(),
                    from: None,
                    timeout_seconds: None,
                    status_callback_url: None
                },
            ])
        );
        assert_eq!(parse_action_array("[]"), Some(Vec::new()));
        for no_steps in ["<Response/>", "{}", "  ", "", r#"[{"action":"say""#] {
            assert_eq!(parse_action_array(no_steps), None, "{no_steps}");
        }
    }
}
