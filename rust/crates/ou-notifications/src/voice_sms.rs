//! Twilio Voice/SMS, exact TwiML builder (`<= 4,000` characters), Twilio HMAC-SHA1
//! webhook signature & dual-lock callback verification, Call & SMS Gateway
//! (`version: 1`, `3` attempts `[1s, 4s]`), Alternative Telephony Provider
//! Dispatcher (all 10 alternative providers), and PhoneNumber lifecycle service.

use crate::email::{sign_aws_sigv4, EmailError};
use crate::messaging_push::{non_redirecting_client, NeverReachedRetry};
use aws_lc_rs::hmac;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use http::{HeaderName, StatusCode};
use ou_http_kit::{sign_oneuptime_webhook, verify_sha256_signature};
use ou_markdown::{
    fit_text_to_length, fit_texts_to_budget, utf16_len, MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH,
    MAX_CALL_TWIML_LENGTH, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN,
};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::{Client, RequestBuilder, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use thiserror::Error;
use url::{Position, Url};
use uuid::Uuid;

// ============================================================================
// Constants & Errors
// ============================================================================

/// Twilio status callback retry fragment appended to webhook URLs.
pub const TWILIO_CALLBACK_RETRY_FRAGMENT: &str = "#rc=3&rp=ct,5xx";
/// Twilio AMD machine detection mode.
pub const TWILIO_MACHINE_DETECTION_MODE: &str = "DetectMessageEnd";
/// Call & SMS Gateway payload schema version.
pub const CALL_AND_SMS_GATEWAY_PAYLOAD_VERSION: u32 = 1;
/// Call & SMS Gateway User-Agent header.
pub const CALL_AND_SMS_GATEWAY_USER_AGENT: &str = "OneUptime-CallAndSmsGateway/1.0";
/// Call & SMS Gateway maximum request body length (`200,000` chars).
pub const MAX_SIGNED_WEBHOOK_BODY_LENGTH: usize = 200_000;
/// Maximum TwiML iterative shrinking passes.
const MAX_TWIML_FIT_ATTEMPTS: usize = 4;
/// The key that ends a call's prompt early: none (Node `CALL_KEYPAD_FINISH_ON_KEY`).
/// Twilio's default `#` ended the prompt with no key at all: the call said its
/// no-input words and hung up.
const CALL_KEYPAD_FINISH_ON_KEY: &str = "";
/// How long a prompt listens for a key when its step names no timeout
/// (Node `CALL_DEFAULT_PROMPT_TIMEOUT_IN_SECONDS`).
const CALL_DEFAULT_PROMPT_TIMEOUT_SECONDS: u32 = 5;
/// The longest a prompt listens for a key (Node `MAX_PROMPT_TIMEOUT_IN_SECONDS`).
const MAX_PROMPT_TIMEOUT_SECONDS: u32 = 60;
/// Twilio's REST API.
const TWILIO_API_BASE_URL: &str = "https://api.twilio.com";
/// How the gateway is named where people read about a delivery (Node
/// `CALL_AND_SMS_GATEWAY_NAME`).
const CALL_AND_SMS_GATEWAY_NAME: &str = "the SMS and call gateway";
/// What a test request to the gateway says (Node `buildCallAndSmsGatewayTestPayload`).
const CALL_AND_SMS_GATEWAY_TEST_MESSAGE: &str =
    "This is a test of your SMS and call gateway from OneUptime. Answer 2xx and send nothing.";
/// Waits before the gateway's second and third attempt (Node `SIGNED_WEBHOOK_RETRY_DELAYS_MS`).
const CALL_AND_SMS_GATEWAY_RETRY_DELAYS: [Duration; 2] =
    [Duration::from_secs(1), Duration::from_secs(4)];

/// Errors returned by voice, SMS, telephony gateway, and phone number operations.
#[derive(Debug, Error)]
pub enum TelephonyError {
    /// Invalid request parameter or configuration.
    #[error("invalid telephony input: {0}")]
    Validation(String),
    /// Provider HTTP API rejected the request.
    #[error("{provider} returned HTTP {status_code}: {message}")]
    Provider {
        /// Provider name.
        provider: String,
        /// HTTP status code.
        status_code: u16,
        /// Error detail.
        message: String,
    },
    /// Transport / network error.
    #[error("telephony transport error: {0}")]
    Transport(String),
}

/// A request that could not be built — a URL or header value that cannot be sent —
/// is the configuration's fault; any other failure is the transport's.
fn request_error(error: reqwest::Error) -> TelephonyError {
    if error.is_builder() {
        TelephonyError::Validation(error.to_string())
    } else {
        TelephonyError::Transport(error.to_string())
    }
}

/// What a value put in a URL path is escaped of: everything but letters, digits, `-`,
/// `_` and `~`.
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

/// `segment` as one path segment of a URL: a `/`, `?` or `#` in it cannot add segments,
/// a query or a fragment to the request.
fn path_segment(segment: &str) -> String {
    utf8_percent_encode(segment, PATH_SEGMENT).to_string()
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data)
}

// ============================================================================
// 1. TwiML Builder (Fitted to 4,000 Characters) + Speech Fallback + Keypad Tokens
// ============================================================================

/// One step in a voice call script rendered to TwiML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TwimlStep {
    /// Spoken message (`<Say>`).
    Say {
        /// Text to speak.
        message: String,
    },
    /// Silence pause (`<Pause length="N"/>`).
    Pause {
        /// Seconds to pause (`1..=60`).
        seconds: u32,
    },
    /// DTMF keypad gather (`<Gather input="dtmf" ...>`).
    Gather {
        /// Action callback URL invoked when digits are entered.
        action_url: String,
        /// Expected number of digits (`1`).
        num_digits: u32,
        /// Seconds to wait before timing out (`0` for the default `5`, at most `60`).
        timeout_seconds: u32,
        /// Prompt spoken inside `<Gather>`.
        intro_message: String,
        /// Optional fallback message spoken if no digits are pressed.
        no_input_message: Option<String>,
    },
    /// Forward call to phone number (`<Dial><Number>`).
    Dial {
        /// Target E.164 phone number.
        phone_number: String,
        /// Optional caller ID override.
        caller_id: Option<String>,
    },
    /// Terminate call (`<Hangup/>`).
    Hangup,
}

/// Resolved voice & language attributes for Twilio `<Say>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpokenVoice {
    /// Twilio / Polly voice identifier (e.g. `Polly.Joanna`, `Polly.Vicki`, `alice`).
    pub voice: String,
    /// BCP-47 speech language tag (e.g. `en-US`, `de-DE`).
    pub language: String,
    /// True when the requested language had no TTS voice and fell back to English.
    pub fell_back_to_english: bool,
}

/// Resolves a reader language + optional preferred voice with automatic English fallback.
pub fn resolve_spoken_voice(language: &str, preferred_voice: Option<&str>) -> SpokenVoice {
    let norm = language.trim().to_ascii_lowercase();
    let (default_voice, bcp47, fallback) = match norm.as_str() {
        "" | "en" | "en-us" => ("Polly.Joanna", "en-US", false),
        "en-gb" => ("Polly.Amy", "en-GB", false),
        "de" | "de-de" => ("Polly.Vicki", "de-DE", false),
        "fr" | "fr-fr" => ("Polly.Lea", "fr-FR", false),
        "es" | "es-es" => ("Polly.Lucia", "es-ES", false),
        "pt" | "pt-br" => ("Polly.Camila", "pt-BR", false),
        "ja" | "ja-jp" => ("Polly.Mizuki", "ja-JP", false),
        "zh" | "zh-cn" => ("Polly.Zhiyu", "cmn-CN", false),
        // Unsupported language (e.g. Persian "fa") falls back cleanly to English.
        _ => ("Polly.Joanna", "en-US", true),
    };
    let voice = preferred_voice
        .map(str::trim)
        .filter(|v| !v.is_empty() && !fallback)
        .unwrap_or(default_voice)
        .to_owned();
    SpokenVoice {
        voice,
        language: bcp47.to_owned(),
        fell_back_to_english: fallback,
    }
}

