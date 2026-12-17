//! Which of a Twilio configuration's numbers a message or a call goes out from (Node's
//! `TwilioPhoneNumbers` and `TwilioConfigUse`), and why Twilio refused one, in words the person
//! who set it up can act on (`TwilioSendError`).

use crate::voice_sms::TelephonyError;
use serde_json::Value;

/// What a Twilio configuration is used for. One that does not say, as every one before the choice
/// was offered, is used for both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TwilioUse {
    /// Calls and SMS.
    #[default]
    CallsAndSms,
    /// SMS only.
    SmsOnly,
    /// Calls only.
    CallsOnly,
}

impl TwilioUse {
    /// The use a stored value says.
    pub fn read(stored: Option<&str>) -> Self {
        match stored {
            Some("SMS only") => Self::SmsOnly,
            Some("Calls only") => Self::CallsOnly,
            _ => Self::CallsAndSms,
        }
    }

    const fn in_a_sentence(self) -> &'static str {
        match self {
            Self::CallsAndSms => "calls and SMS",
            Self::SmsOnly => "SMS only",
            Self::CallsOnly => "calls only",
        }
    }
}

/// A Twilio configuration's numbers, and what it is used for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TwilioNumbers {
    /// What it is used for.
    pub used_for: TwilioUse,
    /// The number calls go out from, and SMS where none is listed for them.
    pub primary: Option<String>,
    /// Others, each for the recipients in its own country.
    pub secondary: Vec<String>,
    /// The numbers SMS go out from, when it lists some.
    pub sms: Vec<String>,
}

