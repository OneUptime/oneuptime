//! A key a person presses on the call that pages them (Node `UserOnCallLogTimelineAPI`'s
//! `POST /user-notification-log-timeline/call/gather-input/:itemId`, with
//! `NotificationMiddleware`, `OnCallKeypadToken`, `Utils/Call/CallKeypad`,
//! `OnCallPageCallAnswers`, `CallVoice` and `CallTwimlSpeech`).
//!
//! Twilio posts the key to the address the call's `<Gather>` was given, and signs the request
//! with the auth token of the account that placed the call (`twilio`). The tokens in that
//! address travel in a URL - Twilio's request logs, a proxy's access log - so alone they
//! acknowledge and escalate nothing: a request Twilio did not sign is refused (403), changes
//! nothing, and is logged with why, its tokens left out. And the key is the call's: its
//! keypad token names the notification in the address. Then 1 acknowledges the page, 2
//! escalates it, and any other key says so and asks again.
//!
//! A key pressed on a call through another provider comes in through `ou-notifications`, which
//! checks what that provider signed ([`DomainKeypadAnswers`]).

use crate::custom_channel_actions::resolve_record_of;
use crate::escalation::{
    ExecutionLogRecord, PassOnOutcomeKind, PassOnRefusal, PassOnResult, PassOnRuleInfo,
    TriggeredRecordKind, UserOnCallLogTimelineRecord,
};
use crate::page_links::{decode_signed_claims, is_valid_page_link_token, PAGE_LINK_TOKEN_PARAM};
use crate::record_on_call::{answer_late_acknowledgement, AcknowledgedBy};
use crate::state::{parse_uuid, DomainError, IncidentsDomainState};
use crate::twilio::{
    find_twilio_account_that_signed, is_js_whitespace, js_trim, values_of, TwilioCallbackKey,
    TwilioSignatureCheck, TwilioWebhookRequest, KEYPAD_CALLBACK,
};
use async_trait::async_trait;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Timelike, Utc};
use ou_db_pg::DbError;
use ou_i18n::{ServerTranslator, DEFAULT_LANGUAGE};
use ou_notifications::chat_members::{ChatMember, ChatRecordKind};
use ou_notifications::installation_brand;
use ou_notifications::on_call_answers::{AfterKey, AskedAgain, KeyPress, OnCallKeypadAnswers};
use ou_notifications::voice_sms::AlternativeCallGather;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What a call's keypad token is for (`ON_CALL_KEYPAD_TOKEN_PURPOSE`).
pub const KEYPAD_TOKEN_PURPOSE: &str = "on-call-keypad";

/// The query parameter the keypad token rides in, on the `<Gather>` action
/// (`ON_CALL_KEYPAD_TOKEN_PARAM`).
pub const KEYPAD_TOKEN_PARAM: &str = "token";

/// The query parameter that counts the wrong keys asked again for
/// (`ON_CALL_KEYPAD_WRONG_KEYS_PARAM`).
pub const KEYPAD_WRONG_KEYS_PARAM: &str = "wrongKeys";

/// How long a keypad token lasts (`ON_CALL_KEYPAD_TOKEN_EXPIRES_IN_SECONDS`): a day, longer
/// than any call goes on.
pub const KEYPAD_TOKEN_EXPIRES_IN_SECONDS: i64 = 24 * 60 * 60;

/// How often a call asks again after a wrong key (`CALL_WRONG_KEY_ASKS`): as often as it asks
/// when no key is pressed.
pub const CALL_WRONG_KEY_ASKS: u32 = 2;

/// What the call says to a wrong key, before it asks again (`CALL_WRONG_KEY_SENTENCE`).
pub const CALL_WRONG_KEY_SENTENCE: &str = "That key does nothing.";

/// What the call says when 1 could not acknowledge the page (`CALL_NOT_ACKNOWLEDGED_SENTENCE`).
pub const CALL_NOT_ACKNOWLEDGED_SENTENCE: &str =
    "This page could not be acknowledged just now. Please acknowledge it from the dashboard. Good bye.";

/// What a notification acknowledged says (`ON_CALL_NOTIFICATION_ACKNOWLEDGED_MESSAGE`).
pub const NOTIFICATION_ACKNOWLEDGED_MESSAGE: &str = "Notification Acknowledged";
/// What a notification an observer marked as seen says
/// (`ON_CALL_OBSERVER_NOTIFICATION_SEEN_MESSAGE`).
pub(crate) const OBSERVER_NOTIFICATION_SEEN_MESSAGE: &str = "Marked as seen, paged as an observer";

// The claims that say how the call speaks, beside what each key answers.
const PROMPT_CLAIM: &str = "ask";
const VOICE_CLAIM: &str = "voice";

// The key that acknowledges the page, and the one that escalates it
// (`ON_CALL_PAGE_CALL_PASS_ON_DIGIT`).
const ACKNOWLEDGE_DIGIT: &str = "1";
const PASS_ON_DIGIT: &str = "2";

// The longest a prompt said again listens for a key, and how long when it says nothing of it.
const MAX_PROMPT_TIMEOUT_IN_SECONDS: f64 = 60.0;
const DEFAULT_PROMPT_TIMEOUT_IN_SECONDS: u32 = 5;

// What a notification's status moves on from when it is acknowledged
// (`ACKNOWLEDGEMENT_MOVES_ON_FROM`): whatever its send or its provider wrote.
pub const ACKNOWLEDGEMENT_MOVES_ON_FROM: &[&str] =
    &["Sending", "Sent", "Error", "Not Answered", "Passed On"];

// "OneUptime" as a voice says it: two words.
const PRODUCT_NAME: &str = "OneUptime";
const SPOKEN_PRODUCT_NAME: &str = "One Uptime";

const XML_DECLARATION: &str = r#"<?xml version="1.0" encoding="UTF-8"?>"#;

// Why a key press is not answered: the page's address was not right
// (`OnCallLinkRefusal.NotAvailable`).
const PAGE_NOT_AVAILABLE: &str = "This page is not available: it was removed, or the link is not right. Use the link in the newest message you were paged with, or open OneUptime to see what is paging you.";

