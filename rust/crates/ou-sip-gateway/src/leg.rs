//! A call the gateway places, as RFC 3261 wants it kept: its INVITE until the telephone system
//! answers, the confirmation of the final answer each time it comes, and the end of the call until
//! that was heard.
//!
//! Each call is a task of its own. Whatever becomes of the one who placed it, the other end is
//! told: a [`Leg`] that is dropped stops the ringing, or hangs up.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, oneshot};
use tokio::time::{sleep_until, Instant};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::calls::CallsInProgress;
use crate::client::random_branch;
use crate::digest::{
    build_sip_digest_authorization, parse_sip_digest_challenge, DigestAnswerInput,
};
use crate::in_call::{InCall, Reply};
use crate::sip_message::{
    extract_tag_from_header, parse_cseq_header, serialize_sip_request, serialize_sip_response,
    SipMessage,
};
use crate::sound::Sound;
use crate::transaction::{AnswersGiven, Repeats, RequestId, SipTimers};
use crate::transport::{Heard, SipEndpointConfig, SipTransport, To};
use crate::way::Way;
use crate::GatewayError;

/// How long the sound of a call stays open whose other end hung up. It comes another way than the
/// end of the call, and what was sent right before may come in after it.
pub(crate) const LAST_SOUND_ARRIVES_WITHIN: Duration = Duration::from_millis(500);

/// For how long somebody may still pick up once the ring time is over: their answer and the
/// CANCEL cross on the way.
const MAY_STILL_PICK_UP_FOR: Duration = Duration::from_secs(2);

/// How long a phone is rung.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RingTime {
    /// From when the telephone system first answers.
    pub(crate) rings_for: Duration,
    /// How long the telephone system may say nothing at all.
    pub(crate) silent_for: Duration,
}

/// How the ringing of a phone ended.
#[derive(Debug)]
pub(crate) enum Rung {
    /// Somebody picked up, and there is sound both ways.
    PickedUp,
    /// The telephone system or the person did not take the call.
    Refused { status: u16, reason: String },
    /// The telephone system asked for a user and a password, and there are none.
    NotSignedIn(u16),
    /// It rang for as long as it may.
    NobodyPickedUp,
    /// The telephone system said nothing at all.
    NothingHeard,
    /// Somebody picked up, but the two ends have no sound in common. They were hung up on.
    NoSound { status: u16, why: String },
    /// The connection to the telephone system broke.
    ConnectionLost,
}

/// What the requests of one call share, and the way they take.
pub(crate) struct Call {
    /// Holds a stop of the gateway until the telephone system knows that the call is over.
    pub(crate) calls: CallsInProgress,
    pub(crate) transport: SipTransport,
    pub(crate) timers: SipTimers,
    pub(crate) call_id: String,
    pub(crate) request_uri: String,
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) contact: String,
}

impl Call {
    /// Writes the request `method` with the number `cseq` and the Via branch `branch` to `to`: to
    /// who was dialled, or `way` once somebody picked up.
    fn request(
        &self,
        (method, cseq, branch): (&str, u64, &str),
        to: &str,
        way: Option<&Way>,
        extra: &[(&str, &str)],
        body: Option<&str>,
    ) -> Vec<u8> {
        let (request_uri, routes) = match way {
            Some(way) => way.head(),
            None => (self.request_uri.clone(), Vec::new()),
        };
        let via = format!(
            "SIP/2.0/{} {}:{};branch={branch};rport",
            self.transport.transport_name, self.transport.local_address, self.transport.local_port
        );
        let cseq = format!("{cseq} {method}");
        let mut headers = vec![
            ("Via", via.as_str()),
            ("Max-Forwards", "70"),
            ("From", &self.from),
            ("To", to),
            ("Call-ID", &self.call_id),
            ("CSeq", &cseq),
        ];
        headers.extend(routes.iter().map(|route| ("Route", route.as_str())));
        if method != "CANCEL" {
            headers.push(("Contact", &self.contact));
        }
        headers.extend_from_slice(extra);
        serialize_sip_request(method, &request_uri, &headers, body)
    }

    /// Sends `message`. What is lost is sent again, or asked for again.
    async fn send(&self, message: &[u8]) {
        let _ = self.transport.send(message).await;
    }

    /// The nearest station of `way`; none when what is sent takes the connection of the call.
    async fn station(&self, way: &Way) -> Option<SocketAddr> {
        if self.transport.is_udp() {
            way.station().await
        } else {
            None
        }
    }

