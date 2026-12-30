//! What the server writes of an SMS, a call or another message, on its log and on the notification
//! of the page it was sent for. `tests/fixtures/message_lines.json` lists it: "worded" is what the
//! Dashboard says in its reader's language (`MessageLineWords.ts`), and "asWritten" some of what it
//! has no words for and shows as it is. `Tests/App/Dashboard/RustMessageLines.test.ts` of
//! `packages/Common` asks the Dashboard's code about each.

use super::gateway_client::not_delivered;
use super::provider_words::{refusal, request_failed, Refused};
use super::*;
use crate::another_try::DATABASE_NOT_READ;
use crate::blocked_projects::{not_sent_reason, PROJECT_BLOCKED_MESSAGE};
use crate::messaging_push::{CertificateRefusal, MessagingError};
use crate::no_answer::{not_reached_line, WhyNoAnswer, MAY_HAVE_BEEN_SENT};
use crate::push_support::SinglePushDispatchResult;
use crate::tries::tried;
use crate::twilio_numbers::{no_twilio_account_message, PassedOver, TwilioUse};
use reqwest::{StatusCode, Url};
use serde_json::{json, Value};

const LISTED: &str = include_str!("../../tests/fixtures/message_lines.json");

/// What `provider` answered that took a message or a call, which it knows by `id`.
fn taken(provider: TelephonyProviderKind, id: Option<&str>) -> ProviderDispatchResult {
    ProviderDispatchResult {
        provider,
        external_id: id.map(str::to_owned),
        status_code: 200,
        call_end: None,
    }
}

/// Before a provider is asked: a message on its way, and one that cannot be sent.
fn before_it_is_sent() -> Vec<String> {
    let keys = MessagingError::Crypto("no key".to_owned());
    vec![
        SENDING_SMS.to_owned(),
        PLACING_CALL.to_owned(),
        PROJECT_BLOCKED_MESSAGE.to_owned(),
        not_sent_reason("SMS"),
        not_sent_reason("Call"),
        no_twilio_account_message(false, None),
        no_twilio_account_message(true, None),
        DATABASE_NOT_READ.to_owned(),
        SinglePushDispatchResult::without_browser_keys(&keys).status_message,
    ]
}

/// A provider that gave no answer, or refused.
fn not_taken(asked: &Url) -> Vec<String> {
    let whys = [
        WhyNoAnswer::ProxyLogin,
        WhyNoAnswer::ProxyNotReached,
        WhyNoAnswer::NameNotFound,
        WhyNoAnswer::NameNotLookedUp,
        WhyNoAnswer::ConnectionRefused,
        WhyNoAnswer::NotInTime,
        WhyNoAnswer::NotConnected,
        WhyNoAnswer::BrokenOff,
    ];
    let slow = not_reached_line("Telegram", &WhyNoAnswer::NotInTime) + MAY_HAVE_BEEN_SENT;
    let mut lines = whys
        .map(|why| request_failed("Twilio", &why.to_string()))
        .to_vec();
    lines.extend([
        tried(
            &request_failed("Twilio", &WhyNoAnswer::NotInTime.to_string()),
            3,
        ),
        not_reached_line("Webhook endpoint", &WhyNoAnswer::ConnectionRefused),
        tried(&slow, 2),
        slow,
        TelephonyError::Provider {
            provider: "Twilio".to_owned(),
            status_code: 503,
            message: String::new(),
        }
        .to_string(),
        refusal(
            &Refused {
                kind: TelephonyProviderKind::Telnyx,
                name: "Telnyx",
                asked,
                secrets: Vec::new(),
            },
            StatusCode::UNPROCESSABLE_ENTITY,
            r#"{"errors": [{"code": "40310", "title": "Invalid 'to' address"}]}"#,
        ),
        not_delivered(Some(500), 3),
        not_delivered(None, 1),
    ]);
    lines.extend(["", "Service temporarily unavailable"].map(|said| {
        MessagingError::Provider {
            provider: "WhatsApp".to_owned(),
            status_code: 503,
            tries: 3,
            message: said.to_owned(),
            code: None,
        }
        .to_string()
    }));
    lines
}

/// What a provider took.
fn taken_by_a_provider() -> Vec<String> {
    let twilio = TelephonyProviderKind::Twilio;
    let gateway = TelephonyProviderKind::Gateway;
    vec![
        TakenMessage::sms(taken(twilio, Some("SM1342fe")), true).log_message,
        TakenMessage::sms(taken(TelephonyProviderKind::Telnyx, None), false).log_message,
        TakenMessage::sms(taken(gateway, None), false).log_message,
        TakenMessage::call(taken(twilio, Some("CA1342fe")), true).log_message,
        TakenMessage::call(taken(twilio, Some("CA1342fe")), true).page_message,
        TakenMessage::call(taken(gateway, None), true).page_message,
    ]
}

/// Some of what the Dashboard has no words for: a rare reason, and a provider's own sentence.
fn as_written() -> Vec<String> {
    let for_calls = PassedOver {
        used_for: TwilioUse::CallsOnly,
        is_status_pages: false,
    };
    let refused = json!({ "message": "The 'To' number +1555 is not a valid phone number." });
    vec![
        not_reached_line(
            "Telegram",
            &WhyNoAnswer::Certificate(CertificateRefusal::Expired),
        ),
        request_failed("Twilio", &WhyNoAnswer::NotARequest.to_string()),
        no_twilio_account_message(false, Some(for_calls)),
        TelephonyError::Provider {
            provider: "Twilio".to_owned(),
            status_code: 400,
            message: refused.to_string(),
        }
        .to_string(),
    ]
}

/// A line that changes, or a new one, is to be put in the list as well, where the Dashboard's
/// code is asked about it. The message of this test shows the list as it is to be.
#[test]
fn every_line_is_listed_for_the_dashboards_readers() -> Result<(), Box<dyn std::error::Error>> {
    let telnyx = Url::parse("https://api.telnyx.com/v2/messages")?;
    let worded = [
        before_it_is_sent(),
        not_taken(&telnyx),
        taken_by_a_provider(),
    ]
    .concat();
    let lines = json!({ "worded": worded, "asWritten": as_written() });
    let listed: Value = serde_json::from_str(LISTED)?;
    assert!(listed == lines, "the list of lines is to be:\n{lines:#}");
    Ok(())
}
