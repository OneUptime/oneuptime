//! Which of a Twilio configuration's numbers a message or a call goes out from (Node's
//! `TwilioPhoneNumbers` and `TwilioConfigUse`), what is said when there is no account to send
//! through (`TwilioAccount`), and why Twilio refused one, in words the person who set it up can
//! act on (`TwilioSendError`).

use crate::project_messaging::{CannotSend, PaidMessagingChannel};
use crate::voice_sms::{twilio_error_code, twilio_sentence, TelephonyError};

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
    /// The use a stored value says. The API also stores the shorter names of the two.
    pub fn read(stored: Option<&str>) -> Self {
        match stored {
            Some("SMS only" | "SMS") => Self::SmsOnly,
            Some("Calls only" | "Calls") => Self::CallsOnly,
            _ => Self::CallsAndSms,
        }
    }

    /// The use `GLOBAL_TWILIO_USED_FOR` names, whatever its case and what is between its words
    /// (`sms-only`, `SMS only`); `None` when it names none.
    pub(crate) fn named(written: &str) -> Option<Self> {
        let letters: String = written
            .to_lowercase()
            .chars()
            .filter(char::is_ascii_lowercase)
            .collect();
        match letters.as_str() {
            "callsandsms" => Some(Self::CallsAndSms),
            "smsonly" => Some(Self::SmsOnly),
            "callsonly" => Some(Self::CallsOnly),
            _ => None,
        }
    }

    /// The value it is stored as.
    pub const fn stored(self) -> &'static str {
        match self {
            Self::CallsAndSms => "Calls and SMS",
            Self::SmsOnly => "SMS only",
            Self::CallsOnly => "Calls only",
        }
    }

    /// Whether it is for calls, or else for SMS.
    pub const fn is_for(self, calls: bool) -> bool {
        !matches!(
            (self, calls),
            (Self::SmsOnly, true) | (Self::CallsOnly, false)
        )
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

/// The numbers of a list as a configuration keeps it: separated by commas, semicolons or new lines.
pub fn listed_numbers(list: Option<&str>) -> Vec<String> {
    list.unwrap_or_default()
        .split([',', ';', '\n'])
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
    /// Whether it lists the numbers its use needs: one for SMS when it is used for SMS only, else
    /// the one calls go out from. An account without them sends nothing.
    pub fn are_enough(&self) -> bool {
        if self.used_for == TwilioUse::SmsOnly {
            !self.sms.is_empty()
        } else {
            self.primary.is_some()
        }
    }

    /// The numbers its calls, or its SMS, go out from; none when it makes or sends none.
    fn senders(&self, calls: bool) -> Vec<&str> {
        if !self.used_for.is_for(calls) {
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
        Some(match (self.used_for.is_for(calls), calls) {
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

/// Where the server's own account is set.
const SERVER_ACCOUNT_PAGE: &str = "Admin Dashboard > Settings > Call and SMS";

/// Where a project's own accounts are.
const PROJECT_ACCOUNT_PAGE: &str = "Project Settings > Notifications > Notification Channels";

/// A project's own Twilio configuration that a message was not sent through, since it is not used
/// for messages of its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassedOver {
    /// What it is used for.
    pub used_for: TwilioUse,
    /// The one a status page names for its subscribers' messages, and not the project's default.
    pub is_status_pages: bool,
}

/// What is said when no Twilio account is there to send an SMS, or to place a call: what is
/// missing, who can add it and where (`getNoTwilioAccountMessage`). `passed_over` is the project's
/// configuration that the message did not go through.
pub fn no_twilio_account_message(calls: bool, passed_over: Option<PassedOver>) -> String {
    let (channel, needs_it, sends) = if calls {
        (PaidMessagingChannel::Call, "make phone calls", "calls")
    } else {
        (PaidMessagingChannel::Sms, "send SMS", "SMS")
    };
    let Some(config) = passed_over.filter(|config| !config.used_for.is_for(calls)) else {
        return CannotSend::NoAccount.message(channel);
    };
    let whose = if config.is_status_pages {
        "This status page's"
    } else {
        "This project's default"
    };
    let used_for = config.used_for.in_a_sentence();
    let or = if config.is_status_pages {
        format!("use this config for calls and SMS in {PROJECT_ACCOUNT_PAGE}")
    } else {
        let sends_in_the_menu = if calls { "Calls" } else { "SMS" };
        format!(
            "make a config used for {sends} only the project default for {sends} (Set as Project \
             Default for {sends_in_the_menu} in its row's menu), or use this config for calls and \
             SMS, in {PROJECT_ACCOUNT_PAGE}"
        )
    };
    format!(
        "{whose} Twilio config is used for {used_for}, and no other Twilio account is set up to \
         {needs_it}. The OneUptime server's administrator can add one in {SERVER_ACCOUNT_PAGE}, or \
         a Project Owner, a Project Admin or someone with Edit Call and SMS can {or}."
    )
}

/// Twilio's error for an SMS from a number that cannot send one: most often a number that can only
/// make calls.
const FROM_NUMBER_CANNOT_SEND_SMS: i64 = 21606;

/// Why Twilio refused a call, or an SMS, with its code, which its documentation is indexed by. A
/// refusal is the account's setup; `None` for an outage, or a way to Twilio that failed, which
/// the person who set it up cannot act on.
pub fn twilio_refusal(error: &TelephonyError, calls: bool) -> Option<String> {
    let TelephonyError::Provider {
        status_code,
        message: answer,
        ..
    } = error
    else {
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
    let words = twilio_sentence(answer).unwrap_or_else(|| format!("HTTP {status_code}"));
    let code = twilio_error_code(answer);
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
    fn a_list_is_separated_by_commas_semicolons_or_new_lines() {
        assert_eq!(
            listed_numbers(Some(&format!(" {US}; {UK}\r\n{UK_SMS},,\n"))),
            [US, UK, UK_SMS]
        );
        assert!(listed_numbers(Some(" ; ")).is_empty());
        assert!(listed_numbers(None).is_empty());
    }

    #[test]
    fn an_account_needs_the_numbers_of_its_use() {
        let without_primary = |used_for, sms: &str| TwilioNumbers {
            primary: None,
            ..numbers(used_for, sms)
        };
        assert!(without_primary(TwilioUse::SmsOnly, UK_SMS).are_enough());
        assert!(!numbers(TwilioUse::SmsOnly, "").are_enough());
        for used_for in [TwilioUse::CallsAndSms, TwilioUse::CallsOnly] {
            assert!(numbers(used_for, "").are_enough());
            assert!(!without_primary(used_for, UK_SMS).are_enough());
        }
    }

    #[test]
    fn a_use_is_named_in_any_case_and_with_any_hyphens() {
        for (written, used_for) in [
            ("calls-and-sms", TwilioUse::CallsAndSms),
            ("Calls and SMS", TwilioUse::CallsAndSms),
            ("sms-only", TwilioUse::SmsOnly),
            ("SMS_ONLY", TwilioUse::SmsOnly),
            ("SMS only", TwilioUse::SmsOnly),
            ("calls-only", TwilioUse::CallsOnly),
            ("CallsOnly", TwilioUse::CallsOnly),
        ] {
            assert_eq!(TwilioUse::named(written), Some(used_for), "{written}");
            assert_eq!(TwilioUse::read(Some(used_for.stored())), used_for);
        }
        assert_eq!(TwilioUse::read(Some("SMS")), TwilioUse::SmsOnly);
        assert_eq!(TwilioUse::read(Some("Calls")), TwilioUse::CallsOnly);
        for written in ["", "sms", "both", "calls only please"] {
            assert_eq!(TwilioUse::named(written), None, "{written}");
        }
    }

    /// Node's words (`TwilioAccount.ts`).
    #[test]
    fn a_missing_account_is_said_with_who_can_add_it() {
        assert_eq!(
            no_twilio_account_message(false, None),
            "No Twilio account is set up to send SMS. The OneUptime server's administrator can add one in Admin Dashboard > Settings > Call and SMS, or a Project Owner, a Project Admin or someone with Create Call and SMS can add this project's own in Project Settings > Notifications > Notification Channels."
        );
        let passed_over = |used_for, is_status_pages| {
            Some(PassedOver {
                used_for,
                is_status_pages,
            })
        };
        // A configuration used for the message's kind was not passed over for its use.
        assert_eq!(
            no_twilio_account_message(true, passed_over(TwilioUse::CallsOnly, false)),
            no_twilio_account_message(true, None)
        );
        assert_eq!(
            no_twilio_account_message(true, passed_over(TwilioUse::SmsOnly, false)),
            "This project's default Twilio config is used for SMS only, and no other Twilio account is set up to make phone calls. The OneUptime server's administrator can add one in Admin Dashboard > Settings > Call and SMS, or a Project Owner, a Project Admin or someone with Edit Call and SMS can make a config used for calls only the project default for calls (Set as Project Default for Calls in its row's menu), or use this config for calls and SMS, in Project Settings > Notifications > Notification Channels."
        );
        assert_eq!(
            no_twilio_account_message(false, passed_over(TwilioUse::CallsOnly, true)),
            "This status page's Twilio config is used for calls only, and no other Twilio account is set up to send SMS. The OneUptime server's administrator can add one in Admin Dashboard > Settings > Call and SMS, or a Project Owner, a Project Admin or someone with Edit Call and SMS can use this config for calls and SMS in Project Settings > Notifications > Notification Channels."
        );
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
            region.to_string(),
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
        let page = refused(401, "<html>");
        assert_eq!(
            twilio_refusal(&page, true).as_deref(),
            Some("Twilio could not place this call: HTTP 401.")
        );
        // What is no sentence of Twilio's is not repeated.
        assert_eq!(page.to_string(), "Twilio returned HTTP 401.");
        // An outage, and a way there that failed, are not the account's.
        assert_eq!(twilio_refusal(&refused(503, "{}"), false), None);
        let down = TelephonyError::Transport("connection refused".to_owned());
        assert_eq!(twilio_refusal(&down, false), None);
        assert_eq!(down.to_string(), "connection refused");
    }
}
