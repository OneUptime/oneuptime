//! Emails that are owed to somebody until they went out: each is a job of the queue, written
//! together with what it tells of ([`JobWithRecord`]). A mail server that is away for some minutes,
//! or a server that ends right after the change, keeps nobody from hearing of it.
//!
//! A job holds its email as it is sent, encrypted. Some go to an address the account has just
//! left, which no record has any more, and some hold a link that is their reader's alone.

use std::fmt;
use std::time::Duration;

use ou_db_pg::job_with_record::JobWithRecord;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::email_log::EmailAbout;
use crate::email_service::{EmailSendError, EmailSendOptions, MailService, OutgoingEmail};
use crate::email_templates::EmailEnvelope;

/// The job that sends one. Node had none: it tried each email once.
pub const SEND_OWED_EMAIL_JOB: &str = "Email:SendOwed";

/// How long a job waits after its first try, and twice as long after each later one: its five
/// tries get over a mail server that is away for a quarter of an hour.
const FIRST_WAIT: Duration = Duration::from_secs(120);

/// An email that is owed.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OwedEmail {
    /// The address it goes to.
    pub to: String,
    /// What it says.
    pub envelope: EmailEnvelope,
    /// The project whose Email Log keeps it; without one, the server's own log does.
    pub project_id: Option<String>,
    /// The status page it is about, for that log.
    pub status_page_id: Option<String>,
    /// The project's own mail server that sends it (`ProjectSMTPConfig`), read when it is sent.
    /// One that was removed since is as none: the server's own sends it.
    pub smtp_config_id: Option<String>,
    /// The person it is about, for the log.
    pub user_id: Option<String>,
}

impl OwedEmail {
    /// The email that tells `to` what `envelope` says.
    pub fn new(to: impl Into<String>, envelope: EmailEnvelope) -> Self {
        Self {
            to: to.into(),
            envelope,
            ..Self::default()
        }
    }
}

/// Without its address and its text, which are its reader's alone.
impl fmt::Debug for OwedEmail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwedEmail")
            .field("template", &self.envelope.template_type)
            .field("project_id", &self.project_id)
            .field("status_page_id", &self.status_page_id)
            .field("user_id", &self.user_id)
            .finish_non_exhaustive()
    }
}

/// Where owed emails are queued, and what they are encrypted with.
#[derive(Clone, Copy)]
pub struct OwedEmailsQueue<'a> {
    /// The queue's database.
    pub pool: &'a PgPool,
    /// `ENCRYPTION_SECRET`.
    pub secret: &'a str,
    /// The secret before it, while a server changes from one to the other.
    pub previous_secret: Option<&'a str>,
}

impl fmt::Debug for OwedEmailsQueue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwedEmailsQueue").finish_non_exhaustive()
    }
}

impl OwedEmailsQueue<'_> {
    fn job(&self, email: &OwedEmail) -> Option<JobWithRecord> {
        let text = match serde_json::to_string(email) {
            Ok(text) => text,
            Err(error) => {
                tracing::error!(?email, %error, "An email could not be written down for the queue.");
                return None;
            }
        };
        let first_wait = u64::try_from(FIRST_WAIT.as_millis()).unwrap_or(u64::MAX);
        Some(JobWithRecord {
            queue: "Worker",
            idempotency_key: format!("{SEND_OWED_EMAIL_JOB}:{}", Uuid::new_v4()),
            payload: json!({
                "jobName": SEND_OWED_EMAIL_JOB,
                "isScheduledRun": false,
                "data": { "email": ou_crypto::encrypt(&text, self.secret) },
                "backoffDelayInMs": first_wait,
            }),
            held_for: Duration::ZERO,
        })
    }

    fn email_of(&self, payload: &Value) -> Option<OwedEmail> {
        let data = payload.get("data").unwrap_or(payload);
        let stored = data.get("email")?.as_str()?;
        let text = ou_crypto::read_stored_value(stored, self.secret, self.previous_secret)?;
        serde_json::from_str(&text).ok()
    }

    async fn add(&self, job: &JobWithRecord) -> Result<(), sqlx::Error> {
        let mut connection = self.pool.acquire().await?;
        job.queue_on(&mut connection).await
    }
}