/// The voices a call speaks with, from OneUptime's lists (`SPOKEN_CALL_VOICES`): its value,
/// the language Twilio speaks it in, and the language its answers are worded in.
const CALL_VOICES: [(&str, &str, &str); 38] = [
    ("Polly.Joanna-Neural", "en-US", "en"),
    ("Polly.Matthew-Neural", "en-US", "en"),
    ("Polly.Amy-Neural", "en-GB", "en"),
    ("Polly.Brian-Neural", "en-GB", "en"),
    ("Google.en-US-Neural2-F", "en-US", "en"),
    ("Google.en-US-Neural2-J", "en-US", "en"),
    ("Polly.Vicki-Neural", "de-DE", "de"),
    ("Polly.Daniel-Neural", "de-DE", "de"),
    ("Polly.Lea-Neural", "fr-FR", "fr"),
    ("Polly.Remi-Neural", "fr-FR", "fr"),
    ("Polly.Lucia-Neural", "es-ES", "es"),
    ("Polly.Sergio-Neural", "es-ES", "es"),
    ("Polly.Bianca-Neural", "it-IT", "it"),
    ("Polly.Adriano-Neural", "it-IT", "it"),
    ("Polly.Camila-Neural", "pt-BR", "pt"),
    ("Polly.Thiago-Neural", "pt-BR", "pt"),
    ("Polly.Laura-Neural", "nl-NL", "nl"),
    ("Google.nl-NL-Wavenet-G", "nl-NL", "nl"),
    ("Polly.Sofie-Neural", "da-DK", "da"),
    ("Google.da-DK-Wavenet-G", "da-DK", "da"),
    ("Polly.Ida-Neural", "nb-NO", "no"),
    ("Google.nb-NO-Wavenet-G", "nb-NO", "no"),
    ("Polly.Elin-Neural", "sv-SE", "sv"),
    ("Google.sv-SE-Wavenet-G", "sv-SE", "sv"),
    ("Google.ru-RU-Wavenet-A", "ru-RU", "ru"),
    ("Google.ru-RU-Wavenet-B", "ru-RU", "ru"),
    ("Polly.Kazuha-Neural", "ja-JP", "ja"),
    ("Polly.Takumi-Neural", "ja-JP", "ja"),
    ("Polly.Seoyeon-Neural", "ko-KR", "ko"),
    ("Google.ko-KR-Neural2-C", "ko-KR", "ko"),
    ("Polly.Zhiyu-Neural", "cmn-CN", "zh-CN"),
    ("Google.cmn-CN-Wavenet-B", "cmn-CN", "zh-CN"),
    ("Google.cmn-TW-Wavenet-A", "cmn-TW", "zh-TW"),
    ("Google.cmn-TW-Wavenet-B", "cmn-TW", "zh-TW"),
    ("Polly.Kajal-Neural", "hi-IN", "hi"),
    ("Google.hi-IN-Neural2-B", "hi-IN", "hi"),
    ("Google.ar-XA-Wavenet-A", "ar-XA", "ar"),
    ("Google.ar-XA-Wavenet-B", "ar-XA", "ar"),
];

/// A voice a call speaks with, from OneUptime's lists (`SpokenCallVoice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallVoice {
    /// Its value, as TwiML names it: `Polly.Joanna-Neural`.
    pub value: &'static str,
    /// The language Twilio speaks it in: `en-US`.
    pub language: &'static str,
    /// The language a call in it is answered in: `en`.
    pub reader_language: &'static str,
}

/// The listed voice `value` names, around it whitespace aside (`getSpokenCallVoice`): none
/// for a value that names none, and the call speaks in its account's default voice.
pub fn spoken_call_voice(value: Option<&str>) -> Option<CallVoice> {
    let name = js_trim(value?);
    CALL_VOICES
        .iter()
        .find(|(listed, _, _)| *listed == name)
        .map(|&(value, language, reader_language)| CallVoice {
            value,
            language,
            reader_language,
        })
}

/// The prompt a call asks with, said again after a wrong key (`CallKeypadPrompt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallKeypadPrompt {
    /// "Press 1 to acknowledge, or 2 to escalate."
    pub say_message: String,
    /// What it says when no key is pressed, before it ends the call; "" for nothing.
    pub no_input_message: String,
    /// How long it listens for a key once it has spoken: 1 to 60 seconds.
    pub timeout_in_seconds: u32,
}

/// The prompt a value is (`readCallKeypadPrompt`): one with something to say, its no-input
/// words or none, and how long it listens - a whole number of seconds, at most a minute, else
/// five.
pub fn read_call_keypad_prompt(value: Option<&Value>) -> Option<CallKeypadPrompt> {
    let prompt = value?.as_object()?;
    let say_message = prompt
        .get("sayMessage")?
        .as_str()
        .filter(|text| !js_trim(text).is_empty())?;
    let no_input_message = prompt
        .get("noInputMessage")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let timeout_in_seconds = prompt
        .get("timeoutInSeconds")
        .and_then(Value::as_f64)
        .filter(|seconds| seconds.fract() == 0.0 && *seconds > 0.0)
        .map_or(DEFAULT_PROMPT_TIMEOUT_IN_SECONDS, |seconds| {
            seconds.min(MAX_PROMPT_TIMEOUT_IN_SECONDS) as u32
        });
    Some(CallKeypadPrompt {
        say_message: say_message.to_string(),
        no_input_message: no_input_message.to_string(),
        timeout_in_seconds,
    })
}

/// How many wrong keys the call has asked again for, as the address of a prompt said again
/// counts them (`readWrongKeyCount`): none in an address without the count, and every ask
/// spent for a count that is no count - or one sent twice.
pub fn read_wrong_key_count(values: &[&str]) -> u32 {
    let text = match values {
        [] | [""] => return 0,
        [only] => js_trim(only),
        _ => return CALL_WRONG_KEY_ASKS,
    };
    if text.is_empty() || text.len() > 3 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return CALL_WRONG_KEY_ASKS;
    }
    text.parse::<u32>()
        .map_or(CALL_WRONG_KEY_ASKS, |count| count.min(CALL_WRONG_KEY_ASKS))
}