/// `c` if XML 1.0 can carry it and a voice can be given it, else a space (Node
/// `Common/Utils/Call/CallSpeech.ts` `isSpeakable`): tab, line feed, carriage return
/// and everything from space up, but DEL, the C1 controls, U+FFFE and U+FFFF.
fn speakable(c: char) -> char {
    match c {
        '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}'..='\u{9f}' => ' ',
        '\u{fffe}' | '\u{ffff}' => ' ',
        c => c,
    }
}

/// Where the terminal colour or cursor code starting at `start` ends — `ESC [`, its
/// parameters, its intermediates, its final character — if one starts there (Node
/// `CallSpeech.ts` `TERMINAL_CODE`).
fn terminal_code_end(chars: &[char], start: usize) -> Option<usize> {
    if chars.get(start..start + 2)? != ['\u{1b}', '['] {
        return None;
    }
    let mut end = start + 2;
    while chars
        .get(end)
        .is_some_and(|c| matches!(c, '\u{30}'..='\u{3f}'))
    {
        end += 1;
    }
    while chars
        .get(end)
        .is_some_and(|c| matches!(c, '\u{20}'..='\u{2f}'))
    {
        end += 1;
    }
    chars
        .get(end)
        .filter(|c| matches!(c, '\u{40}'..='\u{7e}'))
        .map(|_| end + 1)
}

/// `text` in characters TwiML can carry (Node `CallSpeech.ts` `toTwimlText`): a
/// terminal colour code goes whole, and every other character XML has no place for
/// becomes a space. A title copied from a log line would otherwise make the TwiML
/// unreadable to Twilio, and the call would not be made.
fn to_twiml_text(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if let Some(end) = terminal_code_end(&chars, index) {
            index = end;
            continue;
        }
        out.push(speakable(chars[index]));
        index += 1;
    }
    out
}

/// A text node as Twilio's TwiML builder (xmlbuilder) writes it: `&`, `<`, `>` and
/// carriage returns escaped, quotes as they are.
fn escape_twiml_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match speakable(c) {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
    out
}

