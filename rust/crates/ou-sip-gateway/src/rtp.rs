//! RFC 3550 RTP and RFC 4733 DTMF over UDP (`RtpSession.ts`).
//!
//! A session streams 20 ms (160 samples at 8000 Hz) G.711 frames and listens
//! at the same time for keypad presses:
//!   1. RFC 4733 telephone-event packets (first, for an immediate barge-in);
//!   2. tones in the G.711 audio, with the Goertzel detector (the fallback).
//!
//! It also relays audio between two calls, the B2BUA bridge of an inbound call.

use std::borrow::Cow;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{sleep_until, Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::g711::{decode_alaw, decode_mulaw, encode_alaw, encode_mulaw};
use crate::goertzel::GoertzelDtmfStream;
use crate::js;
use crate::other_end::OtherEnd;
use crate::sdp::{NegotiatedCodec, ParsedSdpAnswer};
use crate::srtp::SrtpContext;
use crate::GatewayError;

/// Samples in one 20 ms frame at 8000 Hz.
pub const RTP_SAMPLES_PER_FRAME: usize = 160;
const RTP_FRAME_INTERVAL_MS: f64 = 20.0;

/// For how long the name of where the sound goes is looked up.
const FINDS_A_NAME_WITHIN: Duration = Duration::from_secs(5);

/// How soon a call that found every audio port taken looks for one again.
const LOOKS_AGAIN_AFTER: Duration = Duration::from_millis(250);

/// The ports a gateway's audio may use, both ends included.
#[derive(Debug, Clone, Copy)]
struct PortRange {
    min: u16,
    max: u16,
}

impl PortRange {
    /// The range that is set; nothing when none is, or one that no port is in.
    fn of(min: Option<f64>, max: Option<f64>) -> Option<Self> {
        let min = min.unwrap_or(0.0);
        let max = max.unwrap_or(0.0);
        let is_range =
            min.is_finite() && max.is_finite() && min >= 1.0 && max >= min && max <= 65_535.0;
        is_range.then(|| Self {
            min: min.ceil() as u16,
            max: max.floor() as u16,
        })
    }

    /// A random one of its free even ports (RTP uses even ports; RTCP uses port + 1).
    async fn free_port(self, bind_ip: &str) -> Option<UdpSocket> {
        let min_even = if self.min % 2 == 1 {
            self.min.saturating_add(1)
        } else {
            self.min
        };
        if min_even > self.max {
            return None;
        }
        let count = usize::from((self.max - min_even) / 2) + 1;
        let start = rand::random::<usize>() % count;
        for offset in 0..count {
            let idx = (start + offset) % count;
            let port = min_even + (idx * 2) as u16;
            if let Ok(socket) = UdpSocket::bind((bind_ip, port)).await {
                return Some(socket);
            }
        }
        None
    }
}

/// The key an RFC 4733 event code stands for.
pub fn rfc4733_digit(code: u8) -> Option<char> {
    match code {
        0..=9 => char::from_digit(u32::from(code), 10),
        10 => Some('*'),
        11 => Some('#'),
        12 => Some('A'),
        13 => Some('B'),
        14 => Some('C'),
        15 => Some('D'),
        _ => None,
    }
}

#[cfg(any(test, feature = "testkit"))]
fn rfc4733_code(digit: &str) -> Option<u8> {
    let upper = digit.to_uppercase();
    (0..=15).find(|code| rfc4733_digit(*code).is_some_and(|key| key.to_string() == upper))
}

/// An RTP packet (`encodeRtpPacket`): version 2, no padding, extension or CSRC.
pub fn encode_rtp_packet(
    payload_type: u64,
    marker: bool,
    sequence_number: u16,
    timestamp: u32,
    ssrc: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut packet = Vec::with_capacity(12 + payload.len());
    packet.push(0x80);
    let pt = u8::try_from(payload_type & 0x7f).unwrap_or_default();
    packet.push(if marker { 0x80 | pt } else { pt });
    packet.extend_from_slice(&sequence_number.to_be_bytes());
    packet.extend_from_slice(&timestamp.to_be_bytes());
    packet.extend_from_slice(&ssrc.to_be_bytes());
    packet.extend_from_slice(payload);
    packet
}

/// What an RFC 4733 event packet carries.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Clone)]
pub struct Rfc4733Event<'a> {
    pub payload_type: u64,
    pub digit: &'a str,
    pub end_of_event: bool,
    /// The tone's volume; 10 when unset.
    pub volume: Option<u8>,
    /// The event's duration in timestamp units; 800 when unset.
    pub duration: Option<u16>,
    pub sequence_number: u16,
    pub timestamp: u32,
    pub ssrc: u32,
}

/// An RFC 4733 telephone-event packet (`encodeRfc4733EventPacket`), marked
/// unless it ends the event.
#[cfg(any(test, feature = "testkit"))]
pub fn encode_rfc4733_event_packet(event: &Rfc4733Event<'_>) -> Result<Vec<u8>, GatewayError> {
    let Some(code) = rfc4733_code(event.digit) else {
        return Err(GatewayError::Message(format!(
            "Unsupported RFC 4733 DTMF digit \"{}\".",
            event.digit
        )));
    };
    let mut payload = [0_u8; 4];
    payload[0] = code;
    payload[1] = if event.end_of_event { 0x80 } else { 0x00 } | (event.volume.unwrap_or(10) & 0x3f);
    payload[2..4].copy_from_slice(&event.duration.unwrap_or(800).to_be_bytes());
    Ok(encode_rtp_packet(
        event.payload_type,
        !event.end_of_event,
        event.sequence_number,
        event.timestamp,
        event.ssrc,
        &payload,
    ))
}

/// One RTP packet a session received, its payload decrypted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingRtpFrame {
    pub payload_type: u8,
    pub marker: bool,
    pub timestamp: u32,
    pub payload: Vec<u8>,
}

type RawListener = Arc<dyn Fn(&IncomingRtpFrame) + Send + Sync>;
type DtmfListener = Arc<dyn Fn(char) + Send + Sync>;

