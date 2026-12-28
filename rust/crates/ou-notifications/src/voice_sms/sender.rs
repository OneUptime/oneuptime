//! What one SMS, or one call, goes out through: decided once, before the message is logged.

use super::{
    get_call_voice, settings_problem, AlternativeProviderConfig, ProviderOwner, ProviderSettings,
    TelephonyProviderKind, TwilioClient,
};
use crate::router::alt_callbacks::{
    project_call_sms_config_to_alternative_config, provider_kind_db_name, provider_kind_of,
};
use crate::router::stores::ProjectCallSmsConfigRecord;
use crate::twilio_numbers::{listed_numbers, TwilioNumbers, TwilioUse};

/// A Twilio account with the numbers its use needs.
#[derive(Clone, PartialEq, Eq)]
pub struct TwilioAccount {
    pub owner: ProviderOwner,
    pub account_sid: String,
    pub auth_token: String,
    pub numbers: TwilioNumbers,
    /// The voice its calls speak with; none for the one Twilio itself speaks with.
    pub call_voice: Option<String>,
}

impl std::fmt::Debug for TwilioAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TwilioAccount")
            .field("owner", &self.owner)
            .field("account_sid", &self.account_sid)
            .field("numbers", &self.numbers)
            .finish_non_exhaustive()
    }
}

impl TwilioAccount {
    /// The account for one message to `to`, from the number such a message goes out from. None
    /// when the account is not used for such messages.
    pub fn sender(&self, to: &str, is_call: bool) -> Option<TwilioSender> {
        let from = self.numbers.sender_for(to, is_call)?.to_owned();
        Some(TwilioSender {
            account: self.clone(),
            from,
        })
    }
}

/// A Twilio account, for one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TwilioSender {
    pub account: TwilioAccount,
    /// The number the message goes out from.
    pub from: String,
}

impl TwilioSender {
    /// What asks Twilio, or in a test the server at `instead`.
    pub fn client(&self, instead: Option<String>) -> TwilioClient {
        TwilioClient::new(
            self.account.account_sid.clone(),
            self.account.auth_token.clone(),
            self.from.clone(),
            instead,
        )
    }
}

/// What one message goes out through.
#[derive(Debug, Clone)]
pub enum Sender {
    Twilio(Box<TwilioSender>),
    /// Another provider, or an SMS and call gateway.
    Other(Box<AlternativeProviderConfig>),
}

impl Sender {
    /// Whose account it is.
    pub fn owner(&self) -> &ProviderOwner {
        match self {
            Self::Twilio(sender) => &sender.account.owner,
            Self::Other(config) => &config.owner,
        }
    }

    /// Whether it is a project's own, and not the server's.
    pub fn is_projects(&self) -> bool {
        *self.owner() != ProviderOwner::Server
    }

    /// The provider's name in the message's log.
    pub fn provider_name(&self) -> &'static str {
        provider_kind_db_name(match self {
            Self::Twilio(_) => TelephonyProviderKind::Twilio,
            Self::Other(config) => config.kind,
        })
    }

    /// The number a message to `to` goes out from, as far as it is known before it is sent.
    pub fn from_number(&self, to: &str, is_call: bool) -> Option<String> {
        match self {
            Self::Twilio(sender) => Some(sender.from.clone()),
            Self::Other(config) => config.sender_for_log(to, is_call),
        }
    }
}

impl ProjectCallSmsConfigRecord {
    /// Whose settings they are.
    pub(crate) fn owner(&self) -> ProviderOwner {
        ProviderOwner::Project {
            project_id: self.project_id.clone(),
            config_id: (!self.id.is_empty()).then(|| self.id.clone()),
        }
    }

    /// The numbers of a Twilio configuration, and what it is used for.
    pub fn numbers(&self) -> TwilioNumbers {
        let filled = |text: &Option<String>| {
            let text = text.as_deref().unwrap_or_default().trim();
            (!text.is_empty()).then(|| text.to_owned())
        };
        TwilioNumbers {
            used_for: TwilioUse::read(self.used_for.as_deref()),
            primary: filled(&self.twilio_primary_phone_number),
            secondary: listed_numbers(self.twilio_secondary_phone_numbers.as_deref()),
            sms: listed_numbers(self.twilio_sms_phone_numbers.as_deref()),
        }
    }

    /// The Twilio account the configuration is. An error says what it lacks.
    pub(crate) fn twilio_account(&self) -> Result<TwilioAccount, String> {
        let lacks = |what: &str| format!("Project Call and SMS Config {what}");
        let filled = |text: &Option<String>| text.clone().filter(|text| !text.trim().is_empty());
        let numbers = self.numbers();
        let account_sid = filled(&self.twilio_account_sid)
            .ok_or_else(|| lacks("twilio account SID is not set"))?;
        if numbers.used_for != TwilioUse::SmsOnly && numbers.primary.is_none() {
            return Err(lacks("twilio phone number is not set"));
        }
        let auth_token =
            filled(&self.twilio_auth_token).ok_or_else(|| lacks("twilio auth token is not set"))?;
        if !numbers.are_enough() {
            return Err(lacks("is used for SMS only and has no SMS phone numbers"));
        }
        let voice = get_call_voice(self.twilio_call_voice.as_deref());
        Ok(TwilioAccount {
            owner: self.owner(),
            account_sid,
            auth_token,
            numbers,
            call_voice: voice.map(|voice| voice.value.to_owned()),
        })
    }