/// Whether a wrong key, after `wrong_keys_so_far` asked again for, is asked again for too
/// (`shouldAskAgainAfterWrongKey`).
pub fn should_ask_again_after_wrong_key(wrong_keys_so_far: u32) -> bool {
    wrong_keys_so_far < CALL_WRONG_KEY_ASKS
}

/// What a key of the phone's keypad answers, as the call said it would (`getKeyAnswer`): none
/// for a key the call did not offer, or for what is no key - one digit, `*` or `#`.
pub fn key_answer<'a>(answers: &'a Map<String, Value>, key: Option<&str>) -> Option<&'a str> {
    let key = key.filter(|key| {
        let mut chars = key.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '*' || c == '#')
            && chars.next().is_none()
    })?;
    answers.get(key)?.get("sayMessage")?.as_str()
}

/// Why a key press is refused, for the server's log: never a token
/// (`OnCallKeypadTokenRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeypadTokenRefusal {
    /// A token of a call placed for another notification.
    OtherNotification,
    /// Signed by OneUptime, but not for a call's keypad.
    NotAKeypadToken,
    /// The address of a call placed before keypad tokens named their notification, without
    /// the page link token for this notification its address carried.
    EarlierCallWithoutPageToken,
}

impl KeypadTokenRefusal {
    /// The refusal as the log says it (`getOnCallKeypadTokenRefusalSentence`).
    pub fn sentence(self) -> &'static str {
        match self {
            Self::OtherNotification => "Its call token was signed for another notification.",
            Self::EarlierCallWithoutPageToken => "It is the address of a call placed before this release, and it carries no page link token for this notification.",
            Self::NotAKeypadToken => "Its call token is not one OneUptime signed for a call's keypad.",
        }
    }
}

/// A call's keypad token, as a key press reads it (`OnCallKeypadTokenReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct KeypadTokenReading {
    /// What each key answers, as the call was told: the token's claims.
    pub answers: Map<String, Value>,
    /// A call placed before keypad tokens named their notification, taken while its call
    /// token lasts.
    pub is_earlier_call: bool,
    /// The prompt it asks with, said again after a wrong key.
    pub prompt: Option<CallKeypadPrompt>,
    /// The voice the call speaks with; none for the account's default.
    pub voice: Option<CallVoice>,
}

/// Whether claims say what each key answers: at least what any other key does
/// (`OnCallKeypadToken.isAnswers`).
fn is_answers(claims: &Map<String, Value>) -> bool {
    claims
        .get("default")
        .and_then(|fallback| fallback.get("sayMessage"))
        .is_some_and(Value::is_string)
}

/// Whether a token issued for a call lasts a day at most, as every call's does
/// (`OnCallKeypadToken.livesADayAtMost`).
fn lives_a_day_at_most(claims: &Map<String, Value>) -> bool {
    match (
        claims.get("iat").and_then(Value::as_f64),
        claims.get("exp").and_then(Value::as_f64),
    ) {
        (Some(issued_at), Some(expires_at)) => {
            expires_at - issued_at <= KEYPAD_TOKEN_EXPIRES_IN_SECONDS as f64
        }
        _ => false,
    }
}

/// A call's keypad token, as verified `claims`, read for a press on notification
/// `notification_id` (`OnCallKeypadToken.read`): taken when it names the notification, and
/// for a call placed before tokens named one - its token says nothing of what it is for -
/// while it lasts, with the page link token for the notification its address carried.
pub fn read_keypad_token(
    claims: &Map<String, Value>,
    notification_id: &str,
    page_token: Option<&str>,
    signing_key: Option<&str>,
    now: DateTime<Utc>,
) -> Result<KeypadTokenReading, KeypadTokenRefusal> {
    if !is_answers(claims) {
        return Err(KeypadTokenRefusal::NotAKeypadToken);
    }
    let is_earlier_call = match claims.get("purpose") {
        None | Some(Value::Null) => {
            if !lives_a_day_at_most(claims) {
                return Err(KeypadTokenRefusal::NotAKeypadToken);
            }
            if !is_valid_page_link_token(page_token, notification_id, signing_key, now) {
                return Err(KeypadTokenRefusal::EarlierCallWithoutPageToken);
            }
            true
        }
        Some(purpose) if purpose.as_str() != Some(KEYPAD_TOKEN_PURPOSE) => {
            return Err(KeypadTokenRefusal::NotAKeypadToken)
        }
        Some(_) => {
            let names_it = claims
                .get("notification")
                .and_then(Value::as_str)
                .is_some_and(|named| {
                    !named.is_empty() && named.to_lowercase() == notification_id.to_lowercase()
                });
            if !names_it {
                return Err(KeypadTokenRefusal::OtherNotification);
            }
            false
        }
    };
    Ok(KeypadTokenReading {
        answers: claims.clone(),
        is_earlier_call,
        prompt: read_call_keypad_prompt(claims.get(PROMPT_CLAIM)),
        voice: spoken_call_voice(claims.get(VOICE_CLAIM).and_then(Value::as_str)),
    })
}

/// The keypad token of a call about notification `notification_id`
/// (`OnCallKeypadToken.sign`): what each key answers, what it is for, the notification, the
/// prompt it asks with and the voice it speaks with - each only when it is one - signed with
/// `key` at `now` to last [`KEYPAD_TOKEN_EXPIRES_IN_SECONDS`].
pub fn sign_keypad_token(
    key: &str,
    notification_id: Option<&str>,
    answers: &Map<String, Value>,
    prompt: Option<&CallKeypadPrompt>,
    voice: Option<&str>,
    now: DateTime<Utc>,
) -> Option<String> {
    let mut claims = answers.clone();
    claims.insert("purpose".to_string(), json!(KEYPAD_TOKEN_PURPOSE));
    claims.insert(
        "notification".to_string(),
        json!(notification_id.unwrap_or_default()),
    );
    let asked = prompt.map(|prompt| json!(prompt));
    if let Some(prompt) = read_call_keypad_prompt(asked.as_ref()) {
        claims.insert(PROMPT_CLAIM.to_string(), json!(prompt));
    }
    if let Some(voice) = spoken_call_voice(voice) {
        claims.insert(VOICE_CLAIM.to_string(), json!(voice.value));
    }
    let issued_at = now.timestamp();
    claims.insert("iat".to_string(), json!(issued_at));
    claims.insert(
        "exp".to_string(),
        json!(issued_at + KEYPAD_TOKEN_EXPIRES_IN_SECONDS),
    );
    ou_crypto::sign_hs256_jwt(&claims, key).ok()
}