impl MailService {
    /// Whether what this server owes somebody can wait in a queue. It cannot in a unit test
    /// without one.
    pub fn has_queue(&self) -> bool {
        self.store().owed_emails_queue().is_some()
    }

    /// The job that sends `email`, to be queued in the transaction that writes what it tells of.
    /// `None` where there is no queue, as in a unit test: it is then sent after that is written,
    /// with [`MailService::send_or_owe`].
    pub fn job_of_owed(&self, email: &OwedEmail) -> Option<JobWithRecord> {
        self.store().owed_emails_queue()?.job(email)
    }

    /// Sends `email`, which was written together with nothing, now: one that cannot be sent for a
    /// moment is left to the queue. A failure is logged, without the address and the text.
    pub async fn send_or_owe(&self, email: &OwedEmail) {
        let Err(error) = self.send_owed(email).await else {
            return;
        };
        let queue = self.store().owed_emails_queue();
        let queue = queue.filter(|_| error.another_try().is_due());
        let Some((queue, mut job)) = queue.and_then(|queue| Some((queue, queue.job(email)?)))
        else {
            tracing::warn!(?email, %error, "An email was not sent, and is not tried again.");
            return;
        };
        job.held_for = FIRST_WAIT;
        match queue.add(&job).await {
            Ok(()) => tracing::warn!(?email, %error, "An email was not sent, and is tried again."),
            Err(not_queued) => {
                tracing::error!(?email, %error, %not_queued, "An email was not sent, and could not be queued to be tried again.");
            }
        }
    }

    /// Queues `emails` together: all of them wait to be sent, or, on an error, none does. For a
    /// notice of its own, which is written together with nothing. Where there is no queue they are
    /// sent now.
    pub async fn owe_all(&self, emails: &[OwedEmail]) -> Result<(), sqlx::Error> {
        let Some(queue) = self.store().owed_emails_queue() else {
            for email in emails {
                self.send_or_owe(email).await;
            }
            return Ok(());
        };
        let mut write = queue.pool.begin().await?;
        for job in emails.iter().filter_map(|email| queue.job(email)) {
            job.queue_on(&mut write).await?;
        }
        write.commit().await
    }

    /// Sends the email of the job `payload` is of, and answers how many went out. An error is one
    /// that passes, so the job is tried again: an email that was refused for good ends its job.
    pub async fn send_owed_email_of(&self, payload: &Value) -> Result<u64, String> {
        let queue = self.store().owed_emails_queue();
        let queue = queue.ok_or("This server keeps no queue of emails.")?;
        let email = queue.email_of(payload);
        let email = email.ok_or("The email of this job could not be read.")?;
        match self.send_owed(&email).await {
            Ok(()) => Ok(1),
            Err(error) if error.another_try().is_due() => Err(error.to_string()),
            Err(error) => {
                tracing::warn!(?email, %error, "An email was refused, and is not tried again.");
                Ok(0)
            }
        }
    }

    async fn send_owed(&self, email: &OwedEmail) -> Result<(), EmailSendError> {
        let email_server = match email.smtp_config_id.as_deref() {
            Some(id) => self.project_smtp_config_server(id).await?,
            None => None,
        };
        let outgoing = OutgoingEmail {
            to_email: email.to.clone(),
            envelope: email.envelope.clone(),
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: email.project_id.clone(),
            email_server,
            about: EmailAbout {
                status_page_id: email.status_page_id.clone(),
                user_id: email.user_id.clone(),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        self.send(&outgoing, &options).await
    }
}

/// Sends the emails that wait in the queue of `pool` with `mail`, as the worker does, and answers
/// how many went out.
#[cfg(any(test, feature = "testkit"))]
pub async fn send_queued_emails(pool: &PgPool, mail: &MailService) -> Result<u64, String> {
    let jobs: Vec<Value> = sqlx::query_scalar(
        r#"DELETE FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1 RETURNING "payload""#,
    )
    .bind(SEND_OWED_EMAIL_JOB)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let mut sent = 0;
    for job in &jobs {
        sent += mail.send_owed_email_of(job).await?;
    }
    Ok(sent)
}