    /// What an SMS to `to`, or a call, goes out through on the project's own account. None when
    /// the configuration is not used for such messages: they go out on the server's account then.
    /// An error says what it lacks.
    pub fn sender(&self, to: &str, is_call: bool) -> Result<Option<Sender>, String> {
        let kind = provider_kind_of(self);
        let used_for = TwilioUse::read(self.used_for.as_deref());
        if !kind.can(is_call) || !used_for.is_for(is_call) {
            return Ok(None);
        }
        if kind != TelephonyProviderKind::Twilio {
            let saved = ProviderSettings::of(self);
            if let Some(problem) = settings_problem(kind, &saved, true, is_call) {
                return Err(problem);
            }
            let config = project_call_sms_config_to_alternative_config(self);
            return Ok(config.map(|config| Sender::Other(Box::new(config))));
        }
        let sender = self.twilio_account()?.sender(to, is_call);
        Ok(sender.map(|sender| Sender::Twilio(Box::new(sender))))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const US: &str = "+14155550100";
    const UK: &str = "+447700900123";

    fn twilio(used_for: &str) -> ProjectCallSmsConfigRecord {
        ProjectCallSmsConfigRecord {
            id: "config-1".to_owned(),
            project_id: "project-1".to_owned(),
            provider_type: Some("Twilio".to_owned()),
            used_for: Some(used_for.to_owned()),
            twilio_account_sid: Some("AC1".to_owned()),
            twilio_auth_token: Some("token-1".to_owned()),
            twilio_primary_phone_number: Some(US.to_owned()),
            twilio_secondary_phone_numbers: Some(format!("{UK};+4915112345678")),
            ..ProjectCallSmsConfigRecord::default()
        }
    }

    fn from(config: &ProjectCallSmsConfigRecord, is_call: bool) -> Result<Option<String>, String> {
        let to = "+447911123456";
        let sender = config.sender(to, is_call)?;
        Ok(sender.and_then(|sender| sender.from_number(to, is_call)))
    }

    #[test]
    fn a_project_s_account_sends_from_the_number_in_the_recipient_s_country() {
        let both = twilio("Calls and SMS");
        assert_eq!(from(&both, true), Ok(Some(UK.to_owned())));
        assert_eq!(from(&both, false), Ok(Some(UK.to_owned())));
        // SMS go out from the numbers listed for them alone.
        let listed = ProjectCallSmsConfigRecord {
            twilio_sms_phone_numbers: Some(format!("{US}\n+4915112345679")),
            ..both
        };
        assert_eq!(from(&listed, false), Ok(Some(US.to_owned())));
        assert_eq!(from(&listed, true), Ok(Some(UK.to_owned())));
    }

    #[test]
    fn a_project_s_account_is_passed_over_for_what_it_is_not_used_for() {
        let sms_only = ProjectCallSmsConfigRecord {
            twilio_primary_phone_number: None,
            twilio_sms_phone_numbers: Some(US.to_owned()),
            ..twilio("SMS only")
        };
        assert_eq!(from(&sms_only, false), Ok(Some(US.to_owned())));
        assert_eq!(from(&sms_only, true), Ok(None));
        assert_eq!(from(&twilio("Calls only"), false), Ok(None));
        // A provider of SMS alone, for calls.
        let pager = ProjectCallSmsConfigRecord {
            provider_type: Some("SNPP".to_owned()),
            ..ProjectCallSmsConfigRecord::default()
        };
        assert_eq!(from(&pager, true), Ok(None));
    }

    #[test]
    fn a_project_s_account_says_what_it_lacks() {
        let whole = twilio("Calls and SMS");
        for (config, lacks) in [
            (
                ProjectCallSmsConfigRecord {
                    twilio_account_sid: None,
                    ..whole.clone()
                },
                "twilio account SID is not set",
            ),
            (
                ProjectCallSmsConfigRecord {
                    twilio_auth_token: Some(" ".to_owned()),
                    ..whole.clone()
                },
                "twilio auth token is not set",
            ),
            (
                ProjectCallSmsConfigRecord {
                    twilio_primary_phone_number: None,
                    twilio_sms_phone_numbers: Some(US.to_owned()),
                    ..whole
                },
                "twilio phone number is not set",
            ),
            (
                twilio("SMS only"),
                "is used for SMS only and has no SMS phone numbers",
            ),
        ] {
            let expected = format!("Project Call and SMS Config {lacks}");
            assert_eq!(from(&config, false), Err(expected));
        }
        let telnyx = ProjectCallSmsConfigRecord {
            provider_type: Some("Telnyx".to_owned()),
            provider_config: Some(json!({ "fromNumber": US })),
            ..ProjectCallSmsConfigRecord::default()
        };
        assert_eq!(
            from(&telnyx, false),
            Err("Telnyx: API Key is required.".to_owned())
        );
    }

    /// A voice OneUptime does not offer is none, and no account is written with its token.
    #[test]
    fn a_call_speaks_with_a_voice_that_is_offered() -> Result<(), String> {
        for (saved, spoken) in [
            ("Polly.Joanna-Neural", Some("Polly.Joanna-Neural")),
            ("Polly.Somebody", None),
        ] {
            let config = ProjectCallSmsConfigRecord {
                twilio_call_voice: Some(saved.to_owned()),
                ..twilio("Calls and SMS")
            };
            let Some(Sender::Twilio(sender)) = config.sender(US, true)? else {
                return Err("no Twilio account".to_owned());
            };
            assert_eq!(sender.account.call_voice.as_deref(), spoken);
            assert_eq!(sender.account.owner, config.owner());
            let written = format!("{sender:?}");
            assert!(!written.contains("token-1"), "{written}");
        }
        Ok(())
    }
}
