//! Twilio Voice/SMS, exact TwiML builder (`<= 4,000` characters), Twilio HMAC-SHA1
//! webhook signature & dual-lock callback verification, Call & SMS Gateway
//! (`version: 1`, `3` attempts `[1s, 4s]`), Alternative Telephony Provider
//! Dispatcher (all 10 alternative providers), and PhoneNumber lifecycle service.

use crate::messaging_push::OWN_SERVICE_RETRY_DELAYS;
use crate::tries::{tried, NoAnswer};
use crate::webhook_target::RefusedTarget;
use aws_lc_rs::hmac;
use base64::Engine as _;
use ou_delivery_ledger::reason::ReasonSource;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::Value;
use std::io::Read as _;
use std::time::Duration;
use thiserror::Error;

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
/// Under what Node's servers, and these, keep what a call through Plivo is to say while it rings.
pub const PLIVO_ANSWER_CACHE_NAMESPACE: &str = "plivo-answer-xml";
/// The same for a call through Azure Communication Services.
pub const ACS_CALL_STATE_NAMESPACE: &str = "azure-acs-call-state";
/// Maximum TwiML iterative shrinking passes.
pub(super) const MAX_TWIML_FIT_ATTEMPTS: usize = 4;
/// The key that ends a call's prompt early: none (Node `CALL_KEYPAD_FINISH_ON_KEY`).
/// Twilio's default `#` ended the prompt with no key at all: the call said its
/// no-input words and hung up.
const CALL_KEYPAD_FINISH_ON_KEY: &str = "";
/// How long a prompt listens for a key when its step names no timeout
/// (Node `CALL_DEFAULT_PROMPT_TIMEOUT_IN_SECONDS`).
const CALL_DEFAULT_PROMPT_TIMEOUT_SECONDS: u32 = 5;
/// The longest a prompt listens for a key (Node `MAX_PROMPT_TIMEOUT_IN_SECONDS`).
const MAX_PROMPT_TIMEOUT_SECONDS: u32 = 60;
/// How many times a call asks for a key again, and the seconds it waits before that (Node
/// `CALL_PROMPT_REPEATS`, `CALL_PROMPT_REPEAT_PAUSE_IN_SECONDS`).
const PROMPT_REPEATS: u32 = 1;
const PROMPT_REPEAT_PAUSE_SECONDS: u32 = 5;
/// Twilio's REST API.
const TWILIO_API_BASE_URL: &str = "https://api.twilio.com";
/// The file of the certificate authorities Twilio's requests trust alone (Node's
/// TwilioHttpClient reads `TWILIO_CA_BUNDLE`).
pub(super) const TWILIO_CA_BUNDLE: &str = "TWILIO_CA_BUNDLE";
/// How the gateway is named where people read about a delivery (Node
/// `CALL_AND_SMS_GATEWAY_NAME`).
const CALL_AND_SMS_GATEWAY_NAME: &str = "the SMS and call gateway";
/// What a test request to the gateway says (Node `buildCallAndSmsGatewayTestPayload`).
const CALL_AND_SMS_GATEWAY_TEST_MESSAGE: &str =
    "This is a test of your SMS and call gateway from OneUptime. Answer 2xx and send nothing.";
/// Waits before the gateway's second and third attempt (Node `SIGNED_WEBHOOK_RETRY_DELAYS_MS`).
const CALL_AND_SMS_GATEWAY_RETRY_DELAYS: [Duration; 2] = OWN_SERVICE_RETRY_DELAYS;

/// Errors returned by voice, SMS, telephony gateway, and phone number operations. As text, each
/// is what the people of a project read of it: in a test's answer, the message's log and the
/// on-call timeline.
#[derive(Debug, Clone, Error)]
pub enum TelephonyError {
    /// Invalid request parameter or configuration.
    #[error("{0}")]
    Validation(String),
    /// Provider HTTP API rejected the request.
    #[error("{}", refusal_words(provider, *status_code, message))]
    Provider {
        /// Provider name.
        provider: String,
        /// HTTP status code.
        status_code: u16,
        /// What became of it, in a sentence. Twilio's own answer, when it was Twilio: its code
        /// is read from it.
        message: String,
    },
    /// The provider was not reached: nothing went out.
    #[error("{0}")]
    NotReached(String),
    /// A request went out and got no answer, or not a whole one: the provider may have taken it.
    #[error("{0}")]
    Transport(String),
}

/// A refusal in a sentence: of Twilio's answer, the one it gives.
fn refusal_words(provider: &str, status_code: u16, message: &str) -> String {
    if provider != "Twilio" {
        return message.to_owned();
    }
    twilio_sentence(message).unwrap_or_else(|| format!("Twilio returned HTTP {status_code}."))
}

/// Why a call or an SMS failed, as OneUptime Health > Delivery counts it
/// (`NotificationDeliveryReason.fromError`, Twilio's source): Twilio's error code from its
/// answer, else the HTTP status the provider answered. `None` when it says neither, as for a
/// provider that was never reached, or one that answers 200 and says that it did not send.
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
    if (200..300).contains(status_code) {
        return None;
    }
    ou_delivery_ledger::reason::of_http_status(*status_code)
}

