//! The emails that a master admin sends to everybody who has an account on the server.
//!
//! One is written down before the admin is answered: what it says, everybody it goes to, and the
//! job that sends it. The job emails one person after the other and writes down how that went, so
//! after a restart it goes on with those who had none yet. Nobody gets one twice: where nobody can
//! say whether it went out, since the server ended right then or the mail server did not answer,
//! it is not sent again, and the admin reads so. While the mail server is away, or refuses this
//! server, everybody waits and it is tried again later. An address that it refuses is left out.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::DbError;
use ou_runtime::again::until_it_works;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::another_try::AnotherTry;
use crate::email::{EmailError, NOT_REACHED};
use crate::email_address::is_valid_email_address;
use crate::email_log::failure_status_message;
use crate::email_providers::unverified_identities;
use crate::email_service::{EmailSendError, EmailSendOptions, MailService, OutgoingEmail};
use crate::email_templates::EmailEnvelope;
use crate::sending_entry::iso;
use crate::sending_health::ServerSendingFailureScope;
use crate::whose_failure::FailedSend;

/// The job that sends one. Node had none: it went through everybody in the memory of one server.
pub const SEND_EMAIL_TO_ALL_USERS_JOB: &str = "Email:SendToAllUsers";

/// The template it is written with (`EmailTemplateType.SimpleMessage`).
const SIMPLE_MESSAGE_TEMPLATE: &str = "SimpleMessage.hbs";

/// How long one run sends before other jobs have their turn.
const RUN: Duration = Duration::from_secs(60);

/// How long an email waits after it failed. After each failure that follows it waits twice as
/// long, up to [`LONGEST_WAIT`].
const FIRST_WAIT: Duration = Duration::from_secs(60);
const LONGEST_WAIT: Duration = Duration::from_secs(3_600);

/// How often in a row an email may fail: over about three days.
const MOST_TRIES: i32 = 75;

/// How many emails the admin's page lists, and how many people of each who did not get it.
const MOST_EMAILS: i64 = 50;
const MOST_PEOPLE: i64 = 100;

/// Somebody still has to get the email.
const WAITING: &str = "Waiting";
/// Somebody does not get it: the mail server refused their address, or everybody.
const FAILED: &str = "Failed";
/// Nobody can say whether somebody got it.
const UNKNOWN: &str = "Unknown";

/// Where the emails to everybody are written down.
#[derive(Debug, Clone)]
pub struct EmailsToAllUsers {
    pool: PgPool,
}

/// What one run of an email's job did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmailRun {
    /// How many people it emailed.
    pub sent: u64,
    /// How long until the job goes on. `None` once nobody waits for the email any more.
    pub goes_on_after: Option<Duration>,
}

/// One of the emails, as the admin's page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailToAllUsers {
    pub id: Uuid,
    pub subject: String,
    pub asked_at: String,
    /// The admin who sent it, by name or else by address.
    pub asked_by: Option<String>,
    /// How many people it went out to, how many still wait for it, and how many do not get it.
    pub sent: i64,
    pub waiting: i64,
    pub failed: i64,
    /// Why nobody is emailed for now, and until when.
    pub waits_because: Option<String>,
    pub waits_until: Option<String>,
    /// Those who do not get it, up to a hundred of them.
    pub left_out: Vec<LeftOut>,
}

/// Somebody who did not get an email that went to everybody.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOut {
    pub email: String,
    pub why: Option<String>,
    /// Nobody can say whether they got it.
    pub may_have_it: bool,
}

/// An email that a run sends.
struct Sending {
    id: Uuid,
    subject: String,
    html: String,
    /// How often in a row it had to wait for the mail server.
    waits: i32,
}

/// Whose turn it is.
struct Reader {
    user_id: Uuid,
    /// How often their email failed.
    tries: i32,
    /// `None` when their account was deleted since.
    address: Option<String>,
}

/// An email that somebody did not get.
struct NotSent {
    why: String,
    /// What they are from now on.
    state: &'static str,
    /// Whether nobody else would get it now either.
    holds_up_everybody: bool,
}

