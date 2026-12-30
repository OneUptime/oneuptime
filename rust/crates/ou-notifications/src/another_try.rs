//! Whether a message that was not sent is worth another try.
//!
//! It is not when it was refused for what it is, for whom it is or for who sends it: the same
//! message would be refused again. Everything else passes: a provider that is busy, fails itself
//! or is not reached, and something of OneUptime's own that could not be read. What nobody can
//! tell apart passes too, since a message that comes twice is better than one that never comes.

use std::fmt::Display;

use ou_db_pg::DbError;

use crate::email::EmailError;
use crate::email_service::EmailSendError;
use crate::messaging_push::{is_whatsapp_not_now_code, MessagingError, SignedWebhookDelivery};
use crate::slack::SlackError;
use crate::teams::TeamsError;
use crate::tries::Failure;
use crate::voice_sms::{twilio_error_code, TelephonyError};
use crate::webhook_target::RefusedTarget;

/// When a message that was not sent is sent again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnotherTry {
    /// Never: it would be refused again.
    Never,
    /// Soon: nobody has taken it.
    Soon,
    /// Less and less often: it went out and nobody answered, so it may have arrived.
    Seldom,
}

impl AnotherTry {
    /// After an answer with the HTTP status `status`.
    pub const fn after_status(status: u16) -> Self {
        match Failure::of_status(status) {
            Some(failure) => Self::after(failure),
            None => Self::Never,
        }
    }

    /// After the last of the tries at once ([`WayOut`](crate::tries::WayOut)) ended with
    /// `failure`.
    pub const fn after(failure: Failure) -> Self {
        match failure {
            Failure::NotTaken | Failure::Failed => Self::Soon,
            // It may have been taken.
            Failure::TimedOut | Failure::Unanswered => Self::Seldom,
        }
    }

    /// Soon when what failed `passes`.
    pub const fn soon_if(passes: bool) -> Self {
        if passes {
            Self::Soon
        } else {
            Self::Never
        }
    }

    /// Whether there is one.
    pub const fn is_due(self) -> bool {
        !matches!(self, Self::Never)
    }
}

/// What the line of a message says when the database did not answer what it is sent with. The
/// database's own words are for the server's log: whoever reads the line can do nothing with them.
pub const DATABASE_NOT_READ: &str = "OneUptime could not read its database.";

/// Why a message was not sent, and when it is sent again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotSent {
    pub why: String,
    pub another_try: AnotherTry,
}

impl NotSent {
    /// It was refused, and would be again.
    pub fn for_good(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            another_try: AnotherTry::Never,
        }
    }

    /// Nobody took it, for a reason that passes.
    pub fn for_now(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            another_try: AnotherTry::Soon,
        }
    }

    /// The database did not answer `what` it is sent with, for the `error` the server's log says.
    pub fn without(what: &str, error: &impl Display) -> Self {
        tracing::error!(%error, "A message was not sent, for {what} could not be read");
        Self::for_now(DATABASE_NOT_READ)
    }
}

impl From<MessagingError> for NotSent {
    fn from(error: MessagingError) -> Self {
        Self {
            why: error.to_string(),
            another_try: error.another_try(),
        }
    }
}

impl From<EmailSendError> for NotSent {
    fn from(error: EmailSendError) -> Self {
        Self {
            why: error.to_string(),
            another_try: error.another_try(),
        }
    }
}

impl From<SlackError> for NotSent {
    fn from(error: SlackError) -> Self {
        Self {
            why: error.to_string(),
            another_try: error.another_try(),
        }
    }
}

impl From<TeamsError> for NotSent {
    fn from(error: TeamsError) -> Self {
        Self {
            why: error.to_string(),
            another_try: error.another_try(),
        }
    }
}

impl From<RefusedTarget> for NotSent {
    fn from(refused: RefusedTarget) -> Self {
        Self {
            another_try: refused.another_try(),
            why: refused.words,
        }
    }
}

