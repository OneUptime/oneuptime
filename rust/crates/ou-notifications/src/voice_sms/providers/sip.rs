//! OneUptime's own SIP voice gateway, which somebody runs next to their telephone system
//! (Node `Providers/SipVoiceGateway/*`, `rust/crates/ou-sip-gateway`).

use http::{header, HeaderMap, HeaderName, HeaderValue, Method};
use serde_json::{json, Value};
use url::Url;
use uuid::Uuid;

use super::asker::{credential, Answer, Asker, Purpose, Question};
use super::{filled, missing, not_sent, object, refused, taken, CallScript, Message};
use crate::voice_sms::alternative_providers::{failed_sip_call, provider_message_id, sip_call_end};
use crate::voice_sms::provider_words::provider_name;
use crate::voice_sms::{
    sign_sip_voice_gateway_payload, AlternativeCallGather, AlternativeProviderConfig,
    ProviderDispatchResult, TelephonyError,
};

/// How often a call says all of it while nobody presses a key.
const SAID_TIMES: u32 = 2;

/// Where a call brings a key, and what it says without one. An older gateway does not know of
/// this: it tells of the key with the call's status, and so does a call that is no page.
fn keypad(question: &AlternativeCallGather, times: u32) -> Option<Value> {
    let url = question.action_url.as_deref()?;
    let no_key = filled(question.no_input_message.as_deref());
    Some(object([
        ("url", Some(json!(url))),
        ("times", Some(json!(times))),
        ("waitMs", Some(json!(question.wait_seconds() * 1_000))),
        ("noKey", no_key.map(Into::into)),
    ]))
}

/// What a call goes on with after a key.
pub(super) fn goes_on(script: &CallScript<'_>) -> Value {
    object([
        ("say", Some(json!(script.words()))),
        ("language", filled(script.language).map(Into::into)),
        ("keypad", script.question.and_then(|asked| keypad(asked, 1))),
    ])
}

/// Has the gateway call somebody. It reads out all of it, and listens for a key.
pub(super) async fn call(
    asker: &Asker,
    message: &Message<'_>,
) -> Result<ProviderDispatchResult, TelephonyError> {
    let config = message.config;
    if !message.is_call {
        return Err(missing(
            "SIP Voice Gateway makes calls only, it sends no SMS.",
        ));
    }
    // What the settings say is for a call in no particular language.
    let language = filled(config.locale.as_deref())
        .map(str::to_owned)
        .or_else(|| {
            let saved = &config.saved;
            saved.first_setting(&["voiceLanguage", "voice", "callVoice"])
        });
    let english = config.in_english.as_ref().map(|english| {
        let question = english.question.as_ref();
        let question = question.map(|question| question.after(&english.said));
        let script = CallScript {
            said: &english.said,
            question: question.as_ref(),
            voice: None,
            language: None,
        };
        object([
            ("message", Some(json!(script.words()))),
            (
                "keypad",
                question
                    .as_ref()
                    .and_then(|asked| keypad(asked, SAID_TIMES)),
            ),
        ])
    });
    let keys = message.keypad.as_ref();
    let id =
        filled(config.call_id.as_deref()).map_or_else(|| Uuid::new_v4().to_string(), str::to_owned);
    let payload = object([
        ("callId", Some(json!(id))),
        ("to", Some(json!(message.to))),
        ("from", filled(Some(&config.from)).map(Into::into)),
        ("message", Some(json!(message.words()))),
        ("language", language.map(Into::into)),
        ("english", english),
        ("statusCallbackUrl", message.callback_url().map(Into::into)),
        ("keypad", keys.and_then(|asked| keypad(asked, SAID_TIMES))),
        ("sip", config.sip_override.clone()),
    ]);
    let answer = ask(asker, config, "call", Purpose::Call, &payload).await?;
    let answered: Value = serde_json::from_str(&answer.text).unwrap_or_default();
    match failed_sip_call(config, &answered) {
        Some(sentence) => Err(not_sent(config, answer.status, sentence)),
        None => {
            let id = provider_message_id(&answered).unwrap_or(id);
            Ok(ProviderDispatchResult {
                call_end: sip_call_end(&answered),
                ..taken(config, answer.status, Some(id))
            })
        }
    }
}

/// Has the gateway sign in to the telephone system, and answers what it says.
pub(crate) async fn test(
    asker: &Asker,
    config: &AlternativeProviderConfig,
) -> Result<Value, TelephonyError> {
    let payload = object([("sip", config.sip_override.clone())]);
    let answer = ask(asker, config, "test", Purpose::Answer, &payload).await?;
    Ok(serde_json::from_str(&answer.text).unwrap_or_else(|_| json!({ "ok": true })))
}

async fn ask(
    asker: &Asker,
    config: &AlternativeProviderConfig,
    path: &str,
    purpose: Purpose,
    payload: &Value,
) -> Result<Answer, TelephonyError> {
    let provider = provider_name(config.kind, true);
    let gateway = config.base_url.trim().trim_end_matches('/');
    if gateway.is_empty() {
        return Err(missing(
            "SIP Voice Gateway configuration is missing gatewayUrl.",
        ));
    }
    let url = Url::parse(&format!("{gateway}/{path}")).map_err(|_| {
        missing("SIP Voice Gateway: Gateway URL must be a valid http:// or https:// URL.")
    })?;
    let body = payload.to_string();
    let mut headers = HeaderMap::from_iter([(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    )]);
    if let Some(secret) = filled(Some(&config.api_key)) {
        let signature = sign_sip_voice_gateway_payload(&body, secret);
        headers.insert(
            HeaderName::from_static("x-oneuptime-signature"),
            credential(provider, &signature)?,
        );
    }
    let question = Question {
        provider,
        purpose,
        method: Method::POST,
        url,
        headers,
        body: Some(body),
        server: config.named_server(),
        timeout: config.timeout(),
    };
    let answer = asker.ask(&config.account(), question).await?;
    if answer.status.is_success() {
        Ok(answer)
    } else {
        Err(refused(config, true, &answer))
    }
}