impl EmailsToAllUsers {
    /// Those kept in the database of `pool`.
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Writes down an email from `asked_by`, everybody it goes to and the job that sends it.
    /// `message` is Markdown.
    ///
    /// # Errors
    ///
    /// When the database fails: then nothing is written down, and nobody is emailed.
    pub async fn write_down(
        &self,
        subject: &str,
        message: &str,
        asked_by: Option<Uuid>,
    ) -> Result<Uuid, DbError> {
        let id = Uuid::new_v4();
        let job = JobWithRecord {
            queue: "Worker",
            idempotency_key: format!("{SEND_EMAIL_TO_ALL_USERS_JOB}:{id}"),
            payload: json!({
                "jobName": SEND_EMAIL_TO_ALL_USERS_JOB,
                "isScheduledRun": false,
                "data": { "emailId": id },
            }),
            held_for: Duration::ZERO,
        };
        let written = async {
            let mut transaction = self.pool.begin().await?;
            sqlx::query(
                r#"INSERT INTO "ou_emails_to_all_users" ("id", "asked_by", "subject", "message")
                   VALUES ($1, $2, $3, $4)"#,
            )
            .bind(id)
            .bind(asked_by)
            .bind(subject)
            .bind(message)
            .execute(&mut *transaction)
            .await?;
            sqlx::query(
                r#"INSERT INTO "ou_emails_to_all_users_readers" ("email_id", "user_id")
                   SELECT $1, "_id" FROM "User" WHERE "deletedAt" IS NULL AND "email" IS NOT NULL"#,
            )
            .bind(id)
            .execute(&mut *transaction)
            .await?;
            job.queue_until_done_on(&mut transaction).await?;
            transaction.commit().await
        };
        written.await.map(|()| id).map_err(unanswered)
    }

    /// Emails those who wait for the email of the job with this `payload`, until the time of one
    /// run is up or `is_over` says that the server stops.
    ///
    /// # Errors
    ///
    /// When the database fails. The job is then tried again, and goes on where this run was.
    pub async fn send_on(
        &self,
        mail: &MailService,
        payload: &Value,
        is_over: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<EmailRun, DbError> {
        let data = payload.get("data").unwrap_or(payload);
        let id = data.get("emailId").and_then(Value::as_str);
        let email = match id.and_then(|id| Uuid::parse_str(id).ok()) {
            Some(id) => self.open(id).await.map_err(unanswered)?,
            None => None,
        };
        let Some(mut email) = email else {
            return Ok(EmailRun {
                sent: 0,
                goes_on_after: None,
            });
        };
        let mut sent = 0;
        let goes_on_after = self.send_to_readers(mail, &mut email, &mut sent, is_over);
        let goes_on_after = goes_on_after.await.map_err(unanswered)?;
        Ok(EmailRun {
            sent,
            goes_on_after,
        })
    }

    async fn send_to_readers(
        &self,
        mail: &MailService,
        email: &mut Sending,
        sent: &mut u64,
        is_over: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<Option<Duration>, sqlx::Error> {
        let began = Instant::now();
        while !is_over() && began.elapsed() < RUN {
            let Some(reader) = self.next_reader(email.id).await? else {
                return self.end_or_wait(email.id).await;
            };
            let Some(address) = &reader.address else {
                self.forget(email.id, reader.user_id).await?;
                continue;
            };
            let Err(not_sent) = send(mail, email, address).await else {
                until_it_works("writing down who got an email to all users", || {
                    self.note_sent(email.id, reader.user_id)
                })
                .await?;
                *sent += 1;
                email.waits = 0;
                continue;
            };
            until_it_works("writing down who did not get an email to all users", || {
                self.note_not_sent(email.id, &reader, &not_sent)
            })
            .await?;
            if not_sent.holds_up_everybody {
                email.waits += 1;
                return self.hold(email, &not_sent.why).await;
            }
        }
        Ok(Some(Duration::ZERO))
    }

    /// The email, unless it has come to its end. Whoever was being emailed as an earlier run was
    /// cut off may have got it.
    async fn open(&self, id: Uuid) -> Result<Option<Sending>, sqlx::Error> {
        sqlx::query(
            r#"UPDATE "ou_emails_to_all_users_readers" SET "state" = $2
               WHERE "email_id" = $1 AND "state" = 'Sending'"#,
        )
        .bind(id)
        .bind(UNKNOWN)
        .execute(&self.pool)
        .await?;
        let row = sqlx::query(
            r#"SELECT "subject", "message", "waits" FROM "ou_emails_to_all_users"
               WHERE "id" = $1 AND "ended_at" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let message: String = row.try_get("message")?;
        Ok(Some(Sending {
            id,
            subject: row.try_get("subject")?,
            html: ou_markdown::render_email_markdown(&message),
            waits: row.try_get("waits")?,
        }))
    }

    /// Whose turn it is now. From here on they count as being emailed.
    async fn next_reader(&self, id: Uuid) -> Result<Option<Reader>, sqlx::Error> {
        let row = sqlx::query(
            r#"UPDATE "ou_emails_to_all_users_readers" reader SET "state" = 'Sending'
               FROM "User" person
               WHERE reader."email_id" = $1 AND reader."state" = 'Waiting'
                 AND person."_id" = reader."user_id"
                 AND reader."user_id" = (
                     SELECT "user_id" FROM "ou_emails_to_all_users_readers"
                     WHERE "email_id" = $1 AND "state" = 'Waiting' AND "due_at" <= now()
                     ORDER BY "due_at", "user_id" LIMIT 1
                 )
               RETURNING reader."user_id", reader."tries",
                         CASE WHEN person."deletedAt" IS NULL THEN person."email" END AS "address""#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(Reader {
            user_id: row.try_get("user_id")?,
            tries: row.try_get("tries")?,
            address: row.try_get("address")?,
        }))
    }

    /// Somebody whose account is gone waits for nothing.
    async fn forget(&self, id: Uuid, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"DELETE FROM "ou_emails_to_all_users_readers"
               WHERE "email_id" = $1 AND "user_id" = $2"#,
        )
        .bind(id)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map(|_| ())
    }

