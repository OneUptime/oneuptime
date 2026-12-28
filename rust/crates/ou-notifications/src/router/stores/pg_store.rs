//! `NotificationDataStore` PostgreSQL implementation on `PgNotificationDataStore`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_auth::way_to_be_paged::WayToBePaged;
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService, UpdateBy,
};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::delivery_health::ServerDeliveryReport;
use crate::email_log::clip_text;
use crate::messaging_push::MessagingError;
use crate::notification_records::{
    record_provider_report, record_send_result_via_service, PROVIDER_REPORT_MOVES_ON_FROM,
};
use crate::project_messaging::detects_voicemail;
use crate::push_support::{
    deactivate_gone_push_device, load_or_create_vapid_keys_via_service, VapidKeyPair,
};
use crate::sending_health::{
    record_server_delivery, record_server_sending_outcome, ServerSendingOutcome,
};
use crate::telegram_updates::TelegramVerificationOutcome;
use crate::telephony_config::ServerTelephonyConfig;
use crate::user_notification_rule_defaults::VerifiedNotificationMethod;

use super::*;

/// What the log of a call or a message says became of it, no longer than its column takes: a
/// provider's words can be, and the log would not be written at all.
fn log_words(said: Option<&str>) -> Option<String> {
    said.map(|said| clip_text(said, 500))
}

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

fn sms_log_of(row: &sqlx::postgres::PgRow) -> Result<SmsLogCallbackRecord, DbError> {
    let id = row_id(row, "SmsLog")?;
    let project_id: Option<Uuid> =
        row.try_get("projectId")
            .map_err(row_col_err("SmsLog", id, "projectId"))?;
    let user_on_call_log_timeline_id: Option<Uuid> = row
        .try_get("userOnCallLogTimelineId")
        .map_err(row_col_err("SmsLog", id, "userOnCallLogTimelineId"))?;
    let created_at: Option<DateTime<Utc>> =
        row.try_get("createdAt")
            .map_err(row_col_err("SmsLog", id, "createdAt"))?;
    Ok(SmsLogCallbackRecord {
        id: id.to_string(),
        project_id: project_id.map(|u| u.to_string()),
        status: row
            .try_get("status")
            .map_err(row_col_err("SmsLog", id, "status"))?,
        status_callback_token: row.try_get("statusCallbackToken").map_err(row_col_err(
            "SmsLog",
            id,
            "statusCallbackToken",
        ))?,
        user_on_call_log_timeline_id: user_on_call_log_timeline_id.map(|u| u.to_string()),
        from_number: row
            .try_get("fromNumber")
            .map_err(row_col_err("SmsLog", id, "fromNumber"))?,
        to_number: row
            .try_get("toNumber")
            .map_err(row_col_err("SmsLog", id, "toNumber"))?,
        created_at,
    })
}

fn call_log_of(row: &sqlx::postgres::PgRow) -> Result<CallLogCallbackRecord, DbError> {
    let id = row_id(row, "CallLog")?;
    let project_id: Option<Uuid> =
        row.try_get("projectId")
            .map_err(row_col_err("CallLog", id, "projectId"))?;
    let user_on_call_log_timeline_id: Option<Uuid> = row
        .try_get("userOnCallLogTimelineId")
        .map_err(row_col_err("CallLog", id, "userOnCallLogTimelineId"))?;
    let created_at: Option<DateTime<Utc>> =
        row.try_get("createdAt")
            .map_err(row_col_err("CallLog", id, "createdAt"))?;
    Ok(CallLogCallbackRecord {
        id: id.to_string(),
        project_id: project_id.map(|u| u.to_string()),
        provider_type: row.try_get("providerType").map_err(row_col_err(
            "CallLog",
            id,
            "providerType",
        ))?,
        status: row
            .try_get("status")
            .map_err(row_col_err("CallLog", id, "status"))?,
        status_message: row.try_get("statusMessage").map_err(row_col_err(
            "CallLog",
            id,
            "statusMessage",
        ))?,
        status_callback_token: row.try_get("statusCallbackToken").map_err(row_col_err(
            "CallLog",
            id,
            "statusCallbackToken",
        ))?,
        user_on_call_log_timeline_id: user_on_call_log_timeline_id.map(|u| u.to_string()),
        from_number: row
            .try_get("fromNumber")
            .map_err(row_col_err("CallLog", id, "fromNumber"))?,
        to_number: row
            .try_get("toNumber")
            .map_err(row_col_err("CallLog", id, "toNumber"))?,
        created_at,
    })
}

#[async_trait]
impl NotificationDataStore for PgNotificationDataStore {
    fn pg_pool(&self) -> Option<&PgPool> {
        Some(&self.pool)
    }

    fn pg_service(&self) -> Option<&Arc<PgService>> {
        Some(&self.service)
    }

    async fn find_call_sms_config(
        &self,
        config_id: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
        let Ok(uuid) = parse_uuid(config_id) else {
            return Ok(None);
        };
        let table = find_table("ProjectCallSMSConfig")
            .ok_or_else(|| DbError::Database("ProjectCallSMSConfig table missing".to_owned()))?;
        let row = self
            .service
            .find_one_by_id(table, uuid, None, &InteractionProps::root())
            .await?;
        Ok(row.as_ref().and_then(call_sms_config_of))
    }

    async fn list_project_twilio_auth_tokens(
        &self,
        project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        let table = find_table("ProjectCallSMSConfig")
            .ok_or_else(|| DbError::Database("ProjectCallSMSConfig table missing".to_owned()))?;
        let mut query = Map::new();
        query.insert("projectId".to_owned(), Value::String(project_id.to_owned()));
        let mut select = Map::new();
        select.insert("twilioAuthToken".to_owned(), Value::Bool(true));
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                100,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let mut tokens = Vec::new();
        for row in &found.rows {
            if let Some(tok) = pg_string_field(row, "twilioAuthToken") {
                if !tokens.contains(&tok) {
                    tokens.push(tok);
                }
            }
        }
        Ok(tokens)
    }

