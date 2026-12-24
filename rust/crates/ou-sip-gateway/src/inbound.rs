//! The inbound SIP server and B2BUA (`SipInboundServer.ts`), over UDP and TCP.
//!
//! It answers calls a PBX (Wazo Platform, Asterisk, FreePBX, Cisco CUCM,
//! Avaya Aura, 3CX, FreeSWITCH, Kamailio) sends it, asks OneUptime's
//! Incoming Call Policy webhook (`/notification/incoming-call/voice`) what to
//! do with a signed request, and does it: speaks a greeting, dials the
//! on-call responder and bridges the audio (with a ring timeout and the next
//! responder when one does not answer), and hangs up with BYE or CANCEL.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::serve::Listener;
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::{TcpListener, UdpSocket};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use ou_config::js::is_whitespace;

use crate::callbacks::{post_signed, read_bounded_response_text, MAX_WEBHOOK_RESPONSE_BYTES};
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
    extract_sip_stream_messages, parse_sip_message, serialize_sip_request, serialize_sip_response,
    SipMessage, MAX_SIP_STREAM_BUFFER_BYTES,
};
use crate::srtp::{SipSrtpMode, SrtpContext};
use crate::transport::{detect_local_ip, SipEndpointConfig};
use crate::tts::TtsEngine;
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
/// `say`, `dial` and `hangup` objects; anything else is no steps.
pub fn parse_action_array(raw_text: &str) -> Vec<InboundCallAction> {
    if ou_config::js::trim(raw_text).is_empty() {
        return Vec::new();
    }
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw_text) else {
        return Vec::new();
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
    actions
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
    abort: CancellationToken,
    remote_ended: AtomicBool,
    cseq: AtomicU64,
}