/// An attribute value as xmlbuilder writes it: `&`, `<`, `"`, tab, line feed and
/// carriage return escaped.
fn escape_twiml_attribute(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match speakable(c) {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
    out
}

/// How long a text is once Twilio's builder has escaped it, as Node measures it
/// (`CallService.ts` `getTwimlTextLength`): `&` five characters, `<` and `>` four.
fn twiml_text_length(text: &str) -> usize {
    let escapes: usize = text
        .chars()
        .map(|c| match c {
            '&' => 4,
            '<' | '>' => 3,
            _ => 0,
        })
        .sum();
    utf16_len(text) + escapes
}

/// The seconds a prompt listens for a key: its step's, at most a minute, or 5 when
/// it names none (Node `CallService.ts`: `timeoutInSeconds || 5`).
fn prompt_timeout_seconds(timeout_seconds: u32) -> u32 {
    match timeout_seconds {
        0 => CALL_DEFAULT_PROMPT_TIMEOUT_SECONDS,
        seconds => seconds.min(MAX_PROMPT_TIMEOUT_SECONDS),
    }
}

/// Renders `steps` to TwiML with each spoken text as `say` returns it. `say` is handed
/// every text that has words, in characters TwiML carries and in document order; a
/// text without words is no `<Say>` at all (Node `CallTwimlSpeech.ts` `sayInto`).
fn render_twiml(
    steps: &[TwimlStep],
    voice: &SpokenVoice,
    say: &mut dyn FnMut(String) -> String,
) -> String {
    let say_open = format!(
        r#"<Say voice="{}" language="{}">"#,
        escape_twiml_attribute(&voice.voice),
        escape_twiml_attribute(&voice.language)
    );
    let mut say_into = |out: &mut String, text: &str| {
        let text = to_twiml_text(text);
        if !text.trim().is_empty() {
            out.push_str(&say_open);
            out.push_str(&escape_twiml_text(&say(text)));
            out.push_str("</Say>");
        }
    };
    let mut out = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#);

    for step in steps {
        match step {
            TwimlStep::Say { message } => say_into(&mut out, message),
            TwimlStep::Pause { seconds } => {
                let secs = (*seconds).clamp(1, 60);
                out.push_str(&format!(r#"<Pause length="{secs}"/>"#));
            }
            TwimlStep::Gather {
                action_url,
                num_digits,
                timeout_seconds,
                intro_message,
                no_input_message,
            } => {
                out.push_str(&format!(
                    r#"<Gather input="dtmf" numDigits="{}" timeout="{}" action="{}" method="POST" finishOnKey="{CALL_KEYPAD_FINISH_ON_KEY}">"#,
                    (*num_digits).max(1),
                    prompt_timeout_seconds(*timeout_seconds),
                    escape_twiml_attribute(action_url)
                ));
                say_into(&mut out, intro_message);
                out.push_str("</Gather>");
                say_into(&mut out, no_input_message.as_deref().unwrap_or_default());
            }
            TwimlStep::Dial {
                phone_number,
                caller_id,
            } => {
                out.push_str("<Dial");
                if let Some(cid) = caller_id.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!(r#" callerId="{}""#, escape_twiml_attribute(cid)));
                }
                out.push_str(&format!(
                    "><Number>{}</Number></Dial>",
                    escape_twiml_text(phone_number)
                ));
            }
            TwimlStep::Hangup => out.push_str("<Hangup/>"),
        }
    }

    out.push_str("</Response>");
    out
}

/// Builds a complete TwiML XML document fitted within `MAX_CALL_TWIML_LENGTH`
/// (`4,000` characters, which Twilio refuses to exceed) as Node's
/// `CallService.generateFittedTwiml` does: when the TwiML is over, its spoken texts
/// are cut to about the same length with water-level shrinking, each ending with
/// [`TRUNCATED_TEXT_NOTE_PLAIN`], measured as Twilio's builder escapes them; the TwiML
/// is built again and its texts cut shorter by what it is still over, at most 4 times.
/// TwiML whose markup alone is over the limit is returned as it is.
pub fn build_twiml_for_call(
    steps: &[TwimlStep],
    language: &str,
    preferred_voice: Option<&str>,
) -> String {
    let voice = resolve_spoken_voice(language, preferred_voice);
    let mut spoken: Vec<String> = Vec::new();
    let twiml = render_twiml(steps, &voice, &mut |text| {
        spoken.push(text.clone());
        text
    });
    if utf16_len(&twiml) <= MAX_CALL_TWIML_LENGTH {
        return twiml;
    }

    // What the TwiML takes besides its texts: each text one character.
    let overhead = utf16_len(&render_twiml(steps, &voice, &mut |_| "x".to_owned())) - spoken.len();
    let mut budget = MAX_CALL_TWIML_LENGTH.checked_sub(overhead);
    let mut fitted_twiml = twiml;

    for _ in 0..MAX_TWIML_FIT_ATTEMPTS {
        // No cut of the texts fits markup that alone is over the limit.
        let Some(text_budget) = budget.filter(|b| *b > 0) else {
            break;
        };
        let mut fitted = fit_texts_to_budget(
            &spoken,
            text_budget,
            |text, _| twiml_text_length(text),
            |_| TRUNCATED_TEXT_NOTE_PLAIN,
        )
        .into_iter();
        fitted_twiml = render_twiml(steps, &voice, &mut |_| fitted.next().unwrap_or_default());
        let length = utf16_len(&fitted_twiml);
        if length <= MAX_CALL_TWIML_LENGTH {
            return fitted_twiml;
        }
        budget = text_budget.checked_sub(length - MAX_CALL_TWIML_LENGTH);
    }

    fitted_twiml
}

/// The hex HMAC-SHA256 of an on-call keypad action (`"{timeline_id}:{action}:{expires}"`).
fn keypad_signature_hex(secret: &str, timeline_id: &str, action: &str, expires_at: i64) -> String {
    let payload = format!("{timeline_id}:{action}:{expires_at}");
    hex::encode(hmac_sha256(secret.as_bytes(), payload.as_bytes()))
}

/// Signs an on-call DTMF keypad action token (`HMAC-SHA256(secret, "{timeline_id}:{action}:{expires}")`).
pub fn sign_keypad_token(secret: &str, timeline_id: &str, action: &str, expires_at: i64) -> String {
    let signature = keypad_signature_hex(secret, timeline_id, action, expires_at);
    format!("{expires_at}.{signature}")
}

/// Verifies an on-call DTMF keypad action token in constant time and checks expiration.
pub fn verify_keypad_token(
    secret: &str,
    timeline_id: &str,
    action: &str,
    token: &str,
    now_secs: i64,
) -> bool {
    let Some((exp_str, presented_hex)) = token.split_once('.') else {
        return false;
    };
    let Ok(expires_at) = exp_str.parse::<i64>() else {
        return false;
    };
    if expires_at < now_secs {
        return false;
    }
    let expected_hex = keypad_signature_hex(secret, timeline_id, action, expires_at);
    bool::from(presented_hex.as_bytes().ct_eq(expected_hex.as_bytes()))
}

// ============================================================================
// 2. TwilioWebhookSignature (HMAC-SHA1 Base64 + Dual-Lock :token)
// ============================================================================

/// Computes Twilio's `X-Twilio-Signature`: `base64(HMAC-SHA1(auth_token, url + sorted_params))`.
pub fn compute_twilio_signature(
    auth_token: &str,
    url: &str,
    params: &BTreeMap<String, Vec<String>>,
) -> String {
    let mut data = String::from(url);
    for (k, values) in params {
        for v in values {
            data.push_str(k);
            data.push_str(v);
        }
    }
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, auth_token.as_bytes());
    STANDARD.encode(hmac::sign(&key, data.as_bytes()))
}

/// Verifies Twilio's `X-Twilio-Signature` header against candidate public URLs
/// (reconstructed from forwarded headers + ingress `/api/notification` -> `/notification` rewrite)
/// AND optional dual-lock URL `:token` in constant time.
pub fn verify_twilio_webhook_signature(
    auth_token: &str,
    signature_header: &str,
    candidate_urls: &[String],
    params: &BTreeMap<String, Vec<String>>,
    expected_url_token: Option<&str>,
    presented_url_token: Option<&str>,
) -> bool {
    if auth_token.is_empty() || signature_header.trim().is_empty() {
        return false;
    }
    if let Some(exp_tok) = expected_url_token {
        let pres = presented_url_token.unwrap_or("");
        if exp_tok.is_empty() || !bool::from(pres.as_bytes().ct_eq(exp_tok.as_bytes())) {
            return false;
        }
    }
    let sig = signature_header.trim();
    candidate_urls.iter().any(|url| {
        let expected = compute_twilio_signature(auth_token, url, params);
        bool::from(expected.as_bytes().ct_eq(sig.as_bytes()))
    })
}

/// Masks a Twilio Account SID (`AC…1234`) for refusal logs without leaking secrets.
pub fn mask_twilio_account_sid(sid: &str) -> String {
    let clean: String = sid.chars().filter(char::is_ascii_alphanumeric).collect();
    if clean.len() != 34 {
        return "invalid Twilio account SID".to_owned();
    }
    format!("{}…{}", &clean[..2], &clean[clean.len() - 4..])
}

/// Rewrites internal `/api/notification/...` path to public `/notification/...` path for signature verification.
pub fn rewrite_twilio_public_path(path: &str) -> String {
    if path == "/api/notification" {
        "/notification".to_owned()
    } else if let Some(rest) = path.strip_prefix("/api/notification/") {
        format!("/notification/{rest}")
    } else if let Some(rest) = path.strip_prefix("/api/notification?") {
        format!("/notification?{rest}")
    } else {
        path.to_owned()
    }
}

/// Appends `#rc=3&rp=ct,5xx` to a Twilio status callback URL if not already present.
pub fn with_twilio_callback_retry_fragment(url: &str) -> String {
    if url.contains('#') {
        url.to_owned()
    } else {
        format!("{url}{TWILIO_CALLBACK_RETRY_FRAGMENT}")
    }
}

// ============================================================================
// 3. Twilio SMS & Voice Client
// ============================================================================

/// When a request to Twilio is sent again (Node
/// `App/FeatureSet/Notification/Utils/TwilioHttpClient.ts`): when Twilio answered
/// `429` — it turned the request away before anything was sent — and when the request
/// never reached Twilio. No other answer, and no request that may have gone out, is
/// sent again, so no SMS or call goes out twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwilioRetryPolicy {
    /// Re-sends after a `429 Too Many Requests` (`TWILIO_MAX_RETRIES_ON_TOO_MANY_REQUESTS`, `5`).
    pub max_retries_on_too_many_requests: u32,
    /// The longest wait before a re-send after a `429` (`TWILIO_MAX_RETRY_DELAY_IN_MS`,
    /// `3s`): twilio-node's full jitter below `min(this, 100ms × 2^n)` before the `n`-th.
    pub max_retry_delay: Duration,
    /// Re-sends of a request that never reached Twilio (#12947).
    pub never_reached: NeverReachedRetry,
}

impl Default for TwilioRetryPolicy {
    fn default() -> Self {
        Self {
            max_retries_on_too_many_requests: 5,
            max_retry_delay: Duration::from_secs(3),
            never_reached: NeverReachedRetry::default(),
        }
    }
}

impl TwilioRetryPolicy {
    /// The wait before the `retry`-th re-send after a `429`.
    fn too_many_requests_wait(&self, retry: u32) -> Duration {
        let ceiling = Duration::from_millis(100)
            .saturating_mul(2u32.saturating_pow(retry))
            .min(self.max_retry_delay);
        ceiling.mul_f64(random_fraction())
    }
}

/// A random fraction in `[0, 1)`: zero should the system RNG ever fail, which only
/// takes the jitter out of a wait.
fn random_fraction() -> f64 {
    let mut bytes = [0u8; 4];
    let _ = aws_lc_rs::rand::fill(&mut bytes);
    f64::from(u32::from_be_bytes(bytes)) / 4_294_967_296.0
}

/// Twilio REST API v2010 client (SMS, Voice Call, Phone Numbers).
#[derive(Debug, Clone)]
pub struct TwilioClient {
    /// Twilio Account SID (`AC...`).
    pub account_sid: String,
    /// Twilio Auth Token.
    pub auth_token: String,
    /// Default From E.164 number.
    pub from_number: String,
    /// Base URL (`https://api.twilio.com` or local mock server URL).
    pub base_url: String,
    /// When a request is sent again.
    pub retry: TwilioRetryPolicy,
    client: Client,
}

/// The body of Twilio's 2xx answer; any other answer is its refusal.
async fn twilio_answer(response: Response) -> Result<String, TelephonyError> {
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if status.is_success() {
        Ok(text)
    } else {
        Err(TelephonyError::Provider {
            provider: "Twilio".to_owned(),
            status_code: status.as_u16(),
            message: text,
        })
    }
}

/// The `sid` of the message or call Twilio took: empty when its 2xx answer names none,
/// for a message Twilio took must not be sent again.
async fn created_sid(response: Response) -> Result<String, TelephonyError> {
    let parsed: Value = serde_json::from_str(&twilio_answer(response).await?).unwrap_or_default();
    Ok(parsed
        .get("sid")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned())
}

/// Twilio's 2xx answer as the JSON a number search or purchase reads.
async fn twilio_json(response: Response) -> Result<Value, TelephonyError> {
    serde_json::from_str(&twilio_answer(response).await?).map_err(invalid_twilio_json)
}

fn invalid_twilio_json(error: serde_json::Error) -> TelephonyError {
    TelephonyError::Transport(format!("Twilio answered with invalid JSON: {error}"))
}

impl TwilioClient {
    /// Creates a new non-redirecting Twilio client.
    pub fn new(
        account_sid: impl Into<String>,
        auth_token: impl Into<String>,
        from_number: impl Into<String>,
        base_url: Option<String>,
    ) -> Self {
        Self::from_parts(
            account_sid.into(),
            auth_token.into(),
            from_number.into(),
            base_url,
        )
    }

    fn from_parts(
        account_sid: String,
        auth_token: String,
        from_number: String,
        base_url: Option<String>,
    ) -> Self {
        Self {
            account_sid,
            auth_token,
            from_number,
            base_url: base_url.unwrap_or_else(|| TWILIO_API_BASE_URL.to_owned()),
            retry: TwilioRetryPolicy::default(),
            client: non_redirecting_client(Duration::from_secs(30)),
        }
    }

    /// The URL of `resource` under the account (`/2010-04-01/Accounts/{sid}/{resource}`).
    fn account_url(&self, resource: &str) -> String {
        format!(
            "{}/2010-04-01/Accounts/{}/{resource}",
            self.base_url.trim_end_matches('/'),
            path_segment(&self.account_sid)
        )
    }

    /// Sends the request `request` builds — afresh for every try — with the account's
    /// Basic auth, again as [`TwilioRetryPolicy`] has it.
    async fn send(
        &self,
        request: &(dyn Fn() -> RequestBuilder + Sync),
    ) -> Result<Response, TelephonyError> {
        let first_tried_at = Instant::now();
        let mut too_many_requests_retries = 0;
        let mut never_reached_retries = 0;
        loop {
            let wait = match request()
                .basic_auth(&self.account_sid, Some(&self.auth_token))
                .send()
                .await
            {
                Ok(response)
                    if response.status() == StatusCode::TOO_MANY_REQUESTS
                        && too_many_requests_retries
                            < self.retry.max_retries_on_too_many_requests =>
                {
                    too_many_requests_retries += 1;
                    self.retry.too_many_requests_wait(too_many_requests_retries)
                }
                Ok(response) => return Ok(response),
                Err(error) => {
                    let Some(wait) = self.retry.never_reached.wait_after(
                        &error,
                        never_reached_retries,
                        first_tried_at,
                    ) else {
                        return Err(TelephonyError::Transport(error.to_string()));
                    };
                    never_reached_retries += 1;
                    wait
                }
            };
            tokio::time::sleep(wait).await;
        }
    }

    /// Sends an SMS fitted to `MAX_SMS_LENGTH` (`1,600`) with GSM-7 truncation note.
    pub async fn send_sms(
        &self,
        to: &str,
        body: &str,
        status_callback_url: Option<&str>,
    ) -> Result<String, TelephonyError> {
        let fitted = fit_text_to_length(body, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN);
        let url = self.account_url("Messages.json");
        // In the order twilio-node writes Node's `messages.create`.
        let mut form = vec![("To", to.to_owned())];
        if let Some(cb) = status_callback_url {
            form.push(("StatusCallback", with_twilio_callback_retry_fragment(cb)));
        }
        form.push(("From", self.from_number.clone()));
        form.push(("Body", fitted));
        created_sid(self.send(&|| self.client.post(&url).form(&form)).await?).await
    }

    /// Places a Twilio voice call as Node's `CallService.makeCall` places it: its
    /// fitted TwiML (`<= 4,000`); its status posted to `status_callback_url` when it
    /// completes (`#rc=3&rp=ct,5xx` retry fragment added); and, given
    /// `voicemail_callback_url`, answering-machine detection run alongside the call
    /// (`DetectMessageEnd`, `AsyncAmd`), whose answer is posted there, so the person
    /// who picks up hears the call at once.
    pub async fn make_call(
        &self,
        to: &str,
        steps: &[TwimlStep],
        language: &str,
        preferred_voice: Option<&str>,
        status_callback_url: Option<&str>,
        voicemail_callback_url: Option<&str>,
    ) -> Result<String, TelephonyError> {
        let twiml = build_twiml_for_call(steps, language, preferred_voice);
        let url = self.account_url("Calls.json");
        // In the order twilio-node writes Node's `calls.create`.
        let mut form = vec![("To", to.to_owned()), ("From", self.from_number.clone())];
        if let Some(cb) = status_callback_url {
            form.push(("StatusCallback", with_twilio_callback_retry_fragment(cb)));
            form.push(("StatusCallbackEvent", "completed".to_owned()));
            form.push(("StatusCallbackMethod", "POST".to_owned()));
        }
        if let Some(cb) = voicemail_callback_url {
            form.push(("MachineDetection", TWILIO_MACHINE_DETECTION_MODE.to_owned()));
            form.push(("AsyncAmd", "true".to_owned()));
            form.push((
                "AsyncAmdStatusCallback",
                with_twilio_callback_retry_fragment(cb),
            ));
            form.push(("AsyncAmdStatusCallbackMethod", "POST".to_owned()));
        }
        form.push(("Twiml", twiml));
        created_sid(self.send(&|| self.client.post(&url).form(&form)).await?).await
    }

    /// Searches available phone numbers in a country (`US`, `GB`, etc.).
    pub async fn search_available_numbers(
        &self,
        country_iso: &str,
        area_code: Option<&str>,
    ) -> Result<Vec<AvailablePhoneNumber>, TelephonyError> {
        let mut url = self.account_url(&format!(
            "AvailablePhoneNumbers/{}/Local.json",
            path_segment(&country_iso.trim().to_ascii_uppercase())
        ));
        if let Some(ac) = area_code.filter(|s| !s.is_empty()) {
            url.push_str("?AreaCode=");
            url.push_str(&path_segment(ac));
        }
        let body = twilio_json(self.send(&|| self.client.get(&url)).await?).await?;
        let nums = body
            .get("available_phone_numbers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        Some(AvailablePhoneNumber {
                            phone_number: item.get("phone_number")?.as_str()?.to_owned(),
                            friendly_name: item
                                .get("friendly_name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            iso_country: item
                                .get("iso_country")
                                .and_then(Value::as_str)
                                .unwrap_or(country_iso)
                                .to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(nums)
    }

    /// Purchases a phone number and configures optional voice webhook URL.
    pub async fn purchase_number(
        &self,
        phone_number: &str,
        voice_url: Option<&str>,
    ) -> Result<PurchasedPhoneNumber, TelephonyError> {
        let url = self.account_url("IncomingPhoneNumbers.json");
        let mut form = vec![("PhoneNumber", phone_number.to_owned())];
        if let Some(vu) = voice_url {
            form.push(("VoiceUrl", vu.to_owned()));
        }
        let body = twilio_json(self.send(&|| self.client.post(&url).form(&form)).await?).await?;
        Ok(PurchasedPhoneNumber {
            sid: body
                .get("sid")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            phone_number: body
                .get("phone_number")
                .and_then(Value::as_str)
                .unwrap_or(phone_number)
                .to_owned(),
        })
    }

    /// Idempotently releases a purchased phone number (HTTP `404` counts as already released).
    pub async fn release_number(&self, incoming_number_sid: &str) -> Result<bool, TelephonyError> {
        let url = self.account_url(&format!(
            "IncomingPhoneNumbers/{}.json",
            path_segment(incoming_number_sid)
        ));
        let response = self.send(&|| self.client.delete(&url)).await?;
        if response.status() == StatusCode::NOT_FOUND {
            // Idempotent: number was already released.
            return Ok(false);
        }
        twilio_answer(response).await.map(|_| true)
    }
}

/// Phone number search result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailablePhoneNumber {
    /// E.164 phone number.
    pub phone_number: String,
    /// Human-readable display number.
    pub friendly_name: String,
    /// ISO-3166 alpha-2 country code.
    pub iso_country: String,
}

/// Purchased phone number handle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchasedPhoneNumber {
    /// Provider phone number resource SID.
    pub sid: String,
    /// E.164 phone number.
    pub phone_number: String,
}

// ============================================================================
// 4. Call & SMS Gateway (`version: 1`, 3 attempts `[1s, 4s]`, Dual-Lock Callback)
// ============================================================================

/// Event type dispatched to the Call & SMS Gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallAndSmsGatewayEvent {
    /// Outbound SMS message.
    Sms,
    /// Outbound voice call.
    Call,
    /// Connectivity test event (gateway returns 2xx without dialing).
    Test,
}

