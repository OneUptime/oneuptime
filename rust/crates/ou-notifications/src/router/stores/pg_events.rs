//! PostgreSQL statements for what comes back from outside: a Telegram chat claimed with a code,
//! a digit pressed on an on-call page, and what became of an email.

use chrono::{DateTime, Utc};
use ou_db_pg::on_call_run_feed::OnCallRunFeedNews;
use ou_db_pg::DbError;
use sqlx::Row;
use uuid::Uuid;

use crate::email_log::clip_text;
use crate::notification_records::{
    record_keypad_answer, KeypadAnswer, KEYPAD_ACKNOWLEDGEMENT_MOVES_ON_FROM,
};
use crate::sending_health::{
    record_server_sending_outcome, ServerSendingChannel, ServerSendingOutcome,
};
use crate::telegram_updates::{
    is_valid_verification_token_shape, is_verification_token_expired,
    mint_unusable_verification_value, TelegramVerificationOutcome,
};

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
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if updated.rows_affected() != 1 {
            return Ok(TelegramVerificationOutcome::AlreadyClaimed);
        }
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
        let Ok(uuid) = parse_uuid(timeline_id) else {
            return Ok(false);
        };
        let row = sqlx::query(
            r#"
            SELECT "userNotificationLogId", "onCallDutyPolicyExecutionLogId", "status"
            FROM "UserOnCallLogTimeline"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        let Some(row) = row else {
            return Ok(false);
        };
        let user_log_id: Option<Uuid> = row.get("userNotificationLogId");
        let exec_log_id: Option<Uuid> = row.get("onCallDutyPolicyExecutionLogId");
        let trimmed = digit.trim();
        // The server's incidents domain answers it as a key pressed on Twilio's call: the
        // notification, then the run and the record, credited to the person.
        if let Some(answers) = self.keypad_answers.get() {
            return match trimmed {
                "1" => {
                    answers
                        .acknowledge(
                            uuid,
                            &KEYPAD_ACKNOWLEDGEMENT_MOVES_ON_FROM,
                            "Acknowledged via phone keypad.",
                        )
                        .await
                }
                "2" | "3" => answers.pass_on(uuid).await,
                _ => Ok(false),
            };
        }
        if trimmed == "1" {
            // Written through the records' service, so the run's chat message and the step's
            // channel list are drawn again, as for a key pressed on Twilio's call.
            let acknowledged = KeypadAnswer::Acknowledged { at: Utc::now() };
            if !record_keypad_answer(
                &self.service,
                uuid,
                acknowledged,
                "Acknowledged via phone keypad.",
            )
            .await?
            {
                return Ok(false);
            }
            if let Some(uid) = user_log_id {
                let _ = sqlx::query(
                    r#"
                    UPDATE "UserOnCallLog"
                    SET "status" = 'Completed',
                        "statusMessage" = 'Acknowledged via phone keypad.',
                        "updatedAt" = NOW()
                    WHERE "_id" = $1 AND "deletedAt" IS NULL
                    "#,
                )
                .bind(uid)
                .execute(&self.pool)
                .await;
            }
            if let Some(eid) = exec_log_id {
                let ended = sqlx::query(
                    r#"
                    UPDATE "OnCallDutyPolicyExecutionLog"
                    SET "status" = 'Execution Completed',
                        "acknowledgedAt" = COALESCE("acknowledgedAt", NOW()),
                        "statusMessage" = 'Acknowledged via phone keypad.',
                        "updatedAt" = NOW()
                    WHERE "_id" = $1
                      AND "deletedAt" IS NULL
                      AND COALESCE("status", '') NOT IN (
                        'Execution Completed',
                        'Execution Completed - No One Notified'
                      )
                    "#,
                )
                .bind(eid)
                .execute(&self.pool)
                .await;
                if matches!(ended, Ok(res) if res.rows_affected() > 0) {
                    self.run_feed
                        .tell_run(eid, OnCallRunFeedNews::StatusWritten)
                        .await;
                }
            }
            return Ok(true);
        }
        if trimmed == "2" || trimmed == "3" {
            let msg = "User passed the page on via phone keypad.";
            if !record_keypad_answer(&self.service, uuid, KeypadAnswer::PassedOn, msg).await? {
                return Ok(false);
            }
            if let Some(uid) = user_log_id {
                let _ = sqlx::query(
                    r#"
                    UPDATE "UserOnCallLog"
                    SET "status" = 'Passed On',
                        "statusMessage" = $2,
                        "updatedAt" = NOW()
                    WHERE "_id" = $1 AND "deletedAt" IS NULL
                    "#,
                )
                .bind(uid)
                .bind(msg)
                .execute(&self.pool)
                .await;
            }
            if let Some(eid) = exec_log_id {
                let _ = sqlx::query(
                    r#"
                    UPDATE "OnCallDutyPolicyExecutionLog"
                    SET "status" = 'Executing',
                        "statusMessage" = $2,
                        "updatedAt" = NOW()
                    WHERE "_id" = $1
                      AND "deletedAt" IS NULL
                      AND COALESCE("status", '') NOT IN (
                        'Execution Completed',
                        'Execution Completed - No One Notified'
                      )
                    "#,
                )
                .bind(eid)
                .bind(msg)
                .execute(&self.pool)
                .await;
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) async fn record_email_delivery_event_impl(
        &self,
        provider: &str,
        kind: EmailDeliveryEventKind,
        message_ids: &[String],
        recipient: Option<&str>,
        detail: Option<&str>,
        code: Option<&str>,
    ) -> Result<u64, DbError> {
        let mut normalized_ids: Vec<String> = Vec::new();
        for raw in message_ids {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            normalized_ids.push(trimmed.to_owned());
            let bare = trimmed.trim_start_matches('<').trim_end_matches('>');
            if !bare.is_empty() && bare != trimmed {
                normalized_ids.push(bare.to_owned());
            }
            if let Some((prefix, _)) = bare.split_once('.') {
                if !prefix.is_empty() && !normalized_ids.iter().any(|x| x == prefix) {
                    normalized_ids.push(prefix.to_owned());
                }
            }
        }
        if normalized_ids.is_empty() {
            return Ok(0);
        }
        let target_status = match kind {
            EmailDeliveryEventKind::Delivered => "Delivered",
            EmailDeliveryEventKind::Bounced => "Bounced",
            EmailDeliveryEventKind::Spam => "Marked as Spam",
        };
        let allowed_prev: &[&str] = match kind {
            EmailDeliveryEventKind::Delivered => &["Success"],
            EmailDeliveryEventKind::Bounced | EmailDeliveryEventKind::Spam => {
                &["Success", "Delivered"]
            }
        };
        let status_msg = match (detail, code) {
            (Some(d), Some(c)) if !d.is_empty() && !c.is_empty() => {
                format!("{provider}: {d} ({c})")
            }
            (Some(d), _) if !d.is_empty() => format!("{provider}: {d}"),
            (_, Some(c)) if !c.is_empty() => format!("{provider}: {target_status} ({c})"),
            _ => format!("{provider}: {target_status}"),
        };
        let clipped_msg = clip_text(&status_msg, 500);
        let recip = recipient.map(str::trim).filter(|s| !s.is_empty());

        let updated_rows = sqlx::query(
            r#"
            UPDATE "EmailLog"
            SET "status" = $2,
                "statusMessage" = $3,
                "updatedAt" = NOW()
            WHERE "deletedAt" IS NULL
              AND "providerMessageId" = ANY($1)
              AND ($4::text IS NULL OR LOWER("toEmail") = LOWER($4))
              AND COALESCE("status", '') = ANY($5)
            RETURNING "_id", "userOnCallLogTimelineId", "projectSmtpConfigId", "projectId",
                      "createdAt"
            "#,
        )
        .bind(&normalized_ids)
        .bind(target_status)
        .bind(&clipped_msg)
        .bind(recip)
        .bind(allowed_prev)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let count = updated_rows.len() as u64;
        for row in &updated_rows {
            // How the mail service said it ended, for OneUptime Health > Delivery: counted as an
            // email of the server's own settings, as only theirs keep the mail service's id,
            // once, by the event that moved its log (`EmailEventRecorder.count`).
            let project_id = row
                .get::<Option<Uuid>, _>("projectId")
                .map(|id| id.to_string());
            crate::delivery_reports::count_email_event(
                kind == EmailDeliveryEventKind::Delivered,
                kind == EmailDeliveryEventKind::Spam,
                crate::delivery_reports::ReportedMessage {
                    provider: crate::delivery_reports::email_event_provider(provider),
                    config: ou_delivery_ledger::DeliveryConfig::Server,
                    is_on_call_page: row
                        .get::<Option<Uuid>, _>("userOnCallLogTimelineId")
                        .is_some(),
                    project_id: project_id.as_deref(),
                    written_at: row
                        .try_get::<Option<DateTime<Utc>>, _>("createdAt")
                        .ok()
                        .flatten(),
                },
                crate::delivery_reports::bounce_reason(code, detail),
            );
            let is_server_email = row.get::<Option<Uuid>, _>("projectSmtpConfigId").is_none();
            if is_server_email {
                let outcome = match kind {
                    EmailDeliveryEventKind::Delivered => {
                        ServerSendingOutcome::success(ServerSendingChannel::Email)
                    }
                    EmailDeliveryEventKind::Bounced | EmailDeliveryEventKind::Spam => {
                        ServerSendingOutcome::recipient_refusal(
                            ServerSendingChannel::Email,
                            recip.unwrap_or(""),
                            &clipped_msg,
                            code.map(str::to_owned),
                        )
                    }
                };
                let _ = record_server_sending_outcome(&self.pool, &outcome).await;
            }
        }
        if kind == EmailDeliveryEventKind::Bounced {
            // Every one that says so, also from before: the event may come again because this
            // could not be written.
            let pages: Vec<Uuid> = sqlx::query_scalar(
                r#"
                SELECT DISTINCT "userOnCallLogTimelineId" FROM "EmailLog"
                WHERE "deletedAt" IS NULL
                  AND "providerMessageId" = ANY($1)
                  AND ($2::text IS NULL OR LOWER("toEmail") = LOWER($2))
                  AND "status" = 'Bounced'
                  AND "userOnCallLogTimelineId" IS NOT NULL
                "#,
            )
            .bind(&normalized_ids)
            .bind(recip)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            let line = page_bounce_line(detail, code);
            for page in pages {
                self.record_on_call_timeline_provider_report(&page.to_string(), "Error", &line)
                    .await?;
            }
        }
        Ok(count)
    }
}