    async fn check_call_sms_config_plan(&self, props: &InteractionProps) -> Result<(), DbError> {
        let table = find_table("ProjectCallSMSConfig").ok_or_else(no_call_sms_config_table)?;
        let create = DatabaseRequestType::Create;
        let rbac = self.service.rbac();
        rbac.check_billing_permissions(table, props, create, None)
    }

    async fn call_sms_config_to_test(
        &self,
        config_id: &str,
        props: &InteractionProps,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
        let Ok(id) = parse_uuid(config_id) else {
            return Ok(None);
        };
        let table = find_table("ProjectCallSMSConfig").ok_or_else(no_call_sms_config_table)?;
        let mut select = Map::new();
        select.insert("_id".to_owned(), Value::Bool(true));
        let is_readable = self
            .service
            .find_one_by_id(table, id, Some(&select), props)
            .await?
            .is_some();
        if !is_readable {
            return Ok(None);
        }
        // Read as OneUptime only now, for the credentials the send needs.
        self.find_call_sms_config(config_id).await
    }

    async fn project_channel_is_on(&self, project_id: &str, calls: bool) -> Result<bool, DbError> {
        let Ok(id) = parse_uuid(project_id) else {
            return Ok(false);
        };
        let is_on: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT CASE WHEN $2 THEN "enableCallNotifications" ELSE "enableSmsNotifications" END
               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(calls)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(is_on.flatten().unwrap_or(false))
    }

