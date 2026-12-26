//! The key somebody presses on a page's call through Telnyx, Vonage, Plivo or Sinch, or through
//! OneUptime's own SIP voice gateway.
//!
//! A page gives an address for its keys, which takes them as Twilio signs and writes them. These
//! providers do both in ways of their own, so a call through one of them has its keys sent here
//! instead, along with what the page said each key does.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use ou_db_pg::DbError;
use serde_json::Value;
use url::form_urlencoded;
use uuid::Uuid;

use super::handlers::{signed_by_provider, signed_by_sinch, ProviderRequest};
use super::parse_telephony_provider_kind;
use crate::installation_brand::installation_brand;
use crate::on_call_answers::{AfterKey, KeyPress};
use crate::router::call_keypad::{CALL_WRONG_KEY_ASKS, WRONG_KEYS_QUERY_PARAM};
use crate::router::stores::CallLogCallbackRecord;
use crate::router::{
    answers, constant_time_str_eq, json_error, parse_form_params, NotificationRouterState,
};
use crate::voice_sms::{
    rewrite_twilio_public_path, AlternativeCallGather, CallScript, TelephonyProviderKind,
};

/// The address a page gives for its keys, up to the notification it is about.
const PAGE_KEYS: &str = "/user-notification-log-timeline/call/gather-input/";
/// How the call speaks, in the address of its keys.
const LANGUAGE_PARAM: &str = "language";
const VOICE_PARAM: &str = "voice";

/// The address `call` for the keys of a page's call through `provider`, with what the address
/// that the page `gave` says each key does. Nothing for an address that is no page's, and for the
/// providers that tell of a key where they tell of the call.
pub(crate) fn pressed_key_url(
    provider: TelephonyProviderKind,
    gave: &str,
    call: &str,
    language: Option<&str>,
    voice: Option<&str>,
) -> Option<String> {
    use TelephonyProviderKind as Kind;

    let (_, notification) = gave.split_once(PAGE_KEYS)?;
    let (_, answers) = notification.split_once('?')?;
    let is_asked_here = matches!(
        provider,
        Kind::Telnyx | Kind::Vonage | Kind::Plivo | Kind::Sinch | Kind::SipVoiceGateway
    );
    if !is_asked_here {
        return None;
    }
    let mut query = form_urlencoded::Serializer::new(answers.to_owned());
    for (name, value) in [(LANGUAGE_PARAM, language), (VOICE_PARAM, voice)] {
        if let Some(value) = value {
            query.append_pair(name, value);
        }
    }
    if provider == Kind::Sinch {
        // Its menu asks again by itself.
        query.append_pair(WRONG_KEYS_QUERY_PARAM, &CALL_WRONG_KEY_ASKS.to_string());
    }
    Some(format!("{call}?{}", query.finish()))
}

fn query_value(query: &str, name: &str) -> Option<String> {
    form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// The key that `provider` says was pressed. Nothing when the call waited for one in vain, or was
/// hung up.
fn key_of(provider: TelephonyProviderKind, body: &[u8]) -> Option<String> {
    let event = serde_json::from_slice::<Value>(body).unwrap_or_default();
    let text = |pointer: &str| event.pointer(pointer).and_then(Value::as_str);
    let key = match provider {
        TelephonyProviderKind::Vonage => text("/dtmf/digits").map(str::to_owned),
        TelephonyProviderKind::SipVoiceGateway => text("/digit").map(str::to_owned),
        TelephonyProviderKind::Sinch => match text("/menuResult/type") {
            Some("return" | "sequence") => text("/menuResult/value").map(str::to_owned),
            // None of the keys the call asked for.
            Some("invalidinput") => return Some("invalid".to_owned()),
            _ => None,
        },
        _ => {
            let mut form = parse_form_params(body);
            form.remove("Digits")
                .and_then(|keys| keys.into_iter().next())
        }
    };
    key.map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty())
}

