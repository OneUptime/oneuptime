//! The RFC 3261 SIP user agent client (`SipClient.ts`), over UDP, TCP and TLS.
//!
//! It places outbound calls straight to an on-premises PBX (Asterisk,
//! FreePBX, Cisco CUCM, Avaya, 3CX, FreeSWITCH, Kamailio), negotiates SDP
//! and G.711 RTP, speaks the alert with offline speech, takes the keypad
//! answer (RFC 4733 or in-band tones) with barge-in, and hangs up with BYE.
//! For an inbound call it dials the on-call responder and bridges the audio.

use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use rand::RngCore;
use serde::Serialize;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::calls::CallsInProgress;
use crate::js;
use crate::leg::{Call, Leg, RingTime, Rung};
use crate::rtp::{bridge_rtp_sessions, nobody_speaks, RtpSession};
use crate::sip_message::{contains_sip_ctl, serialize_sip_request};
use crate::sound::Sound;
use crate::talk::{Keypad, Keys, Talk};
use crate::transport::{open_sip_transport, SipEndpointConfig, SipTransport, To};
use crate::tts::{Speech, TtsEngine};
use crate::way::own_contact;
use crate::GatewayError;

/// How long the phone of a call that pages somebody rings, when the request does not say.
const RINGS_FOR: Duration = Duration::from_secs(30);

/// How long a call that pages somebody waits for an audio port while every one is taken: about as
/// long as a call takes.
const WAITS_FOR_A_PORT: Duration = Duration::from_secs(60);

/// The same for a call that brings a caller, who is on the line already, to somebody.
const WAITS_WITH_A_CALLER: Duration = Duration::from_secs(5);

const CONNECTION_LOST: &str = "The connection to the telephone system broke while the phone rang.";

/// For how long a call that pages somebody stays on hold.
const STAYS_ON_HOLD_FOR: Duration = Duration::from_secs(120);

/// `z9hG4bK` and 8 random bytes in hex: a Via branch.
pub(crate) fn random_branch() -> String {
    let mut bytes = [0_u8; 8];
    rand::thread_rng().fill_bytes(&mut bytes);
    format!("z9hG4bK{}", hex::encode(bytes))
}

/// 6 random bytes in hex: a From or To tag.
pub(crate) fn random_tag() -> String {
    let mut bytes = [0_u8; 6];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// A number or name with its white space taken out (`stripNonSipUserChars`).
fn strip_non_sip_user_chars(target: &str) -> String {
    ou_config::js::trim(target)
        .chars()
        .filter(|ch| !ou_config::js::is_whitespace(*ch))
        .collect()
}

/// The first of `values` that is set and not empty.
fn first_truthy<'a>(values: &[Option<&'a str>]) -> Option<&'a str> {
    values
        .iter()
        .flatten()
        .copied()
        .find(|value| !value.is_empty())
}

/// How an outbound call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum CallOutcome {
    #[serde(rename = "answered")]
    Answered,
    #[serde(rename = "busy")]
    Busy,
    #[serde(rename = "no-answer")]
    NoAnswer,
    #[serde(rename = "failed")]
    Failed,
}

impl CallOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::Busy => "busy",
            Self::NoAnswer => "no-answer",
            Self::Failed => "failed",
        }
    }
}

/// An outbound call's result (`SipCallResult`), in the order of its keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SipCallResult {
    pub call_id: String,
    pub outcome: CallOutcome,
    pub sip_status_code: u16,
    pub status_message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dtmf_digit: Option<String>,
    /// Whether OneUptime took the key while the call went on, and the call said what came of it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub key_is_answered: bool,
    pub duration_seconds: u64,
}

/// What is awaited when the callee presses a key: the action link's callback.
pub type DtmfCallback =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// What a call says in English.
#[derive(Debug, Clone, Default)]
pub struct InEnglish {
    pub message: String,
    pub keypad: Option<Keypad>,
}