/// The line the server logs for a key press whose keypad token is refused.
pub fn keypad_refusal_line(notification_id: &str, refusal: KeypadTokenRefusal) -> String {
    format!(
        "On-call keypad press refused: the keypad callback for on-call notification {notification_id}. {} Nothing was acknowledged or escalated.",
        refusal.sentence()
    )
}

/// Whether a voice can say `c`, and TwiML carry it (`CallSpeech`'s `isSpeakable`): no control
/// character but tab and line breaks, and no noncharacter.
fn is_speakable(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r')
        || !(c < ' ' || ('\u{7f}'..='\u{9f}').contains(&c) || c == '\u{fffe}' || c == '\u{ffff}')
}

/// `text` without the codes that colour a terminal (`\x1b[31m`), which a voice would read out.
fn without_terminal_codes(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        if chars[at] == '\u{1b}' && chars.get(at + 1) == Some(&'[') {
            let mut end = at + 2;
            while chars
                .get(end)
                .is_some_and(|c| ('\u{30}'..='\u{3f}').contains(c))
            {
                end += 1;
            }
            while chars
                .get(end)
                .is_some_and(|c| ('\u{20}'..='\u{2f}').contains(c))
            {
                end += 1;
            }
            if chars
                .get(end)
                .is_some_and(|c| ('\u{40}'..='\u{7e}').contains(c))
            {
                at = end + 1;
                continue;
            }
        }
        out.push(chars[at]);
        at += 1;
    }
    out
}

/// A character of a word, as JavaScript's `\b` reads one.
fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `text` as a call's voice is given it (`toSpokenText`): without terminal codes, a space for
/// each character no voice says, and the product's name as two words - "OneUptime's", never
/// inside a longer word.
pub fn to_spoken_text(text: &str) -> String {
    let speakable: String = without_terminal_codes(text)
        .chars()
        .map(|c| if is_speakable(c) { c } else { ' ' })
        .collect();
    let mut out = String::with_capacity(speakable.len());
    let mut next = 0;
    for (at, c) in speakable.char_indices() {
        if at < next {
            continue;
        }
        let rest = &speakable[at..];
        if rest.starts_with(PRODUCT_NAME)
            && !speakable[..at].ends_with(is_word_char)
            && !rest[PRODUCT_NAME.len()..].starts_with(is_word_char)
        {
            out.push_str(SPOKEN_PRODUCT_NAME);
            next = at + PRODUCT_NAME.len();
            continue;
        }
        out.push(c);
    }
    out
}

/// Appends `text` as XML text, as the TwiML library writes it (`xmlbuilder`).
fn push_xml_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

/// Appends `value` as an XML attribute's value, as the TwiML library writes it.
fn push_xml_attribute(out: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

/// Appends a `<Say>` of `sentence`, in `voice` (`sayInto`): nothing for a sentence with
/// nothing to say.
fn push_say(out: &mut String, sentence: &str, voice: Option<CallVoice>) {
    let text = to_spoken_text(&installation_brand().text(sentence));
    if text.chars().all(is_js_whitespace) {
        return;
    }
    out.push_str("<Say");
    if let Some(voice) = voice {
        out.push_str(" voice=\"");
        push_xml_attribute(out, voice.value);
        out.push_str("\" language=\"");
        push_xml_attribute(out, voice.language);
        out.push('"');
    }
    out.push('>');
    push_xml_text(out, &text);
    out.push_str("</Say>");
}

/// A TwiML document of what is inside its `<Response>`.
fn twiml_document(inside: &str) -> String {
    if inside.is_empty() {
        format!("{XML_DECLARATION}<Response/>")
    } else {
        format!("{XML_DECLARATION}<Response>{inside}</Response>")
    }
}

/// The TwiML that says `sentence` in `voice`, and so ends the call (`sendResponse`).
pub fn say_twiml(sentence: &str, voice: Option<CallVoice>) -> String {
    let mut says = String::new();
    push_say(&mut says, sentence, voice);
    twiml_document(&says)
}

/// The TwiML that answers a wrong key by asking again (`getAskAgainTwiml`): "That key does
/// nothing.", then the call's own prompt, inside a `<Gather>` that listens as long as the
/// call's did and posts the next key to `action`. Silence after it ends the call as silence
/// always does: its no-input words, then it hangs up.
pub fn ask_again_twiml(
    prompt: &CallKeypadPrompt,
    voice: Option<CallVoice>,
    action: &str,
) -> String {
    let mut inside = format!(
        r#"<Gather input="dtmf" numDigits="1" timeout="{}" action=""#,
        prompt.timeout_in_seconds
    );
    push_xml_attribute(&mut inside, action);
    inside.push_str(r#"" method="POST" finishOnKey="">"#);
    let wrong_key = call_answer_wrong_key_sentence(&call_translator(voice));
    push_say(&mut inside, &wrong_key, voice);
    push_say(&mut inside, &prompt.say_message, voice);
    inside.push_str("</Gather>");
    if !prompt.no_input_message.is_empty() {
        push_say(&mut inside, &prompt.no_input_message, voice);
    }
    inside.push_str("<Hangup/>");
    twiml_document(&inside)
}

/// The translator of a call's answers: the language of the voice it speaks with, English for
/// none (`getCallAnswerTranslator`).
fn call_translator(voice: Option<CallVoice>) -> ServerTranslator {
    ServerTranslator::plain(Some(
        voice.map_or(DEFAULT_LANGUAGE, |voice| voice.reader_language),
    ))
}

/// What a call says the page is about: its record, or a page (`getResourceReference`).
fn record_noun(kind: TriggeredRecordKind) -> &'static str {
    match kind {
        TriggeredRecordKind::Incident => "incident",
        TriggeredRecordKind::Alert => "alert",
        TriggeredRecordKind::IncidentEpisode => "incident episode",
        TriggeredRecordKind::AlertEpisode => "alert episode",
        TriggeredRecordKind::TestPage => "page",
    }
}

/// What the call says to a key that does nothing, before it asks again, in its language
/// (`getCallAnswerWrongKeySentence`).
pub fn call_answer_wrong_key_sentence(translator: &ServerTranslator) -> String {
    translator.translate_text(CALL_WRONG_KEY_SENTENCE)
}

/// What the call says when 1 could not acknowledge the page (`getCallAnswerNotAcknowledged`).
pub fn call_answer_not_acknowledged(translator: &ServerTranslator) -> String {
    translator.translate_text(CALL_NOT_ACKNOWLEDGED_SENTENCE)
}

/// Joins 1, 2, 3, or more responder names in `translator`'s language (`joinOnCallPassOnNames`).
fn join_pass_on_names(names: &[String], translator: &ServerTranslator) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [first, second] => translator.translate_template(
            "{{first}} and {{second}}",
            &[("first", first), ("second", second)],
        ),
        [first, second, third] => translator.translate_template(
            "{{first}}, {{second}} and {{third}}",
            &[("first", first), ("second", second), ("third", third)],
        ),
        many => {
            let split = many.len() - 2;
            let head = many[..split].join(", ");
            translator.translate_template(
                "{{first}}, {{second}} and {{third}}",
                &[
                    ("first", &head),
                    ("second", &many[split]),
                    ("third", &many[split + 1]),
                ],
            )
        }
    }
}