/// `POST /call/pressed-key/{call_log_id}/{token}`.
pub async fn handle_pressed_key(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let failed = |error: &DbError| {
        tracing::error!(%error, %call_log_id, "The key pressed on a page's call could not be taken");
        answers::db_error_answer(error, &answers::request_id(&headers))
    };
    let log = match store.find_call_log_for_callback(&call_log_id).await {
        Ok(log) => log,
        Err(error) => return failed(&error),
    };
    let is_the_call_s = |log: &CallLogCallbackRecord| {
        let expected = log.status_callback_token.as_deref();
        expected.is_some_and(|expected| constant_time_str_eq(expected, &token))
    };
    let Some(log) = log.filter(is_the_call_s) else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    let provider = log.provider_type.as_deref();
    let Some(provider) = provider.and_then(parse_telephony_provider_kind) else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let request = ProviderRequest {
        headers: &headers,
        uri: &uri,
        body: &body,
    };
    let project = log.project_id.as_deref();
    let signed = if provider == TelephonyProviderKind::Sinch {
        signed_by_sinch(&state, &request, project).await
    } else {
        signed_by_provider(&state, &request, project, provider, true).await
    };
    if let Err(answer) = signed {
        if answer.status() == StatusCode::FORBIDDEN {
            tracing::warn!(call_log_id = %log.id, ?provider, "A key pressed on a page's call was refused: the provider's account that places the project's calls did not sign it. Nothing was acknowledged or escalated.");
        }
        return answer;
    }

    let key = key_of(provider, &body);
    match after_key(&state, &log, &uri, key.as_deref()).await {
        Ok(Some(after)) => say(&state, &uri, provider, &after),
        Ok(None) => json_error(StatusCode::FORBIDDEN, "invalid token"),
        Err(error) => failed(&error),
    }
}

/// Does what the page said `key` does. Nothing when the call is no page's, or OneUptime did not
/// sign what the address says of its keys.
async fn after_key(
    state: &NotificationRouterState,
    log: &CallLogCallbackRecord,
    uri: &Uri,
    key: Option<&str>,
) -> Result<Option<AfterKey>, DbError> {
    let page = log.user_on_call_log_timeline_id.as_deref();
    let Some(timeline_id) = page.and_then(|id| Uuid::parse_str(id).ok()) else {
        return Ok(None);
    };
    let Some(pages) = state.keypad_answers.get() else {
        return Err(DbError::Database(
            "This server does not answer the pages of calls.".to_owned(),
        ));
    };
    let answers = uri.query().unwrap_or_default();
    let language = query_value(answers, LANGUAGE_PARAM);
    let press = KeyPress {
        timeline_id,
        key,
        answers,
        language: language.as_deref(),
    };
    pages.press(press).await
}