/// Why `provider` gave no answer. A request that could not be built — a URL or header value
/// that cannot be sent — is the configuration's fault; any other failure is the transport's.
pub(super) fn request_error(provider: &str, no_answer: impl Into<NoAnswer>) -> TelephonyError {
    let NoAnswer { error, tries } = no_answer.into();
    let said: fn(String) -> TelephonyError = if error.is_builder() {
        TelephonyError::Validation
    } else if error.is_connect() {
        TelephonyError::NotReached
    } else {
        TelephonyError::Transport
    };
    said(tried(&unanswered(provider, error), tries))
}

/// The error of a message whose provider's server is not asked, in these `words`.
pub(super) fn target_error(refusal: &RefusedTarget, words: String) -> TelephonyError {
    if refusal.may_pass {
        TelephonyError::NotReached(words)
    } else {
        TelephonyError::Validation(words)
    }
}

/// What a value put in a URL path is escaped of: everything but letters, digits, `-`,
/// `_` and `~`.
pub(super) const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

/// `segment` as one path segment of a URL: a `/`, `?` or `#` in it cannot add segments,
/// a query or a fragment to the request.
pub(super) fn path_segment(segment: &str) -> String {
    utf8_percent_encode(segment, PATH_SEGMENT).to_string()
}

pub(super) fn hmac_sha256(key: &[u8], data: &[u8]) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data)
}

mod alternative_providers;
mod alternative_signing;
mod call_words;
mod gateway_client;
mod provider_address;
mod provider_check;
mod provider_config;
mod provider_settings;
mod provider_words;
mod providers;
mod sender;
mod sent_lines;
#[cfg(test)]
#[path = "voice_sms_tests.rs"]
mod tests;
mod twilio_client;
mod twiml_speech;
mod voicemail;

#[cfg(any(test, feature = "testkit"))]
pub use alternative_providers::build_telnyx_texml;
pub use alternative_providers::{
    build_azure_acs_recognize_payload, build_plivo_voice_xml, build_plivo_voice_xml_with_steps,
    build_polly_ssml, build_sinch_ace_dtmf_svaml, build_telnyx_texml_with_gather,
    resolve_polly_voice_id, sign_sinch_voice_request, sign_sip_voice_gateway_payload,
    sign_vonage_jwt, strip_leading_plus, verify_plivo_v3_signature,
    verify_sip_voice_gateway_signature, AlternativeTelephonyDispatcher, ProviderDispatchResult,
    TelephonyProviderKind,
};
pub(crate) use call_words::words_of_an_unknown_call;
pub use call_words::{CallWords, Speaker, SpokenCall};
pub use gateway_client::{
    build_call_and_sms_gateway_payload, verify_gateway_status_callback, CallAndSmsGatewayClient,
    CallAndSmsGatewayEvent, GatewayActionLinks, GatewayInLanguage, GatewayPayloadInput,
    GatewaySendOutcome,
};
pub(crate) use provider_address::allowed_target;
pub(crate) use provider_check::settings_problem;
pub use provider_config::{
    AlternativeCallGather, AlternativeProviderConfig, InEnglish, MessageAbout, OutgoingMessage,
    ProviderOwner,
};
pub(crate) use provider_settings::parse_secrets_object;
pub use provider_settings::ProviderSettings;
pub use provider_words::provider_error_text;
pub(crate) use provider_words::{scrubbed_provider_text, unanswered};
pub(crate) use providers::azure::{hang_up as hang_up_azure_call, PlacedCall as PlacedAzureCall};
pub(crate) use providers::plivo::answer_of_log as plivo_answer_of_log;
pub(crate) use providers::CallScript;
pub use sender::{Sender, TwilioAccount, TwilioSender};
pub use sent_lines::{delivery_status_line, CallEnd, TakenMessage};
pub use twilio_client::{
    compute_twilio_signature, mask_twilio_account_sid, rewrite_twilio_public_path,
    verify_twilio_webhook_signature, with_twilio_callback_retry_fragment, AvailableNumberSearch,
    AvailablePhoneNumber, CallWebhooks, OwnedPhoneNumber, PurchasedPhoneNumber, SmsStanding,
    TwilioClient, TwilioRetryPolicy,
};
pub(crate) use twilio_client::{
    node_error_code, node_fs_error, server_twilio_http_client, twilio_error_code, twilio_sentence,
};
pub use twiml_speech::{
    build_speech_attempts, build_twiml_for_call_with_speech, gather_open, get_call_voice,
    get_call_voice_for_language, get_record_number_speech, get_speech_parts, get_spoken_call_voice,
    is_ssml_voice, is_twilio_twiml_or_voice_error, render_speech_as_text,
    render_speech_as_twiml_ssml, say_element, to_spoken_text, write_code_for_call, CallSentence,
    CallSpeechOptions, CallVoiceGender, CallVoiceProvider, CatalogCallVoice, SpeechPart, TwimlStep,
    CALL_CODE_CHARACTER_SEPARATOR, CALL_CODE_PAUSE, CALL_LANGUAGE_VOICES, CALL_SPEECH_NUMBER_WORD,
    CALL_VOICES, ONEUPTIME_SPOKEN_NAME,
};
pub(crate) use twiml_speech::{escape_twiml_attribute, escape_twiml_text};
pub use voicemail::VoicemailMessage;
