//! Telnyx (Node `Providers/Telnyx/*`).

use serde_json::{json, Value};

use super::asker::json_headers;
use super::{missing, object, CallScript, Message, Request};
use crate::voice_sms::{build_telnyx_texml_with_gather, path_segment, TelephonyError};

const API: &str = "https://api.telnyx.com/v2";

pub(super) fn request(message: &Message<'_>) -> Result<Request, TelephonyError> {
    let Some(key) = message.secret("apiKey") else {
        return Err(missing("Telnyx: API Key is required."));
    };
    let headers = json_headers(message.name(), Some(&format!("Bearer {key}")))?;
    if message.is_call {
        call(message, headers)
    } else {
        sms(message, headers)
    }
}

fn sms(message: &Message<'_>, headers: http::HeaderMap) -> Result<Request, TelephonyError> {
    let sender = message.sms_sender();
    let profile = message.setting("messagingProfileId");
    if sender.is_none() && profile.is_none() {
        return Err(missing(
            "Telnyx: From Phone Number or Messaging Profile ID is required for SMS.",
        ));
    }
    let body = object([
        ("to", Some(json!(message.to))),
        ("text", Some(json!(message.text))),
        ("from", sender.map(Into::into)),
        ("messaging_profile_id", profile.map(Into::into)),
        ("webhook_url", message.callback_url().map(Into::into)),
    ]);
    Request::to(&format!("{API}/messages"), headers, Some(body.to_string()))
}

pub(super) fn texml(script: &CallScript<'_>) -> String {
    build_telnyx_texml_with_gather(
        script.said,
        script.voice,
        Some(script.language()),
        script.question,
    )
}

fn call(message: &Message<'_>, headers: http::HeaderMap) -> Result<Request, TelephonyError> {
    let Some(sender) = message.setting("fromNumber") else {
        return Err(missing(
            "Telnyx: From Phone Number is required for voice calls.",
        ));
    };
    let application = message
        .config
        .saved
        .first_setting(&["texmlApplicationId", "connectionId"]);
    let Some(application) = application else {
        return Err(missing(
            "Telnyx: TeXML Application ID (or Connection ID) is required for voice calls.",
        ));
    };
    let (said, question) = message.opening();
    let texml = texml(&CallScript {
        said,
        question: question.as_ref(),
        voice: message.voice().as_deref(),
        language: message.config.locale.as_deref(),
    });
    let callback = message.callback_url();
    // Found out while the call speaks, for else a person who picks up hears nothing until Telnyx
    // knows. Unless told not to, Telnyx cuts the call's words off once it does, which are what
    // the voicemail records.
    let voicemail = message.voicemail_callback_url();
    let when_asked = |value: Value| voicemail.map(|_| value);
    let body = object([
        ("To", Some(json!(message.to))),
        ("From", Some(json!(sender))),
        ("Texml", Some(json!(texml))),
        ("StatusCallback", callback.map(Into::into)),
        (
            "StatusCallbackEvent",
            callback.map(|_| "initiated ringing answered completed".into()),
        ),
        ("StatusCallbackMethod", callback.map(|_| "POST".into())),
        ("MachineDetection", when_asked("DetectMessageEnd".into())),
        ("AsyncAmd", when_asked(true.into())),
        ("AsyncAmdStatusCallback", voicemail.map(Into::into)),
        ("AsyncAmdStatusCallbackMethod", when_asked("POST".into())),
        ("CancelPlaybackOnMachineDetection", when_asked(false.into())),
        ("CancelPlaybackOnDetectMessageEnd", when_asked(false.into())),
    ]);
    let url = format!("{API}/texml/calls/{}", path_segment(&application));
    Request::to(&url, headers, Some(body.to_string()))
}
