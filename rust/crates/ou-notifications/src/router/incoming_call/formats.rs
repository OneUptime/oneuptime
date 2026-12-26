//! TwiML, Vonage NCCO, Plivo XML, and SIP Voice Gateway response builders for incoming calls.

use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::collections::BTreeMap;

use super::handlers::first_param;
use super::*;
use crate::router::alt_callbacks::provider_kind_of;
use crate::router::stores::ProjectCallSmsConfigRecord;
use crate::voice_sms::{
    get_call_voice, get_call_voice_for_language, to_spoken_text, CatalogCallVoice,
    TelephonyProviderKind, CALL_LANGUAGE_VOICES, CALL_VOICES,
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

/// The voice and the language the `<Say>` of a TwiML answer names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GreetingSpeech<'a> {
    /// The voice, as the provider names it.
    pub voice: Option<&'a str>,
    /// The language, as the provider names it.
    pub language: Option<&'a str>,
}

impl<'a> GreetingSpeech<'a> {
    /// Twilio's basic voice, which speaks English only: a policy is greeted in it when its
    /// configuration chose no voice.
    pub const NO_VOICE_CHOSEN: GreetingSpeech<'static> = GreetingSpeech {
        voice: Some("alice"),
        language: None,
    };

    fn of(voice: &'static CatalogCallVoice) -> Self {
        Self {
            voice: Some(voice.value),
            language: Some(voice.language),
        }
    }

    /// A Twilio call's, through an account that chose `chosen`.
    fn on_twilio(chosen: Option<&'static CatalogCallVoice>, policy_language: Option<&str>) -> Self {
        twilio_voice(chosen, policy_language).map_or(Self::NO_VOICE_CHOSEN, Self::of)
    }

    /// A Telnyx call's. Telnyx's voices speak one language each, whatever `language` says, and it
    /// does not know every maker's. So the policy's is spoken by a voice of the maker of the
    /// configured one, a woman's or a man's as that one is where the maker has both, and a
    /// woman's when none is configured. Where the maker has none for it, the configured voice
    /// speaks, with the policy's language or `en-US`.
    fn on_telnyx(configured: Option<&'a str>, policy_language: Option<&'a str>) -> Self {
        let chosen = match configured {
            Some(voice) => get_call_voice(Some(voice)),
            None => CALL_VOICES.first(),
        };
        let language = sip_language(policy_language, DEFAULT_PROVIDER_GREETING_LANGUAGE);
        let of_the_language = chosen.and_then(|chosen| {
            CALL_LANGUAGE_VOICES
                .iter()
                .filter(|voice| {
                    voice.reader_language == language && voice.provider == chosen.provider
                })
                .max_by_key(|voice| voice.gender == chosen.gender)
        });
        of_the_language.map_or(
            Self {
                voice: configured,
                language: Some(language),
            },
            Self::of,
        )
    }
}

/// The voice that greets on a Twilio call (`getIncomingCallGreetingSpeech`): the one of the
/// chosen one's kind that speaks the policy's language, else the chosen one, which speaks
/// English. `None` when none was chosen.
fn twilio_voice(
    chosen: Option<&'static CatalogCallVoice>,
    policy_language: Option<&str>,
) -> Option<&'static CatalogCallVoice> {
    let language = policy_language.unwrap_or_default().trim();
    get_call_voice_for_language(chosen, Some(language))
        .filter(|voice| voice.reader_language == language)
        .or(chosen)
}

fn push_say(out: &mut String, message: &str, speech: GreetingSpeech<'_>) {
    let spoken = to_spoken_text(message);
    if spoken.trim().is_empty() {
        return;
    }
    out.push_str("<Say");
    for (name, value) in [("voice", speech.voice), ("language", speech.language)] {
        if let Some(value) = value {
            out.push(' ');
            out.push_str(name);
            out.push_str("=\"");
            push_xml_attr(out, value);
            out.push('"');
        }
    }
    out.push('>');
    push_xml_text(out, &spoken);
    out.push_str("</Say>");
}