    fn is_of_this_call(&self, message: &SipMessage) -> bool {
        message.header("call-id") == Some(self.call_id.as_str())
    }

    /// Whether `message` answers the request `method` with the number `cseq`.
    fn is_answer_to(&self, message: &SipMessage, method: &str, cseq: u64) -> bool {
        message.is_response
            && self.is_of_this_call(message)
            && parse_cseq_header(message.header("cseq"))
                .is_some_and(|(seq, of)| seq == cseq && of == method)
    }

    /// The To of an answer, with the tag of whoever gave it.
    fn to_of(&self, answer: &SipMessage) -> String {
        let to = answer.header("to").filter(|to| !to.is_empty());
        to.unwrap_or(&self.to).to_string()
    }

    /// Words the answer to a request of the other end.
    fn answer_to(&self, request: &SipMessage, reply: &Reply) -> Vec<u8> {
        let copied = |name: &str| request.header(name).unwrap_or_default();
        let vias = request.header_values("via").iter();
        let mut headers: Vec<(&str, &str)> = vias.map(|via| ("Via", via.as_str())).collect();
        headers.extend([
            ("From", copied("from")),
            ("To", copied("to")),
            ("Call-ID", &self.call_id),
            ("CSeq", copied("cseq")),
        ]);
        headers.extend(reply.headers(&self.contact));
        let (code, reason) = reply.status;
        serialize_sip_response(code, reason, &headers, reply.sound.as_deref())
    }
}

/// A call that was placed. Dropped, it is over.
pub(crate) struct Leg {
    rung: oneshot::Receiver<Result<Rung, GatewayError>>,
    hung_up: CancellationToken,
    _over: DropGuard,
}

impl Leg {
    /// Places `call`, which offers `sound`.
    pub(crate) fn place(
        call: Call,
        sound: Sound,
        ring_time: RingTime,
        endpoint: SipEndpointConfig,
    ) -> Self {
        let (over, hung_up) = (CancellationToken::new(), CancellationToken::new());
        let (tell, rung) = oneshot::channel();
        let line = Line {
            messages: call.transport.subscribe(),
            given: AnswersGiven::new(&call.timers),
            is_connected: true,
            keeps_open_at: Instant::now() + call.timers.keeps_open_every,
            call: Arc::new(call),
            in_call: InCall::placed(sound),
            ring_time,
            cseq: 0,
            invites: Vec::new(),
            open: None,
            answers: Vec::new(),
            is_over: false,
            is_wanted: true,
            over: over.clone(),
            hung_up: hung_up.clone(),
        };
        tokio::spawn(line.run(endpoint, tell));
        Self {
            rung,
            hung_up,
            _over: over.drop_guard(),
        }
    }

    /// Waits for how the ringing ends. To be asked once.
    pub(crate) async fn rung(&mut self) -> Result<Rung, GatewayError> {
        (&mut self.rung).await.unwrap_or_else(|_| {
            Err(GatewayError::Message(
                "The call ended for a reason that is not known.".to_string(),
            ))
        })
    }

    /// Waits until the other end, who picked up, hangs up.
    pub(crate) async fn hung_up(&self) {
        self.hung_up.cancelled().await;
    }

    /// Whether the other end, who picked up, hung up.
    pub(crate) fn is_over(&self) -> bool {
        self.hung_up.is_cancelled()
    }
}

/// An INVITE that was sent.
struct Invite {
    cseq: u64,
    branch: String,
}

/// An INVITE that has no final answer yet.
struct OpenInvite {
    cseq: u64,
    branch: String,
    /// What the telephone system has not answered: the INVITE, later its CANCEL.
    unanswered: Vec<u8>,
    repeats: Repeats,
    /// Whether the telephone system has the INVITE.
    is_heard: bool,
    is_taken_back: bool,
}

/// Somebody who picked up: the ACK their answer gets each time it comes, and the way to them.
struct Confirmed {
    tag: String,
    ack: Vec<u8>,
    way: Way,
    station: Option<SocketAddr>,
}

/// What the one who placed a call may have to know.
enum Event {
    /// The telephone system has the INVITE.
    IsHeard,
    /// The final answer to the open INVITE.
    Answered(Arc<Heard>),
    /// The other end hung up.
    HungUp,
    /// Nobody wants the call any more.
    NotWanted,
    /// The connection to the telephone system broke.
    Lost,
    TimeIsUp,
}

