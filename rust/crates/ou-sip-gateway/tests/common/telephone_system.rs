//! A small telephone system for the tests, over UDP and TCP. It takes the calls the gateway places
//! as RFC 3261 wants it, and it can lose, repeat and hold back messages in both directions.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::task::JoinHandle;
use tokio::time::{sleep, Instant};

use ou_sip_gateway::sdp::{build_sdp_offer, SdpOfferInput};
use ou_sip_gateway::sip_message::{
    extract_sip_stream_messages, parse_cseq_header, parse_sip_message, serialize_sip_request,
    SipMessage,
};
use ou_sip_gateway::transport::{SipEndpointConfig, SipTransportKind};
use ou_sip_gateway::SipTimers;

use super::{eventually, lock, reply, udp, TestError};

/// Short times, for both sides.
pub const TIMERS: SipTimers = SipTimers {
    sends_again_after: Duration::from_millis(50),
    longest_pause: Duration::from_millis(200),
    waits_for: Duration::from_millis(1500),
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
    Refuses(u16, &'static str),
    /// The telephone system says nothing at all.
    IsNotThere,
}

/// A message that went by, lost or not. Its kind is `INVITE`, or `200 INVITE` for an answer.
#[derive(Debug, Clone)]
struct Passed {
    way: Way,
    kind: String,
    message: SipMessage,
}

#[derive(Clone)]
enum Peer {
    Udp(SocketAddr),
    Tcp(Arc<tokio::sync::Mutex<OwnedWriteHalf>>),
}

/// A call the gateway placed.
struct PhoneCall {
    peer: Peer,
    /// Its last INVITE.
    invite: SipMessage,
    /// What each request was answered last, by its method and branch.
    answers: HashMap<String, Vec<u8>>,
    /// The branch and the final answer of each INVITE, by its number.
    ended: HashMap<u64, (String, u16)>,
    /// The numbers of the INVITEs whose final answer the gateway confirmed.
    confirmed: HashSet<u64>,
    /// The number of the telephone system's last request, and of those that were answered.
    asked: u64,
    answered: HashSet<u64>,
}

struct Inner {
    phone: Phone,
    /// The password calls and registrations need, when they need one.
    wants_password: bool,
    transport: SipTransportKind,
    address: SocketAddr,
    socket: Option<Arc<UdpSocket>>,
    sound: Arc<UdpSocket>,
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

impl TelephoneSystem {
    pub async fn over_udp(phone: Phone) -> Result<Self, TestError> {
        Self::start(SipTransportKind::Udp, phone, false).await
    }

    pub async fn over_tcp(phone: Phone) -> Result<Self, TestError> {
        Self::start(SipTransportKind::Tcp, phone, false).await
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
        let inner = Arc::new(Inner {
            phone,
            wants_password,
            transport,
            address,
            socket: socket.clone(),
            sound: udp().await?,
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
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(Arc::clone(&system).read(stream));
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
            timers: TIMERS,
            ..SipEndpointConfig::default()
        }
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
        self.inner.ask("BYE").await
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

    async fn read(self: Arc<Self>, stream: TcpStream) {
        let (mut reader, writer) = stream.into_split();
        let peer = Peer::Tcp(Arc::new(tokio::sync::Mutex::new(writer)));
        let (mut buf, mut chunk) = (Vec::new(), vec![0_u8; 65_536]);
        while let Ok(len @ 1..) = reader.read(&mut chunk).await {
            buf.extend_from_slice(&chunk[..len]);
            let (messages, rest) = extract_sip_stream_messages(&buf);
            buf = rest;
            for message in messages {
                self.receive(message, peer.clone()).await;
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
            (Peer::Tcp(writer), _) => {
                let _ = writer.lock().await.write_all(bytes).await;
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
            if let Some(call) = lock(&self.calls).get_mut(&id) {
                call.answered.insert(number_of(message));
            }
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
                if let Some(invite) = invite {
                    self.end_with(&invite, peer, 487, "Request Terminated", "phone");
                }
            }
            _ => self.answer(message, peer, 200, "OK").await,
        }
    }

    async fn ring(self: &Arc<Self>, invite: &SipMessage, peer: &Peer) {
        lock(&self.calls)
            .entry(call_id(invite))
            .or_insert_with(|| PhoneCall {
                peer: peer.clone(),
                invite: invite.clone(),
                answers: HashMap::new(),
                ended: HashMap::new(),
                confirmed: HashSet::new(),
                asked: 0,
                answered: HashSet::new(),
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
            Phone::Rings | Phone::IsNotThere => {}
        }
    }

    fn answer_to(&self, request: &SipMessage, status: u16, reason: &str, tag: &str) -> Vec<u8> {
        let mut to = request.header("to").unwrap_or_default().to_string();
        if !to.contains(";tag=") && status != 100 {
            to = format!("{to};tag={tag}");
        }
        let mut extra = Vec::new();
        let mut body = None;
        if status == 401 {
            extra.push((
                "WWW-Authenticate",
                r#"Digest realm="pbx.example.com", nonce="n0nce", qop="auth""#,
            ));
        }
        if status == 200 && request.method.as_deref() == Some("INVITE") {
            extra.push(("Content-Type", "application/sdp"));
            body = Some(build_sdp_offer(&SdpOfferInput {
                local_ip: "127.0.0.1".to_string(),
                local_rtp_port: self.sound.local_addr().map_or(0, |address| address.port()),
                ..SdpOfferInput::default()
            }));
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

    /// Sends the request `method` inside the call there is, until the gateway answers it.
    async fn ask(self: &Arc<Self>, method: &str) -> bool {
        let Some((id, number, peer, request)) =
            lock(&self.calls).iter_mut().next().map(|(id, call)| {
                call.asked += 1;
                let header = |name: &str| call.invite.header(name).unwrap_or_default().to_string();
                let transport = self.transport.param().to_uppercase();
                let request = serialize_sip_request(
                    method,
                    header("contact").trim_matches(['<', '>']),
                    &[
                        (
                            "Via",
                            &format!(
                                "SIP/2.0/{transport} {};branch=z9hG4bKphone{}",
                                self.address, call.asked
                            ),
                        ),
                        ("Max-Forwards", "70"),
                        ("From", &format!("{};tag=phone", header("to"))),
                        ("To", &header("from")),
                        ("Call-ID", id),
                        ("CSeq", &format!("{} {method}", call.asked)),
                    ],
                    None,
                );
                (id.clone(), call.asked, call.peer.clone(), request)
            })
        else {
            return false;
        };
        let is_answered = || {
            lock(&self.calls)
                .get(&id)
                .is_some_and(|call| call.answered.contains(&number))
        };
        self.send_until(&peer, &request, is_answered).await
    }
}