impl CallAndSmsGatewayEvent {
    /// Header string sent in `X-OneUptime-Event`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sms => "sms",
            Self::Call => "call",
            Self::Test => "test",
        }
    }
}

/// Localized spoken call content attached in `inLanguage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayInLanguage {
    /// BCP-47 language code (e.g. `de`, `pt`, `zh-TW`).
    pub language: String,
    /// Localized call script fitted to `MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH`.
    pub message: String,
}

/// On-call action links passed to the Call & SMS Gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayActionLinks {
    /// Signed acknowledge action link.
    pub acknowledge: String,
    /// Signed escalate action link.
    pub escalate: String,
    /// Signed resolve action link.
    pub resolve: String,
}

/// Input to construct a Call & SMS Gateway `version: 1` JSON payload.
#[derive(Debug, Clone)]
pub struct GatewayPayloadInput {
    /// `sms` or `call`.
    pub event: CallAndSmsGatewayEvent,
    /// Stable message ID across retries.
    pub id: String,
    /// Creation timestamp.
    pub sent_at: DateTime<Utc>,
    /// Recipient E.164 number (`None` for `Test`).
    pub to: Option<String>,
    /// Message text (fitted to `16,384` chars).
    pub message: String,
    /// Marks OTP / sensitive messages so gateways redact logs.
    pub is_sensitive: bool,
    /// Optional project `(id, name)` reference.
    pub project: Option<(String, String)>,
    /// Optional on-call action links.
    pub actions: Option<GatewayActionLinks>,
    /// Optional localized spoken text (calls only).
    pub in_language: Option<GatewayInLanguage>,
    /// Optional signed status callback URL.
    pub status_callback_url: Option<String>,
}