/// An outbound call to place (`SipCallInput`); numbers are JavaScript's,
/// as the control API was sent them.
#[derive(Clone, Default)]
pub struct SipCallInput {
    pub call_id: Option<String>,
    pub to: String,
    pub from: Option<String>,
    pub message: String,
    pub language: Option<String>,
    /// The keys the message asks for. Without them, the first key ends the call.
    pub keypad: Option<Keypad>,
    /// The same in English, for a language the gateway has no voice for.
    pub english: Option<InEnglish>,
    /// What signs a key that is brought to OneUptime.
    pub gateway_secret: Option<String>,
    pub repeat_count: Option<f64>,
    pub dtmf_timeout_ms: Option<f64>,
    pub ring_timeout_ms: Option<f64>,
    pub frame_interval_ms: Option<f64>,
    pub on_dtmf: Option<DtmfCallback>,
}

impl std::fmt::Debug for SipCallInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SipCallInput")
            .field("call_id", &self.call_id)
            .field("to", &self.to)
            .field("from", &self.from)
            .field("language", &self.language)
            .field("repeat_count", &self.repeat_count)
            .field("dtmf_timeout_ms", &self.dtmf_timeout_ms)
            .field("ring_timeout_ms", &self.ring_timeout_ms)
            .field("frame_interval_ms", &self.frame_interval_ms)
            .finish_non_exhaustive()
    }
}

/// How a bridged leg ended (`SipBridgeLegResult.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BridgeStatus {
    #[serde(rename = "completed")]
    Completed,
    #[serde(rename = "busy")]
    Busy,
    #[serde(rename = "no-answer")]
    NoAnswer,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "canceled")]
    Canceled,
}

impl BridgeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Busy => "busy",
            Self::NoAnswer => "no-answer",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }
}

/// A bridged leg's result (`SipBridgeLegResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SipBridgeLegResult {
    pub status: BridgeStatus,
    pub sip_status_code: u16,
    pub duration_seconds: u64,
    pub caller_hung_up: bool,
}

/// A leg to dial and bridge to an answered inbound caller (`SipBridgeLegInput`).
pub struct SipBridgeLegInput<'a> {
    pub to: String,
    pub from: Option<String>,
    pub timeout_seconds: f64,
    pub caller_rtp: &'a RtpSession,
    /// Cancelled when the caller hangs up.
    pub abort: Option<CancellationToken>,
}

impl std::fmt::Debug for SipBridgeLegInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SipBridgeLegInput")
            .field("to", &self.to)
            .field("from", &self.from)
            .field("timeout_seconds", &self.timeout_seconds)
            .finish_non_exhaustive()
    }
}

/// The OPTIONS check's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PingResult {
    pub ok: bool,
    pub status_code: u16,
    pub reason: String,
}

/// What a final status other than 2xx means for a call. Somebody who declines it (603) does not
/// answer, and a number that nobody has (404, 484, 604) is one to correct.
fn outcome_of(status: u16) -> CallOutcome {
    match status {
        486 | 600 => CallOutcome::Busy,
        480 | 408 | 603 => CallOutcome::NoAnswer,
        _ => CallOutcome::Failed,
    }
}

/// Why the telephone system did not put a call through.
fn refusal(status: u16, reason: &str) -> String {
    let said = js::trim_string(&format!("SIP {status} {reason}"));
    match status {
        404 | 484 | 604 => format!("{said}: the telephone system does not know this number."),
        603 => format!("{said}: the call was declined."),
        _ => said,
    }
}

/// The same for a bridged leg.
fn status_of(status: u16) -> BridgeStatus {
    match (status, outcome_of(status)) {
        (487, _) => BridgeStatus::Canceled,
        (_, CallOutcome::Busy) => BridgeStatus::Busy,
        (_, CallOutcome::NoAnswer) => BridgeStatus::NoAnswer,
        _ => BridgeStatus::Failed,
    }
}

/// The SIP client of one PBX (`SipClient`).
#[derive(Debug, Clone)]
pub struct SipClient {
    endpoint: SipEndpointConfig,
    tts: Arc<TtsEngine>,
    calls: CallsInProgress,
}

