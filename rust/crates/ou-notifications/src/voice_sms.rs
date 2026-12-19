//! Twilio Voice/SMS, exact TwiML builder (`<= 4,000` characters), Twilio HMAC-SHA1
//! webhook signature & dual-lock callback verification, Call & SMS Gateway
//! (`version: 1`, `3` attempts `[1s, 4s]`), Alternative Telephony Provider
//! Dispatcher (all 10 alternative providers), and PhoneNumber lifecycle service.

use crate::email::{sign_aws_sigv4, EmailError};
use crate::messaging_push::{non_redirecting_client, NeverReachedRetry};
use crate::smpp_snpp::{
    send_smpp_sms, send_snpp_page, SmppSendRequest, SmppSettings, SnppSendRequest, SnppSettings,
    DEFAULT_SNPP_PORT, DEFAULT_SNPP_TIMEOUT,
};
use aws_lc_rs::hmac;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use http::{HeaderName, StatusCode};
use md5::Md5;
use ou_delivery_ledger::reason::ReasonSource;
use ou_http_kit::{
    sign_oneuptime_webhook, trusting_only, trusting_process_roots, verify_sha256_signature,
    PinnedDnsResolver, SsrfPolicy,
};
use ou_markdown::{
    fit_text_to_length, fit_texts_to_budget, utf16_len, MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH,
    MAX_CALL_TWIML_LENGTH, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN,
};
use parking_lot::Mutex;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::{redirect, Client, RequestBuilder, Response};
#[cfg(unix)]
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read as _};
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use thiserror::Error;
use url::{Host, Position, Url};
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
/// The file of the certificate authorities Twilio's requests trust alone (Node's
/// TwilioHttpClient reads `TWILIO_CA_BUNDLE`).
const TWILIO_CA_BUNDLE: &str = "TWILIO_CA_BUNDLE";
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

/// Why a call or an SMS failed, as OneUptime Health > Delivery counts it
/// (`NotificationDeliveryReason.fromError`, Twilio's source): Twilio's error code from its
/// answer, else the HTTP status the provider answered. `None` when it says neither, as for a
/// provider that was never reached.
pub fn telephony_failure_reason(error: &TelephonyError) -> Option<String> {
    let TelephonyError::Provider {
        provider,
        status_code,
        message,
    } = error
    else {
        return None;
    };
    if provider == "Twilio" {
        let code = serde_json::from_str::<Value>(message)
            .ok()
            .and_then(|answer| match answer.get("code")? {
                Value::Number(code) => code.as_i64().map(|code| code.to_string()),
                Value::String(code) => Some(code.clone()),
                _ => None,
            });
        if let Some(reason) =
            code.and_then(|code| ou_delivery_ledger::reason::of(ReasonSource::Twilio, &code))
        {
            return Some(reason);
        }
    }
    ou_delivery_ledger::reason::of_http_status(*status_code)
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
    /// Spoken message with optional record number (`INC-42`) and/or verification code
    /// (`482913`) rendered with SSML `<say-as interpret-as="characters">` + `<break>`
    /// for SSML-capable voices and spaced-letter fallback otherwise (`CallSpeech.ts`).
    SaySpoken {
        /// Text to speak.
        message: String,
        /// Optional record number (e.g. `"INC-42"`, `"#42"`) whose prefix is spelled out.
        #[serde(default)]
        record_number: Option<String>,
        /// Optional verification code (e.g. `"482913"`) whose characters are paced out.
        #[serde(default)]
        code: Option<String>,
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

/// Pause between spoken verification code characters (`CALL_CODE_PAUSE`).
pub const CALL_CODE_PAUSE: &str = "500ms";

/// Separator between verification code characters when no SSML is used (`CALL_CODE_CHARACTER_SEPARATOR`).
pub const CALL_CODE_CHARACTER_SEPARATOR: &str = "  ";

/// Spoken form of the product name (`ONEUPTIME_SPOKEN_NAME`).
pub const ONEUPTIME_SPOKEN_NAME: &str = "One Uptime";

/// Default English wording for a bare `#42` record number (`CALL_SPEECH_NUMBER_WORD`).
pub const CALL_SPEECH_NUMBER_WORD: &str = "number";

/// TTS voice provider (`CallVoiceProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CallVoiceProvider {
    AmazonPolly,
    Google,
}

/// TTS voice gender (`CallVoiceGender`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CallVoiceGender {
    Female,
    Male,
}

/// One voice in OneUptime's Twilio Neural voice catalog (`Common/Types/Call/CallVoice.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogCallVoice {
    /// Twilio `<Say voice="...">` identifier (e.g. `"Polly.Joanna-Neural"`).
    pub value: &'static str,
    /// Display name (e.g. `"Joanna"`).
    pub name: &'static str,
    /// Provider (`AmazonPolly` or `Google`).
    pub provider: CallVoiceProvider,
    /// `<Say language="...">` value (e.g. `"en-US"`, `"de-DE"`, `"cmn-CN"`).
    pub language: &'static str,
    /// OneUptime reader language code (`"en"`, `"de"`, `"zh-CN"`, etc.).
    pub reader_language: &'static str,
    /// Voice gender.
    pub gender: CallVoiceGender,
    /// Whether this voice interprets SSML `<say-as interpret-as="characters">` and `<break>`.
    pub reads_ssml: bool,
}

/// Admin-selectable English Neural voices (`CALL_VOICES` in `CallVoice.ts`).
pub const CALL_VOICES: &[CatalogCallVoice] = &[
    CatalogCallVoice {
        value: "Polly.Joanna-Neural",
        name: "Joanna",
        provider: CallVoiceProvider::AmazonPolly,
        language: "en-US",
        reader_language: "en",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Matthew-Neural",
        name: "Matthew",
        provider: CallVoiceProvider::AmazonPolly,
        language: "en-US",
        reader_language: "en",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Amy-Neural",
        name: "Amy",
        provider: CallVoiceProvider::AmazonPolly,
        language: "en-GB",
        reader_language: "en",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Brian-Neural",
        name: "Brian",
        provider: CallVoiceProvider::AmazonPolly,
        language: "en-GB",
        reader_language: "en",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.en-US-Neural2-F",
        name: "Neural2-F",
        provider: CallVoiceProvider::Google,
        language: "en-US",
        reader_language: "en",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.en-US-Neural2-J",
        name: "Neural2-J",
        provider: CallVoiceProvider::Google,
        language: "en-US",
        reader_language: "en",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
];

/// Non-English Neural voices mapped by reader language (`CALL_LANGUAGE_VOICES` in `CallVoice.ts`).
pub const CALL_LANGUAGE_VOICES: &[CatalogCallVoice] = &[
    CatalogCallVoice {
        value: "Polly.Vicki-Neural",
        name: "Vicki",
        provider: CallVoiceProvider::AmazonPolly,
        language: "de-DE",
        reader_language: "de",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Daniel-Neural",
        name: "Daniel",
        provider: CallVoiceProvider::AmazonPolly,
        language: "de-DE",
        reader_language: "de",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Lea-Neural",
        name: "Léa",
        provider: CallVoiceProvider::AmazonPolly,
        language: "fr-FR",
        reader_language: "fr",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Remi-Neural",
        name: "Rémi",
        provider: CallVoiceProvider::AmazonPolly,
        language: "fr-FR",
        reader_language: "fr",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Lucia-Neural",
        name: "Lucia",
        provider: CallVoiceProvider::AmazonPolly,
        language: "es-ES",
        reader_language: "es",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Sergio-Neural",
        name: "Sergio",
        provider: CallVoiceProvider::AmazonPolly,
        language: "es-ES",
        reader_language: "es",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Bianca-Neural",
        name: "Bianca",
        provider: CallVoiceProvider::AmazonPolly,
        language: "it-IT",
        reader_language: "it",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Adriano-Neural",
        name: "Adriano",
        provider: CallVoiceProvider::AmazonPolly,
        language: "it-IT",
        reader_language: "it",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Camila-Neural",
        name: "Camila",
        provider: CallVoiceProvider::AmazonPolly,
        language: "pt-BR",
        reader_language: "pt",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Thiago-Neural",
        name: "Thiago",
        provider: CallVoiceProvider::AmazonPolly,
        language: "pt-BR",
        reader_language: "pt",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Laura-Neural",
        name: "Laura",
        provider: CallVoiceProvider::AmazonPolly,
        language: "nl-NL",
        reader_language: "nl",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.nl-NL-Wavenet-G",
        name: "Wavenet-G",
        provider: CallVoiceProvider::Google,
        language: "nl-NL",
        reader_language: "nl",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Sofie-Neural",
        name: "Sofie",
        provider: CallVoiceProvider::AmazonPolly,
        language: "da-DK",
        reader_language: "da",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.da-DK-Wavenet-G",
        name: "Wavenet-G",
        provider: CallVoiceProvider::Google,
        language: "da-DK",
        reader_language: "da",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Ida-Neural",
        name: "Ida",
        provider: CallVoiceProvider::AmazonPolly,
        language: "nb-NO",
        reader_language: "no",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.nb-NO-Wavenet-G",
        name: "Wavenet-G",
        provider: CallVoiceProvider::Google,
        language: "nb-NO",
        reader_language: "no",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Elin-Neural",
        name: "Elin",
        provider: CallVoiceProvider::AmazonPolly,
        language: "sv-SE",
        reader_language: "sv",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.sv-SE-Wavenet-G",
        name: "Wavenet-G",
        provider: CallVoiceProvider::Google,
        language: "sv-SE",
        reader_language: "sv",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.ru-RU-Wavenet-A",
        name: "Wavenet-A",
        provider: CallVoiceProvider::Google,
        language: "ru-RU",
        reader_language: "ru",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.ru-RU-Wavenet-B",
        name: "Wavenet-B",
        provider: CallVoiceProvider::Google,
        language: "ru-RU",
        reader_language: "ru",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Kazuha-Neural",
        name: "Kazuha",
        provider: CallVoiceProvider::AmazonPolly,
        language: "ja-JP",
        reader_language: "ja",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Takumi-Neural",
        name: "Takumi",
        provider: CallVoiceProvider::AmazonPolly,
        language: "ja-JP",
        reader_language: "ja",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Seoyeon-Neural",
        name: "Seoyeon",
        provider: CallVoiceProvider::AmazonPolly,
        language: "ko-KR",
        reader_language: "ko",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.ko-KR-Neural2-C",
        name: "Neural2-C",
        provider: CallVoiceProvider::Google,
        language: "ko-KR",
        reader_language: "ko",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Zhiyu-Neural",
        name: "Zhiyu",
        provider: CallVoiceProvider::AmazonPolly,
        language: "cmn-CN",
        reader_language: "zh-CN",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.cmn-CN-Wavenet-B",
        name: "Wavenet-B",
        provider: CallVoiceProvider::Google,
        language: "cmn-CN",
        reader_language: "zh-CN",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.cmn-TW-Wavenet-A",
        name: "Wavenet-A",
        provider: CallVoiceProvider::Google,
        language: "cmn-TW",
        reader_language: "zh-TW",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.cmn-TW-Wavenet-B",
        name: "Wavenet-B",
        provider: CallVoiceProvider::Google,
        language: "cmn-TW",
        reader_language: "zh-TW",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Kajal-Neural",
        name: "Kajal",
        provider: CallVoiceProvider::AmazonPolly,
        language: "hi-IN",
        reader_language: "hi",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.hi-IN-Neural2-B",
        name: "Neural2-B",
        provider: CallVoiceProvider::Google,
        language: "hi-IN",
        reader_language: "hi",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.ar-XA-Wavenet-A",
        name: "Wavenet-A",
        provider: CallVoiceProvider::Google,
        language: "ar-XA",
        reader_language: "ar",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.ar-XA-Wavenet-B",
        name: "Wavenet-B",
        provider: CallVoiceProvider::Google,
        language: "ar-XA",
        reader_language: "ar",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
];

/// Looks up an admin-selectable English voice (`CALL_VOICES`).
pub fn get_call_voice(value: Option<&str>) -> Option<&'static CatalogCallVoice> {
    let name = value?.trim();
    CALL_VOICES.iter().find(|v| v.value == name)
}

/// Looks up any voice a call may speak with across `CALL_VOICES` and `CALL_LANGUAGE_VOICES`
/// (`CallVoice.getSpokenCallVoice`).
pub fn get_spoken_call_voice(value: Option<&str>) -> Option<&'static CatalogCallVoice> {
    let name = value?.trim();
    CALL_VOICES
        .iter()
        .chain(CALL_LANGUAGE_VOICES.iter())
        .find(|v| v.value == name)
}

/// Whether `voice` is an SSML-capable voice from OneUptime's catalog (`CallSpeech.isSsmlVoice`).
/// Returns `false` for `None` (account default voice) and unlisted voices.
pub fn is_ssml_voice(voice: Option<&str>) -> bool {
    get_spoken_call_voice(voice).is_some_and(|v| v.reads_ssml)
}

fn normalize_reader_language(raw: Option<&str>) -> String {
    let norm = raw
        .unwrap_or("en")
        .trim()
        .to_ascii_lowercase()
        .replace('_', "-");
    if norm.is_empty() || norm == "en" || norm.starts_with("en-") {
        return "en".to_owned();
    }
    if norm == "zh-cn" || norm == "zh-hans" || norm == "zh" {
        return "zh-CN".to_owned();
    }
    if norm == "zh-tw" || norm == "zh-hant" || norm == "zh-hk" {
        return "zh-TW".to_owned();
    }
    if norm == "nb" || norm == "nb-no" || norm == "nn" || norm == "no-no" {
        return "no".to_owned();
    }
    norm.split('-').next().unwrap_or("en").to_owned()
}

