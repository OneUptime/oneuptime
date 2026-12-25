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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rand::RngCore;
use serde::Serialize;
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::digest::{
    build_sip_digest_authorization, parse_sip_digest_challenge, DigestAnswerInput,
};
use crate::js;
use crate::rtp::{bridge_rtp_sessions, RtpSession};
use crate::sdp::{
    build_sdp_offer, generate_default_sdes_offers, parse_sdp_answer, ParsedSdpAnswer,
    SdpCryptoAttribute, SdpOfferInput,
};
use crate::sip_message::{
    contains_sip_ctl, extract_tag_from_header, parse_cseq_header, serialize_sip_request,
    serialize_sip_response, SipMessage,
};
use crate::srtp::{scrub_sdp_crypto_keys, SipSrtpMode, SrtpContext};
use crate::transport::{open_sip_transport, wait_for_message, SipEndpointConfig, SipTransport};
use crate::tts::TtsEngine;
use crate::GatewayError;

/// How long a call that pages somebody waits for an audio port while every one is taken: about as
/// long as a call takes.
const WAITS_FOR_A_PORT: Duration = Duration::from_secs(60);

/// The same for a call that brings a caller, who is on the line already, to somebody.
const WAITS_WITH_A_CALLER: Duration = Duration::from_secs(5);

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

/// The SRTP contexts an answer agrees to (`negotiateOutboundSrtp`): for the
/// first of its keys whose suite one of ours has (the same tag first), ours
/// to send and theirs to receive. None when SRTP is off, or optional and
/// not agreed; an error when it is required and not agreed.
fn negotiate_outbound_srtp(
    srtp_mode: SipSrtpMode,
    local_offers: &[SdpCryptoAttribute],
    answer: &ParsedSdpAnswer,
) -> Result<Option<(SrtpContext, SrtpContext)>, GatewayError> {
    if srtp_mode == SipSrtpMode::Off {
        return Ok(None);
    }
    for remote in &answer.crypto_attributes {
        let local = local_offers
            .iter()
            .find(|local| local.tag == remote.tag && local.suite == remote.suite)
            .or_else(|| {
                local_offers
                    .iter()
                    .find(|local| local.suite == remote.suite)
            });
        if let Some(local) = local {
            return Ok(Some((
                SrtpContext::new(local.suite, &local.master_key, &local.master_salt, None)?,
                SrtpContext::new(remote.suite, &remote.master_key, &remote.master_salt, None)?,
            )));
        }
    }
    if srtp_mode == SipSrtpMode::Required {
        return Err(GatewayError::Message(
            "SRTP is required by policy, but the remote peer did not negotiate a matching SDES-SRTP crypto suite."
                .to_string(),
        ));
    }
    Ok(None)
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
    pub duration_seconds: u64,
}

/// What is awaited when the callee presses a key: the action link's callback.
pub type DtmfCallback =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// An outbound call to place (`SipCallInput`); numbers are JavaScript's,
/// as the control API was sent them.
#[derive(Clone, Default)]
pub struct SipCallInput {
    pub call_id: Option<String>,
    pub to: String,
    pub from: Option<String>,
    pub message: String,
    pub language: Option<String>,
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

/// The headers one call's requests share.
struct Dialog<'a> {
    transport: &'a SipTransport,
    request_uri: String,
    from_header: String,
    to_header_base: String,
    contact_header: String,
    call_id: String,
}

