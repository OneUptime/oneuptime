//! The server's own Twilio account as the `GLOBAL_TWILIO_` environment variables describe it.
//! Once `GLOBAL_TWILIO_ACCOUNT_SID` is set they are the whole account: one that is left out is
//! empty, and never the value that was saved. While something is wrong with them nothing is sent,
//! and what is wrong is said by the variable's name, never with the auth token.

use ou_config::EnvSource;
use ou_db_pg::typed_values::{phone, refused_value};
use serde_json::{json, Value};

use crate::email_settings::listed;
use crate::twilio_numbers::{listed_numbers, TwilioNumbers, TwilioUse};
use crate::voice_sms::{ProviderOwner, TwilioAccount};

pub(super) const ACCOUNT_SID: &str = "GLOBAL_TWILIO_ACCOUNT_SID";
const AUTH_TOKEN: &str = "GLOBAL_TWILIO_AUTH_TOKEN";
const USED_FOR: &str = "GLOBAL_TWILIO_USED_FOR";
const PRIMARY_PHONE_NUMBER: &str = "GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER";
const SECONDARY_PHONE_NUMBERS: &str = "GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS";
const SMS_PHONE_NUMBERS: &str = "GLOBAL_TWILIO_SMS_PHONE_NUMBERS";

/// What comes before what is wrong with the variables.
pub(super) const CANNOT_SEND: &str = "The Twilio account set by environment variables cannot send:";

/// What the variables say, once `GLOBAL_TWILIO_ACCOUNT_SID` is set.
struct Variables {
    account_sid: String,
    auth_token: Option<String>,
    /// None for one that is none of the three.
    used_for: Option<TwilioUse>,
    /// None for one that is not set, or is no phone number.
    primary: Option<String>,
    secondary: Vec<String>,
    sms: Vec<String>,
    /// What is wrong with them, each in a sentence.
    problems: Vec<String>,
}

/// The numbers `written` in `variable`, each as a phone number is kept.
fn numbers(variable: &str, written: Option<&str>, problems: &mut Vec<String>) -> Vec<String> {
    let read: Result<Vec<String>, String> = listed_numbers(written)
        .into_iter()
        .map(|number| phone(&number).map_err(|_| number))
        .collect();
    read.unwrap_or_else(|number| {
        problems.push(format!(
            "{variable}: \"{}\" is not a phone number. Write each number with its country code \
             and separate them with commas, like +14155550123, +447700900123.",
            refused_value(&number)
        ));
        Vec::new()
    })
}

/// The variables: `None` while `GLOBAL_TWILIO_ACCOUNT_SID` is not set.
fn variables(env: &EnvSource) -> Option<Variables> {
    let account_sid = env.get_non_empty(ACCOUNT_SID)?;
    let mut problems = Vec::new();
    let auth_token = env.get_non_empty(AUTH_TOKEN);
    if auth_token.is_none() {
        problems.push(format!(
            "{AUTH_TOKEN} is not set: Twilio refuses the account without its auth token."
        ));
    }
    let used_for = match env.get_non_empty(USED_FOR) {
        None => Some(TwilioUse::CallsAndSms),
        Some(written) => {
            let named = TwilioUse::named(&written);
            if named.is_none() {
                problems.push(format!(
                    "{USED_FOR} must be calls-and-sms, sms-only or calls-only, not \"{}\".",
                    refused_value(&written)
                ));
            }
            named
        }
    };
    let written_primary = env.get_non_empty(PRIMARY_PHONE_NUMBER);
    let primary = written_primary.as_deref().and_then(|written| {
        phone(written)
            .map_err(|_| {
                problems.push(format!(
                    "{PRIMARY_PHONE_NUMBER}: \"{}\" is not a phone number. Write it with its \
                     country code, like +14155550100.",
                    refused_value(written)
                ));
            })
            .ok()
    });
    let secondary = env.get_non_empty(SECONDARY_PHONE_NUMBERS);
    let secondary = numbers(SECONDARY_PHONE_NUMBERS, secondary.as_deref(), &mut problems);
    let written_sms = env.get_non_empty(SMS_PHONE_NUMBERS);
    let sms = numbers(SMS_PHONE_NUMBERS, written_sms.as_deref(), &mut problems);
    match used_for {
        Some(TwilioUse::SmsOnly) if listed_numbers(written_sms.as_deref()).is_empty() => {
            problems.push(format!(
                "{SMS_PHONE_NUMBERS} is not set: an account used for SMS only sends every SMS \
                 from one of them."
            ));
        }
        Some(TwilioUse::CallsAndSms | TwilioUse::CallsOnly) if written_primary.is_none() => {
            problems.push(format!(
                "{PRIMARY_PHONE_NUMBER} is not set: calls go out from it."
            ));
        }
        _ => {}
    }
    Some(Variables {
        account_sid,
        auth_token,
        used_for,
        primary,
        secondary,
        sms,
        problems,
    })
}

