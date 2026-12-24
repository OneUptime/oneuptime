//! Plivo (Node `Providers/Plivo/*`).

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::json;

use super::asker::json_headers;
use super::{filled, missing, object, Message, Request};
use crate::voice_sms::{path_segment, TelephonyError};

const API: &str = "https://api.plivo.com/v1/Account";

pub(super) fn request(message: &Message<'_>) -> Result<Request, TelephonyError> {
    let (Some(id), Some(token)) = (message.setting("authId"), message.secret("authToken")) else {
        return Err(missing("Plivo: Auth ID and Auth Token are required."));
    };
    let sign_in = format!("Basic {}", STANDARD.encode(format!("{id}:{token}")));
    let headers = json_headers(message.name(), Some(&sign_in))?;
    let callback = message.callback_url();
    let (path, body) = if message.is_call {
        let Some(sender) = message.setting("fromNumber") else {
            return Err(missing(
                "Plivo: From Phone Number is required for voice calls.",
            ));
        };
        // Plivo asks there what to say once the call is answered.
        let Some(answer_url) = filled(message.config.answer_url.as_deref()) else {
            return Err(missing(
                "Plivo: Public Host URL is required to serve Plivo answer XML for outbound calls.",
            ));
        };
        let body = object([
            ("from", Some(json!(sender))),
            ("to", Some(json!(message.to))),
            ("answer_url", Some(json!(answer_url))),
            ("answer_method", Some(json!("POST"))),
            ("hangup_url", callback.map(Into::into)),
            ("hangup_method", callback.map(|_| "POST".into())),
        ]);
        ("Call", body)
    } else {
        let Some(sender) = message.sms_sender() else {
            return Err(missing("Plivo: From Phone Number is required for SMS."));
        };
        let body = object([
            ("src", Some(json!(sender))),
            ("dst", Some(json!(message.to))),
            ("text", Some(json!(message.text))),
            ("url", callback.map(Into::into)),
            ("method", callback.map(|_| "POST".into())),
        ]);
        ("Message", body)
    };
    let url = format!("{API}/{}/{path}/", path_segment(&id));
    Request::to(&url, headers, Some(body.to_string()))
}