    /// They got it, and the mail server works. Written twice, it counts once.
    async fn note_sent(&self, id: Uuid, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"WITH got_it AS (
                   DELETE FROM "ou_emails_to_all_users_readers"
                   WHERE "email_id" = $1 AND "user_id" = $2 RETURNING "user_id"
               )
               UPDATE "ou_emails_to_all_users"
               SET "sent" = "sent" + 1, "waits" = 0, "waits_because" = NULL, "waits_until" = NULL
               WHERE "id" = $1 AND EXISTS (SELECT 1 FROM got_it)"#,
        )
        .bind(id)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map(|_| ())
    }

    async fn note_not_sent(
        &self,
        id: Uuid,
        reader: &Reader,
        not_sent: &NotSent,
    ) -> Result<(), sqlx::Error> {
        let tries = reader.tries.saturating_add(1);
        let is_given_up = tries >= MOST_TRIES && not_sent.state == WAITING;
        sqlx::query(
            r#"UPDATE "ou_emails_to_all_users_readers"
               SET "state" = $3, "why" = $4, "tries" = $5,
                   "due_at" = now() + make_interval(secs => $6)
               WHERE "email_id" = $1 AND "user_id" = $2"#,
        )
        .bind(id)
        .bind(reader.user_id)
        .bind(if is_given_up { FAILED } else { not_sent.state })
        .bind(&not_sent.why)
        .bind(tries)
        .bind(wait_after(tries).as_secs_f64())
        .execute(&self.pool)
        .await
        .map(|_| ())
    }

    /// Everybody waits, since nobody would be emailed now. After [`MOST_TRIES`] in a row they are
    /// left out.
    async fn hold(&self, email: &Sending, why: &str) -> Result<Option<Duration>, sqlx::Error> {
        if email.waits >= MOST_TRIES {
            sqlx::query(
                r#"UPDATE "ou_emails_to_all_users_readers" SET "state" = $2, "why" = $3
                   WHERE "email_id" = $1 AND "state" = 'Waiting'"#,
            )
            .bind(email.id)
            .bind(FAILED)
            .bind(why)
            .execute(&self.pool)
            .await?;
            return self.end_or_wait(email.id).await;
        }
        let wait = wait_after(email.waits);
        sqlx::query(
            r#"UPDATE "ou_emails_to_all_users"
               SET "waits" = $2, "waits_because" = $3,
                   "waits_until" = now() + make_interval(secs => $4)
               WHERE "id" = $1"#,
        )
        .bind(email.id)
        .bind(email.waits)
        .bind(why)
        .bind(wait.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(Some(wait))
    }

    /// Nobody's turn is now: how long until the next one's, or the end when nobody waits.
    async fn end_or_wait(&self, id: Uuid) -> Result<Option<Duration>, sqlx::Error> {
        let next: Option<f64> = sqlx::query_scalar(
            r#"SELECT EXTRACT(EPOCH FROM min("due_at") - now())::float8
               FROM "ou_emails_to_all_users_readers"
               WHERE "email_id" = $1 AND "state" = 'Waiting'"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        if let Some(seconds) = next {
            let wait = Duration::try_from_secs_f64(seconds).unwrap_or_default();
            return Ok(Some(wait.max(Duration::from_secs(1))));
        }
        let sent: Option<i64> = sqlx::query_scalar(
            r#"UPDATE "ou_emails_to_all_users"
               SET "ended_at" = now(), "waits_because" = NULL, "waits_until" = NULL
               WHERE "id" = $1 RETURNING "sent""#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        tracing::info!(email = %id, sent, "An email to all users has gone to everybody it could be sent to");
        Ok(None)
    }

    /// The newest of the emails, for the admin's page.
    ///
    /// # Errors
    ///
    /// When the database fails.
    pub async fn newest(&self) -> Result<Vec<EmailToAllUsers>, DbError> {
        let mut emails = self.read_newest().await.map_err(unanswered)?;
        let ids: Vec<Uuid> = emails.iter().map(|email| email.id).collect();
        let mut left_out: HashMap<Uuid, Vec<LeftOut>> = HashMap::new();
        for (id, person) in self.read_left_out(&ids).await.map_err(unanswered)? {
            left_out.entry(id).or_default().push(person);
        }
        for email in &mut emails {
            email.left_out = left_out.remove(&email.id).unwrap_or_default();
        }
        Ok(emails)
    }

    async fn read_newest(&self) -> Result<Vec<EmailToAllUsers>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT email."id", email."subject", email."asked_at", email."sent",
                      email."waits_because", email."waits_until",
                      COALESCE(NULLIF(admin."name", ''), admin."email") AS "asked_by",
                      readers."waiting", readers."failed"
               FROM "ou_emails_to_all_users" email
               LEFT JOIN "User" admin ON admin."_id" = email."asked_by"
               CROSS JOIN LATERAL (
                   SELECT COUNT(*) FILTER (WHERE "state" IN ('Waiting', 'Sending')) AS "waiting",
                          COUNT(*) FILTER (WHERE "state" IN ('Failed', 'Unknown')) AS "failed"
                   FROM "ou_emails_to_all_users_readers" WHERE "email_id" = email."id"
               ) readers
               ORDER BY email."asked_at" DESC, email."id" LIMIT $1"#,
        )
        .bind(MOST_EMAILS)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let asked_at: DateTime<Utc> = row.try_get("asked_at")?;
                let waits_until: Option<DateTime<Utc>> = row.try_get("waits_until")?;
                Ok(EmailToAllUsers {
                    id: row.try_get("id")?,
                    subject: row.try_get("subject")?,
                    asked_at: iso(asked_at),
                    asked_by: row.try_get("asked_by")?,
                    sent: row.try_get("sent")?,
                    waiting: row.try_get("waiting")?,
                    failed: row.try_get("failed")?,
                    waits_because: row.try_get("waits_because")?,
                    waits_until: waits_until.map(iso),
                    left_out: Vec::new(),
                })
            })
            .collect()
    }

    /// Who does not get the emails with these IDs, up to [`MOST_PEOPLE`] of each.
    async fn read_left_out(&self, ids: &[Uuid]) -> Result<Vec<(Uuid, LeftOut)>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "email_id", "email", "why", "state" = 'Unknown' AS "may_have_it"
               FROM (
                   SELECT reader."email_id", person."email", reader."why", reader."state",
                          ROW_NUMBER() OVER (
                              PARTITION BY reader."email_id" ORDER BY person."email"
                          ) AS "place"
                   FROM "ou_emails_to_all_users_readers" reader
                   JOIN "User" person ON person."_id" = reader."user_id"
                   WHERE reader."email_id" = ANY($1) AND reader."state" IN ('Failed', 'Unknown')
                     AND person."email" IS NOT NULL
               ) left_out
               WHERE "place" <= $2 ORDER BY "email_id", "place""#,
        )
        .bind(ids)
        .bind(MOST_PEOPLE)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let person = LeftOut {
                    email: row.try_get("email")?,
                    why: row.try_get("why")?,
                    may_have_it: row.try_get("may_have_it")?,
                };
                Ok((row.try_get("email_id")?, person))
            })
            .collect()
    }
}