/// A message as a gateway request carries it (Node `fitMessage`).
fn fit_gateway_message(message: &str) -> String {
    fit_text_to_length(
        message,
        MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH,
        TRUNCATED_TEXT_NOTE_PLAIN,
    )
}

/// Builds the contract `version: 1` Call & SMS Gateway JSON payload as Node's
/// `Common/Types/CallAndSMS/CallAndSmsGatewayPayload.ts` does. `sentAt` is
/// `toISOString()` (UTC, milliseconds); a call's `inLanguage` needs a language and a
/// message with words, and its message is fitted as written; `statusCallbackUrl` is
/// there only when there is one. A `Test` event is the fixed test request
/// (`buildCallAndSmsGatewayTestPayload`): to nobody, saying the gateway should answer
/// 2xx and send nothing.
pub fn build_call_and_sms_gateway_payload(input: &GatewayPayloadInput) -> Value {
    let sent_at = input.sent_at.to_rfc3339_opts(SecondsFormat::Millis, true);
    if input.event == CallAndSmsGatewayEvent::Test {
        return json!({
            "version": CALL_AND_SMS_GATEWAY_PAYLOAD_VERSION,
            "event": CallAndSmsGatewayEvent::Test.as_str(),
            "id": input.id,
            "sentAt": sent_at,
            "to": null,
            "message": CALL_AND_SMS_GATEWAY_TEST_MESSAGE,
            "isSensitive": false,
            "project": null,
            "actions": null,
            "inLanguage": null,
        });
    }
    let in_language = match (input.event, &input.in_language) {
        (CallAndSmsGatewayEvent::Call, Some(il))
            if !il.language.trim().is_empty() && !il.message.trim().is_empty() =>
        {
            json!({
                "language": il.language.trim(),
                "message": fit_gateway_message(&il.message),
            })
        }
        _ => Value::Null,
    };

    let mut payload = Map::new();
    payload.insert(
        "version".to_owned(),
        Value::from(CALL_AND_SMS_GATEWAY_PAYLOAD_VERSION),
    );
    payload.insert("event".to_owned(), Value::from(input.event.as_str()));
    payload.insert("id".to_owned(), Value::from(input.id.as_str()));
    payload.insert("sentAt".to_owned(), Value::from(sent_at));
    payload.insert("to".to_owned(), json!(input.to));
    payload.insert(
        "message".to_owned(),
        Value::from(fit_gateway_message(&input.message)),
    );
    payload.insert("isSensitive".to_owned(), Value::from(input.is_sensitive));
    payload.insert(
        "project".to_owned(),
        json!(input
            .project
            .as_ref()
            .map(|(id, name)| json!({ "id": id, "name": name }))),
    );
    payload.insert("actions".to_owned(), json!(input.actions));
    payload.insert("inLanguage".to_owned(), in_language);
    if let Some(url) = input
        .status_callback_url
        .as_deref()
        .filter(|u| !u.is_empty())
    {
        payload.insert("statusCallbackUrl".to_owned(), Value::from(url));
    }
    Value::Object(payload)
}

/// Outcome of posting to the Call & SMS Gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewaySendOutcome {
    /// True when the gateway accepted the request with 2xx.
    pub delivered: bool,
    /// Last HTTP status code received.
    pub status_code: Option<u16>,
    /// Total attempts executed (`1..=3`).
    pub attempts: u32,
    /// Human-readable delivery or error message.
    pub message: String,
}

/// Signed HTTP client for the installation's own Call & SMS Gateway (3 attempts `[1s, 4s]`).
#[derive(Debug, Clone)]
pub struct CallAndSmsGatewayClient {
    /// Gateway endpoint URL.
    pub url: String,
    /// Shared HMAC-SHA256 signing secret.
    pub secret: String,
    /// Retry delays before attempt 2 and attempt 3 (default `[1s, 4s]`).
    pub retry_delays: [Duration; 2],
    client: Client,
}