/// How the sound of one way is encrypted from now on.
pub(crate) enum Cipher {
    AsBefore,
    Plain,
    With(SrtpContext),
}

impl Cipher {
    fn replace(self, context: &mut Option<SrtpContext>) {
        match self {
            Self::AsBefore => {}
            Self::Plain => *context = None,
            Self::With(new) => *context = Some(new),
        }
    }
}

struct RtpState {
    /// The call it is of, for the log.
    call_id: String,
    socket: Option<Arc<UdpSocket>>,
    local_port: u16,
    sequence_number: u16,
    timestamp: u32,
    remote_ip: String,
    remote_port: u64,
    other_end: OtherEnd,
    /// Whether the log says that sound of somebody else was dropped.
    is_other_sound_logged: bool,
    codec: NegotiatedCodec,
    codec_pt: u8,
    telephone_event_pt: Option<u64>,
    last_rfc4733_timestamp: Option<u32>,
    goertzel: GoertzelDtmfStream,
    playback_stopped: bool,
    dtmf_listeners: Vec<DtmfListener>,
    raw_listeners: Vec<(u64, RawListener)>,
    next_listener_id: u64,
    srtp_send: Option<SrtpContext>,
    srtp_receive: Option<SrtpContext>,
    /// When sound of the other end last came, or the call was put on hold or taken back.
    sounded_at: Instant,
    is_closed: bool,
}

impl RtpState {
    /// Says once per call that what came from `from` was dropped.
    fn log_other_sound(&mut self, from: SocketAddr) {
        let Some(named) = self.other_end.named() else {
            return;
        };
        if self.is_other_sound_logged || self.other_end.knows(from) {
            return;
        }
        self.is_other_sound_logged = true;
        tracing::warn!(
            "Call {}: sound from {from} is dropped. The telephone system said that it comes from {named}",
            self.call_id
        );
    }
}

struct RtpInner {
    ssrc: u32,
    state: Mutex<RtpState>,
    /// Whether the other end takes no sound for now.
    is_on_hold: watch::Sender<bool>,
    /// Counts up each time playback is stopped, so a frame wait wakes.
    stop_signal: watch::Sender<u64>,
    /// Cancelled with the first sound of the other end.
    heard: CancellationToken,
    receiver: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Node's message for a send to a port no socket has.
fn bad_port(port: u64) -> GatewayError {
    GatewayError::Message(format!(
        "Port should be > 0 and < 65536. Received type number ({port})."
    ))
}

async fn resolve_ipv4(host: &str, port: u64) -> Option<SocketAddr> {
    let port = u16::try_from(port).ok().filter(|port| *port > 0)?;
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Some(SocketAddr::from((ip, port)));
    }
    let found = tokio::net::lookup_host((host, port));
    let found = tokio::time::timeout(FINDS_A_NAME_WITHIN, found).await;
    found.ok()?.ok()?.find(SocketAddr::is_ipv4)
}

impl RtpInner {
    fn state(&self) -> MutexGuard<'_, RtpState> {
        lock(&self.state)
    }

    fn telephone_event_pt(&self) -> Option<u64> {
        self.state().telephone_event_pt
    }

    fn codec_pt(&self) -> u8 {
        self.state().codec_pt
    }

    fn send_payload(
        &self,
        payload: &[u8],
        payload_type: Option<u64>,
        marker: bool,
        timestamp_delta: Option<u32>,
    ) {
        let (socket, addr, packet) = {
            let mut st = self.state();
            if st.socket.is_none()
                || st.is_closed
                || st.remote_ip.is_empty()
                || st.remote_port == 0
                || *self.is_on_hold.borrow()
            {
                return;
            }
            let pt = payload_type.unwrap_or(u64::from(st.codec_pt));
            let raw = encode_rtp_packet(
                pt,
                marker,
                st.sequence_number,
                st.timestamp,
                self.ssrc,
                payload,
            );
            let packet = match st.srtp_send.as_mut() {
                Some(tx) => match tx.protect(&raw) {
                    Ok(protected) => protected,
                    Err(_) => return,
                },
                None => raw,
            };
            st.sequence_number = st.sequence_number.wrapping_add(1);
            st.timestamp = st
                .timestamp
                .wrapping_add(timestamp_delta.unwrap_or(RTP_SAMPLES_PER_FRAME as u32));
            (st.socket.clone(), st.other_end.hears_at(), packet)
        };
        if let (Some(socket), Some(addr)) = (socket, addr) {
            // Fire and forget, as Node's dgram send was: a full buffer drops the frame.
            let _ = socket.try_send_to(&packet, addr);
        }
    }

    fn handle_incoming(&self, raw_packet: &[u8], from: SocketAddr) {
        let (frame, raw_listeners, digits, dtmf_listeners) = {
            let mut st = self.state();
            if st.is_closed {
                return;
            }
            let is_encrypted = st.srtp_receive.is_some();
            let packet: Cow<'_, [u8]> = match st.srtp_receive.as_mut() {
                // Unauthenticated, tampered or replayed SRTP is dropped.
                Some(rx) => match rx.unprotect(raw_packet) {
                    Some(plain) => Cow::Owned(plain),
                    None => {
                        st.log_other_sound(from);
                        return;
                    }
                },
                None => Cow::Borrowed(raw_packet),
            };
            if packet.len() < 12 || (packet[0] >> 6) & 0x03 != 2 {
                return;
            }
            let csrc_count = usize::from(packet[0] & 0x0f);
            let has_extension = packet[0] & 0x10 != 0;
            let payload_type = packet[1] & 0x7f;
            let timestamp = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);
            let mut offset = 12 + csrc_count * 4;
            if has_extension && offset + 4 <= packet.len() {
                let words =
                    usize::from(u16::from_be_bytes([packet[offset + 2], packet[offset + 3]]));
                offset += 4 + words * 4;
            }
            if offset >= packet.len() {
                return;
            }
            if !st.other_end.is_from(from, is_encrypted, Instant::now()) {
                st.log_other_sound(from);
                return;
            }
            st.sounded_at = Instant::now();
            let frame = IncomingRtpFrame {
                payload_type,
                marker: packet[1] & 0x80 != 0,
                timestamp,
                payload: packet[offset..].to_vec(),
            };

            let mut digits = Vec::new();
            let is_telephone_event =
                st.telephone_event_pt == Some(u64::from(payload_type)) && frame.payload.len() >= 4;
            if is_telephone_event {
                // One key per event: its packets share the event's timestamp.
                if let Some(digit) = rfc4733_digit(frame.payload[0]) {
                    if st.last_rfc4733_timestamp != Some(timestamp) {
                        st.last_rfc4733_timestamp = Some(timestamp);
                        digits.push(digit);
                    }
                }
            } else if payload_type == 0 || payload_type == 8 {
                let pcm = if payload_type == 8 {
                    decode_alaw(&frame.payload)
                } else {
                    decode_mulaw(&frame.payload)
                };
                if let Some(digit) = st.goertzel.push_frame(&pcm, 8000.0) {
                    digits.push(digit);
                }
            }

            let raw_listeners: Vec<RawListener> = st
                .raw_listeners
                .iter()
                .map(|(_, l)| Arc::clone(l))
                .collect();
            (frame, raw_listeners, digits, st.dtmf_listeners.clone())
        };

        self.heard.cancel();
        for listener in raw_listeners {
            listener(&frame);
        }
        for digit in digits {
            for listener in &dtmf_listeners {
                listener(digit);
            }
        }
    }

    fn stop_playback(&self) {
        self.state().playback_stopped = true;
        self.stop_signal
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    fn close(&self) {
        {
            let mut st = self.state();
            if st.is_closed {
                return;
            }
            st.is_closed = true;
            st.playback_stopped = true;
            st.dtmf_listeners.clear();
            st.raw_listeners.clear();
            st.socket = None;
        }
        self.stop_signal
            .send_modify(|generation| *generation = generation.wrapping_add(1));
        if let Some(receiver) = lock(&self.receiver).take() {
            receiver.abort();
        }
    }
}