impl SipClient {
    pub fn new(endpoint: SipEndpointConfig, tts: Arc<TtsEngine>) -> Self {
        Self {
            endpoint,
            tts,
            calls: CallsInProgress::default(),
        }
    }

    /// One whose calls count among `calls` until the telephone system knows that they are over.
    pub(crate) fn among(self, calls: &CallsInProgress) -> Self {
        Self {
            calls: calls.clone(),
            ..self
        }
    }

    #[cfg(any(test, feature = "testkit"))]
    pub fn endpoint(&self) -> &SipEndpointConfig {
        &self.endpoint
    }

    fn caller_user(&self, from: Option<&str>) -> String {
        strip_non_sip_user_chars(
            first_truthy(&[
                from,
                self.endpoint.from_number.as_deref(),
                self.endpoint.username.as_deref(),
            ])
            .unwrap_or("oneuptime"),
        )
    }

    /// A call to `to` over `transport`, with a Call-ID of its own unless `call_id` is one.
    fn call(
        &self,
        transport: SipTransport,
        to: &str,
        from: Option<&str>,
        call_id: Option<&str>,
    ) -> Call {
        let domain = self.endpoint.domain_or_host();
        let to_user = strip_non_sip_user_chars(to);
        let from_user = self.caller_user(from);
        transport.hears_new_connections();
        Call {
            calls: self.calls.clone(),
            timers: self.endpoint.timers,
            call_id: call_id.filter(|id| !id.is_empty()).map_or_else(
                || format!("{}@{}", Uuid::new_v4(), transport.local_address),
                str::to_string,
            ),
            request_uri: format!("sip:{to_user}@{domain}"),
            from: format!("<sip:{from_user}@{domain}>;tag={}", random_tag()),
            to: format!("<sip:{to_user}@{domain}>"),
            contact: own_contact(
                &from_user,
                &transport.local_address,
                transport.local_port,
                transport.transport_name,
            ),
            transport,
        }
    }

    /// Why a call failed whose INVITE had no answer at all for `time`.
    fn silence(&self, time: Duration) -> String {
        format!(
            "The telephone system at {}:{} did not answer for {} seconds.",
            self.endpoint.pbx_host,
            js::number_to_string(self.endpoint.pbx_port),
            js::rounded_seconds(time)
        )
    }

