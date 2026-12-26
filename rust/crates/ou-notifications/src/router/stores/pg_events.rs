//! PostgreSQL statements for what comes back from outside: a Telegram chat claimed with a code,
//! a digit pressed on an on-call page, and what became of an email.

use chrono::{DateTime, Utc};
use ou_auth::way_to_be_paged::WayToBePaged;
use ou_db_pg::DbError;
use ou_delivery_ledger::DeliveryConfig;
use sqlx::Row;
use uuid::Uuid;

use crate::delivery_reports::{count_email_event, ReportedMessage};
use crate::notification_records::KEYPAD_ACKNOWLEDGEMENT_MOVES_ON_FROM;
use crate::sending_health::record_server_delivery;
use crate::server_delivery_reports::email_report;
use crate::telegram_updates::{
    is_valid_verification_token_shape, is_verification_token_expired,
    mint_unusable_verification_value, TelegramVerificationOutcome,
};
use crate::user_notification_rule_defaults::VerifiedNotificationMethod;

use super::*;

impl PgNotificationDataStore {
    pub(super) async fn claim_telegram_verification_code_impl(
        &self,
        code: &str,
        chat_id: &str,
        code_expiry_minutes: i64,
    ) -> Result<TelegramVerificationOutcome, DbError> {
        if !is_valid_verification_token_shape(code) {
            return Ok(TelegramVerificationOutcome::Invalid);
        }
        if is_verification_token_expired(code, Utc::now(), code_expiry_minutes) {
            return Ok(TelegramVerificationOutcome::Expired);
        }
        let db = |e: sqlx::Error| DbError::Database(e.to_string());
        let pending = sqlx::query(
            r#"SELECT "_id", "projectId", "userId" FROM "UserTelegram"
               WHERE "verificationCode" = $1 AND "isVerified" = FALSE AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(code)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some(row) = pending else {
            return Ok(TelegramVerificationOutcome::Invalid);
        };
        let id: Uuid = row.get("_id");
        let (Some(project_id), Some(user_id)): (Option<Uuid>, Option<Uuid>) =
            (row.get("projectId"), row.get("userId"))
        else {
            return Ok(TelegramVerificationOutcome::Invalid);
        };
        if !self
            .has_active_project_membership(&project_id.to_string(), &user_id.to_string())
            .await?
        {
            return Ok(TelegramVerificationOutcome::Invalid);
        }
        // Compare-and-set: of two chats that send one leaked link at once, only the
        // statement that still finds the code, unverified, binds the row - and burns the
        // code in the same statement, so it can never be used again.
        let mut write = self.pool.begin().await.map_err(db)?;
        let updated = sqlx::query(
            r#"UPDATE "UserTelegram"
               SET "isVerified" = TRUE, "telegramChatId" = $2, "verificationCode" = $3,
                   "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1
                 AND "isVerified" = FALSE
                 AND "verificationCode" = $4
                 AND EXISTS (
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $5 AND "userId" = $6
                     AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
                   FOR KEY SHARE
                 )"#,
        )
        .bind(id)
        .bind(chat_id)
        .bind(mint_unusable_verification_value())
        .bind(code)
        .bind(project_id)
        .bind(user_id)
        .execute(&mut *write)
        .await
        .map_err(db)?;
        if updated.rows_affected() != 1 {
            return Ok(TelegramVerificationOutcome::AlreadyClaimed);
        }
        let way = WayToBePaged {
            project_id,
            user_id,
            method: VerifiedNotificationMethod::Telegram(id),
        };
        way.queue_on(&mut write).await.map_err(db)?;
        write.commit().await.map_err(db)?;
        let claimed = sqlx::query(
            r#"SELECT "isVerified", "telegramChatId" FROM "UserTelegram"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let is_bound = claimed.is_some_and(|row| {
            row.get::<Option<bool>, _>("isVerified") == Some(true)
                && row.get::<Option<String>, _>("telegramChatId").as_deref() == Some(chat_id)
        });
        if !is_bound {
            return Ok(TelegramVerificationOutcome::AlreadyClaimed);
        }
        Ok(TelegramVerificationOutcome::Verified(ClaimedTelegramRow {
            id: id.to_string(),
            project_id: project_id.to_string(),
            user_id: user_id.to_string(),
        }))
    }

    pub(super) async fn apply_on_call_keypad_digit_impl(
        &self,
        timeline_id: &str,
        digit: &str,
    ) -> Result<bool, DbError> {
        let Ok(timeline_id) = parse_uuid(timeline_id) else {
            return Ok(false);
        };
        match digit.trim() {
            "1" => {
                self.keypad_answers
                    .answers()?
                    .acknowledge(
                        timeline_id,
                        &KEYPAD_ACKNOWLEDGEMENT_MOVES_ON_FROM,
                        "Acknowledged via phone keypad.",
                    )
                    .await
            }
            "2" => self.keypad_answers.answers()?.pass_on(timeline_id).await,
            _ => Ok(false),
        }
    }