impl CallAndSmsGatewayClient {
    /// Creates a new Call & SMS Gateway client with default `[1s, 4s]` retry schedule.
    pub fn new(url: impl Into<String>, secret: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            secret: secret.into(),
            retry_delays: CALL_AND_SMS_GATEWAY_RETRY_DELAYS,
            // One attempt waits 10s for its answer (`SIGNED_WEBHOOK_REQUEST_TIMEOUT_MS`).
            client: non_redirecting_client(Duration::from_secs(10)),
        }
    }

    /// Sends a signed payload (`X-OneUptime-Event`, `X-OneUptime-Signature: sha256=<hex>`)
    /// as Node's `CallAndSmsGatewayService` and `SignedWebhookPost` do: a body of more than
    /// `200,000` characters is not sent; up to 3 attempts, retrying only transport failures
    /// and `408 | 429 | 5xx`; the outcome is told in Node's words.
    pub async fn send(&self, event: CallAndSmsGatewayEvent, payload: &Value) -> GatewaySendOutcome {
        let body = payload.to_string();
        if utf16_len(&body) > MAX_SIGNED_WEBHOOK_BODY_LENGTH {
            return GatewaySendOutcome {
                delivered: false,
                status_code: None,
                attempts: 0,
                message: format!(
                    "Not sent: the request for {CALL_AND_SMS_GATEWAY_NAME} is longer than {MAX_SIGNED_WEBHOOK_BODY_LENGTH} characters."
                ),
            };
        }

        let signature = sign_oneuptime_webhook(&self.secret, body.as_bytes());
        let mut status_code = None;
        let mut attempts = 0u32;

        for attempt in 0..=self.retry_delays.len() {
            if attempt > 0 {
                tokio::time::sleep(self.retry_delays[attempt - 1]).await;
            }
            attempts += 1;
            let res = self
                .client
                .post(&self.url)
                .header(http::header::CONTENT_TYPE, "application/json")
                .header(http::header::USER_AGENT, CALL_AND_SMS_GATEWAY_USER_AGENT)
                .header("x-oneuptime-event", event.as_str())
                .header("x-oneuptime-signature", &signature)
                .body(body.clone())
                .send()
                .await;

            match res {
                Ok(resp) if resp.status().is_success() => {
                    let code = resp.status().as_u16();
                    return GatewaySendOutcome {
                        delivered: true,
                        status_code: Some(code),
                        attempts,
                        message: format!("Sent to {CALL_AND_SMS_GATEWAY_NAME} (HTTP {code})."),
                    };
                }
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    status_code = Some(code);
                    // Only a gateway that is down, overloaded or slow may answer otherwise.
                    if !(code == 408 || code == 429 || code >= 500) {
                        break;
                    }
                }
                Err(_) => status_code = None,
            }
        }

        let tries = if attempts > 1 {
            format!(" (tried {attempts} times)")
        } else {
            String::new()
        };
        let message = match status_code {
            Some(code) => {
                format!("Not delivered: {CALL_AND_SMS_GATEWAY_NAME} answered HTTP {code}{tries}.")
            }
            None => {
                format!("Not delivered: {CALL_AND_SMS_GATEWAY_NAME} could not be reached{tries}.")
            }
        };
        GatewaySendOutcome {
            delivered: false,
            status_code,
            attempts,
            message,
        }
    }
}

/// Verifies a dual-lock Call & SMS Gateway status callback: checks BOTH
/// `X-OneUptime-Signature: sha256=<hex>` AND constant-time URL `:token`.
pub fn verify_gateway_status_callback(
    secret: &str,
    signature_header: &str,
    raw_body: &[u8],
    expected_url_token: &str,
    presented_url_token: &str,
) -> bool {
    if expected_url_token.is_empty()
        || !bool::from(
            presented_url_token
                .as_bytes()
                .ct_eq(expected_url_token.as_bytes()),
        )
    {
        return false;
    }
    verify_sha256_signature(secret, raw_body, signature_header)
}

// ============================================================================
// 5. Alternative Telephony Provider Dispatcher (All 10 Alternative Providers)
// ============================================================================

/// Supported SMS / Outbound Voice telephony providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelephonyProviderKind {
    /// Native Twilio integration.
    Twilio,
    /// Self-hosted Call & SMS Gateway (`version: 1`).
    Gateway,
    /// Custom HTTP Template webhook provider.
    HttpTemplate,
    /// AWS End User Messaging SMS / Voice v2 (`pinpoint-sms-voice-v2`).
    AwsEndUserMessaging,
    /// Amazon SNS SMS (`sns`).
    AmazonSns,
    /// Telnyx Messaging / Call Control v2.
    Telnyx,
    /// Vonage SMS / Voice API.
    Vonage,
    /// Plivo SMS / Voice API.
    Plivo,
    /// Azure Communication Services (ACS).
    AzureAcs,
    /// Sinch SMS / Voice API.
    Sinch,
    /// SIP Voice Gateway HTTP bridge.
    SipVoiceGateway,
}

/// Configuration for dispatching through any alternative telephony provider.
#[derive(Debug, Clone)]
pub struct AlternativeProviderConfig {
    /// Selected provider kind.
    pub kind: TelephonyProviderKind,
    /// Provider API base URL (e.g. `https://api.telnyx.com` or local mock URL).
    pub base_url: String,
    /// Primary credential (API key / Account ID / Access Key ID / Gateway secret).
    pub api_key: String,
    /// Optional secondary credential (Auth token / Secret Access Key / API Secret).
    pub api_secret: Option<String>,
    /// Sender number or identifier (`from`).
    pub from: String,
    /// Optional region (AWS providers) or service plan ID (Sinch).
    pub region_or_plan: Option<String>,
    /// Optional custom JSON body template for `HttpTemplate` (`{{to}}`, `{{message}}`, `{{from}}`).
    pub body_template: Option<String>,
}

/// Result of dispatching an SMS or Voice call via [`AlternativeTelephonyDispatcher`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDispatchResult {
    /// Provider kind used.
    pub provider: TelephonyProviderKind,
    /// Provider external message/call ID, if returned.
    pub external_id: Option<String>,
    /// HTTP status code returned by the provider.
    pub status_code: u16,
}

/// Where each provider's answer names the message or call it took, as Node's
/// `Providers/*` read them: HTTP template and Sinch SMS `id`, Telnyx `data.id` and
/// `data.call_control_id`, Plivo `message_uuid[0]` and `request_uuid`, Vonage
/// `message_uuid`, `messages[0].message-id` and `uuid`, AWS `MessageId`, Azure ACS
/// `value[0].messageId` and `callConnectionId`, Sinch and SIP voice gateway `callId`.
const PROVIDER_MESSAGE_ID_POINTERS: [&str; 13] = [
    "/id",
    "/data/id",
    "/data/call_control_id",
    "/message_uuid",
    "/message_uuid/0",
    "/request_uuid",
    "/request_uuid/0",
    "/messages/0/message-id",
    "/uuid",
    "/MessageId",
    "/value/0/messageId",
    "/callConnectionId",
    "/callId",
];

/// The ID a provider's answer gives the message or call it took.
fn provider_message_id(answer: &Value) -> Option<String> {
    PROVIDER_MESSAGE_ID_POINTERS.iter().find_map(|pointer| {
        let id = answer.pointer(pointer)?.as_str()?.trim();
        (!id.is_empty()).then(|| id.to_owned())
    })
}

