//! A key pressed on the call that pages a person (`call_keypad.rs`): its keypad token, the
//! keys it offers, the voices it speaks with and the TwiML it answers with, pinned to what
//! Node's `OnCallKeypadToken`, `CallKeypad`, `CallVoice`, `CallTwimlSpeech`,
//! `NotificationMiddleware` and `OnCallPageCallAnswers` gave (`fixtures/golden_call_keypad.json`).

use crate::common::{at, AnyError, TestResult};
use crate::twilio::golden;
use chrono::{Duration, TimeZone, Utc};
use ou_cache::LocalCacheBackend;
use ou_domain_incidents::call_keypad::{
    ask_again_twiml, call_answer_escalated, call_answer_not_acknowledged,
    call_answer_not_escalated, call_answer_wrong_key_sentence, key_answer, keypad_refusal_line,
    read_call_keypad_prompt, read_keypad_token, read_wrong_key_count, say_twiml,
    should_ask_again_after_wrong_key, sign_keypad_token, CallKeypadPrompt, KeypadTokenRefusal,
    KEYPAD_TOKEN_EXPIRES_IN_SECONDS,
};
use ou_domain_incidents::escalation::{
    PassOnOutcomeKind, PassOnReader, PassOnRefusal, PassOnResult, PassOnRuleInfo,
};
use ou_domain_incidents::page_links::{decode_signed_claims, sign_page_link_token};
use ou_domain_incidents::twilio::{TwilioCallbackHealth, TwilioCallbackKey};
use ou_i18n::ServerTranslator;
use ou_notifications::voice_sms::{get_spoken_call_voice, CatalogCallVoice};
use serde_json::{json, Map, Value};

const ITEM: &str = "0e5c8f2a-1b3c-4d5e-8f90-123456789abc";
const OTHER_ITEM: &str = "11111111-1b3c-4d5e-8f90-123456789abc";
const KEY: &str = "keypad-test-signing-key";

/// Whoever hears an answer, on the first of June 2026. They read times on the 24-hour clock, and
/// a call says them as it does to everybody.
fn on_the_phone() -> Result<PassOnReader<'static>, AnyError> {
    Ok(PassOnReader {
        timezone: None,
        clock_format: Some("24-hour"),
        now: at(2026, 6, 1, 5, 0)?,
    })
}

fn list<'a>(golden: &'a Value, name: &str) -> Result<&'a Vec<Value>, AnyError> {
    golden[name]
        .as_array()
        .ok_or_else(|| format!("no {name} in the fixture").into())
}

fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str, AnyError> {
    value[name]
        .as_str()
        .ok_or_else(|| format!("no text {name} in {value}").into())
}

fn object(value: &Value) -> Result<Map<String, Value>, AnyError> {
    value
        .as_object()
        .cloned()
        .ok_or_else(|| format!("{value} is no object").into())
}

/// The voice a fixture names, as the call speaks with it.
fn voice_of(case: &Value) -> Option<&'static CatalogCallVoice> {
    get_spoken_call_voice(case["voice"].as_str())
}

/// The language a call in the voice `name` is answered in.
fn answers_in(name: Option<&str>) -> ServerTranslator {
    ServerTranslator::plain(get_spoken_call_voice(name).map(|voice| voice.reader_language))
}

#[test]
fn a_call_speaks_with_a_listed_voice_only() -> TestResult {
    let golden = golden()?;
    let voices = list(&golden, "voices")?;
    assert_eq!(voices.len(), 38);
    for listed in voices {
        let value = listed[0].as_str().ok_or("no value")?;
        let voice = get_spoken_call_voice(Some(value)).ok_or("not listed")?;
        assert_eq!(
            (voice.value, voice.language, voice.reader_language),
            (
                value,
                listed[1].as_str().ok_or("no language")?,
                listed[2].as_str().ok_or("no reader language")?
            )
        );
        assert_eq!(
            get_spoken_call_voice(Some(&format!(" {value}\u{feff}"))),
            Some(voice)
        );
        assert_eq!(get_spoken_call_voice(Some(&value.to_lowercase())), None);
    }
    assert_eq!(get_spoken_call_voice(None), None);
    assert_eq!(get_spoken_call_voice(Some("Polly.Nobody-Neural")), None);
    Ok(())
}