/// The task that keeps one call.
struct Line {
    call: Arc<Call>,
    in_call: InCall,
    /// What requests of the other end that come again are answered.
    given: AnswersGiven,
    ring_time: RingTime,
    messages: broadcast::Receiver<Arc<Heard>>,
    cseq: u64,
    invites: Vec<Invite>,
    open: Option<OpenInvite>,
    answers: Vec<Confirmed>,
    /// Whether nobody is on the line any more.
    is_over: bool,
    is_connected: bool,
    /// When the connection is to be used again, if nothing else does.
    keeps_open_at: Instant,
    is_wanted: bool,
    /// Cancelled when the call is dropped.
    over: CancellationToken,
    /// Cancelled when the other end hangs up.
    hung_up: CancellationToken,
}

/// The next message of the telephone system.
async fn next(messages: &mut broadcast::Receiver<Arc<Heard>>) -> Arc<Heard> {
    loop {
        match messages.recv().await {
            Ok(message) => return message,
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

/// Waits until what `open` waits for an answer to is to be sent again.
async fn due(open: &mut Option<OpenInvite>) {
    match open {
        Some(open) => open.repeats.due().await,
        None => std::future::pending().await,
    }
}

impl Line {
    async fn run(
        mut self,
        endpoint: SipEndpointConfig,
        tell: oneshot::Sender<Result<Rung, GatewayError>>,
    ) {
        let mut holds_a_stop = Some(self.call.calls.go_on());
        let rung = self.ring(&endpoint).await;
        if matches!(rung, Ok(Rung::NothingHeard)) {
            // Nobody is there who could be told.
            holds_a_stop = None;
        }
        let is_picked_up = matches!(rung, Ok(Rung::PickedUp));
        let _ = tell.send(rung);
        if is_picked_up {
            self.talk().await;
        }
        self.is_over = true;
        if self.hung_up.is_cancelled() {
            self.hears_the_last_sound().await;
        }
        self.in_call.sound().close();
        self.take_back().await;
        while self.open.is_some() && self.answers_until(self.gives_up_at()).await {}
        drop(holds_a_stop);
        // Whatever was lost over UDP comes again for so long.
        let until = self.gives_up_at();
        while self.call.transport.is_udp() && self.answers_until(until).await {}
    }

    /// Leaves the sound of a call open whose other end hung up, for as long as somebody still
    /// wants it: a key that was pressed right before may come in after the end.
    async fn hears_the_last_sound(&mut self) {
        let until = Instant::now() + LAST_SOUND_ARRIVES_WITHIN;
        while self.is_wanted && self.answers_until(until).await {}
    }

    /// When an answer to what is sent now is not waited for any more.
    fn gives_up_at(&self) -> Instant {
        Instant::now() + self.call.timers.waits_for
    }

    /// Rings the phone, and signs in when the telephone system asks for it (401, 407).
    async fn ring(&mut self, endpoint: &SipEndpointConfig) -> Result<Rung, GatewayError> {
        let mut signature: Option<(&str, String)> = None;
        loop {
            let answer = match self.invite(signature.as_ref()).await? {
                Ok(answer) => answer,
                Err(rung) => return Ok(rung),
            };
            let status = answer.code();
            if (200..300).contains(&status) {
                return Ok(self.pick_up(&answer).await);
            }
            self.confirm(&answer).await;
            if !matches!(status, 401 | 407) || signature.is_some() {
                return Ok(Rung::Refused {
                    status,
                    reason: answer.reason_phrase.clone().unwrap_or_default(),
                });
            }
            signature = self.sign(&answer, endpoint)?;
            if signature.is_none() {
                return Ok(Rung::NotSignedIn(status));
            }
        }
    }

    /// Sends an INVITE and waits for its final answer, or for how the ringing ended without one.
    async fn invite(
        &mut self,
        signature: Option<&(&str, String)>,
    ) -> Result<Result<Arc<Heard>, Rung>, GatewayError> {
        let (cseq, branch) = (self.next_cseq(), random_branch());
        let mut extra = vec![
            ("User-Agent", "OneUptime-SipVoiceGateway/1.0"),
            ("Content-Type", "application/sdp"),
        ];
        if let Some((name, value)) = signature {
            extra.push((name, value));
        }
        let head = ("INVITE", cseq, branch.as_str());
        let offer = Some(self.in_call.sound().offer());
        let invite = self.call.request(head, &self.call.to, None, &extra, offer);
        self.call.transport.send(&invite).await?;
        self.invites.push(Invite {
            cseq,
            branch: branch.clone(),
        });
        self.open = Some(OpenInvite {
            cseq,
            branch,
            unanswered: invite,
            repeats: Repeats::of_invite(&self.call.timers, self.call.transport.is_udp()),
            is_heard: false,
            is_taken_back: false,
        });

        let mut is_ringing = false;
        let mut until = Instant::now() + self.ring_time.silent_for;
        loop {
            match self.go_on(Some(until)).await {
                Event::IsHeard => {
                    is_ringing = true;
                    until = Instant::now() + self.ring_time.rings_for;
                }
                Event::Answered(answer) => return Ok(Ok(answer)),
                Event::HungUp => {}
                Event::Lost => return Ok(Err(Rung::ConnectionLost)),
                Event::NotWanted => return Ok(Err(Rung::NobodyPickedUp)),
                Event::TimeIsUp if !is_ringing => return Ok(Err(Rung::NothingHeard)),
                Event::TimeIsUp => break,
            }
        }

        // The ring time is over, and somebody may be picking up right now.
        self.take_back().await;
        let until = Instant::now() + MAY_STILL_PICK_UP_FOR;
        loop {
            match self.go_on(Some(until)).await {
                // 487: the telephone system took the call back.
                Event::Answered(answer) if answer.code() == 487 => {
                    self.confirm(&answer).await;
                    return Ok(Err(Rung::NobodyPickedUp));
                }
                Event::Answered(answer) => return Ok(Ok(answer)),
                Event::NotWanted | Event::Lost | Event::TimeIsUp => {
                    return Ok(Err(Rung::NobodyPickedUp));
                }
                Event::IsHeard | Event::HungUp => {}
            }
        }
    }

    /// The header that answers a Digest challenge; none when there is nothing to answer it with.
    fn sign(
        &self,
        challenge: &SipMessage,
        endpoint: &SipEndpointConfig,
    ) -> Result<Option<(&'static str, String)>, GatewayError> {
        let (challenge_name, name) = if challenge.code() == 401 {
            ("www-authenticate", "Authorization")
        } else {
            ("proxy-authenticate", "Proxy-Authorization")
        };
        let challenge = challenge.header(challenge_name).filter(|c| !c.is_empty());
        let username = endpoint.username.as_deref().filter(|u| !u.is_empty());
        let (Some(challenge), Some(username), Some(password)) =
            (challenge, username, endpoint.password.as_deref())
        else {
            return Ok(None);
        };
        let value = build_sip_digest_authorization(&DigestAnswerInput {
            challenge: &parse_sip_digest_challenge(challenge)?,
            username,
            password,
            method: "INVITE",
            uri: &self.call.request_uri,
            nc: None,
            cnonce: None,
        });
        Ok(Some((name, value)))
    }

    /// Somebody picked up: agrees on the sound, and confirms the answer.
    async fn pick_up(&mut self, answer: &SipMessage) -> Rung {
        let system = self.call.transport.peer_ip();
        self.in_call.sound().belongs_to(&self.call.call_id, system);
        let agreed = self.in_call.agree(&answer.body).await;
        let tag = self.acknowledge(answer).await;
        match agreed {
            Ok(()) => Rung::PickedUp,
            Err((status, why)) => {
                self.hang_up_on(&tag);
                Rung::NoSound { status, why }
            }
        }
    }

    /// Keeps a call that was picked up until either side hangs up, or its connection breaks.
    async fn talk(&mut self) {
        loop {
            match self.go_on(None).await {
                Event::HungUp => return,
                Event::Lost => {
                    self.hung_up.cancel();
                    return;
                }
                Event::NotWanted => {
                    // The first who was confirmed is the one who picked up.
                    if let Some(tag) = self.answers.first().map(|answer| answer.tag.clone()) {
                        self.hang_up_on(&tag);
                    }
                    return;
                }
                Event::Answered(answer) => self.confirm(&answer).await,
                Event::IsHeard | Event::TimeIsUp => {}
            }
        }
    }

    /// Answers the telephone system until something has come; whether that was before `until`.
    async fn answers_until(&mut self, until: Instant) -> bool {
        match self.go_on(Some(until)).await {
            Event::TimeIsUp | Event::Lost => false,
            Event::Answered(answer) => {
                self.confirm(&answer).await;
                true
            }
            Event::IsHeard | Event::HungUp | Event::NotWanted => true,
        }
    }

    /// Goes on with the call until something happens, at the latest until `until`.
    async fn go_on(&mut self, until: Option<Instant>) -> Event {
        loop {
            tokio::select! {
                biased;
                message = next(&mut self.messages) => {
                    if let Some(event) = self.hear(message).await {
                        return event;
                    }
                }
                () = self.over.cancelled(), if self.is_wanted => {
                    self.is_wanted = false;
                    return Event::NotWanted;
                }
                () = self.call.transport.closed(), if self.is_connected => {
                    self.is_connected = false;
                    // Nobody answers it any more.
                    self.open = None;
                    return Event::Lost;
                }
                () = async {
                    match until {
                        Some(until) => sleep_until(until).await,
                        None => std::future::pending().await,
                    }
                } => return Event::TimeIsUp,
                () = due(&mut self.open) => {
                    if let Some(open) = &self.open {
                        self.call.send(&open.unanswered).await;
                    }
                }
                () = sleep_until(self.keeps_open_at), if !self.call.transport.is_udp() => {
                    self.call.send(b"\r\n\r\n").await;
                    self.keeps_open_at = Instant::now() + self.call.timers.keeps_open_every;
                }
            }
        }
    }

    /// Does what a message asks for, each time it comes.
    async fn hear(&mut self, message: Arc<Heard>) -> Option<Event> {
        if !self.call.is_of_this_call(&message) {
            return None;
        }
        if !message.is_response {
            return self.answer(&message).await;
        }

        let is_final = message.code() >= 200;
        if let Some(open) = &mut self.open {
            if self.call.is_answer_to(&message, "INVITE", open.cseq) {
                if is_final {
                    self.open = None;
                    return Some(Event::Answered(message));
                }
                if open.is_heard {
                    return None;
                }
                open.is_heard = true;
                open.repeats.stop();
                if open.is_taken_back {
                    self.cancel().await;
                }
                return Some(Event::IsHeard);
            }
            if is_final && self.call.is_answer_to(&message, "CANCEL", open.cseq) {
                open.repeats.stop();
            }
        }
        if is_final {
            self.confirm(&message).await;
        }
        None
    }

    /// Answers a request of the other end, and does what it asks for.
    async fn answer(&mut self, request: &Arc<Heard>) -> Option<Event> {
        let method = request.method.as_deref().unwrap_or_default();
        if method == "ACK" {
            self.in_call.confirmed(request).await;
            return None;
        }
        let id = RequestId::of(request);
        let asker = To::SenderOf(request);
        if let Some(answer) = self.given.to(&id) {
            let _ = self.call.transport.send_to(asker, &answer, true).await;
            return None;
        }
        // Only the first who picked up is on the line. The others were hung up on.
        let tag = extract_tag_from_header(request.header("from"));
        let is_on_the_line = !self.answers.iter().skip(1).any(|other| other.tag == tag);
        let reply = match method {
            "BYE" => Reply::only(200, "OK"),
            _ if self.is_over || !is_on_the_line => Reply::NO_CALL,
            _ => self.in_call.reply(request).await,
        };
        let answer = self.call.answer_to(request, &reply);
        self.given.keep(&id, &answer);
        if matches!((method, reply.status.0), ("INVITE" | "UPDATE", 200)) {
            if let Some(other) = self.answers.first_mut() {
                other.way.follow(request);
                other.station = self.call.station(&other.way).await;
            }
        }
        if method == "INVITE" {
            self.answer_until_confirmed(answer, request);
        } else {
            let _ = self.call.transport.send_to(asker, &answer, false).await;
        }
        if method != "BYE" || !is_on_the_line {
            return None;
        }
        self.hung_up.cancel();
        Some(Event::HungUp)
    }

    /// Sends the final answer to an INVITE of the other end until it confirms that (RFC 3261,
    /// 13.3.1.4 and 17.2.1). The call goes on without, too.
    fn answer_until_confirmed(&self, answer: Vec<u8>, invite: &Arc<Heard>) {
        let (cseq, _) = parse_cseq_header(invite.header("cseq")).unwrap_or_default();
        let (call, invite) = (Arc::clone(&self.call), Arc::clone(invite));
        tokio::spawn(async move {
            let is_ack = |message: &SipMessage| {
                message.method.as_deref() == Some("ACK")
                    && call.is_of_this_call(message)
                    && parse_cseq_header(message.header("cseq")).is_some_and(|(seq, _)| seq == cseq)
            };
            let limit = call.timers.waits_for;
            let asker = To::SenderOf(&invite);
            let _ = call
                .transport
                .ask(asker, &answer, &call.timers, limit, is_ack)
                .await;
        });
    }

    /// Has the phone stop ringing, once the telephone system has the INVITE (RFC 3261, 9.1).
    async fn take_back(&mut self) {
        let Some(open) = &mut self.open else {
            return;
        };
        if open.is_taken_back {
            return;
        }
        open.is_taken_back = true;
        if open.is_heard {
            self.cancel().await;
        }
    }

    async fn cancel(&mut self) {
        if let Some(open) = &mut self.open {
            let head = ("CANCEL", open.cseq, open.branch.as_str());
            open.unanswered = self.call.request(head, &self.call.to, None, &[], None);
            open.repeats = Repeats::of_message(&self.call.timers, self.call.transport.is_udp());
            self.call.send(&open.unanswered).await;
        }
    }

    /// Confirms a final answer to one of the call's INVITEs (RFC 3261, 13.2.2.4 and 17.1.1.3).
    async fn confirm(&mut self, answer: &SipMessage) {
        let invite = self
            .invites
            .iter()
            .find(|invite| self.call.is_answer_to(answer, "INVITE", invite.cseq));
        let Some(invite) = invite else {
            return;
        };
        let to = self.call.to_of(answer);
        if answer.code() >= 300 {
            let head = ("ACK", invite.cseq, invite.branch.as_str());
            self.call
                .send(&self.call.request(head, &to, None, &[], None))
                .await;
            return;
        }
        let tag = extract_tag_from_header(Some(&to));
        if let Some(Confirmed { ack, station, .. }) =
            self.answers.iter().find(|answer| answer.tag == tag)
        {
            let station = To::Station(*station);
            let _ = self.call.transport.send_to(station, ack, true).await;
            return;
        }
        // Another phone of the same number was picked up too, or this one when nobody waited for
        // it any more.
        self.acknowledge(answer).await;
        self.hang_up_on(&tag);
    }

    /// Confirms a 2xx answer that came for the first time, and keeps the ACK for when it comes
    /// again: the tag it is of.
    async fn acknowledge(&mut self, answer: &SipMessage) -> String {
        let to = self.call.to_of(answer);
        let tag = extract_tag_from_header(Some(&to));
        let (cseq, _) = parse_cseq_header(answer.header("cseq")).unwrap_or_default();
        let way = Way::of_answer(answer, &self.call.request_uri);
        let station = self.call.station(&way).await;
        let head = ("ACK", cseq, &*random_branch());
        let ack = self.call.request(head, &to, Some(&way), &[], None);
        let to_station = To::Station(station);
        let _ = self.call.transport.send_to(to_station, &ack, false).await;
        self.answers.push(Confirmed {
            tag: tag.clone(),
            ack,
            way,
            station,
        });
        tag
    }

    /// Hangs up on the one with the tag `tag`, until the telephone system has heard it.
    fn hang_up_on(&mut self, tag: &str) {
        let cseq = self.next_cseq();
        let Some(other) = self.answers.iter().find(|answer| answer.tag == tag) else {
            return;
        };
        let to = match tag {
            "" => self.call.to.clone(),
            tag => format!("{};tag={tag}", self.call.to),
        };
        let station = other.station;
        let head = ("BYE", cseq, &*random_branch());
        let bye = self.call.request(head, &to, Some(&other.way), &[], None);
        let call = Arc::clone(&self.call);
        let holds_a_stop = call.calls.go_on();
        tokio::spawn(async move {
            let _holds_a_stop = holds_a_stop;
            let is_heard = |answer: &SipMessage| {
                answer.code() >= 200 && call.is_answer_to(answer, "BYE", cseq)
            };
            let limit = call.timers.waits_for;
            let _ = call
                .transport
                .ask(To::Station(station), &bye, &call.timers, limit, is_heard)
                .await;
        });
    }

    fn next_cseq(&mut self) -> u64 {
        self.cseq += 1;
        self.cseq
    }
}