/// Whether a read or write that failed with `error` may work another time.
pub const fn database_failure_passes(error: &DbError) -> bool {
    matches!(
        error,
        DbError::Database(_)
            | DbError::ServiceUnavailable(_)
            | DbError::QueryTimeout(_)
            | DbError::TooManyRequests(_)
    )
}

/// Twilio's code for a sending number that has too many messages waiting.
const TWILIO_QUEUE_IS_FULL: i64 = 21_611;

impl TelephonyError {
    /// Whether the SMS or the call is worth another try.
    pub fn another_try(&self) -> AnotherTry {
        let Self::Provider {
            provider,
            status_code,
            message,
        } = self
        else {
            return match self {
                Self::NotReached(_) => AnotherTry::Soon,
                Self::Transport(_) => AnotherTry::Seldom,
                Self::Validation(_) | Self::Provider { .. } => AnotherTry::Never,
            };
        };
        match provider.as_str() {
            // The codes of SNPP (RFC 1861): 4xx are transient gateway/busy conditions, 554 a
            // failure of its own, and 502 stands for an answer that is none.
            "Snpp" => AnotherTry::soon_if(
                (400..=499).contains(status_code) || matches!(status_code, 502 | 554),
            ),
            "Twilio" if twilio_error_code(message) == Some(TWILIO_QUEUE_IS_FULL) => {
                AnotherTry::Soon
            }
            _ => AnotherTry::after_status(*status_code),
        }
    }
}

impl MessagingError {
    /// Whether the push, the WhatsApp or Telegram message or the webhook is worth another try.
    pub fn another_try(&self) -> AnotherTry {
        match self {
            Self::Validation(_) | Self::SsrfBlocked(_) | Self::Crypto(_) => AnotherTry::Never,
            Self::Provider { provider, code, .. }
                if provider == "WhatsApp" && code.is_some_and(is_whatsapp_not_now_code) =>
            {
                AnotherTry::Soon
            }
            Self::Provider { status_code, .. } => AnotherTry::after_status(*status_code),
            Self::NotReached(_) => AnotherTry::Soon,
            Self::Transport(_) => AnotherTry::Seldom,
        }
    }
}

impl SignedWebhookDelivery {
    /// Whether the webhook is worth another try.
    pub fn another_try(&self) -> AnotherTry {
        if self.delivered {
            return AnotherTry::Never;
        }
        self.status_code
            .map_or(AnotherTry::Seldom, AnotherTry::after_status)
    }
}

/// The codes Slack refuses a call with while it is busy, or fails itself.
const SLACK_PASSING_CODES: [&str; 8] = [
    "ratelimited",
    "rate_limited",
    "message_limit_exceeded",
    "service_unavailable",
    "internal_error",
    "fatal_error",
    "request_timeout",
    "team_added_to_org",
];

impl SlackError {
    /// Whether the message is worth another try.
    pub fn another_try(&self) -> AnotherTry {
        match self {
            Self::Validation(_) => AnotherTry::Never,
            Self::Transport(_) => AnotherTry::Seldom,
            Self::Api { code, .. } => {
                // An answer that is not Slack's own is named by its status: "HTTP 503".
                let status = code.strip_prefix("HTTP ").and_then(|it| it.parse().ok());
                status.map_or(
                    AnotherTry::soon_if(SLACK_PASSING_CODES.contains(&code.as_str())),
                    AnotherTry::after_status,
                )
            }
        }
    }
}

impl TeamsError {
    /// Whether the message is worth another try.
    pub const fn another_try(&self) -> AnotherTry {
        match self {
            Self::InvalidCloud(_)
            | Self::NoApp
            | Self::UntrustedServiceUrl(_)
            | Self::UntrustedWebhookUrl(_)
            | Self::UntrustedGraphNextLink(_)
            | Self::InvalidBotToken(_)
            | Self::TokenExchange(_) => AnotherTry::Never,
            Self::SignInNotAnswered(_) | Self::SignInNotReached(_) => AnotherTry::Soon,
            Self::Api { status_code, .. } => AnotherTry::after_status(*status_code),
            Self::Transport(_) => AnotherTry::Seldom,
        }
    }
}

