//! What a project's owners are told, once, when a message is not sent because its channel is off
//! in the project or because the project's balance cannot pay for it: which message it was, why
//! it did not go out, and where to put it right (Node's `ProjectNotificationChannelOwnerNotice`
//! and `ProjectBalanceOwnerNotice`, and the emails of the services that send the messages).

use std::sync::Arc;

use ou_db_pg::project_people::owners;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use sqlx::PgPool;
use uuid::Uuid;

use super::{MessageForProject, PaidMessagingChannel, CHANNELS_PAGE};
use crate::email_log::EmailAbout;
use crate::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use crate::email_templates::EmailEnvelope;
use crate::handlebars::escape_html;

/// Why the message was not sent.
#[derive(Debug, Clone, Copy)]
pub(super) enum HeldFor {
    /// Its channel is off in the project.
    ChannelOff,
    /// The project's balance, in US cents, does not pay for it.
    Balance(i32),
}

/// A message that was not sent, as its project's owners are told of it.
#[derive(Debug, Clone, Copy)]
pub(super) struct OwnersNotice<'a> {
    pub(super) project_id: Uuid,
    pub(super) project_name: &'a str,
    pub(super) message: &'a MessageForProject<'a>,
    pub(super) held_for: HeldFor,
    /// This server's address, or nothing when it has none.
    pub(super) public_base_url: &'a str,
}