/// Resolves the best neural voice for `reader_language` matching the gender & provider
/// of `chosen` (`CallVoice.getCallVoiceForLanguage`), returning `None` when no voice
/// was chosen or the language has no catalog voice (e.g. Persian `"fa"`).
pub fn get_call_voice_for_language(
    chosen: Option<&CatalogCallVoice>,
    reader_language: Option<&str>,
) -> Option<&'static CatalogCallVoice> {
    let chosen = chosen?;
    let lang = normalize_reader_language(reader_language);
    if lang == "en" {
        return get_spoken_call_voice(Some(chosen.value));
    }
    let score = |v: &CatalogCallVoice| -> u8 {
        (if v.gender == chosen.gender { 2 } else { 0 })
            + (if v.provider == chosen.provider { 1 } else { 0 })
    };
    CALL_LANGUAGE_VOICES
        .iter()
        .filter(|v| v.reader_language == lang)
        .max_by_key(|v| score(v))
}

/// One piece of spoken call speech (`CallSpeech.SpeechPart`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechPart {
    /// Text spoken as written.
    Text(String),
    /// Characters spelled one at a time; when `is_paced` is true, each character
    /// is separated by `<break time="500ms"/>` in SSML or double spaces in text.
    Characters { characters: String, is_paced: bool },
}

/// Options controlling how a call's TwiML speaks its words (`CallTwimlSpeech.CallSpeechOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSpeechOptions {
    /// Voice from OneUptime's catalog (`Polly.Joanna-Neural`, etc.); `None` or unlisted
    /// emits bare `<Say>` (Twilio account default voice).
    pub voice: Option<String>,
    /// Project record number prefixes (e.g. `["INC-", "ALT-", "#"]`) spelled wherever found.
    pub record_number_prefixes: Vec<String>,
    /// Whether SSML tags may be emitted when `voice` supports SSML (default `true`).
    pub is_ssml_allowed: bool,
    /// Optional template for bare `#42` numbers (default `"number {{number}}"`).
    pub say_number_template: Option<String>,
}

impl Default for CallSpeechOptions {
    fn default() -> Self {
        Self {
            voice: None,
            record_number_prefixes: Vec::new(),
            is_ssml_allowed: true,
            say_number_template: None,
        }
    }
}

/// Replaces standalone `"OneUptime"` with `"One Uptime"` inside TwiML-safe text
/// (`CallSpeech.toSpokenText`).
pub fn to_spoken_text(text: &str) -> String {
    let safe = to_twiml_text(text);
    const NEEDLE: &str = "OneUptime";
    let mut out = String::with_capacity(safe.len() + 8);
    let bytes = safe.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = safe[start..].find(NEEDLE) {
        let idx = start + rel;
        let end = idx + NEEDLE.len();
        let before_word =
            idx > 0 && (bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
        let after_word =
            end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if !before_word && !after_word {
            out.push_str(&safe[start..idx]);
            out.push_str(ONEUPTIME_SPOKEN_NAME);
        } else {
            out.push_str(&safe[start..end]);
        }
        start = end;
    }
    out.push_str(&safe[start..]);
    out
}

/// Formats a verification code with double spaces for non-SSML voices (`CallSpeech.writeCodeForCall`).
pub fn write_code_for_call(code: &str) -> String {
    code.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_string())
        .collect::<Vec<_>>()
        .join(CALL_CODE_CHARACTER_SEPARATOR)
}

/// Breaks a record number (`INC-42`, `#42`, `P1-42`) into speech parts (`CallSpeech.getRecordNumberSpeech`).
pub fn get_record_number_speech(
    record_number: &str,
    say_number_template: Option<&str>,
) -> Vec<SpeechPart> {
    let value = record_number.trim();
    if value.is_empty() {
        return Vec::new();
    }
    let digit_start = value
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_ascii_digit())
        .last()
        .map(|(i, _)| i);
    let Some(digit_start) = digit_start else {
        return vec![SpeechPart::Text(value.to_owned())];
    };
    let prefix = &value[..digit_start];
    let digits = &value[digit_start..];
    let mut runs: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in prefix.chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            runs.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    if runs.is_empty() {
        let spoken = if prefix.contains('#') {
            match say_number_template {
                Some(tpl) => tpl.replace("{{number}}", digits),
                None => format!("{CALL_SPEECH_NUMBER_WORD} {digits}"),
            }
        } else {
            digits.to_owned()
        };
        return vec![SpeechPart::Text(spoken)];
    }
    let mut parts = Vec::new();
    for (idx, run) in runs.iter().enumerate() {
        if idx > 0 {
            parts.push(SpeechPart::Text(" ".to_owned()));
        }
        parts.push(SpeechPart::Characters {
            characters: run.to_uppercase(),
            is_paced: false,
        });
    }
    let ends_with_digit = runs
        .last()
        .and_then(|r| r.chars().last())
        .is_some_and(|c| c.is_numeric());
    parts.push(SpeechPart::Text(if ends_with_digit {
        format!(", {digits}")
    } else {
        format!(" {digits}")
    }));
    parts
}

enum SentencePiece {
    Text(String),
    RecordNumber(String),
    Code(String),
}

