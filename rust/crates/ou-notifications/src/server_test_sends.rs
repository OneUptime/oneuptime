//! A test a master admin sends through the server's own settings, and what it answers (Node's
//! `Common/Types/ServerSetup/ServerTestSend.ts`): "Send test email", "Send test SMS", "Make test
//! call" and "Send test push" in the Admin Dashboard, and the test email of OneUptime Health.
//! The Dashboard reads the answer word for word: of a channel or a result it does not know, it
//! says that the server did not say how the test went.

use std::time::Duration;

use ou_auth::set_up_problems::set_up_problem_words;
use ou_db_pg::DbError;
use ou_delivery_ledger::DeliveryProvider;
use serde_json::{json, Map, Value};

use crate::email_log::clip_text;
use crate::email_service::{EmailSendError, EmailSendOptions, MailService, OutgoingEmail};
use crate::email_templates::EmailEnvelope;
use crate::router::NotificationDataStore;
use crate::sending_health::ServerSendingChannel;
use crate::server_delivery_reports::PhoneReport;
use crate::voice_sms::{SmsStanding, TwilioClient};

const TEST_EMAIL_TEMPLATE: &str = "SMTPTest.hbs";

/// How long the test email waits for the mail server, over all its tries.
const TEST_EMAIL_TIMEOUT: Duration = Duration::from_secs(15);

/// The longest reason answered: a mail server's can be long.
const MAX_REASON_LENGTH: usize = 500;

/// How a test went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServerTestSendResult {
    /// What it went through took it.
    Accepted,
    /// What it went through refused it, or was not reached.
    Refused,
    /// Nothing went out: a setting is missing.
    NotSetUp,
    /// It was taken, and then not delivered.
    Undelivered,
}

impl ServerTestSendResult {
    const fn key(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Refused => "refused",
            Self::NotSetUp => "not-set-up",
            Self::Undelivered => "undelivered",
        }
    }
}

/// What a test answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerTestSendAnswer {
    pub(crate) channel: ServerSendingChannel,
    pub(crate) result: ServerTestSendResult,
    /// The address or the number it went to. For a push, the names of the devices that took it.
    pub(crate) to: String,
    /// What it went through, by the name an administrator knows it by: a mail server's host,
    /// `Twilio`. None for a push, which goes through each device's own push service.
    pub(crate) sent_through: Option<String>,
    /// Why it was refused or not delivered, or what the settings are missing.
    pub(crate) message: Option<String>,
    /// Whether the provider said that it was delivered.
    pub(crate) is_delivered: bool,
}

impl ServerTestSendAnswer {
    /// A test that what it went through took.
    pub(crate) fn accepted(
        channel: ServerSendingChannel,
        to: impl Into<String>,
        sent_through: Option<String>,
    ) -> Self {
        Self {
            channel,
            result: ServerTestSendResult::Accepted,
            to: to.into(),
            sent_through,
            message: None,
            is_delivered: false,
        }
    }

    /// The same test, refused for this reason.
    #[must_use]
    pub(crate) fn refused(self, why: &str) -> Self {
        self.ended_as(ServerTestSendResult::Refused, why)
    }

    /// The same test, not sent: this is missing.
    #[must_use]
    pub(crate) fn not_set_up(self, missing: &str) -> Self {
        self.ended_as(ServerTestSendResult::NotSetUp, missing)
    }

    fn ended_as(self, result: ServerTestSendResult, why: &str) -> Self {
        let why = why.trim();
        let why = if why.is_empty() {
            "No reason was given."
        } else {
            why
        };
        Self {
            result,
            message: Some(why.to_owned()),
            ..self
        }
    }

    /// As the Admin Dashboard reads it: what the settings are missing in words too, where it has
    /// words for it.
    pub fn to_json(&self) -> Value {
        let message = self.message.as_deref();
        let mut answer = json!({
            "channel": self.channel.key(),
            "result": self.result.key(),
            "to": self.to,
            "sentThrough": self.sent_through,
            "message": message.map(|message| clip_text(message, MAX_REASON_LENGTH)),
        });
        let missing = message.filter(|_| self.result == ServerTestSendResult::NotSetUp);
        if let Some(words) = missing.and_then(set_up_problem_words) {
            answer["messageWords"] = words;
        }
        if self.is_delivered {
            answer["isDelivered"] = Value::Bool(true);
        }
        answer
    }
}