#[test]
fn an_answer_is_said_in_the_call_s_voice_as_twiml_carries_it() -> TestResult {
    let golden = golden()?;
    for case in list(&golden, "say")? {
        assert_eq!(
            say_twiml(text(case, "message")?, voice_of(case)),
            text(case, "twiml")?,
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn a_wrong_key_is_asked_again_in_the_call_s_voice() -> TestResult {
    let golden = golden()?;
    for case in list(&golden, "askAgain")? {
        let prompt: CallKeypadPrompt = serde_json::from_value(case["prompt"].clone())?;
        assert_eq!(
            ask_again_twiml(&prompt, voice_of(case), text(case, "action")?),
            text(case, "twiml")?,
            "{case}"
        );
    }
    // The address it posts the next key to is an attribute: escaped as one.
    let escape = &golden["attributeEscape"];
    let attribute = |twiml: &str| -> Option<String> {
        let start = twiml.find("action=\"")? + "action=\"".len();
        let end = start + twiml[start..].find("\" method")?;
        Some(twiml[start..end].to_string())
    };
    let prompt = CallKeypadPrompt {
        say_message: "x".to_string(),
        no_input_message: String::new(),
        timeout_in_seconds: 5,
    };
    assert_eq!(
        attribute(&ask_again_twiml(&prompt, None, text(escape, "action")?)),
        attribute(text(escape, "twiml")?)
    );
    Ok(())
}

#[test]
fn the_call_answers_in_the_language_of_its_voice() -> TestResult {
    let golden = golden()?;
    let answers = &golden["callAnswers"];
    for case in list(answers, "escalated")? {
        let outcome: PassOnOutcomeKind = serde_json::from_value(case["outcome"].clone())?;
        let voice = voice_of(case);
        // Node names whoever is still paged; with no names to give it, a language other than
        // English says nobody ("  wird weiterhin alarmiert"). This says "Someone" (below).
        if outcome == PassOnOutcomeKind::OthersStillPaged
            && voice.is_some_and(|voice| voice.reader_language != "en")
        {
            continue;
        }
        let result = PassOnResult {
            outcome,
            is_preview: false,
            level_choices: Vec::new(),
            ..PassOnResult::default()
        };
        let answers = answers_in(case["voice"].as_str());
        assert_eq!(
            call_answer_escalated(&answers, text(case, "noun")?, &result, on_the_phone()?),
            text(case, "sentence")?,
            "{case}"
        );
    }
    let still_paged = PassOnResult {
        outcome: PassOnOutcomeKind::OthersStillPaged,
        is_preview: false,
        level_choices: Vec::new(),
        ..PassOnResult::default()
    };
    assert_eq!(
        call_answer_escalated(
            &answers_in(Some("Polly.Vicki-Neural")),
            "incident",
            &still_paged,
            on_the_phone()?
        ),
        "Sie haben diesen Vorfall eskaliert. Jemand wird weiterhin alarmiert. Auf Wiederhören."
    );
    assert_eq!(
        call_answer_escalated(
            &answers_in(Some("Polly.Kazuha-Neural")),
            "incident",
            &still_paged,
            on_the_phone()?
        ),
        "このインシデントをエスカレーションしました。 誰か は引き続き呼び出されています。 失礼いたします。"
    );
    for case in list(answers, "notEscalated")? {
        let refusal: PassOnRefusal = serde_json::from_value(case["refusal"].clone())?;
        let answers = answers_in(case["voice"].as_str());
        assert_eq!(
            call_answer_not_escalated(&answers, refusal, None, text(case, "noun")?),
            text(case, "sentence")?,
            "{case}"
        );
    }
    for case in list(answers, "wrongKey")? {
        assert_eq!(
            call_answer_wrong_key_sentence(&answers_in(case["voice"].as_str())),
            text(case, "sentence")?
        );
    }
    for case in list(answers, "notAcknowledged")? {
        assert_eq!(
            call_answer_not_acknowledged(&answers_in(case["voice"].as_str())),
            text(case, "sentence")?
        );
    }
    Ok(())
}

#[test]
fn pass_on_call_speaks_level_responder_names_and_next_step_time() -> TestResult {
    let next_one = PassOnResult {
        outcome: PassOnOutcomeKind::NextRulePaged,
        rule: Some(PassOnRuleInfo {
            order: 2,
            name: "Platform leads".to_string(),
        }),
        rule_count: 3,
        paged_names: vec!["Sam Lee".to_string()],
        ..PassOnResult::default()
    };
    assert_eq!(
        call_answer_escalated(&answers_in(None), "incident", &next_one, on_the_phone()?),
        "You escalated this incident. The policy is now paging Platform leads (Level 2 of 3): Sam Lee. Good bye."
    );
    assert_eq!(
        call_answer_escalated(
            &answers_in(Some("Polly.Vicki-Neural")),
            "incident",
            &next_one,
            on_the_phone()?
        ),
        "Sie haben diesen Vorfall eskaliert. Die Richtlinie alarmiert jetzt Platform leads (Stufe 2 von 3): Sam Lee. Auf Wiederhören."
    );

    let next_three = PassOnResult {
        outcome: PassOnOutcomeKind::NextRulePaged,
        rule: Some(PassOnRuleInfo {
            order: 2,
            name: "Level 2".to_string(),
        }),
        rule_count: 3,
        paged_names: vec!["Ana".to_string(), "Bob".to_string(), "Carl".to_string()],
        ..PassOnResult::default()
    };
    assert_eq!(
        call_answer_escalated(&answers_in(None), "alert", &next_three, on_the_phone()?),
        "You escalated this alert. The policy is now paging Level 2 of 3: Ana, Bob and Carl. Good bye."
    );

    let next_at = Utc
        .with_ymd_and_hms(2026, 6, 1, 5, 28, 0)
        .single()
        .ok_or("time")?;
    let others = PassOnResult {
        outcome: PassOnOutcomeKind::OthersStillPaged,
        rule_count: 3,
        still_paged_names: vec!["Bob Smith".to_string()],
        next_rule: Some(PassOnRuleInfo {
            order: 3,
            name: String::new(),
        }),
        next_step_at: Some(next_at),
        ..PassOnResult::default()
    };
    assert_eq!(
        call_answer_escalated(&answers_in(None), "incident", &others, on_the_phone()?),
        "You escalated this incident. Bob Smith is still being paged. If nobody acknowledges by 5:28 AM UTC, the policy pages Level 3 of 3 next. Good bye."
    );
    Ok(())
}

#[tokio::test]
async fn twilio_callback_health_tracks_refusals_and_acceptances_in_cache() -> TestResult {
    let health = TwilioCallbackHealth::new();
    let cache = LocalCacheBackend::new(256);
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .ok_or("t0")?;

    health
        .record_refusal(
            TwilioCallbackKey::Keypad,
            "No Twilio signature header.",
            t0,
            Some(&cache),
            Some(&cache),
        )
        .await;
    health
        .record_refusal(
            TwilioCallbackKey::Keypad,
            "Signature mismatch.",
            t0 + Duration::seconds(5),
            Some(&cache),
            Some(&cache),
        )
        .await;
    health
        .record_accepted(
            TwilioCallbackKey::Keypad,
            t0 + Duration::seconds(10),
            Some(&cache),
        )
        .await;

    let reader = TwilioCallbackHealth::new();
    let snap = reader
        .snapshot(t0 + Duration::seconds(15), Some(&cache))
        .await;
    let keypad = snap
        .get(&TwilioCallbackKey::Keypad)
        .ok_or("missing keypad reading")?;
    assert_eq!(keypad.refused_count, 2);
    assert_eq!(
        keypad.last_refused_reason.as_deref(),
        Some("Signature mismatch.")
    );
    assert!(keypad.last_refused_at.is_some());
    assert!(keypad.last_accepted_at.is_some());
    Ok(())
}

#[test]
fn a_keypad_token_carries_what_each_key_answers_and_how_the_call_speaks() -> TestResult {
    let golden = golden()?;
    let now = at(2026, 6, 1, 10, 0)?;
    let signed = sign_keypad_token(
        KEY,
        Some(ITEM),
        &object(&json!({
            "1": { "sayMessage": "Acknowledged. Good bye." },
            "2": { "sayMessage": "Escalating." },
            "default": { "sayMessage": "Invalid input. Good bye." },
        }))?,
        Some(&CallKeypadPrompt {
            say_message: "Press 1.".to_string(),
            no_input_message: "Nothing. Good bye.".to_string(),
            timeout_in_seconds: 99,
        }),
        Some(" Polly.Vicki-Neural "),
        now,
    )
    .ok_or("not signed")?;
    let bare = sign_keypad_token(
        KEY,
        None,
        &object(&json!({ "default": { "sayMessage": "x" } }))?,
        Some(&CallKeypadPrompt {
            say_message: "  ".to_string(),
            no_input_message: String::new(),
            timeout_in_seconds: 0,
        }),
        Some("nope"),
        now,
    )
    .ok_or("not signed")?;
    for (token, expected) in [
        (signed, &golden["keypadClaims"]),
        (bare, &golden["keypadClaimsBare"]),
    ] {
        let mut claims = decode_signed_claims(&token, KEY, now).ok_or("not decoded")?;
        let issued_at = claims.remove("iat").and_then(|at| at.as_i64());
        let expires_at = claims.remove("exp").and_then(|at| at.as_i64());
        assert_eq!(issued_at, Some(now.timestamp()));
        assert_eq!(
            expires_at.zip(issued_at).map(|(exp, iat)| exp - iat),
            expected["lifetime"].as_i64()
        );
        assert_eq!(
            Some(KEYPAD_TOKEN_EXPIRES_IN_SECONDS),
            expected["lifetime"].as_i64()
        );
        assert_eq!(Value::Object(claims), expected["claims"]);
    }
    Ok(())
}

#[test]
fn a_keypad_token_is_read_as_node_reads_it() -> TestResult {
    let golden = golden()?;
    let now = at(2026, 6, 1, 10, 0)?;
    let page_token = sign_page_link_token(KEY, ITEM, now).ok_or("not signed")?;
    let other_page_token = sign_page_link_token(KEY, OTHER_ITEM, now).ok_or("not signed")?;
    for case in list(&golden, "reads")? {
        let claims = object(&case["claims"])?;
        // A page token sent twice is no text: none.
        let token = match text(case, "pageToken")? {
            "valid" => Some(page_token.as_str()),
            "other" => Some(other_page_token.as_str()),
            _ => None,
        };
        let reading = read_keypad_token(&claims, ITEM, token, Some(KEY), now);
        let expected = &case["reading"];
        match reading {
            Ok(reading) => {
                assert_eq!(expected["isAccepted"], true, "{case}");
                assert_eq!(
                    Value::Object(reading.answers),
                    expected["answers"],
                    "{case}"
                );
                assert_eq!(json!(reading.is_earlier_call), expected["isEarlierCall"]);
                assert_eq!(json!(reading.prompt), expected["prompt"], "{case}");
                assert_eq!(
                    reading.voice.map(|voice| voice.value),
                    expected["voice"].as_str(),
                    "{case}"
                );
            }
            Err(refusal) => {
                assert_eq!(expected["isAccepted"], false, "{case}");
                assert_eq!(format!("{refusal:?}"), text(expected, "refusal")?, "{case}");
                assert_eq!(
                    refusal.sentence(),
                    text(&golden["refusalSentences"], &format!("{refusal:?}"))?
                );
            }
        }
    }
    assert_eq!(
        keypad_refusal_line(ITEM, KeypadTokenRefusal::OtherNotification),
        format!("On-call keypad press refused: the keypad callback for on-call notification {ITEM}. Its call token was signed for another notification. Nothing was acknowledged or escalated.")
    );
    Ok(())
}

#[test]
fn the_keys_a_call_offers_and_the_wrong_keys_it_asks_again_for() -> TestResult {
    let golden = golden()?;
    for case in list(&golden, "wrongKeyCounts")? {
        let values: Vec<&str> = list(case, "values")?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            u64::from(read_wrong_key_count(&values)),
            case["count"].as_u64().ok_or("no count")?,
            "{case}"
        );
    }
    for case in &golden["shouldAskAgain"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let asked = u32::try_from(case[0].as_u64().ok_or("no count")?)?;
        assert_eq!(
            json!(should_ask_again_after_wrong_key(asked)),
            case[1],
            "{case}"
        );
    }
    for case in list(&golden, "prompts")? {
        assert_eq!(
            json!(read_call_keypad_prompt(Some(&case["value"]))),
            case["prompt"],
            "{case}"
        );
    }
    assert_eq!(read_call_keypad_prompt(None), None);
    let key_answers = &golden["keyAnswers"];
    let answers = object(&key_answers["answers"])?;
    for case in list(key_answers, "keys")? {
        assert_eq!(
            key_answer(&answers, Some(text(case, "key")?)),
            case["answer"]["sayMessage"].as_str(),
            "{case}"
        );
    }
    assert_eq!(key_answer(&answers, None), None);
    Ok(())
}