fn unanswered(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// The announcement to `to_email`, its message as HTML and its subject as it is.
pub(crate) fn announcement_email(to_email: String, subject: &str, html: &str) -> OutgoingEmail {
    let mut vars = Map::new();
    vars.insert("subject".to_string(), Value::String(subject.to_string()));
    vars.insert("message".to_string(), Value::String(html.to_string()));
    OutgoingEmail {
        to_email,
        envelope: EmailEnvelope {
            subject: subject.to_string(),
            is_subject_literal: true,
            template_type: Some(SIMPLE_MESSAGE_TEMPLATE.to_string()),
            vars,
            body: Some(String::new()),
            language: None,
        },
        ..OutgoingEmail::default()
    }
}

/// How long an email waits that failed `tries` times in a row.
fn wait_after(tries: i32) -> Duration {
    let doubled = u32::try_from(tries.saturating_sub(1)).unwrap_or_default();
    FIRST_WAIT
        .saturating_mul(2_u32.saturating_pow(doubled))
        .min(LONGEST_WAIT)
}

async fn send(mail: &MailService, email: &Sending, address: &str) -> Result<(), NotSent> {
    if !is_valid_email_address(address) {
        return Err(NotSent {
            why: format!("Email {address} is not in valid format."),
            state: FAILED,
            holds_up_everybody: false,
        });
    }
    let outgoing = announcement_email(address.to_owned(), &email.subject, &email.html);
    let sent = mail.send(&outgoing, &EmailSendOptions::default()).await;
    sent.map_err(|error| not_sent(&error, address))
}

/// What becomes of somebody whose email to `address` failed with `error`, and of everybody else.
fn not_sent(error: &EmailSendError, address: &str) -> NotSent {
    let words = error.to_string();
    let whose = FailedSend::of_email(error, "", &words).scope;
    // Amazon SES names the addresses it has not verified: theirs, or the one it is sent from.
    let unverified = unverified_identities(&words);
    let is_theirs = whose == ServerSendingFailureScope::Recipient
        && (unverified.is_empty() || unverified.contains(&address.to_lowercase()));
    let was_reached = !matches!(
        error,
        EmailSendError::Mail(EmailError::Provider { message, .. }) if message.contains(NOT_REACHED)
    );
    let state = match error.another_try() {
        AnotherTry::Seldom if was_reached => UNKNOWN,
        AnotherTry::Never if is_theirs => FAILED,
        _ => WAITING,
    };
    NotSent {
        why: failure_status_message(&words),
        state,
        holds_up_everybody: !is_theirs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email::NO_RECIPIENT_TAKEN;

    #[test]
    fn an_email_waits_twice_as_long_each_time_and_an_hour_at_most() {
        let minutes = [1, 2, 3, 6, 7, 74, i32::MAX].map(|tries| wait_after(tries).as_secs() / 60);
        assert_eq!(minutes, [1, 2, 4, 32, 60, 60, 60]);
    }

    fn smtp(step: &str, code: u16, answer: &str) -> EmailSendError {
        EmailSendError::Mail(EmailError::Smtp {
            response_code: Some(code),
            response: answer.to_string(),
            message: format!("{step}: {answer}"),
            refused_inline_images: false,
        })
    }

    fn api(message: &str) -> EmailSendError {
        EmailSendError::Mail(EmailError::Provider {
            provider: "SendGrid".to_string(),
            status_code: None,
            message: message.to_string(),
            is_retryable: true,
            retry_after_secs: None,
            refused_inline_images: false,
        })
    }

    #[test]
    fn an_address_that_is_refused_is_left_out_and_everything_else_is_waited_for() {
        let unverified = "554 Message rejected: Email address is not verified. The following identities failed the check in region US-EAST-1:";
        let cases = [
            // Nobody lives there, and somebody's mailbox is full for now.
            (
                smtp(NO_RECIPIENT_TAKEN, 550, "550 5.1.1 No such user"),
                (FAILED, false),
            ),
            (
                smtp(NO_RECIPIENT_TAKEN, 452, "452 4.2.2 Mailbox full"),
                (WAITING, false),
            ),
            (
                smtp(
                    "Message failed",
                    554,
                    &format!("{unverified} ada@example.com"),
                ),
                (FAILED, false),
            ),
            // The mail server refuses the server that sends, or takes nothing for now.
            (
                smtp(
                    "Message failed",
                    554,
                    &format!("{unverified} news@acme.example"),
                ),
                (WAITING, true),
            ),
            (
                smtp("Invalid login", 535, "535 5.7.8 Authentication failed"),
                (WAITING, true),
            ),
            (
                smtp("Greeting never received", 421, "421 4.3.2 Try later"),
                (WAITING, true),
            ),
            (
                EmailSendError::BadData("Email server not found".to_string()),
                (WAITING, true),
            ),
            (
                EmailSendError::Store(DbError::Database("no answer".to_string())),
                (WAITING, true),
            ),
            (
                EmailSendError::Mail(EmailError::Transport("Connection refused".to_string())),
                (WAITING, true),
            ),
            (
                api(&format!("SendGrid {NOT_REACHED} api.sendgrid.com: refused")),
                (WAITING, true),
            ),
            // It was given the email, and did not answer.
            (
                EmailSendError::Mail(EmailError::Unanswered("Timeout".to_string())),
                (UNKNOWN, true),
            ),
            (
                api("SendGrid did not answer within 30 seconds."),
                (UNKNOWN, true),
            ),
        ];
        for (error, expected) in cases {
            let not_sent = not_sent(&error, "Ada@example.com");
            let found = (not_sent.state, not_sent.holds_up_everybody);
            assert_eq!(found, expected, "{error}");
        }
    }
}