impl EmailError {
    /// Whether the email is worth another try.
    pub const fn another_try(&self) -> AnotherTry {
        match self {
            Self::Template(_) | Self::Validation(_) | Self::OAuth(_) => AnotherTry::Never,
            Self::SignInNotAnswered(_) | Self::Transport(_) => AnotherTry::Soon,
            Self::Unanswered(_) => AnotherTry::Seldom,
            // The service's API was not reached, or did not answer.
            Self::Provider {
                status_code: None,
                is_retryable: true,
                ..
            } => AnotherTry::Seldom,
            Self::Provider { is_retryable, .. } => AnotherTry::soon_if(*is_retryable),
            // 4xx is "not now"; from 500 on the server refuses the email, its sender or its reader.
            Self::Smtp { response_code, .. } => {
                AnotherTry::soon_if(!matches!(response_code, Some(500..)))
            }
        }
    }
}

impl EmailSendError {
    /// Whether the email is worth another try.
    pub const fn another_try(&self) -> AnotherTry {
        match self {
            Self::BadData(_) | Self::Render(_) | Self::Failed(_) | Self::ProjectBlocked(_) => {
                AnotherTry::Never
            }
            Self::NotNow(_) => AnotherTry::Soon,
            Self::Mail(error) => error.another_try(),
            Self::Store(error) => AnotherTry::soon_if(database_failure_passes(error)),
        }
    }
}