    async fn create_sms_log(&self, record: &NewSmsLog) -> Result<String, DbError> {
        let id = Uuid::now_v7();
        let now: DateTime<Utc> = Utc::now();
        sqlx::query(
            r#"
            INSERT INTO "SmsLog" (
                "_id", "projectId", "toNumber", "fromNumber", "smsText",
                "status", "statusMessage", "providerType", "providerMessageId",
                "statusCallbackToken", "userOnCallLogTimelineId", "incidentId",
                "alertId", "scheduledMaintenanceId", "statusPageId",
                "statusPageAnnouncementId", "userId", "onCallDutyPolicyId",
                "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId",
                "teamId", "smsCostInUSDCents", "createdAt", "updatedAt", "version",
                "createdByActorType"
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9,
                $10, $11, $12,
                $13, $14, $15,
                $16, $17, $18,
                $19, $20,
                $21, $22, $23, $23, 1, 'System'
            )
            "#,
        )
        .bind(id)
        .bind(parse_opt_uuid(record.project_id.as_ref()))
        .bind(&record.to_number)
        .bind(record.from_number.as_deref())
        .bind(&record.sms_text)
        .bind(&record.status)
        .bind(log_words(record.status_message.as_deref()))
        .bind(record.provider_type.as_deref())
        .bind(record.provider_message_id.as_deref())
        .bind(record.status_callback_token.as_deref())
        .bind(parse_opt_uuid(record.user_on_call_log_timeline_id.as_ref()))
        .bind(parse_opt_uuid(record.incident_id.as_ref()))
        .bind(parse_opt_uuid(record.alert_id.as_ref()))
        .bind(parse_opt_uuid(record.scheduled_maintenance_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_announcement_id.as_ref()))
        .bind(parse_opt_uuid(record.user_id.as_ref()))
        .bind(parse_opt_uuid(record.on_call_duty_policy_id.as_ref()))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_escalation_rule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_schedule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(record.team_id.as_ref()))
        .bind(record.sms_cost_in_usd_cents.unwrap_or(0))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        // One on its way is told of once it says what became of it (`tell_of_log`).
        if record.status != "Sending" {
            self.service.announce_insert("SmsLog", &[id]).await;
        }
        Ok(id.to_string())
    }

    async fn create_telegram_log(&self, record: &NewMessageLog) -> Result<Option<String>, DbError> {
        let Some(project_id) = parse_opt_uuid(record.project_id.as_ref()) else {
            return Ok(None);
        };
        let id = Uuid::now_v7();
        sqlx::query(
            r#"INSERT INTO "TelegramLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toChatId", "fromBotUsername", "messageText", "telegramMessageId",
                   "status", "statusMessage", "telegramCostInUSDCents",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "createdByActorType"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6,
                   $7, $8, $9,
                   $10, $11, $12, $13,
                   $14, $15, $16, $17,
                   $18, $19, $20, 'System'
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&record.to)
        .bind(record.from.as_deref())
        .bind(&record.message_text)
        .bind(record.provider_message_id.as_deref())
        .bind(&record.status)
        .bind(log_words(record.status_message.as_deref()))
        .bind(record.cost_in_usd_cents)
        .bind(parse_opt_uuid(record.incident_id.as_ref()))
        .bind(parse_opt_uuid(record.alert_id.as_ref()))
        .bind(parse_opt_uuid(record.monitor_id.as_ref()))
        .bind(parse_opt_uuid(record.scheduled_maintenance_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_announcement_id.as_ref()))
        .bind(parse_opt_uuid(record.user_id.as_ref()))
        .bind(parse_opt_uuid(record.team_id.as_ref()))
        .bind(parse_opt_uuid(record.on_call_duty_policy_id.as_ref()))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_escalation_rule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_schedule_id.as_ref(),
        ))
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        self.service.announce_insert("TelegramLog", &[id]).await;
        Ok(Some(id.to_string()))
    }

    async fn create_whatsapp_log(&self, record: &NewMessageLog) -> Result<Option<String>, DbError> {
        let Some(project_id) = parse_opt_uuid(record.project_id.as_ref()) else {
            return Ok(None);
        };
        let id = Uuid::now_v7();
        sqlx::query(
            r#"INSERT INTO "WhatsAppLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toNumber", "fromNumber", "messageText", "whatsAppMessageId",
                   "status", "statusMessage", "whatsAppCostInUSDCents",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "userOnCallLogTimelineId", "createdByActorType"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6,
                   $7, $8, $9,
                   $10, $11, $12, $13,
                   $14, $15, $16, $17,
                   $18, $19, $20, $21, 'System'
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&record.to)
        .bind(record.from.as_deref())
        .bind(&record.message_text)
        .bind(record.provider_message_id.as_deref())
        .bind(&record.status)
        .bind(log_words(record.status_message.as_deref()))
        .bind(record.cost_in_usd_cents)
        .bind(parse_opt_uuid(record.incident_id.as_ref()))
        .bind(parse_opt_uuid(record.alert_id.as_ref()))
        .bind(parse_opt_uuid(record.monitor_id.as_ref()))
        .bind(parse_opt_uuid(record.scheduled_maintenance_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_announcement_id.as_ref()))
        .bind(parse_opt_uuid(record.user_id.as_ref()))
        .bind(parse_opt_uuid(record.team_id.as_ref()))
        .bind(parse_opt_uuid(record.on_call_duty_policy_id.as_ref()))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_escalation_rule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_schedule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(record.user_on_call_log_timeline_id.as_ref()))
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        self.service.announce_insert("WhatsAppLog", &[id]).await;
        Ok(Some(id.to_string()))
    }

    async fn find_sms_log_for_callback(
        &self,
        sms_log_id: &str,
    ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
        let Ok(uuid) = parse_uuid(sms_log_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "status", "statusCallbackToken", "userOnCallLogTimelineId",
                   "fromNumber", "toNumber", "createdAt"
            FROM "SmsLog"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        row.as_ref().map(sms_log_of).transpose()
    }

    async fn update_sms_log_status(
        &self,
        sms_log_id: &str,
        status: &str,
        status_message: Option<&str>,
        error_code: Option<&str>,
    ) -> Result<(), DbError> {
        let uuid = parse_uuid(sms_log_id)?;
        sqlx::query(
            r#"
            UPDATE "SmsLog"
            SET "status" = $2,
                "statusMessage" = COALESCE($3, "statusMessage"),
                "errorCode" = COALESCE($4, "errorCode"),
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(status)
        .bind(log_words(status_message))
        .bind(error_code)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn move_sms_log_status(
        &self,
        sms_log_id: &str,
        from: Option<&str>,
        status: &str,
        status_message: Option<&str>,
        error_code: Option<&str>,
    ) -> Result<bool, DbError> {
        let uuid = parse_uuid(sms_log_id)?;
        let moved = sqlx::query(
            r#"
            UPDATE "SmsLog"
            SET "status" = $2,
                "statusMessage" = COALESCE($3, "statusMessage"),
                "errorCode" = COALESCE($4, "errorCode"),
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
              AND "status" IS NOT DISTINCT FROM $5
            "#,
        )
        .bind(uuid)
        .bind(status)
        .bind(log_words(status_message))
        .bind(error_code)
        .bind(from)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(moved.rows_affected() == 1)
    }

    async fn create_call_log(&self, record: &NewCallLog) -> Result<String, DbError> {
        let id = Uuid::now_v7();
        let now: DateTime<Utc> = Utc::now();
        sqlx::query(
            r#"
            INSERT INTO "CallLog" (
                "_id", "projectId", "toNumber", "fromNumber", "callData",
                "status", "statusMessage", "providerType", "providerCallId",
                "statusCallbackToken", "userOnCallLogTimelineId", "incidentId",
                "alertId", "scheduledMaintenanceId", "statusPageId",
                "statusPageAnnouncementId", "userId", "onCallDutyPolicyId",
                "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId",
                "teamId", "callCostInUSDCents", "createdAt", "updatedAt", "version",
                "createdByActorType"
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9,
                $10, $11, $12,
                $13, $14, $15,
                $16, $17, $18,
                $19, $20,
                $21, $22, $23, $23, 1, 'System'
            )
            "#,
        )
        .bind(id)
        .bind(parse_opt_uuid(record.project_id.as_ref()))
        .bind(&record.to_number)
        .bind(record.from_number.as_deref())
        .bind(&record.call_data)
        .bind(&record.status)
        .bind(log_words(record.status_message.as_deref()))
        .bind(record.provider_type.as_deref())
        .bind(record.provider_call_id.as_deref())
        .bind(record.status_callback_token.as_deref())
        .bind(parse_opt_uuid(record.user_on_call_log_timeline_id.as_ref()))
        .bind(parse_opt_uuid(record.incident_id.as_ref()))
        .bind(parse_opt_uuid(record.alert_id.as_ref()))
        .bind(parse_opt_uuid(record.scheduled_maintenance_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_announcement_id.as_ref()))
        .bind(parse_opt_uuid(record.user_id.as_ref()))
        .bind(parse_opt_uuid(record.on_call_duty_policy_id.as_ref()))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_escalation_rule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_schedule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(record.team_id.as_ref()))
        .bind(record.call_cost_in_usd_cents.unwrap_or(0))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        // One on its way is told of once it says what became of it (`tell_of_log`).
        if !matches!(record.status.as_str(), "Calling" | "Sending") {
            self.service.announce_insert("CallLog", &[id]).await;
        }
        Ok(id.to_string())
    }

    async fn tell_of_log(&self, is_call: bool, log_id: &str) {
        let table = if is_call { "CallLog" } else { "SmsLog" };
        if let Ok(id) = parse_uuid(log_id) {
            self.service.announce_insert(table, &[id]).await;
        }
    }

    async fn find_call_log_for_callback(
        &self,
        call_log_id: &str,
    ) -> Result<Option<CallLogCallbackRecord>, DbError> {
        let Ok(uuid) = parse_uuid(call_log_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "status", "statusMessage", "statusCallbackToken",
                   "userOnCallLogTimelineId", "providerType", "fromNumber", "toNumber", "createdAt"
            FROM "CallLog"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        row.as_ref().map(call_log_of).transpose()
    }

    async fn update_call_log_status(
        &self,
        call_log_id: &str,
        status: &str,
        status_message: Option<&str>,
        error_code: Option<&str>,
    ) -> Result<(), DbError> {
        let uuid = parse_uuid(call_log_id)?;
        sqlx::query(
            r#"
            UPDATE "CallLog"
            SET "status" = $2,
                "statusMessage" = COALESCE($3, "statusMessage"),
                "errorCode" = COALESCE($4, "errorCode"),
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(status)
        .bind(log_words(status_message))
        .bind(error_code)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn move_call_log_status(
        &self,
        call_log_id: &str,
        from: Option<&str>,
        status: &str,
        status_message: Option<&str>,
        error_code: Option<&str>,
    ) -> Result<bool, DbError> {
        let uuid = parse_uuid(call_log_id)?;
        let moved = sqlx::query(
            r#"
            UPDATE "CallLog"
            SET "status" = $2,
                "statusMessage" = COALESCE($3, "statusMessage"),
                "errorCode" = COALESCE($4, "errorCode"),
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
              AND "status" IS NOT DISTINCT FROM $5
            "#,
        )
        .bind(uuid)
        .bind(status)
        .bind(log_words(status_message))
        .bind(error_code)
        .bind(from)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(moved.rows_affected() == 1)
    }

    async fn create_webhook_log(&self, record: &NewWebhookLog) -> Result<String, DbError> {
        let Some(project_id) = parse_opt_uuid(record.project_id.as_ref()) else {
            return Ok(Uuid::now_v7().to_string());
        };
        let id = Uuid::now_v7();
        let now: DateTime<Utc> = Utc::now();
        let webhook_url = clip_text(&record.webhook_url, 500);
        let status_message = record.status_message.as_deref().map(|s| clip_text(s, 500));
        sqlx::query(
            r#"
            INSERT INTO "WebhookLog" (
                "_id", "projectId", "webhookUrl", "requestBody",
                "responseStatusCode", "responseBody", "statusMessage",
                "status", "attempts",
                "incidentId", "userId", "alertId", "monitorId",
                "scheduledMaintenanceId", "statusPageId", "statusPageAnnouncementId",
                "teamId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                "onCallDutyPolicyScheduleId",
                "createdAt", "updatedAt", "version", "createdByActorType"
            ) VALUES (
                $1, $2, $3, $4,
                $5, $6, $7,
                $8, $9,
                $10, $11, $12, $13,
                $14, $15, $16,
                $17, $18, $19,
                $20,
                $21, $21, 1, 'System'
            )
            "#,
        )
        .bind(id)
        .bind(project_id)
        .bind(webhook_url)
        .bind(record.request_body.as_deref())
        .bind(record.response_status_code)
        .bind(record.response_body.as_deref())
        .bind(status_message.as_deref())
        .bind(&record.status)
        .bind(record.attempts)
        .bind(parse_opt_uuid(record.incident_id.as_ref()))
        .bind(parse_opt_uuid(record.user_id.as_ref()))
        .bind(parse_opt_uuid(record.alert_id.as_ref()))
        .bind(parse_opt_uuid(record.monitor_id.as_ref()))
        .bind(parse_opt_uuid(record.scheduled_maintenance_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_announcement_id.as_ref()))
        .bind(parse_opt_uuid(record.team_id.as_ref()))
        .bind(parse_opt_uuid(record.on_call_duty_policy_id.as_ref()))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_escalation_rule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_schedule_id.as_ref(),
        ))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        self.service.announce_insert("WebhookLog", &[id]).await;
        Ok(id.to_string())
    }

    async fn create_workspace_log(&self, record: &NewWorkspaceLog) -> Result<String, DbError> {
        let id = Uuid::now_v7();
        let now: DateTime<Utc> = Utc::now();
        sqlx::query(
            r#"
            INSERT INTO "WorkspaceNotificationLog" (
                "_id", "projectId", "workspaceType", "channelId", "channelName",
                "threadId", "message", "status", "statusMessage", "userId",
                "incidentId", "alertId", "createdAt", "updatedAt", "version", "createdByActorType"
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9, $10,
                $11, $12, $13, $13, 1, 'System'
            )
            "#,
        )
        .bind(id)
        .bind(parse_opt_uuid(record.project_id.as_ref()))
        .bind(&record.workspace_type)
        .bind(record.channel_id.as_deref())
        .bind(record.channel_name.as_deref())
        .bind(record.thread_id.as_deref())
        .bind(&record.message)
        .bind(&record.status)
        .bind(record.status_message.as_deref())
        .bind(parse_opt_uuid(record.user_id.as_ref()))
        .bind(parse_opt_uuid(record.incident_id.as_ref()))
        .bind(parse_opt_uuid(record.alert_id.as_ref()))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(id.to_string())
    }

    async fn find_user_contact(&self, user_id: &str) -> Result<Option<UserContactRecord>, DbError> {
        let Ok(uuid) = parse_uuid(user_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "email", "isEmailVerified", "language"
            FROM "User"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        row.map(|r| {
            let id = row_id(&r, "User")?;
            let email: Option<String> = r
                .try_get("email")
                .map_err(row_col_err("User", id, "email"))?;
            let is_email_verified: Option<bool> = r
                .try_get("isEmailVerified")
                .map_err(row_col_err("User", id, "isEmailVerified"))?;
            let language: Option<String> = r
                .try_get("language")
                .map_err(row_col_err("User", id, "language"))?;
            Ok(UserContactRecord {
                id: id.to_string(),
                email,
                is_email_verified: is_email_verified.unwrap_or(false),
                language,
            })
        })
        .transpose()
    }

    async fn list_user_push_devices(
        &self,
        user_id: &str,
    ) -> Result<Vec<UserPushDeviceRecord>, DbError> {
        let Ok(uuid) = parse_uuid(user_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"
            SELECT "_id", "deviceToken", "deviceName", "deviceType"
            FROM "UserPush"
            WHERE "userId" = $1 AND "isVerified" = TRUE AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            "#,
        )
        .bind(uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let mut devices = Vec::with_capacity(rows.len());
        for r in rows {
            let id = row_id(&r, "UserPush")?;
            let token: Option<String> =
                r.try_get("deviceToken")
                    .map_err(row_col_err("UserPush", id, "deviceToken"))?;
            let Some(token) = token.filter(|t| !t.trim().is_empty()) else {
                continue;
            };
            let device_name: Option<String> =
                r.try_get("deviceName")
                    .map_err(row_col_err("UserPush", id, "deviceName"))?;
            let device_type: Option<String> =
                r.try_get("deviceType")
                    .map_err(row_col_err("UserPush", id, "deviceType"))?;
            devices.push(UserPushDeviceRecord {
                id: id.to_string(),
                device_token: token,
                device_name: device_name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| "Unknown Device".to_owned()),
                device_type: device_type.unwrap_or_else(|| "Expo".to_owned()),
            });
        }
        Ok(devices)
    }

    async fn find_server_telegram_bot_token(&self) -> Result<Option<String>, DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Ok(None);
        };
        let mut select = Map::new();
        select.insert("telegramBotToken".to_owned(), Value::Bool(true));
        let Some(row) = self
            .service
            .find_one_by_id(table, Uuid::nil(), Some(&select), &InteractionProps::root())
            .await?
        else {
            return Ok(None);
        };
        Ok(pg_string_field(&row, "telegramBotToken"))
    }

    async fn find_server_whatsapp_credentials(&self) -> Result<Option<(String, String)>, DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Ok(None);
        };
        let mut select = Map::new();
        select.insert("metaWhatsAppAccessToken".to_owned(), Value::Bool(true));
        select.insert("metaWhatsAppPhoneNumberId".to_owned(), Value::Bool(true));
        let Some(row) = self
            .service
            .find_one_by_id(table, Uuid::nil(), Some(&select), &InteractionProps::root())
            .await?
        else {
            return Ok(None);
        };
        let token = pg_string_field(&row, "metaWhatsAppAccessToken");
        let phone_id = pg_string_field(&row, "metaWhatsAppPhoneNumberId");
        Ok(match (token, phone_id) {
            (Some(t), Some(p)) => Some((t, p)),
            _ => None,
        })
    }

    async fn find_workspace_auth_token(
        &self,
        project_id: &str,
        workspace_type: &str,
    ) -> Result<Option<WorkspaceAuthTokenRecord>, DbError> {
        let Ok(_) = parse_uuid(project_id) else {
            return Ok(None);
        };
        let Some(table) = find_table("WorkspaceProjectAuthToken") else {
            return Ok(None);
        };
        let mut query = Map::new();
        query.insert("projectId".to_owned(), Value::String(project_id.to_owned()));
        query.insert(
            "workspaceType".to_owned(),
            Value::String(workspace_type.to_owned()),
        );
        let mut select = Map::new();
        select.insert("authToken".to_owned(), Value::Bool(true));
        select.insert("miscData".to_owned(), Value::Bool(true));
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let Some(row) = found.rows.first() else {
            return Ok(None);
        };
        let Some(auth_token) = pg_string_field(row, "authToken") else {
            return Ok(None);
        };
        let service_url = row
            .get("miscData")
            .and_then(Value::as_object)
            .and_then(|misc| {
                misc.get("serviceUrl")
                    .or_else(|| misc.get("service_url"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Ok(Some(WorkspaceAuthTokenRecord {
            auth_token,
            service_url,
        }))
    }

    async fn list_call_sms_configs_by_provider(
        &self,
        project_id: Option<&str>,
        provider_type: &str,
    ) -> Result<Vec<ProjectCallSmsConfigRecord>, DbError> {
        let Some(table) = find_table("ProjectCallSMSConfig") else {
            return Ok(Vec::new());
        };
        let mut query = Map::new();
        query.insert(
            "providerType".to_owned(),
            Value::String(provider_type.to_owned()),
        );
        if let Some(pid) = project_id {
            if parse_uuid(pid).is_err() {
                return Ok(Vec::new());
            }
            query.insert("projectId".to_owned(), Value::String(pid.to_owned()));
        }
        // Every project's config, as Node read them (`LIMIT_MAX`): a callback's secret may be the
        // last project's.
        let found = self
            .service
            .find_by(
                table,
                query,
                None,
                None,
                0,
                ou_wire::LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found.rows.iter().filter_map(call_sms_config_of).collect())
    }

    async fn find_sms_log_by_provider_message_id(
        &self,
        provider_message_id: &str,
    ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
        let trimmed = provider_message_id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "status", "statusCallbackToken", "userOnCallLogTimelineId",
                   "fromNumber", "toNumber", "createdAt"
            FROM "SmsLog"
            WHERE "providerMessageId" = $1 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1
            "#,
        )
        .bind(trimmed)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        row.as_ref().map(sms_log_of).transpose()
    }

    async fn find_call_log_by_provider_call_id(
        &self,
        provider_call_id: &str,
    ) -> Result<Option<CallLogCallbackRecord>, DbError> {
        let trimmed = provider_call_id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "status", "statusMessage", "statusCallbackToken",
                   "userOnCallLogTimelineId", "providerType", "fromNumber", "toNumber", "createdAt"
            FROM "CallLog"
            WHERE "providerCallId" = $1 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1
            "#,
        )
        .bind(trimmed)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        row.as_ref().map(call_log_of).transpose()
    }

    async fn find_call_log_call_data(&self, call_log_id: &str) -> Result<Option<Value>, DbError> {
        let Ok(uuid) = parse_uuid(call_log_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "callData"
            FROM "CallLog"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        row.map(|r| {
            r.try_get::<Option<Value>, _>("callData")
                .map_err(row_col_err("CallLog", uuid, "callData"))
        })
        .transpose()
        .map(Option::flatten)
    }

    async fn set_sms_log_provider_message_id(
        &self,
        sms_log_id: &str,
        provider_message_id: &str,
    ) -> Result<(), DbError> {
        let Ok(uuid) = parse_uuid(sms_log_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"
            UPDATE "SmsLog"
            SET "providerMessageId" = $2, "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(provider_message_id)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn set_call_log_provider_call_id(
        &self,
        call_log_id: &str,
        provider_call_id: &str,
    ) -> Result<(), DbError> {
        let Ok(uuid) = parse_uuid(call_log_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"
            UPDATE "CallLog"
            SET "providerCallId" = $2, "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(provider_call_id)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn is_project_voicemail_detection_enabled(
        &self,
        project_id: &str,
    ) -> Result<bool, DbError> {
        let Ok(uuid) = parse_uuid(project_id) else {
            return Ok(true);
        };
        let is_on = detects_voicemail(&self.pool, uuid).await;
        is_on.map_err(|error| DbError::Database(error.to_string()))
    }

    async fn set_sms_log_cost(
        &self,
        sms_log_id: &str,
        cost_in_usd_cents: i32,
    ) -> Result<(), DbError> {
        let uuid = parse_uuid(sms_log_id)?;
        sqlx::query(
            r#"
            UPDATE "SmsLog"
            SET "smsCostInUSDCents" = $2, "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(cost_in_usd_cents)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn set_call_log_cost(
        &self,
        call_log_id: &str,
        cost_in_usd_cents: i32,
    ) -> Result<(), DbError> {
        let uuid = parse_uuid(call_log_id)?;
        sqlx::query(
            r#"
            UPDATE "CallLog"
            SET "callCostInUSDCents" = $2, "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(cost_in_usd_cents)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn project_name(&self, project_id: &str) -> Result<Option<String>, DbError> {
        crate::project_messaging::project_name(&self.pool, parse_uuid(project_id)?)
            .await
            .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn load_server_telephony_config(&self) -> Result<ServerTelephonyConfig, DbError> {
        let settings = self.settings()?;
        ServerTelephonyConfig::read_through(&self.service, &settings).await
    }

    async fn load_global_telegram_config(&self) -> Result<GlobalTelegramConfig, DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Ok(GlobalTelegramConfig::default());
        };
        let Some(row) = self
            .service
            .find_one_by_id(table, Uuid::nil(), None, &InteractionProps::root())
            .await?
        else {
            return Ok(GlobalTelegramConfig::default());
        };
        Ok(GlobalTelegramConfig {
            bot_token: pg_string_field(&row, "telegramBotToken"),
            bot_username: pg_string_field(&row, "telegramBotUsername"),
            webhook_secret_token: pg_string_field(&row, "telegramWebhookSecretToken"),
            poll_for_updates: row
                .get("telegramPollForUpdates")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    async fn save_global_telegram_config(
        &self,
        bot_token: Option<&str>,
        bot_username: Option<&str>,
        webhook_secret_token: Option<&str>,
        poll_for_updates: Option<bool>,
    ) -> Result<(), DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Err(DbError::Database("GlobalConfig table missing".to_owned()));
        };
        let mut data = Map::new();
        if let Some(tok) = bot_token {
            data.insert("telegramBotToken".to_owned(), Value::String(tok.to_owned()));
        }
        if let Some(user) = bot_username {
            data.insert(
                "telegramBotUsername".to_owned(),
                Value::String(user.to_owned()),
            );
        }
        if let Some(sec) = webhook_secret_token {
            data.insert(
                "telegramWebhookSecretToken".to_owned(),
                Value::String(sec.to_owned()),
            );
        }
        if let Some(poll) = poll_for_updates {
            data.insert("telegramPollForUpdates".to_owned(), Value::Bool(poll));
        }
        if data.is_empty() {
            return Ok(());
        }
        let mut query = Map::new();
        query.insert("_id".to_owned(), Value::String(Uuid::nil().to_string()));
        self.service
            .update_by(table, UpdateBy::new(query, data, InteractionProps::root()))
            .await?;
        Ok(())
    }

    async fn load_global_whatsapp_config(&self) -> Result<GlobalWhatsAppConfig, DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Ok(GlobalWhatsAppConfig::default());
        };
        let Some(row) = self
            .service
            .find_one_by_id(table, Uuid::nil(), None, &InteractionProps::root())
            .await?
        else {
            return Ok(GlobalWhatsAppConfig::default());
        };
        Ok(GlobalWhatsAppConfig {
            access_token: pg_string_field(&row, "metaWhatsAppAccessToken"),
            phone_number_id: pg_string_field(&row, "metaWhatsAppPhoneNumberId"),
            business_account_id: pg_string_field(&row, "metaWhatsAppBusinessAccountId"),
            app_secret: pg_string_field(&row, "metaWhatsAppAppSecret"),
            webhook_verify_token: pg_string_field(&row, "metaWhatsAppWebhookVerifyToken"),
        })
    }

    async fn save_global_whatsapp_config(
        &self,
        changes: &GlobalWhatsAppConfig,
    ) -> Result<(), DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Err(DbError::Database("GlobalConfig table missing".to_owned()));
        };
        let data: PgRow = [
            ("metaWhatsAppAccessToken", &changes.access_token),
            ("metaWhatsAppPhoneNumberId", &changes.phone_number_id),
            (
                "metaWhatsAppBusinessAccountId",
                &changes.business_account_id,
            ),
            ("metaWhatsAppAppSecret", &changes.app_secret),
            (
                "metaWhatsAppWebhookVerifyToken",
                &changes.webhook_verify_token,
            ),
        ]
        .into_iter()
        .filter_map(|(column, value)| Some((column.to_owned(), Value::String(value.clone()?))))
        .collect();
        let mut query = Map::new();
        query.insert("_id".to_owned(), Value::String(Uuid::nil().to_string()));
        let written = self
            .service
            .update_by(table, UpdateBy::new(query, data, InteractionProps::root()))
            .await?;
        if written == 0 {
            return Err(DbError::BadData("Global Config not found".to_owned()));
        }
        Ok(())
    }

    async fn load_global_email_event_secrets(&self) -> Result<EmailEventSecrets, DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Ok(EmailEventSecrets::default());
        };
        let select: Map<String, Value> = [
            "sendgridEventWebhookVerificationKey",
            "mailgunWebhookSigningKey",
            "postmarkWebhookUsername",
            "postmarkWebhookPassword",
            "resendWebhookSigningSecret",
            "amazonSesEventTopicArns",
        ]
        .into_iter()
        .map(|column| (column.to_owned(), Value::Bool(true)))
        .collect();
        let row = self
            .service
            .find_one_by_id(table, Uuid::nil(), Some(&select), &InteractionProps::root())
            .await?;
        let Some(row) = row else {
            return Ok(EmailEventSecrets::default());
        };
        let topics = pg_string_field(&row, "amazonSesEventTopicArns").unwrap_or_default();
        let sns_allowed_topic_arns = topics
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
            .filter(|topic| !topic.is_empty())
            .map(str::to_owned)
            .collect();
        Ok(EmailEventSecrets {
            sendgrid_verification_key: pg_string_field(&row, "sendgridEventWebhookVerificationKey"),
            mailgun_signing_key: pg_string_field(&row, "mailgunWebhookSigningKey"),
            postmark_basic_username: pg_string_field(&row, "postmarkWebhookUsername"),
            postmark_basic_password: pg_string_field(&row, "postmarkWebhookPassword"),
            resend_webhook_secret: pg_string_field(&row, "resendWebhookSigningSecret"),
            sns_allowed_topic_arns,
        })
    }

    async fn claim_telegram_verification_code(
        &self,
        code: &str,
        chat_id: &str,
        code_expiry_minutes: i64,
    ) -> Result<TelegramVerificationOutcome, DbError> {
        self.claim_telegram_verification_code_impl(code, chat_id, code_expiry_minutes)
            .await
    }

    async fn has_active_project_membership(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, DbError> {
        let (Ok(project_id), Ok(user_id)) = (parse_uuid(project_id), parse_uuid(user_id)) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM "TeamMember"
                 WHERE "projectId" = $1 AND "userId" = $2
                   AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn add_default_telegram_notification_rules(
        &self,
        claimed: &ClaimedTelegramRow,
    ) -> Result<u32, DbError> {
        let way = WayToBePaged {
            project_id: parse_uuid(&claimed.project_id)?,
            user_id: parse_uuid(&claimed.user_id)?,
            method: VerifiedNotificationMethod::Telegram(parse_uuid(&claimed.id)?),
        };
        way.give_rules(&self.pool, Some(&self.service)).await
    }

    /// Written as Node's `recordProviderReport` writes it, through the records' service, whose
    /// hooks tell the record's feed of a page that could not be delivered or a call not
    /// answered, the step's channel list and the run's chat message.
    async fn record_on_call_timeline_provider_report(
        &self,
        timeline_id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<bool, DbError> {
        let Ok(uuid) = parse_uuid(timeline_id) else {
            return Ok(false);
        };
        record_provider_report(
            &self.service,
            uuid,
            status,
            status_message,
            &PROVIDER_REPORT_MOVES_ON_FROM,
        )
        .await
    }

    async fn record_on_call_timeline_send_result(
        &self,
        timeline_id: &str,
        is_sent: bool,
        status_message: &str,
    ) -> Result<bool, DbError> {
        let Ok(uuid) = parse_uuid(timeline_id) else {
            return Ok(false);
        };
        record_send_result_via_service(&self.service, uuid, is_sent, status_message).await
    }

    async fn is_on_call_timeline_answered(&self, timeline_id: &str) -> Result<bool, DbError> {
        let Ok(uuid) = parse_uuid(timeline_id) else {
            return Ok(false);
        };
        let answered: Option<bool> = sqlx::query_scalar(
            r#"
            SELECT (COALESCE("isAcknowledged", FALSE)
                    OR "status" IN ('Acknowledged', 'Passed On'))
            FROM "UserOnCallLogTimeline"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(answered.unwrap_or(false))
    }

    async fn apply_on_call_keypad_digit(
        &self,
        timeline_id: &str,
        digit: &str,
    ) -> Result<bool, DbError> {
        self.apply_on_call_keypad_digit_impl(timeline_id, digit)
            .await
    }

    async fn resolve_record_of_page(&self, timeline_id: &str) -> Result<Option<String>, DbError> {
        let Ok(timeline_id) = parse_uuid(timeline_id) else {
            return Ok(None);
        };
        let Some(answers) = self.keypad_answers.get() else {
            let why = "On-call pages cannot be answered on this server.";
            return Err(DbError::Database(why.to_owned()));
        };
        answers.resolve(timeline_id).await
    }

    async fn record_email_delivery_event(&self, event: &EmailEvent) -> Result<u64, DbError> {
        self.record_email_delivery_event_impl(event).await
    }

    async fn record_server_sending_health(
        &self,
        outcome: &ServerSendingOutcome,
    ) -> Result<(), DbError> {
        record_server_sending_outcome(&self.pool, outcome)
            .await
            .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn record_server_delivery(&self, report: &ServerDeliveryReport) -> Result<(), DbError> {
        record_server_delivery(&self.pool, report)
            .await
            .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn deactivate_push_device(&self, device_token: &str) -> Result<u64, DbError> {
        deactivate_gone_push_device(&self.pool, device_token, None)
            .await
            .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn load_or_create_vapid_keys(&self) -> Result<Option<VapidKeyPair>, DbError> {
        let settings = self.settings()?;
        load_or_create_vapid_keys_via_service(
            &self.service,
            settings.get("VAPID_PUBLIC_KEY"),
            settings.get("VAPID_PRIVATE_KEY"),
        )
        .await
        .map_err(|error| match error {
            // What is there is no pair of keys.
            MessagingError::Validation(why) | MessagingError::Crypto(why) => DbError::BadData(why),
            error => DbError::Database(error.to_string()),
        })
    }
}

#[cfg(test)]
mod row_get_tests {
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use serde_json::json;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn pg_store_readers_handle_nullable_columns_and_return_errors_without_panicking(
    ) -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let store = PgNotificationDataStore::new(pool.clone(), service);

        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let push_id = Uuid::new_v4();
        let sms_log_id = Uuid::new_v4();
        let call_log_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Null Store Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("ns-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "User" (
                   "_id", "version", "email", "slug", "isEmailVerified", "language"
               ) VALUES ($1, 1, $2, $3, FALSE, NULL)"#,
        )
        .bind(user_id)
        .bind(format!("null-store-{}@example.test", user_id.simple()))
        .bind(format!("nsu-{}", user_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "UserPush" (
                   "_id", "version", "projectId", "userId", "deviceToken",
                   "deviceName", "deviceType", "isVerified"
               ) VALUES ($1, 1, $2, $3, 'ExponentPushToken[null-test]', NULL, 'Expo', TRUE)"#,
        )
        .bind(push_id)
        .bind(project_id)
        .bind(user_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "SmsLog" (
                   "_id", "version", "projectId", "toNumber", "fromNumber", "status",
                   "statusMessage", "providerType", "statusCallbackToken",
                   "userOnCallLogTimelineId"
               ) VALUES ($1, 1, $2, '+14155550101', NULL, 'Success', NULL, NULL, NULL, NULL)"#,
        )
        .bind(sms_log_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "CallLog" (
                   "_id", "version", "projectId", "toNumber", "fromNumber", "callData",
                   "status", "statusMessage", "providerType", "statusCallbackToken",
                   "userOnCallLogTimelineId"
               ) VALUES ($1, 1, $2, '+14155550102', NULL, $3, 'Success', NULL, NULL, NULL, NULL)"#,
        )
        .bind(call_log_id)
        .bind(project_id)
        .bind(json!({"data": []}))
        .execute(&pool)
        .await?;

        let sms = store
            .find_sms_log_for_callback(&sms_log_id.to_string())
            .await?
            .ok_or("expected SmsLog row")?;
        assert_eq!(sms.id, sms_log_id.to_string());
        assert!(sms.from_number.is_none());
        assert!(sms.status_callback_token.is_none());
        assert!(sms.user_on_call_log_timeline_id.is_none());

        let call = store
            .find_call_log_for_callback(&call_log_id.to_string())
            .await?
            .ok_or("expected CallLog row")?;
        assert_eq!(call.id, call_log_id.to_string());
        assert!(call.from_number.is_none());
        assert!(call.provider_type.is_none());
        assert!(call.status_message.is_none());
        assert!(call.status_callback_token.is_none());

        let call_data = store
            .find_call_log_call_data(&call_log_id.to_string())
            .await?;
        assert_eq!(call_data, Some(json!({"data": []})));

        let user = store
            .find_user_contact(&user_id.to_string())
            .await?
            .ok_or("expected User row")?;
        assert_eq!(user.id, user_id.to_string());
        assert!(user.language.is_none());

        let devices = store.list_user_push_devices(&user_id.to_string()).await?;
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].device_name, "Unknown Device");

        // Missing or mismatched columns return structured DbError naming table and column.
        let bad_row = sqlx::query(r#"SELECT 1 AS "wrong""#)
            .fetch_one(&pool)
            .await?;
        let sms_err = sms_log_of(&bad_row)
            .err()
            .ok_or("expected SmsLog._id error")?;
        assert!(sms_err.to_string().contains("SmsLog._id"), "{sms_err}");
        let call_err = call_log_of(&bad_row)
            .err()
            .ok_or("expected CallLog._id error")?;
        assert!(call_err.to_string().contains("CallLog._id"), "{call_err}");

        let wrong_col = sqlx::query(r#"SELECT $1::uuid AS "_id", 'not-a-uuid' AS "projectId""#)
            .bind(sms_log_id)
            .fetch_one(&pool)
            .await?;
        let col_err = sms_log_of(&wrong_col)
            .err()
            .ok_or("expected SmsLog.projectId error")?;
        let col_msg = col_err.to_string();
        assert!(
            col_msg.contains("SmsLog.projectId") && col_msg.contains(&sms_log_id.to_string()),
            "{col_msg}"
        );

        Ok(())
    }
}