struct InboundInner {
    config: SipInboundServerConfig,
    allowed_ips: HashSet<String>,
    udp_socket: Mutex<Option<Arc<UdpSocket>>>,
    udp_task: Mutex<Option<JoinHandle<()>>>,
    tcp_task: Mutex<Option<JoinHandle<()>>>,
    tcp_connections: Mutex<HashMap<u64, Arc<TcpConnection>>>,
    next_connection: AtomicU64,
    udp_port: AtomicU16,
    tcp_port: AtomicU16,
    dialogs: Mutex<HashMap<String, Arc<ActiveInboundDialog>>>,
    in_progress_invites: Mutex<HashSet<String>>,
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
        let allowed_ips = config
            .allowed_ips
            .iter()
            .map(|ip| normalize_ip(ip))
            .filter(|ip| !ip.is_empty())
            .collect();
        Self {
            inner: Arc::new(InboundInner {
                config,
                allowed_ips,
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

        Ok((self.udp_port(), self.tcp_port()))
    }

    /// Ends every call and stops listening (`stop`).
    pub async fn stop(&self) {
        let dialogs: Vec<Arc<ActiveInboundDialog>> = lock(&self.inner.dialogs)
            .drain()
            .map(|(_, dialog)| dialog)
            .collect();
        for dialog in dialogs {
            dialog.remote_ended.store(true, Ordering::SeqCst);
            dialog.abort.cancel();
            dialog.rtp.close();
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
    }
}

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
        if msg.is_response {
            return;
        }
        let Some(method) = msg.method.clone() else {
            return;
        };
        let via = msg.header("via").unwrap_or_default().to_string();
        let from = msg.header("from").unwrap_or_default().to_string();
        let to = msg.header("to").unwrap_or_default().to_string();
        let call_id = msg
            .header("call-id")
            .filter(|id| !id.is_empty())
            .map_or_else(|| Uuid::new_v4().to_string(), str::to_string);
        let cseq = msg
            .header("cseq")
            .filter(|cseq| !cseq.is_empty())
            .map_or_else(|| format!("1 {method}"), str::to_string);
        let tagged_to = || format!("{to};tag={}", random_tag());

        let respond = |code: u16,
                       reason: &'static str,
                       to_value: String,
                       extra: Vec<(&'static str, String)>,
                       body: Option<String>| {
            let mut headers: Vec<(&str, String)> = vec![
                ("Via", via.clone()),
                ("From", from.clone()),
                ("To", to_value),
                ("Call-ID", call_id.clone()),
                ("CSeq", cseq.clone()),
            ];
            headers.extend(extra);
            let borrowed: Vec<(&str, &str)> = headers
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            serialize_sip_response(code, reason, &borrowed, body.as_deref())
        };

        if !self.is_peer_allowed(&peer_ip) {
            sender
                .send(&respond(403, "Forbidden", tagged_to(), Vec::new(), None))
                .await;
            return;
        }

        match method.as_str() {
            "OPTIONS" => {
                let allow = vec![("Allow", "INVITE, ACK, BYE, CANCEL, OPTIONS".to_string())];
                sender
                    .send(&respond(200, "OK", tagged_to(), allow, None))
                    .await;
                return;
            }
            "ACK" => return,
            "BYE" | "CANCEL" => {
                let existing = lock(&self.dialogs).get(&call_id).cloned();
                if let Some(existing) = existing.as_ref() {
                    existing.remote_ended.store(true, Ordering::SeqCst);
                    existing.rtp.stop_playback();
                    existing.abort.cancel();
                }
                let to_value = existing
                    .as_ref()
                    .map_or_else(|| to.clone(), |dialog| dialog.to_header_with_tag.clone());
                sender
                    .send(&respond(200, "OK", to_value, Vec::new(), None))
                    .await;
                return;
            }
            "INVITE" => {}
            _ => {
                sender
                    .send(&respond(
                        405,
                        "Method Not Allowed",
                        tagged_to(),
                        Vec::new(),
                        None,
                    ))
                    .await;
                return;
            }
        }

        // Atomically reserve `call_id` before any `await` so a concurrent UDP INVITE
        // retransmit cannot spawn a duplicate RTP session or webhook.
        let _invite_reservation = {
            let dialogs = lock(&self.dialogs);
            if dialogs.contains_key(&call_id) {
                return;
            }
            let mut in_progress = lock(&self.in_progress_invites);
            if !in_progress.insert(call_id.clone()) {
                return;
            }
            InviteReservation {
                inner: self.as_ref(),
                call_id: call_id.clone(),
            }
        };

        // 1. 100 Trying.
        sender
            .send(&respond(100, "Trying", to.clone(), Vec::new(), None))
            .await;

        let Ok(sdp_offer) = parse_sdp_answer(&msg.body) else {
            sender
                .send(&respond(
                    488,
                    "Not Acceptable Here",
                    tagged_to(),
                    Vec::new(),
                    None,
                ))
                .await;
            return;
        };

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
            sender
                .send(&respond(
                    488,
                    "Not Acceptable Here",
                    tagged_to(),
                    Vec::new(),
                    None,
                ))
                .await;
            return;
        }

        let local_ip = match self.config.local_ip.as_deref().filter(|ip| !ip.is_empty()) {
            Some(ip) => ip.to_string(),
            None => detect_local_ip(&peer_ip).await,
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
        let local_rtp_port = match rtp
            .open(bind_ip, self.config.rtp_port_min, self.config.rtp_port_max)
            .await
        {
            Ok(port) => port,
            Err(error) => {
                tracing::warn!("Inbound call {call_id}: no RTP port could be opened: {error}");
                sender
                    .send(&respond(
                        503,
                        "Service Unavailable",
                        tagged_to(),
                        Vec::new(),
                        None,
                    ))
                    .await;
                return;
            }
        };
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

        let caller_user = Some(extract_sip_user(&from))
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

        let dialog = Arc::new(ActiveInboundDialog {
            call_id: call_id.clone(),
            from_header: from.clone(),
            to_header_with_tag: to_with_tag.clone(),
            remote_contact_uri,
            via_transport: transport,
            local_ip: local_ip.clone(),
            local_sip_port,
            sender: sender.clone(),
            rtp,
            abort: CancellationToken::new(),
            remote_ended: AtomicBool::new(false),
            cseq: AtomicU64::new(1),
        });
        lock(&self.dialogs).insert(call_id.clone(), Arc::clone(&dialog));

        // 2. 180 Ringing, then 200 OK with the SDP answer.
        sender
            .send(&respond(
                180,
                "Ringing",
                to_with_tag.clone(),
                Vec::new(),
                None,
            ))
            .await;
        let sdp_answer = build_negotiated_sdp_answer(
            &local_ip,
            local_rtp_port,
            &sdp_offer,
            local_answer_crypto.as_ref(),
        );
        let ok_headers = vec![
            (
                "Contact",
                format!("<sip:{called_user}@{local_ip}:{local_sip_port}>"),
            ),
            ("Content-Type", "application/sdp".to_string()),
        ];
        sender
            .send(&respond(
                200,
                "OK",
                to_with_tag,
                ok_headers,
                Some(sdp_answer),
            ))
            .await;

        // 3. The Incoming Call Policy, and what it says to do.
        tokio::spawn(Self::run_inbound_call_policy(
            Arc::clone(&self),
            dialog,
            caller_user,
            called_user,
        ));
    }

    async fn post_signed_webhook(
        &self,
        url: &str,
        payload: &impl Serialize,
    ) -> Vec<InboundCallAction> {
        let Ok(raw_body) = serde_json::to_string(payload) else {
            return vec![InboundCallAction::Hangup];
        };
        let Some(response) =
            post_signed(url, raw_body, self.config.gateway_secret.as_deref()).await
        else {
            return vec![InboundCallAction::Hangup];
        };
        if !response.status().is_success() {
            return vec![InboundCallAction::Hangup];
        }
        match read_bounded_response_text(response, MAX_WEBHOOK_RESPONSE_BYTES).await {
            Some(text) => parse_action_array(&text),
            None => vec![InboundCallAction::Hangup],
        }
    }

    async fn run_inbound_call_policy(
        self: Arc<Self>,
        dialog: Arc<ActiveInboundDialog>,
        caller_number: String,
        called_number: String,
    ) {
        let mut actions = self
            .post_signed_webhook(
                &self.config.incoming_call_webhook_url,
                &IncomingCallPayload {
                    call_id: &dialog.call_id,
                    from: &caller_number,
                    to: &called_number,
                },
            )
            .await;

        let ended = |dialog: &ActiveInboundDialog| dialog.remote_ended.load(Ordering::SeqCst);
        let mut round = 0;
        while !actions.is_empty() && round < MAX_ACTION_ROUNDS {
            round += 1;
            let mut next_round_actions = Vec::new();
            let mut should_hangup = false;

            for step in &actions {
                if ended(&dialog) || dialog.abort.is_cancelled() {
                    should_hangup = true;
                    break;
                }
                match step {
                    InboundCallAction::Say { text, language } => {
                        let pcm = self
                            .config
                            .tts
                            .synthesize_to_pcm16_mono8k(text, language.as_deref())
                            .await;
                        if !ended(&dialog) {
                            let _ = dialog
                                .rtp
                                .stream_pcm16_audio(&pcm, self.config.frame_interval_ms)
                                .await;
                        }
                    }
                    InboundCallAction::Dial {
                        to,
                        from,
                        timeout_seconds,
                        status_callback_url,
                    } => {
                        let result = self
                            .execute_dial_action(&dialog, to, from.as_deref(), *timeout_seconds)
                            .await;
                        match status_callback_url {
                            Some(url) => {
                                next_round_actions = self
                                    .post_signed_webhook(
                                        url,
                                        &DialStatusPayload {
                                            call_id: &dialog.call_id,
                                            status: result.status,
                                            duration: result.duration_seconds,
                                            caller_hung_up: result.caller_hung_up || ended(&dialog),
                                        },
                                    )
                                    .await;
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

            if should_hangup || ended(&dialog) {
                break;
            }
            actions = next_round_actions;
        }

        if !ended(&dialog) {
            self.send_caller_bye(&dialog).await;
        }
        lock(&self.dialogs).remove(&dialog.call_id);
        dialog.rtp.close();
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
                caller_hung_up: dialog.remote_ended.load(Ordering::SeqCst),
            };
        };
        let client = SipClient::new(outbound, Arc::clone(&self.config.tts));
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

    async fn send_caller_bye(&self, dialog: &ActiveInboundDialog) {
        let cseq = dialog.cseq.fetch_add(1, Ordering::SeqCst);
        let via = format!(
            "SIP/2.0/{} {}:{};branch={};rport",
            dialog.via_transport,
            dialog.local_ip,
            dialog.local_sip_port,
            random_branch()
        );
        let cseq = format!("{cseq} BYE");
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
        dialog.sender.send(&bye).await;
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
            vec![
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
            ]
        );
        assert!(parse_action_array("<Response/>").is_empty());
        assert!(parse_action_array("{}").is_empty());
        assert!(parse_action_array("  ").is_empty());
    }
}