impl RefusedTarget {
    /// Whether what was to go to this address is worth another try.
    pub const fn another_try(&self) -> AnotherTry {
        AnotherTry::soon_if(self.may_pass)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AnotherTry::{Never, Seldom, Soon};

    /// The statuses a provider answers with, and whether the same message is sent again.
    const STATUSES: [(u16, AnotherTry); 12] = [
        (200, Never),
        (400, Never),
        (401, Never),
        (403, Never),
        (404, Never),
        (408, Soon),
        (413, Never),
        (429, Soon),
        (500, Soon),
        (502, Soon),
        (503, Soon),
        (504, Seldom),
    ];

    #[test]
    fn a_provider_that_is_busy_or_fails_is_asked_again_and_one_that_refuses_is_not() {
        for (status_code, expected) in STATUSES {
            let message = String::from("said");
            for provider in ["Twilio", "Telnyx", "AwsEndUserMessaging"] {
                let refused = TelephonyError::Provider {
                    provider: provider.to_owned(),
                    status_code,
                    message: message.clone(),
                };
                assert_eq!(refused.another_try(), expected, "{provider} {status_code}");
            }
            let refused = MessagingError::Provider {
                provider: "WhatsApp".to_owned(),
                status_code,
                tries: 1,
                message: message.clone(),
                code: None,
            };
            assert_eq!(refused.another_try(), expected, "WhatsApp {status_code}");
            let refused = SlackError::Api {
                code: format!("HTTP {status_code}"),
                message: message.clone(),
            };
            assert_eq!(refused.another_try(), expected, "Slack {status_code}");
            let refused = TeamsError::Api {
                status_code,
                code: None,
                message: message.clone(),
            };
            assert_eq!(refused.another_try(), expected, "Teams {status_code}");
            let webhook = SignedWebhookDelivery {
                delivered: false,
                status_code: Some(status_code),
                attempts: 3,
                error: None,
                response_body: None,
            };
            assert_eq!(webhook.another_try(), expected, "a webhook {status_code}");
        }
    }

    /// Meta says by its code that it is busy, whatever the status.
    #[test]
    fn a_whatsapp_message_that_came_too_fast_is_sent_again_and_one_that_is_wrong_is_not() {
        for (code, expected) in [(130_429, Soon), (131_056, Soon), (132_001, Never)] {
            let refused = MessagingError::Provider {
                provider: "WhatsApp".to_owned(),
                status_code: 400,
                tries: 3,
                message: String::new(),
                code: Some(code),
            };
            assert_eq!(refused.another_try(), expected, "{code}");
        }
    }

    /// Nobody took it, or nobody knows: the first is sent again sooner.
    #[test]
    fn what_did_not_go_out_is_sent_again_before_what_may_have_arrived() {
        let why = String::from("why");
        for (another_try, expected) in [
            (TelephonyError::NotReached(why.clone()).another_try(), Soon),
            (TelephonyError::Transport(why.clone()).another_try(), Seldom),
            (TelephonyError::Validation(why.clone()).another_try(), Never),
            (MessagingError::NotReached(why.clone()).another_try(), Soon),
            (MessagingError::Transport(why.clone()).another_try(), Seldom),
            (MessagingError::Validation(why.clone()).another_try(), Never),
            (
                MessagingError::SsrfBlocked(why.clone()).another_try(),
                Never,
            ),
            (SlackError::Transport(why.clone()).another_try(), Seldom),
            (SlackError::Validation(why.clone()).another_try(), Never),
            (TeamsError::Transport(why.clone()).another_try(), Seldom),
            (
                TeamsError::SignInNotAnswered(why.clone()).another_try(),
                Soon,
            ),
            (
                TeamsError::SignInNotReached(why.clone()).another_try(),
                Soon,
            ),
            (TeamsError::TokenExchange(why.clone()).another_try(), Never),
            (TeamsError::NoApp.another_try(), Never),
            (EmailError::Transport(why.clone()).another_try(), Soon),
            (EmailError::Unanswered(why.clone()).another_try(), Seldom),
            (
                EmailError::SignInNotAnswered(why.clone()).another_try(),
                Soon,
            ),
            (EmailError::OAuth(why.clone()).another_try(), Never),
            (EmailSendError::NotNow(why.clone()).another_try(), Soon),
            (EmailSendError::BadData(why.clone()).another_try(), Never),
            (
                EmailSendError::ProjectBlocked(why.clone()).another_try(),
                Never,
            ),
            (
                EmailSendError::Store(DbError::Database(why.clone())).another_try(),
                Soon,
            ),
            (
                EmailSendError::Store(DbError::BadData(why.clone())).another_try(),
                Never,
            ),
        ] {
            assert_eq!(another_try, expected);
        }
    }

    #[test]
    fn a_mail_server_says_with_its_code_whether_it_means_later_or_never() {
        for (response_code, expected) in [
            (Some(421), Soon),
            (Some(450), Soon),
            (Some(451), Soon),
            // An answer that is none.
            (Some(0), Soon),
            (None, Soon),
            // The login was refused, the reader does not exist, the email is not wanted.
            (Some(535), Never),
            (Some(550), Never),
            (Some(554), Never),
        ] {
            let refused = EmailError::Smtp {
                response_code,
                response: String::new(),
                message: String::new(),
                refused_inline_images: false,
            };
            assert_eq!(refused.another_try(), expected, "{response_code:?}");
        }
    }

    /// What is not said with an HTTP status: Slack's codes, SNPP's, and Twilio's for a number
    /// with too many messages waiting.
    #[test]
    fn a_providers_own_codes_say_it_too() {
        let slack = |code: &str| {
            SlackError::Api {
                code: code.to_owned(),
                message: String::new(),
            }
            .another_try()
        };
        for code in SLACK_PASSING_CODES {
            assert_eq!(slack(code), Soon, "{code}");
        }
        for code in ["channel_not_found", "invalid_auth", "missing_scope"] {
            assert_eq!(slack(code), Never, "{code}");
        }
        let provider = |provider: &str, status_code: u16, message: &str| {
            TelephonyError::Provider {
                provider: provider.to_owned(),
                status_code,
                message: message.to_owned(),
            }
            .another_try()
        };
        for (code, expected) in [
            (400, Soon),
            (421, Soon),
            (499, Soon),
            (502, Soon),
            (554, Soon),
            (500, Never),
            (550, Never),
        ] {
            assert_eq!(provider("Snpp", code, ""), expected, "SNPP {code}");
        }
        assert_eq!(provider("Twilio", 400, r#"{"code": 21611}"#), Soon);
        assert_eq!(provider("Twilio", 400, r#"{"code": 21211}"#), Never);
    }
}
