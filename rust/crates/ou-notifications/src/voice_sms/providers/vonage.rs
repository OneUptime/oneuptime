//! Vonage (Node `Providers/Vonage/*`).

use chrono::Utc;
use http::StatusCode;
use serde_json::{json, Value};

use super::asker::json_headers;
use super::{missing, object, CallScript, Message, Request};
use crate::voice_sms::provider_words::scrubbed_provider_text;
use crate::voice_sms::{
    sign_vonage_jwt, strip_leading_plus, AlternativeProviderConfig, TelephonyError,
};

const SMS_URL: &str = "https://rest.nexmo.com/sms/json";
const MESSAGES_URL: &str = "https://api.nexmo.com/v1/messages";
const CALLS_URL: &str = "https://api.nexmo.com/v1/calls";
/// How long the sign-in of one request is good for, in seconds.
const SIGN_IN_SECONDS: i64 = 900;

pub(super) fn request(message: &Message<'_>) -> Result<Request, TelephonyError> {
    let saved = &message.config.saved;
    let private_key = saved.first_secret(&["privateKey", "privateKeyPem"]);
    let application = message.setting("applicationId").zip(private_key);
    if message.is_call {
        return call(message, application);
    }
    let Some(sender) = saved.first_setting(&["smsFrom", "fromNumber"]) else {
        return Err(missing(
            "Vonage: From Number or Sender ID is required for SMS.",
        ));
    };
    let sender = strip_leading_plus(&sender);
    let to = strip_leading_plus(message.to);
    let callback = message.callback_url();
    if let Some((key, secret)) = message.setting("apiKey").zip(message.secret("apiSecret")) {
        let body = object([
            ("api_key", Some(json!(key))),
            ("api_secret", Some(json!(secret))),
            ("from", Some(json!(sender))),
            ("to", Some(json!(to))),
            ("text", Some(json!(message.text))),
            ("type", Some(json!(kind_of(message.text)))),
            ("callback", callback.map(Into::into)),
        ]);
        let headers = json_headers(message.name(), None)?;
        return Request::to(SMS_URL, headers, Some(body.to_string()));
    }
    let Some((application, private_key)) = application else {
        return Err(missing(
            "Vonage: API Key & API Secret (or Application ID & Private Key) are required for SMS.",
        ));
    };
    let body = object([
        ("message_type", Some(json!("text"))),
        ("channel", Some(json!("sms"))),
        ("from", Some(json!(sender))),
        ("to", Some(json!(to))),
        ("text", Some(json!(message.text))),
        ("webhook_url", callback.map(Into::into)),
    ]);
    let headers = json_headers(message.name(), Some(&sign_in(&application, &private_key)?))?;
    Request::to(MESSAGES_URL, headers, Some(body.to_string()))
}

/// Whether Vonage has to be told that `text` has more than plain English letters in it: it
/// writes a question mark for each other one when it is not.
fn kind_of(text: &str) -> &'static str {
    let is_plain = |c: char| matches!(c, ' '..='~' | '\r' | '\n');
    if text.chars().all(is_plain) {
        "text"
    } else {
        "unicode"
    }
}

fn sign_in(application: &str, private_key: &str) -> Result<String, TelephonyError> {
    let now = Utc::now().timestamp();
    sign_vonage_jwt(application, private_key, now, SIGN_IN_SECONDS)
        .map(|token| format!("Bearer {token}"))
}

fn call(
    message: &Message<'_>,
    application: Option<(String, String)>,
) -> Result<Request, TelephonyError> {
    let Some((application, private_key)) = application else {
        return Err(missing(
            "Vonage: Application ID and Private Key are required for voice calls.",
        ));
    };
    let Some(sender) = message.setting("fromNumber") else {
        return Err(missing(
            "Vonage: From Phone Number is required for voice calls.",
        ));
    };
    let callback = message.callback_url();
    let body = object([
        (
            "to",
            Some(json!([{ "type": "phone", "number": strip_leading_plus(message.to) }])),
        ),
        (
            "from",
            Some(json!({ "type": "phone", "number": strip_leading_plus(&sender) })),
        ),
        (
            "ncco",
            Some(ncco(&message.once(message.voice().as_deref()))),
        ),
        ("event_url", callback.map(|url| json!([url]))),
        ("event_method", callback.map(|_| "POST".into())),
        // The call goes on: a person hears it at once, and voicemail records it.
        (
            "machine_detection",
            message.voicemail_callback_url().map(|_| "continue".into()),
        ),
    ]);
    let headers = json_headers(message.name(), Some(&sign_in(&application, &private_key)?))?;
    Request::to(CALLS_URL, headers, Some(body.to_string()))
}

/// Vonage's script of a call: its words, a wait for a key, and what is said when none came.
pub(super) fn ncco(script: &CallScript<'_>) -> Value {
    let talk = |text: &str, may_be_cut_short: bool| {
        object([
            ("action", Some(json!("talk"))),
            ("text", Some(json!(text))),
            ("language", Some(json!(script.language()))),
            ("bargeIn", Some(json!(may_be_cut_short))),
            ("style", script.voice.map(|_| json!(0))),
        ])
    };
    let Some(keypad) = script.question else {
        let said = Some(script.said).filter(|said| !said.trim().is_empty());
        return said.map(|said| talk(said, false)).into_iter().collect();
    };
    let input = object([
        ("action", Some(json!("input"))),
        ("type", Some(json!(["dtmf"]))),
        (
            "dtmf",
            Some(json!({
                "maxDigits": keypad.num_digits,
                "timeOut": keypad.wait_seconds(),
            })),
        ),
        (
            "eventUrl",
            keypad.action_url.as_deref().map(|url| json!([url])),
        ),
        (
            "eventMethod",
            keypad.action_url.as_deref().map(|_| "POST".into()),
        ),
    ]);
    let no_input = keypad.no_input_message.as_deref();
    [talk(&script.words(), true), input]
        .into_iter()
        .chain(no_input.map(|words| talk(words, false)))
        .collect()
}

/// Why no SMS was sent, which Vonage says in an answer of 200 (Node `VonageSmsProvider.ts`), and
/// the HTTP status that says the same, for a reason that passes.
pub(super) fn not_sent(
    answered: &Value,
    config: &AlternativeProviderConfig,
) -> Option<(Option<StatusCode>, String)> {
    let first = answered.pointer("/messages/0")?;
    let status = match first.get("status") {
        Some(Value::String(status)) => status.clone(),
        Some(Value::Number(status)) => status.to_string(),
        _ => String::new(),
    };
    if status == "0" {
        return None;
    }
    let why = first
        .get("error-text")
        .and_then(Value::as_str)
        .filter(|why| !why.trim().is_empty())
        .map_or_else(|| format!("status {status}"), str::to_owned);
    let same_as = match status.as_str() {
        "1" => Some(StatusCode::TOO_MANY_REQUESTS),
        "5" => Some(StatusCode::INTERNAL_SERVER_ERROR),
        _ => None,
    };
    let sentence = format!(
        "Vonage did not send the SMS ({}). Check the provider's API Key, API Secret and From Number, and the number the SMS was sent to.",
        scrubbed_provider_text(&why, &config.secrets())
    );
    Some((same_as, sentence))
}