/// One call leg's RTP (`RtpSession`): its socket, codec, SRTP keys and
/// listeners. Closed when dropped.
pub struct RtpSession {
    inner: Arc<RtpInner>,
}

impl std::fmt::Debug for RtpSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.inner.state();
        f.debug_struct("RtpSession")
            .field("local_port", &st.local_port)
            .field("remote_ip", &st.remote_ip)
            .field("remote_port", &st.remote_port)
            .field("codec", &st.codec)
            .field(
                "srtp",
                &(st.srtp_send.is_some() && st.srtp_receive.is_some()),
            )
            .finish()
    }
}

impl Default for RtpSession {
    fn default() -> Self {
        Self::new()
    }
}

impl RtpSession {
    pub fn new() -> Self {
        let (stop_signal, _) = watch::channel(0);
        Self {
            inner: Arc::new(RtpInner {
                ssrc: rand::random::<u32>(),
                state: Mutex::new(RtpState {
                    call_id: String::new(),
                    socket: None,
                    local_port: 0,
                    sequence_number: rand::random::<u16>(),
                    timestamp: rand::random::<u32>(),
                    remote_ip: String::new(),
                    remote_port: 0,
                    other_end: OtherEnd::default(),
                    is_other_sound_logged: false,
                    codec: NegotiatedCodec::Pcmu,
                    codec_pt: 0,
                    telephone_event_pt: Some(101),
                    last_rfc4733_timestamp: None,
                    goertzel: GoertzelDtmfStream::new(2),
                    playback_stopped: false,
                    dtmf_listeners: Vec::new(),
                    raw_listeners: Vec::new(),
                    next_listener_id: 0,
                    srtp_send: None,
                    srtp_receive: None,
                    sounded_at: Instant::now(),
                    is_closed: false,
                }),
                is_on_hold: watch::Sender::new(false),
                stop_signal,
                heard: CancellationToken::new(),
                receiver: Mutex::new(None),
            }),
        }
    }

    /// Binds the session's UDP socket (`open`): a random even port of
    /// `port_min..=port_max` when a valid port range is configured (returning
    /// an error if every even port in the range is exhausted), or any free
    /// ephemeral port when no range is configured.
    pub async fn open(
        &self,
        bind_ip: &str,
        port_min: Option<f64>,
        port_max: Option<f64>,
    ) -> Result<u16, GatewayError> {
        let socket = match PortRange::of(port_min, port_max) {
            Some(range) => range.free_port(bind_ip).await.ok_or_else(|| {
                GatewayError::Message(format!(
                    "No available even RTP port in configured range {}..={}.",
                    range.min, range.max
                ))
            })?,
            None => UdpSocket::bind((bind_ip, 0)).await?,
        };
        self.receive_on(socket).await
    }

    /// Binds the session's UDP socket for a call to a person. While every port of the range is
    /// taken it waits for one, up to `wait`, and then takes any free port: a firewall may keep
    /// that call silent, but the phone rings.
    pub async fn open_in_time(
        &self,
        bind_ip: &str,
        port_min: Option<f64>,
        port_max: Option<f64>,
        wait: Duration,
    ) -> Result<u16, GatewayError> {
        let mut socket = None;
        if let Some(range) = PortRange::of(port_min, port_max) {
            let free = async {
                loop {
                    if let Some(socket) = range.free_port(bind_ip).await {
                        return socket;
                    }
                    tokio::time::sleep(LOOKS_AGAIN_AFTER).await;
                }
            };
            socket = tokio::time::timeout(wait, free).await.ok();
            if socket.is_none() {
                tracing::error!(
                    "RTP_PORT_MIN to RTP_PORT_MAX ({} to {}) is too small for the calls there are at once: each needs two ports. A call goes out over another port, which a firewall may block",
                    range.min,
                    range.max
                );
            }
        }
        let socket = match socket {
            Some(socket) => socket,
            None => UdpSocket::bind((bind_ip, 0)).await?,
        };
        self.receive_on(socket).await
    }