    /// Writes what `event` says into the logs of its email (`EmailEventRecorder.recordOnce`): an
    /// email that went out arrived, or its mail service did not deliver it, and one that went out
    /// or arrived bounced or was marked as spam. Never back: a bounced email is not delivered
    /// again. An event of a copy, or of an address that the recipient's mail server passed the
    /// email on to, is not the log's.
    async fn move_email_logs(&self, event: &EmailEvent) -> Result<Vec<ReportedEmail>, DbError> {
        let db = |e: sqlx::Error| DbError::Database(e.to_string());
        let (next, from): (&str, &[&str]) = match event.kind {
            EmailDeliveryEventKind::Delivered => ("Delivered", &["Success"]),
            EmailDeliveryEventKind::Bounced => ("Bounced", &["Success", "Delivered"]),
            EmailDeliveryEventKind::HeldBack | EmailDeliveryEventKind::GivenUp => {
                ("Error", &["Success"])
            }
            EmailDeliveryEventKind::Spam => ("Marked as Spam", &["Success", "Delivered"]),
        };
        let mut tx = self.pool.begin().await.map_err(db)?;
        let logs = sqlx::query(
            r#"SELECT "_id", "projectId", "toEmail", "status", "statusMessage", "createdAt",
                      "projectSmtpConfigId", "userOnCallLogTimelineId"
               FROM "EmailLog"
               WHERE "deletedAt" IS NULL
                 AND "providerMessageId" = ANY($1)
                 AND ($2::text IS NULL OR LOWER("toEmail") = LOWER($2))
               ORDER BY "_id"
               FOR UPDATE"#,
        )
        .bind(&event.message_ids)
        .bind(event.recipient.as_deref())
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        let mut emails = Vec::with_capacity(logs.len());
        for log in &logs {
            let status = log.get::<Option<&str>, _>("status").unwrap_or_default();
            let has_moved = from.contains(&status);
            if has_moved {
                let before: Option<&str> = log.get("statusMessage");
                sqlx::query(
                    r#"UPDATE "EmailLog"
                       SET "status" = $2, "statusMessage" = $3, "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(log.get::<Uuid, _>("_id"))
                .bind(next)
                .bind(event.log_message(before.unwrap_or_default()))
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
            emails.push(ReportedEmail {
                has_moved,
                says_so: has_moved || status == next,
                to: log.get("toEmail"),
                project: log.get("projectId"),
                page: log.get("userOnCallLogTimelineId"),
                is_of_the_server: log.get::<Option<Uuid>, _>("projectSmtpConfigId").is_none(),
                written_at: log.get("createdAt"),
            });
        }
        tx.commit().await.map_err(db)?;
        Ok(emails)
    }

    async fn note_email_health(&self, event: &EmailEvent, to: Option<&str>) {
        let Some(report) = email_report(event, to) else {
            return;
        };
        if let Err(error) = record_server_delivery(&self.pool, &report).await {
            tracing::warn!(%error, "What a mail service reported could not be noted for the server.");
        }
    }

    /// Writes down what a mail service says became of an email (`EmailEventRecorder`): in its log,
    /// for OneUptime Health and with the addresses that the server's email does not reach, once,
    /// and on the on-call page that it was sent for.
    pub(super) async fn record_email_delivery_event_impl(
        &self,
        event: &EmailEvent,
    ) -> Result<u64, DbError> {
        let emails = self.move_email_logs(event).await?;
        let mut moved = 0;
        for email in emails.iter().filter(|email| email.has_moved) {
            moved += 1;
            let project = email.project.map(|id| id.to_string());
            let message = ReportedMessage {
                provider: event.service,
                config: if email.is_of_the_server {
                    DeliveryConfig::Server
                } else {
                    DeliveryConfig::Project
                },
                is_on_call_page: email.page.is_some(),
                project_id: project.as_deref(),
                written_at: Some(email.written_at),
            };
            count_email_event(event, message);
            if email.is_of_the_server {
                let to = event.recipient.as_deref().or(email.to.as_deref());
                self.note_email_health(event, to).await;
            }
        }
        if emails.is_empty() {
            // One of the server's own, which no project's log has: only its mail service is read.
            let message = ReportedMessage {
                provider: event.service,
                config: DeliveryConfig::Server,
                is_on_call_page: false,
                project_id: None,
                written_at: None,
            };
            count_email_event(event, message);
            self.note_email_health(event, event.recipient.as_deref())
                .await;
        }
        let ended = match event.kind {
            EmailDeliveryEventKind::Bounced => Some("Bounced"),
            EmailDeliveryEventKind::HeldBack | EmailDeliveryEventKind::GivenUp => {
                Some("Undelivered")
            }
            EmailDeliveryEventKind::Delivered | EmailDeliveryEventKind::Spam => None,
        };
        if let Some(ended) = ended {
            // Every one that says so, also from before: the event may come again because this
            // could not be written.
            let line = page_failure_line(ended, event.answer.as_deref(), event.code.as_deref());
            let failed = emails.iter().filter(|email| email.says_so);
            for page in failed.filter_map(|email| email.page) {
                self.record_on_call_timeline_provider_report(&page.to_string(), "Error", &line)
                    .await?;
            }
        }
        Ok(moved)
    }
}

/// An email that an event is of, as its log has it.
struct ReportedEmail {
    /// Whether the event was news.
    has_moved: bool,
    /// Whether the log says now what the event does.
    says_so: bool,
    to: Option<String>,
    project: Option<Uuid>,
    /// The notification of an on-call page that it was sent for.
    page: Option<Uuid>,
    /// Whether it went out through the server's own mail service.
    is_of_the_server: bool,
    written_at: DateTime<Utc>,
}
