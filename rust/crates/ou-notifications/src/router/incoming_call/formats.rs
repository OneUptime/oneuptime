//! TwiML, Vonage NCCO, Plivo XML, and SIP Voice Gateway response builders for incoming calls.

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::collections::BTreeMap;

use super::handlers::first_param;
use super::*;
use crate::router::alt_callbacks::parse_telephony_provider_kind;
use crate::router::header_str;
use crate::router::stores::ProjectCallSmsConfigRecord;
use crate::voice_sms::{
    get_call_voice_for_language, to_spoken_text, CatalogCallVoice, TelephonyProviderKind,
    CALL_VOICES,
};

// ============================================================================
// TwiML rendering for Incoming Call routing
// ============================================================================

fn push_xml_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

fn push_xml_attr(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

pub(super) fn greeting_voice(language: Option<&str>) -> Option<&'static CatalogCallVoice> {
    let lang = language?.trim();
    if lang.is_empty() || lang.eq_ignore_ascii_case("en") {
        return None;
    }
    get_call_voice_for_language(CALL_VOICES.first(), Some(lang))
}

fn push_say(out: &mut String, message: &str, voice: Option<&CatalogCallVoice>) {
    let spoken = to_spoken_text(message);
    if spoken.trim().is_empty() {
        return;
    }
    out.push_str("<Say");
    if let Some(v) = voice {
        out.push_str(" voice=\"");
        push_xml_attr(out, v.value);
        out.push_str("\" language=\"");
        push_xml_attr(out, v.language);
        out.push('"');
    }
    out.push('>');
    push_xml_text(out, &spoken);
    out.push_str("</Say>");
}

/// Generates hangup TwiML, optionally speaking `message` first.
pub fn generate_hangup_twiml(message: Option<&str>, language: Option<&str>) -> String {
    let voice = greeting_voice(language);
    let mut inside = String::new();
    if let Some(msg) = message.filter(|m| !m.trim().is_empty()) {
        push_say(&mut inside, msg, voice);
    }
    inside.push_str("<Hangup/>");
    format!("{XML_DECLARATION}<Response>{inside}</Response>")
}

/// Generates greeting + `<Dial>` TwiML forwarding the incoming caller to `to_phone_number`.
pub fn generate_greeting_and_dial_twiml(
    message: &str,
    to_phone_number: &str,
    from_phone_number: &str,
    timeout_seconds: i32,
    status_callback_url: &str,
    language: Option<&str>,
) -> String {
    let voice = greeting_voice(language);
    let mut inside = String::new();
    push_say(&mut inside, message, voice);
    inside.push_str("<Dial timeout=\"");
    inside.push_str(&timeout_seconds.to_string());
    inside.push_str("\" callerId=\"");
    push_xml_attr(&mut inside, from_phone_number);
    inside.push_str("\" action=\"");
    push_xml_attr(&mut inside, status_callback_url);
    inside.push_str("\" method=\"POST\"><Number>");
    push_xml_text(&mut inside, to_phone_number);
    inside.push_str("</Number></Dial>");
    format!("{XML_DECLARATION}<Response>{inside}</Response>")
}

fn xml_response(xml: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/xml; charset=utf-8")],
        xml,
    )
        .into_response()
}

// ============================================================================
// The SIP voice gateway's answers (Node's SipVoiceGatewayIncomingCallProvider)
// ============================================================================

/// How the provider that sent an Incoming Call Policy webhook reads the
/// policy's answer (Node's `getResponseContentType` and `generate*Response`
/// of each call provider): TwiML, the SIP voice gateway's steps, a Vonage
/// NCCO, or Plivo XML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncomingCallAnswerFormat {
    /// `<Response>` TwiML: Twilio's, and Telnyx's TeXML.
    Twiml,
    /// A JSON array of `say`, `dial` and `hangup` steps, which the SIP voice
    /// gateway runs on the call (`rust/crates/ou-sip-gateway/src/inbound.rs`),
    /// spoken in `language` when the policy names none.
    SipGatewayActions { language: String },
    /// A Vonage NCCO (`application/json`): `talk` and `connect` actions, as Node's
    /// `VonageCallProvider` wrote them.
    VonageNcco,
    /// Plivo XML (`text/xml`): `<Speak>`, `<Dial>` and `<Hangup/>`, spoken in `voice` when
    /// the configuration names one, as Node's `PlivoCallProvider` wrote them.
    PlivoXml { voice: Option<String> },
}