/// Generates hangup TwiML, optionally speaking `message` first.
pub fn generate_hangup_twiml(message: Option<&str>, speech: GreetingSpeech<'_>) -> String {
    let mut inside = String::new();
    if let Some(msg) = message.filter(|m| !m.trim().is_empty()) {
        push_say(&mut inside, msg, speech);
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
    speech: GreetingSpeech<'_>,
) -> String {
    let mut inside = String::new();
    push_say(&mut inside, message, speech);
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
/// of each call provider): TwiML, Telnyx's TeXML, the SIP voice gateway's
/// steps, a Vonage NCCO, or Plivo XML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncomingCallAnswerFormat {
    /// Twilio's TwiML, spoken in `voice` when the configuration chose one of OneUptime's.
    Twiml {
        voice: Option<&'static CatalogCallVoice>,
    },
    /// Telnyx's TeXML: TwiML, spoken in `voice` when the configuration names one.
    Texml { voice: Option<String> },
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
    /// The format of the provider of `config`, the configuration the called number was set up
    /// with: Telnyx's TeXML, a Vonage NCCO, Plivo XML or the SIP voice gateway's steps; TwiML
    /// for the others.
    pub fn of(config: &ProjectCallSmsConfigRecord) -> Self {
        let filled = |text: Option<&str>| {
            text.map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let setting = |name: &str| {
            let settings = config.provider_config.as_ref()?;
            filled(settings.get(name).and_then(Value::as_str))
        };
        // `readPlivoConfig`, `readTelnyxConfig`: the setting's `callVoice`, else the
        // configuration's own voice.
        let voice = || setting("callVoice").or_else(|| filled(config.twilio_call_voice.as_deref()));
        match provider_kind_of(config) {
            TelephonyProviderKind::Vonage => Self::VonageNcco,
            TelephonyProviderKind::Telnyx => Self::Texml { voice: voice() },
            TelephonyProviderKind::Plivo => Self::PlivoXml { voice: voice() },
            // `extractSipGatewaySettings`' voiceLanguage, else `en-US`.
            TelephonyProviderKind::SipVoiceGateway => Self::SipGatewayActions {
                language: setting("voiceLanguage")
                    .or_else(|| setting("voice"))
                    .unwrap_or_else(|| "en-US".to_owned()),
            },
            _ => Self::Twiml {
                voice: get_call_voice(config.twilio_call_voice.as_deref()),
            },
        }
    }

    /// The language the provider speaks the policy's greetings in
    /// (`getGreetingLanguage`): Twilio's, the policy's when a voice was chosen
    /// and one of its kind speaks it, else English; Telnyx's, Vonage's and
    /// Plivo's, the policy's, else `en-US`; the SIP voice gateway's, the
    /// policy's, else its own voice language.
    fn greeting_language(&self, policy_language: Option<&str>) -> String {
        match self {
            Self::Twiml { voice } => twilio_voice(*voice, policy_language)
                .map_or("en", |voice| voice.reader_language)
                .to_owned(),
            Self::SipGatewayActions { language } => {
                sip_language(policy_language, language).to_owned()
            }
            Self::Texml { .. } | Self::VonageNcco | Self::PlivoXml { .. } => {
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
            Self::Twiml { voice } => xml_response(generate_hangup_twiml(
                message,
                GreetingSpeech::on_twilio(*voice, language),
            )),
            Self::Texml { voice } => xml_response(generate_hangup_twiml(
                message,
                GreetingSpeech::on_telnyx(voice.as_deref(), language),
            )),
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
            Self::Twiml { voice } => xml_response(generate_greeting_and_dial_twiml(
                message,
                to_phone_number,
                from_phone_number,
                timeout_seconds,
                status_callback_url,
                GreetingSpeech::on_twilio(*voice, language),
            )),
            Self::Texml { voice } => xml_response(generate_greeting_and_dial_twiml(
                message,
                to_phone_number,
                from_phone_number,
                timeout_seconds,
                status_callback_url,
                GreetingSpeech::on_telnyx(voice.as_deref(), language),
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
            Self::Twiml { .. } | Self::Texml { .. } | Self::SipGatewayActions { .. } => None,
        }
    }
}

/// The greeting language Telnyx, Vonage and Plivo speak in when the policy names none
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