/// The account of the variables, without the voice of its calls: `None` while
/// `GLOBAL_TWILIO_ACCOUNT_SID` is not set, and what is wrong with them otherwise.
pub(super) fn read(env: &EnvSource) -> Option<Result<TwilioAccount, String>> {
    let read = variables(env)?;
    Some(match (read.auth_token, read.used_for) {
        (Some(auth_token), Some(used_for)) if read.problems.is_empty() => Ok(TwilioAccount {
            owner: ProviderOwner::Server,
            account_sid: read.account_sid,
            auth_token,
            numbers: TwilioNumbers {
                used_for,
                primary: read.primary,
                secondary: read.secondary,
                sms: read.sms,
            },
            call_voice: None,
        }),
        _ => Err(read.problems.join(" ")),
    })
}

/// What the server's log says of the variables as it starts: what is wrong with them, or that
/// nothing reads them.
pub(super) fn warning(env: &EnvSource) -> Option<String> {
    match read(env) {
        Some(Ok(_)) => None,
        Some(Err(problems)) => Some(format!("{CANNOT_SEND} {problems}")),
        None => set_but_unread(env),
    }
}

/// What the Admin Dashboard is told of the variables, in place of the saved account
/// (`ServerTwilioEnvironmentAnswer`): the account they set - of its auth token, only whether
/// there is one - and what is wrong with them.
pub fn server_twilio_environment_answer(env: &EnvSource) -> Value {
    let Some(read) = variables(env) else {
        return json!({
            "isSetByEnvironment": false,
            "usedFor": null,
            "accountSid": null,
            "hasAuthToken": false,
            "primaryPhoneNumber": null,
            "secondaryPhoneNumbers": null,
            "smsPhoneNumbers": null,
            "problems": set_but_unread(env).into_iter().collect::<Vec<_>>(),
        });
    };
    json!({
        "isSetByEnvironment": true,
        "usedFor": read.used_for.unwrap_or_default().stored(),
        "accountSid": read.account_sid,
        "hasAuthToken": read.auth_token.is_some(),
        "primaryPhoneNumber": read.primary,
        "secondaryPhoneNumbers": env.get_non_empty(SECONDARY_PHONE_NUMBERS),
        "smsPhoneNumbers": env.get_non_empty(SMS_PHONE_NUMBERS),
        "problems": read.problems,
    })
}