/// Formats an escalation level label as Node does (`getOnCallPassOnLevelLabelInLanguage`):
/// `"Platform leads (Level 2 of 3)"` or `"Level 2 of 3"`.
fn format_pass_on_level(
    rule: Option<&PassOnRuleInfo>,
    rule_count: usize,
    translator: &ServerTranslator,
) -> Option<String> {
    let rule = rule?;
    if rule.order <= 0 {
        return None;
    }
    let count = rule_count.max(rule.order as usize);
    let order_s = rule.order.to_string();
    let count_s = count.to_string();
    let name = rule.name.trim();
    let is_generic = name.is_empty() || name.eq_ignore_ascii_case(&format!("Level {}", rule.order));
    if is_generic {
        Some(translator.translate_template(
            "Level {{order}} of {{count}}",
            &[("order", &order_s), ("count", &count_s)],
        ))
    } else {
        Some(translator.translate_template(
            "{{name}} (Level {{order}} of {{count}})",
            &[("name", name), ("order", &order_s), ("count", &count_s)],
        ))
    }
}

/// Formats a UTC timestamp in spoken clock form (`"5:28 AM UTC"`), matching Node's English call
/// time formatting.
fn format_pass_on_time(at: DateTime<Utc>) -> String {
    let (is_pm, hour12) = at.hour12();
    let am_pm = if is_pm { "PM" } else { "AM" };
    format!("{hour12}:{:02} {am_pm} UTC", at.minute())
}

/// What escalating came to, as the call says it (`getOnCallPassOnSentence` and
/// `describeOnCallPassOnResultInLanguage`, `#13929`): names the target level, who is paged next,
/// who is still paged, and when the policy moves on next.
pub fn pass_on_result_sentence(result: &PassOnResult, translator: &ServerTranslator) -> String {
    let level = format_pass_on_level(result.rule.as_ref(), result.rule_count, translator);
    match result.outcome {
        PassOnOutcomeKind::NextRulePaged => match level {
            None => translator.translate_text("The policy is now paging the next level."),
            Some(lvl) if !result.paged_names.is_empty() => {
                let names = join_pass_on_names(&result.paged_names, translator);
                translator.translate_template(
                    "The policy is now paging {{level}}: {{names}}.",
                    &[("level", &lvl), ("names", &names)],
                )
            }
            Some(lvl) => translator.translate_template(
                "The policy is now paging {{level}}.",
                &[("level", &lvl)],
            ),
        },
        PassOnOutcomeKind::PolicyStartedAgain => match level {
            Some(lvl) => translator.translate_template(
                "There was no level after yours, so the policy started over and is paging {{level}} again.",
                &[("level", &lvl)],
            ),
            None => translator.translate_text(
                "There was no level after yours, so the policy started over and is paging the first level again.",
            ),
        },
        PassOnOutcomeKind::OthersStillPaged => {
            let still = if result.still_paged_names.is_empty() {
                if translator.language() == DEFAULT_LANGUAGE {
                    "Somebody else is still being paged.".to_string()
                } else {
                    translator.translate_plural(
                        "{{names}} is still being paged.",
                        "{{names}} are still being paged.",
                        1,
                        &[("names", &translator.translate_text("Someone"))],
                    )
                }
            } else {
                let names = join_pass_on_names(&result.still_paged_names, translator);
                translator.translate_plural(
                    "{{names}} is still being paged.",
                    "{{names}} are still being paged.",
                    result.still_paged_names.len() as i64,
                    &[("names", &names)],
                )
            };
            if result.is_direct_page {
                return still;
            }
            let Some(next_at) = result.next_step_at else {
                return still;
            };
            let time = format_pass_on_time(next_at);
            let next_lvl =
                format_pass_on_level(result.next_rule.as_ref(), result.rule_count, translator);
            let then = match next_lvl {
                Some(lvl) => translator.translate_template(
                    "If nobody acknowledges by {{time}}, the policy pages {{level}} next.",
                    &[("time", &time), ("level", &lvl)],
                ),
                None => translator.translate_template(
                    "If nobody acknowledges by {{time}}, the policy moves on.",
                    &[("time", &time)],
                ),
            };
            format!("{still} {then}")
        }
        PassOnOutcomeKind::AlreadyEscalated => match level {
            Some(lvl) => translator.translate_template(
                "The policy has moved on already and is paging {{level}} now.",
                &[("level", &lvl)],
            ),
            None => translator
                .translate_text("The policy has moved on already and is paging a later level now."),
        },
        PassOnOutcomeKind::PagingStopped => translator.translate_text(
            "Nobody else is left to page, so paging stopped. Somebody needs to take it.",
        ),
    }
}