/// The call goes on with what the person is to hear.
fn say(
    state: &NotificationRouterState,
    uri: &Uri,
    provider: TelephonyProviderKind,
    after: &AfterKey,
) -> Response {
    let query = uri.query().unwrap_or_default();
    let brand = installation_brand();
    let question = after.asked_again.as_ref().map(|again| {
        let mut answers = form_urlencoded::Serializer::new(String::new());
        for (name, value) in form_urlencoded::parse(query.as_bytes()) {
            if name != WRONG_KEYS_QUERY_PARAM {
                answers.append_pair(&name, &value);
            }
        }
        answers.append_pair(WRONG_KEYS_QUERY_PARAM, &again.wrong_keys.to_string());
        let base = state.twilio_public_base_url.trim_end_matches('/');
        let path = rewrite_twilio_public_path(uri.path());
        AlternativeCallGather {
            action_url: Some(format!("{base}{path}?{}", answers.finish())),
            ..again.question.clone().in_the_name_of(&brand)
        }
    });
    let voice = query_value(query, VOICE_PARAM);
    let language = query_value(query, LANGUAGE_PARAM);
    let script = CallScript {
        said: &brand.text(&after.said),
        question: question.as_ref(),
        voice: voice.as_deref(),
        language: language.as_deref(),
    };
    match script.answer_to(provider) {
        Some((content_type, script)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, content_type)],
            script,
        )
            .into_response(),
        None => json_error(StatusCode::FORBIDDEN, "invalid callback"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CALL: &str = "https://oneuptime.example.com/notification/call/pressed-key/log/token";

    #[test]
    fn a_page_s_keys_go_to_the_address_of_its_call() {
        use TelephonyProviderKind as Kind;

        let page = "https://oneuptime.example.com/notification/user-notification-log-timeline/call/gather-input/page-1?token=t%2B1&1=acknowledge";
        let address = |provider, gave, language, voice| {
            pressed_key_url(provider, gave, CALL, language, voice)
        };
        assert_eq!(
            address(Kind::Telnyx, page, Some("de-DE"), Some("Polly.Vicki")),
            Some(format!(
                "{CALL}?token=t%2B1&1=acknowledge&language=de-DE&voice=Polly.Vicki"
            ))
        );
        assert_eq!(
            address(Kind::Vonage, page, None, None),
            Some(format!("{CALL}?token=t%2B1&1=acknowledge"))
        );
        // Sinch asks again by itself: a wrong key it tells of was the last.
        assert_eq!(
            address(Kind::Sinch, page, None, None),
            Some(format!("{CALL}?token=t%2B1&1=acknowledge&wrongKeys=2"))
        );

        // Azure and a gateway tell of a key where they tell of the call, and Twilio signs for the
        // page's own address.
        for provider in [Kind::AzureAcs, Kind::Gateway, Kind::Twilio] {
            assert_eq!(address(provider, page, None, None), None, "{provider:?}");
        }
        // The question of a call that is no page keeps the address it has.
        for other in ["", "https://example.com/keys?token=1"] {
            assert_eq!(address(Kind::Telnyx, other, None, None), None, "{other}");
        }
    }

    #[test]
    fn each_provider_tells_of_a_key_in_its_own_way() {
        use TelephonyProviderKind as Kind;

        let sinch = |kind: &str, value: Value| {
            json!({ "event": "pie", "menuResult": { "type": kind, "value": value } }).to_string()
        };
        let vonage = |digits: Value, timed_out: bool| {
            json!({ "dtmf": { "digits": digits, "timed_out": timed_out } }).to_string()
        };
        for (provider, body, key) in [
            (
                Kind::Telnyx,
                "Digits=1&CallSid=call-1".to_owned(),
                Some("1"),
            ),
            (Kind::Telnyx, "CallSid=call-1".to_owned(), None),
            (
                Kind::Plivo,
                "Digits=%2A&CallUUID=call-1".to_owned(),
                Some("*"),
            ),
            (Kind::Plivo, "Digits=".to_owned(), None),
            (
                Kind::SipVoiceGateway,
                json!({ "callId": "call-1", "digit": "#" }).to_string(),
                Some("#"),
            ),
            (Kind::Vonage, vonage(json!("2"), false), Some("2")),
            (Kind::Vonage, vonage(json!(""), true), None),
            (Kind::Vonage, vonage(json!(null), true), None),
            (Kind::Sinch, sinch("return", json!("1")), Some("1")),
            (Kind::Sinch, sinch("sequence", json!("2")), Some("2")),
            (
                Kind::Sinch,
                sinch("invalidinput", json!(null)),
                Some("invalid"),
            ),
            (Kind::Sinch, sinch("timeout", json!(null)), None),
            (Kind::Sinch, sinch("hangup", json!("1")), None),
            (Kind::Sinch, "not JSON".to_owned(), None),
        ] {
            assert_eq!(
                key_of(provider, body.as_bytes()).as_deref(),
                key,
                "{provider:?}: {body}"
            );
        }
    }
}
