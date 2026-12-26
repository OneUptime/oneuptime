//! What became of a message that was handed to its provider: written to the message's log, and
//! paid for with the same write. While the database does not take it, it is written again behind
//! whoever sent the message, so nobody waits for it.

use super::{ChannelDispatcher, NotificationAbout, MAX_STATUS_MSG_LEN};
use crate::notices_on_their_way;
use ou_db_pg::announce_insert;
use ou_notifications::email_log::clip_text;
use ou_notifications::project_messaging::{deduct_project_messaging_balance, pay_for_message};
use ou_runtime::again::until_it_works;
use sqlx::{AssertSqlSafe, PgPool};
use std::future::Future;
use std::sync::Arc;
use uuid::Uuid;

/// What became of a message.
#[derive(Debug)]
pub(super) struct WhatBecame {
    pub(super) status: &'static str,
    pub(super) status_message: String,
    /// What its provider knows it by.
    pub(super) provider_id: Option<String>,
    /// What its project pays for it.
    pub(super) cost_cents: i32,
}

impl WhatBecame {
    /// Its provider did not take it.
    pub(super) fn failed(why: &str) -> Self {
        Self {
            status: "Error",
            status_message: why.to_owned(),
            provider_id: None,
            cost_cents: 0,
        }
    }
}

/// The logs that have a message before it is handed to its provider.
#[derive(Debug, Clone, Copy)]
pub(super) enum MessageLog {
    Sms,
    Call,
    WhatsApp,
}

impl MessageLog {
    const fn table(self) -> &'static str {
        match self {
            Self::Sms => "SmsLog",
            Self::Call => "CallLog",
            Self::WhatsApp => "WhatsAppLog",
        }
    }

    /// The log a message got before it is sent. One that could not be written holds no message
    /// up.
    pub(super) fn of_a_message(self, written: Result<Uuid, sqlx::Error>) -> Option<Uuid> {
        if let Err(error) = &written {
            tracing::warn!(table = self.table(), %error, "A message is sent without a log");
        }
        written.ok()
    }

    /// Writes what became of a message, and answers whose message it is. What its provider
    /// reported first stays. A log that has the cost of its message has all of this.
    fn update(self) -> String {
        let table = self.table();
        let (on_its_way, provider_id, cost) = match self {
            Self::Sms => ("Sending", "providerMessageId", "smsCostInUSDCents"),
            Self::Call => ("Calling", "providerCallId", "callCostInUSDCents"),
            Self::WhatsApp => ("Queued", "whatsAppMessageId", "whatsAppCostInUSDCents"),
        };
        format!(
            r#"UPDATE "{table}"
               SET "status" = CASE WHEN "status" = '{on_its_way}' THEN $2 ELSE "status" END,
                   "statusMessage" =
                       CASE WHEN "status" = '{on_its_way}' THEN $3 ELSE "statusMessage" END,
                   "{provider_id}" = COALESCE($4, "{provider_id}"),
                   "{cost}" = $5,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND ("{cost}" = 0 OR $5 = 0)
               RETURNING "projectId""#
        )
    }

    /// Writes it, and takes what the message cost off the project's balance: both, or neither.
    pub(super) async fn write(
        self,
        pool: &PgPool,
        id: Uuid,
        became: &WhatBecame,
    ) -> Result<(), sqlx::Error> {
        let mut write = pool.begin().await?;
        let project: Option<Uuid> = sqlx::query_scalar(AssertSqlSafe(self.update()))
            .bind(id)
            .bind(became.status)
            .bind(clip_text(&became.status_message, MAX_STATUS_MSG_LEN))
            .bind(became.provider_id.as_deref())
            .bind(became.cost_cents)
            .fetch_optional(&mut *write)
            .await?;
        if let Some(project) = project {
            pay_for_message(&mut *write, project, became.cost_cents).await?;
        }
        write.commit().await
    }
}

/// A Telegram message as its log has it. Telegram takes one at once or not at all, so it is
/// logged once that is known.
pub(super) struct TelegramLogEntry {
    pub(super) to_chat_id: String,
    pub(super) from_bot_username: Option<String>,
    pub(super) message_text: String,
    pub(super) attempts: i32,
    pub(super) about: NotificationAbout,
}

