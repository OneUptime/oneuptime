//! What Twilio's error codes mean, whose fault each is, and a refusal of Twilio's in words
//! (Node's `Common/Types/CallAndSMS/TwilioErrorCode.ts` and `TwilioSendFailure.ts`): what the
//! alerts to master admins say of a failing SMS or call, and what a check of the server's Twilio
//! credentials says when Twilio refuses them.

use regex_automata::meta::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// What Twilio's error codes mean (`TWILIO_ERROR_CODE_MEANINGS`), and what one code means: the
/// Delivery page's words too, so they live below every sender (`ou_delivery_ledger`).
pub use ou_delivery_ledger::reason::{twilio_error_code_meaning, TWILIO_ERROR_CODE_MEANINGS};

use crate::delivery_health::DeliveryFailureKind;

/// Twilio's refusals of one number (`TWILIO_RECIPIENT_CODES`): not a number that can be reached,
/// a landline, a country the account may not send or call to, a number that a trial account has
/// not verified, or somebody who replied STOP. Every other SMS and call still goes out.
pub(crate) const REFUSED_NUMBER_CODES: [&str; 10] = [
    "21211", "21214", "21215", "21217", "21219", "21408", "21608", "21610", "21612", "21614",
];

/// Why an SMS that Twilio took did not reach one phone (`TWILIO_DELIVERY_RECIPIENT_CODES`): it is
/// off or out of reach, blocked, unknown, or a landline.
const UNREACHED_PHONE_CODES: [&str; 4] = ["30003", "30004", "30005", "30006"];

/// What is the account's or the sending number's (`TWILIO_SERVER_CODES`,
/// `TWILIO_DELIVERY_SENDER_CODES`): credentials refused, an account that is not active or was
/// suspended, a number that may not send, a queue that overflowed, and a sender the carriers ask
/// to be verified or registered.
const SENDER_CODES: [&str; 8] = [
    "20003", "20005", "21606", "21659", "30001", "30002", "30032", "30034",
];

/// What the carriers of one country refuse, which says nothing of SMS to other countries
/// (`TWILIO_DELIVERY_DESTINATION_CODES`): an SMS filtered as spam, a toll-free number that is not
/// verified, and a number that is not registered for A2P 10DLC.
const CARRIERS_THERE_CODES: [&str; 3] = ["30007", "30032", "30034"];

/// What stands for a phone number taken out of a provider's words (`HIDDEN_PHONE_NUMBER`).
pub const HIDDEN_PHONE_NUMBER: &str = "[number]";

/// A phone number in a provider's words (`PHONE_NUMBER_IN_TEXT`): an international one, or a
/// run of eight digits or more.
static PHONE_NUMBER_IN_TEXT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\+[0-9][0-9\s().-]{4,}[0-9]|(?-u:\b)[0-9]{8,}(?-u:\b)").ok());

/// A Twilio code as text (`readTwilioCode`): from the number Twilio's API answers, or from the
/// text a callback posts - digits only, at most six, without the zeros before them.
pub fn read_twilio_code(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Number(number) => {
            let value = number.as_f64()?;
            (value.fract() == 0.0 && value > 0.0 && value <= 9_007_199_254_740_991.0)
                .then(|| format!("{value:.0}"))
        }
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() || text.len() > 6 || !text.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let code = text.trim_start_matches('0');
            (!code.is_empty()).then(|| code.to_owned())
        }
        _ => None,
    }
}

/// Whose fault it is that an SMS or a call that Twilio took did not arrive, by the code it
/// reported (`TwilioSendFailure.getDeliveryKind`). Without a code, or with one that is not listed,
/// only a pattern across several people makes it the server's.
pub(crate) fn delivery_failure_kind(code: Option<&str>) -> DeliveryFailureKind {
    match code {
        Some(code) if REFUSED_NUMBER_CODES.contains(&code) => DeliveryFailureKind::Recipient,
        Some(code) if UNREACHED_PHONE_CODES.contains(&code) => DeliveryFailureKind::Recipient,
        Some(code) if SENDER_CODES.contains(&code) => DeliveryFailureKind::Sender,
        _ => DeliveryFailureKind::Unclear,
    }
}

