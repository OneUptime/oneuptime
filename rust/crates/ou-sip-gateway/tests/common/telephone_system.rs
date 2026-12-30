//! A small telephone system for the tests, over UDP, TCP and TLS. It takes the calls the gateway
//! places and brings it callers, as RFC 3261 wants it, and it can lose, repeat and hold back
//! messages in both directions. What it asks for inside a call goes to the gateway's Contact, by
//! way of the proxies of the call.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{split, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, WriteHalf};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout, Instant};

use ou_http_kit::testing::TestCa;
use ou_sip_gateway::rtp::{encode_rfc4733_event_packet, encode_rtp_packet, Rfc4733Event};
use ou_sip_gateway::sdp::{build_sdp_offer, parse_sdp_answer, SdpOfferInput};
use ou_sip_gateway::sip_message::{
    extract_sip_stream_messages, parse_cseq_header, parse_sip_message, serialize_sip_request,
    SipMessage,
};
use ou_sip_gateway::transport::{SipEndpointConfig, SipTransportKind};
use ou_sip_gateway::SipTimers;

use super::{eventually, lock, reply, udp, TestError, TestResult};

/// Short times, for both sides.
pub const TIMERS: SipTimers = SipTimers {
    sends_again_after: Duration::from_millis(50),
    longest_pause: Duration::from_millis(200),
    waits_for: Duration::from_millis(1500),
    keeps_open_every: Duration::from_millis(100),
    silent_for: Duration::from_secs(5 * 60),
};

/// Which way a message goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    FromGateway,
    ToGateway,
}

/// What becomes of a message on its way.
#[derive(Debug, Clone, Copy)]
pub enum Fate {
    Lost,
    Twice,
    Late(Duration),
}

/// What the phone does that is called.
#[derive(Debug, Clone, Copy)]
pub enum Phone {
    PicksUp,
    /// A second phone of the same number is picked up as well.
    PicksUpTwice,
    Rings,
    /// It is picked up so long after the gateway took the call back.
    PicksUpWhenTakenBack(Duration),
    Refuses(u16, &'static str),
    /// The telephone system says nothing at all.
    IsNotThere,
}

/// What hears and speaks for somebody in a call.
pub struct Telephone {
    socket: Arc<UdpSocket>,
    /// The first byte of the sound of each packet it heard.
    heard: Arc<Mutex<Vec<u8>>>,
    /// How many keys were pressed on it.
    pressed: AtomicU32,
    task: JoinHandle<()>,
}

impl Drop for Telephone {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Telephone {
    pub async fn new() -> Result<Self, TestError> {
        let socket = udp().await?;
        let heard = Arc::<Mutex<Vec<u8>>>::default();
        let (ear, hears) = (Arc::clone(&socket), Arc::clone(&heard));
        let task = tokio::spawn(async move {
            let mut buf = [0_u8; 2048];
            while let Ok((len, _)) = ear.recv_from(&mut buf).await {
                if let Some(sound) = buf[..len].get(12) {
                    lock(&hears).push(*sound);
                }
            }
        });
        Ok(Self {
            socket,
            heard,
            pressed: AtomicU32::new(0),
            task,
        })
    }

    /// What it says of its sound (SDP), and which way that goes: `sendrecv`, or on hold.
    pub fn describes(&self, direction: &str) -> String {
        build_sdp_offer(&SdpOfferInput {
            local_ip: "127.0.0.1".to_string(),
            local_rtp_port: self.socket.local_addr().map_or(0, |address| address.port()),
            ..SdpOfferInput::default()
        })
        .replace("sendrecv", direction)
    }

    /// Whether sound comes.
    pub async fn hears(&self) -> bool {
        let before = lock(&self.heard).len();
        eventually(Duration::from_secs(5), || {
            lock(&self.heard).len() > before + 5
        })
        .await
    }

    /// Whether no sound comes, once what was on the way is there.
    pub async fn hears_nothing(&self) -> bool {
        sleep(Duration::from_millis(50)).await;
        let before = lock(&self.heard).len();
        sleep(Duration::from_millis(150)).await;
        lock(&self.heard).len() == before
    }

    /// Says `sound` to the gateway's port `to`, once.
    pub async fn says(&self, sound: u8, to: &str) -> TestResult {
        let packet = encode_rtp_packet(0, true, 1, 160, 0xdead_beef, &[sound; 160]);
        self.socket.send_to(&packet, to).await?;
        Ok(())
    }