impl OwnersNotice<'_> {
    /// Emails the project's owners about it, unless they were told already. The project keeps
    /// that they were: one message alone writes it, however many are held back together, and it
    /// is taken back when no email went, so that the next message tells them.
    pub(super) async fn tell_once(
        &self,
        pool: &PgPool,
        mail: Option<&Arc<MailService>>,
    ) -> Result<(), sqlx::Error> {
        let told = match self.held_for {
            HeldFor::ChannelOff => "notEnabledSmsOrCallNotificationSentToOwners",
            HeldFor::Balance(_) => "lowCallAndSMSBalanceNotificationSentToOwners",
        };
        let claim = format!(
            r#"UPDATE "Project" SET "{told}" = TRUE, "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND COALESCE("{told}", FALSE) = FALSE
               RETURNING "_id""#
        );
        let claimed: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(claim.as_str()))
            .bind(self.project_id)
            .fetch_optional(pool)
            .await?;
        let (Some(_), Some(mail)) = (claimed, mail) else {
            return Ok(());
        };
        if self.email_owners(pool, mail).await {
            return Ok(());
        }
        let take_back = format!(
            r#"UPDATE "Project" SET "{told}" = FALSE, "updatedAt" = NOW() WHERE "_id" = $1"#
        );
        if let Err(error) = sqlx::query(sqlx::AssertSqlSafe(take_back.as_str()))
            .bind(self.project_id)
            .execute(pool)
            .await
        {
            tracing::warn!(%error, project_id = %self.project_id, "No owner of the project could be told that a message was not sent, and {told} still says that they were");
        }
        Ok(())
    }

    /// Emails each of the project's owners. Gives whether one of the emails was taken.
    async fn email_owners(&self, pool: &PgPool, mail: &MailService) -> bool {
        let project_id = self.project_id;
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = PgService::new(executor, PgServiceConfig::without_key());
        let owners = match owners(&service, project_id).await {
            Ok(owners) => owners,
            Err(error) => {
                tracing::error!(%project_id, %error, "The owners of a project could not be read, to tell them that a message was not sent");
                return false;
            }
        };
        let (subject, html) = (self.subject(), self.html());
        let mut is_told = false;
        for owner in owners {
            let Some(to_email) = owner.email.filter(|email| !email.trim().is_empty()) else {
                continue;
            };
            let mut vars = Map::new();
            vars.insert("subject".to_owned(), json!(subject));
            vars.insert("message".to_owned(), json!(html));
            let email = OutgoingEmail {
                to_email,
                envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_owned()),
                    vars,
                    body: None,
                    language: None,
                },
                ..OutgoingEmail::default()
            };
            let options = EmailSendOptions {
                project_id: Some(project_id.to_string()),
                about: EmailAbout {
                    user_id: Some(owner.id.to_string()),
                    ..EmailAbout::default()
                },
                ..EmailSendOptions::default()
            };
            match mail.send(&email, &options).await {
                Ok(()) => is_told = true,
                Err(error) => {
                    tracing::error!(%project_id, %error, "An owner of a project could not be told that a message was not sent");
                }
            }
        }
        is_told
    }

    fn subject(&self) -> String {
        let (channel, project) = (self.message.channel, self.project_name);
        match (self.held_for, channel) {
            (HeldFor::ChannelOff, _) => {
                format!(
                    "{} notifications not enabled for {project}",
                    channel.label()
                )
            }
            (HeldFor::Balance(_), PaidMessagingChannel::Sms | PaidMessagingChannel::Call) => {
                format!("Low SMS and Call Balance for {project}")
            }
            (HeldFor::Balance(_), PaidMessagingChannel::WhatsApp) => {
                format!("Low WhatsApp message balance for {project}")
            }
            (HeldFor::Balance(_), PaidMessagingChannel::Telegram) => {
                format!("Low Telegram message balance for {project}")
            }
        }
    }

    /// The email's message, as the HTML its template places: which message was not sent, why, and
    /// a link to the page where the owner can put it right.
    fn html(&self) -> String {
        let why = match self.held_for {
            HeldFor::ChannelOff => channel_off_for_owners(self.message.channel),
            HeldFor::Balance(cents) => format!(
                "{} Add balance in {CHANNELS_PAGE}, or turn on Auto Recharge there so it does not run out.",
                self.message.shortfall(cents)
            ),
        };
        let mut html = format!("{} {}", self.not_sent(), escape_html(&why));
        let server = self.public_base_url.trim().trim_end_matches('/');
        // A server without an address of its own has nowhere to link to: the page is named.
        if !server.is_empty() {
            let project_id = self.project_id;
            let link = format!("{server}/dashboard/{project_id}/settings/notification-settings");
            let link = escape_html(&link);
            html.push_str(&format!(r#" <br/> <br/> <a href="{link}">{link}</a>"#));
        }
        html
    }

    /// Which message was not sent: to whom, and what it said as its log keeps it.
    fn not_sent(&self) -> String {
        let to = escape_html(self.message.to);
        let said = match self.message.said {
            Some(said) => {
                let said = escape_html(said).replace('\n', "<br/>");
                format!(" with message: <br/> <br/> {said}")
            }
            None => ".".to_owned(),
        };
        match self.message.channel {
            PaidMessagingChannel::Sms => {
                format!("We tried to send an SMS to {to}{said} <br/> <br/> This SMS was not sent.")
            }
            PaidMessagingChannel::Call => {
                format!("We tried to make a call to {to}{said} <br/> <br/> This call was not made.")
            }
            PaidMessagingChannel::WhatsApp => format!(
                "We tried to send a WhatsApp message to {to}{said} <br/> <br/> This WhatsApp message was not sent."
            ),
            // Neither the chat nor the text, as Node decided: it can hold secrets of an incident,
            // and this email has other readers.
            PaidMessagingChannel::Telegram => "A Telegram notification was not sent.".to_owned(),
        }
    }
}

/// That `channel` is off, for the people who can turn it on
/// (`getProjectNotificationChannelOffOwnerSentence`).
fn channel_off_for_owners(channel: PaidMessagingChannel) -> String {
    let (is_off, it, on) = match channel {
        PaidMessagingChannel::Sms => ("SMS is off", "it", "turn it on"),
        PaidMessagingChannel::Call => ("Phone calls are off", "they", "turn them on"),
        PaidMessagingChannel::WhatsApp => ("WhatsApp is off", "it", "turn it on"),
        PaidMessagingChannel::Telegram => ("Telegram is off", "it", "turn it on"),
    };
    format!("{is_off} in this project. If {it} should be on, {on} in {CHANNELS_PAGE}.")
}