/// Whether it was the carriers where an SMS was going that refused it
/// (`TwilioSendFailure.isBoundToDestination`).
pub(crate) fn is_refused_by_carriers_there(code: Option<&str>) -> bool {
    code.is_some_and(|code| CARRIERS_THERE_CODES.contains(&code))
}

/// What to do about a code that Twilio refuses an account or a sending number with
/// (`TWILIO_ERROR_CODE_ACTIONS`).
pub(crate) fn twilio_error_code_action(code: &str) -> Option<&'static str> {
    match code {
        "20003" => {
            Some("Check the Account SID and Auth Token of the Twilio account it went out on.")
        }
        "21606" => Some("Send from a number of the Twilio account that can send SMS."),
        _ => None,
    }
}

/// A provider's words without the phone numbers in them (`TwilioSendFailure.withoutPhoneNumbers`).
pub fn without_phone_numbers(text: &str) -> String {
    let Some(pattern) = PHONE_NUMBER_IN_TEXT.as_ref() else {
        return text.to_owned();
    };
    let mut hidden = String::with_capacity(text.len());
    let mut from = 0;
    for found in pattern.find_iter(text) {
        hidden.push_str(&text[from..found.start()]);
        hidden.push_str(HIDDEN_PHONE_NUMBER);
        from = found.end();
    }
    hidden.push_str(&text[from..]);
    hidden
}

/// A refusal of Twilio's in words (`TwilioSendFailure.describeCode`): what its code means when
/// it is listed - "Twilio error 20003: Twilio did not accept the account's credentials." - else
/// Twilio's own words, without the numbers they name.
pub fn describe_twilio_code(code: Option<&Value>, message: &str) -> String {
    let code = read_twilio_code(code);
    if let Some(meaning) = code.as_deref().and_then(twilio_error_code_meaning) {
        return format!(
            "Twilio error {}: {meaning}",
            code.as_deref().unwrap_or_default()
        );
    }
    let words = without_phone_numbers(message.trim());
    match code {
        None if words.is_empty() => "Twilio refused it.".to_owned(),
        None => words,
        Some(code) if words.is_empty() => format!("Twilio error {code}"),
        Some(code) => format!("Twilio error {code}: {words}"),
    }
}

/// Twilio's words, with its `code` behind them (`TwilioSendFailure.describeInTwilioWords`):
/// "Authenticate (Twilio error 20003)".
pub(crate) fn in_twilios_words(code: &str, message: &str) -> String {
    with_twilio_code(code, &without_phone_numbers(message))
}

/// `words` of Twilio's with its `code` behind them.
pub(crate) fn with_twilio_code(code: &str, words: &str) -> String {
    let words = words.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let words = words.trim_start();
    if words.is_empty() {
        format!("Twilio error {code}")
    } else {
        format!("{words} (Twilio error {code})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DeliveryFailureKind::{Recipient, Sender, Unclear};

    /// Node's `TwilioSendFailure.test.ts`.
    #[test]
    fn a_code_says_whose_fault_an_undelivered_sms_is() {
        for (codes, kind) in [
            (
                &["30003", "30004", "30005", "30006", "21610", "21614"][..],
                Recipient,
            ),
            (
                &["30001", "30002", "30032", "30034", "20003", "20005"],
                Sender,
            ),
            (&["30007", "30008", "12345"], Unclear),
        ] {
            for code in codes {
                assert_eq!(delivery_failure_kind(Some(code)), kind, "{code}");
            }
        }
        assert_eq!(delivery_failure_kind(None), Unclear);
        for (code, is_theirs) in [
            (Some("30007"), true),
            (Some("30032"), true),
            (Some("30034"), true),
            (Some("30002"), false),
            (Some("30008"), false),
            (None, false),
        ] {
            assert_eq!(is_refused_by_carriers_there(code), is_theirs, "{code:?}");
        }
    }
}
