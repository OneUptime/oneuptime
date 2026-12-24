//! What the settings of the server's own email, SMS, calls and push lack, in the sentences the Admin
//! Dashboard has in every language it speaks (`Types/ServerSending/ServerSetUpProblem.ts`). Each is
//! answered in English, and beside it as words: which sentence it is, and what fills it. Anything
//! else has no words, and is shown as it is: what is wrong with the environment's variables, by
//! their names, and what a provider's settings are refused for.

use serde_json::{json, Value};

/// Nothing is filled in for email.
pub const EMAIL_NOT_SET_UP: &str = "Nothing is set up under Settings > Emails yet.";

/// Nothing takes the server's SMS.
pub const SMS_NOT_SET_UP: &str =
    "No Twilio account or SMS gateway is set up under Settings > Call and SMS.";

/// Nothing takes its calls.
pub const CALL_NOT_SET_UP: &str =
    "No Twilio account or call gateway is set up under Settings > Call and SMS.";

/// A Twilio account that makes no calls.
pub const TWILIO_IS_FOR_SMS_ONLY: &str =
    "This Twilio config is used for SMS only, so it makes no calls.";

/// A Twilio account that sends no SMS.
pub const TWILIO_IS_FOR_CALLS_ONLY: &str =
    "This Twilio config is used for calls only, so it sends no SMS.";

/// A Twilio account without a number for SMS.
pub const TWILIO_HAS_NO_SMS_NUMBER: &str = "This Twilio config has no number to send SMS from.";

/// A Twilio account without a number for calls.
pub const TWILIO_HAS_NO_CALL_NUMBER: &str = "This Twilio config has no number to make calls from.";

/// Pushes are off for the whole server.
pub const PUSH_TURNED_OFF: &str =
    "Push notifications are turned off under Settings > Push Notifications.";

/// The sentences that nothing fills.
const SENTENCES: [&str; 8] = [
    EMAIL_NOT_SET_UP,
    SMS_NOT_SET_UP,
    CALL_NOT_SET_UP,
    TWILIO_IS_FOR_SMS_ONLY,
    TWILIO_IS_FOR_CALLS_ONLY,
    TWILIO_HAS_NO_SMS_NUMBER,
    TWILIO_HAS_NO_CALL_NUMBER,
    PUSH_TURNED_OFF,
];

/// The sentence for a setting of email that is blank.
const EMAIL_SETTING_NOT_SET: &str =
    "{{provider}}: the {{field}} is not set under Settings > Emails.";

/// What email can go out through, as the Emails page names it.
const EMAIL_PROVIDERS: [&str; 7] = [
    "SMTP",
    "Microsoft Graph",
    "SendGrid",
    "Amazon SES",
    "Mailgun",
    "Postmark",
    "Resend",
];

/// Its settings, as the form of that page names them.
const EMAIL_SETTINGS: [&str; 15] = [
    "API Key",
    "From Email",
    "From Name",
    "Host",
    "Port",
    "Username",
    "OAuth Client ID",
    "OAuth Client Secret",
    "OAuth Token URL",
    "OAuth Scope",
    "Access Key ID",
    "Secret Access Key",
    "Server API Token",
    AWS_REGION,
    MAILGUN_DOMAIN,
];

/// The Region Amazon SES sends from.
pub(crate) const AWS_REGION: &str = "Region (an AWS Region code, such as us-east-1)";

/// The domain Mailgun sends from.
pub(crate) const MAILGUN_DOMAIN: &str = "Domain (the sending domain, such as mg.example.com)";

/// `field` of `provider` is blank: one of [`EMAIL_SETTINGS`], of one of [`EMAIL_PROVIDERS`].
pub(crate) fn email_setting_not_set(provider: &str, field: &str) -> String {
    EMAIL_SETTING_NOT_SET
        .replace("{{provider}}", provider)
        .replace("{{field}}", field)
}

/// `problem` as words, which a page says in its reader's language: the sentence, and what fills
/// it. `None` for what is not one of the Admin Dashboard's sentences.
pub fn set_up_problem_words(problem: &str) -> Option<Value> {
    if SENTENCES.contains(&problem) {
        return Some(json!({ "template": problem, "values": {} }));
    }
    let (provider, field) = EMAIL_PROVIDERS
        .iter()
        .flat_map(|provider| EMAIL_SETTINGS.iter().map(move |field| (provider, field)))
        .find(|(provider, field)| email_setting_not_set(provider, field) == problem)?;
    Some(json!({
        "template": EMAIL_SETTING_NOT_SET,
        "values": { "provider": provider, "field": field },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Admin Dashboard's own list is held to the same file, by
    /// `RustServerSetUpProblems.test.ts`. `UPDATE_SET_UP_PROBLEMS_FIXTURE=1` writes it.
    #[test]
    fn the_sentences_are_those_the_admin_dashboard_has() -> Result<(), Box<dyn std::error::Error>> {
        let examples = [
            EMAIL_NOT_SET_UP.to_owned(),
            email_setting_not_set("SendGrid", "API Key"),
            email_setting_not_set("Amazon SES", AWS_REGION),
            email_setting_not_set("Mailgun", MAILGUN_DOMAIN),
            PUSH_TURNED_OFF.to_owned(),
        ]
        .map(|problem| json!({ "words": set_up_problem_words(&problem), "problem": problem }));
        let own = json!({
            "sentences": SENTENCES,
            "emailSettingNotSet": EMAIL_SETTING_NOT_SET,
            "emailProviders": EMAIL_PROVIDERS,
            "emailSettings": EMAIL_SETTINGS,
            "examples": examples,
        });
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/set_up_problems.json"
        );
        if std::env::var("UPDATE_SET_UP_PROBLEMS_FIXTURE").as_deref() == Ok("1") {
            std::fs::write(path, serde_json::to_string_pretty(&own)? + "\n")?;
        }
        let kept: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        assert_eq!(own, kept, "the sentences are:\n{own:#}");
        Ok(())
    }

    #[test]
    fn what_the_admin_dashboard_has_no_sentence_for_has_no_words() {
        for problem in [
            "The email settings set by environment variables cannot send: \
             GLOBAL_EMAIL_FROM_EMAIL is not set: every email needs the address it comes from.",
            "Telnyx: API Key is required.",
            "Acme Mail: the API Key is not set under Settings > Emails.",
            "SendGrid: the Color is not set under Settings > Emails.",
            "",
        ] {
            assert_eq!(set_up_problem_words(problem), None, "{problem}");
        }
    }
}