    pub async fn presses(&self, key: &str, to: &str) -> TestResult {
        let presses = self.pressed.fetch_add(1, Ordering::Relaxed);
        let packet = encode_rfc4733_event_packet(&Rfc4733Event {
            payload_type: 101,
            digit: key,
            end_of_event: true,
            volume: None,
            duration: None,
            sequence_number: 2,
            timestamp: 320 * (presses + 1),
            ssrc: 0xdead_beef,
        })?;
        self.socket.send_to(&packet, to).await?;
        Ok(())
    }

    /// Whether `other` hears it say `sound` to the gateway's port `to`.
    pub async fn is_heard_by(&self, other: &Self, sound: u8, to: &str) -> Result<bool, TestError> {
        for _ in 0..100 {
            self.says(sound, to).await?;
            if eventually(Duration::from_millis(20), || {
                lock(&other.heard).contains(&sound)
            })
            .await
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// How many packets of sound it heard.
    pub fn packets(&self) -> usize {
        lock(&self.heard).len()
    }

    pub fn has_heard_something(&self) -> bool {
        !lock(&self.heard).is_empty()
    }

    pub fn has_heard(&self, sound: u8) -> bool {
        lock(&self.heard).contains(&sound)
    }
}

/// A message that went by, lost or not. Its kind is `INVITE`, or `200 INVITE` for an answer.
#[derive(Debug, Clone)]
struct Passed {
    way: Way,
    kind: String,
    message: SipMessage,
}

pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

#[derive(Clone)]
enum Peer {
    Udp(SocketAddr),
    /// A connection to the gateway at this address.
    Stream(
        SocketAddr,
        Arc<tokio::sync::Mutex<WriteHalf<Box<dyn Stream>>>>,
    ),
}

impl Peer {
    async fn close(&self) {
        if let Self::Stream(_, writer) = self {
            let _ = writer.lock().await.shutdown().await;
        }
    }
}

/// A call the gateway placed, or was brought.
struct PhoneCall {
    peer: Peer,
    /// The call's From and To, when the telephone system asks for something in it, and whom it
    /// asks: the gateway's Contact.
    own: String,
    other: String,
    target: String,
    /// The proxies between the two, the nearest first.
    routes: Vec<String>,
    /// Where the gateway hears.
    media: Option<String>,
    /// Its last INVITE.
    invite: SipMessage,
    /// What the confirmation of the next INVITE says of the sound.
    confirms_with: Option<String>,
    /// What each request was answered last, by its method and branch.
    answers: HashMap<String, Vec<u8>>,
    /// The branch and the final answer of each INVITE, by its number.
    ended: HashMap<u64, (String, u16)>,
    /// The numbers of the INVITEs whose final answer the gateway confirmed.
    confirmed: HashSet<u64>,
    /// The number of the telephone system's last request, and what each was answered.
    asked: u64,
    answered: HashMap<u64, SipMessage>,
}

struct Inner {
    phone: Phone,
    /// The password calls and registrations need, when they need one.
    wants_password: bool,
    transport: SipTransportKind,
    address: SocketAddr,
    /// Where it says that it is, instead of its address.
    contact: Mutex<Option<SocketAddr>>,
    /// Whether it opens a connection for each thing it asks for.
    opens_connections: AtomicBool,
    /// How long nothing may come by a connection before it closes that.
    closes_after: Mutex<Option<Duration>>,
    /// What it says of the sound of a phone that is picked up, instead of what holds.
    answers_with: Mutex<Option<String>>,
    /// What its confirmation of a call it brings says of the sound.
    confirms_with: Mutex<Option<String>>,
    /// Who signed its certificate.
    authority: Option<TestCa>,
    socket: Option<Arc<UdpSocket>>,
    /// That of whoever is called, and of callers who bring none.
    telephone: Telephone,
    fates: Mutex<Vec<(Way, &'static str, usize, Fate)>>,
    passed: Mutex<Vec<Passed>>,
    calls: Mutex<HashMap<String, PhoneCall>>,
}

pub struct TelephoneSystem {
    inner: Arc<Inner>,
    task: JoinHandle<()>,
}

impl Drop for TelephoneSystem {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The branch of a message's Via.
pub fn branch(message: &SipMessage) -> &str {
    let via = message.header("via").unwrap_or_default();
    let start = via.find("branch=").map_or(via.len(), |at| at + 7);
    via[start..].split(';').next().unwrap_or_default()
}

fn kind_of(message: &SipMessage) -> String {
    if message.is_response {
        let (_, method) = parse_cseq_header(message.header("cseq")).unwrap_or_default();
        format!("{} {method}", message.code())
    } else {
        message.method.clone().unwrap_or_default()
    }
}

fn number_of(message: &SipMessage) -> u64 {
    parse_cseq_header(message.header("cseq")).map_or(0, |(number, _)| number)
}

fn call_id(message: &SipMessage) -> String {
    message.header("call-id").unwrap_or_default().to_string()
}

/// The URI a Contact names.
fn uri_of(contact: &str) -> String {
    contact.trim_matches(['<', '>']).to_string()
}

/// The address in a URI, in a Via or in a Route, when it names one with its port.
pub fn address_in(text: &str) -> Option<SocketAddr> {
    let address = text.rsplit(['@', ' ']).next()?;
    let address = address.trim_start_matches('<').trim_start_matches("sip:");
    address.split([';', '>']).next()?.parse().ok()
}

/// Where the sender of a description wants to hear.
fn media_of(message: &SipMessage) -> Option<String> {
    let sound = parse_sdp_answer(&message.body).ok()?;
    Some(format!("{}:{}", sound.remote_ip, sound.remote_rtp_port))
}

impl PhoneCall {
    fn new(peer: &Peer, invite: &SipMessage) -> Self {
        Self {
            peer: peer.clone(),
            own: String::new(),
            other: String::new(),
            target: String::new(),
            routes: Vec::new(),
            media: None,
            invite: invite.clone(),
            confirms_with: None,
            answers: HashMap::new(),
            ended: HashMap::new(),
            confirmed: HashSet::new(),
            asked: 0,
            answered: HashMap::new(),
        }
    }
}

impl TelephoneSystem {
    pub async fn over_udp(phone: Phone) -> Result<Self, TestError> {
        Self::start(SipTransportKind::Udp, phone, false).await
    }

    pub async fn over_tcp(phone: Phone) -> Result<Self, TestError> {
        Self::start(SipTransportKind::Tcp, phone, false).await
    }

    pub async fn over_tls(phone: Phone) -> Result<Self, TestError> {
        Self::start(SipTransportKind::Tls, phone, false).await
    }

    pub async fn start(
        transport: SipTransportKind,
        phone: Phone,
        wants_password: bool,
    ) -> Result<Self, TestError> {
        let (mut socket, mut listener) = (None, None);
        let address = if transport == SipTransportKind::Udp {
            let bound = udp().await?;
            let address = bound.local_addr()?;
            socket = Some(bound);
            address
        } else {
            let bound = TcpListener::bind("127.0.0.1:0").await?;
            let address = bound.local_addr()?;
            listener = Some(bound);
            address
        };
        let (mut authority, mut acceptor) = (None, None);
        if transport == SipTransportKind::Tls {
            let ca = TestCa::new("Telephone system CA")?;
            let config = Arc::new(ca.server_config(&["127.0.0.1"])?);
            acceptor = Some(tokio_rustls::TlsAcceptor::from(config));
            authority = Some(ca);
        }
        let inner = Arc::new(Inner {
            phone,
            wants_password,
            transport,
            address,
            contact: Mutex::default(),
            opens_connections: AtomicBool::default(),
            closes_after: Mutex::default(),
            answers_with: Mutex::default(),
            confirms_with: Mutex::default(),
            authority,
            socket: socket.clone(),
            telephone: Telephone::new().await?,
            fates: Mutex::default(),
            passed: Mutex::default(),
            calls: Mutex::default(),
        });
        let system = Arc::clone(&inner);
        let task = tokio::spawn(async move {
            if let Some(socket) = socket {
                let mut buf = vec![0_u8; 65_536];
                while let Ok((len, from)) = socket.recv_from(&mut buf).await {
                    if let Ok(message) = parse_sip_message(&buf[..len]) {
                        system.receive(message, Peer::Udp(from)).await;
                    }
                }
            }
            if let Some(listener) = listener {
                while let Ok((stream, from)) = listener.accept().await {
                    let stream: Box<dyn Stream> = match &acceptor {
                        Some(acceptor) => match acceptor.accept(stream).await {
                            Ok(stream) => Box::new(stream),
                            Err(_) => continue,
                        },
                        None => Box::new(stream),
                    };
                    system.reads(stream, from);
                }
            }
        });
        Ok(Self { inner, task })
    }

    /// This telephone system, for the gateway to place its calls with.
    pub fn endpoint(&self) -> SipEndpointConfig {
        SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(self.inner.address.port()),
            transport: self.inner.transport,
            username: Some("oneuptime".to_string()),
            password: Some("trunk-password".to_string()),
            custom_ca_pem: self.inner.authority.as_ref().map(TestCa::pem),
            timers: TIMERS,
            ..SipEndpointConfig::default()
        }
    }

    pub fn address(&self) -> SocketAddr {
        self.inner.address
    }

    /// It says from now on that it is at `address`.
    pub fn names(&self, address: SocketAddr) {
        *lock(&self.inner.contact) = Some(address);
    }

    /// It opens a connection from now on for each thing it asks for.
    pub fn opens_connections(&self) {
        self.inner.opens_connections.store(true, Ordering::SeqCst);
    }

    /// It closes a connection from now on by which nothing comes for `time`.
    pub fn closes_unused(&self, time: Duration) {
        *lock(&self.inner.closes_after) = Some(time);
    }

    /// The connection breaks by which the gateway placed the call `of`, or the one there is.
    pub async fn breaks_off(&self, of: Option<&str>) {
        let peers: Vec<Peer> = lock(&self.inner.calls)
            .iter()
            .filter(|(id, _)| of.is_none_or(|of| of == *id))
            .map(|(_, call)| call.peer.clone())
            .collect();
        for peer in &peers {
            peer.close().await;
        }
    }

    /// A phone that is picked up says `sound` of its own from now on.
    pub fn answers_with(&self, sound: &str) {
        *lock(&self.inner.answers_with) = Some(sound.to_string());
    }

    /// The calls it brings from now on are confirmed with `sound`.
    pub fn confirms_with(&self, sound: &str) {
        *lock(&self.inner.confirms_with) = Some(sound.to_string());
    }

    /// The next `times` messages of a kind have this fate.
    pub fn next(&self, times: usize, kind: &'static str, way: Way, fate: Fate) {
        lock(&self.inner.fates).push((way, kind, times, fate));
    }

    /// The messages of a kind that were sent, those that were lost too.
    pub fn seen(&self, way: Way, kind: &str) -> Vec<SipMessage> {
        lock(&self.inner.passed)
            .iter()
            .filter(|passed| passed.way == way && passed.kind == kind)
            .map(|passed| passed.message.clone())
            .collect()
    }

    /// The kinds of the messages the gateway sent and was sent, in their order.
    pub fn all(&self) -> Vec<(Way, String)> {
        lock(&self.inner.passed)
            .iter()
            .map(|passed| (passed.way, passed.kind.clone()))
            .collect()
    }

    /// Waits until the gateway has sent at least `times` messages of a kind, and returns them.
    pub async fn hears(&self, times: usize, kind: &str) -> Result<Vec<SipMessage>, TestError> {
        let heard = || self.seen(Way::FromGateway, kind);
        if eventually(Duration::from_secs(10), || heard().len() >= times).await {
            return Ok(heard());
        }
        Err(format!("{kind} came {} times: {:?}", heard().len(), self.all()).into())
    }

    /// The phone hangs up: whether the gateway answered that.
    pub async fn hang_up(&self) -> bool {
        self.inner.ask("BYE", None, None).await.is_some()
    }

    /// The caller of `call_id` hangs up: whether the gateway answered that.
    pub async fn caller_hangs_up(&self, call_id: &str) -> bool {
        self.inner.ask("BYE", Some(call_id), None).await.is_some()
    }

    /// Asks the gateway for something inside the call `of`, or the one there is: its answer.
    pub async fn asks(
        &self,
        method: &str,
        of: Option<&str>,
        body: Option<&str>,
    ) -> Result<SipMessage, TestError> {
        let answer = self.inner.ask(method, of, body).await;
        answer.ok_or_else(|| format!("{method} was not answered: {:?}", self.all()).into())
    }

    /// Asks the gateway to describe its sound, and confirms that with `answer`.
    pub async fn asks_for_the_sound(
        &self,
        of: Option<&str>,
        answer: &str,
    ) -> Result<SipMessage, TestError> {
        for (id, call) in lock(&self.inner.calls).iter_mut() {
            if of.is_none_or(|of| of == id) {
                call.confirms_with = Some(answer.to_string());
            }
        }
        self.asks("INVITE", of, None).await
    }

    /// The telephone of whoever is called.
    pub fn telephone(&self) -> &Telephone {
        &self.inner.telephone
    }

    /// Where the gateway hears in the call `of`, or the one there is.
    pub fn gateway_hears_at(&self, of: Option<&str>) -> Result<String, TestError> {
        lock(&self.inner.calls)
            .iter()
            .filter(|(id, _)| of.is_none_or(|of| of == *id))
            .find_map(|(_, call)| call.media.clone())
            .ok_or_else(|| "nobody is on the line".into())
    }

    /// Somebody calls the on-call number, which the gateway at `gateway` answers: its answer.
    pub async fn call(&self, gateway: SocketAddr, id: &str) -> Result<SipMessage, TestError> {
        let sound = self.inner.telephone.describes("sendrecv");
        self.call_with(gateway, id, Some(&sound)).await
    }

    /// The same with another description of the sound, or none.
    pub async fn call_with(
        &self,
        gateway: SocketAddr,
        id: &str,
        sound: Option<&str>,
    ) -> Result<SipMessage, TestError> {
        self.inner.call(gateway, id, sound).await?;
        let answer = || {
            let is_of_invite = |kind: &str| kind.ends_with(" INVITE") && !kind.starts_with('1');
            lock(&self.inner.passed)
                .iter()
                .filter(|passed| passed.way == Way::FromGateway && is_of_invite(&passed.kind))
                .find(|passed| call_id(&passed.message) == id)
                .map(|passed| passed.message.clone())
        };
        eventually(Duration::from_secs(10), || answer().is_some()).await;
        answer().ok_or_else(|| "the gateway did not take or refuse the call".into())
    }

    /// The gateway hears a moment of sound.
    pub async fn speak(&self) -> TestResult {
        let gateway = self.gateway_hears_at(None)?;
        self.telephone().says(0xff, &gateway).await
    }
}

impl Inner {
    /// Notes a message that goes by, and says what becomes of it.
    fn passes(&self, way: Way, message: &SipMessage) -> Option<Fate> {
        let kind = kind_of(message);
        let fate = lock(&self.fates)
            .iter_mut()
            .find(|(goes, of, times, _)| *goes == way && *of == kind && *times > 0)
            .map(|(_, _, times, fate)| {
                *times -= 1;
                *fate
            });
        lock(&self.passed).push(Passed {
            way,
            kind,
            message: message.clone(),
        });
        fate
    }

    /// Takes what comes by a connection to the gateway at `other`.
    fn reads(self: &Arc<Self>, stream: Box<dyn Stream>, other: SocketAddr) -> Peer {
        let (mut reader, writer) = split(stream);
        let connection = Peer::Stream(other, Arc::new(tokio::sync::Mutex::new(writer)));
        let (system, peer) = (Arc::clone(self), connection.clone());
        tokio::spawn(async move {
            let (mut buf, mut chunk) = (Vec::new(), vec![0_u8; 65_536]);
            loop {
                let unused_for = lock(&system.closes_after).unwrap_or(Duration::MAX);
                let Ok(Ok(len @ 1..)) = timeout(unused_for, reader.read(&mut chunk)).await else {
                    break;
                };
                buf.extend_from_slice(&chunk[..len]);
                let (messages, rest) = extract_sip_stream_messages(&buf);
                buf = rest;
                for message in messages {
                    system.receive(message, peer.clone()).await;
                }
            }
            peer.close().await;
        });
        connection
    }

    /// Whom a request to `target` by way of `routes` is sent to: over UDP the nearest station,
    /// else by the connection `peer` when it is one to there, or by a new one. Nobody, when the
    /// target is not reached that way.
    async fn towards(
        self: &Arc<Self>,
        target: &str,
        routes: &[String],
        peer: &Peer,
    ) -> Option<Peer> {
        let nearest = routes.first().map_or(target, String::as_str);
        let address = address_in(nearest)?;
        // Without a word it is UDP.
        let transport = nearest.split("transport=").nth(1).unwrap_or("udp");
        if !transport.starts_with(self.transport.param()) {
            return None;
        }
        match peer {
            Peer::Udp(_) => Some(Peer::Udp(address)),
            Peer::Stream(other, _)
                if *other == address && !self.opens_connections.load(Ordering::SeqCst) =>
            {
                Some(peer.clone())
            }
            Peer::Stream(..) => {
                let stream = TcpStream::connect(address).await.ok()?;
                Some(self.reads(Box::new(stream), address))
            }
        }
    }

    async fn receive(self: &Arc<Self>, message: SipMessage, peer: Peer) {
        match self.passes(Way::FromGateway, &message) {
            Some(Fate::Lost) => return,
            Some(Fate::Late(by)) => {
                let system = Arc::clone(self);
                tokio::spawn(async move {
                    sleep(by).await;
                    system.take(&message, &peer).await;
                });
                return;
            }
            Some(Fate::Twice) => self.take(&message, &peer).await,
            None => {}
        }
        self.take(&message, &peer).await;
    }

    async fn send(self: &Arc<Self>, peer: &Peer, bytes: &[u8]) {
        let Ok(message) = parse_sip_message(bytes) else {
            return;
        };
        match self.passes(Way::ToGateway, &message) {
            Some(Fate::Lost) => return,
            Some(Fate::Late(by)) => {
                let (system, peer, bytes) = (Arc::clone(self), peer.clone(), bytes.to_vec());
                tokio::spawn(async move {
                    sleep(by).await;
                    system.write(&peer, &bytes).await;
                });
                return;
            }
            Some(Fate::Twice) => self.write(peer, bytes).await,
            None => {}
        }
        self.write(peer, bytes).await;
    }

    async fn write(&self, peer: &Peer, bytes: &[u8]) {
        match (peer, &self.socket) {
            (Peer::Udp(address), Some(socket)) => {
                let _ = socket.send_to(bytes, address).await;
            }
            (Peer::Stream(_, writer), _) => {
                let mut writer = writer.lock().await;
                let _ = writer.write_all(bytes).await;
                let _ = writer.flush().await;
            }
            (Peer::Udp(_), None) => {}
        }
    }

    async fn take(self: &Arc<Self>, message: &SipMessage, peer: &Peer) {
        if matches!(self.phone, Phone::IsNotThere) {
            return;
        }
        let id = call_id(message);
        if message.is_response {
            self.hear_answer(message, peer).await;
            return;
        }
        let method = message.method.as_deref().unwrap_or_default();
        let again = lock(&self.calls)
            .get(&id)
            .and_then(|call| call.answers.get(&format!("{method} {}", branch(message))))
            .cloned();
        if let Some(answer) = again {
            self.send(peer, &answer).await;
            return;
        }
        match method {
            "INVITE" => self.ring(message, peer).await,
            "ACK" => {
                if let Some(call) = lock(&self.calls).get_mut(&id) {
                    let number = number_of(message);
                    // That of a refusal belongs to its INVITE, whose branch it has.
                    let is_heard = call
                        .ended
                        .get(&number)
                        .is_some_and(|(invite, status)| *status < 300 || invite == branch(message));
                    if is_heard {
                        call.confirmed.insert(number);
                    }
                }
            }
            "CANCEL" => {
                self.answer(message, peer, 200, "OK").await;
                let invite = lock(&self.calls)
                    .get(&id)
                    .filter(|call| !call.ended.contains_key(&number_of(message)))
                    .map(|call| call.invite.clone());
                match (invite, self.phone) {
                    (Some(invite), Phone::PicksUpWhenTakenBack(after)) => {
                        let (system, peer) = (Arc::clone(self), peer.clone());
                        tokio::spawn(async move {
                            sleep(after).await;
                            system.end_with(&invite, &peer, 200, "OK", "phone");
                        });
                    }
                    (Some(invite), _) => {
                        self.end_with(&invite, peer, 487, "Request Terminated", "phone");
                    }
                    (None, _) => {}
                }
            }
            _ => self.answer(message, peer, 200, "OK").await,
        }
    }

    async fn ring(self: &Arc<Self>, invite: &SipMessage, peer: &Peer) {
        lock(&self.calls)
            .entry(call_id(invite))
            .or_insert_with(|| {
                let header = |name: &str| invite.header(name).unwrap_or_default();
                PhoneCall {
                    own: format!("{};tag=phone", header("to")),
                    other: header("from").to_string(),
                    target: uri_of(header("contact")),
                    routes: invite.header_values("record-route").to_vec(),
                    media: media_of(invite),
                    ..PhoneCall::new(peer, invite)
                }
            })
            .invite
            .clone_from(invite);
        self.answer(invite, peer, 100, "Trying").await;
        if self.wants_password && invite.header("authorization").is_none() {
            self.end_with(invite, peer, 401, "Unauthorized", "phone");
            return;
        }
        self.answer(invite, peer, 180, "Ringing").await;
        match self.phone {
            Phone::Refuses(status, reason) => self.end_with(invite, peer, status, reason, "phone"),
            Phone::PicksUp => self.end_with(invite, peer, 200, "OK", "phone"),
            Phone::PicksUpTwice => {
                self.end_with(invite, peer, 200, "OK", "phone");
                let second = self.answer_to(invite, 200, "OK", "second-phone");
                self.send(peer, &second).await;
            }
            Phone::Rings | Phone::PicksUpWhenTakenBack(_) | Phone::IsNotThere => {}
        }
    }

    fn answer_to(&self, request: &SipMessage, status: u16, reason: &str, tag: &str) -> Vec<u8> {
        let mut to = request.header("to").unwrap_or_default().to_string();
        if !to.contains(";tag=") && status != 100 {
            to = format!("{to};tag={tag}");
        }
        let (contact, mut extra) = (self.contact(), Vec::new());
        let mut body = None;
        if (101..300).contains(&status) {
            extra.push(("Contact", contact.as_str()));
        }
        if status == 401 {
            extra.push((
                "WWW-Authenticate",
                r#"Digest realm="pbx.example.com", nonce="n0nce", qop="auth""#,
            ));
        }
        if status == 200 && request.method.as_deref() == Some("INVITE") {
            extra.push(("Content-Type", "application/sdp"));
            let own = lock(&self.answers_with).clone();
            body = Some(own.unwrap_or_else(|| self.telephone.describes("sendrecv")));
        }
        reply(request, status, reason, &to, &extra, body.as_deref())
    }

    async fn answer(
        self: &Arc<Self>,
        request: &SipMessage,
        peer: &Peer,
        status: u16,
        reason: &str,
    ) {
        let answer = self.answer_to(request, status, reason, "phone");
        self.keep(request, status, &answer);
        self.send(peer, &answer).await;
    }

    /// Keeps the answer for a request that comes again.
    fn keep(&self, request: &SipMessage, status: u16, answer: &[u8]) {
        if let Some(call) = lock(&self.calls).get_mut(&call_id(request)) {
            let key = format!("{} {}", kind_of(request), branch(request));
            call.answers.insert(key, answer.to_vec());
            if status >= 200 && request.method.as_deref() == Some("INVITE") {
                let ended = (branch(request).to_string(), status);
                call.ended.insert(number_of(request), ended);
            }
        }
    }

    /// Sends the final answer to an INVITE until the gateway confirms it.
    fn end_with(
        self: &Arc<Self>,
        invite: &SipMessage,
        peer: &Peer,
        status: u16,
        reason: &str,
        tag: &str,
    ) {
        let answer = self.answer_to(invite, status, reason, tag);
        self.keep(invite, status, &answer);
        let (system, invite, peer) = (Arc::clone(self), invite.clone(), peer.clone());
        tokio::spawn(async move {
            let is_confirmed = || {
                lock(&system.calls)
                    .get(&call_id(&invite))
                    .is_none_or(|call| call.confirmed.contains(&number_of(&invite)))
            };
            system.send_until(&peer, &answer, is_confirmed).await;
        });
    }

    async fn send_until(
        self: &Arc<Self>,
        peer: &Peer,
        bytes: &[u8],
        is_done: impl Fn() -> bool,
    ) -> bool {
        let (since, mut pause) = (Instant::now(), TIMERS.sends_again_after);
        while since.elapsed() < TIMERS.waits_for {
            self.send(peer, bytes).await;
            if eventually(pause, &is_done).await {
                return true;
            }
            pause = (pause * 2).min(TIMERS.longest_pause);
        }
        false
    }

    fn contact(&self) -> String {
        let address = lock(&self.contact).unwrap_or(self.address);
        match self.transport {
            SipTransportKind::Udp => format!("<sip:phone@{address}>"),
            other => format!("<sip:phone@{address};transport={}>", other.param()),
        }
    }

    /// What the gateway answered: marks the request as answered, and confirms a final answer to an
    /// INVITE each time it comes.
    async fn hear_answer(self: &Arc<Self>, answer: &SipMessage, peer: &Peer) {
        let (number, method) = parse_cseq_header(answer.header("cseq")).unwrap_or_default();
        let mut to = None;
        let ack = {
            let mut calls = lock(&self.calls);
            let Some(call) = calls.get_mut(&call_id(answer)) else {
                return;
            };
            call.answered.insert(number, answer.clone());
            if method != "INVITE" || answer.code() < 200 {
                return;
            }
            call.other = answer.header("to").unwrap_or_default().to_string();
            // A refusal is confirmed as a part of the INVITE.
            let mut own_branch = branch(&call.invite).to_string();
            let mut body = None;
            if answer.code() < 300 {
                body.clone_from(&call.confirms_with);
                own_branch.push_str("ack");
                call.target = uri_of(answer.header("contact").unwrap_or_default());
                if call.routes.is_empty() {
                    call.routes = answer.header_values("record-route").to_vec();
                    call.routes.reverse();
                }
                call.media = media_of(answer);
                to = Some((call.target.clone(), call.routes.clone()));
            }
            self.request(call, "ACK", number, &own_branch, body.as_deref())
        };
        match to {
            Some((target, routes)) => {
                if let Some(peer) = self.towards(&target, &routes, peer).await {
                    self.send(&peer, &ack).await;
                }
            }
            None => self.send(peer, &ack).await,
        }
    }

    async fn call(
        self: &Arc<Self>,
        gateway: SocketAddr,
        call_id: &str,
        sound: Option<&str>,
    ) -> TestResult {
        let peer = if self.transport == SipTransportKind::Udp {
            Peer::Udp(gateway)
        } else {
            self.reads(Box::new(TcpStream::connect(gateway).await?), gateway)
        };
        let target = "sip:+14155550100@pbx.example.com".to_string();
        let call = PhoneCall {
            own: "<sip:+19998887777@pbx.example.com>;tag=caller".to_string(),
            other: format!("<{target}>"),
            target,
            asked: 1,
            confirms_with: lock(&self.confirms_with).clone(),
            ..PhoneCall::new(
                &peer,
                &SipMessage {
                    headers: [("call-id".to_string(), vec![call_id.to_string()])].into(),
                    ..SipMessage::default()
                },
            )
        };
        let branch = format!("z9hG4bK{call_id}");
        let invite = self.request(&call, "INVITE", 1, &branch, sound);
        let call = PhoneCall {
            invite: parse_sip_message(&invite)?,
            ..call
        };
        lock(&self.calls).insert(call_id.to_string(), call);
        if self.is_answered(&peer, &invite, call_id, 1).await {
            return Ok(());
        }
        Err("the gateway did not answer the call".into())
    }

    /// Words a request of the telephone system in `call`.
    fn request(
        &self,
        call: &PhoneCall,
        method: &str,
        number: u64,
        branch: &str,
        body: Option<&str>,
    ) -> Vec<u8> {
        let transport = self.transport.param().to_uppercase();
        let mut headers = vec![
            (
                "Via",
                format!("SIP/2.0/{transport} {};branch={branch}", self.address),
            ),
            ("Max-Forwards", "70".to_string()),
            ("From", call.own.clone()),
            ("To", call.other.clone()),
            ("Call-ID", call_id(&call.invite)),
            ("CSeq", format!("{number} {method}")),
            ("Contact", self.contact()),
        ];
        headers.extend(call.routes.iter().map(|route| ("Route", route.clone())));
        if body.is_some() {
            headers.push(("Content-Type", "application/sdp".to_string()));
        }
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        serialize_sip_request(method, &call.target, &headers, body)
    }

    /// Sends the request `method` inside the call `of`, or the one there is, until the gateway
    /// answers it: its answer.
    async fn ask(
        self: &Arc<Self>,
        method: &str,
        of: Option<&str>,
        body: Option<&str>,
    ) -> Option<SipMessage> {
        let (id, number, request, (target, routes, peer)) = lock(&self.calls)
            .iter_mut()
            .find(|(id, _)| of.is_none_or(|of| of == *id))
            .map(|(id, call)| {
                call.asked += 1;
                let branch = format!("z9hG4bKphone{}", call.asked);
                let request = self.request(call, method, call.asked, &branch, body);
                if let ("INVITE", Ok(invite)) = (method, parse_sip_message(&request)) {
                    call.invite = invite;
                }
                let way = (call.target.clone(), call.routes.clone(), call.peer.clone());
                (id.clone(), call.asked, request, way)
            })?;
        let peer = self.towards(&target, &routes, &peer).await?;
        self.is_answered(&peer, &request, &id, number).await;
        let calls = lock(&self.calls);
        calls.get(&id)?.answered.get(&number).cloned()
    }

    /// Sends a request until the gateway answers it.
    async fn is_answered(
        self: &Arc<Self>,
        peer: &Peer,
        request: &[u8],
        call_id: &str,
        number: u64,
    ) -> bool {
        let is_answered = || {
            lock(&self.calls)
                .get(call_id)
                .is_some_and(|call| call.answered.contains_key(&number))
        };
        self.send_until(peer, request, is_answered).await
    }
}