/// What the call says when 2 escalated the page (`getCallAnswerEscalated`): that the person
/// escalated the `noun` ("incident", "alert episode" - or "page"), what came of it, and good
/// bye, in the call's language.
pub fn call_answer_escalated(
    translator: &ServerTranslator,
    noun: &str,
    result: &PassOnResult,
) -> String {
    let escalated = match noun {
        "incident" | "alert" | "incident episode" | "alert episode" => {
            format!("You escalated this {noun}.")
        }
        _ => "You escalated this page.".to_string(),
    };
    format!(
        "{} {} {}",
        translator.translate_text(&escalated),
        pass_on_result_sentence(result, translator),
        translator.translate_text("Good bye.")
    )
}

/// What the call says when 2 did not escalate the page (`getCallAnswerNotEscalated`, the
/// record named "This incident"): why, and good bye.
pub fn call_answer_not_escalated(
    translator: &ServerTranslator,
    refusal: PassOnRefusal,
    noun: &str,
) -> String {
    let sentence = match (refusal, translator.language() == DEFAULT_LANGUAGE) {
        (PassOnRefusal::RecordAcknowledged, true) => {
            format!("This {noun} is already acknowledged, so there is nothing to escalate.")
        }
        (PassOnRefusal::RecordAcknowledged, false) => translator
            .translate_text("Somebody acknowledged it already, so there is nothing to escalate."),
        (other, _) => translator.translate_text(other.sentence()),
    };
    format!("{sentence} {}", translator.translate_text("Good bye."))
}

/// Escalates the page from its call, and says what came of it (`passOnFromCall`).
async fn pass_on_from_call(
    state: &IncidentsDomainState,
    item: &UserOnCallLogTimelineRecord,
    translator: &ServerTranslator,
) -> Result<String, DomainError> {
    let noun = state
        .oncall_store
        .get_execution_log(&item.execution_log_id)
        .await?
        .map_or("page", |run| record_noun(run.record_kind));
    let outcome = state
        .escalation_engine
        .pass_on_execution(&item.execution_log_id, &item.user_id, None)
        .await?;
    Ok(match outcome.result.filter(|_| outcome.passed_on) {
        Some(result) => call_answer_escalated(translator, noun, &result),
        None => call_answer_not_escalated(
            translator,
            outcome.refusal.unwrap_or(PassOnRefusal::NotPaged),
            noun,
        ),
    })
}

/// What the call said a key answers, else what it said any other key does (`sendResponse`).
/// A value posted that is no key of a keypad - Twilio posts none - is answered so too: Node
/// read it as the claim of its name, and said nothing, or failed, for a claim that is no
/// answer.
fn call_answer<'a>(answers: &'a Map<String, Value>, key: &str) -> &'a str {
    key_answer(answers, Some(key)).unwrap_or_else(|| {
        answers
            .get("default")
            .and_then(|fallback| fallback.get("sayMessage"))
            .and_then(Value::as_str)
            .unwrap_or_default()
    })
}

/// Answers the page `item` is a notification of, as its person: the notification first, at most
/// once (`OnCallNotificationStatus.recordAcknowledgement`, `#13929`), then the page, its run and
/// the record. The run as it is now; none when this press did not answer it, because another
/// press did, or because the notification was passed on.
pub(crate) async fn record_acknowledgement(
    state: &IncidentsDomainState,
    item: &UserOnCallLogTimelineRecord,
) -> Result<Option<ExecutionLogRecord>, DomainError> {
    let message = if item.is_observer {
        OBSERVER_NOTIFICATION_SEEN_MESSAGE
    } else {
        NOTIFICATION_ACKNOWLEDGED_MESSAGE
    };
    answer_page_of(state, item, ACKNOWLEDGEMENT_MOVES_ON_FROM, message).await
}

async fn answer_page_of(
    state: &IncidentsDomainState,
    item: &UserOnCallLogTimelineRecord,
    moves_on_from: &[&str],
    message: &str,
) -> Result<Option<ExecutionLogRecord>, DomainError> {
    let claimed = state
        .oncall_store
        .claim_user_on_call_log_timeline_acknowledge(
            &item.id,
            moves_on_from,
            state.clock.now(),
            message,
        )
        .await?;
    if !claimed {
        return Ok(None);
    }
    let run = state
        .escalation_engine
        .acknowledge_execution(&item.execution_log_id, &item.user_id)
        .await?;
    Ok(Some(run))
}

/// Does what the call said `key` does, and gives the words for it. With a prompt, the key did
/// nothing, and the call asks again.
async fn after_key<'a>(
    state: &IncidentsDomainState,
    item: &UserOnCallLogTimelineRecord,
    keypad: &'a KeypadTokenReading,
    key: &str,
    wrong_keys: u32,
    translator: &ServerTranslator,
) -> Result<(String, Option<&'a CallKeypadPrompt>), DomainError> {
    match key {
        PASS_ON_DIGIT => return Ok((pass_on_from_call(state, item, translator).await?, None)),
        ACKNOWLEDGE_DIGIT => {
            // Atomically compare-and-set the notification status. If THIS press did not win the
            // CAS, re-read the row so a press racing an escalation ("Passed On") speaks
            // not-acknowledged, while a duplicate press after an already-completed ack does not
            // run ack again (#13929).
            if record_acknowledgement(state, item).await?.is_none() {
                let latest_ack = state
                    .oncall_store
                    .get_user_on_call_log_timeline(&item.id)
                    .await?
                    .and_then(|latest| latest.acknowledged_at)
                    .or(item.acknowledged_at);
                if latest_ack.is_none() {
                    return Ok((call_answer_not_acknowledged(translator), None));
                }
            }
        }
        // Any other key - one the call did not offer, # and * among them - acknowledges nothing
        // and escalates nothing: the call says so and asks again, as often as it asks when no
        // key is pressed. Once those are spent, or for a call that carried no prompt to say
        // again, it says what the call said it would and ends.
        _ => {
            let does_nothing = key_answer(&keypad.answers, Some(key)).is_none();
            let asks_again = does_nothing && should_ask_again_after_wrong_key(wrong_keys);
            if let Some(prompt) = keypad.prompt.as_ref().filter(|_| asks_again) {
                return Ok((call_answer_wrong_key_sentence(translator), Some(prompt)));
            }
        }
    }
    Ok((call_answer(&keypad.answers, key).to_owned(), None))
}