impl Dialog<'_> {
    fn via(&self, branch: &str) -> String {
        format!(
            "SIP/2.0/{} {}:{};branch={branch};rport",
            self.transport.transport_name, self.transport.local_address, self.transport.local_port
        )
    }

    fn ack(&self, cseq: u64, to_header: &str) -> Vec<u8> {
        let via = self.via(&random_branch());
        let cseq = format!("{cseq} ACK");
        serialize_sip_request(
            "ACK",
            &self.request_uri,
            &[
                ("Via", &via),
                ("Max-Forwards", "70"),
                ("From", &self.from_header),
                ("To", to_header),
                ("Call-ID", &self.call_id),
                ("CSeq", &cseq),
                ("Contact", &self.contact_header),
            ],
            None,
        )
    }

    fn bye(&self, cseq: u64, to_header: &str) -> Vec<u8> {
        let via = self.via(&random_branch());
        let cseq = format!("{cseq} BYE");
        serialize_sip_request(
            "BYE",
            &self.request_uri,
            &[
                ("Via", &via),
                ("Max-Forwards", "70"),
                ("From", &self.from_header),
                ("To", to_header),
                ("Call-ID", &self.call_id),
                ("CSeq", &cseq),
                ("Contact", &self.contact_header),
            ],
            None,
        )
    }

    fn cancel(&self, cseq: u64, invite_branch: &str) -> Vec<u8> {
        let via = self.via(invite_branch);
        let cseq = format!("{cseq} CANCEL");
        serialize_sip_request(
            "CANCEL",
            &self.request_uri,
            &[
                ("Via", &via),
                ("Max-Forwards", "70"),
                ("From", &self.from_header),
                ("To", &self.to_header_base),
                ("Call-ID", &self.call_id),
                ("CSeq", &cseq),
            ],
            None,
        )
    }

    fn invite(&self, cseq: u64, branch: &str, auth: Option<(&str, &str)>, sdp: &str) -> Vec<u8> {
        let via = self.via(branch);
        let cseq = format!("{cseq} INVITE");
        let mut headers: Vec<(&str, &str)> = vec![
            ("Via", &via),
            ("Max-Forwards", "70"),
            ("From", &self.from_header),
            ("To", &self.to_header_base),
            ("Call-ID", &self.call_id),
            ("CSeq", &cseq),
            ("Contact", &self.contact_header),
            ("User-Agent", "OneUptime-SipVoiceGateway/1.0"),
            ("Content-Type", "application/sdp"),
        ];
        if let Some((name, value)) = auth {
            headers.push((name, value));
        }
        serialize_sip_request("INVITE", &self.request_uri, &headers, Some(sdp))
    }

    /// Whether `msg` is a final response to the INVITE with `cseq`.
    fn is_final_invite_response(&self, msg: &SipMessage, cseq: u64) -> bool {
        if !msg.is_response || msg.header("call-id") != Some(self.call_id.as_str()) {
            return false;
        }
        let Some((seq, method)) = parse_cseq_header(msg.header("cseq")) else {
            return false;
        };
        let code = msg.code();
        seq == cseq && method == "INVITE" && !(100..200).contains(&code)
    }

    /// `msg` is a BYE of this call.
    fn is_bye(&self, msg: &SipMessage) -> bool {
        !msg.is_response
            && msg.method.as_deref() == Some("BYE")
            && msg.header("call-id") == Some(self.call_id.as_str())
    }

    /// The 200 OK that answers a BYE.
    fn bye_ok(&self, bye: &SipMessage) -> Vec<u8> {
        serialize_sip_response(
            200,
            "OK",
            &[
                ("Via", bye.header("via").unwrap_or_default()),
                ("From", bye.header("from").unwrap_or_default()),
                ("To", bye.header("to").unwrap_or_default()),
                ("Call-ID", &self.call_id),
                ("CSeq", bye.header("cseq").unwrap_or("1 BYE")),
            ],
            None,
        )
    }
}

/// The header naming a challenge and the one answering it, for a 401 or a 407.
fn challenge_headers(status: u16) -> (&'static str, &'static str) {
    if status == 401 {
        ("www-authenticate", "Authorization")
    } else {
        ("proxy-authenticate", "Proxy-Authorization")
    }
}

/// What a final status other than 2xx means for a call.
fn outcome_of(status: u16) -> CallOutcome {
    match status {
        486 | 600 => CallOutcome::Busy,
        480 | 408 | 404 => CallOutcome::NoAnswer,
        _ => CallOutcome::Failed,
    }
}

/// A call's keypad answer and hang-up, as its listeners saw them.
#[derive(Default)]
struct CallSignals {
    remote_bye: AtomicBool,
    captured_dtmf: Mutex<Option<char>>,
    changed: Notify,
}

impl CallSignals {
    fn captured(&self) -> Option<char> {
        match self.captured_dtmf.lock() {
            Ok(digit) => *digit,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }

    fn capture(&self, digit: char) -> bool {
        let mut slot = match self.captured_dtmf.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        if slot.is_some() {
            return false;
        }
        *slot = Some(digit);
        true
    }

    fn ended(&self) -> bool {
        self.captured().is_some() || self.remote_bye.load(Ordering::SeqCst)
    }

    /// Waits for a key or a BYE, for up to `limit` (`waitForDtmfWindow`).
    async fn wait(&self, limit: Duration) {
        let deadline = Instant::now() + limit;
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.ended() {
                return;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return;
            }
        }
    }
}