/// What is said of variables that are set without the one that turns them on; nothing when none
/// is.
fn set_but_unread(env: &EnvSource) -> Option<String> {
    let set: Vec<&str> = [
        AUTH_TOKEN,
        USED_FOR,
        PRIMARY_PHONE_NUMBER,
        SECONDARY_PHONE_NUMBERS,
        SMS_PHONE_NUMBERS,
    ]
    .into_iter()
    .filter(|variable| env.get_non_empty(variable).is_some())
    .collect();
    let (are, them) = match set.len() {
        0 => return None,
        1 => ("is", "it"),
        _ => ("are", "them"),
    };
    Some(format!(
        "{} {are} set, but {ACCOUNT_SID} is not, so nothing reads {them}: the Twilio account saved \
         in the Admin Dashboard is used. Set {ACCOUNT_SID} too, or remove {them}.",
        listed(&set)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(variables: &[(&str, &str)]) -> Option<Result<TwilioAccount, String>> {
        read(&EnvSource::from_pairs(variables.iter().copied()))
    }

    #[test]
    fn the_variables_are_the_account_once_its_sid_is_set() -> Result<(), String> {
        assert_eq!(read_all(&[]), None);
        assert_eq!(read_all(&[(ACCOUNT_SID, " "), (AUTH_TOKEN, "token")]), None);
        let account = |used_for: &str, primary: &str, sms: &str| {
            read_all(&[
                (ACCOUNT_SID, " AC1\n"),
                (AUTH_TOKEN, "token\n"),
                (USED_FOR, used_for),
                (PRIMARY_PHONE_NUMBER, primary),
                (SECONDARY_PHONE_NUMBERS, "+44 7700 900123;+4915112345678"),
                (SMS_PHONE_NUMBERS, sms),
            ])
        };
        for (used_for, primary, sms, expected) in [
            ("", "+14155550100", "", TwilioUse::CallsAndSms),
            ("calls-and-sms", "+14155550100", "", TwilioUse::CallsAndSms),
            ("sms-only", "", "+14155550123", TwilioUse::SmsOnly),
            ("calls-only", "+14155550100", "", TwilioUse::CallsOnly),
        ] {
            let read = account(used_for, primary, sms).ok_or("they are set")??;
            assert_eq!(
                (read.account_sid.as_str(), read.auth_token.as_str()),
                ("AC1", "token")
            );
            assert_eq!(read.numbers.used_for, expected);
            assert_eq!(read.numbers.secondary, ["+447700900123", "+4915112345678"]);
            assert!(read.numbers.are_enough());
        }
        Ok(())
    }

    /// All of it at once, in the variables' order, and never with the auth token.
    #[test]
    fn what_is_wrong_with_the_variables_is_said_by_their_names() {
        let wrong = |variables: &[(&str, &str)]| match read_all(variables) {
            Some(Err(problems)) => problems,
            other => format!("nothing is wrong: {other:?}"),
        };
        assert_eq!(
            wrong(&[(ACCOUNT_SID, "AC1")]),
            "GLOBAL_TWILIO_AUTH_TOKEN is not set: Twilio refuses the account without its auth token. GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER is not set: calls go out from it."
        );
        let long = "9".repeat(90);
        assert_eq!(
            wrong(&[
                (ACCOUNT_SID, "AC1"),
                (AUTH_TOKEN, "token"),
                (USED_FOR, "both"),
                (PRIMARY_PHONE_NUMBER, "12"),
                (SECONDARY_PHONE_NUMBERS, "+447700900123, home"),
                (SMS_PHONE_NUMBERS, &long),
            ]),
            format!(
                "GLOBAL_TWILIO_USED_FOR must be calls-and-sms, sms-only or calls-only, not \"both\". GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER: \"12\" is not a phone number. Write it with its country code, like +14155550100. GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS: \"home\" is not a phone number. Write each number with its country code and separate them with commas, like +14155550123, +447700900123. GLOBAL_TWILIO_SMS_PHONE_NUMBERS: \"{}…\" is not a phone number. Write each number with its country code and separate them with commas, like +14155550123, +447700900123.",
                &long[..80]
            )
        );
        assert_eq!(
            wrong(&[
                (ACCOUNT_SID, "AC1"),
                (AUTH_TOKEN, "token"),
                (USED_FOR, "SMS only"),
                (PRIMARY_PHONE_NUMBER, "+14155550100"),
            ]),
            "GLOBAL_TWILIO_SMS_PHONE_NUMBERS is not set: an account used for SMS only sends every SMS from one of them."
        );
    }
}