/// Sends the test email to `to` through the server's own email settings. One whose settings are
/// not complete is not tried.
pub async fn send_server_test_email(
    mail_service: &MailService,
    to: &str,
) -> Result<ServerTestSendAnswer, DbError> {
    let settings = mail_service.read_server_email_settings().await?;
    let answer =
        ServerTestSendAnswer::accepted(ServerSendingChannel::Email, to, settings.sent_through());
    if let Some(missing) = settings.set_up_problem() {
        return Ok(answer.not_set_up(&missing));
    }
    let email = OutgoingEmail {
        to_email: to.to_owned(),
        envelope: EmailEnvelope {
            // Named as the rest of the email is, by the branding it is written with.
            subject: "Test Email from OneUptime".to_owned(),
            is_subject_literal: false,
            template_type: Some(TEST_EMAIL_TEMPLATE.to_owned()),
            vars: Map::new(),
            body: Some(String::new()),
            language: None,
        },
        ..OutgoingEmail::default()
    };
    let options = EmailSendOptions {
        timeout: Some(TEST_EMAIL_TIMEOUT),
        ..EmailSendOptions::default()
    };
    match mail_service.send(&email, &options).await {
        Ok(()) => Ok(answer),
        Err(EmailSendError::Store(error)) => Err(error),
        Err(refusal) => Ok(answer.refused(&refusal.to_string())),
    }
}

/// How long a test SMS waits for Twilio to say how it ended, and how often Twilio is asked.
#[derive(Debug, Clone, Copy)]
pub struct SmsDeliveryWait {
    pub for_at_most: Duration,
    pub ask_every: Duration,
}

impl Default for SmsDeliveryWait {
    fn default() -> Self {
        Self {
            for_at_most: Duration::from_secs(20),
            ask_every: Duration::from_secs(2),
        }
    }
}

/// `answer`, of the test SMS that Twilio took as `sid`, with how the SMS ended, when Twilio says
/// so in time. An SMS from a number that is not registered for A2P 10DLC is taken, and the
/// carriers refuse it a moment later. The server's SMS are told of it in `store`, as of any other.
pub(crate) async fn with_how_the_sms_ended(
    answer: ServerTestSendAnswer,
    twilio: &TwilioClient,
    sid: &str,
    wait: SmsDeliveryWait,
    store: Option<&dyn NotificationDataStore>,
) -> ServerTestSendAnswer {
    if sid.is_empty() {
        return answer;
    }
    let ended = tokio::time::timeout(wait.for_at_most, async {
        loop {
            tokio::time::sleep(wait.ask_every).await;
            match twilio.sms_standing(sid).await {
                Ok(SmsStanding::OnItsWay) => {}
                said => return said,
            }
        }
    });
    let (code, why) = match ended.await {
        Ok(Ok(SmsStanding::Delivered)) => (None, None),
        Ok(Ok(SmsStanding::NotDelivered { code, why })) => (code, Some(why)),
        Ok(Err(error)) => {
            tracing::warn!(%error, "Twilio did not say how the server's test SMS ended");
            return answer;
        }
        Ok(Ok(SmsStanding::OnItsWay)) | Err(_) => return answer,
    };
    if let Some(store) = store {
        let report = PhoneReport {
            provider: DeliveryProvider::Twilio,
            from: Some(&twilio.from_number),
            to: Some(&answer.to),
            error_code: code.as_deref(),
            said: None,
        };
        let report = report.of_sms(why.is_none());
        if let Err(error) = store.record_server_delivery(&report).await {
            tracing::warn!(%error, "How the server's test SMS ended could not be noted for the server.");
        }
    }
    match why {
        None => ServerTestSendAnswer {
            is_delivered: true,
            ..answer
        },
        Some(why) => {
            tracing::warn!(%why, "Twilio took the server's test SMS and did not deliver it");
            answer.ended_as(ServerTestSendResult::Undelivered, &why)
        }
    }
}