impl TelegramLogEntry {
    /// Logs it with what became of it, and takes what it cost off the project's balance: both,
    /// or neither. A log that is there has all of this.
    pub(super) async fn write(
        &self,
        pool: &PgPool,
        id: Uuid,
        project: Uuid,
        became: &WhatBecame,
    ) -> Result<(), sqlx::Error> {
        let about = &self.about;
        let mut write = pool.begin().await?;
        let written = sqlx::query(
            r#"INSERT INTO "TelegramLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toChatId", "fromBotUsername", "messageText", "telegramMessageId",
                   "status", "statusMessage", "telegramCostInUSDCents", "attempts",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "createdByActorType"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6,
                   $7, $8, $9, $10,
                   $11, $12, $13, $14,
                   $15, $16, $17, $18,
                   $19, $20, $21, 'System'
               ) ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(id)
        .bind(project)
        .bind(clip_text(&self.to_chat_id, 100))
        .bind(
            self.from_bot_username
                .as_deref()
                .map(|name| clip_text(name, 100)),
        )
        .bind(&self.message_text)
        .bind(became.provider_id.as_deref())
        .bind(became.status)
        .bind(clip_text(&became.status_message, MAX_STATUS_MSG_LEN))
        .bind(became.cost_cents)
        .bind(self.attempts)
        .bind(about.incident_id)
        .bind(about.alert_id)
        .bind(about.monitor_id)
        .bind(about.scheduled_maintenance_id)
        .bind(about.status_page_id)
        .bind(about.status_page_announcement_id)
        .bind(about.user_id)
        .bind(about.team_id)
        .bind(about.on_call_duty_policy_id)
        .bind(about.on_call_duty_policy_escalation_rule_id)
        .bind(about.on_call_duty_policy_schedule_id)
        .execute(&mut *write)
        .await?;
        if written.rows_affected() > 0 {
            pay_for_message(&mut *write, project, became.cost_cents).await?;
        }
        write.commit().await
    }
}

impl ChannelDispatcher {
    /// Writes what became of a message to its log, and pays for it. `log_id` is `None` where the
    /// log could not be written before the message was sent, and nil where it is about no project.
    pub(super) async fn write_what_became(
        &self,
        log: MessageLog,
        log_id: Option<Uuid>,
        became: WhatBecame,
        about: &NotificationAbout,
    ) {
        let Some(id) = log_id.filter(|id| !id.is_nil()) else {
            // Nothing says whether a charge without a log was made, so it is made once.
            if let Some(project) = about.project_id {
                deduct_project_messaging_balance(&self.pool, project, became.cost_cents).await;
            }
            return;
        };
        let (pool, became) = (self.pool.clone(), Arc::new(became));
        until_taken(log.table(), id, Arc::clone(&became), move || {
            let (pool, became) = (pool.clone(), Arc::clone(&became));
            async move { log.write(&pool, id, &became).await }
        })
        .await;
    }

    /// Logs a Telegram message with what became of it, and pays for it.
    pub(super) async fn log_telegram(&self, message: TelegramLogEntry, became: WhatBecame) {
        let Some(project) = message.about.project_id else {
            return;
        };
        let (id, pool) = (Uuid::new_v4(), self.pool.clone());
        let (message, became) = (Arc::new(message), Arc::new(became));
        until_taken("TelegramLog", id, Arc::clone(&became), move || {
            let (pool, message, became) = (pool.clone(), Arc::clone(&message), Arc::clone(&became));
            async move { message.write(&pool, id, project, &became).await }
        })
        .await;
    }
}

/// Makes `write`, which says in the log `id` what `became` of its message, and starts the
/// workflows that wait for a new log: they hear of it once it says so.
async fn until_taken<F>(
    table: &'static str,
    id: Uuid,
    became: Arc<WhatBecame>,
    write: impl Fn() -> F + Send + 'static,
) where
    F: Future<Output = Result<(), sqlx::Error>> + Send + 'static,
{
    let Err(error) = write().await else {
        announce_insert(table, &[id]).await;
        return;
    };
    tracing::warn!(table, log_id = %id, %error, "What became of a message is not in its log yet");
    notices_on_their_way::start(async move {
        if let Err(error) = until_it_works("saying what became of a message", write).await {
            tracing::error!(
                table,
                log_id = %id,
                status = became.status,
                provider_id = ?became.provider_id,
                cost_cents = became.cost_cents,
                %error,
                "What became of a message could not be written to its log"
            );
        }
        announce_insert(table, &[id]).await;
    });
}