/// The SIP client of one PBX (`SipClient`).
#[derive(Debug, Clone)]
pub struct SipClient {
    endpoint: SipEndpointConfig,
    tts: Arc<TtsEngine>,
}

impl SipClient {
    pub fn new(endpoint: SipEndpointConfig, tts: Arc<TtsEngine>) -> Self {
        Self { endpoint, tts }
    }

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

    fn dialog<'a>(
        &self,
        transport: &'a SipTransport,
        to: &str,
        from: Option<&str>,
        call_id: String,
    ) -> Dialog<'a> {
        let domain = self.endpoint.domain_or_host();
        let to_user = strip_non_sip_user_chars(to);
        let from_user = self.caller_user(from);
        Dialog {
            transport,
            request_uri: format!("sip:{to_user}@{domain}"),
            from_header: format!("<sip:{from_user}@{domain}>;tag={}", random_tag()),
            to_header_base: format!("<sip:{to_user}@{domain}>"),
            contact_header: format!(
                "<sip:{from_user}@{}:{}>",
                transport.local_address, transport.local_port
            ),
            call_id,
        }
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
        let contact = format!(
            "<sip:{from_user}@{}:{}>",
            transport.local_address, transport.local_port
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

        let mut messages = transport.subscribe();
        let deadline = Duration::from_millis(js::timer_delay_ms(timeout_ms as f64));
        let started = Instant::now();
        transport.send(&pdu).await?;
        let response = wait_for_message(
            &mut messages,
            deadline.saturating_sub(started.elapsed()),
            |msg| msg.is_response && msg.header("call-id") == Some(call_id.as_str()),
        )
        .await
        .ok_or_else(|| GatewayError::Message("SIP OPTIONS ping timed out.".to_string()))?;
        transport.close();

        let code = response.code();
        Ok(PingResult {
            ok: (200..500).contains(&code),
            status_code: code,
            reason: response.reason_phrase.clone().unwrap_or_default(),
        })
    }

    /// Sends one INVITE and waits up to `ring_timeout` for its final response.
    async fn invite_and_wait_final(
        dialog: &Dialog<'_>,
        cseq: u64,
        auth: Option<(&str, &str)>,
        sdp: &str,
        ring_timeout: Duration,
    ) -> Result<Arc<SipMessage>, GatewayError> {
        let pdu = dialog.invite(cseq, &random_branch(), auth, sdp);
        let mut messages = dialog.transport.subscribe();
        dialog.transport.send(&pdu).await?;
        wait_for_message(&mut messages, ring_timeout, |msg| {
            dialog.is_final_invite_response(msg, cseq)
        })
        .await
        .ok_or_else(|| GatewayError::Message("SIP INVITE ring timeout.".to_string()))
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
        let ring_timeout = Duration::from_millis(js::timer_delay_ms(
            input.ring_timeout_ms.unwrap_or(30_000.0),
        ));
        let dtmf_timeout =
            Duration::from_millis(js::timer_delay_ms(input.dtmf_timeout_ms.unwrap_or(8_000.0)));
        let repeat_count = js::loop_count(js::max(1.0, input.repeat_count.unwrap_or(1.0)));

        let transport = Arc::new(open_sip_transport(&self.endpoint, 10_000).await?);
        let rtp = RtpSession::new();
        let call_id = input
            .call_id
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| format!("{}@{}", Uuid::new_v4(), transport.local_address));
        let dialog = self.dialog(
            &transport,
            &input.to,
            input.from.as_deref(),
            call_id.clone(),
        );

        let signals = Arc::new(CallSignals::default());
        let bye_listener = self.listen_for_bye(&transport, &dialog, &rtp, &signals);

        let result = self
            .run_call(
                &dialog,
                &rtp,
                &signals,
                &input,
                ring_timeout,
                dtmf_timeout,
                repeat_count,
            )
            .await;

        bye_listener.abort();
        rtp.close();
        transport.close();

        Ok(result.unwrap_or_else(|error| {
            let message = error.to_string();
            let timed_out = message.to_lowercase().contains("timeout");
            SipCallResult {
                call_id,
                outcome: if timed_out {
                    CallOutcome::NoAnswer
                } else {
                    CallOutcome::Failed
                },
                sip_status_code: if timed_out { 408 } else { 500 },
                status_message: message,
                dtmf_digit: None,
                duration_seconds: js::rounded_seconds(started_at.elapsed()),
            }
        }))
    }

    /// Answers the callee's BYE with 200 OK, ending the playback and the
    /// key's wait, for as long as the call lasts.
    fn listen_for_bye(
        &self,
        transport: &Arc<SipTransport>,
        dialog: &Dialog<'_>,
        rtp: &RtpSession,
        signals: &Arc<CallSignals>,
    ) -> tokio::task::JoinHandle<()> {
        let mut messages = transport.subscribe();
        let transport = Arc::clone(transport);
        let signals = Arc::clone(signals);
        let rtp = rtp.handle();
        let call_id = dialog.call_id.clone();
        tokio::spawn(async move {
            loop {
                let message = match messages.recv().await {
                    Ok(message) => message,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                };
                if message.is_response
                    || message.method.as_deref() != Some("BYE")
                    || message.header("call-id") != Some(call_id.as_str())
                {
                    continue;
                }
                signals.remote_bye.store(true, Ordering::SeqCst);
                rtp.stop_playback();
                let ok = serialize_sip_response(
                    200,
                    "OK",
                    &[
                        ("Via", message.header("via").unwrap_or_default()),
                        ("From", message.header("from").unwrap_or_default()),
                        ("To", message.header("to").unwrap_or_default()),
                        ("Call-ID", &call_id),
                        ("CSeq", message.header("cseq").unwrap_or("1 BYE")),
                    ],
                    None,
                );
                let _ = transport.send(&ok).await;
                signals.changed.notify_waiters();
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_call(
        &self,
        dialog: &Dialog<'_>,
        rtp: &RtpSession,
        signals: &Arc<CallSignals>,
        input: &SipCallInput,
        ring_timeout: Duration,
        dtmf_timeout: Duration,
        repeat_count: u64,
    ) -> Result<SipCallResult, GatewayError> {
        let transport = dialog.transport;
        // The speech is made before the call, so it plays as soon as it is answered, and before
        // the call takes an audio port, which others may wait for.
        let pcm_audio = self
            .tts
            .synthesize_to_pcm16_mono8k(&input.message, input.language.as_deref())
            .await;
        let local_rtp_port = rtp
            .open_in_time(
                self.endpoint.rtp_bind_ip(),
                self.endpoint.rtp_port_min,
                self.endpoint.rtp_port_max,
                WAITS_FOR_A_PORT,
            )
            .await?;

        let srtp_mode = self.endpoint.srtp();
        let local_offers = if srtp_mode == SipSrtpMode::Off {
            Vec::new()
        } else {
            generate_default_sdes_offers()
        };
        let sdp_offer = build_sdp_offer(&SdpOfferInput {
            local_ip: transport.local_address.clone(),
            local_rtp_port,
            srtp_mode,
            crypto_attributes: local_offers.clone(),
            ..SdpOfferInput::default()
        });

        let mut cseq: u64 = 1;

        // 1. The INVITE.
        let mut final_resp =
            Self::invite_and_wait_final(dialog, cseq, None, &sdp_offer, ring_timeout).await?;
        cseq += 1;
        let mut status = final_resp.code();

        // 2. A Digest challenge (401 Unauthorized, 407 Proxy Authentication Required).
        if status == 401 || status == 407 {
            let resp_to = final_resp
                .header("to")
                .filter(|to| !to.is_empty())
                .unwrap_or(&dialog.to_header_base)
                .to_string();
            transport.send(&dialog.ack(cseq - 1, &resp_to)).await?;

            let (challenge_name, auth_name) = challenge_headers(status);
            let raw_challenge = final_resp
                .header(challenge_name)
                .filter(|raw| !raw.is_empty());
            let username = self.endpoint.username.as_deref().filter(|u| !u.is_empty());
            let (Some(raw_challenge), Some(username), Some(password)) =
                (raw_challenge, username, self.endpoint.password.as_deref())
            else {
                return Ok(SipCallResult {
                    call_id: dialog.call_id.clone(),
                    outcome: CallOutcome::Failed,
                    sip_status_code: status,
                    status_message: format!("SIP authentication failed (HTTP/SIP {status})."),
                    dtmf_digit: None,
                    duration_seconds: 0,
                });
            };
            let challenge = parse_sip_digest_challenge(raw_challenge)?;
            let auth_value = build_sip_digest_authorization(&DigestAnswerInput {
                challenge: &challenge,
                username,
                password,
                method: "INVITE",
                uri: &dialog.request_uri,
                nc: None,
                cnonce: None,
            });
            final_resp = Self::invite_and_wait_final(
                dialog,
                cseq,
                Some((auth_name, &auth_value)),
                &sdp_offer,
                ring_timeout,
            )
            .await?;
            cseq += 1;
            status = final_resp.code();
        }

        let final_to = final_resp
            .header("to")
            .filter(|to| !to.is_empty())
            .unwrap_or(&dialog.to_header_base)
            .to_string();
        let to_tag = extract_tag_from_header(Some(&final_to));
        let bye_to = if to_tag.is_empty() {
            final_to.clone()
        } else {
            format!("{};tag={to_tag}", dialog.to_header_base)
        };

        // A final answer other than 2xx.
        if !(200..300).contains(&status) {
            transport.send(&dialog.ack(cseq - 1, &final_to)).await?;
            let reason = final_resp.reason_phrase.as_deref().unwrap_or_default();
            return Ok(SipCallResult {
                call_id: dialog.call_id.clone(),
                outcome: outcome_of(status),
                sip_status_code: status,
                status_message: js::trim_string(&format!("SIP {status} {reason}")),
                dtmf_digit: None,
                duration_seconds: 0,
            });
        }

        // 3. 200 OK: the SDP answer, SRTP when agreed, RTP, then ACK.
        let answered_at = Instant::now();
        let sdp_answer = parse_sdp_answer(&final_resp.body)?;

        match negotiate_outbound_srtp(srtp_mode, &local_offers, &sdp_answer) {
            Ok(Some((send, receive))) => rtp.configure_srtp(send, receive),
            Ok(None) => {}
            Err(srtp_error) => {
                transport.send(&dialog.ack(cseq - 1, &final_to)).await?;
                let _ = transport.send(&dialog.bye(cseq, &bye_to)).await;
                return Ok(SipCallResult {
                    call_id: dialog.call_id.clone(),
                    outcome: CallOutcome::Failed,
                    sip_status_code: 488,
                    status_message: scrub_sdp_crypto_keys(&srtp_error.to_string()),
                    dtmf_digit: None,
                    duration_seconds: 0,
                });
            }
        }

        rtp.configure_remote(
            &sdp_answer.remote_ip,
            sdp_answer.remote_rtp_port,
            sdp_answer.codec,
            sdp_answer.codec_payload_type,
            sdp_answer.telephone_event_payload_type,
        )
        .await;

        transport.send(&dialog.ack(cseq - 1, &final_to)).await?;

        // A key stops the speech at once (barge-in).
        {
            let signals = Arc::clone(signals);
            let playback = rtp.handle();
            rtp.on_dtmf(move |digit| {
                if signals.capture(digit) {
                    playback.stop_playback();
                    signals.changed.notify_waiters();
                }
            });
        }

        // 4. The speech, and a window for a key after each time it is spoken.
        for _ in 0..repeat_count {
            if signals.ended() {
                break;
            }
            rtp.stream_pcm16_audio(&pcm_audio, input.frame_interval_ms)
                .await?;
            if signals.ended() {
                break;
            }
            signals.wait(dtmf_timeout).await;
        }

        let captured = signals.captured().map(String::from);
        if let (Some(digit), Some(on_dtmf)) = (captured.as_ref(), input.on_dtmf.as_ref()) {
            on_dtmf(digit.clone()).await;
        }

        // 5. BYE, unless the callee hung up first.
        if !signals.remote_bye.load(Ordering::SeqCst) {
            let _ = transport.send(&dialog.bye(cseq, &bye_to)).await;
        }

        let duration_seconds = js::rounded_seconds(answered_at.elapsed()).max(1);
        Ok(SipCallResult {
            call_id: dialog.call_id.clone(),
            outcome: CallOutcome::Answered,
            sip_status_code: 200,
            status_message: match captured.as_deref() {
                Some(digit) => format!("Call answered; callee pressed DTMF {digit}."),
                None => "Call answered and alert message spoken.".to_string(),
            },
            dtmf_digit: captured,
            duration_seconds,
        })
    }

    /// Dials an on-call responder for an answered inbound caller and bridges
    /// their audio (`dialBridgeLeg`): CANCEL when the ring times out or the
    /// caller hangs up while it rings, BYE when either side ends after the
    /// answer.
    pub async fn dial_bridge_leg(&self, input: SipBridgeLegInput<'_>) -> SipBridgeLegResult {
        let aborted = |input: &SipBridgeLegInput<'_>| {
            input
                .abort
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        };
        if aborted(&input) {
            return SipBridgeLegResult {
                status: BridgeStatus::Canceled,
                sip_status_code: 487,
                duration_seconds: 0,
                caller_hung_up: true,
            };
        }
        if self
            .validate_sip_header_fields(None, Some(&input.to), input.from.as_deref())
            .is_err()
        {
            return SipBridgeLegResult {
                status: BridgeStatus::Failed,
                sip_status_code: 400,
                duration_seconds: 0,
                caller_hung_up: false,
            };
        }

        let ring_timeout_ms = js::max(1_000.0, input.timeout_seconds * 1000.0);
        let connect_timeout_ms = js::timer_delay_ms(js::min(10_000.0, ring_timeout_ms));
        // The Node.js gateway let this failure reject out of the call policy,
        // which ended its process; here it is the leg's failure.
        let transport = match open_sip_transport(&self.endpoint, connect_timeout_ms).await {
            Ok(transport) => transport,
            Err(_) => {
                return SipBridgeLegResult {
                    status: BridgeStatus::Failed,
                    sip_status_code: 500,
                    duration_seconds: 0,
                    caller_hung_up: aborted(&input),
                };
            }
        };
        let callee_rtp = RtpSession::new();
        let call_id = format!("{}@{}", Uuid::new_v4(), transport.local_address);
        let dialog = self.dialog(&transport, &input.to, input.from.as_deref(), call_id);
        let ring_timeout = Duration::from_millis(js::timer_delay_ms(ring_timeout_ms));

        let result = self
            .run_bridge_leg(&dialog, &callee_rtp, &input, ring_timeout)
            .await
            .unwrap_or(SipBridgeLegResult {
                status: BridgeStatus::Failed,
                sip_status_code: 500,
                duration_seconds: 0,
                caller_hung_up: aborted(&input),
            });

        callee_rtp.close();
        transport.close();
        result
    }

    async fn run_bridge_leg(
        &self,
        dialog: &Dialog<'_>,
        callee_rtp: &RtpSession,
        input: &SipBridgeLegInput<'_>,
        ring_timeout: Duration,
    ) -> Result<SipBridgeLegResult, GatewayError> {
        let transport = dialog.transport;
        let local_rtp_port = callee_rtp
            .open_in_time(
                self.endpoint.rtp_bind_ip(),
                self.endpoint.rtp_port_min,
                self.endpoint.rtp_port_max,
                WAITS_WITH_A_CALLER,
            )
            .await?;
        let srtp_mode = self.endpoint.srtp();
        let local_offers = if srtp_mode == SipSrtpMode::Off {
            Vec::new()
        } else {
            generate_default_sdes_offers()
        };
        let sdp_offer = build_sdp_offer(&SdpOfferInput {
            local_ip: transport.local_address.clone(),
            local_rtp_port,
            srtp_mode,
            crypto_attributes: local_offers.clone(),
            ..SdpOfferInput::default()
        });

        let canceled = SipBridgeLegResult {
            status: BridgeStatus::Canceled,
            sip_status_code: 487,
            duration_seconds: 0,
            caller_hung_up: true,
        };
        let no_answer = SipBridgeLegResult {
            status: BridgeStatus::NoAnswer,
            sip_status_code: 408,
            duration_seconds: 0,
            caller_hung_up: false,
        };
        let failed = |code: u16, caller_hung_up: bool| SipBridgeLegResult {
            status: BridgeStatus::Failed,
            sip_status_code: code,
            duration_seconds: 0,
            caller_hung_up,
        };
        let aborted = || {
            input
                .abort
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        };

        let mut cseq: u64 = 1;
        let mut outcome = Self::ring(
            dialog,
            cseq,
            None,
            &sdp_offer,
            ring_timeout,
            input.abort.as_ref(),
        )
        .await;
        cseq += 1;
        let mut final_resp = match outcome {
            RingOutcome::AbortedByCaller => return Ok(canceled),
            RingOutcome::TimedOut => return Ok(no_answer),
            RingOutcome::Response(ref response) => Some(Arc::clone(response)),
            RingOutcome::SendFailed => None,
        };
        let mut status = final_resp.as_ref().map_or(500, |resp| resp.code());

        if let Some(resp) = final_resp
            .clone()
            .filter(|_| status == 401 || status == 407)
        {
            let resp_to = resp
                .header("to")
                .filter(|to| !to.is_empty())
                .unwrap_or(&dialog.to_header_base)
                .to_string();
            let _ = transport.send(&dialog.ack(cseq - 1, &resp_to)).await;

            let (challenge_name, auth_name) = challenge_headers(status);
            let raw_challenge = resp.header(challenge_name).filter(|raw| !raw.is_empty());
            let username = self.endpoint.username.as_deref().filter(|u| !u.is_empty());
            let (Some(raw_challenge), Some(username), Some(password)) =
                (raw_challenge, username, self.endpoint.password.as_deref())
            else {
                return Ok(failed(status, false));
            };
            let challenge = parse_sip_digest_challenge(raw_challenge)?;
            let auth_value = build_sip_digest_authorization(&DigestAnswerInput {
                challenge: &challenge,
                username,
                password,
                method: "INVITE",
                uri: &dialog.request_uri,
                nc: None,
                cnonce: None,
            });
            outcome = Self::ring(
                dialog,
                cseq,
                Some((auth_name, &auth_value)),
                &sdp_offer,
                ring_timeout,
                input.abort.as_ref(),
            )
            .await;
            cseq += 1;
            final_resp = match outcome {
                RingOutcome::AbortedByCaller => return Ok(canceled),
                RingOutcome::TimedOut => return Ok(no_answer),
                RingOutcome::Response(ref response) => Some(Arc::clone(response)),
                RingOutcome::SendFailed => None,
            };
            status = final_resp.as_ref().map_or(500, |resp| resp.code());
        }

        let Some(final_resp) = final_resp else {
            return Ok(failed(500, false));
        };
        let final_to = final_resp
            .header("to")
            .filter(|to| !to.is_empty())
            .unwrap_or(&dialog.to_header_base)
            .to_string();

        if !(200..300).contains(&status) {
            let _ = transport.send(&dialog.ack(cseq - 1, &final_to)).await;
            let status_kind = match status {
                486 | 600 => BridgeStatus::Busy,
                480 | 408 | 404 => BridgeStatus::NoAnswer,
                487 => BridgeStatus::Canceled,
                _ => BridgeStatus::Failed,
            };
            return Ok(SipBridgeLegResult {
                status: status_kind,
                sip_status_code: status,
                duration_seconds: 0,
                caller_hung_up: aborted(),
            });
        }

        // 200 OK: the responder's RTP (and SRTP), ACK, and the bridge.
        let answered_at = Instant::now();
        let sdp_answer = parse_sdp_answer(&final_resp.body)?;
        let to_tag = extract_tag_from_header(Some(&final_to));
        let bye_to = if to_tag.is_empty() {
            final_to.clone()
        } else {
            format!("{};tag={to_tag}", dialog.to_header_base)
        };

        match negotiate_outbound_srtp(srtp_mode, &local_offers, &sdp_answer) {
            Ok(Some((send, receive))) => callee_rtp.configure_srtp(send, receive),
            Ok(None) => {}
            Err(_) => {
                let _ = transport.send(&dialog.ack(cseq - 1, &final_to)).await;
                let _ = transport.send(&dialog.bye(cseq, &bye_to)).await;
                return Ok(failed(488, false));
            }
        }

        callee_rtp
            .configure_remote(
                &sdp_answer.remote_ip,
                sdp_answer.remote_rtp_port,
                sdp_answer.codec,
                sdp_answer.codec_payload_type,
                sdp_answer.telephone_event_payload_type,
            )
            .await;

        let mut messages = transport.subscribe();
        let _ = transport.send(&dialog.ack(cseq - 1, &final_to)).await;
        let bridge = bridge_rtp_sessions(input.caller_rtp, callee_rtp);

        let never = CancellationToken::new();
        let abort = input.abort.as_ref().unwrap_or(&never);
        let caller_hung_up = loop {
            tokio::select! {
                () = abort.cancelled() => {
                    let _ = transport.send(&dialog.bye(cseq, &bye_to)).await;
                    break true;
                }
                received = messages.recv() => match received {
                    Ok(message) if dialog.is_bye(&message) => {
                        let _ = transport.send(&dialog.bye_ok(&message)).await;
                        break false;
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        // The callee TCP/TLS transport dropped: end the bridge immediately so the
                        // inbound call policy can advance instead of hanging until caller hangup.
                        break false;
                    }
                },
            }
        };
        drop(bridge);

        Ok(SipBridgeLegResult {
            status: BridgeStatus::Completed,
            sip_status_code: 200,
            duration_seconds: js::rounded_seconds(answered_at.elapsed()).max(1),
            caller_hung_up,
        })
    }

    /// Sends one INVITE of a bridged leg and waits for its final response,
    /// sending CANCEL when the ring times out or the caller hangs up.
    async fn ring(
        dialog: &Dialog<'_>,
        cseq: u64,
        auth: Option<(&str, &str)>,
        sdp: &str,
        ring_timeout: Duration,
        abort: Option<&CancellationToken>,
    ) -> RingOutcome {
        if abort.is_some_and(CancellationToken::is_cancelled) {
            return RingOutcome::AbortedByCaller;
        }
        let branch = random_branch();
        let pdu = dialog.invite(cseq, &branch, auth, sdp);
        let mut messages = dialog.transport.subscribe();
        if dialog.transport.send(&pdu).await.is_err() {
            return RingOutcome::SendFailed;
        }
        let never = CancellationToken::new();
        let abort = abort.unwrap_or(&never);
        let deadline = Instant::now() + ring_timeout;
        loop {
            tokio::select! {
                () = abort.cancelled() => {
                    let _ = dialog.transport.send(&dialog.cancel(cseq, &branch)).await;
                    return RingOutcome::AbortedByCaller;
                }
                () = tokio::time::sleep_until(deadline) => {
                    let _ = dialog.transport.send(&dialog.cancel(cseq, &branch)).await;
                    return RingOutcome::TimedOut;
                }
                received = messages.recv() => match received {
                    Ok(message) if dialog.is_final_invite_response(&message, cseq) => {
                        return RingOutcome::Response(message);
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        // Nothing more will come: wait for the ring to time out.
                        tokio::select! {
                            () = abort.cancelled() => {
                                return RingOutcome::AbortedByCaller;
                            }
                            () = tokio::time::sleep_until(deadline) => {
                                return RingOutcome::TimedOut;
                            }
                        }
                    }
                },
            }
        }
    }
}

/// How one INVITE of a bridged leg ended.
enum RingOutcome {
    Response(Arc<SipMessage>),
    TimedOut,
    AbortedByCaller,
    SendFailed,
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
        assert_eq!(outcome_of(404), CallOutcome::NoAnswer);
        assert_eq!(outcome_of(408), CallOutcome::NoAnswer);
        assert_eq!(outcome_of(503), CallOutcome::Failed);
    }

    #[test]
    fn negotiate_outbound_srtp_matches_by_suite_when_tag_differs_and_handles_optional_none(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let local_offers = generate_default_sdes_offers();
        let first_offer = local_offers.first().ok_or("no local offers")?;
        let mut answer_same_suite_diff_tag = ParsedSdpAnswer {
            remote_ip: "127.0.0.1".to_owned(),
            remote_rtp_port: 10000,
            codec: crate::sdp::NegotiatedCodec::Pcmu,
            codec_payload_type: 0,
            telephone_event_payload_type: Some(101),
            media_protocol: "RTP/SAVP".to_owned(),
            is_srtp: true,
            crypto_attributes: vec![SdpCryptoAttribute {
                tag: 99,
                suite: first_offer.suite,
                inline_key_material: String::new(),
                master_key: [0x55_u8; 16],
                master_salt: [0x66_u8; 14],
            }],
        };
        assert!(
            negotiate_outbound_srtp(
                SipSrtpMode::Required,
                &local_offers,
                &answer_same_suite_diff_tag
            )?
            .is_some(),
            "suite-level fallback must negotiate SRTP when remote tag differs"
        );
        // Optional mode with no crypto attributes returns Ok(None).
        answer_same_suite_diff_tag.crypto_attributes.clear();
        assert!(negotiate_outbound_srtp(
            SipSrtpMode::Optional,
            &local_offers,
            &answer_same_suite_diff_tag
        )?
        .is_none());
        Ok(())
    }
}