/// A key pressed on an on-call page's call, as Twilio posted it.
#[derive(Debug, Clone)]
pub struct KeypadPress {
    /// The notification the call's address names (`:itemId`).
    pub item_id: String,
    /// The path and query the request was made at, as the server was given them
    /// (`originalUrl`): `/api/user-notification-log-timeline/call/gather-input/<id>?token=…`.
    pub original_url: String,
    /// The request's headers.
    pub headers: HeaderMap,
    /// The parameters posted, each value as posted, a parameter posted twice twice.
    pub params: Vec<(String, String)>,
}

/// What a key press is answered with: TwiML for Twilio to say, or a refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeypadAnswer {
    /// Its status: 200 with TwiML, 403 refused.
    pub status: StatusCode,
    /// Its content type.
    pub content_type: &'static str,
    /// Its body.
    pub body: String,
}

impl KeypadAnswer {
    /// A press refused: not Twilio's, or not the call's (`res.status(403).send("Forbidden")`).
    fn forbidden() -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            content_type: "text/html; charset=utf-8",
            body: "Forbidden".to_string(),
        }
    }

    /// TwiML (`Response.sendXmlResponse`).
    fn twiml(body: String) -> Self {
        Self {
            status: StatusCode::OK,
            content_type: "text/xml",
            body,
        }
    }
}

impl IntoResponse for KeypadAnswer {
    fn into_response(self) -> Response {
        let mut response = (self.status, self.body).into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(self.content_type),
        );
        response
    }
}

/// The parameters of a query, each as sent.
fn query_params(query: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(query.as_bytes())
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect()
}

/// The value sent once under `name`; none when it was sent twice, as an array is no text.
fn single_value<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
    match values_of(params, name).as_slice() {
        [only] => Some(only),
        _ => None,
    }
}

/// Answers a key pressed on an on-call page's call (`POST .../call/gather-input/:itemId`).
///
/// Refused as Node refuses it: no key (`Invalid input`), no call token this server signed
/// (`Invalid token`), no such notification - and, with 403 and a line in the log, a request
/// Twilio did not sign with an account of the project's or the server's, or a call token that
/// is not this call's. Then 2 escalates the page and says what came of it, 1 acknowledges it
/// and says what the call said it would, and any other key says so and asks again, as often
/// as the call asks when no key is pressed, then says what the call said it would.
pub async fn answer_keypad_press(
    state: &IncidentsDomainState,
    press: &KeypadPress,
) -> Result<KeypadAnswer, DomainError> {
    let digits = values_of(&press.params, "Digits");
    if matches!(digits.as_slice(), [] | [""]) {
        return Err(DomainError::BadData("Invalid input".to_string()));
    }
    let (_, query) = press.original_url.split_once('?').unwrap_or_default();
    let query = query_params(query);
    let now = state.clock.now();
    let signing_key = state.token_signing_key();
    let token = single_value(&query, KEYPAD_TOKEN_PARAM).unwrap_or_default();
    let claims = signing_key
        .and_then(|key| decode_signed_claims(token, key, now))
        .ok_or_else(|| DomainError::BadData("Invalid token".to_string()))?;
    let item_id = parse_uuid(&press.item_id, PAGE_NOT_AVAILABLE)?;
    let item = state
        .oncall_store
        .get_user_on_call_log_timeline(&item_id)
        .await?
        .ok_or_else(|| DomainError::BadData(PAGE_NOT_AVAILABLE.to_string()))?;

    let public_base_url = state.public_base_url();
    let request = TwilioWebhookRequest {
        headers: &press.headers,
        original_url: &press.original_url,
        params: &press.params,
        public_base_url: public_base_url.as_deref(),
    };
    let accounts = state.twilio_accounts();
    let signed =
        find_twilio_account_that_signed(accounts.as_ref(), &request, Some(&item.project_id))
            .await?;
    let cache = state.cache_backend();
    let atomic = state.atomic_cache_backend();
    if let TwilioSignatureCheck::Refused(reason) = signed {
        state.twilio_callback_refusals.record(
            KEYPAD_CALLBACK,
            &format!("the keypad callback for on-call notification {item_id}"),
            &reason,
            now,
        );
        state
            .twilio_callback_health
            .record_refusal(
                TwilioCallbackKey::Keypad,
                &reason,
                now,
                cache.as_deref(),
                atomic.as_deref(),
            )
            .await;
        return Ok(KeypadAnswer::forbidden());
    }
    state
        .twilio_callback_health
        .record_accepted(TwilioCallbackKey::Keypad, now, cache.as_deref())
        .await;

    let page_token = single_value(&query, PAGE_LINK_TOKEN_PARAM);
    let keypad = match read_keypad_token(&claims, &item_id, page_token, signing_key, now) {
        Ok(keypad) => keypad,
        Err(refusal) => {
            tracing::warn!("{}", keypad_refusal_line(&item_id, refusal));
            return Ok(KeypadAnswer::forbidden());
        }
    };
    let voice = keypad.voice;
    // Several keys at once, which Twilio never posts, are none the call offered.
    let key = match digits.as_slice() {
        [only] => *only,
        _ => "",
    };
    let wrong_keys = read_wrong_key_count(&values_of(&query, KEYPAD_WRONG_KEYS_PARAM));
    let translator = call_translator(voice);
    let after = after_key(state, &item, &keypad, key, wrong_keys, &translator).await?;
    Ok(KeypadAnswer::twiml(match after {
        (_, Some(prompt)) => {
            let action = format!(
                "{}/api/user-notification-log-timeline/call/gather-input/{item_id}?{KEYPAD_TOKEN_PARAM}={token}&{KEYPAD_WRONG_KEYS_PARAM}={}",
                public_base_url.as_deref().unwrap_or("http://localhost"),
                wrong_keys + 1
            );
            ask_again_twiml(prompt, voice, &action)
        }
        (said, None) => say_twiml(&said, voice),
    }))
}