fn aws_signing_error(error: EmailError) -> TelephonyError {
    TelephonyError::Validation(error.to_string())
}

/// Unified dispatcher across all alternative telephony providers.
#[derive(Debug, Clone)]
pub struct AlternativeTelephonyDispatcher {
    /// Waits before the second and third attempt to a Call & SMS Gateway (`[1s, 4s]`).
    pub gateway_retry_delays: [Duration; 2],
    /// When a request to Twilio is sent again.
    pub twilio_retry: TwilioRetryPolicy,
    client: Client,
}

impl Default for AlternativeTelephonyDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl AlternativeTelephonyDispatcher {
    /// Creates a new non-redirecting dispatcher.
    pub fn new() -> Self {
        Self {
            gateway_retry_delays: CALL_AND_SMS_GATEWAY_RETRY_DELAYS,
            twilio_retry: TwilioRetryPolicy::default(),
            client: non_redirecting_client(Duration::from_secs(20)),
        }
    }

    /// Dispatches an SMS (`is_call == false`) or voice call (`is_call == true`)
    /// through the configured alternative telephony provider.
    pub async fn dispatch(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: &str,
        is_call: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let fitted = if is_call {
            fit_gateway_message(message)
        } else {
            fit_text_to_length(message, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN)
        };
        let base = cfg.base_url.trim_end_matches('/');

        let request = match cfg.kind {
            TelephonyProviderKind::Twilio => {
                return self.dispatch_twilio(cfg, to, fitted, is_call).await;
            }
            TelephonyProviderKind::Gateway => {
                return self.dispatch_gateway(cfg, to, fitted, is_call).await;
            }
            TelephonyProviderKind::HttpTemplate => {
                let tpl = cfg
                    .body_template
                    .as_deref()
                    .unwrap_or(r#"{"to":"{{to}}","from":"{{from}}","message":"{{message}}"}"#);
                let rendered = tpl
                    .replace("{{to}}", &json_escape_inner(to))
                    .replace("{{from}}", &json_escape_inner(&cfg.from))
                    .replace("{{message}}", &json_escape_inner(&fitted));
                let request = self
                    .client
                    .post(base)
                    .header(http::header::CONTENT_TYPE, "application/json")
                    .body(rendered);
                if cfg.api_key.is_empty() {
                    request
                } else {
                    request.bearer_auth(&cfg.api_key)
                }
            }
            TelephonyProviderKind::AwsEndUserMessaging => {
                let region = cfg.region_or_plan.as_deref().unwrap_or("us-east-1");
                let target = if is_call {
                    "PinpointSMSVoiceV2.SendVoiceMessage"
                } else {
                    "PinpointSMSVoiceV2.SendTextMessage"
                };
                let body = json!({
                    "DestinationPhoneNumber": to,
                    "OriginationIdentity": cfg.from,
                    "MessageBody": fitted,
                })
                .to_string()
                .into_bytes();
                let url = format!("{base}/");
                let signed = sign_aws_sigv4(
                    "POST",
                    &url,
                    region,
                    "sms-voice",
                    &cfg.api_key,
                    cfg.api_secret.as_deref().unwrap_or(""),
                    None,
                    &body,
                    Utc::now(),
                )
                .map_err(aws_signing_error)?;
                self.client
                    .post(url)
                    .headers(signed)
                    .header(HeaderName::from_static("x-amz-target"), target)
                    .header(http::header::CONTENT_TYPE, "application/x-amz-json-1.0")
                    .body(body)
            }
            TelephonyProviderKind::AmazonSns => {
                let region = cfg.region_or_plan.as_deref().unwrap_or("us-east-1");
                let body = format!(
                    "Action=Publish&PhoneNumber={}&Message={}",
                    utf8_percent_encode(to, NON_ALPHANUMERIC),
                    utf8_percent_encode(&fitted, NON_ALPHANUMERIC)
                )
                .into_bytes();
                let url = format!("{base}/");
                let signed = sign_aws_sigv4(
                    "POST",
                    &url,
                    region,
                    "sns",
                    &cfg.api_key,
                    cfg.api_secret.as_deref().unwrap_or(""),
                    None,
                    &body,
                    Utc::now(),
                )
                .map_err(aws_signing_error)?;
                self.client
                    .post(url)
                    .headers(signed)
                    .header(
                        http::header::CONTENT_TYPE,
                        "application/x-www-form-urlencoded",
                    )
                    .body(body)
            }
            TelephonyProviderKind::Telnyx => {
                let path = if is_call { "/v2/calls" } else { "/v2/messages" };
                let body = if is_call {
                    json!({ "to": to, "from": cfg.from, "connection_id": cfg.region_or_plan.as_deref().unwrap_or("default"), "answering_machine_detection": "detect", "client_state": STANDARD.encode(fitted.as_bytes()) })
                } else {
                    json!({ "to": to, "from": cfg.from, "text": fitted })
                };
                self.client
                    .post(format!("{base}{path}"))
                    .bearer_auth(&cfg.api_key)
                    .json(&body)
            }
            TelephonyProviderKind::Vonage => {
                if is_call {
                    let body = json!({
                        "to": [{ "type": "phone", "number": to }],
                        "from": { "type": "phone", "number": cfg.from },
                        "ncco": [{ "action": "talk", "text": fitted }]
                    });
                    self.client
                        .post(format!("{base}/v1/calls"))
                        .bearer_auth(&cfg.api_key)
                        .json(&body)
                } else {
                    let body = json!({
                        "api_key": cfg.api_key,
                        "api_secret": cfg.api_secret.as_deref().unwrap_or(""),
                        "to": to,
                        "from": cfg.from,
                        "text": fitted
                    });
                    self.client.post(format!("{base}/sms/json")).json(&body)
                }
            }
            TelephonyProviderKind::Plivo => {
                let account = path_segment(&cfg.api_key);
                let (path, body) = if is_call {
                    (
                        format!("/v1/Account/{account}/Call/"),
                        json!({ "to": to, "from": cfg.from, "answer_url": format!("{base}/answer"), "text": fitted }),
                    )
                } else {
                    (
                        format!("/v1/Account/{account}/Message/"),
                        json!({ "dst": to, "src": cfg.from, "text": fitted }),
                    )
                };
                self.client
                    .post(format!("{base}{path}"))
                    .basic_auth(&cfg.api_key, cfg.api_secret.as_deref())
                    .json(&body)
            }
            TelephonyProviderKind::AzureAcs => {
                let path = if is_call {
                    "/calling/callConnections?api-version=2024-04-15"
                } else {
                    "/sms?api-version=2021-03-07"
                };
                let body = if is_call {
                    json!({ "targets": [{ "phoneNumber": { "value": to } }], "sourceCallerIdNumber": { "value": cfg.from }, "message": fitted })
                } else {
                    json!({ "from": cfg.from, "smsRecipients": [{ "to": to }], "message": fitted })
                };
                self.azure_acs_request(&format!("{base}{path}"), body.to_string(), &cfg.api_key)?
            }
            TelephonyProviderKind::Sinch => {
                let plan = path_segment(cfg.region_or_plan.as_deref().unwrap_or("plan"));
                let (path, body) = if is_call {
                    (
                        "/calling/v1/callouts".to_owned(),
                        json!({ "method": "ttsCallout", "ttsCallout": { "cli": cfg.from, "destination": { "type": "number", "endpoint": to }, "text": fitted } }),
                    )
                } else {
                    (
                        format!("/xms/v1/{plan}/batches"),
                        json!({ "from": cfg.from, "to": [to], "body": fitted }),
                    )
                };
                self.client
                    .post(format!("{base}{path}"))
                    .bearer_auth(&cfg.api_key)
                    .json(&body)
            }
            TelephonyProviderKind::SipVoiceGateway => {
                let body = json!({ "to": to, "from": cfg.from, "text": fitted, "mode": if is_call { "call" } else { "sms" } });
                self.client
                    .post(format!("{base}/v1/calls"))
                    .bearer_auth(&cfg.api_key)
                    .json(&body)
            }
        };

        let resp = request.send().await.map_err(request_error)?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(TelephonyError::Provider {
                provider: format!("{:?}", cfg.kind),
                status_code: status.as_u16(),
                message: text,
            });
        }
        let parsed: Value = serde_json::from_str(&text).unwrap_or_default();
        Ok(ProviderDispatchResult {
            provider: cfg.kind,
            external_id: provider_message_id(&parsed),
            status_code: status.as_u16(),
        })
    }

