//! Sinch (Node `Providers/Sinch/*`).

use chrono::{SecondsFormat, Utc};
use http::{header, HeaderName, HeaderValue};
use ou_markdown::cut_to_length;
use serde_json::{json, Value};

use super::asker::{credential, json_headers};
use super::{filled, missing, object, CallScript, Message, Request};
use crate::voice_sms::{
    build_sinch_ace_dtmf_svaml, path_segment, sign_sinch_voice_request, strip_leading_plus,
    TelephonyError,
};

const CALLOUTS_PATH: &str = "/calling/v1/callouts";
/// Part of what a call's signature is made of.
const CALLOUTS_CONTENT_TYPE: &str = "application/json; charset=UTF-8";
/// The longest text Sinch reads out of an answer.
const MAX_SAY_LENGTH: usize = 600;

pub(super) fn request(message: &Message<'_>) -> Result<Request, TelephonyError> {
    let region = message
        .setting("region")
        .map_or_else(|| "us".to_owned(), |region| region.to_lowercase());
    let calls_at = match region.as_str() {
        "us" | "ca" => "calling-use1",
        "eu" => "calling-euc1",
        "au" => "calling-apse2",
        "br" => "calling-sae1",
        _ => return Err(missing("Sinch: Region must be one of us, eu, au, br, ca.")),
    };
    if message.is_call {
        call(message, calls_at)
    } else {
        sms(message, &region)
    }
}

fn sms(message: &Message<'_>, region: &str) -> Result<Request, TelephonyError> {
    let (Some(plan), Some(token)) = (message.setting("servicePlanId"), message.secret("apiToken"))
    else {
        return Err(missing(
            "Sinch: Service Plan ID and API Token are required for SMS.",
        ));
    };
    let sender = message
        .config
        .saved
        .first_setting(&["smsFrom", "fromNumber"]);
    let Some(sender) = sender else {
        return Err(missing(
            "Sinch: From Number or Sender ID is required for SMS.",
        ));
    };
    let callback = message.callback_url();
    let report = if callback.is_some() {
        "per_recipient"
    } else {
        "none"
    };
    let body = object([
        ("from", Some(json!(strip_leading_plus(&sender)))),
        ("to", Some(json!([strip_leading_plus(message.to)]))),
        ("body", Some(json!(message.text))),
        ("delivery_report", Some(json!(report))),
        ("callback_url", callback.map(Into::into)),
        (
            "client_reference",
            message.config.call_id.as_deref().map(Into::into),
        ),
    ]);
    let url = format!(
        "https://{region}.sms.api.sinch.com/xms/v1/{}/batches",
        path_segment(&plan)
    );
    let headers = json_headers(message.name(), Some(&format!("Bearer {token}")))?;
    Request::to(&url, headers, Some(body.to_string()))
}

/// Sinch's script of a call.
pub(super) fn svaml(script: &CallScript<'_>) -> Value {
    if let Some(question) = script.question {
        return build_sinch_ace_dtmf_svaml(script.said, Some(script.language()), question);
    }
    let said = filled(Some(script.said)).map(|said| cut_to_length(said, MAX_SAY_LENGTH));
    object([
        (
            "instructions",
            said.map(|said| json!([{ "name": "say", "text": said, "locale": script.language() }])),
        ),
        ("action", Some(json!({ "name": "hangup" }))),
    ])
}

fn call(message: &Message<'_>, calls_at: &str) -> Result<Request, TelephonyError> {
    let (Some(key), Some(secret)) = (
        message.setting("applicationKey"),
        message.secret("applicationSecret"),
    ) else {
        return Err(missing(
            "Sinch: Application Key and Application Secret are required for voice calls.",
        ));
    };
    let Some(sender) = message.setting("fromNumber") else {
        return Err(missing(
            "Sinch: From Phone Number (CLI) is required for voice calls.",
        ));
    };
    let language = message.language();
    let destination = json!({ "type": "number", "endpoint": message.to });
    let custom = json!({ "callLogId": message.config.call_id }).to_string();
    let body = match &message.keypad {
        Some(keypad) => json!({
            "method": "customCallout",
            "customCallout": {
                "cli": sender,
                "destination": destination,
                "custom": custom,
                "ace": build_sinch_ace_dtmf_svaml(message.text, Some(language), keypad).to_string(),
                // Where the key goes. Node wrote "true", which is no address.
                "pie": keypad.action_url.as_deref().unwrap_or("true"),
            },
        }),
        None => json!({
            "method": "ttsCallout",
            "ttsCallout": {
                "cli": sender,
                "destination": destination,
                "locale": language,
                "text": message.text,
                "custom": custom,
                "enableAce": false,
                "enableDice": true,
                "enablePie": false,
            },
        }),
    }
    .to_string();
    let (authorization, timestamp) = sign_sinch_voice_request(
        "POST",
        CALLOUTS_PATH,
        &body,
        CALLOUTS_CONTENT_TYPE,
        &key,
        &secret,
        &Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
    )?;
    let mut headers = json_headers(message.name(), Some(&authorization))?;
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(CALLOUTS_CONTENT_TYPE),
    );
    headers.insert(
        HeaderName::from_static("x-timestamp"),
        credential(message.name(), &timestamp)?,
    );
    let url = format!("https://{calls_at}.api.sinch.com{CALLOUTS_PATH}");
    Request::to(&url, headers, Some(body))
}