/// The numbers of a list as a configuration keeps it, separated by commas.
pub fn listed_numbers(list: Option<&str>) -> Vec<String> {
    list.unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|number| !number.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The two digits a number starts with, which stand for its country here.
fn country(number: &str) -> String {
    let number = number.trim();
    let digits = number.strip_prefix('+').unwrap_or(number);
    digits.chars().take(2).collect()
}

impl TwilioNumbers {
    /// Whether it is used for calls, or else for SMS.
    const fn is_used_for(&self, calls: bool) -> bool {
        !matches!(
            (self.used_for, calls),
            (TwilioUse::SmsOnly, true) | (TwilioUse::CallsOnly, false)
        )
    }

    /// The numbers its calls, or its SMS, go out from; none when it makes or sends none.
    fn senders(&self, calls: bool) -> Vec<&str> {
        if !self.is_used_for(calls) {
            return Vec::new();
        }
        if !calls && (!self.sms.is_empty() || self.used_for == TwilioUse::SmsOnly) {
            return self.sms.iter().map(String::as_str).collect();
        }
        let secondary = self.secondary.iter().map(String::as_str);
        match self.primary.as_deref() {
            Some(primary) => std::iter::once(primary).chain(secondary).collect(),
            None => Vec::new(),
        }
    }

    /// The number a call, or an SMS, to `to` goes out from: the first in the recipient's country,
    /// else the first.
    pub fn sender_for(&self, to: &str, calls: bool) -> Option<&str> {
        let senders = self.senders(calls);
        let of_country = senders
            .iter()
            .find(|number| country(number) == country(to))
            .copied();
        of_country.or_else(|| senders.first().copied())
    }

    /// Why it makes no calls, or sends no SMS; `None` when it does.
    pub fn cannot_send_reason(&self, calls: bool) -> Option<String> {
        if !self.senders(calls).is_empty() {
            return None;
        }
        Some(match (self.is_used_for(calls), calls) {
            (false, false) => format!(
                "This Twilio config is used for {}, so it sends no SMS.",
                self.used_for.in_a_sentence()
            ),
            (false, true) => format!(
                "This Twilio config is used for {}, so it makes no calls.",
                self.used_for.in_a_sentence()
            ),
            (true, false) => "This Twilio config has no number to send SMS from.".to_owned(),
            (true, true) => "This Twilio config has no number to make calls from.".to_owned(),
        })
    }
}

/// Twilio's error for an SMS from a number that cannot send one: most often a number that can only
/// make calls.
const FROM_NUMBER_CANNOT_SEND_SMS: i64 = 21606;

/// What a provider said of a message it did not take: its own sentence where it gave one, else
/// what went wrong.
pub fn failure_words(error: &TelephonyError) -> String {
    provider_said(error).map_or_else(|| error.to_string(), |(words, _)| words)
}

/// A provider's sentence and code, from the JSON Twilio answers a refusal with.
fn provider_said(error: &TelephonyError) -> Option<(String, Option<i64>)> {
    let TelephonyError::Provider { message, .. } = error else {
        return None;
    };
    let body: Value = serde_json::from_str(message).ok()?;
    let words = body.get("message")?.as_str()?.trim();
    let code = body.get("code").and_then(Value::as_i64);
    (!words.is_empty()).then(|| (words.to_owned(), code))
}

/// Why Twilio refused a call, or an SMS, with its code, which its documentation is indexed by. A
/// refusal is the account's setup; `None` for an outage, or a way to Twilio that failed, which
/// the person who set it up cannot act on.
pub fn twilio_refusal(error: &TelephonyError, calls: bool) -> Option<String> {
    let TelephonyError::Provider { status_code, .. } = error else {
        return None;
    };
    if *status_code >= 500 {
        return None;
    }
    let what = if calls {
        "place this call"
    } else {
        "send this SMS"
    };
    let (words, code) =
        provider_said(error).unwrap_or_else(|| (format!("HTTP {status_code}"), None));
    // Without its full stop, so the code can follow it.
    let words = words.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let coded = code.map_or_else(String::new, |code| format!(" (Twilio error {code})"));
    let hint = if !calls && code == Some(FROM_NUMBER_CANNOT_SEND_SMS) {
        " If this number can only make calls, add a number that can send SMS to Twilio SMS Phone Numbers in its Twilio config."
    } else {
        ""
    };
    Some(format!("Twilio could not {what}: {words}{coded}.{hint}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const US: &str = "+14155550100";
    const UK: &str = "+447700900123";
    const UK_SMS: &str = "+447700900999";

    fn numbers(used_for: TwilioUse, sms: &str) -> TwilioNumbers {
        TwilioNumbers {
            used_for,
            primary: Some(US.to_owned()),
            secondary: vec![UK.to_owned()],
            sms: listed_numbers(Some(sms)),
        }
    }

    #[test]
    fn a_message_goes_out_from_a_number_of_the_recipients_country() {
        let both = numbers(TwilioUse::CallsAndSms, "");
        for calls in [true, false] {
            assert_eq!(both.sender_for("+44 20 7946 0958", calls), Some(UK));
            assert_eq!(both.sender_for("+4915112345678", calls), Some(US));
        }
        // SMS go out from the numbers listed for them alone, once there are some.
        let listed = numbers(TwilioUse::CallsAndSms, &format!("{UK_SMS}, ,{US}"));
        assert_eq!(listed.sender_for("+33612345678", false), Some(UK_SMS));
        assert_eq!(listed.sender_for("+14155559876", false), Some(US));
        // A country is the first two digits, as Node reads it: +1 212 is not +1 415's.
        assert_eq!(listed.sender_for("+12125550100", false), Some(UK_SMS));
        assert_eq!(listed.sender_for("+447911123456", true), Some(UK));
    }

    #[test]
    fn a_configuration_says_why_it_does_not_send() {
        let sms_only = numbers(TwilioUse::read(Some("SMS only")), "");
        assert_eq!(
            sms_only.cannot_send_reason(false).as_deref(),
            Some("This Twilio config has no number to send SMS from.")
        );
        assert_eq!(
            sms_only.cannot_send_reason(true).as_deref(),
            Some("This Twilio config is used for SMS only, so it makes no calls.")
        );
        let calls_only = numbers(TwilioUse::read(Some("Calls only")), UK_SMS);
        assert_eq!(
            calls_only.cannot_send_reason(false).as_deref(),
            Some("This Twilio config is used for calls only, so it sends no SMS.")
        );
        assert_eq!(calls_only.cannot_send_reason(true), None);
        let empty = TwilioNumbers::default();
        assert_eq!(
            empty.cannot_send_reason(true).as_deref(),
            Some("This Twilio config has no number to make calls from.")
        );
        assert_eq!(TwilioUse::read(None), TwilioUse::CallsAndSms);
    }

    #[test]
    fn twilios_refusal_is_said_with_its_code() {
        let refused = |status_code: u16, message: &str| TelephonyError::Provider {
            provider: "Twilio".to_owned(),
            status_code,
            message: message.to_owned(),
        };
        let region = refused(
            400,
            r#"{"code":21408,"message":"Permission to send an SMS has not been enabled for this region. ","status":400}"#,
        );
        assert_eq!(
            twilio_refusal(&region, false).as_deref(),
            Some("Twilio could not send this SMS: Permission to send an SMS has not been enabled for this region (Twilio error 21408).")
        );
        assert_eq!(
            failure_words(&region),
            "Permission to send an SMS has not been enabled for this region."
        );
        let voice_only = refused(
            400,
            r#"{"code":21606,"message":"Not a message-capable number"}"#,
        );
        assert!(twilio_refusal(&voice_only, false)
            .is_some_and(|said| said.ends_with("in its Twilio config.")));
        assert_eq!(
            twilio_refusal(&voice_only, true).as_deref(),
            Some("Twilio could not place this call: Not a message-capable number (Twilio error 21606).")
        );
        assert_eq!(
            twilio_refusal(&refused(401, "<html>"), true).as_deref(),
            Some("Twilio could not place this call: HTTP 401.")
        );
        // An outage, and a way there that failed, are not the account's.
        assert_eq!(twilio_refusal(&refused(503, "{}"), false), None);
        let down = TelephonyError::Transport("connection refused".to_owned());
        assert_eq!(twilio_refusal(&down, false), None);
        assert_eq!(
            failure_words(&down),
            "telephony transport error: connection refused"
        );
    }
}