    /// Listens on `socket` from now on, whose port it returns.
    async fn receive_on(&self, socket: UdpSocket) -> Result<u16, GatewayError> {
        // Prime Tokio's epoll writable readiness before returning so the first
        // non-blocking `try_send_to` frame is not dropped with a spurious `WouldBlock`.
        let _ = socket.writable().await;
        let local_port = socket.local_addr()?.port();
        let socket = Arc::new(socket);

        let weak = Arc::downgrade(&self.inner);
        let reader = Arc::clone(&socket);
        let receiver = tokio::spawn(async move {
            let mut buf = vec![0_u8; 65_536];
            loop {
                match reader.recv_from(&mut buf).await {
                    Ok((len, from)) => {
                        let Some(inner) = weak.upgrade() else {
                            break;
                        };
                        inner.handle_incoming(buf.get(..len).unwrap_or_default(), from);
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(1)).await,
                }
            }
        });

        let mut st = self.inner.state();
        if st.is_closed {
            receiver.abort();
            return Err(GatewayError::Message("RTP session closed.".to_string()));
        }
        st.socket = Some(socket);
        st.local_port = local_port;
        drop(st);
        if let Some(previous) = lock(&self.inner.receiver).replace(receiver) {
            previous.abort();
        }
        Ok(local_port)
    }

    /// Waits for the first sound of the other end.
    pub(crate) async fn heard(&self) {
        self.inner.heard.cancelled().await;
    }

    /// Calls `listener` with every packet received; returns its id for
    /// [`Self::remove_raw_listener`].
    pub fn on_raw_frame(
        &self,
        listener: impl Fn(&IncomingRtpFrame) + Send + Sync + 'static,
    ) -> u64 {
        let mut st = self.inner.state();
        st.next_listener_id += 1;
        let id = st.next_listener_id;
        st.raw_listeners.push((id, Arc::new(listener)));
        id
    }

    /// Sends one payload (`sendPayload`): the codec's payload type unless
    /// `payload_type` says another, the timestamp moving by
    /// `timestamp_delta` (160 when unset).
    pub fn send_payload(
        &self,
        payload: &[u8],
        payload_type: Option<u64>,
        marker: bool,
        timestamp_delta: Option<u32>,
    ) {
        self.inner
            .send_payload(payload, payload_type, marker, timestamp_delta);
    }

    /// The call it is of, and from where the telephone system of that signals.
    pub(crate) fn belongs_to(&self, call_id: &str, system: Option<IpAddr>) {
        let mut st = self.inner.state();
        st.call_id = call_id.to_string();
        st.other_end.signals_from(system);
    }

    /// Follows what the other end says of its sound: where it is, in what it speaks, how the two
    /// ways are encrypted, and whether the call is on hold.
    pub(crate) async fn follow(&self, theirs: &ParsedSdpAnswer, send: Cipher, receive: Cipher) {
        // Nothing is sent while the one is changed after the other.
        self.inner.is_on_hold.send_replace(true);
        {
            let mut st = self.inner.state();
            send.replace(&mut st.srtp_send);
            receive.replace(&mut st.srtp_receive);
        }
        self.configure_remote(
            &theirs.remote_ip,
            theirs.remote_rtp_port,
            theirs.codec,
            theirs.codec_payload_type,
            theirs.telephone_event_payload_type,
        )
        .await;
        self.inner.state().sounded_at = Instant::now();
        self.inner
            .is_on_hold
            .send_replace(!theirs.direction.takes_sound());
    }

    /// Since when the other end is silent. While it holds the call, it has nothing to say.
    fn silent_since(&self) -> Instant {
        if *self.inner.is_on_hold.borrow() {
            Instant::now()
        } else {
            self.inner.state().sounded_at
        }
    }

    /// Waits for `time` at a stretch in which the other end could hear.
    pub(crate) async fn listens_for(&self, time: Duration) {
        let mut on_hold = self.inner.is_on_hold.subscribe();
        while on_hold.wait_for(|on_hold| !on_hold).await.is_ok() {
            let hold = on_hold.wait_for(|on_hold| *on_hold);
            if tokio::time::timeout(time, hold).await.is_err() {
                return;
            }
        }
    }

    /// Waits until the call is on hold for `time` at a stretch.
    pub(crate) async fn is_held_for(&self, time: Duration) {
        let mut on_hold = self.inner.is_on_hold.subscribe();
        while on_hold.wait_for(|on_hold| *on_hold).await.is_ok() {
            let goes_on = on_hold.wait_for(|on_hold| !on_hold);
            if tokio::time::timeout(time, goes_on).await.is_err() {
                return;
            }
        }
    }

    /// Where the other end is, from where alone sound is taken, and in what it speaks
    /// (`configureRemote`). Refuses forbidden/SSRF target addresses (link-local, metadata,
    /// multicast, broadcast, unspecified, and loopback in production).
    pub async fn configure_remote(
        &self,
        remote_ip: &str,
        remote_port: u64,
        codec: NegotiatedCodec,
        codec_payload_type: u8,
        telephone_event_payload_type: Option<u64>,
    ) {
        let addr = resolve_ipv4(remote_ip, remote_port).await;
        if let Some(addr) = addr {
            if !crate::way::is_allowed_media_or_route_ip(addr.ip()) {
                tracing::warn!(
                    "Refused RTP remote target {}:{} blocked by egress guard",
                    addr.ip(),
                    addr.port()
                );
                return;
            }
        }
        let mut st = self.inner.state();
        st.remote_ip = remote_ip.to_string();
        st.remote_port = remote_port;
        if let Some(addr) = addr {
            st.other_end.is_at(addr, Instant::now());
        }
        st.codec = codec;
        st.codec_pt = codec_payload_type;
        st.telephone_event_pt = telephone_event_payload_type;
    }