    /// A request to Azure Communication Services signed with its access key (HMAC-SHA256
    /// over method, path and query, date, host and body hash), as Node's
    /// `Providers/AzureAcs/AzureAcsAuth.ts` `signAzureAcsRequest` signs it. The key
    /// itself is never sent.
    fn azure_acs_request(
        &self,
        url: &str,
        body: String,
        access_key: &str,
    ) -> Result<RequestBuilder, TelephonyError> {
        let parsed = Url::parse(url).map_err(|e| {
            TelephonyError::Validation(format!("Azure Communication Services URL: {e}"))
        })?;
        let key = STANDARD.decode(access_key.trim()).map_err(|e| {
            TelephonyError::Validation(format!(
                "Azure Communication Services access key must be base64: {e}"
            ))
        })?;
        let date = Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        let content_hash = STANDARD.encode(Sha256::digest(body.as_bytes()));
        let string_to_sign = format!(
            "POST\n{}\n{date};{};{content_hash}",
            &parsed[Position::BeforePath..Position::AfterQuery],
            &parsed[Position::BeforeHost..Position::AfterPort]
        );
        let signature = STANDARD.encode(hmac_sha256(&key, string_to_sign.as_bytes()));
        Ok(self
            .client
            .post(parsed)
            .header(HeaderName::from_static("x-ms-date"), date)
            .header(HeaderName::from_static("x-ms-content-sha256"), content_hash)
            .header(
                http::header::AUTHORIZATION,
                format!(
                    "HMAC-SHA256 SignedHeaders=x-ms-date;host;x-ms-content-sha256&Signature={signature}"
                ),
            )
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(body))
    }

    /// Through Twilio, as [`TwilioClient`] sends.
    async fn dispatch_twilio(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: String,
        is_call: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let mut twilio = TwilioClient::from_parts(
            cfg.api_key.clone(),
            cfg.api_secret.clone().unwrap_or_default(),
            cfg.from.clone(),
            Some(cfg.base_url.clone()),
        );
        twilio.retry = self.twilio_retry;
        let sid = if is_call {
            twilio
                .make_call(
                    to,
                    &[TwimlStep::Say { message }, TwimlStep::Hangup],
                    "en-US",
                    None,
                    None,
                    None,
                )
                .await?
        } else {
            twilio.send_sms(to, &message, None).await?
        };
        Ok(ProviderDispatchResult {
            provider: TelephonyProviderKind::Twilio,
            external_id: Some(sid),
            status_code: 201,
        })
    }

    /// Through a Call & SMS Gateway, as [`CallAndSmsGatewayClient`] sends. The request's
    /// `id` is the message's provider ID (Node `GatewaySmsProvider.ts`): the gateway's
    /// status callbacks name it.
    async fn dispatch_gateway(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: String,
        is_call: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let mut gateway = CallAndSmsGatewayClient::new(cfg.base_url.clone(), cfg.api_key.clone());
        gateway.retry_delays = self.gateway_retry_delays;
        let event = if is_call {
            CallAndSmsGatewayEvent::Call
        } else {
            CallAndSmsGatewayEvent::Sms
        };
        let id = Uuid::new_v4().to_string();
        let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
            event,
            id: id.clone(),
            sent_at: Utc::now(),
            to: Some(to.to_owned()),
            message,
            is_sensitive: false,
            project: None,
            actions: None,
            in_language: None,
            status_callback_url: None,
        });
        let outcome = gateway.send(event, &payload).await;
        match outcome.status_code {
            Some(status_code) if outcome.delivered => Ok(ProviderDispatchResult {
                provider: TelephonyProviderKind::Gateway,
                external_id: Some(id),
                status_code,
            }),
            status_code => Err(TelephonyError::Provider {
                provider: "Gateway".to_owned(),
                status_code: status_code.unwrap_or(502),
                message: outcome.message,
            }),
        }
    }
}

fn json_escape_inner(s: &str) -> String {
    // A string serializes to a JSON string literal: its quotes are its first and last bytes.
    let encoded = Value::from(s).to_string();
    encoded[1..encoded.len() - 1].to_owned()
}

/// Computes Plivo's V3 signature (`X-Plivo-Signature-V3`) of a request as Node's
/// `Providers/Plivo/PlivoWebhookSignature.ts` `computePlivoV3Signature` does:
/// `base64(HMAC-SHA256(auth_token, canonical + "." + nonce))`, where `canonical` is the
/// URL's origin and path, its query sorted by key and value, and — for a POST — `"."`
/// and its form parameters sorted by key, each `key + value` (a key's values sorted).
fn plivo_v3_signature(
    auth_token: &str,
    url: &Url,
    post_params: &BTreeMap<String, Vec<String>>,
    nonce: &str,
) -> String {
    let mut query: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    query.sort();
    let mut canonical = format!("{}{}", url.origin().ascii_serialization(), url.path());
    if !query.is_empty() {
        let sorted: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
        canonical.push('?');
        canonical.push_str(&sorted.join("&"));
    }
    let post_part: String = post_params
        .iter()
        .map(|(key, values)| {
            let mut pairs: Vec<String> = values.iter().map(|v| format!("{key}{v}")).collect();
            pairs.sort();
            pairs.concat()
        })
        .collect();
    if !post_part.is_empty() {
        canonical.push('.');
        canonical.push_str(&post_part);
    }
    canonical.push('.');
    canonical.push_str(nonce);
    STANDARD.encode(hmac_sha256(auth_token.as_bytes(), canonical.as_bytes()))
}

/// Verifies Plivo's V3 webhook signature header — one or more comma-separated
/// signatures — in constant time, as Node's `verifyPlivoV3Signature` does. `post_params`
/// are a POST's form parameters (empty for a GET); a missing nonce, signature or token,
/// or a URL that cannot be read, never verifies.
pub fn verify_plivo_v3_signature(
    auth_token: &str,
    url: &str,
    post_params: &BTreeMap<String, Vec<String>>,
    nonce: &str,
    signature_header: &str,
) -> bool {
    let (auth_token, nonce, signature_header) =
        (auth_token.trim(), nonce.trim(), signature_header.trim());
    if auth_token.is_empty() || nonce.is_empty() || signature_header.is_empty() {
        return false;
    }
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    let expected = plivo_v3_signature(auth_token, &url, post_params, nonce);
    signature_header
        .split(',')
        .map(str::trim)
        .any(|candidate| bool::from(candidate.as_bytes().ct_eq(expected.as_bytes())))
}
