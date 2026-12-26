//! Plivo (Node `Providers/Plivo/*`).
//!
//! Plivo calls somebody and asks for the words only when they answer, at the address it was
//! given.

use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use http::HeaderMap;
use ou_cache::CacheBackend;
use serde_json::json;

use super::asker::json_headers;
use super::kept_calls::KeptCalls;
use super::{filled, missing, object, CallScript, Message, Request};
use crate::voice_sms::{
    build_plivo_voice_xml_with_steps, path_segment, TelephonyError, TwimlStep,
    PLIVO_ANSWER_CACHE_NAMESPACE,
};

const API: &str = "https://api.plivo.com/v1/Account";

/// How long Plivo listens before it says whether a person or voicemail answered.
const VOICEMAIL_FOUND_WITHIN_MS: u32 = 5_000;

/// The calls that ring.
const ANSWERS: KeptCalls = KeptCalls {
    namespace: PLIVO_ANSWER_CACHE_NAMESPACE,
    kept_for: Duration::from_secs(600),
};

/// The account's address for `path`, and the headers that sign in to it.
fn account(message: &Message<'_>, path: &str) -> Result<(String, HeaderMap), TelephonyError> {
    let (Some(id), Some(token)) = (message.setting("authId"), message.secret("authToken")) else {
        return Err(missing("Plivo: Auth ID and Auth Token are required."));
    };
    let sign_in = format!("Basic {}", STANDARD.encode(format!("{id}:{token}")));
    let headers = json_headers(message.name(), Some(&sign_in))?;
    Ok((format!("{API}/{}/{path}/", path_segment(&id)), headers))
}

pub(super) fn sms(message: &Message<'_>) -> Result<Request, TelephonyError> {
    let (url, headers) = account(message, "Message")?;
    let Some(sender) = message.sms_sender() else {
        return Err(missing("Plivo: From Phone Number is required for SMS."));
    };
    let callback = message.callback_url();
    let body = object([
        ("src", Some(json!(sender))),
        ("dst", Some(json!(message.to))),
        ("text", Some(json!(message.text))),
        ("url", callback.map(Into::into)),
        ("method", callback.map(|_| "POST".into())),
    ]);
    Request::to(&url, headers, Some(body.to_string()))
}

pub(super) fn xml(script: &CallScript<'_>) -> String {
    let steps = [
        Some(TwimlStep::Say {
            message: script.said.to_owned(),
        }),
        script.question.map(|question| TwimlStep::Gather {
            action_url: question.action_url.clone().unwrap_or_default(),
            num_digits: question.num_digits,
            timeout_seconds: question.timeout_seconds,
            intro_message: question.intro_message.clone().unwrap_or_default(),
            no_input_message: question.no_input_message.clone(),
        }),
    ];
    build_plivo_voice_xml_with_steps(
        &steps.into_iter().flatten().collect::<Vec<_>>(),
        None,
        script.voice,
        Some(script.language()),
    )
}

/// The request that places a call. What it is to say is kept in `shared`.
pub(super) async fn call(
    message: &Message<'_>,
    shared: Option<&dyn CacheBackend>,
) -> Result<Request, TelephonyError> {
    let (url, headers) = account(message, "Call")?;
    let Some(sender) = message.setting("fromNumber") else {
        return Err(missing(
            "Plivo: From Phone Number is required for voice calls.",
        ));
    };
    let config = message.config;
    let answer_url = filled(config.answer_url.as_deref()).zip(config.call_id.as_deref());
    let Some((answer_url, log)) = answer_url else {
        return Err(missing(
            "Plivo: Public Host URL is required to serve Plivo answer XML for outbound calls.",
        ));
    };
    let (said, question) = message.opening();
    let words = xml(&CallScript {
        said,
        question: question.as_ref(),
        voice: message.voice().as_deref(),
        language: message.config.locale.as_deref(),
    });
    ANSWERS.keep(log, words, shared).await;
    let callback = message.callback_url();
    let voicemail = message.voicemail_callback_url();
    let body = object([
        ("from", Some(json!(sender))),
        ("to", Some(json!(message.to))),
        ("answer_url", Some(json!(answer_url))),
        ("answer_method", Some(json!("POST"))),
        ("hangup_url", callback.map(Into::into)),
        ("hangup_method", callback.map(|_| "POST".into())),
        // With an address for what it finds out, Plivo lets the call speak meanwhile.
        ("machine_detection", voicemail.map(|_| "true".into())),
        (
            "machine_detection_time",
            voicemail.map(|_| VOICEMAIL_FOUND_WITHIN_MS.into()),
        ),
        ("machine_detection_url", voicemail.map(Into::into)),
        ("machine_detection_method", voicemail.map(|_| "POST".into())),
    ]);
    Request::to(&url, headers, Some(body.to_string()))
}

/// What the call of the log `call_log_id` is to say, as Plivo's XML, while it is known.
pub(crate) async fn answer_of_log(
    call_log_id: &str,
    shared: Option<&dyn CacheBackend>,
) -> Option<String> {
    ANSWERS.of_log(call_log_id, shared).await
}