    /// Calls `listener` with each key pressed (`onDtmf`).
    pub fn on_dtmf(&self, listener: impl Fn(char) + Send + Sync + 'static) {
        self.inner.state().dtmf_listeners.push(Arc::new(listener));
    }

    /// Ends the audio being played (`stopPlayback`): the barge-in.
    pub fn stop_playback(&self) {
        self.inner.stop_playback();
    }

    /// A weak handle, for a listener to stop this session's playback with.
    #[cfg(test)]
    fn handle(&self) -> RtpHandle {
        RtpHandle(Arc::downgrade(&self.inner))
    }

    /// Plays `pcm16` (8 kHz mono) in 20 ms frames, one every
    /// `frame_interval_ms` (20 when unset), until it ends or playback is
    /// stopped (`streamPcm16Audio`). Returns at once when the session has no
    /// socket or no remote yet.
    pub async fn stream_pcm16_audio(
        &self,
        pcm16: &[i16],
        frame_interval_ms: Option<f64>,
    ) -> Result<(), GatewayError> {
        let codec = {
            let mut st = self.inner.state();
            if st.socket.is_none() || st.is_closed || st.remote_ip.is_empty() || st.remote_port == 0
            {
                return Ok(());
            }
            if st.remote_port > 65_535 {
                return Err(bad_port(st.remote_port));
            }
            st.playback_stopped = false;
            st.codec
        };
        let encoded = if codec == NegotiatedCodec::Pcma {
            encode_alaw(pcm16)
        } else {
            encode_mulaw(pcm16)
        };
        let silence = if codec == NegotiatedCodec::Pcma {
            0xd5
        } else {
            0xff
        };
        let interval = Duration::from_millis(js::timer_delay_ms(
            frame_interval_ms.unwrap_or(RTP_FRAME_INTERVAL_MS),
        ));

        let mut stop = self.inner.stop_signal.subscribe();
        let mut on_hold = self.inner.is_on_hold.subscribe();
        let mut ticker = tokio::time::interval_at(Instant::now() + interval, interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut offset = 0;
        let mut first_frame = true;

        loop {
            if self.should_stop() || offset >= encoded.len() {
                return Ok(());
            }
            if *on_hold.borrow_and_update() {
                // What is played goes on where it was once the other end takes the call back.
                let is_over = tokio::select! {
                    changed = on_hold.changed() => changed.is_err(),
                    changed = stop.changed() => changed.is_err(),
                };
                if is_over {
                    return Ok(());
                }
                continue;
            }
            let end = (offset + RTP_SAMPLES_PER_FRAME).min(encoded.len());
            let mut payload = encoded[offset..end].to_vec();
            payload.resize(RTP_SAMPLES_PER_FRAME, silence);
            offset += RTP_SAMPLES_PER_FRAME;
            self.send_frame(&payload, first_frame);

            if first_frame {
                first_frame = false;
                if offset >= encoded.len() || self.should_stop() {
                    return Ok(());
                }
            }

            tokio::select! {
                _ = ticker.tick() => {}
                changed = stop.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                }
            }
        }
    }

    fn should_stop(&self) -> bool {
        let st = self.inner.state();
        st.playback_stopped || st.is_closed || st.socket.is_none()
    }

    fn send_frame(&self, payload: &[u8], marker: bool) {
        self.inner.send_payload(payload, None, marker, None);
    }

    /// Closes the socket and drops the listeners (`close`).
    pub fn close(&self) {
        self.inner.close();
    }
}

impl Drop for RtpSession {
    fn drop(&mut self) {
        self.inner.close();
    }
}

/// A weak handle to a session, which a listener may hold without keeping it open.
#[cfg(test)]
#[derive(Clone)]
struct RtpHandle(Weak<RtpInner>);

#[cfg(test)]
impl std::fmt::Debug for RtpHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RtpHandle").finish()
    }
}

#[cfg(test)]
impl RtpHandle {
    fn stop_playback(&self) {
        if let Some(inner) = self.0.upgrade() {
            inner.stop_playback();
        }
    }
}

/// Two sessions relaying to each other (`bridgeRtpSessions`); unbridged
/// when dropped.
pub struct RtpBridge {
    a: Weak<RtpInner>,
    b: Weak<RtpInner>,
    a_listener: u64,
    b_listener: u64,
}

impl std::fmt::Debug for RtpBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtpBridge").finish()
    }
}

impl RtpBridge {
    /// Stops relaying.
    pub fn unbridge(&self) {
        for (session, id) in [(&self.a, self.a_listener), (&self.b, self.b_listener)] {
            if let Some(inner) = session.upgrade() {
                inner
                    .state()
                    .raw_listeners
                    .retain(|(listener_id, _)| *listener_id != id);
            }
        }
    }
}

impl Drop for RtpBridge {
    fn drop(&mut self) {
        self.unbridge();
    }
}

/// Waits until neither end of a conversation was heard for `time`, while none of them holds it.
pub(crate) async fn nobody_speaks(one: &RtpSession, other: &RtpSession, time: Duration) {
    loop {
        let until = one.silent_since().max(other.silent_since()) + time;
        if until <= Instant::now() {
            return;
        }
        sleep_until(until).await;
    }
}

fn relay(src: Weak<RtpInner>, dst: Weak<RtpInner>) -> impl Fn(&IncomingRtpFrame) + Send + Sync {
    move |frame: &IncomingRtpFrame| {
        let (Some(src), Some(dst)) = (src.upgrade(), dst.upgrade()) else {
            return;
        };
        if let Some(src_dtmf_pt) = src.telephone_event_pt() {
            if u64::from(frame.payload_type) == src_dtmf_pt {
                if let Some(dst_dtmf_pt) = dst.telephone_event_pt() {
                    dst.send_payload(&frame.payload, Some(dst_dtmf_pt), frame.marker, Some(0));
                }
                return;
            }
        }
        if frame.payload_type != 0 && frame.payload_type != 8 {
            return;
        }
        let dst_pt = dst.codec_pt();
        let delta = |payload: &[u8]| u32::try_from(payload.len()).unwrap_or(u32::MAX);
        if frame.payload_type == dst_pt {
            dst.send_payload(
                &frame.payload,
                Some(u64::from(dst_pt)),
                frame.marker,
                Some(delta(&frame.payload)),
            );
            return;
        }
        // PCMU <-> PCMA between PBXs that chose different G.711 codecs.
        let pcm = if frame.payload_type == 8 {
            decode_alaw(&frame.payload)
        } else {
            decode_mulaw(&frame.payload)
        };
        let transcoded = if dst_pt == 8 {
            encode_alaw(&pcm)
        } else {
            encode_mulaw(&pcm)
        };
        dst.send_payload(
            &transcoded,
            Some(u64::from(dst_pt)),
            frame.marker,
            Some(delta(&transcoded)),
        );
    }
}

