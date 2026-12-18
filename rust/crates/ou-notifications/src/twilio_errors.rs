//! What Twilio's error codes mean, and a refusal of Twilio's in words (Node's
//! `Common/Types/CallAndSMS/TwilioErrorCode.ts` and `TwilioSendFailure.describeCode`): what
//! the alerts to master admins say of a failing SMS or call, and what a check of the server's
//! Twilio credentials says when Twilio refuses them.

use regex_automata::meta::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// What Twilio's error codes mean (`TWILIO_ERROR_CODE_MEANINGS`).
pub const TWILIO_ERROR_CODE_MEANINGS: [(&str, &str); 18] = [
    ("20003", "Twilio did not accept the account's credentials."),
    ("21211", "The number is not a valid phone number."),
    (
        "21408",
        "The Twilio account is not allowed to send SMS to this country.",
    ),
    (
        "21606",
        "The sending number cannot send SMS for this Twilio account.",
    ),
    (
        "21608",
        "A trial Twilio account can send only to numbers verified in it.",
    ),
    (
        "21610",
        "The recipient replied STOP, so Twilio no longer sends them SMS from this number.",
    ),
    ("21612", "The sending number cannot reach this number."),
    (
        "21614",
        "The number is not a mobile number, for example a landline.",
    ),
    (
        "30001",
        "Too many SMS were sent at once, and Twilio's queue overflowed.",
    ),
    (
        "30002",
        "The Twilio account was suspended before the SMS went out.",
    ),
    ("30003", "The phone is off or out of reach."),
    ("30004", "The number is blocked from receiving the SMS."),
    ("30005", "The number is unknown and may no longer exist."),
    (
        "30006",
        "The number cannot receive SMS, for example a landline.",
    ),
    ("30007", "Twilio or the carrier filtered the SMS as spam."),
    (
        "30008",
        "The carrier could not deliver the SMS and did not say why.",
    ),
    ("30032", "The toll-free sending number is not verified yet."),
    (
        "30034",
        "The sending number is not registered for A2P 10DLC, which US carriers require.",
    ),
];

/// What stands for a phone number taken out of a provider's words (`HIDDEN_PHONE_NUMBER`).
pub const HIDDEN_PHONE_NUMBER: &str = "[number]";

/// A phone number in a provider's words (`PHONE_NUMBER_IN_TEXT`): an international one, or a
/// run of eight digits or more.
static PHONE_NUMBER_IN_TEXT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\+[0-9][0-9\s().-]{4,}[0-9]|(?-u:\b)[0-9]{8,}(?-u:\b)").ok());

/// What Twilio's error `code` means, when it is one listed (`getTwilioErrorCodeMeaning`).
pub fn twilio_error_code_meaning(code: &str) -> Option<&'static str> {
    TWILIO_ERROR_CODE_MEANINGS
        .iter()
        .find(|(known, _)| *known == code)
        .map(|(_, meaning)| *meaning)
}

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