/// Answers an on-call page from a key pressed on a call another provider than Twilio placed, as
/// a key pressed on Twilio's call is answered: the notification at most once, then the run and
/// the record through the escalation engine, credited to the person; a pass-on through the
/// engine's own. And the pages of whoever presses Acknowledge in a chat on a record somebody else
/// acknowledged. The server fills the notification stores' relay with it once the domain is
/// built.
#[derive(Debug)]
pub struct DomainKeypadAnswers {
    state: Arc<IncidentsDomainState>,
}

impl DomainKeypadAnswers {
    /// The answers of `state`'s escalation engine and on-call store.
    pub fn new(state: Arc<IncidentsDomainState>) -> Self {
        Self { state }
    }

    async fn notification(
        &self,
        timeline_id: Uuid,
    ) -> Result<Option<UserOnCallLogTimelineRecord>, DbError> {
        self.state
            .oncall_store
            .get_user_on_call_log_timeline(&timeline_id.to_string())
            .await
            .map_err(keypad_db_error)
    }
}

/// A domain error, as the notification stores report one.
fn keypad_db_error(error: DomainError) -> DbError {
    DbError::Database(error.to_string())
}

#[async_trait]
impl OnCallKeypadAnswers for DomainKeypadAnswers {
    async fn acknowledge(
        &self,
        timeline_id: Uuid,
        moves_on_from: &[&str],
        status_message: &str,
    ) -> Result<bool, DbError> {
        let Some(item) = self.notification(timeline_id).await? else {
            return Ok(false);
        };
        let answered = answer_page_of(&self.state, &item, moves_on_from, status_message)
            .await
            .map_err(keypad_db_error)?;
        Ok(answered.is_some())
    }

    async fn acknowledge_pressed_late(
        &self,
        member: &ChatMember,
        kind: ChatRecordKind,
        record_id: Uuid,
    ) -> Result<usize, DbError> {
        let kind = match kind {
            ChatRecordKind::Incident => TriggeredRecordKind::Incident,
            ChatRecordKind::Alert => TriggeredRecordKind::Alert,
            ChatRecordKind::IncidentEpisode => TriggeredRecordKind::IncidentEpisode,
            ChatRecordKind::AlertEpisode => TriggeredRecordKind::AlertEpisode,
            // Nobody is paged about these.
            ChatRecordKind::ScheduledMaintenance | ChatRecordKind::SecurityCase => return Ok(0),
        };
        let Some(pool) = self.state.incidents_store.pg_pool() else {
            return Ok(0);
        };
        let pressed = AcknowledgedBy {
            kind,
            project_id: member.project_id,
            record_id,
            user_id: member.user_id,
        };
        answer_late_acknowledgement(pool, &self.state.escalation_engine, pressed)
            .await
            .map_err(keypad_db_error)
    }

    async fn pass_on(&self, timeline_id: Uuid) -> Result<bool, DbError> {
        let Some(item) = self.notification(timeline_id).await? else {
            return Ok(false);
        };
        let outcome = self
            .state
            .escalation_engine
            .pass_on_execution(&item.execution_log_id, &item.user_id, None)
            .await
            .map_err(keypad_db_error)?;
        Ok(outcome.passed_on)
    }

    async fn resolve(&self, timeline_id: Uuid) -> Result<Option<String>, DbError> {
        match resolve_record_of(&self.state, timeline_id).await {
            Ok(_) => Ok(None),
            Err(DomainError::NotAuthorized(why) | DomainError::BadData(why)) => Ok(Some(why)),
            Err(error) => Err(keypad_db_error(error)),
        }
    }

    async fn press(&self, press: KeyPress<'_>) -> Result<Option<AfterKey>, DbError> {
        let state = self.state.as_ref();
        let now = state.clock.now();
        let query = query_params(press.answers);
        let signing_key = state.token_signing_key();
        let token = single_value(&query, KEYPAD_TOKEN_PARAM).unwrap_or_default();
        let Some(claims) = signing_key.and_then(|key| decode_signed_claims(token, key, now)) else {
            return Ok(None);
        };
        let item_id = press.timeline_id.to_string();
        let page_token = single_value(&query, PAGE_LINK_TOKEN_PARAM);
        let keypad = match read_keypad_token(&claims, &item_id, page_token, signing_key, now) {
            Ok(keypad) => keypad,
            Err(refusal) => {
                tracing::warn!("{}", keypad_refusal_line(&item_id, refusal));
                return Ok(None);
            }
        };
        let Some(item) = self.notification(press.timeline_id).await? else {
            return Ok(None);
        };
        let Some(key) = press.key else {
            let prompt = keypad.prompt.map(|prompt| prompt.no_input_message);
            return Ok(Some(AfterKey {
                said: prompt.unwrap_or_default(),
                asked_again: None,
            }));
        };
        let wrong_keys = read_wrong_key_count(&values_of(&query, KEYPAD_WRONG_KEYS_PARAM));
        let translator = ServerTranslator::plain(press.language);
        let (said, prompt) = after_key(state, &item, &keypad, key, wrong_keys, &translator)
            .await
            .map_err(keypad_db_error)?;
        Ok(Some(AfterKey {
            said,
            asked_again: prompt.map(|prompt| AskedAgain {
                question: AlternativeCallGather {
                    num_digits: 1,
                    timeout_seconds: prompt.timeout_in_seconds,
                    action_url: None,
                    intro_message: Some(prompt.say_message.clone()),
                    no_input_message: Some(prompt.no_input_message.clone()),
                },
                wrong_keys: wrong_keys + 1,
            }),
        }))
    }
}