/// Relays G.711 audio both ways between two sessions, transcoding PCMU and
/// PCMA when the legs chose different ones, and RFC 4733 events across
/// (`bridgeRtpSessions`).
pub fn bridge_rtp_sessions(leg_a: &RtpSession, leg_b: &RtpSession) -> RtpBridge {
    let a = Arc::downgrade(&leg_a.inner);
    let b = Arc::downgrade(&leg_b.inner);
    let a_listener = leg_a.on_raw_frame(relay(a.clone(), b.clone()));
    let b_listener = leg_b.on_raw_frame(relay(b.clone(), a.clone()));
    RtpBridge {
        a,
        b,
        a_listener,
        b_listener,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::srtp::SrtpCryptoSuite;
    use std::sync::atomic::{AtomicUsize, Ordering};

    impl RtpSession {
        fn local_port(&self) -> u16 {
            self.inner.state().local_port
        }

        fn codec(&self) -> NegotiatedCodec {
            self.inner.state().codec
        }

        fn codec_payload_type(&self) -> u8 {
            self.inner.codec_pt()
        }

        fn telephone_event_payload_type(&self) -> Option<u64> {
            self.inner.telephone_event_pt()
        }

        fn remove_raw_listener(&self, id: u64) {
            self.inner
                .state()
                .raw_listeners
                .retain(|(listener_id, _)| *listener_id != id);
        }

        /// Encrypts what the session sends with `send` and decrypts what it
        /// receives with `receive` (`configureSrtp`).
        fn configure_srtp(&self, send: SrtpContext, receive: SrtpContext) {
            let mut st = self.inner.state();
            st.srtp_send = Some(send);
            st.srtp_receive = Some(receive);
        }

        fn is_srtp_active(&self) -> bool {
            let st = self.inner.state();
            st.srtp_send.is_some() && st.srtp_receive.is_some()
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test(start_paused = true)]
    async fn nobody_speaks_once_both_ends_are_silent_and_none_of_them_holds_the_call() {
        let minutes = |minutes: u64| Duration::from_secs(60 * minutes);
        let (one, other) = (RtpSession::new(), RtpSession::new());
        let begins = Instant::now();
        let silence = nobody_speaks(&one, &other, minutes(5));
        tokio::join!(silence, async {
            tokio::time::sleep(minutes(3)).await;
            other.inner.state().sounded_at = Instant::now();
        });
        assert_eq!(begins.elapsed().as_secs(), 8 * 60);

        one.inner.is_on_hold.send_replace(true);
        let silence = nobody_speaks(&one, &other, minutes(5));
        assert!(tokio::time::timeout(minutes(60), silence).await.is_err());
    }

    #[tokio::test]
    async fn rtp_session_accessors_port_alignment_playback_and_close_paths() -> TestResult {
        let session = RtpSession::default();
        assert!(format!("{session:?}").contains("RtpSession"));
        assert!(!session.is_srtp_active());
        assert_eq!(session.codec(), NegotiatedCodec::Pcmu);
        assert_eq!(session.codec_payload_type(), 0);
        assert_eq!(session.telephone_event_payload_type(), Some(101));

        // Play before open/remote is configured is a clean no-op.
        session
            .stream_pcm16_audio(&[100_i16; 160], Some(1.0))
            .await?;

        // Odd min_port rounds up to even port; also verify port range works.
        let port = session
            .open("127.0.0.1", Some(41_001.0), Some(41_200.0))
            .await?;
        assert_eq!(session.local_port(), port);
        assert_eq!(port % 2, 0);

        // Register & remove raw listener.
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let id = session.on_raw_frame(move |_| {
            hits_clone.fetch_add(1, Ordering::SeqCst);
        });
        session.remove_raw_listener(id);

        // Configure invalid remote port (> 65535) errors on stream_pcm16_audio.
        let sink = UdpSocket::bind("127.0.0.1:0").await?;
        let sink_port = sink.local_addr()?.port();
        session
            .configure_remote("127.0.0.1", 70_000, NegotiatedCodec::Pcma, 8, Some(101))
            .await;
        assert!(session
            .stream_pcm16_audio(&[100_i16; 160], Some(1.0))
            .await
            .is_err());

        // Configure PCMA and play two frames, stopping playback via RtpHandle.
        session
            .configure_remote(
                "127.0.0.1",
                u64::from(sink_port),
                NegotiatedCodec::Pcma,
                8,
                None,
            )
            .await;
        assert_eq!(session.codec(), NegotiatedCodec::Pcma);
        assert_eq!(session.codec_payload_type(), 8);
        assert_eq!(session.telephone_event_payload_type(), None);
        let handle = session.handle();
        assert!(format!("{handle:?}").contains("RtpHandle"));
        session
            .stream_pcm16_audio(&[500_i16; 160], Some(1.0))
            .await?;
        let mut recv_buf = [0_u8; 512];
        let (n, _) =
            tokio::time::timeout(Duration::from_secs(2), sink.recv_from(&mut recv_buf)).await??;
        assert!(n >= 12 + 160);
        assert_eq!(recv_buf[1] & 0x7f, 8);
        handle.stop_playback();

        // Opening an already-closed session returns an error.
        session.close();
        assert!(session.open("127.0.0.1", None, None).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn bridge_transcodes_pcmu_pcma_and_forwards_rfc4733_dtmf() -> TestResult {
        // Leg A uses PCMU (PT 0, DTMF PT 101); Leg B uses PCMA (PT 8, DTMF PT 102).
        let leg_a = RtpSession::new();
        let leg_b = RtpSession::new();
        let port_a = leg_a.open("127.0.0.1", None, None).await?;
        let port_b = leg_b.open("127.0.0.1", None, None).await?;

        let peer_a = UdpSocket::bind("127.0.0.1:0").await?;
        let peer_b = UdpSocket::bind("127.0.0.1:0").await?;
        let peer_a_port = peer_a.local_addr()?.port();
        let peer_b_port = peer_b.local_addr()?.port();

        leg_a
            .configure_remote(
                "127.0.0.1",
                u64::from(peer_a_port),
                NegotiatedCodec::Pcmu,
                0,
                Some(101),
            )
            .await;
        leg_b
            .configure_remote(
                "127.0.0.1",
                u64::from(peer_b_port),
                NegotiatedCodec::Pcma,
                8,
                Some(102),
            )
            .await;

        let bridge = bridge_rtp_sessions(&leg_a, &leg_b);
        assert!(format!("{bridge:?}").contains("RtpBridge"));

        // Send PCMU audio from peer A -> leg A -> transcoded PCMA -> peer B.
        let mut rtp_pcmu = vec![0x80, 0x00, 0, 1, 0, 0, 0, 160, 0, 0, 0, 1];
        rtp_pcmu.extend_from_slice(&encode_mulaw(&[1000_i16; 160]));
        peer_a.send_to(&rtp_pcmu, ("127.0.0.1", port_a)).await?;
        let mut buf = [0_u8; 512];
        let (n, _) =
            tokio::time::timeout(Duration::from_secs(2), peer_b.recv_from(&mut buf)).await??;
        assert_eq!(buf[1] & 0x7f, 8, "PCMU must transcode to PCMA on leg B");
        assert_eq!(n, 12 + 160);

        // Send PCMA audio from peer B -> leg B -> transcoded PCMU -> peer A.
        let mut rtp_pcma = vec![0x80, 0x08, 0, 2, 0, 0, 1, 64, 0, 0, 0, 2];
        rtp_pcma.extend_from_slice(&encode_alaw(&[1000_i16; 160]));
        peer_b.send_to(&rtp_pcma, ("127.0.0.1", port_b)).await?;
        let (n, _) =
            tokio::time::timeout(Duration::from_secs(2), peer_a.recv_from(&mut buf)).await??;
        assert_eq!(buf[1] & 0x7f, 0, "PCMA must transcode to PCMU on leg A");
        assert_eq!(n, 12 + 160);

        // Send RFC 4733 DTMF (PT 101) from peer A -> remapped to PT 102 on peer B.
        let dtmf_pkt = vec![
            0x80, 101, 0, 3, 0, 0, 2, 0, 0, 0, 0, 1, 0x01, 0x8a, 0x00, 0xa0,
        ];
        peer_a.send_to(&dtmf_pkt, ("127.0.0.1", port_a)).await?;
        let (n, _) =
            tokio::time::timeout(Duration::from_secs(2), peer_b.recv_from(&mut buf)).await??;
        assert_eq!(buf[1] & 0x7f, 102, "RFC 4733 PT must remap to dst PT");
        assert_eq!(&buf[12..n], &[0x01, 0x8a, 0x00, 0xa0]);

        // Non-G.711 unknown payload type (e.g. PT 96) is dropped without forwarding.
        let unknown_pkt = vec![0x80, 96, 0, 4, 0, 0, 2, 160, 0, 0, 0, 1, 1, 2, 3, 4];
        peer_a.send_to(&unknown_pkt, ("127.0.0.1", port_a)).await?;
        assert!(
            tokio::time::timeout(Duration::from_millis(60), peer_b.recv_from(&mut buf))
                .await
                .is_err()
        );

        // Direct send_payload & unbridge.
        leg_a.send_payload(&[0xff; 160], None, true, None);
        bridge.unbridge();
        Ok(())
    }

    #[tokio::test]
    async fn rtp_srtp_roundtrip_drops_tampered_packets_and_exhausted_range_errors() -> TestResult {
        // 1. Exhausted explicit RTP port range returns Err instead of escaping to ephemeral port 0.
        let mut occupied = None;
        for candidate in (42_000_u16..43_000_u16).step_by(2) {
            if let Ok(sock) = UdpSocket::bind(("127.0.0.1", candidate)).await {
                occupied = Some((candidate, sock));
                break;
            }
        }
        let (busy_even, guard) = occupied.ok_or("could not find an even port to occupy")?;
        let exhausted = RtpSession::new();
        assert!(
            exhausted
                .open(
                    "127.0.0.1",
                    Some(f64::from(busy_even)),
                    Some(f64::from(busy_even)),
                )
                .await
                .is_err(),
            "exhausted configured RTP port range must return an error"
        );
        // A call to a person takes any other port when its time is up, and the one of the range
        // when that gets free first.
        let busy = Some(f64::from(busy_even));
        let soon = Duration::from_millis(20);
        let silent = RtpSession::new();
        let port = silent.open_in_time("127.0.0.1", busy, busy, soon).await?;
        assert_ne!(port, busy_even);
        silent.close();
        let waiting = RtpSession::new();
        let later = Duration::from_secs(30);
        let (port, ()) = tokio::join!(
            waiting.open_in_time("127.0.0.1", busy, busy, later),
            async {
                tokio::time::sleep(soon).await;
                drop(guard);
            }
        );
        assert_eq!(port?, busy_even);
        // Single odd port has no even port in range -> error as well.
        assert!(exhausted
            .open(
                "127.0.0.1",
                Some(f64::from(busy_even + 1)),
                Some(f64::from(busy_even + 1)),
            )
            .await
            .is_err());

        // 2. Unresolvable remote hostname returns None from resolve_ipv4 and streams cleanly as no-op.
        assert!(resolve_ipv4("nonexistent.invalid", 12345).await.is_none());
        let unresolvable = RtpSession::new();
        let _ = unresolvable.open("127.0.0.1", None, None).await?;
        unresolvable
            .configure_remote(
                "nonexistent.invalid",
                12345,
                NegotiatedCodec::Pcmu,
                0,
                Some(101),
            )
            .await;
        unresolvable
            .stream_pcm16_audio(&[100_i16; 160], Some(1.0))
            .await?;
        unresolvable.close();

        // 3. SRTP encrypt/decrypt roundtrip and auth-tag mismatch drop.
        let key_a = [0x11_u8; 16];
        let salt_a = [0x22_u8; 14];
        let key_b = [0x33_u8; 16];
        let salt_b = [0x44_u8; 14];

        let sender = RtpSession::new();
        let receiver = RtpSession::new();
        let sender_port = sender.open("127.0.0.1", None, None).await?;
        let receiver_port = receiver.open("127.0.0.1", None, None).await?;

        sender.configure_srtp(
            SrtpContext::new(SrtpCryptoSuite::AesCm128HmacSha1_80, &key_a, &salt_a, None)?,
            SrtpContext::new(SrtpCryptoSuite::AesCm128HmacSha1_80, &key_b, &salt_b, None)?,
        );
        receiver.configure_srtp(
            SrtpContext::new(SrtpCryptoSuite::AesCm128HmacSha1_80, &key_b, &salt_b, None)?,
            SrtpContext::new(SrtpCryptoSuite::AesCm128HmacSha1_80, &key_a, &salt_a, None)?,
        );
        assert!(sender.is_srtp_active());
        assert!(receiver.is_srtp_active());

        for (session, port) in [(&sender, receiver_port), (&receiver, sender_port)] {
            session
                .configure_remote(
                    "127.0.0.1",
                    u64::from(port),
                    NegotiatedCodec::Pcmu,
                    0,
                    Some(101),
                )
                .await;
        }

        let valid_frames = Arc::new(AtomicUsize::new(0));
        let valid_frames_c = Arc::clone(&valid_frames);
        let _id = receiver.on_raw_frame(move |_| {
            valid_frames_c.fetch_add(1, Ordering::SeqCst);
        });

        // Valid SRTP packet decrypts and reaches the raw frame listener.
        sender.send_payload(&[0x7f; 160], Some(0), true, Some(160));
        for _ in 0..40 {
            if valid_frames.load(Ordering::SeqCst) >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(valid_frames.load(Ordering::SeqCst), 1);

        // Tampered SRTP packet (wrong auth tag) is dropped silently without firing listener.
        let rogue = UdpSocket::bind("127.0.0.1:0").await?;
        let mut forged = vec![0x80, 0x00, 0, 99, 0, 0, 1, 64, 0, 0, 0, 9];
        forged.extend_from_slice(&[0xaa; 170]);
        rogue.send_to(&forged, ("127.0.0.1", receiver_port)).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            valid_frames.load(Ordering::SeqCst),
            1,
            "tampered SRTP packet with invalid auth tag must be dropped"
        );

        sender.close();
        receiver.close();
        Ok(())
    }

    /// What the log says.
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<String>>>);

    impl tracing::Subscriber for Log {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            metadata.target().starts_with("ou_sip_gateway")
        }

        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            event.record(
                &mut |_: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                    lock(&self.0).push(format!("{value:?}"));
                },
            );
        }

        fn enter(&self, _: &tracing::span::Id) {}

        fn exit(&self, _: &tracing::span::Id) {}
    }

    #[tokio::test]
    async fn sound_of_somebody_else_is_in_the_log_once() -> TestResult {
        let log = Log::default();
        let _log = tracing::subscriber::set_default(log.clone());
        let rtp = RtpSession::new();
        let port = rtp.open("127.0.0.1", None, None).await?;
        rtp.belongs_to("page@example.com", None);
        let (hears, mut heard) = tokio::sync::mpsc::unbounded_channel();
        rtp.on_raw_frame(move |frame| {
            let _ = hears.send(frame.payload.clone());
        });
        let phone = UdpSocket::bind("127.0.0.1:0").await?;
        let other = UdpSocket::bind("127.0.0.1:0").await?;
        let (phone_is_at, other_is_at) = (phone.local_addr()?, other.local_addr()?);
        rtp.configure_remote(
            "127.0.0.1",
            u64::from(phone_is_at.port()),
            NegotiatedCodec::Pcmu,
            0,
            Some(101),
        )
        .await;
        for (socket, sound) in [(&phone, 1), (&other, 2), (&other, 3), (&phone, 4)] {
            let packet = encode_rtp_packet(0, true, 1, 160, 7, &[sound]);
            socket.send_to(&packet, ("127.0.0.1", port)).await?;
        }
        assert_eq!(heard.recv().await, Some(vec![1]));
        assert_eq!(heard.recv().await, Some(vec![4]));
        assert_eq!(
            *lock(&log.0),
            [format!(
                "Call page@example.com: sound from {other_is_at} is dropped. The telephone system said that it comes from {phone_is_at}"
            )]
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn the_time_for_a_key_begins_anew_after_a_hold_which_has_a_limit() {
        let rtp = RtpSession::new();
        let start = Instant::now();
        let seconds = Duration::from_secs;
        let (listened, held, ()) = tokio::join!(
            async {
                rtp.listens_for(seconds(8)).await;
                start.elapsed()
            },
            async {
                rtp.is_held_for(seconds(120)).await;
                start.elapsed()
            },
            async {
                for (time, is_on_hold) in [(5, true), (60, false), (10, true)] {
                    tokio::time::sleep(seconds(time)).await;
                    rtp.inner.is_on_hold.send_replace(is_on_hold);
                }
            }
        );
        assert_eq!(listened, seconds(5 + 60 + 8));
        assert_eq!(held, seconds(5 + 60 + 10 + 120));
    }
}
