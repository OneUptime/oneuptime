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
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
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
use tokio::sync::{Notify, OnceCell, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{sleep, timeout, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use ou_config::js::is_whitespace;

use crate::calls::CallsInProgress;
use crate::client::{
    random_branch, random_tag, BridgeStatus, SipBridgeLegInput, SipBridgeLegResult, SipClient,
};
use crate::in_call::{InCall, Reply, ALLOW};
use crate::js;
use crate::rtp::RtpSession;
use crate::sip_message::{
    extract_sip_stream_messages, extract_tag_from_header, parse_cseq_header, parse_sip_message,
    serialize_sip_request, serialize_sip_response, SipMessage, MAX_SIP_STREAM_BUFFER_BYTES,
};
use crate::sound::Sound;
use crate::srtp::SipSrtpMode;
use crate::transaction::{AnswersGiven, Repeats, RequestId, SipTimers};
use crate::transport::{detect_local_ip, SipEndpointConfig};
use crate::tts::{Speech, TtsEngine};
use crate::way::{own_contact, Way};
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
    let mut read_to = 0;
    for start in sip_scheme_starts(raw) {
        // What ended the user of the one before ends the user of this one too.
        if start <= read_to {
            continue;
        }
        let rest = &raw[start..];
        let end = rest
            .find(|ch: char| ch == '@' || ch == ';' || ch == '>' || is_whitespace(ch))
            .unwrap_or(rest.len());
        if end > 0 && rest[end..].starts_with('@') {
            return js::trim_string(&rest[..end]);
        }
        read_to = start + end;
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
    /// `None` once it is closed.
    writer: tokio::sync::Mutex<Option<OwnedWriteHalf>>,
    /// How long a PBX that takes in nothing of what it is sent is waited for.
    reads_within: Duration,
    /// Cancelled when it is closed: nothing is read from it or sent over it any more.
    closed: CancellationToken,
}

impl TcpConnection {
    /// Sends `buf`, or gives the connection up when it does not take it.
    async fn send(&self, buf: &[u8]) {
        let sending = async {
            let mut writer = self.writer.lock().await;
            let writer = writer.as_mut()?;
            let written = async {
                writer.write_all(buf).await?;
                writer.flush().await
            };
            timeout(self.reads_within, written).await.ok()?.ok()
        };
        let sent = self.closed.run_until_cancelled(sending).await;
        if sent.flatten().is_none() {
            self.closed.cancel();
        }
    }

    async fn close(&self) {
        // Whoever sends lets go of the writer then.
        self.closed.cancel();
        if let Some(mut writer) = self.writer.lock().await.take() {
            let _ = writer.shutdown().await;
        }
    }
}

/// Where a response or request to a peer goes.
#[derive(Clone)]
enum PacketSender {
    Udp {
        inner: std::sync::Weak<InboundInner>,
        peer: SocketAddr,
        /// The nearest station of the call's way, for what the gateway asks for inside a call.
        station: Option<SocketAddr>,
    },
    Tcp(Arc<TcpConnection>),
}

impl PacketSender {
    /// Whether messages can be lost on the way, and are therefore sent again.
    fn is_udp(&self) -> bool {
        matches!(self, Self::Udp { .. })
    }

    /// The same for what goes along `way`.
    async fn along(&self, way: &Way) -> Self {
        let mut sender = self.clone();
        if let Self::Udp { station, .. } = &mut sender {
            *station = way.station().await;
        }
        sender
    }

    /// Sends, ignoring failures, as the Node.js gateway's `sendPacket` did.
    async fn send(&self, buf: &[u8]) {
        self.send_once_more(buf, false).await;
    }

    /// Sends what was sent before. The nearest station may be out of reach, so it goes to where
    /// the call came from as well.
    async fn send_again(&self, buf: &[u8]) {
        self.send_once_more(buf, true).await;
    }

    async fn send_once_more(&self, buf: &[u8], again: bool) {
        match self {
            Self::Udp {
                inner,
                peer,
                station,
            } => {
                let socket = inner
                    .upgrade()
                    .and_then(|inner| lock(&inner.udp_socket).clone());
                let Some(socket) = socket else {
                    return;
                };
                if let Some(station) = station.filter(|station| station != peer) {
                    if socket.send_to(buf, station).await.is_ok() && !again {
                        return;
                    }
                }
                let _ = socket.send_to(buf, peer).await;
            }
            Self::Tcp(connection) => connection.send(buf).await,
        }
    }
}

/// An answered inbound call (`ActiveInboundDialog`).
struct ActiveInboundDialog {
    call_id: String,
    from_header: String,
    to_header_with_tag: String,
    /// The way to the caller.
    way: Mutex<Way>,
    via_transport: &'static str,
    local_ip: String,
    local_sip_port: u16,
    /// Where the gateway takes the caller's requests.
    contact: String,
    sender: PacketSender,
    rtp: Arc<RtpSession>,
    in_call: tokio::sync::Mutex<InCall>,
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
    /// The INVITEs that are being answered, by their Call-ID.
    in_progress_invites: Mutex<HashMap<String, RequestId>>,
    /// What requests that come again are answered.
    given: AnswersGiven,
    /// What is sent until the telephone system has heard it. Cancelled then.
    unheard: Mutex<HashMap<Unheard, CancellationToken>>,
    /// The places of the answers to INVITEs that are sent until they are confirmed.
    unconfirmed: Arc<Semaphore>,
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

/// Where OneUptime hears what became of the next one whom `steps` have called.
fn next_status_url(steps: &[InboundCallAction]) -> Option<&str> {
    steps.iter().find_map(|step| match step {
        InboundCallAction::Dial {
            status_callback_url,
            ..
        } => status_callback_url.as_deref(),
        _ => None,
    })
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
                in_progress_invites: Mutex::default(),
                unconfirmed: Arc::new(Semaphore::new(MAX_UNCONFIRMED_ANSWERS)),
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
            // Bound concurrent UDP handlers and rate-limit disallowed-peer 403 replies so
            // spoofed UDP floods cannot exhaust Tokio tasks or amplify bandwidth.
            const MAX_CONCURRENT_UDP_HANDLERS: usize = 64;
            const MAX_DISALLOWED_UDP_REPLIES_PER_SEC: u32 = 16;
            let udp_permits = Arc::new(Semaphore::new(MAX_CONCURRENT_UDP_HANDLERS));
            let task = tokio::spawn(async move {
                let mut buf = vec![0_u8; 65_536];
                let mut disallowed_window_start = std::time::Instant::now();
                let mut disallowed_replies_in_window = 0u32;
                loop {
                    let Ok((len, peer)) = socket.recv_from(&mut buf).await else {
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                        continue;
                    };
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    // Datagrams that are no SIP are ignored.
                    let received = buf.get(..len).unwrap_or_default();
                    let Ok(mut message) = parse_sip_message(received) else {
                        continue;
                    };
                    let peer_ip = peer_ip_of(&peer);
                    if !inner.is_peer_allowed(&peer_ip) {
                        // Drop short/malformed packets lacking mandatory RFC 3261 headers so
                        // spoofed UDP probes can never be reflected or amplified.
                        let has_mandatory = !message.header_values("via").is_empty()
                            && message.header("from").is_some_and(|v| !v.is_empty())
                            && message.header("to").is_some_and(|v| !v.is_empty())
                            && message.header("call-id").is_some_and(|v| !v.is_empty())
                            && message.header("cseq").is_some_and(|v| !v.is_empty());
                        if !has_mandatory {
                            continue;
                        }
                        if disallowed_window_start.elapsed() >= std::time::Duration::from_secs(1) {
                            disallowed_window_start = std::time::Instant::now();
                            disallowed_replies_in_window = 0;
                        }
                        if disallowed_replies_in_window >= MAX_DISALLOWED_UDP_REPLIES_PER_SEC {
                            continue;
                        }
                        disallowed_replies_in_window += 1;
                    }
                    let Ok(permit) = Arc::clone(&udp_permits).try_acquire_owned() else {
                        continue;
                    };
                    message.came_from(peer);
                    let sender = PacketSender::Udp {
                        inner: Arc::downgrade(&inner),
                        peer,
                        station: None,
                    };
                    let local_port = inner.udp_port.load(Ordering::SeqCst);
                    tokio::spawn(async move {
                        let _permit = permit;
                        InboundInner::handle_sip_message(
                            inner, message, peer_ip, "UDP", local_port, sender,
                        )
                        .await;
                    });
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
    /// The stations it came by: its answer takes the same way back.
    vias: Vec<String>,
    /// The proxies that want to stay on the way of a call.
    record_routes: Vec<String>,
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
            vias: msg.header_values("via").to_vec(),
            record_routes: msg.header_values("record-route").to_vec(),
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

    /// Its To, with a tag of the gateway's unless it is inside of a call and has one.
    fn tagged_to(&self) -> String {
        if self.is_in_a_call() {
            return self.to.clone();
        }
        format!("{};tag={}", self.to, random_tag())
    }

    fn is_in_a_call(&self) -> bool {
        !extract_tag_from_header(Some(&self.to)).is_empty()
    }

    /// Words an answer to it.
    fn answer(
        &self,
        (code, reason): (u16, &str),
        to: &str,
        extra: &[(&str, &str)],
        body: Option<&str>,
    ) -> Vec<u8> {
        let vias = self.vias.iter().map(|via| ("Via", via.as_str()));
        let mut headers: Vec<(&str, &str)> = vias.collect();
        // One that takes the call, or that says that the phone rings (RFC 3261, 12.1.1).
        if (101..300).contains(&code) {
            let proxies = self.record_routes.iter();
            headers.extend(proxies.map(|proxy| ("Record-Route", proxy.as_str())));
        }
        headers.extend([
            ("From", self.from.as_str()),
            ("To", to),
            ("Call-ID", self.call_id.as_str()),
            ("CSeq", self.cseq.as_str()),
        ]);
        headers.extend_from_slice(extra);
        serialize_sip_response(code, reason, &headers, body)
    }
}

type Status = (u16, &'static str);
/// What a call that is not taken is answered, and why.
type Refusal = (Status, String);
const OK: Status = (200, "OK");
/// The same call came by two ways (RFC 3261, 8.2.2.2).
const LOOP_DETECTED: Status = (482, "Loop Detected");
const NOT_ACCEPTABLE_HERE: Status = (488, "Not Acceptable Here");
/// Without a Retry-After: the PBX would not ask again before that time, also once a new gateway
/// answers.
const SERVICE_UNAVAILABLE: Status = (503, "Service Unavailable");

/// Maximum concurrent inbound SIP TCP connections accepted by the gateway.
const MAX_INBOUND_TCP_CONNECTIONS: usize = 64;
/// How many messages of one connection are handled at a time. The next ones wait in the connection,
/// and the PBX with them.
const MAX_MESSAGES_OF_A_CONNECTION: usize = 16;
/// Maximum concurrent active/in-progress inbound SIP dialogs accepted by the gateway.
const MAX_ACTIVE_INBOUND_DIALOGS: usize = 64;
/// How many answers to INVITEs are sent again and again at a time. Beyond that one is sent once, and
/// again when its INVITE comes again.
const MAX_UNCONFIRMED_ANSWERS: usize = 64;

impl InboundInner {
    fn accept_tcp(self: &Arc<Self>, stream: tokio::net::TcpStream, peer: SocketAddr) {
        let peer_ip = peer_ip_of(&peer);
        if !self.is_peer_allowed(&peer_ip) {
            tracing::warn!("Dropping inbound SIP TCP connection from disallowed peer {peer_ip}");
            return;
        }
        if lock(&self.tcp_connections).len() >= MAX_INBOUND_TCP_CONNECTIONS {
            tracing::warn!(
                "Dropping inbound SIP TCP connection from {peer_ip}: max concurrent TCP connections ({MAX_INBOUND_TCP_CONNECTIONS}) reached"
            );
            return;
        }
        let (mut read_half, write_half) = stream.into_split();
        let connection = Arc::new(TcpConnection {
            writer: tokio::sync::Mutex::new(Some(write_half)),
            reads_within: timers_of(&self.config).waits_for,
            closed: CancellationToken::new(),
        });
        let id = self.next_connection.fetch_add(1, Ordering::SeqCst);
        lock(&self.tcp_connections).insert(id, Arc::clone(&connection));

        let weak = Arc::downgrade(self);
        let server = weak.clone();
        let sender = PacketSender::Tcp(Arc::clone(&connection));
        let reading = async move {
            let permits = Arc::new(Semaphore::new(MAX_MESSAGES_OF_A_CONNECTION));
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
                for mut message in messages {
                    let Ok(permit) = Arc::clone(&permits).acquire_owned().await else {
                        return;
                    };
                    message.came_from(peer);
                    let handled = Self::handle_sip_message(
                        Arc::clone(&inner),
                        message,
                        peer_ip.clone(),
                        "TCP",
                        local_port,
                        sender.clone(),
                    );
                    tokio::spawn(async move {
                        let _permit = permit;
                        handled.await;
                    });
                }
            }
        };
        tokio::spawn(async move {
            connection.closed.run_until_cancelled(reading).await;
            connection.close().await;
            if let Some(inner) = server.upgrade() {
                lock(&inner.tcp_connections).remove(&id);
            }
        });
    }

    fn is_peer_allowed(&self, peer_ip: &str) -> bool {
        !self.allowed_ips.is_empty() && self.allowed_ips.contains(&normalize_ip(peer_ip))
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
            if method == "INVITE" {
                tracing::warn!(
                    "Inbound call {} is refused with 403 Forbidden: {peer_ip} is not among SIP_INBOUND_ALLOWED_IPS",
                    request.call_id
                );
            }
            let forbidden = request.answer((403, "Forbidden"), &request.tagged_to(), &[], None);
            request.sender.send(&forbidden).await;
            return;
        }
        if method == "ACK" {
            // What it says of the sound counts before the call goes on.
            if let Some(dialog) = self.dialog_of(&request) {
                dialog.in_call.lock().await.confirmed(&msg).await;
            }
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
            _ if request.is_in_a_call() => self.answer_in_call(&msg, &request).await,
            // A PBX that asks sends its calls elsewhere while the gateway stops.
            "OPTIONS" if self.calls.are_ending() => {
                let to = request.tagged_to();
                self.give(&request, SERVICE_UNAVAILABLE, &to, &[]).await;
            }
            "OPTIONS" => {
                let to = request.tagged_to();
                self.give(&request, OK, &to, &[("Allow", ALLOW)]).await;
            }
            "INVITE" => {
                let taken = match self.reserve(&request) {
                    Ok(_reservation) => {
                        self.take_call(&msg, &request, &peer_ip, transport, local_sip_port)
                            .await
                    }
                    Err(Some(refusal)) => Err(refusal),
                    Err(None) => return,
                };
                if let Err(refusal) = taken {
                    self.refuse_call(&request, refusal).await;
                }
            }
            _ => {
                let (status, to) = ((405, "Method Not Allowed"), request.tagged_to());
                self.give(&request, status, &to, &[("Allow", ALLOW)]).await;
            }
        }
    }

    /// The call `request` is inside of, for as long as it lasts.
    fn dialog_of(&self, request: &SipRequest) -> Option<Arc<ActiveInboundDialog>> {
        let dialog = lock(&self.dialogs).get(&request.call_id).cloned()?;
        let is_its_tag = extract_tag_from_header(Some(&dialog.to_header_with_tag))
            == extract_tag_from_header(Some(&request.to));
        (is_its_tag && !dialog.has_ended()).then_some(dialog)
    }

    /// Answers a request of the caller's telephone system inside a call, and does what it asks
    /// for.
    async fn answer_in_call(self: &Arc<Self>, msg: &SipMessage, request: &SipRequest) {
        let Some(dialog) = self.dialog_of(request) else {
            let status = Reply::NO_CALL.status;
            if msg.method.as_deref() == Some("INVITE") {
                let why = "the gateway does not have the call it is a part of".to_string();
                self.refuse_call(request, (status, why)).await;
            } else {
                self.give(request, status, &request.to, &[]).await;
            }
            return;
        };
        let mut in_call = dialog.in_call.lock().await;
        // It may have come twice at once.
        if let Some(answer) = self.given.to(&request.id) {
            request.sender.send(&answer).await;
            return;
        }
        let reply = in_call.reply(msg).await;
        let answer = request.answer(
            reply.status,
            &request.to,
            &reply.headers(&dialog.contact),
            reply.sound.as_deref(),
        );
        self.given.keep(&request.id, &answer);
        drop(in_call);
        let method = msg.method.as_deref().unwrap_or_default();
        if matches!((method, reply.status.0), ("INVITE" | "UPDATE", 200)) {
            lock(&dialog.way).follow(msg);
        }
        if method == "INVITE" {
            // The call goes on, also when this is never confirmed.
            let is_over = dialog.abort.clone().cancelled_owned();
            self.answer_invite(request, answer, is_over).await;
        } else {
            request.sender.send(&answer).await;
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

    /// Refuses a call, until the telephone system confirms that it has heard it.
    async fn refuse_call(self: &Arc<Self>, request: &SipRequest, (status, why): Refusal) {
        let (code, reason) = status;
        tracing::warn!(
            "Inbound call {} is refused with {code} {reason}: {why}",
            request.call_id
        );
        let refusal = request.answer(status, &request.tagged_to(), &[], None);
        self.given.keep(&request.id, &refusal);
        self.answer_invite(request, refusal, pending()).await;
    }

    /// Sends the final answer to an INVITE: over TCP once, and over UDP until the telephone system
    /// confirms it (RFC 3261, 17.2.1) or `or` is done. Nobody waits for that confirmation, which
    /// may be among the messages that wait for their turn.
    async fn answer_invite(
        self: &Arc<Self>,
        request: &SipRequest,
        answer: Vec<u8>,
        or: impl Future<Output = ()> + Send + 'static,
    ) {
        let sender = request.sender.clone();
        let place = match sender {
            PacketSender::Udp { .. } => Arc::clone(&self.unconfirmed).try_acquire_owned().ok(),
            PacketSender::Tcp(_) => None,
        };
        let Some(place) = place else {
            sender.send(&answer).await;
            return;
        };
        let (inner, invite) = (Arc::clone(self), request.invite());
        tokio::spawn(async move {
            let _place = place;
            inner.send_until_heard(&sender, &answer, invite, or).await;
        });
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
                () = repeats.due() => sender.send_again(message).await,
            }
        };
        lock(&self.unheard).remove(&request);
        is_in_time
    }

    /// Reserves the Call-ID of an INVITE, before anything is waited for, so that one that comes
    /// twice does not become two calls. When there is such a call, it is what the INVITE is
    /// answered, which is nothing when it is the one that is being answered.
    fn reserve(&self, invite: &SipRequest) -> Result<InviteReservation<'_>, Option<Refusal>> {
        let (id, call_id) = (&invite.id, &invite.call_id);
        let dialogs = lock(&self.dialogs);
        let mut in_progress = lock(&self.in_progress_invites);
        if in_progress.get(call_id) == Some(id) {
            return Err(None);
        }
        if in_progress.contains_key(call_id) || dialogs.contains_key(call_id) {
            let why = "the same call came by another way".to_string();
            return Err(Some((LOOP_DETECTED, why)));
        }
        if dialogs.len().saturating_add(in_progress.len()) >= MAX_ACTIVE_INBOUND_DIALOGS {
            let why = format!(
                "maximum concurrent inbound dialogs ({MAX_ACTIVE_INBOUND_DIALOGS}) reached"
            );
            return Err(Some((SERVICE_UNAVAILABLE, why)));
        }
        in_progress.insert(call_id.clone(), id.clone());
        Ok(InviteReservation {
            inner: self,
            call_id: call_id.clone(),
        })
    }

    /// Answers an INVITE, and runs the called number's policy on the call.
    /// When it is not taken, it is why.
    async fn take_call(
        self: &Arc<Self>,
        msg: &SipMessage,
        request: &SipRequest,
        peer_ip: &str,
        transport: &'static str,
        local_sip_port: u16,
    ) -> Result<(), Refusal> {
        let (from, to, call_id) = (&request.from, &request.to, &request.call_id);
        let is_stopping = || (SERVICE_UNAVAILABLE, "the gateway stops".to_string());
        let call = self.calls.begin().ok_or_else(is_stopping)?;

        // 1. 100 Trying.
        let trying = request.answer((100, "Trying"), to, &[], None);
        request.sender.send(&trying).await;

        let local_ip = match self.config.local_ip.as_deref().filter(|ip| !ip.is_empty()) {
            Some(ip) => ip.to_string(),
            None => detect_local_ip(peer_ip).await,
        };
        let to_with_tag = request.tagged_to();

        let rtp = Arc::new(RtpSession::new());
        rtp.belongs_to(call_id, peer_ip.parse().ok());
        let bind_ip = if peer_ip == "127.0.0.1" {
            "127.0.0.1"
        } else {
            "0.0.0.0"
        };
        let local_rtp_port = rtp
            .open(bind_ip, self.config.rtp_port_min, self.config.rtp_port_max)
            .await
            .map_err(|error| {
                let why = format!("no RTP port could be opened: {error}");
                (SERVICE_UNAVAILABLE, why)
            })?;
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
        let mut sound = Sound::on(Arc::clone(&rtp), local_rtp_port, &local_ip, srtp_mode);
        let (_, invite, _) = request.invite();
        // A telephone system may leave the first word on the sound to whoever takes the call, and
        // answers it when it confirms that (RFC 3261, 13.2.1).
        let (description, in_call) = if ou_config::js::trim(&msg.body).is_empty() {
            let offer = sound.offer_anew().to_string();
            (offer, InCall::asked(sound, invite))
        } else {
            let answer = sound.answer_to(&msg.body).await;
            let answer = answer.map_err(|why| (NOT_ACCEPTABLE_HERE, why))?;
            (answer, InCall::taken(sound, invite))
        };

        let caller_user = Some(extract_sip_user(from))
            .filter(|user| !user.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        let called_user = [msg.request_uri.as_deref().unwrap_or_default(), to.as_str()]
            .into_iter()
            .map(extract_sip_user)
            .find(|user| !user.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        let way = Way::of_invite(msg, format!("sip:{caller_user}@{peer_ip}"));
        let contact = own_contact(&called_user, &local_ip, local_sip_port, transport);
        let hung_up = CancellationToken::new();
        let dialog = Arc::new(ActiveInboundDialog {
            call_id: call_id.clone(),
            from_header: from.clone(),
            to_header_with_tag: to_with_tag.clone(),
            way: Mutex::new(way),
            via_transport: transport,
            local_ip: local_ip.clone(),
            local_sip_port,
            contact: contact.clone(),
            sender: request.sender.clone(),
            rtp,
            in_call: tokio::sync::Mutex::new(in_call),
            abort: hung_up.child_token(),
            hung_up,
            told: OnceCell::new(),
            cseq: AtomicU64::new(1),
        });
        lock(&self.dialogs).insert(call_id.clone(), Arc::clone(&dialog));

        // 2. 180 Ringing, then 200 OK with the SDP answer.
        let ringing = request.answer((180, "Ringing"), &to_with_tag, &[], None);
        request.sender.send(&ringing).await;
        let ok_headers = [
            ("Contact", contact.as_str()),
            ("Content-Type", "application/sdp"),
        ];
        let answer = request.answer(OK, &to_with_tag, &ok_headers, Some(&description));
        // An INVITE that comes again needs nothing: the 200 OK is sent until it is confirmed.
        self.given.keep(&request.id, &[]);

        // 3. The Incoming Call Policy, and what it says to do.
        let (inner, invite) = (Arc::clone(self), request.invite());
        tokio::spawn(async move {
            let _call = call;
            let is_confirmed = inner.is_confirmed(&dialog, &answer, invite).await;
            // A caller who hung up has none either, and OneUptime hears of the call.
            let has_sound = dialog.in_call.lock().await.sound().is_agreed();
            if is_confirmed && (has_sound || dialog.has_ended()) {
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
    /// Reads a text to the caller. The call goes on without one that no voice here can read.
    async fn say(&self, dialog: &ActiveInboundDialog, speech: &Speech<'_>) {
        let pcm = match self.config.tts.speak(speech).await {
            Ok(spoken) => spoken.samples,
            Err(why) => {
                let call_id = &dialog.call_id;
                tracing::error!("Inbound call {call_id}: the caller was not read a text. {why}");
                return;
            }
        };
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
        let speech = Speech {
            text: &words,
            language: Some(language),
            english: Some(HOLD_THE_LINE),
        };
        loop {
            // A sentence that has begun is said to its end.
            let mut said = pin!(self.say(dialog, &speech));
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
            let speech = Speech {
                text: &words,
                language: Some(language),
                english: Some(CANNOT_BE_PUT_THROUGH),
            };
            self.say(dialog, &speech).await;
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

        // OneUptime says when the policy is over, however many phones it rings.
        while !actions.is_empty() {
            let mut next_round_actions = Vec::new();
            let mut should_hangup = false;

            for (done, step) in actions.iter().enumerate() {
                if dialog.has_ended() {
                    // The caller left while a text was read: whoever was next is not called.
                    let left = actions.get(done..).unwrap_or_default();
                    if let Some(url) = next_status_url(left) {
                        let ended = DialStatusPayload {
                            call_id: &dialog.call_id,
                            status: BridgeStatus::Canceled,
                            duration: 0,
                            caller_hung_up: true,
                        };
                        self.tell_of_the_end(dialog, url, &ended).await;
                    }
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
                        let speech = Speech {
                            text,
                            language: named.as_deref(),
                            english: None,
                        };
                        self.say(dialog, &speech).await;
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
        let way = lock(&dialog.way).clone();
        let (request_uri, routes) = way.head();
        let mut headers = vec![("Via", via.as_str()), ("Max-Forwards", "70")];
        headers.extend(routes.iter().map(|route| ("Route", route.as_str())));
        headers.extend([
            ("From", dialog.to_header_with_tag.as_str()),
            ("To", &dialog.from_header),
            ("Call-ID", &dialog.call_id),
            ("CSeq", &cseq),
        ]);
        let bye = serialize_sip_request("BYE", &request_uri, &headers, None);
        let request = (dialog.call_id.clone(), number, "BYE");
        let sender = dialog.sender.along(&way).await;
        self.send_until_heard(&sender, &bye, request, dialog.hung_up.cancelled())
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

    /// Also in a header as long as a message may be, which may come from a caller outside.
    #[test]
    fn a_header_with_many_addresses_and_no_user_is_read_once() {
        let many = "sip:".repeat(MAX_SIP_STREAM_BUFFER_BYTES / 4);
        let started = std::time::Instant::now();
        assert_eq!(extract_sip_user(&many), "");
        assert_eq!(extract_sip_user(&format!("{many};x@host")), "");
        assert_eq!(extract_sip_user(&format!("{many}> <sip:a@host>")), "a");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// A port nobody can be answered at.
    #[tokio::test]
    async fn a_request_from_port_0_is_answered_to_nobody() -> Result<(), GatewayError> {
        let server = SipInboundServer::new(SipInboundServerConfig {
            listen_host: Some("127.0.0.1".to_string()),
            listen_port: 0,
            transport: SipInboundTransportMode::Udp,
            local_ip: None,
            allowed_ips: vec!["127.0.0.1".to_string()],
            incoming_call_webhook_url: "http://127.0.0.1:1/voice".to_string(),
            gateway_secret: None,
            outbound_sip: None,
            rtp_port_min: None,
            rtp_port_max: None,
            srtp_mode: None,
            frame_interval_ms: None,
            tts: Arc::default(),
        });
        let (port, _) = server.start().await?;
        let peer = SocketAddr::from(([127, 0, 0, 1], 0));
        let mut asked = parse_sip_message(b"OPTIONS sip:a@b SIP/2.0\r\nVia: SIP/2.0/UDP h;rport")?;
        asked.came_from(peer);
        let sender = PacketSender::Udp {
            inner: Arc::downgrade(&server.inner),
            peer,
            station: None,
        };
        let id = RequestId::of(&asked);
        let inner = Arc::clone(&server.inner);
        InboundInner::handle_sip_message(inner, asked, "127.0.0.1".into(), "UDP", port, sender)
            .await;
        assert!(server.inner.given.to(&id).is_some());
        server.stop().await;
        Ok(())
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