    fn validate_sip_header_fields(
        &self,
        call_id: Option<&str>,
        to: Option<&str>,
        from: Option<&str>,
    ) -> Result<(), GatewayError> {
        let domain = self.endpoint.domain_or_host();
        if contains_sip_ctl(&self.endpoint.pbx_host)
            || contains_sip_ctl(domain)
            || self
                .endpoint
                .username
                .as_deref()
                .is_some_and(contains_sip_ctl)
            || self
                .endpoint
                .from_number
                .as_deref()
                .is_some_and(contains_sip_ctl)
            || self.endpoint.local_ip.as_deref().is_some_and(|ip| {
                contains_sip_ctl(ip) || (!ip.is_empty() && ip.parse::<IpAddr>().is_err())
            })
            || call_id.is_some_and(contains_sip_ctl)
            || to.is_some_and(contains_sip_ctl)
            || from.is_some_and(contains_sip_ctl)
        {
            return Err(GatewayError::Message(
                "Invalid SIP parameter: control characters (CR/LF/NUL) or invalid local IP are not allowed."
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// Asks the PBX `OPTIONS` (`pingOptions`): any answer from 200 to 499 is
    /// a PBX that is there.
    pub async fn ping_options(&self, timeout_ms: u64) -> Result<PingResult, GatewayError> {
        self.validate_sip_header_fields(None, None, None)?;
        let transport = open_sip_transport(&self.endpoint, timeout_ms).await?;
        let domain = self.endpoint.domain_or_host();
        let call_id = format!("{}@{}", Uuid::new_v4(), transport.local_address);
        let from_user = self
            .endpoint
            .username
            .as_deref()
            .filter(|user| !user.is_empty())
            .unwrap_or("oneuptime");
        let request_uri = format!("sip:{domain}");
        let via = format!(
            "SIP/2.0/{} {}:{};branch={};rport",
            transport.transport_name,
            transport.local_address,
            transport.local_port,
            random_branch()
        );
        let from = format!("<sip:{from_user}@{domain}>;tag={}", random_tag());
        let to = format!("<{request_uri}>");
        let contact = own_contact(
            from_user,
            &transport.local_address,
            transport.local_port,
            transport.transport_name,
        );
        let pdu = serialize_sip_request(
            "OPTIONS",
            &request_uri,
            &[
                ("Via", &via),
                ("Max-Forwards", "70"),
                ("From", &from),
                ("To", &to),
                ("Call-ID", &call_id),
                ("CSeq", "1 OPTIONS"),
                ("Contact", &contact),
                ("Accept", "application/sdp"),
            ],
            None,
        );

        let limit = Duration::from_millis(js::timer_delay_ms(timeout_ms as f64));
        let response = transport
            .ask(To::System, &pdu, &self.endpoint.timers, limit, |msg| {
                msg.is_response && msg.header("call-id") == Some(call_id.as_str())
            })
            .await?
            .ok_or_else(|| GatewayError::Message("SIP OPTIONS ping timed out.".to_string()))?;

        let code = response.code();
        Ok(PingResult {
            ok: (200..500).contains(&code),
            status_code: code,
            reason: response.reason_phrase.clone().unwrap_or_default(),
        })
    }

    /// Places an outbound call (`placeCall`): INVITE (answering one Digest
    /// challenge), the alert spoken `repeat_count` times with a window for a
    /// key after each, the key's callback, then BYE.
    ///
    /// An error only when the transport to the PBX cannot be opened; how
    /// anything after that went is the result.
    pub async fn place_call(&self, input: SipCallInput) -> Result<SipCallResult, GatewayError> {
        self.validate_sip_header_fields(
            input.call_id.as_deref(),
            Some(&input.to),
            input.from.as_deref(),
        )?;
        let started_at = Instant::now();
        let transport = open_sip_transport(&self.endpoint, 10_000).await?;
        let call = self.call(
            transport,
            &input.to,
            input.from.as_deref(),
            input.call_id.as_deref(),
        );
        let call_id = call.call_id.clone();
        let rtp = Arc::new(RtpSession::new());

        let result = self.run_call(call, &rtp, &input, started_at).await;
        rtp.close();
        Ok(result.unwrap_or_else(|error| SipCallResult {
            call_id,
            outcome: CallOutcome::Failed,
            sip_status_code: 500,
            status_message: error.to_string(),
            dtmf_digit: None,
            key_is_answered: false,
            duration_seconds: js::rounded_seconds(started_at.elapsed()),
        }))
    }

    async fn run_call(
        &self,
        call: Call,
        rtp: &Arc<RtpSession>,
        input: &SipCallInput,
        started_at: Instant,
    ) -> Result<SipCallResult, GatewayError> {
        let in_ms = |time: f64| Duration::from_millis(js::timer_delay_ms(time));
        let call_id = call.call_id.clone();
        // The speech is made before the call, so it plays as soon as it is answered, and before
        // the call takes an audio port, which others may wait for. Nobody is called to hear
        // nothing.
        let speech = Speech {
            text: &input.message,
            language: input.language.as_deref(),
            english: (input.english.as_ref()).map(|english| english.message.as_str()),
        };
        let page = self.tts.speak(&speech).await?;
        let sound = Sound::open(
            Arc::clone(rtp),
            &self.endpoint,
            &call.transport.local_address,
            WAITS_FOR_A_PORT,
        )
        .await?;

        // 1. The phone rings.
        let rings_for = input.ring_timeout_ms.map(in_ms);
        let ring_time = RingTime {
            rings_for: rings_for.unwrap_or(RINGS_FOR),
            silent_for: rings_for
                .unwrap_or(call.timers.waits_for)
                .min(call.timers.waits_for),
        };
        let mut leg = Leg::place(call, sound, ring_time, self.endpoint.clone());
        let not_spoken = |outcome, status, why, duration_seconds| SipCallResult {
            call_id: call_id.clone(),
            outcome,
            sip_status_code: status,
            status_message: why,
            dtmf_digit: None,
            key_is_answered: false,
            duration_seconds,
        };
        let rung = leg.rung().await?;
        let waited = js::rounded_seconds(started_at.elapsed());
        match rung {
            Rung::PickedUp => {}
            Rung::Refused { status, reason } => {
                let why = refusal(status, &reason);
                return Ok(not_spoken(outcome_of(status), status, why, 0));
            }
            Rung::NotSignedIn(status) => {
                let why = format!("SIP authentication failed (HTTP/SIP {status}).");
                return Ok(not_spoken(CallOutcome::Failed, status, why, 0));
            }
            Rung::NoSound { status, why } => {
                return Ok(not_spoken(CallOutcome::Failed, status, why, 0));
            }
            Rung::ConnectionLost => {
                let why = CONNECTION_LOST.to_string();
                return Ok(not_spoken(CallOutcome::Failed, 0, why, waited));
            }
            Rung::NobodyPickedUp => {
                let why = "SIP INVITE ring timeout.".to_string();
                return Ok(not_spoken(CallOutcome::NoAnswer, 408, why, waited));
            }
            Rung::NothingHeard => {
                let why = self.silence(ring_time.silent_for);
                return Ok(not_spoken(CallOutcome::Failed, 408, why, waited));
            }
        }

        // 2. The speech, and what comes of each key.
        let answered_at = Instant::now();
        let mut keys = Keys::heard_by(rtp);
        let talk = Talk {
            call_id: &call_id,
            input,
            tts: &self.tts,
            rtp,
            leg: &leg,
        };
        tokio::select! {
            said = talk.go_on(page, &mut keys) => said?,
            () = rtp.is_held_for(STAYS_ON_HOLD_FOR) => {
                tracing::warn!("Call {call_id} is ended: it was on hold for {} seconds", STAYS_ON_HOLD_FOR.as_secs());
            }
        }
        let key_is_answered = keys.is_answered;
        let dtmf_digit = keys.last().map(String::from);
        if let (Some(digit), Some(on_dtmf)) = (dtmf_digit.as_ref(), input.on_dtmf.as_ref()) {
            on_dtmf(digit.clone()).await;
        }

        // 3. BYE, unless the callee hung up first.
        drop(leg);
        Ok(SipCallResult {
            call_id: call_id.clone(),
            outcome: CallOutcome::Answered,
            sip_status_code: 200,
            status_message: match dtmf_digit.as_deref() {
                Some(digit) => format!("Call answered; callee pressed DTMF {digit}."),
                None => "Call answered and alert message spoken.".to_string(),
            },
            dtmf_digit,
            key_is_answered,
            duration_seconds: js::rounded_seconds(answered_at.elapsed()).max(1),
        })
    }

    /// Dials an on-call responder for an answered inbound caller and bridges
    /// their audio (`dialBridgeLeg`): CANCEL when the ring times out or the
    /// caller hangs up while it rings, BYE when either side ends after the
    /// answer.
    pub async fn dial_bridge_leg(&self, input: SipBridgeLegInput<'_>) -> SipBridgeLegResult {
        // Cancelled when the caller hangs up.
        let abort = input.abort.clone().unwrap_or_default();
        let ended = |status, sip_status_code| SipBridgeLegResult {
            status,
            sip_status_code,
            duration_seconds: 0,
            caller_hung_up: abort.is_cancelled(),
        };
        if abort.is_cancelled() {
            return ended(BridgeStatus::Canceled, 487);
        }
        if self
            .validate_sip_header_fields(None, Some(&input.to), input.from.as_deref())
            .is_err()
        {
            return ended(BridgeStatus::Failed, 400);
        }

        let ring_timeout_ms = js::max(1_000.0, input.timeout_seconds * 1000.0);
        let connect_timeout_ms = js::timer_delay_ms(js::min(10_000.0, ring_timeout_ms));
        // The Node.js gateway let this failure reject out of the call policy,
        // which ended its process; here it is the leg's failure.
        let Ok(transport) = open_sip_transport(&self.endpoint, connect_timeout_ms).await else {
            return ended(BridgeStatus::Failed, 500);
        };
        let call = self.call(transport, &input.to, input.from.as_deref(), None);
        let rtp = Arc::new(RtpSession::new());
        let Ok(sound) = Sound::open(
            Arc::clone(&rtp),
            &self.endpoint,
            &call.transport.local_address,
            WAITS_WITH_A_CALLER,
        )
        .await
        else {
            return ended(BridgeStatus::Failed, 500);
        };

        // Once this is over, the leg is dropped: the phone stops ringing, or is hung up on.
        let rings_for = Duration::from_millis(js::timer_delay_ms(ring_timeout_ms));
        let ring_time = RingTime {
            rings_for,
            silent_for: rings_for.min(call.timers.waits_for),
        };
        let mut leg = Leg::place(call, sound, ring_time, self.endpoint.clone());
        let rung = tokio::select! {
            biased;
            () = abort.cancelled() => return ended(BridgeStatus::Canceled, 487),
            rung = leg.rung() => rung,
        };
        match rung {
            Ok(Rung::PickedUp) => {}
            Ok(Rung::Refused { status, .. }) => return ended(status_of(status), status),
            Ok(Rung::NotSignedIn(status)) => return ended(BridgeStatus::Failed, status),
            Ok(Rung::NoSound { status, why }) => {
                tracing::warn!("The call to {} is ended: {why}", input.to);
                return ended(BridgeStatus::Failed, status);
            }
            Ok(Rung::ConnectionLost) => {
                tracing::warn!("The call to {} is ended: {CONNECTION_LOST}", input.to);
                return ended(BridgeStatus::Failed, 500);
            }
            Ok(Rung::NobodyPickedUp) => return ended(BridgeStatus::NoAnswer, 408),
            Ok(Rung::NothingHeard) => {
                tracing::warn!("{}", self.silence(ring_time.silent_for));
                return ended(BridgeStatus::Failed, 408);
            }
            Err(_) => return ended(BridgeStatus::Failed, 500),
        }

        let answered_at = Instant::now();
        let _bridge = bridge_rtp_sessions(input.caller_rtp, &rtp);
        let silent_for = self.endpoint.timers.silent_for;
        let caller_hung_up = tokio::select! {
            () = abort.cancelled() => true,
            () = leg.hung_up() => false,
            () = nobody_speaks(input.caller_rtp, &rtp, silent_for) => {
                tracing::warn!("The call to {} is ended: nobody was heard for {} seconds", input.to, silent_for.as_secs());
                false
            }
        };
        SipBridgeLegResult {
            duration_seconds: js::rounded_seconds(answered_at.elapsed()).max(1),
            caller_hung_up,
            ..ended(BridgeStatus::Completed, 200)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_lose_their_white_space() {
        assert_eq!(strip_non_sip_user_chars(" +1 555 0100 "), "+15550100");
        assert_eq!(first_truthy(&[None, Some(""), Some("a")]), Some("a"));
        assert_eq!(random_branch().len(), 7 + 16);
        assert_eq!(random_tag().len(), 12);
    }

    #[test]
    fn final_statuses_map_to_outcomes() {
        assert_eq!(outcome_of(486), CallOutcome::Busy);
        assert_eq!(outcome_of(600), CallOutcome::Busy);
        assert_eq!(outcome_of(480), CallOutcome::NoAnswer);
        assert_eq!(outcome_of(408), CallOutcome::NoAnswer);
        assert_eq!(outcome_of(603), CallOutcome::NoAnswer);
        assert_eq!(outcome_of(404), CallOutcome::Failed);
        assert_eq!(outcome_of(503), CallOutcome::Failed);
        assert_eq!(status_of(486), BridgeStatus::Busy);
        assert_eq!(status_of(408), BridgeStatus::NoAnswer);
        assert_eq!(status_of(487), BridgeStatus::Canceled);
        assert_eq!(status_of(503), BridgeStatus::Failed);
    }
}