impl IncomingCallAnswerFormat {
    /// The format of the provider the call's provisioning is on: the SIP voice gateway's
    /// steps when it is the gateway's, or the request carries the gateway's signature (only
    /// the gateway signs with `X-OneUptime-Signature`, and the request has been verified
    /// before this is asked); a Vonage NCCO for Vonage, Plivo XML for Plivo; TwiML otherwise.
    pub fn of_request(
        provider_config: Option<&ProjectCallSmsConfigRecord>,
        headers: &HeaderMap,
    ) -> Self {
        let kind = provider_config
            .and_then(|c| c.provider_type.as_deref())
            .and_then(parse_telephony_provider_kind);
        if kind == Some(TelephonyProviderKind::Vonage) {
            return Self::VonageNcco;
        }
        if kind == Some(TelephonyProviderKind::Plivo) {
            // `readPlivoConfig`: the configuration's `callVoice`, else the config's own voice.
            let voice = provider_config.and_then(|c| {
                c.provider_config
                    .as_ref()
                    .and_then(|cfg| cfg.get("callVoice"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .or_else(|| {
                        c.twilio_call_voice
                            .as_deref()
                            .map(str::trim)
                            .filter(|v| !v.is_empty())
                    })
                    .map(str::to_owned)
            });
            return Self::PlivoXml { voice };
        }
        if kind != Some(TelephonyProviderKind::SipVoiceGateway)
            && header_str(headers, "x-oneuptime-signature").is_none()
        {
            return Self::Twiml;
        }
        // `extractSipGatewaySettings`' voiceLanguage, else `en-US`.
        let configured = provider_config
            .and_then(|c| c.provider_config.as_ref())
            .and_then(|cfg| {
                ["voiceLanguage", "voice"].iter().find_map(|key| {
                    cfg.get(*key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                })
            });
        Self::SipGatewayActions {
            language: configured.unwrap_or("en-US").to_owned(),
        }
    }

    /// The language the provider speaks the policy's greetings in
    /// (`getGreetingLanguage`): Twilio's, the policy's when it has a voice of
    /// it, else English; Vonage's and Plivo's, the policy's, else `en-US`; the
    /// SIP voice gateway's, the policy's, else its own voice language.
    fn greeting_language(&self, policy_language: Option<&str>) -> String {
        match self {
            Self::Twiml => twilio_greeting_language(policy_language),
            Self::SipGatewayActions { language } => {
                sip_language(policy_language, language).to_owned()
            }
            Self::VonageNcco | Self::PlivoXml { .. } => {
                sip_language(policy_language, DEFAULT_PROVIDER_GREETING_LANGUAGE).to_owned()
            }
        }
    }

    /// What the call says for one of the policy's messages (`getSpokenMessage`),
    /// in the language the provider speaks its greetings in.
    pub(super) fn spoken(
        &self,
        message: Option<&str>,
        default_message: &str,
        policy_language: Option<&str>,
    ) -> String {
        incoming_call_message_words(
            message,
            default_message,
            &self.greeting_language(policy_language),
        )
    }

    /// Hangs up, saying `message` first when there is one.
    pub(super) fn hangup(&self, message: Option<&str>, language: Option<&str>) -> Response {
        match self {
            Self::Twiml => xml_response(generate_hangup_twiml(message, language)),
            Self::SipGatewayActions { language: default } => sip_actions_response(
                generate_hangup_sip_actions(message, sip_language(language, default)),
            ),
            Self::VonageNcco => ncco_response(generate_hangup_ncco(
                message,
                sip_language(language, DEFAULT_PROVIDER_GREETING_LANGUAGE),
            )),
            Self::PlivoXml { voice } => xml_response(generate_hangup_plivo_xml(
                message,
                sip_language(language, DEFAULT_PROVIDER_GREETING_LANGUAGE),
                voice.as_deref(),
            )),
        }
    }

    /// Says `message`, then dials `to_phone_number`.
    pub(super) fn greeting_and_dial(
        &self,
        message: &str,
        to_phone_number: &str,
        from_phone_number: &str,
        timeout_seconds: i32,
        status_callback_url: &str,
        language: Option<&str>,
    ) -> Response {
        match self {
            Self::Twiml => xml_response(generate_greeting_and_dial_twiml(
                message,
                to_phone_number,
                from_phone_number,
                timeout_seconds,
                status_callback_url,
                language,
            )),
            Self::SipGatewayActions { language: default } => {
                sip_actions_response(generate_greeting_and_dial_sip_actions(
                    message,
                    to_phone_number,
                    from_phone_number,
                    timeout_seconds,
                    status_callback_url,
                    sip_language(language, default),
                ))
            }
            Self::VonageNcco => ncco_response(generate_greeting_and_dial_ncco(
                message,
                to_phone_number,
                from_phone_number,
                timeout_seconds,
                status_callback_url,
                sip_language(language, DEFAULT_PROVIDER_GREETING_LANGUAGE),
            )),
            Self::PlivoXml { voice } => xml_response(generate_greeting_and_dial_plivo_xml(
                message,
                to_phone_number,
                from_phone_number,
                timeout_seconds,
                status_callback_url,
                sip_language(language, DEFAULT_PROVIDER_GREETING_LANGUAGE),
                voice.as_deref(),
            )),
        }
    }

    /// Whether the numbers the provider names are digits without their `+` (Vonage's and
    /// Plivo's), which Node gave back their `+` (`ensureLeadingPlus`).
    pub(super) fn names_numbers_without_plus(&self) -> bool {
        matches!(self, Self::VonageNcco | Self::PlivoXml { .. })
    }

    /// How the dialled responder's call ended, as the provider reports it on the dial-status
    /// route (Node's `parseDialStatusWebhook` of each provider); `None` for TwiML and the SIP
    /// voice gateway, which the route reads itself, and for a Vonage event of a call still on
    /// its way (`started`, `ringing`), which ends nothing.
    pub(super) fn dial_result(
        &self,
        body: &[u8],
        params: &BTreeMap<String, Vec<String>>,
    ) -> Option<ProviderDialResult> {
        match self {
            Self::VonageNcco => vonage_dial_result(body, params),
            Self::PlivoXml { .. } => Some(plivo_dial_result(params)),
            Self::Twiml | Self::SipGatewayActions { .. } => None,
        }
    }
}

/// The greeting language Vonage and Plivo speak in when the policy names none
/// (`getGreetingLanguage`).
const DEFAULT_PROVIDER_GREETING_LANGUAGE: &str = "en-US";

/// How a dialled responder's call ended, as Vonage or Plivo reported it (`DialStatusData`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDialResult {
    /// `completed`, `busy`, `no-answer`, `canceled` or `failed`.
    pub status: &'static str,
    /// Whether the caller hung up while the responder's phone rang.
    pub caller_hung_up: bool,
    /// How long the dialled call lasted, when the provider said.
    pub duration_secs: Option<i32>,
}

/// A number field of a provider's report, as `Number(raw)` reads it: a JSON number, or text
/// that is one.
fn reported_seconds(value: Option<&Value>) -> Option<i32> {
    let seconds = match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    seconds.is_finite().then(|| {
        seconds
            .trunc()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    })
}

/// A Vonage event of the dialled leg, as Node's `VonageCallProvider.parseDialStatusWebhook`
/// read it: `completed` or `answered` answered it, `busy`, `timeout` or `unanswered` did not,
/// `cancelled` is the caller hanging up, anything else failed. An event of a call still on its
/// way (`started`, `ringing`) is no result: Vonage posts every state of the leg to its
/// `eventUrl`, and only the ones that end it move the policy on.
pub fn vonage_dial_result(
    body: &[u8],
    params: &BTreeMap<String, Vec<String>>,
) -> Option<ProviderDialResult> {
    let json: Option<Value> = serde_json::from_slice::<Value>(body)
        .ok()
        .filter(Value::is_object);
    let field = |name: &str| -> Option<Value> {
        json.as_ref()
            .and_then(|payload| payload.get(name).cloned())
            .or_else(|| first_param(params, &[name]).map(|v| Value::String(v.to_owned())))
    };
    let raw = field("status")
        .and_then(|status| status.as_str().map(str::to_owned))
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let status = match raw.as_str() {
        "started" | "ringing" => return None,
        "completed" | "answered" => "completed",
        "busy" => "busy",
        "timeout" | "unanswered" => "no-answer",
        "cancelled" | "canceled" => "canceled",
        _ => "failed",
    };
    Some(ProviderDialResult {
        status,
        caller_hung_up: matches!(raw.as_str(), "cancelled" | "canceled"),
        duration_secs: reported_seconds(field("duration").as_ref()),
    })
}

/// Plivo's `<Dial action>` report, as Node's `PlivoCallProvider.parseDialStatusWebhook` read
/// it: `DialStatus` (else `CallStatus`) `completed` or `answered` answered it, `busy`,
/// `no-answer` or `timeout` did not, `cancel` is the caller hanging up, anything else failed;
/// the caller hung up when the call is over (`CallStatus` `completed`) and the responder did not
/// answer.
pub fn plivo_dial_result(params: &BTreeMap<String, Vec<String>>) -> ProviderDialResult {
    let lower = |keys: &[&str]| -> String {
        first_param(params, keys)
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let raw = lower(&["DialStatus", "CallStatus"]);
    let call_status = lower(&["CallStatus"]);
    let status = match raw.as_str() {
        "completed" | "answered" => "completed",
        "busy" => "busy",
        "no-answer" | "timeout" => "no-answer",
        "cancel" | "canceled" => "canceled",
        _ => "failed",
    };
    let duration = first_param(params, &["DialBLegDuration"])
        .or_else(|| first_param(params, &["Duration"]))
        .map(|text| Value::String(text.to_owned()));
    ProviderDialResult {
        status,
        caller_hung_up: call_status == "completed" && status != "completed",
        duration_secs: reported_seconds(duration.as_ref()),
    }
}

/// A number with its `+`, as Node gave it to Vonage's and Plivo's (`ensureLeadingPlus`).
pub(super) fn with_leading_plus(phone: &str) -> String {
    let trimmed = phone.trim();
    if trimmed.is_empty() || trimmed.starts_with('+') {
        trimmed.to_owned()
    } else {
        format!("+{trimmed}")
    }
}

/// A number without its `+`, as Vonage takes it (`stripLeadingPlus`).
pub(super) fn without_leading_plus(phone: &str) -> &str {
    let trimmed = phone.trim();
    trimmed.strip_prefix('+').unwrap_or(trimmed)
}

/// Whether `phone` is digits alone, as Vonage and Plivo name a number.
pub(super) fn is_bare_digits(phone: &str) -> bool {
    !phone.is_empty() && phone.bytes().all(|b| b.is_ascii_digit())
}

/// Vonage's hangup (`VonageCallProvider.generateHangupResponse`): a `talk` of `message` in
/// `language` when there is one, else an empty NCCO, which ends the call.
pub fn generate_hangup_ncco(message: Option<&str>, language: &str) -> String {
    match message.filter(|m| !m.is_empty()) {
        Some(text) => json!([{"action": "talk", "text": text, "language": language}]).to_string(),
        None => "[]".to_owned(),
    }
}

/// Vonage's greeting and dial (`generateEscalationResponse`): a `talk` of `message`, then a
/// `connect` to `to_phone_number` from `from_phone_number` (each without its `+`), whose events
/// are posted to `status_callback_url`.
pub fn generate_greeting_and_dial_ncco(
    message: &str,
    to_phone_number: &str,
    from_phone_number: &str,
    timeout_seconds: i32,
    status_callback_url: &str,
    language: &str,
) -> String {
    json!([
        {"action": "talk", "text": message, "language": language},
        {
            "action": "connect",
            "from": without_leading_plus(from_phone_number),
            "timeout": timeout_seconds,
            "eventUrl": [status_callback_url],
            "eventMethod": "POST",
            "endpoint": [{"type": "phone", "number": without_leading_plus(to_phone_number)}],
        },
    ])
    .to_string()
}

fn ncco_response(ncco: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        ncco,
    )
        .into_response()
}

/// `text` as Plivo XML holds it, in an element or an attribute (`escapePlivoXml`).
fn push_plivo_xml(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
}

/// A `<Speak>` of `message` in `language`, in `voice` when there is one (`renderSpeak`).
fn push_plivo_speak(out: &mut String, message: &str, language: &str, voice: Option<&str>) {
    out.push_str("<Speak");
    if let Some(voice) = voice {
        out.push_str(" voice=\"");
        push_plivo_xml(out, voice);
        out.push('"');
    }
    out.push_str(" language=\"");
    push_plivo_xml(out, language);
    out.push_str("\">");
    push_plivo_xml(out, message);
    out.push_str("</Speak>");
}

/// Plivo's hangup (`PlivoCallProvider.generateHangupResponse`): `<Hangup/>`, after a
/// `<Speak>` of `message` when there is one.
pub fn generate_hangup_plivo_xml(
    message: Option<&str>,
    language: &str,
    voice: Option<&str>,
) -> String {
    let mut inside = String::new();
    if let Some(text) = message.filter(|m| !m.is_empty()) {
        push_plivo_speak(&mut inside, text, language, voice);
    }
    inside.push_str("<Hangup/>");
    format!("{XML_DECLARATION}<Response>{inside}</Response>")
}

/// Plivo's greeting and dial (`generateEscalationResponse`): a `<Speak>` of `message`, then a
/// `<Dial>` of `to_phone_number`, whose outcome Plivo posts to `status_callback_url`.
pub fn generate_greeting_and_dial_plivo_xml(
    message: &str,
    to_phone_number: &str,
    from_phone_number: &str,
    timeout_seconds: i32,
    status_callback_url: &str,
    language: &str,
    voice: Option<&str>,
) -> String {
    let mut inside = String::new();
    push_plivo_speak(&mut inside, message, language, voice);
    inside.push_str("<Dial timeout=\"");
    inside.push_str(&timeout_seconds.to_string());
    inside.push_str("\" callerId=\"");
    push_plivo_xml(&mut inside, from_phone_number);
    inside.push_str("\" action=\"");
    push_plivo_xml(&mut inside, status_callback_url);
    inside.push_str("\" method=\"POST\"><Number>");
    push_plivo_xml(&mut inside, to_phone_number);
    inside.push_str("</Number></Dial>");
    format!("{XML_DECLARATION}<Response>{inside}</Response>")
}

/// `getGreetingLanguage`: the policy's greeting language, else the default.
pub(super) fn sip_language<'a>(language: Option<&'a str>, default: &'a str) -> &'a str {
    language
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .unwrap_or(default)
}

/// The SIP voice gateway's hangup (`generateHangupResponse`): `hangup`, after
/// a `say` of `message` when there is one.
pub fn generate_hangup_sip_actions(message: Option<&str>, language: &str) -> String {
    let mut steps = Vec::new();
    if let Some(text) = message.filter(|m| !m.is_empty()) {
        steps.push(json!({"action": "say", "text": text, "language": language}));
    }
    steps.push(json!({"action": "hangup"}));
    Value::Array(steps).to_string()
}

/// The SIP voice gateway's greeting and dial (`generateEscalationResponse`):
/// a `say` of `message`, then a `dial` whose outcome is posted to
/// `status_callback_url`.
pub fn generate_greeting_and_dial_sip_actions(
    message: &str,
    to_phone_number: &str,
    from_phone_number: &str,
    timeout_seconds: i32,
    status_callback_url: &str,
    language: &str,
) -> String {
    json!([
        {"action": "say", "text": message, "language": language},
        {
            "action": "dial",
            "to": to_phone_number,
            "from": from_phone_number,
            "timeoutSeconds": timeout_seconds,
            "statusCallbackUrl": status_callback_url,
        },
    ])
    .to_string()
}

fn sip_actions_response(actions: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        actions,
    )
        .into_response()
}