fn split_piece_on_literal(
    pieces: Vec<SentencePiece>,
    needle: &str,
    make_match: impl Fn(&str) -> SentencePiece,
) -> Vec<SentencePiece> {
    if needle.is_empty() {
        return pieces;
    }
    let mut out = Vec::new();
    for piece in pieces {
        match piece {
            SentencePiece::Text(text) => {
                for (idx, segment) in text.split(needle).enumerate() {
                    if idx > 0 {
                        out.push(make_match(needle));
                    }
                    out.push(SentencePiece::Text(segment.to_owned()));
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn split_piece_on_prefixed_numbers(
    pieces: Vec<SentencePiece>,
    prefixes: &[String],
) -> Vec<SentencePiece> {
    let mut usable: Vec<&str> = prefixes
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();
    usable.sort_by_key(|p| std::cmp::Reverse(p.len()));
    usable.dedup();
    if usable.is_empty() {
        return pieces;
    }

    let mut out = Vec::new();
    for piece in pieces {
        let SentencePiece::Text(text) = piece else {
            out.push(piece);
            continue;
        };
        let mut cursor = 0usize;
        let mut idx = 0usize;
        while idx < text.len() {
            let prev_is_alnum = text[..idx]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
            let mut matched_len = None;
            if !prev_is_alnum {
                for prefix in &usable {
                    if text[idx..].starts_with(prefix) {
                        let after_prefix = idx + prefix.len();
                        let digit_bytes: usize = text[after_prefix..]
                            .chars()
                            .take_while(|c| c.is_ascii_digit())
                            .map(char::len_utf8)
                            .sum();
                        if digit_bytes > 0 {
                            let end = after_prefix + digit_bytes;
                            let next_is_alnum = text[end..]
                                .chars()
                                .next()
                                .is_some_and(char::is_alphanumeric);
                            if !next_is_alnum {
                                matched_len = Some(end - idx);
                                break;
                            }
                        }
                    }
                }
            }
            if let Some(len) = matched_len {
                if idx > cursor {
                    out.push(SentencePiece::Text(text[cursor..idx].to_owned()));
                }
                out.push(SentencePiece::RecordNumber(text[idx..idx + len].to_owned()));
                idx += len;
                cursor = idx;
            } else if let Some(ch) = text[idx..].chars().next() {
                idx += ch.len_utf8();
            } else {
                break;
            }
        }
        if cursor < text.len() {
            out.push(SentencePiece::Text(text[cursor..].to_owned()));
        }
    }
    out
}

/// Splits a spoken sentence into plain-text and spelled-character parts (`CallSpeech.getSpeechParts`).
pub fn get_speech_parts(
    text: &str,
    record_number: Option<&str>,
    code: Option<&str>,
    record_number_prefixes: &[String],
    say_number_template: Option<&str>,
) -> Vec<SpeechPart> {
    let mut pieces = vec![SentencePiece::Text(text.to_owned())];
    if let Some(c) = code.map(str::trim).filter(|c| !c.is_empty()) {
        pieces = split_piece_on_literal(pieces, c, |s| SentencePiece::Code(s.to_owned()));
    }
    if let Some(rn) = record_number.map(str::trim).filter(|r| !r.is_empty()) {
        pieces = split_piece_on_literal(pieces, rn, |s| SentencePiece::RecordNumber(s.to_owned()));
    }
    if !record_number_prefixes.is_empty() {
        pieces = split_piece_on_prefixed_numbers(pieces, record_number_prefixes);
    }
    let mut parts = Vec::new();
    for piece in pieces {
        match piece {
            SentencePiece::Text(t) if !t.is_empty() => parts.push(SpeechPart::Text(t)),
            SentencePiece::Code(c) => {
                let compact: String = c.chars().filter(|ch| !ch.is_whitespace()).collect();
                if !compact.is_empty() {
                    parts.push(SpeechPart::Characters {
                        characters: compact,
                        is_paced: true,
                    });
                }
            }
            SentencePiece::RecordNumber(rn) => {
                parts.extend(get_record_number_speech(&rn, say_number_template));
            }
            _ => {}
        }
    }
    parts
}

/// Renders [`SpeechPart`]s as plain text for voices that do not support SSML
/// (`CallSpeech.renderSpeechAsText`): record prefixes become `"I N C 42"` and paced
/// verification codes become `"4  8  2  9  1  3"`.
pub fn render_speech_as_text(parts: &[SpeechPart]) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            SpeechPart::Text(t) => out.push_str(t),
            SpeechPart::Characters {
                characters,
                is_paced: true,
            } => out.push_str(&write_code_for_call(characters)),
            SpeechPart::Characters {
                characters,
                is_paced: false,
            } => {
                let spaced: String = characters
                    .chars()
                    .map(|c| c.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                out.push_str(&spaced);
            }
        }
    }
    out
}

/// Renders [`SpeechPart`]s as XML-escaped TwiML inner markup using SSML
/// `<say-as interpret-as="characters">` and `<break time="500ms"/>` (`CallTwimlSpeech.ts`).
pub fn render_speech_as_twiml_ssml(parts: &[SpeechPart]) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            SpeechPart::Text(t) => out.push_str(&escape_twiml_text(t)),
            SpeechPart::Characters {
                characters,
                is_paced: true,
            } => {
                for (idx, ch) in characters.chars().enumerate() {
                    if idx > 0 {
                        out.push_str(&format!(r#"<break time="{CALL_CODE_PAUSE}"/>"#));
                    }
                    out.push_str(r#"<say-as interpret-as="characters">"#);
                    let mut buf = [0u8; 4];
                    out.push_str(&escape_twiml_text(ch.encode_utf8(&mut buf)));
                    out.push_str("</say-as>");
                }
            }
            SpeechPart::Characters {
                characters,
                is_paced: false,
            } => {
                out.push_str(r#"<say-as interpret-as="characters">"#);
                out.push_str(&escape_twiml_text(characters));
                out.push_str("</say-as>");
            }
        }
    }
    out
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
    let ssml_capable = is_ssml_voice(Some(&voice.voice));
    let mut say_into =
        |out: &mut String, text: &str, record_number: Option<&str>, code: Option<&str>| {
            let text = to_twiml_text(text);
            if !text.trim().is_empty() {
                let spoken = say(text);
                out.push_str(&say_open);
                if record_number.is_some() || code.is_some() {
                    let parts = get_speech_parts(&spoken, record_number, code, &[], None);
                    if ssml_capable {
                        out.push_str(&render_speech_as_twiml_ssml(&parts));
                    } else {
                        out.push_str(&escape_twiml_text(&render_speech_as_text(&parts)));
                    }
                } else {
                    out.push_str(&escape_twiml_text(&spoken));
                }
                out.push_str("</Say>");
            }
        };
    let mut out = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#);

    for step in steps {
        match step {
            TwimlStep::Say { message } => say_into(&mut out, message, None, None),
            TwimlStep::SaySpoken {
                message,
                record_number,
                code,
            } => say_into(
                &mut out,
                &to_spoken_text(message),
                record_number.as_deref(),
                code.as_deref(),
            ),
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
                say_into(&mut out, intro_message, None, None);
                out.push_str("</Gather>");
                say_into(
                    &mut out,
                    no_input_message.as_deref().unwrap_or_default(),
                    None,
                    None,
                );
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

fn render_twiml_with_speech(
    steps: &[TwimlStep],
    speech: &CallSpeechOptions,
    say: &mut dyn FnMut(String) -> String,
) -> String {
    let catalog_voice = get_spoken_call_voice(speech.voice.as_deref());
    let say_open = match catalog_voice {
        Some(v) => format!(
            r#"<Say voice="{}" language="{}">"#,
            escape_twiml_attribute(v.value),
            escape_twiml_attribute(v.language)
        ),
        None => "<Say>".to_owned(),
    };
    let use_ssml = speech.is_ssml_allowed && is_ssml_voice(speech.voice.as_deref());
    let mut say_into =
        |out: &mut String, text: &str, record_number: Option<&str>, code: Option<&str>| {
            let safe = to_spoken_text(text);
            if !safe.trim().is_empty() {
                let spoken = say(safe);
                let parts = get_speech_parts(
                    &spoken,
                    record_number,
                    code,
                    &speech.record_number_prefixes,
                    speech.say_number_template.as_deref(),
                );
                out.push_str(&say_open);
                if use_ssml {
                    out.push_str(&render_speech_as_twiml_ssml(&parts));
                } else {
                    out.push_str(&escape_twiml_text(&render_speech_as_text(&parts)));
                }
                out.push_str("</Say>");
            }
        };

    let mut out = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#);
    for step in steps {
        match step {
            TwimlStep::Say { message } => say_into(&mut out, message, None, None),
            TwimlStep::SaySpoken {
                message,
                record_number,
                code,
            } => say_into(&mut out, message, record_number.as_deref(), code.as_deref()),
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
                say_into(&mut out, intro_message, None, None);
                out.push_str("</Gather>");
                say_into(
                    &mut out,
                    no_input_message.as_deref().unwrap_or_default(),
                    None,
                    None,
                );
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

/// Builds TwiML using Node's `CallTwimlSpeech` rules:
/// - `<Say voice="..." language="...">` only when `speech.voice` is in OneUptime's
///   `CALL_VOICES`/`CALL_LANGUAGE_VOICES` catalog, else bare `<Say>` (account default);
/// - SSML `<say-as interpret-as="characters">` + `<break time="500ms"/>` for record
///   numbers and verification codes when `speech.is_ssml_allowed && is_ssml_voice`,
///   falling back to spaced letters otherwise;
/// - `"OneUptime"` spoken as `"One Uptime"`, fitted strictly within 4,000 UTF-16 chars.
pub fn build_twiml_for_call_with_speech(steps: &[TwimlStep], speech: &CallSpeechOptions) -> String {
    let mut spoken: Vec<String> = Vec::new();
    let twiml = render_twiml_with_speech(steps, speech, &mut |text| {
        spoken.push(text.clone());
        text
    });
    if utf16_len(&twiml) <= MAX_CALL_TWIML_LENGTH {
        return twiml;
    }
    let overhead = utf16_len(&render_twiml_with_speech(steps, speech, &mut |_| {
        "x".to_owned()
    }))
    .saturating_sub(spoken.len());
    let mut budget = MAX_CALL_TWIML_LENGTH.checked_sub(overhead);
    let mut fitted_twiml = twiml;

    for _ in 0..MAX_TWIML_FIT_ATTEMPTS {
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
        fitted_twiml =
            render_twiml_with_speech(steps, speech, &mut |_| fitted.next().unwrap_or_default());
        let length = utf16_len(&fitted_twiml);
        if length <= MAX_CALL_TWIML_LENGTH {
            return fitted_twiml;
        }
        budget = text_budget.checked_sub(length - MAX_CALL_TWIML_LENGTH);
    }
    fitted_twiml
}

/// Builds the ordered multi-attempt speech fallback chain matching Node's
/// `CallService.getSpokenCalls` + `getSpeechAttempts` (`#14108`):
///
/// 1. When `language` is non-English and has a matching voice in [`CALL_LANGUAGE_VOICES`],
///    tries that localized voice with SSML (if supported), then without SSML.
/// 2. Tries the chosen English catalog voice (if any) with SSML (if supported), then
///    without SSML.
/// 3. Always ends with the Twilio account default voice (`voice: None`, `is_ssml_allowed: false`)
///    so a voice or SSML issue never prevents an on-call page from being placed.
pub fn build_speech_attempts(
    language: &str,
    preferred_voice: Option<&str>,
    record_number_prefixes: &[String],
) -> Vec<CallSpeechOptions> {
    let mut attempts: Vec<CallSpeechOptions> = Vec::new();
    let mut push_unique = |voice: Option<&str>, is_ssml_allowed: bool| {
        let voice_opt = voice.map(str::to_owned);
        let duplicate = attempts
            .iter()
            .any(|a| a.voice == voice_opt && a.is_ssml_allowed == is_ssml_allowed);
        if !duplicate {
            attempts.push(CallSpeechOptions {
                voice: voice_opt,
                record_number_prefixes: record_number_prefixes.to_vec(),
                is_ssml_allowed,
                say_number_template: None,
            });
        }
    };

    let chosen = get_spoken_call_voice(preferred_voice);
    let norm_lang = normalize_reader_language(Some(language));

    if norm_lang != "en" {
        if let Some(localized) = get_call_voice_for_language(chosen, Some(language)) {
            if localized.reads_ssml {
                push_unique(Some(localized.value), true);
            }
            push_unique(Some(localized.value), false);
        }
    }

    if let Some(en_voice) = chosen {
        if en_voice.reads_ssml {
            push_unique(Some(en_voice.value), true);
        }
        push_unique(Some(en_voice.value), false);
    }

    // Final guaranteed fallback: bare `<Say>` (Twilio account default English voice, no SSML).
    push_unique(None, false);
    attempts
}

/// Builds TwiML from the first speech attempt in [`build_speech_attempts`] that fits
/// cleanly within [`MAX_CALL_TWIML_LENGTH`], falling back to the final bare `<Say>`
/// attempt if every earlier attempt's markup exceeds the limit (`CallService.buildFirstSpokenTwiml`).
pub fn build_first_spoken_twiml(
    steps: &[TwimlStep],
    language: &str,
    preferred_voice: Option<&str>,
    record_number_prefixes: &[String],
) -> (String, CallSpeechOptions) {
    let attempts = build_speech_attempts(language, preferred_voice, record_number_prefixes);
    let mut last_result: Option<(String, CallSpeechOptions)> = None;
    for attempt in attempts {
        let twiml = build_twiml_for_call_with_speech(steps, &attempt);
        if utf16_len(&twiml) <= MAX_CALL_TWIML_LENGTH {
            return (twiml, attempt);
        }
        last_result = Some((twiml, attempt));
    }
    last_result.unwrap_or_else(|| {
        let fallback = CallSpeechOptions {
            voice: None,
            record_number_prefixes: record_number_prefixes.to_vec(),
            is_ssml_allowed: false,
            say_number_template: None,
        };
        let twiml = build_twiml_for_call_with_speech(steps, &fallback);
        (twiml, fallback)
    })
}

/// Returns `true` when Twilio rejected a call specifically due to TwiML, SSML, or voice
/// incompatibility (never for invalid recipient phone numbers, auth failures, or transport errors).
pub fn is_twilio_twiml_or_voice_error(err: &TelephonyError) -> bool {
    let TelephonyError::Provider {
        status_code,
        message,
        ..
    } = err
    else {
        return false;
    };
    if *status_code != 400 {
        return false;
    }
    let lower = message.to_ascii_lowercase();
    // Explicit Twilio TwiML / Say / voice error codes:
    // 12100 Document parse failure, 12200 Schema validation warning,
    // 13520 Say invalid text/SSML/voice, 21626 Invalid TwiML parameter.
    if lower.contains("12100")
        || lower.contains("12200")
        || lower.contains("13520")
        || lower.contains("21626")
    {
        return true;
    }
    lower.contains("twiml")
        || lower.contains("ssml")
        || lower.contains("unsupported voice")
        || lower.contains("invalid voice")
        || lower.contains("say-as")
        || lower.contains("<say")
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
#[derive(Clone)]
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
    /// What its requests go out on, or why it could not be made (see
    /// [`twilio_http_client`]).
    client: Result<Client, String>,
}

impl std::fmt::Debug for TwilioClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TwilioClient")
            .field("account_sid", &self.account_sid)
            .field("auth_token", &"[REDACTED]")
            .field("from_number", &self.from_number)
            .field("base_url", &self.base_url)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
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

/// The client Twilio's requests go out on, as Node's TwilioHttpClient makes it.
/// Given `ca_bundle`, the file `TWILIO_CA_BUNDLE` names, a connection to Twilio,
/// direct or inside a proxy's tunnel, trusts that file's certificates alone, in
/// place of this process's roots; without it, this process's roots. When the
/// file cannot be read, Node's words for why: every send fails with them, as
/// Node's do when its client cannot be made.
fn twilio_http_client(ca_bundle: Option<&OsStr>) -> Result<Client, String> {
    let builder = match ca_bundle {
        Some(path) => trusting_only(Client::builder(), &ca_bundle_contents(path)?),
        None => trusting_process_roots(Client::builder()),
    };
    builder
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .as_ref()
        .map_err(ToString::to_string)
        .cloned()
}

/// The client the server's own Twilio account is asked about on, as its sends go out
/// (`TwilioHttpClient.create()`): with the file `TWILIO_CA_BUNDLE` names, when it names one.
pub(crate) fn server_twilio_http_client() -> Result<Client, String> {
    twilio_http_client(std::env::var_os(TWILIO_CA_BUNDLE).as_deref())
}

/// The contents of the file at `path`, read once per path, as Node's
/// TwilioHttpClient keeps them; a file that could not be read is tried again.
fn ca_bundle_contents(path: &OsStr) -> Result<Arc<[u8]>, String> {
    static READ: OnceLock<Mutex<HashMap<OsString, Arc<[u8]>>>> = OnceLock::new();
    let read = READ.get_or_init(Mutex::default);
    if let Some(contents) = read.lock().get(path) {
        return Ok(Arc::clone(contents));
    }
    let contents: Arc<[u8]> = read_as_node_does(Path::new(path))?.into();
    read.lock().insert(path.to_owned(), Arc::clone(&contents));
    Ok(contents)
}

/// The contents of the file at `path`, or why not, as Node's `fs.readFileSync`
/// says it.
fn read_as_node_does(path: &Path) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|error| node_fs_error(&error, "open", Some(path)))?;
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)
        .map_err(|error| node_fs_error(&error, "read", None))?;
    Ok(contents)
}

/// An error of the file system as Node says it: `CODE: what libuv says,
/// syscall 'path'`, an error Node has no name for being said by its number,
/// as libuv says it.
pub(crate) fn node_fs_error(error: &io::Error, syscall: &str, path: Option<&Path>) -> String {
    let said = node_errno_words(error).map_or_else(
        || {
            let number = error.raw_os_error().unwrap_or_default();
            format!("Unknown system error -{number}: Unknown system error -{number}")
        },
        |(code, words)| format!("{code}: {words}"),
    );
    match path {
        Some(path) => format!("{said}, {syscall} '{}'", path.display()),
        None => format!("{said}, {syscall}"),
    }
}

/// Node's code for the errno of `error` (`ENOENT`, `ECONNREFUSED`), when Node
/// names it.
pub(crate) fn node_error_code(error: &io::Error) -> Option<&'static str> {
    node_errno_words(error).map(|(code, _)| code)
}

/// Node's code for the errno of `error`, and what libuv says of it, when
/// Node names it.
#[cfg(unix)]
fn node_errno_words(error: &io::Error) -> Option<(&'static str, &'static str)> {
    let errno = Errno::from_io_error(error)?;
    NODE_ERRNO_WORDS
        .iter()
        .find(|(known, _, _)| *known == errno)
        .map(|(_, code, words)| (*code, *words))
}

/// Off Unix an error of the file system is no errno, and the server runs on
/// Unix alone: each is said by its number.
#[cfg(not(unix))]
fn node_errno_words(_error: &io::Error) -> Option<(&'static str, &'static str)> {
    None
}

/// The errors Node names (`util.getSystemErrorMap()`): each one's errno, code,
/// and what libuv says of it. Each system numbers them its own way, and an
/// error a system has no errno for has no entry there: EUNATCH, ENONET and
/// EREMOTEIO are Linux's alone, and FreeBSD and OpenBSD have no ENODATA
/// (#14564).
#[cfg(unix)]
const NODE_ERRNO_WORDS: &[(Errno, &str, &str)] = &[
    (Errno::PERM, "EPERM", "operation not permitted"),
    (Errno::NOENT, "ENOENT", "no such file or directory"),
    (Errno::SRCH, "ESRCH", "no such process"),
    (Errno::INTR, "EINTR", "interrupted system call"),
    (Errno::IO, "EIO", "i/o error"),
    (Errno::NXIO, "ENXIO", "no such device or address"),
    (Errno::TOOBIG, "E2BIG", "argument list too long"),
    (Errno::NOEXEC, "ENOEXEC", "exec format error"),
    (Errno::BADF, "EBADF", "bad file descriptor"),
    (Errno::AGAIN, "EAGAIN", "resource temporarily unavailable"),
    (Errno::NOMEM, "ENOMEM", "not enough memory"),
    (Errno::ACCESS, "EACCES", "permission denied"),
    (
        Errno::FAULT,
        "EFAULT",
        "bad address in system call argument",
    ),
    (Errno::BUSY, "EBUSY", "resource busy or locked"),
    (Errno::EXIST, "EEXIST", "file already exists"),
    (Errno::XDEV, "EXDEV", "cross-device link not permitted"),
    (Errno::NODEV, "ENODEV", "no such device"),
    (Errno::NOTDIR, "ENOTDIR", "not a directory"),
    (Errno::ISDIR, "EISDIR", "illegal operation on a directory"),
    (Errno::INVAL, "EINVAL", "invalid argument"),
    (Errno::NFILE, "ENFILE", "file table overflow"),
    (Errno::MFILE, "EMFILE", "too many open files"),
    (Errno::NOTTY, "ENOTTY", "inappropriate ioctl for device"),
    (Errno::TXTBSY, "ETXTBSY", "text file is busy"),
    (Errno::FBIG, "EFBIG", "file too large"),
    (Errno::NOSPC, "ENOSPC", "no space left on device"),
    (Errno::SPIPE, "ESPIPE", "invalid seek"),
    (Errno::ROFS, "EROFS", "read-only file system"),
    (Errno::MLINK, "EMLINK", "too many links"),
    (Errno::PIPE, "EPIPE", "broken pipe"),
    (Errno::RANGE, "ERANGE", "result too large"),
    (Errno::NAMETOOLONG, "ENAMETOOLONG", "name too long"),
    (Errno::NOSYS, "ENOSYS", "function not implemented"),
    (Errno::NOTEMPTY, "ENOTEMPTY", "directory not empty"),
    (Errno::LOOP, "ELOOP", "too many symbolic links encountered"),
    #[cfg(any(target_os = "linux", target_os = "android"))]
    (Errno::UNATCH, "EUNATCH", "protocol driver not attached"),
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    (Errno::NODATA, "ENODATA", "no data available"),
    #[cfg(any(target_os = "linux", target_os = "android"))]
    (Errno::NONET, "ENONET", "machine is not on the network"),
    (Errno::PROTO, "EPROTO", "protocol error"),
    (
        Errno::OVERFLOW,
        "EOVERFLOW",
        "value too large for defined data type",
    ),
    (Errno::ILSEQ, "EILSEQ", "illegal byte sequence"),
    (Errno::NOTSOCK, "ENOTSOCK", "socket operation on non-socket"),
    (
        Errno::DESTADDRREQ,
        "EDESTADDRREQ",
        "destination address required",
    ),
    (Errno::MSGSIZE, "EMSGSIZE", "message too long"),
    (
        Errno::PROTOTYPE,
        "EPROTOTYPE",
        "protocol wrong type for socket",
    ),
    (Errno::NOPROTOOPT, "ENOPROTOOPT", "protocol not available"),
    (
        Errno::PROTONOSUPPORT,
        "EPROTONOSUPPORT",
        "protocol not supported",
    ),
    (
        Errno::SOCKTNOSUPPORT,
        "ESOCKTNOSUPPORT",
        "socket type not supported",
    ),
    (
        Errno::NOTSUP,
        "ENOTSUP",
        "operation not supported on socket",
    ),
    (
        Errno::AFNOSUPPORT,
        "EAFNOSUPPORT",
        "address family not supported",
    ),
    (Errno::ADDRINUSE, "EADDRINUSE", "address already in use"),
    (
        Errno::ADDRNOTAVAIL,
        "EADDRNOTAVAIL",
        "address not available",
    ),
    (Errno::NETDOWN, "ENETDOWN", "network is down"),
    (Errno::NETUNREACH, "ENETUNREACH", "network is unreachable"),
    (
        Errno::CONNABORTED,
        "ECONNABORTED",
        "software caused connection abort",
    ),
    (Errno::CONNRESET, "ECONNRESET", "connection reset by peer"),
    (Errno::NOBUFS, "ENOBUFS", "no buffer space available"),
    (Errno::ISCONN, "EISCONN", "socket is already connected"),
    (Errno::NOTCONN, "ENOTCONN", "socket is not connected"),
    (
        Errno::SHUTDOWN,
        "ESHUTDOWN",
        "cannot send after transport endpoint shutdown",
    ),
    (Errno::TIMEDOUT, "ETIMEDOUT", "connection timed out"),
    (Errno::CONNREFUSED, "ECONNREFUSED", "connection refused"),
    (Errno::HOSTDOWN, "EHOSTDOWN", "host is down"),
    (Errno::HOSTUNREACH, "EHOSTUNREACH", "host is unreachable"),
    (Errno::ALREADY, "EALREADY", "connection already in progress"),
    #[cfg(any(target_os = "linux", target_os = "android"))]
    (Errno::REMOTEIO, "EREMOTEIO", "remote I/O error"),
    (Errno::CANCELED, "ECANCELED", "operation canceled"),
];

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
            client: twilio_http_client(std::env::var_os(TWILIO_CA_BUNDLE).as_deref()),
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
        request: &(dyn Fn(&Client) -> RequestBuilder + Sync),
    ) -> Result<Response, TelephonyError> {
        let client = self.http_client()?;
        let first_tried_at = Instant::now();
        let mut too_many_requests_retries = 0;
        let mut never_reached_retries = 0;
        loop {
            let wait = match request(client)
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

    /// What its requests go out on. A client that could not be made sends
    /// nothing: each request fails with why.
    fn http_client(&self) -> Result<&Client, TelephonyError> {
        self.client
            .as_ref()
            .map_err(|why| TelephonyError::Validation(why.clone()))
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
        created_sid(self.send(&|client| client.post(&url).form(&form)).await?).await
    }

    /// Posts a pre-built TwiML payload to Twilio's `Calls.json` endpoint.
    async fn post_call_twiml(
        &self,
        to: &str,
        twiml: String,
        status_callback_url: Option<&str>,
        voicemail_callback_url: Option<&str>,
    ) -> Result<String, TelephonyError> {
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
        created_sid(self.send(&|client| client.post(&url).form(&form)).await?).await
    }

    /// Places a Twilio voice call using Node's multi-attempt speech fallback chain
    /// ([`build_speech_attempts`]): tries the chosen localized/English voice with SSML,
    /// then without SSML, then English, and finally the Twilio account default voice
    /// (`<Say>` without attributes) whenever Twilio refuses TwiML/voice/SSML (`#14108`).
    #[allow(clippy::too_many_arguments)]
    pub async fn make_call_with_speech_fallback(
        &self,
        to: &str,
        steps: &[TwimlStep],
        language: &str,
        preferred_voice: Option<&str>,
        record_number_prefixes: &[String],
        status_callback_url: Option<&str>,
        voicemail_callback_url: Option<&str>,
    ) -> Result<String, TelephonyError> {
        let attempts = build_speech_attempts(language, preferred_voice, record_number_prefixes);
        let mut last_err: Option<TelephonyError> = None;
        for (idx, attempt) in attempts.iter().enumerate() {
            let twiml = build_twiml_for_call_with_speech(steps, attempt);
            match self
                .post_call_twiml(to, twiml, status_callback_url, voicemail_callback_url)
                .await
            {
                Ok(sid) => return Ok(sid),
                Err(err) => {
                    let has_more = idx + 1 < attempts.len();
                    if has_more && is_twilio_twiml_or_voice_error(&err) {
                        tracing::warn!(
                            voice = ?attempt.voice,
                            ssml = attempt.is_ssml_allowed,
                            error = %err,
                            "Twilio rejected call TwiML/voice; falling back to simpler speech attempt"
                        );
                        last_err = Some(err);
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            TelephonyError::Validation("No call speech attempts available.".to_owned())
        }))
    }

    /// Places a Twilio voice call as Node's `CallService.makeCall` places it: its
    /// fitted TwiML (`<= 4,000`); its status posted to `status_callback_url` when it
    /// completes (`#rc=3&rp=ct,5xx` retry fragment added); and, given
    /// `voicemail_callback_url`, answering-machine detection run alongside the call
    /// (`DetectMessageEnd`, `AsyncAmd`), whose answer is posted there, so the person
    /// who picks up hears the call at once. If Twilio rejects the TwiML/voice/SSML on
    /// the initial call, falls back down through [`build_speech_attempts`] to the
    /// account's default English `<Say>` (`#14108`).
    pub async fn make_call(
        &self,
        to: &str,
        steps: &[TwimlStep],
        language: &str,
        preferred_voice: Option<&str>,
        status_callback_url: Option<&str>,
        voicemail_callback_url: Option<&str>,
    ) -> Result<String, TelephonyError> {
        let initial_twiml = build_twiml_for_call(steps, language, preferred_voice);
        match self
            .post_call_twiml(
                to,
                initial_twiml.clone(),
                status_callback_url,
                voicemail_callback_url,
            )
            .await
        {
            Ok(sid) => Ok(sid),
            Err(initial_err) if is_twilio_twiml_or_voice_error(&initial_err) => {
                let attempts = build_speech_attempts(language, preferred_voice, &[]);
                let mut last_err = initial_err;
                for attempt in attempts {
                    let twiml = build_twiml_for_call_with_speech(steps, &attempt);
                    if twiml == initial_twiml {
                        continue;
                    }
                    match self
                        .post_call_twiml(to, twiml, status_callback_url, voicemail_callback_url)
                        .await
                    {
                        Ok(sid) => return Ok(sid),
                        Err(err) if is_twilio_twiml_or_voice_error(&err) => {
                            last_err = err;
                        }
                        Err(err) => return Err(err),
                    }
                }
                Err(last_err)
            }
            Err(err) => Err(err),
        }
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
        let body = twilio_json(self.send(&|client| client.get(&url)).await?).await?;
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
        let body = twilio_json(self.send(&|client| client.post(&url).form(&form)).await?).await?;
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

    /// Lists phone numbers already owned in the Twilio account (`IncomingPhoneNumbers.json`).
    pub async fn list_owned_numbers(&self) -> Result<Vec<OwnedPhoneNumber>, TelephonyError> {
        let url = self.account_url("IncomingPhoneNumbers.json");
        let body = twilio_json(self.send(&|client| client.get(&url)).await?).await?;
        let nums = body
            .get("incoming_phone_numbers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        Some(OwnedPhoneNumber {
                            sid: item.get("sid")?.as_str()?.to_owned(),
                            phone_number: item.get("phone_number")?.as_str()?.to_owned(),
                            friendly_name: item
                                .get("friendly_name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            voice_url: item
                                .get("voice_url")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(nums)
    }

    /// Idempotently releases a purchased phone number (HTTP `404` counts as already released).
    pub async fn release_number(&self, incoming_number_sid: &str) -> Result<bool, TelephonyError> {
        let url = self.account_url(&format!(
            "IncomingPhoneNumbers/{}.json",
            path_segment(incoming_number_sid)
        ));
        let response = self.send(&|client| client.delete(&url)).await?;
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

/// Phone number already owned in the provider account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedPhoneNumber {
    /// Provider phone number resource SID.
    pub sid: String,
    /// E.164 phone number.
    pub phone_number: String,
    /// Human-readable display number.
    pub friendly_name: String,
    /// Configured incoming voice webhook URL, if any.
    pub voice_url: Option<String>,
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
#[derive(Clone)]
pub struct CallAndSmsGatewayClient {
    /// Gateway endpoint URL.
    pub url: String,
    /// Shared HMAC-SHA256 signing secret.
    pub secret: String,
    /// Retry delays before attempt 2 and attempt 3 (default `[1s, 4s]`).
    pub retry_delays: [Duration; 2],
    client: Client,
}

impl std::fmt::Debug for CallAndSmsGatewayClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallAndSmsGatewayClient")
            .field("url", &self.url)
            .field("secret", &"[REDACTED]")
            .field("retry_delays", &self.retry_delays)
            .finish_non_exhaustive()
    }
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
    /// Telnyx Messaging / TeXML Call Control v2.
    Telnyx,
    /// Vonage SMS / Voice API (RS256 Application JWT for Voice).
    Vonage,
    /// Plivo SMS / Voice API.
    Plivo,
    /// Azure Communication Services (ACS).
    AzureAcs,
    /// Sinch SMS / Voice API (Application HMAC-SHA256 for Voice).
    Sinch,
    /// SIP Voice Gateway HTTP bridge (`X-OneUptime-Signature: sha256=...`).
    SipVoiceGateway,
    /// Direct SMPP v3.4 SMSC transport over TCP/TLS.
    Smpp,
    /// Direct RFC 1861 SNPP paging transport over TCP/TLS.
    Snpp,
}

impl TelephonyProviderKind {
    /// What a message through it is handed to, as `notification.send.count` names it
    /// (`getCallAndSmsProvider`).
    pub fn delivery_provider(self) -> ou_delivery_ledger::DeliveryProvider {
        use ou_delivery_ledger::DeliveryProvider;
        match self {
            Self::Twilio => DeliveryProvider::Twilio,
            Self::Gateway => DeliveryProvider::SmsAndCallGateway,
            Self::HttpTemplate => DeliveryProvider::HttpTemplate,
            Self::AwsEndUserMessaging => DeliveryProvider::AwsEndUserMessaging,
            Self::AmazonSns => DeliveryProvider::AmazonSns,
            Self::Telnyx => DeliveryProvider::Telnyx,
            Self::Vonage => DeliveryProvider::Vonage,
            Self::Plivo => DeliveryProvider::Plivo,
            Self::AzureAcs => DeliveryProvider::AzureCommunicationServices,
            Self::Sinch => DeliveryProvider::Sinch,
            Self::SipVoiceGateway => DeliveryProvider::SipVoiceGateway,
            Self::Smpp => DeliveryProvider::Smpp,
            Self::Snpp => DeliveryProvider::Snpp,
        }
    }
}

/// Configuration for dispatching through any alternative telephony provider.
#[derive(Clone)]
pub struct AlternativeProviderConfig {
    /// Selected provider kind.
    pub kind: TelephonyProviderKind,
    /// Provider API base URL (e.g. `https://api.telnyx.com`, `smpp://host:2775`, `snpp://host:444`).
    pub base_url: String,
    /// Primary credential (API key / Account ID / Application ID / Access Key ID / System ID / Gateway secret).
    pub api_key: String,
    /// Optional secondary credential (Auth token / RSA Private Key PEM / Secret Access Key / API Secret / Application Secret).
    pub api_secret: Option<String>,
    /// Sender number or identifier (`from`).
    pub from: String,
    /// Optional region (AWS), service plan ID (Sinch SMS), or TeXML Application ID (Telnyx Voice).
    pub region_or_plan: Option<String>,
    /// Optional custom JSON body template for `HttpTemplate` (`{{to}}`, `{{message}}`, `{{from}}`).
    pub body_template: Option<String>,
    /// Optional public status callback URL (for delivery/hangup/event callbacks).
    pub status_callback_url: Option<String>,
    /// Optional answer XML URL (Plivo outbound calls).
    pub answer_url: Option<String>,
    /// Optional voice identifier override (e.g. Polly VoiceId / Telnyx voice / Vonage style).
    pub voice: Option<String>,
    /// Optional speech locale (e.g. `"en-US"`, `"de-DE"`).
    pub locale: Option<String>,
    /// Whether binary/text TCP transports (SMPP / SNPP) use TLS.
    pub use_tls: bool,
    /// Optional CallLog UUID forwarded as `callId` to SIP Voice Gateway (`#14454` Finding 2).
    pub call_id: Option<String>,
    /// Optional DTMF keypad action URLs (`"1"` acknowledge, `"2"` escalate, `"3"` resolve)
    /// forwarded as `actions` to SIP Voice Gateway (`#14454` Finding 2).
    pub actions: Option<BTreeMap<String, String>>,
    /// Optional per-project SIP PBX override (`{ pbxHost, pbxPort, transport, domain, username, password, fromNumber }`).
    pub sip_override: Option<Value>,
    /// Optional HTTP request timeout override in milliseconds (SIP Voice Gateway default 30,000 ms).
    pub timeout_ms: Option<u64>,
    /// Optional custom CA certificate PEM trusted for private gateway TLS connections.
    pub custom_ca_pem: Option<String>,
    /// Whether TLS certificate verification is enforced (default `true`; set `Some(false)` for self-signed private gateways).
    pub reject_unauthorized: Option<bool>,
    /// An SMPP account's settings beyond its server, credentials and sender (#15515).
    pub smpp: SmppSettings,
    /// An SNPP account's settings beyond its server and credentials (#15672).
    pub snpp: SnppSettings,
}

impl Default for AlternativeProviderConfig {
    fn default() -> Self {
        Self {
            kind: TelephonyProviderKind::Twilio,
            base_url: String::new(),
            api_key: String::new(),
            api_secret: None,
            from: String::new(),
            region_or_plan: None,
            body_template: None,
            status_callback_url: None,
            answer_url: None,
            voice: None,
            locale: None,
            use_tls: false,
            call_id: None,
            actions: None,
            sip_override: None,
            timeout_ms: None,
            custom_ca_pem: None,
            reject_unauthorized: None,
            smpp: SmppSettings::default(),
            snpp: SnppSettings::default(),
        }
    }
}

impl std::fmt::Debug for AlternativeProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlternativeProviderConfig")
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field(
                "api_secret",
                &self.api_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("from", &self.from)
            .field("region_or_plan", &self.region_or_plan)
            .field("body_template", &self.body_template)
            .field("status_callback_url", &self.status_callback_url)
            .field("answer_url", &self.answer_url)
            .field("voice", &self.voice)
            .field("locale", &self.locale)
            .field("use_tls", &self.use_tls)
            .field("call_id", &self.call_id)
            .field("has_actions", &self.actions.is_some())
            .field("has_sip_override", &self.sip_override.is_some())
            .field("timeout_ms", &self.timeout_ms)
            .field("has_custom_ca_pem", &self.custom_ca_pem.is_some())
            .field("reject_unauthorized", &self.reject_unauthorized)
            .field("smpp", &self.smpp)
            .field("snpp", &self.snpp)
            .finish()
    }
}

/// Strips a leading `+` from an E.164 phone number (`VonageAuth.stripLeadingPlus`).
pub fn strip_leading_plus(phone: &str) -> String {
    let trimmed = phone.trim();
    trimmed.strip_prefix('+').unwrap_or(trimmed).to_owned()
}

fn decode_rsa_private_key_pem(pem_raw: &str) -> Result<RsaKeyPair, TelephonyError> {
    let normalized = if pem_raw.contains("\\n") {
        pem_raw.replace("\\n", "\n")
    } else {
        pem_raw.to_owned()
    };
    let trimmed = normalized.trim();
    let (label, is_pkcs1) = if trimmed.contains("BEGIN RSA PRIVATE KEY") {
        ("RSA PRIVATE KEY", true)
    } else if trimmed.contains("BEGIN PRIVATE KEY") {
        ("PRIVATE KEY", false)
    } else {
        return Err(TelephonyError::Validation(
            "Vonage: Private Key must be a PKCS#1 or PKCS#8 RSA PEM block.".to_owned(),
        ));
    };
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start_idx = trimmed
        .find(&begin)
        .ok_or_else(|| TelephonyError::Validation("Vonage: missing PEM header.".to_owned()))?
        + begin.len();
    let end_idx = trimmed[start_idx..]
        .find(&end)
        .ok_or_else(|| TelephonyError::Validation("Vonage: missing PEM footer.".to_owned()))?
        + start_idx;
    let b64: String = trimmed[start_idx..end_idx]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let der = STANDARD
        .decode(&b64)
        .map_err(|e| TelephonyError::Validation(format!("Vonage: invalid PEM base64: {e}")))?;
    if is_pkcs1 {
        RsaKeyPair::from_der(&der)
    } else {
        RsaKeyPair::from_pkcs8(&der)
    }
    .map_err(|e| TelephonyError::Validation(format!("Vonage: invalid RSA private key: {e}")))
}

/// Signs a Vonage Voice API v1 RS256 Application JWT (`VonageAuth.signVonageJwt`).
pub fn sign_vonage_jwt(
    application_id: &str,
    private_key_pem: &str,
    now_epoch_secs: i64,
    ttl_secs: i64,
) -> Result<String, TelephonyError> {
    let app_id = application_id.trim();
    if app_id.is_empty() || private_key_pem.trim().is_empty() {
        return Err(TelephonyError::Validation(
            "Vonage: Application ID and Private Key are required to sign JWT.".to_owned(),
        ));
    }
    let key_pair = decode_rsa_private_key_pem(private_key_pem)?;
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = json!({
        "application_id": app_id,
        "iat": now_epoch_secs,
        "exp": now_epoch_secs + ttl_secs,
        "jti": Uuid::new_v4().to_string(),
    });
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    let signing_input = format!("{header}.{payload}");
    let rng = SystemRandom::new();
    let mut sig = vec![0u8; key_pair.public_modulus_len()];
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig)
        .map_err(|e| TelephonyError::Validation(format!("Vonage: failed to sign JWT: {e}")))?;
    let sig_b64 = URL_SAFE_NO_PAD.encode(&sig);
    Ok(format!("{signing_input}.{sig_b64}"))
}

/// Computes Sinch Voice Application HMAC-SHA256 authorization header & `x-timestamp`
/// (`SinchAuth.signSinchVoiceRequest`).
pub fn sign_sinch_voice_request(
    method: &str,
    path: &str,
    body: &str,
    content_type: &str,
    application_key: &str,
    application_secret: &str,
    timestamp_iso: &str,
) -> Result<(String, String), TelephonyError> {
    let key = application_key.trim();
    if key.is_empty() || application_secret.trim().is_empty() {
        return Err(TelephonyError::Validation(
            "Sinch Voice: Application Key and Base64 Application Secret are required.".to_owned(),
        ));
    }
    let secret_bytes = STANDARD.decode(application_secret.trim()).map_err(|e| {
        TelephonyError::Validation(format!(
            "Sinch Voice: Application Secret must be valid base64: {e}"
        ))
    })?;
    let content_md5 = if body.is_empty() {
        String::new()
    } else {
        STANDARD.encode(Md5::digest(body.as_bytes()))
    };
    let canonical = format!(
        "{}\n{}\n{}\nx-timestamp:{}\n{}",
        method.to_ascii_uppercase(),
        content_md5,
        content_type,
        timestamp_iso,
        path
    );
    let sig = STANDARD.encode(hmac_sha256(&secret_bytes, canonical.as_bytes()));
    Ok((format!("Application {key}:{sig}"), timestamp_iso.to_owned()))
}

/// Signs a SIP Voice Gateway JSON payload (`sha256=<hex>`, `SipVoiceGatewayCallProvider.ts`).
pub fn sign_sip_voice_gateway_payload(raw_body: &str, secret: &str) -> String {
    format!(
        "sha256={}",
        hex::encode(hmac_sha256(secret.as_bytes(), raw_body.as_bytes()))
    )
}

/// Verifies a SIP Voice Gateway `X-OneUptime-Signature` header in constant time.
pub fn verify_sip_voice_gateway_signature(
    raw_body: &str,
    signature_header: &str,
    secret: &str,
) -> bool {
    let received = signature_header.trim();
    if !received.starts_with("sha256=") || secret.is_empty() {
        return false;
    }
    let expected = sign_sip_voice_gateway_payload(raw_body, secret);
    bool::from(received.as_bytes().ct_eq(expected.as_bytes()))
}

/// Builds Plivo Voice XML (`<Response><Speak ...>...</Speak><Hangup/></Response>`).
pub fn build_plivo_voice_xml(message: &str, voice: Option<&str>, language: Option<&str>) -> String {
    let mut speak_open = String::from("<Speak");
    if let Some(v) = voice.map(str::trim).filter(|s| !s.is_empty()) {
        speak_open.push_str(&format!(r#" voice="{}""#, escape_twiml_attribute(v)));
    }
    if let Some(l) = language.map(str::trim).filter(|s| !s.is_empty()) {
        speak_open.push_str(&format!(r#" language="{}""#, escape_twiml_attribute(l)));
    }
    speak_open.push('>');
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><Response>{speak_open}{}</Speak><Hangup/></Response>"#,
        escape_twiml_text(&to_twiml_text(message))
    )
}

/// Builds Telnyx TeXML (`<Response><Say ...>...</Say><Hangup/></Response>`).
pub fn build_telnyx_texml(message: &str, voice: Option<&str>, language: Option<&str>) -> String {
    let mut say_open = String::from("<Say");
    if let Some(v) = voice.map(str::trim).filter(|s| !s.is_empty()) {
        say_open.push_str(&format!(r#" voice="{}""#, escape_twiml_attribute(v)));
    }
    if let Some(l) = language.map(str::trim).filter(|s| !s.is_empty()) {
        say_open.push_str(&format!(r#" language="{}""#, escape_twiml_attribute(l)));
    }
    say_open.push('>');
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><Response>{say_open}{}</Say><Hangup/></Response>"#,
        escape_twiml_text(&to_twiml_text(message))
    )
}

/// Resolves an Amazon Polly `VoiceId` for AWS End User Messaging Voice
/// (`AwsEndUserMessagingCallProvider.resolvePollyVoiceId`).
pub fn resolve_polly_voice_id(explicit_voice: Option<&str>, language: Option<&str>) -> String {
    if let Some(v) = explicit_voice.map(str::trim).filter(|s| !s.is_empty()) {
        return v.to_ascii_uppercase();
    }
    let primary = language.unwrap_or("en").trim().to_ascii_lowercase();
    let code = primary.split(['-', '_']).next().unwrap_or("en");
    match code {
        "de" => "VICKI",
        "fr" => "LEA",
        "es" => "LUCIA",
        "pt" => "CAMILA",
        "it" => "BIANCA",
        "nl" => "LOTTE",
        "ja" => "MIZUKI",
        "zh" => "ZHIYU",
        "ko" => "SEOYEON",
        "hi" => "ADITI",
        "pl" => "EWA",
        "ru" => "TATYANA",
        "sv" => "ASTRID",
        "da" => "NAJA",
        "nb" | "no" => "LIV",
        "tr" => "FILIZ",
        "ar" => "ZEINA",
        _ => "MATTHEW",
    }
    .to_owned()
}

/// Builds Polly SSML `<speak>...</speak>` for AWS End User Messaging Voice
/// (`AwsEndUserMessagingCallProvider.buildPollySsml`).
pub fn build_polly_ssml(message: &str) -> String {
    let lines: Vec<String> = message
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            escape_twiml_text(&to_twiml_text(l))
                .replace('"', "&quot;")
                .replace('\'', "&apos;")
        })
        .collect();
    if lines.is_empty() {
        return "<speak>OneUptime alert notification.</speak>".to_owned();
    }
    format!(
        r#"<speak>{}</speak>"#,
        lines.join(r#"<break time="400ms"/>"#)
    )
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
const PROVIDER_MESSAGE_ID_POINTERS: [&str; 17] = [
    "/id",
    "/data/id",
    "/data/call_sid",
    "/data/sid",
    "/data/call_control_id",
    "/call_sid",
    "/sid",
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

/// Resolves and validates a telephony provider base URL against `policy` and builds
/// a DNS-pinned, non-redirecting HTTP client so SSRF, redirects, and DNS rebinding
/// cannot reach loopback, private, link-local, or cloud metadata addresses.
async fn build_pinned_telephony_client(
    policy: &SsrfPolicy,
    raw_url: &str,
    timeout: Duration,
    ca_bundle: Option<&OsStr>,
) -> Result<Client, TelephonyError> {
    build_pinned_telephony_client_with_tls(policy, raw_url, timeout, ca_bundle, None, true).await
}

async fn build_pinned_telephony_client_with_tls(
    policy: &SsrfPolicy,
    raw_url: &str,
    timeout: Duration,
    ca_bundle: Option<&OsStr>,
    custom_ca_pem: Option<&str>,
    reject_unauthorized: bool,
) -> Result<Client, TelephonyError> {
    let parsed = Url::parse(raw_url).map_err(|e| {
        TelephonyError::Validation(format!("invalid telephony provider base URL: {e}"))
    })?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !policy.allowed_protocols.iter().any(|p| p == &scheme) {
        return Err(TelephonyError::Validation(format!(
            "telephony provider URL blocked by SSRF policy: disallowed protocol '{scheme}'"
        )));
    }
    let host = parsed.host_str().ok_or_else(|| {
        TelephonyError::Validation("telephony provider URL missing host".to_owned())
    })?;
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    policy.validate_hostname(bare_host).map_err(|e| {
        TelephonyError::Validation(format!(
            "telephony provider URL blocked by SSRF policy: {e}"
        ))
    })?;
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved_ips: Vec<IpAddr> = if let Ok(ip) = bare_host.parse::<IpAddr>() {
        vec![ip]
    } else {
        let mut ips = Vec::new();
        let addrs = tokio::net::lookup_host((bare_host, port))
            .await
            .map_err(|e| {
                TelephonyError::Validation(format!(
                    "failed to resolve telephony provider host: {e}"
                ))
            })?;
        for addr in addrs {
            let ip = addr.ip();
            if !ips.contains(&ip) {
                ips.push(ip);
            }
        }
        ips
    };
    let validated = policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|e| {
            TelephonyError::Validation(format!(
                "telephony provider URL blocked by SSRF policy: {e}"
            ))
        })?;
    let mut builder = match (
        ca_bundle,
        custom_ca_pem.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(path), _) => trusting_only(
            Client::builder(),
            &ca_bundle_contents(path).map_err(TelephonyError::Transport)?,
        ),
        (None, Some(pem)) => trusting_only(Client::builder(), pem.as_bytes()),
        (None, None) => trusting_process_roots(Client::builder()),
    }
    .redirect(redirect::Policy::none())
    .timeout(timeout);
    if !reject_unauthorized {
        builder = builder.danger_accept_invalid_certs(true);
    }
    if let Some(Host::Domain(domain)) = validated.host() {
        builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(domain, resolved_ips)));
    }
    builder
        .build()
        .map_err(|e| TelephonyError::Transport(e.to_string()))
}

/// Unified dispatcher across all alternative telephony providers.
#[derive(Debug, Clone)]
pub struct AlternativeTelephonyDispatcher {
    /// Waits before the second and third attempt to a Call & SMS Gateway (`[1s, 4s]`).
    pub gateway_retry_delays: [Duration; 2],
    /// When a request to Twilio is sent again.
    pub twilio_retry: TwilioRetryPolicy,
    ssrf_policy: SsrfPolicy,
    /// What the SMPP sessions it binds do with the delivery receipts their SMSCs send.
    smpp_receipts: Option<Arc<dyn crate::smpp_session::SmppReceipts>>,
}

impl Default for AlternativeTelephonyDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl AlternativeTelephonyDispatcher {
    /// Creates a new non-redirecting, SSRF-hardened dispatcher using strict
    /// public-only [`SsrfPolicy::default`].
    pub fn new() -> Self {
        Self {
            gateway_retry_delays: CALL_AND_SMS_GATEWAY_RETRY_DELAYS,
            twilio_retry: TwilioRetryPolicy::default(),
            ssrf_policy: SsrfPolicy::default(),
            smpp_receipts: None,
        }
    }

    /// Hands the delivery receipts an SMSC sends on an SMPP session this
    /// dispatcher binds to `receipts`, which move each message's SMS log.
    #[must_use]
    pub fn with_smpp_receipts(
        mut self,
        receipts: Arc<dyn crate::smpp_session::SmppReceipts>,
    ) -> Self {
        self.smpp_receipts = Some(receipts);
        self
    }

    /// Overrides the SSRF policy applied to telephony provider `base_url`s.
    /// Production defaults use strict public-only [`SsrfPolicy::default`].
    pub fn with_ssrf_policy(mut self, ssrf_policy: SsrfPolicy) -> Self {
        self.ssrf_policy = ssrf_policy;
        self
    }

    /// Dispatches an SMS (`is_call == false`) or voice call (`is_call == true`)
    /// through the configured alternative telephony provider, on the server's own
    /// account.
    pub async fn dispatch(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: &str,
        is_call: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        self.dispatch_on(cfg, to, message, is_call, false).await
    }

    /// [`Self::dispatch`], on a project's own account when `on_project_account`:
    /// what a provider reports later - an SMPP session's delivery receipts - is
    /// counted on that account (`providerConfig`).
    pub async fn dispatch_on(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: &str,
        is_call: bool,
        on_project_account: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let fitted = if is_call {
            fit_gateway_message(message)
        } else {
            fit_text_to_length(message, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN)
        };
        let base = cfg.base_url.trim_end_matches('/');

        match cfg.kind {
            TelephonyProviderKind::Twilio => {
                let ca_bundle = std::env::var_os(TWILIO_CA_BUNDLE);
                let client = build_pinned_telephony_client(
                    &self.ssrf_policy,
                    &cfg.base_url,
                    Duration::from_secs(30),
                    ca_bundle.as_deref(),
                )
                .await?;
                return self.dispatch_twilio(cfg, to, fitted, is_call, client).await;
            }
            TelephonyProviderKind::Gateway => {
                let client = build_pinned_telephony_client(
                    &self.ssrf_policy,
                    &cfg.base_url,
                    Duration::from_secs(10),
                    None,
                )
                .await?;
                return self
                    .dispatch_gateway(cfg, to, fitted, is_call, client)
                    .await;
            }
            TelephonyProviderKind::Smpp => {
                if is_call {
                    return Err(TelephonyError::Validation(
                        "SMPP supports SMS delivery only, not voice calls.".to_owned(),
                    ));
                }
                let (host, port, scheme_tls) = parse_tcp_endpoint(&cfg.base_url, 2775, "SMPP")?;
                let msg_id = send_smpp_sms(
                    &self.ssrf_policy,
                    &SmppSendRequest {
                        host,
                        port,
                        use_tls: cfg.use_tls || scheme_tls,
                        system_id: cfg.api_key.clone(),
                        password: cfg.api_secret.clone().unwrap_or_default(),
                        source_addr: cfg.from.clone(),
                        dest_addr: to.to_owned(),
                        message: fitted,
                        settings: cfg.smpp.clone(),
                        custom_ca_pem: cfg.custom_ca_pem.clone(),
                        reject_unauthorized: cfg.reject_unauthorized != Some(false),
                    },
                    self.smpp_receipts.clone(),
                    if on_project_account {
                        ou_delivery_ledger::DeliveryConfig::Project
                    } else {
                        ou_delivery_ledger::DeliveryConfig::Server
                    },
                )
                .await?;
                return Ok(ProviderDispatchResult {
                    provider: TelephonyProviderKind::Smpp,
                    external_id: msg_id,
                    status_code: 200,
                });
            }
            TelephonyProviderKind::Snpp => {
                if is_call {
                    return Err(TelephonyError::Validation(
                        "SNPP supports paging/SMS delivery only, not voice calls.".to_owned(),
                    ));
                }
                let (host, port, scheme_tls) =
                    parse_tcp_endpoint(&cfg.base_url, DEFAULT_SNPP_PORT, "SNPP")?;
                // A port that is no integer from 1 to 65535 is written as 0 (`isValidPort`).
                if port == 0 {
                    return Err(TelephonyError::Validation(
                        "SNPP: Port must be an integer between 1 and 65535.".to_owned(),
                    ));
                }
                let resp = send_snpp_page(
                    &self.ssrf_policy,
                    &SnppSendRequest {
                        host,
                        port,
                        use_tls: cfg.use_tls || scheme_tls,
                        login_id: (!cfg.api_key.trim().is_empty()).then(|| cfg.api_key.clone()),
                        password: cfg.api_secret.clone(),
                        pager_id: to.to_owned(),
                        message: fitted,
                        use_multi_line_data: cfg.snpp.use_multi_line_data,
                        timeout: cfg
                            .snpp
                            .timeout_ms
                            .map_or(DEFAULT_SNPP_TIMEOUT, Duration::from_millis),
                        custom_ca_pem: cfg.custom_ca_pem.clone(),
                        reject_unauthorized: cfg.reject_unauthorized != Some(false),
                    },
                )
                .await?;
                return Ok(ProviderDispatchResult {
                    provider: TelephonyProviderKind::Snpp,
                    external_id: (!resp.text.is_empty()).then_some(resp.text),
                    status_code: resp.code,
                });
            }
            _ => {}
        }

        if cfg.kind == TelephonyProviderKind::AzureAcs {
            Url::parse(&cfg.base_url).map_err(|e| {
                TelephonyError::Validation(format!("Azure Communication Services URL: {e}"))
            })?;
            STANDARD.decode(cfg.api_key.trim()).map_err(|e| {
                TelephonyError::Validation(format!(
                    "Azure Communication Services access key must be base64: {e}"
                ))
            })?;
        }

        let effective_policy = if cfg.kind == TelephonyProviderKind::SipVoiceGateway {
            // SIP Voice Gateway runs on-prem / sidecar (e.g. `http://sip-voice-gateway:3500`,
            // `ProviderHttpClient` `mode: "private"` in Node, `#14454` Finding 2).
            let mut p = self.ssrf_policy.clone();
            p.allow_private_networks = true;
            p
        } else {
            self.ssrf_policy.clone()
        };
        let timeout = if cfg.kind == TelephonyProviderKind::SipVoiceGateway {
            Duration::from_millis(cfg.timeout_ms.unwrap_or(30_000).clamp(1_000, 120_000))
        } else {
            Duration::from_secs(20)
        };
        let client = build_pinned_telephony_client_with_tls(
            &effective_policy,
            &cfg.base_url,
            timeout,
            None,
            cfg.custom_ca_pem.as_deref(),
            cfg.reject_unauthorized.unwrap_or(true),
        )
        .await?;

        let request = match cfg.kind {
            TelephonyProviderKind::Twilio
            | TelephonyProviderKind::Gateway
            | TelephonyProviderKind::Smpp
            | TelephonyProviderKind::Snpp => {
                return Err(TelephonyError::Validation(
                    "unexpected telephony provider dispatch branch".to_owned(),
                ));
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
                let request = client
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
                let (target, payload) = if is_call {
                    let voice_id =
                        resolve_polly_voice_id(cfg.voice.as_deref(), cfg.locale.as_deref());
                    (
                        "PinpointSMSVoiceV2.SendVoiceMessage",
                        json!({
                            "DestinationPhoneNumber": to,
                            "OriginationIdentity": cfg.from,
                            "MessageBody": build_polly_ssml(&fitted),
                            "MessageBodyTextType": "SSML",
                            "VoiceId": voice_id,
                        }),
                    )
                } else {
                    (
                        "PinpointSMSVoiceV2.SendTextMessage",
                        json!({
                            "DestinationPhoneNumber": to,
                            "OriginationIdentity": cfg.from,
                            "MessageBody": fitted,
                            "MessageType": "TRANSACTIONAL",
                        }),
                    )
                };
                let body = payload.to_string().into_bytes();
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
                client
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
                client
                    .post(url)
                    .headers(signed)
                    .header(
                        http::header::CONTENT_TYPE,
                        "application/x-www-form-urlencoded",
                    )
                    .body(body)
            }
            TelephonyProviderKind::Telnyx => {
                if is_call {
                    let app_id = cfg
                        .region_or_plan
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            TelephonyError::Validation(
                                "Telnyx: TeXML Application ID (or Connection ID) is required for voice calls.".to_owned(),
                            )
                        })?;
                    let texml =
                        build_telnyx_texml(&fitted, cfg.voice.as_deref(), cfg.locale.as_deref());
                    let mut body = Map::new();
                    body.insert("To".to_owned(), json!(to));
                    body.insert("From".to_owned(), json!(cfg.from));
                    body.insert("Texml".to_owned(), json!(texml));
                    if let Some(cb) = cfg
                        .status_callback_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        body.insert("StatusCallback".to_owned(), json!(cb));
                        body.insert(
                            "StatusCallbackEvent".to_owned(),
                            json!("initiated ringing answered completed"),
                        );
                        body.insert("StatusCallbackMethod".to_owned(), json!("POST"));
                    }
                    client
                        .post(format!("{base}/v2/texml/calls/{}", path_segment(app_id)))
                        .bearer_auth(&cfg.api_key)
                        .json(&Value::Object(body))
                } else {
                    let mut body = Map::new();
                    body.insert("to".to_owned(), json!(to));
                    body.insert("from".to_owned(), json!(cfg.from));
                    body.insert("text".to_owned(), json!(fitted));
                    if let Some(cb) = cfg
                        .status_callback_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        body.insert("webhook_url".to_owned(), json!(cb));
                    }
                    client
                        .post(format!("{base}/v2/messages"))
                        .bearer_auth(&cfg.api_key)
                        .json(&Value::Object(body))
                }
            }
            TelephonyProviderKind::Vonage => {
                if is_call {
                    let private_key_pem = cfg.api_secret.as_deref().unwrap_or("");
                    let jwt = sign_vonage_jwt(
                        &cfg.api_key,
                        private_key_pem,
                        Utc::now().timestamp(),
                        900,
                    )?;
                    let mut talk = Map::new();
                    talk.insert("action".to_owned(), json!("talk"));
                    talk.insert("text".to_owned(), json!(fitted));
                    talk.insert("bargeIn".to_owned(), json!(false));
                    if let Some(lang) = cfg
                        .locale
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        talk.insert("language".to_owned(), json!(lang));
                    }
                    let mut body = Map::new();
                    body.insert(
                        "to".to_owned(),
                        json!([{ "type": "phone", "number": strip_leading_plus(to) }]),
                    );
                    body.insert(
                        "from".to_owned(),
                        json!({ "type": "phone", "number": strip_leading_plus(&cfg.from) }),
                    );
                    body.insert("ncco".to_owned(), Value::Array(vec![Value::Object(talk)]));
                    if let Some(cb) = cfg
                        .status_callback_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        body.insert("event_url".to_owned(), json!([cb]));
                        body.insert("event_method".to_owned(), json!("POST"));
                    }
                    client
                        .post(format!("{base}/v1/calls"))
                        .bearer_auth(&jwt)
                        .json(&Value::Object(body))
                } else {
                    let mut body = Map::new();
                    body.insert("api_key".to_owned(), json!(cfg.api_key));
                    body.insert(
                        "api_secret".to_owned(),
                        json!(cfg.api_secret.as_deref().unwrap_or("")),
                    );
                    body.insert("to".to_owned(), json!(strip_leading_plus(to)));
                    body.insert("from".to_owned(), json!(strip_leading_plus(&cfg.from)));
                    body.insert("text".to_owned(), json!(fitted));
                    if let Some(cb) = cfg
                        .status_callback_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        body.insert("callback".to_owned(), json!(cb));
                    }
                    client
                        .post(format!("{base}/sms/json"))
                        .json(&Value::Object(body))
                }
            }
            TelephonyProviderKind::Plivo => {
                let account = path_segment(&cfg.api_key);
                let (path, body) = if is_call {
                    let answer_url = cfg
                        .answer_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            TelephonyError::Validation(
                                "Plivo: answer_url is required to serve Plivo answer XML for outbound calls.".to_owned(),
                            )
                        })?;
                    let mut payload = Map::new();
                    payload.insert("from".to_owned(), json!(cfg.from));
                    payload.insert("to".to_owned(), json!(to));
                    payload.insert("answer_url".to_owned(), json!(answer_url));
                    payload.insert("answer_method".to_owned(), json!("POST"));
                    if let Some(cb) = cfg
                        .status_callback_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        payload.insert("hangup_url".to_owned(), json!(cb));
                        payload.insert("hangup_method".to_owned(), json!("POST"));
                    }
                    (
                        format!("/v1/Account/{account}/Call/"),
                        Value::Object(payload),
                    )
                } else {
                    let mut payload = Map::new();
                    payload.insert("src".to_owned(), json!(cfg.from));
                    payload.insert("dst".to_owned(), json!(to));
                    payload.insert("text".to_owned(), json!(fitted));
                    if let Some(cb) = cfg
                        .status_callback_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        payload.insert("url".to_owned(), json!(cb));
                        payload.insert("method".to_owned(), json!("POST"));
                    }
                    (
                        format!("/v1/Account/{account}/Message/"),
                        Value::Object(payload),
                    )
                };
                client
                    .post(format!("{base}{path}"))
                    .basic_auth(&cfg.api_key, cfg.api_secret.as_deref())
                    .json(&body)
            }
            TelephonyProviderKind::AzureAcs => {
                let (path, body) = if is_call {
                    let callback_uri = cfg
                        .status_callback_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            TelephonyError::Validation(
                                "Azure Communication Services: status_callback_url (callbackUri) is required for Call Automation outbound calls.".to_owned(),
                            )
                        })?;
                    (
                        "/calling/callConnections?api-version=2024-04-15",
                        json!({
                            "targets": [{
                                "kind": "phoneNumber",
                                "phoneNumber": { "value": to }
                            }],
                            "sourceCallerIdNumber": { "value": cfg.from },
                            "callbackUri": callback_uri
                        }),
                    )
                } else {
                    (
                        "/sms?api-version=2021-03-07",
                        json!({
                            "from": cfg.from,
                            "smsRecipients": [{
                                "to": to,
                                "repeatabilityRequestId": Uuid::new_v4().to_string(),
                                "repeatabilityFirstSent": Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
                            }],
                            "message": fitted,
                            "smsSendOptions": {
                                "enableDeliveryReport": true
                            }
                        }),
                    )
                };
                Self::azure_acs_request(
                    &client,
                    &format!("{base}{path}"),
                    body.to_string(),
                    &cfg.api_key,
                )?
            }
            TelephonyProviderKind::Sinch => {
                if is_call {
                    let path = "/calling/v1/callouts";
                    let locale = cfg.locale.as_deref().unwrap_or("en-US");
                    let body_json = json!({
                        "method": "ttsCallout",
                        "ttsCallout": {
                            "cli": cfg.from,
                            "destination": { "type": "number", "endpoint": to },
                            "locale": locale,
                            "text": fitted,
                            "enableAce": false,
                            "enableDice": true,
                            "enablePie": false
                        }
                    });
                    let body_str = body_json.to_string();
                    let content_type = "application/json; charset=UTF-8";
                    let ts = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
                    let (auth_header, x_timestamp) = sign_sinch_voice_request(
                        "POST",
                        path,
                        &body_str,
                        content_type,
                        &cfg.api_key,
                        cfg.api_secret.as_deref().unwrap_or(""),
                        &ts,
                    )?;
                    client
                        .post(format!("{base}{path}"))
                        .header(http::header::AUTHORIZATION, auth_header)
                        .header(HeaderName::from_static("x-timestamp"), x_timestamp)
                        .header(http::header::CONTENT_TYPE, content_type)
                        .body(body_str)
                } else {
                    let plan = path_segment(cfg.region_or_plan.as_deref().unwrap_or("plan"));
                    let mut payload = Map::new();
                    payload.insert("from".to_owned(), json!(cfg.from));
                    payload.insert("to".to_owned(), json!([to]));
                    payload.insert("body".to_owned(), json!(fitted));
                    if let Some(cb) = cfg
                        .status_callback_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        payload.insert("delivery_report".to_owned(), json!("summary"));
                        payload.insert("callback_url".to_owned(), json!(cb));
                    }
                    client
                        .post(format!("{base}/xms/v1/{plan}/batches"))
                        .bearer_auth(&cfg.api_key)
                        .json(&Value::Object(payload))
                }
            }
            TelephonyProviderKind::SipVoiceGateway => {
                let call_id = cfg
                    .call_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                let mut payload = Map::new();
                payload.insert("callId".to_owned(), json!(call_id));
                payload.insert("to".to_owned(), json!(to));
                if !cfg.from.trim().is_empty() {
                    payload.insert("from".to_owned(), json!(cfg.from.trim()));
                }
                payload.insert("message".to_owned(), json!(fitted));
                if let Some(lang) = cfg
                    .locale
                    .as_deref()
                    .or(cfg.voice.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    payload.insert("language".to_owned(), json!(lang));
                }
                if let Some(actions) = cfg.actions.as_ref().filter(|a| !a.is_empty()) {
                    payload.insert("actions".to_owned(), json!(actions));
                }
                if let Some(cb) = cfg
                    .status_callback_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    payload.insert("statusCallbackUrl".to_owned(), json!(cb));
                }
                if let Some(sip) = cfg.sip_override.as_ref().filter(|v| !v.is_null()) {
                    payload.insert("sip".to_owned(), sip.clone());
                }
                let raw_body = Value::Object(payload).to_string();
                let mut req = client
                    .post(format!("{base}/call"))
                    .header(http::header::CONTENT_TYPE, "application/json")
                    .body(raw_body.clone());
                if !cfg.api_key.trim().is_empty() {
                    let sig = sign_sip_voice_gateway_payload(&raw_body, cfg.api_key.trim());
                    req = req.header(HeaderName::from_static("x-oneuptime-signature"), sig);
                }
                req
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
        if cfg.kind == TelephonyProviderKind::SipVoiceGateway {
            if let Some(outcome) = parsed
                .get("outcome")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
            {
                if outcome == "failed" {
                    let msg = parsed
                        .get("statusMessage")
                        .and_then(Value::as_str)
                        .unwrap_or("SIP Voice Gateway reported call failed.")
                        .to_owned();
                    return Err(TelephonyError::Provider {
                        provider: "SipVoiceGateway".to_owned(),
                        status_code: status.as_u16(),
                        message: msg,
                    });
                }
            }
        }
        Ok(ProviderDispatchResult {
            provider: cfg.kind,
            external_id: provider_message_id(&parsed).or_else(|| {
                if cfg.kind == TelephonyProviderKind::SipVoiceGateway {
                    cfg.call_id.clone()
                } else {
                    None
                }
            }),
            status_code: status.as_u16(),
        })
    }

    /// Calls `POST {base}/test` on a SIP Voice Gateway (`rust/crates/ou-sip-gateway/src/server.rs`).
    pub async fn test_sip_voice_gateway(
        &self,
        cfg: &AlternativeProviderConfig,
    ) -> Result<Value, TelephonyError> {
        let base = cfg.base_url.trim_end_matches('/');
        let mut policy = self.ssrf_policy.clone();
        policy.allow_private_networks = true;
        let timeout = Duration::from_millis(cfg.timeout_ms.unwrap_or(30_000).clamp(1_000, 120_000));
        let client = build_pinned_telephony_client_with_tls(
            &policy,
            &cfg.base_url,
            timeout,
            None,
            cfg.custom_ca_pem.as_deref(),
            cfg.reject_unauthorized.unwrap_or(true),
        )
        .await?;
        let mut payload = Map::new();
        if let Some(sip) = cfg.sip_override.as_ref().filter(|v| !v.is_null()) {
            payload.insert("sip".to_owned(), sip.clone());
        }
        let raw_body = Value::Object(payload).to_string();
        let mut req = client
            .post(format!("{base}/test"))
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(raw_body.clone());
        if !cfg.api_key.trim().is_empty() {
            let sig = sign_sip_voice_gateway_payload(&raw_body, cfg.api_key.trim());
            req = req.header(HeaderName::from_static("x-oneuptime-signature"), sig);
        }
        let resp = req.send().await.map_err(request_error)?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(TelephonyError::Provider {
                provider: "SipVoiceGateway".to_owned(),
                status_code: status.as_u16(),
                message: text,
            });
        }
        Ok(serde_json::from_str(&text).unwrap_or_else(|_| json!({ "ok": true })))
    }

    /// A request to Azure Communication Services signed with its access key (HMAC-SHA256
    /// over method, path and query, date, host and body hash), as Node's
    /// `Providers/AzureAcs/AzureAcsAuth.ts` `signAzureAcsRequest` signs it. The key
    /// itself is never sent.
    fn azure_acs_request(
        client: &Client,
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
        Ok(client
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
        client: Client,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let mut twilio = TwilioClient::from_parts(
            cfg.api_key.clone(),
            cfg.api_secret.clone().unwrap_or_default(),
            cfg.from.clone(),
            Some(cfg.base_url.clone()),
        );
        twilio.client = Ok(client);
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
        client: Client,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let mut gateway = CallAndSmsGatewayClient::new(cfg.base_url.clone(), cfg.api_key.clone());
        gateway.client = client;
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

fn parse_tcp_endpoint(
    raw: &str,
    default_port: u16,
    label: &str,
) -> Result<(String, u16, bool), TelephonyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TelephonyError::Validation(format!(
            "{label}: host/endpoint URL is required."
        )));
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("tcp://{trimmed}")
    };
    let parsed = Url::parse(&with_scheme)
        .map_err(|e| TelephonyError::Validation(format!("{label}: invalid endpoint URL: {e}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| TelephonyError::Validation(format!("{label}: endpoint missing host.")))?
        .to_owned();
    let port = parsed.port().unwrap_or(default_port);
    let scheme_tls = matches!(
        parsed.scheme().to_ascii_lowercase().as_str(),
        "smpps" | "snpps" | "tls" | "https"
    );
    Ok((host, port, scheme_tls))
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

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::testing::{run_again, TestCa, TestError};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_rustls::TlsAcceptor;

    /// Set in the child: the base URL of the Twilio stand-in, and whether its
    /// SMS must reach it.
    const CHILD_BASE_URL: &str = "OU_NOTIFICATIONS_TWILIO_CA_CHILD_BASE_URL";
    const CHILD_REACHES: &str = "OU_NOTIFICATIONS_TWILIO_CA_CHILD_REACHES";

    /// What every child is run without, unless it sets it: a proxy, and roots.
    const UNSET: [&str; 11] = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
        "REQUEST_METHOD",
        "NODE_EXTRA_CA_CERTS",
        TWILIO_CA_BUNDLE,
    ];

    /// What `stream` sends up to the end of its head: a request's line and
    /// headers.
    async fn head_of(stream: &mut (impl AsyncRead + Unpin)) -> String {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n")
            && stream.read(&mut byte).await.is_ok_and(|read| read == 1)
        {
            head.push(byte[0]);
        }
        String::from_utf8_lossy(&head).into_owned()
    }

    /// A server's task, which ends once the connections it waits for have come.
    type Served = tokio::task::JoinHandle<std::io::Result<()>>;

    /// A Twilio on 127.0.0.1 that `ca` signed for, as `127.0.0.1` and as
    /// `api.twilio.com`, taking each message it is sent as `SM1`, on each of
    /// the next `connections` connections in turn; its port, how many
    /// requests reached it, and its task.
    async fn twilio_stand_in(
        ca: &TestCa,
        connections: usize,
    ) -> Result<(u16, Arc<AtomicUsize>, Served), TestError> {
        let names = ["127.0.0.1", "api.twilio.com"];
        let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(&names)?));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let reached = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&reached);
        let served = tokio::spawn(async move {
            for _ in 0..connections {
                let (tcp, _) = listener.accept().await?;
                // A client that refuses the certificate sends nothing.
                if let Ok(mut tls) = acceptor.accept(tcp).await {
                    let head = head_of(&mut tls).await;
                    let length = head
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|n| n.trim().parse().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    let mut body = vec![0u8; length];
                    tls.read_exact(&mut body).await?;
                    counted.fetch_add(1, Ordering::SeqCst);
                    let answer = "HTTP/1.1 201 Created\r\ncontent-type: application/json\r\ncontent-length: 13\r\nconnection: close\r\n\r\n{\"sid\":\"SM1\"}";
                    // The client may hang up as soon as it has its answer.
                    let _ = tls.write_all(answer.as_bytes()).await;
                    let _ = tls.shutdown().await;
                }
            }
            Ok(())
        });
        Ok((port, reached, served))
    }

    /// An http:// proxy on 127.0.0.1 that tunnels the `CONNECT` of each of the
    /// next `connections` connections in turn to the port `to` on 127.0.0.1;
    /// its port, the authorities it was asked for, and its task.
    async fn tunnelling_proxy(
        to: u16,
        connections: usize,
    ) -> Result<(u16, Arc<Mutex<Vec<String>>>, Served), TestError> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&asked);
        let served = tokio::spawn(async move {
            for _ in 0..connections {
                let (mut client, _) = listener.accept().await?;
                let head = head_of(&mut client).await;
                let authority = head.split_whitespace().nth(1).unwrap_or_default();
                heard.lock().push(authority.to_string());
                let mut upstream = TcpStream::connect(("127.0.0.1", to)).await?;
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await?;
                // Either end may hang up abruptly once it is done.
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            }
            Ok(())
        });
        Ok((port, asked, served))
    }

    /// A client of the stand-in at `base_url`, as the server makes one from its
    /// environment, never sending a request again.
    fn twilio_at(base_url: String) -> TwilioClient {
        let mut twilio = TwilioClient::new(
            concat!("AC", "test"),
            concat!("auth-", "token"),
            "+15550000000",
            Some(base_url),
        );
        twilio.retry.never_reached = NeverReachedRetry {
            delays: [Duration::ZERO; 2],
            budget: Duration::ZERO,
        };
        twilio
    }

    /// A connection to Twilio trusts the certificates of the file
    /// `TWILIO_CA_BUNDLE` names alone, directly and inside a proxy's tunnel,
    /// in place of this process's roots, as Node's TwilioHttpClient hands them
    /// to it as its `ca`; without the variable, this process's roots. A
    /// process reads `NODE_EXTRA_CA_CERTS` once, so each case is a child's.
    #[tokio::test]
    async fn twilio_trusts_its_ca_bundle_alone_directly_and_inside_a_proxys_tunnel(
    ) -> Result<(), TestError> {
        if let Some(base_url) = std::env::var_os(CHILD_BASE_URL) {
            let base_url = base_url.into_string().map_err(|_| "not text")?;
            let sent = twilio_at(base_url)
                .send_sms("+15551230000", "hello", None)
                .await;
            if std::env::var_os(CHILD_REACHES).is_some() {
                assert_eq!(sent?, "SM1");
            } else {
                assert!(
                    matches!(sent, Err(TelephonyError::Transport(_))),
                    "{sent:?}"
                );
            }
            return Ok(());
        }
        let test =
            "voice_sms::tests::twilio_trusts_its_ca_bundle_alone_directly_and_inside_a_proxys_tunnel";
        let (twilio, other) = (TestCa::new("Twilio's Root")?, TestCa::new("Other Root")?);
        let (twilio_file, other_file) = (twilio.pem_file()?, other.pem_file()?);
        // Five connections reach Twilio, two of them through the proxy.
        let (port, reached, twilio_served) = twilio_stand_in(&twilio, 5).await?;
        let (proxy_port, asked, proxy_served) = tunnelling_proxy(port, 2).await?;
        let direct = (
            CHILD_BASE_URL,
            OsString::from(format!("https://127.0.0.1:{port}")),
        );
        let tunnelled = (
            CHILD_BASE_URL,
            OsString::from(format!("https://api.twilio.com:{port}")),
        );
        let proxy = (
            "HTTPS_PROXY",
            OsString::from(format!("http://127.0.0.1:{proxy_port}")),
        );
        let bundle =
            |file: &tempfile::NamedTempFile| (TWILIO_CA_BUNDLE, OsString::from(file.path()));
        let extra = ("NODE_EXTRA_CA_CERTS", OsString::from(twilio_file.path()));
        let reaches = (CHILD_REACHES, OsString::from("1"));

        // The bundle vouches for Twilio: the SMS goes, directly and through
        // the tunnel the proxy opens to api.twilio.com.
        run_again(
            test,
            &[direct.clone(), bundle(&twilio_file), reaches.clone()],
            &UNSET,
        )
        .await?;
        let through = [
            tunnelled.clone(),
            proxy.clone(),
            bundle(&twilio_file),
            reaches.clone(),
        ];
        run_again(test, &through, &UNSET).await?;
        assert_eq!(reached.load(Ordering::SeqCst), 2);
        assert_eq!(*asked.lock(), [format!("api.twilio.com:{port}")]);

        // A bundle that does not is trusted in place of this process's roots,
        // which do: nothing reaches Twilio, directly or through the tunnel.
        run_again(
            test,
            &[direct.clone(), bundle(&other_file), extra.clone()],
            &UNSET,
        )
        .await?;
        run_again(
            test,
            &[tunnelled, proxy, bundle(&other_file), extra.clone()],
            &UNSET,
        )
        .await?;
        assert_eq!(reached.load(Ordering::SeqCst), 2);
        assert_eq!(asked.lock().len(), 2);

        // Without the variable, this process's roots.
        run_again(test, &[direct, extra, reaches], &UNSET).await?;
        assert_eq!(reached.load(Ordering::SeqCst), 3);
        proxy_served.await??;
        twilio_served.await??;
        Ok(())
    }

    /// A file Node's TwilioHttpClient cannot read fails every send with Node's
    /// words, its `fs.readFileSync`'s, and sends nothing.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_ca_bundle_that_cannot_be_read_fails_every_send_with_nodes_words(
    ) -> Result<(), TestError> {
        let dir = tempfile::tempdir()?;
        let at = |name: &str| dir.path().join(name);
        let shown = |name: &str| at(name).display().to_string();
        std::fs::write(at("ca.pem"), "not a certificate\n")?;
        std::os::unix::fs::symlink(at("b"), at("a"))?;
        std::os::unix::fs::symlink(at("a"), at("b"))?;
        let long = "x".repeat(300);
        let mut cases = vec![
            (
                OsString::new(),
                "ENOENT: no such file or directory, open ''".to_string(),
            ),
            (
                at("gone.pem").into(),
                format!(
                    "ENOENT: no such file or directory, open '{}'",
                    shown("gone.pem")
                ),
            ),
            (
                dir.path().into(),
                "EISDIR: illegal operation on a directory, read".to_string(),
            ),
            (
                at("ca.pem").join("ca.pem").into(),
                format!(
                    "ENOTDIR: not a directory, open '{}/ca.pem'",
                    shown("ca.pem")
                ),
            ),
            (
                at("a").into(),
                format!(
                    "ELOOP: too many symbolic links encountered, open '{}'",
                    shown("a")
                ),
            ),
            (
                at(&long).into(),
                format!("ENAMETOOLONG: name too long, open '{}'", shown(&long)),
            ),
        ];
        // Linux opens no socket (ENXIO); other systems refuse it otherwise.
        #[cfg(target_os = "linux")]
        let _listening = {
            let listening = std::os::unix::net::UnixListener::bind(at("socket"))?;
            cases.push((
                at("socket").into(),
                format!(
                    "ENXIO: no such device or address, open '{}'",
                    shown("socket")
                ),
            ));
            listening
        };
        // A file this user may not read, unless the user may read any.
        std::fs::write(at("locked.pem"), "x")?;
        std::fs::set_permissions(
            at("locked.pem"),
            std::os::unix::fs::PermissionsExt::from_mode(0o000),
        )?;
        if std::fs::read(at("locked.pem")).is_err() {
            cases.push((
                at("locked.pem").into(),
                format!("EACCES: permission denied, open '{}'", shown("locked.pem")),
            ));
        }
        let (port, reached, _) = twilio_stand_in(&TestCa::new("Twilio's Root")?, 0).await?;
        for (ca_bundle, node_says) in cases {
            let twilio = TwilioClient {
                client: twilio_http_client(Some(&ca_bundle)),
                ..twilio_at(format!("https://127.0.0.1:{port}"))
            };
            let sent = twilio.send_sms("+15551230000", "hello", None).await;
            assert!(
                matches!(&sent, Err(TelephonyError::Validation(why)) if *why == node_says),
                "{sent:?}"
            );
        }
        assert_eq!(reached.load(Ordering::SeqCst), 0);
        Ok(())
    }

    /// What Node's fs says of an error: its code and libuv's words for it, or,
    /// for one it has no name for, its number, as Node said of EBADFD (77 on
    /// Linux) reading /dev/net/tun.
    #[cfg(unix)]
    #[test]
    fn an_error_is_said_as_nodes_fs_says_it() {
        assert_eq!(
            node_fs_error(&io::Error::from_raw_os_error(77), "read", None),
            "Unknown system error -77: Unknown system error -77, read"
        );
        let busy = io::Error::from_raw_os_error(Errno::BUSY.raw_os_error());
        assert_eq!(
            node_fs_error(&busy, "open", Some(Path::new("/ca.pem"))),
            "EBUSY: resource busy or locked, open '/ca.pem'"
        );
    }

    /// On Linux every error Node names on Linux is named, those only Linux
    /// has among them (#14564), by their numbers on x86-64 and Arm.
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn linux_names_every_error_node_names_on_linux() {
        assert_eq!(NODE_ERRNO_WORDS.len(), 67);
        for (number, said) in [
            (49, "EUNATCH: protocol driver not attached"),
            (61, "ENODATA: no data available"),
            (64, "ENONET: machine is not on the network"),
            (121, "EREMOTEIO: remote I/O error"),
        ] {
            assert_eq!(
                node_fs_error(&io::Error::from_raw_os_error(number), "read", None),
                format!("{said}, read")
            );
        }
    }

    /// The file is read once per path, as Node keeps what it read: a client is
    /// made from the path when the file is gone. One that could not be read is
    /// read again when the next client is made.
    #[test]
    fn a_ca_bundle_is_read_once_per_path() -> Result<(), TestError> {
        let dir = tempfile::tempdir()?;
        let read = dir.path().join("ca.pem");
        std::fs::write(&read, "x")?;
        assert!(twilio_http_client(Some(read.as_os_str())).is_ok());
        std::fs::remove_file(&read)?;
        assert!(twilio_http_client(Some(read.as_os_str())).is_ok());
        let later = dir.path().join("later.pem");
        assert!(twilio_http_client(Some(later.as_os_str())).is_err());
        std::fs::write(&later, "x")?;
        assert!(twilio_http_client(Some(later.as_os_str())).is_ok());
        Ok(())
    }

    #[test]
    fn telephony_configs_redact_secrets_in_debug() {
        let gw = CallAndSmsGatewayClient::new("https://gw.example", "gateway-hmac-secret-999");
        let gw_dbg = format!("{gw:?}");
        assert!(gw_dbg.contains("[REDACTED]"));
        assert!(!gw_dbg.contains("gateway-hmac-secret-999"));

        let alt = AlternativeProviderConfig {
            kind: TelephonyProviderKind::Telnyx,
            base_url: "https://api.telnyx.com".into(),
            api_key: "telnyx-key-secret".into(),
            api_secret: Some("telnyx-secondary-secret".into()),
            from: "+15550000000".into(),
            region_or_plan: None,
            body_template: None,
            ..AlternativeProviderConfig::default()
        };
        let alt_dbg = format!("{alt:?}");
        assert!(alt_dbg.contains("[REDACTED]"));
        assert!(!alt_dbg.contains("telnyx-key-secret"));
        assert!(!alt_dbg.contains("telnyx-secondary-secret"));

        let twilio = TwilioClient::new("AC123456", "twilio-auth-secret-777", "+15550001111", None);
        let twilio_dbg = format!("{twilio:?}");
        assert!(twilio_dbg.contains("[REDACTED]"));
        assert!(!twilio_dbg.contains("twilio-auth-secret-777"));
    }
}
