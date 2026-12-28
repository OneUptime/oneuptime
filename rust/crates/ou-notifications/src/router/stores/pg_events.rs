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

fn row_id(row: &sqlx::postgres::PgRow, table: &'static str) -> Result<Uuid, DbError> {
    row.try_get("_id")
        .map_err(|e| DbError::Database(format!("Failed reading {table}._id: {e}")))
}

fn row_col_err(
    table: &'static str,
    id: Uuid,
    col: &'static str,
) -> impl FnOnce(sqlx::Error) -> DbError {
    move |e| DbError::Database(format!("Failed reading {table}.{col} (id {id}): {e}"))
}

fn email_log_from_row(
    log: &sqlx::postgres::PgRow,
    from: &[&str],
    next: &str,
) -> Result<(Uuid, Option<String>, ReportedEmail), DbError> {
    let id = row_id(log, "EmailLog")?;
    let status: Option<String> = log
        .try_get("status")
        .map_err(row_col_err("EmailLog", id, "status"))?;
    let status_str = status.as_deref().unwrap_or_default();
    let has_moved = from.contains(&status_str);
    let before: Option<String> = if has_moved {
        log.try_get("statusMessage")
            .map_err(row_col_err("EmailLog", id, "statusMessage"))?
    } else {
        None
    };
    let to: Option<String> = log
        .try_get("toEmail")
        .map_err(row_col_err("EmailLog", id, "toEmail"))?;
    let project: Option<Uuid> =
        log.try_get("projectId")
            .map_err(row_col_err("EmailLog", id, "projectId"))?;
    let page: Option<Uuid> = log.try_get("userOnCallLogTimelineId").map_err(row_col_err(
        "EmailLog",
        id,
        "userOnCallLogTimelineId",
    ))?;
    let smtp_config_id: Option<Uuid> = log.try_get("projectSmtpConfigId").map_err(row_col_err(
        "EmailLog",
        id,
        "projectSmtpConfigId",
    ))?;
    let written_at: DateTime<Utc> =
        log.try_get("createdAt")
            .map_err(row_col_err("EmailLog", id, "createdAt"))?;
    Ok((
        id,
        before,
        ReportedEmail {
            has_moved,
            says_so: has_moved || status_str == next,
            to,
            project,
            page,
            is_of_the_server: smtp_config_id.is_none(),
            written_at,
        },
    ))
}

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
        let id = row_id(&row, "UserTelegram")?;
        let project_id: Option<Uuid> =
            row.try_get("projectId")
                .map_err(row_col_err("UserTelegram", id, "projectId"))?;
        let user_id: Option<Uuid> =
            row.try_get("userId")
                .map_err(row_col_err("UserTelegram", id, "userId"))?;
        let (Some(project_id), Some(user_id)) = (project_id, user_id) else {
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
        let is_bound =
            match claimed {
                Some(row) => {
                    let is_verified: Option<bool> = row
                        .try_get("isVerified")
                        .map_err(row_col_err("UserTelegram", id, "isVerified"))?;
                    let bound_chat_id: Option<String> = row
                        .try_get("telegramChatId")
                        .map_err(row_col_err("UserTelegram", id, "telegramChatId"))?;
                    is_verified == Some(true) && bound_chat_id.as_deref() == Some(chat_id)
                }
                None => false,
            };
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
            let (id, before, reported) = email_log_from_row(log, from, next)?;
            if reported.has_moved {
                sqlx::query(
                    r#"UPDATE "EmailLog"
                       SET "status" = $2, "statusMessage" = $3, "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .bind(next)
                .bind(event.log_message(before.as_deref().unwrap_or_default()))
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
            emails.push(reported);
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

#[cfg(test)]
mod row_get_tests {
    use std::sync::Arc;

    use chrono::{DateTime, Duration, Utc};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_delivery_ledger::DeliveryProvider;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn verification_token(issued_at: DateTime<Utc>) -> String {
        const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let mut n = u64::try_from(issued_at.timestamp()).unwrap_or(0);
        let mut ts = [b'0'; 8];
        for slot in ts.iter_mut().rev() {
            *slot = DIGITS[(n % 36) as usize];
            n /= 36;
        }
        format!(
            "{}_{}",
            std::str::from_utf8(&ts).unwrap_or("00000000"),
            "A".repeat(43)
        )
    }

    #[tokio::test]
    async fn pg_events_readers_handle_nullable_columns_and_return_errors_without_panicking(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let store = PgNotificationDataStore::new(pool.clone(), service);

        let project_id = Uuid::new_v4();
        let telegram_id = Uuid::new_v4();
        let email_log_id = Uuid::new_v4();
        let token = verification_token(Utc::now() - Duration::seconds(5));

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Null Events Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("ne-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        // UserTelegram with NULL userId and NULL telegramChatId does not panic.
        sqlx::query(
            r#"INSERT INTO "UserTelegram" (
                   "_id", "version", "projectId", "userId", "telegramChatId",
                   "isVerified", "verificationCode"
               ) VALUES ($1, 1, $2, NULL, NULL, FALSE, $3)"#,
        )
        .bind(telegram_id)
        .bind(project_id)
        .bind(&token)
        .execute(&pool)
        .await?;

        let outcome = store
            .claim_telegram_verification_code_impl(&token, "chat-null-test", 15)
            .await?;
        assert!(matches!(outcome, TelegramVerificationOutcome::Invalid));

        // EmailLog with every nullable column NULL does not panic and moves cleanly.
        let message_id = format!("<null-events-{}@example.test>", email_log_id.simple());
        sqlx::query(
            r#"INSERT INTO "EmailLog" (
                   "_id", "version", "projectId", "subject", "status",
                   "toEmail", "statusMessage", "projectSmtpConfigId",
                   "userOnCallLogTimelineId", "providerMessageId"
               ) VALUES ($1, 1, $2, 'Subj', 'Success', NULL, NULL, NULL, NULL, $3)"#,
        )
        .bind(email_log_id)
        .bind(project_id)
        .bind(&message_id)
        .execute(&pool)
        .await?;

        let event = EmailEvent {
            service: DeliveryProvider::SendGrid,
            kind: EmailDeliveryEventKind::Delivered,
            message_ids: vec![message_id],
            recipient: None,
            answer: None,
            code: None,
            reply_code: None,
            at: Some(Utc::now()),
        };
        let moved = store.move_email_logs(&event).await?;
        assert_eq!(moved.len(), 1);
        assert!(moved[0].has_moved);
        assert!(moved[0].to.is_none());
        assert!(moved[0].page.is_none());
        assert!(moved[0].is_of_the_server);

        // Missing or mismatched columns return structured DbError naming table and column.
        let missing_id_row = sqlx::query(r#"SELECT 1 AS "wrong""#)
            .fetch_one(&pool)
            .await?;
        let missing_err = email_log_from_row(&missing_id_row, &["Success"], "Delivered")
            .err()
            .ok_or("expected missing _id error")?;
        assert!(
            missing_err.to_string().contains("EmailLog._id"),
            "{missing_err}"
        );

        let wrong_type_row = sqlx::query(r#"SELECT $1::uuid AS "_id", 123::int AS "status""#)
            .bind(email_log_id)
            .fetch_one(&pool)
            .await?;
        let wrong_err = email_log_from_row(&wrong_type_row, &["Success"], "Delivered")
            .err()
            .ok_or("expected wrong status type error")?;
        let wrong_msg = wrong_err.to_string();
        assert!(
            wrong_msg.contains("EmailLog.status") && wrong_msg.contains(&email_log_id.to_string()),
            "{wrong_msg}"
        );

        Ok(())
    }
}
