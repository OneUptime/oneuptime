//! `NotificationDataStore` PostgreSQL implementation on `PgNotificationDataStore`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService, UpdateBy,
};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::notification_records::{
    record_provider_report, record_send_result_via_service, PROVIDER_REPORT_MOVES_ON_FROM,
};
use crate::push_support::{
    deactivate_gone_push_device, load_or_create_vapid_keys_via_service, VapidKeyPair,
};
use crate::router::EmailEventSecrets;
use crate::sending_health::{
    record_project_sending_outcome, record_server_sending_outcome, ProjectSendingOutcome,
    ServerSendingOutcome,
};
use crate::telegram_updates::TelegramVerificationOutcome;
use crate::telephony_config::{load_server_telephony_config_via_service, ServerTelephonyConfig};
use crate::twilio_numbers::{listed_numbers, TwilioNumbers, TwilioUse};
use crate::user_notification_rule_defaults::{
    add_default_notification_rules_for_verified_method, VerifiedNotificationMethod,
};

use super::*;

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
        let Some(row) = self
            .service
            .find_one_by_id(table, uuid, None, &InteractionProps::root())
            .await?
        else {
            return Ok(None);
        };
        let Some(id) = pg_string_field(&row, "_id") else {
            return Ok(None);
        };
        let Some(project_id) = pg_string_field(&row, "projectId") else {
            return Ok(None);
        };
        Ok(Some(ProjectCallSmsConfigRecord {
            id,
            project_id,
            provider_type: pg_string_field(&row, "providerType"),
            twilio_account_sid: pg_string_field(&row, "twilioAccountSID"),
            twilio_auth_token: pg_string_field(&row, "twilioAuthToken"),
            twilio_primary_phone_number: pg_string_field(&row, "twilioPrimaryPhoneNumber"),
            twilio_call_voice: pg_string_field(&row, "twilioCallVoice"),
            provider_config: row.get("providerConfig").cloned().filter(|v| !v.is_null()),
            provider_secrets: pg_string_field(&row, "providerSecrets"),
        }))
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
    ) -> Result<Option<TestedCallSmsConfig>, DbError> {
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
        let Some(record) = self.find_call_sms_config(config_id).await? else {
            return Ok(None);
        };
        let select: Map<String, Value> = [
            "usedFor",
            "twilioPrimaryPhoneNumber",
            "twilioSecondaryPhoneNumbers",
            "twilioSmsPhoneNumbers",
        ]
        .into_iter()
        .map(|column| (column.to_owned(), Value::Bool(true)))
        .collect();
        let root = InteractionProps::root();
        let row = self
            .service
            .find_one_by_id(table, id, Some(&select), &root)
            .await?
            .unwrap_or_default();
        let field = |column: &str| pg_string_field(&row, column);
        let numbers = TwilioNumbers {
            used_for: TwilioUse::read(field("usedFor").as_deref()),
            primary: field("twilioPrimaryPhoneNumber"),
            secondary: listed_numbers(field("twilioSecondaryPhoneNumbers").as_deref()),
            sms: listed_numbers(field("twilioSmsPhoneNumbers").as_deref()),
        };
        Ok(Some(TestedCallSmsConfig { record, numbers }))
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
        let id = Uuid::new_v4();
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
                "teamId", "smsCostInUSDCents", "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9,
                $10, $11, $12,
                $13, $14, $15,
                $16, $17, $18,
                $19, $20,
                $21, $22, $23, $23, 1
            )
            "#,
        )
        .bind(id)
        .bind(parse_opt_uuid(record.project_id.as_ref()))
        .bind(&record.to_number)
        .bind(record.from_number.as_deref())
        .bind(&record.sms_text)
        .bind(&record.status)
        .bind(record.status_message.as_deref())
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
        Ok(id.to_string())
    }

    async fn create_telegram_log(&self, record: &NewMessageLog) -> Result<Option<String>, DbError> {
        let Some(project_id) = parse_opt_uuid(record.project_id.as_ref()) else {
            return Ok(None);
        };
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelegramLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toChatId", "fromBotUsername", "messageText", "telegramMessageId",
                   "status", "statusMessage", "telegramCostInUSDCents",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6,
                   $7, $8, $9,
                   $10, $11, $12, $13,
                   $14, $15, $16, $17,
                   $18, $19, $20
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&record.to)
        .bind(record.from.as_deref())
        .bind(&record.message_text)
        .bind(record.provider_message_id.as_deref())
        .bind(&record.status)
        .bind(record.status_message.as_deref())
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
        Ok(Some(id.to_string()))
    }

    async fn create_whatsapp_log(&self, record: &NewMessageLog) -> Result<Option<String>, DbError> {
        let Some(project_id) = parse_opt_uuid(record.project_id.as_ref()) else {
            return Ok(None);
        };
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "WhatsAppLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toNumber", "fromNumber", "messageText", "whatsAppMessageId",
                   "status", "statusMessage", "whatsAppCostInUSDCents",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "userOnCallLogTimelineId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6,
                   $7, $8, $9,
                   $10, $11, $12, $13,
                   $14, $15, $16, $17,
                   $18, $19, $20, $21
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&record.to)
        .bind(record.from.as_deref())
        .bind(&record.message_text)
        .bind(record.provider_message_id.as_deref())
        .bind(&record.status)
        .bind(record.status_message.as_deref())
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
                   "createdAt"
            FROM "SmsLog"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.map(|r| SmsLogCallbackRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r.get::<Option<Uuid>, _>("projectId").map(|u| u.to_string()),
            status: r.get::<Option<String>, _>("status"),
            status_callback_token: r.get::<Option<String>, _>("statusCallbackToken"),
            user_on_call_log_timeline_id: r
                .get::<Option<Uuid>, _>("userOnCallLogTimelineId")
                .map(|u| u.to_string()),
            created_at: r
                .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("createdAt")
                .ok()
                .flatten(),
        }))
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
        .bind(status_message)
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
        .bind(status_message)
        .bind(error_code)
        .bind(from)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(moved.rows_affected() == 1)
    }

    async fn create_call_log(&self, record: &NewCallLog) -> Result<String, DbError> {
        let id = Uuid::new_v4();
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
                "teamId", "callCostInUSDCents", "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9,
                $10, $11, $12,
                $13, $14, $15,
                $16, $17, $18,
                $19, $20,
                $21, $22, $23, $23, 1
            )
            "#,
        )
        .bind(id)
        .bind(parse_opt_uuid(record.project_id.as_ref()))
        .bind(&record.to_number)
        .bind(record.from_number.as_deref())
        .bind(&record.call_data)
        .bind(&record.status)
        .bind(record.status_message.as_deref())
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
        Ok(id.to_string())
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
            SELECT "_id", "projectId", "status", "statusCallbackToken", "userOnCallLogTimelineId",
                   "createdAt"
            FROM "CallLog"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.map(|r| CallLogCallbackRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r.get::<Option<Uuid>, _>("projectId").map(|u| u.to_string()),
            status: r.get::<Option<String>, _>("status"),
            status_callback_token: r.get::<Option<String>, _>("statusCallbackToken"),
            user_on_call_log_timeline_id: r
                .get::<Option<Uuid>, _>("userOnCallLogTimelineId")
                .map(|u| u.to_string()),
            created_at: r
                .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("createdAt")
                .ok()
                .flatten(),
        }))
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
        .bind(status_message)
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
        .bind(status_message)
        .bind(error_code)
        .bind(from)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(moved.rows_affected() == 1)
    }

    async fn create_webhook_log(&self, record: &NewWebhookLog) -> Result<String, DbError> {
        let Some(project_id) = parse_opt_uuid(record.project_id.as_ref()) else {
            return Ok(Uuid::new_v4().to_string());
        };
        let id = Uuid::new_v4();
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
                "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3, $4,
                $5, $6, $7,
                $8, $9,
                $10, $11, $12, $13,
                $14, $15, $16,
                $17, $18, $19,
                $20,
                $21, $21, 1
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
        Ok(id.to_string())
    }

    async fn create_workspace_log(&self, record: &NewWorkspaceLog) -> Result<String, DbError> {
        let id = Uuid::new_v4();
        let now: DateTime<Utc> = Utc::now();
        sqlx::query(
            r#"
            INSERT INTO "WorkspaceNotificationLog" (
                "_id", "projectId", "workspaceType", "channelId", "channelName",
                "threadId", "message", "status", "statusMessage", "userId",
                "incidentId", "alertId", "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9, $10,
                $11, $12, $13, $13, 1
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

        Ok(row.map(|r| UserContactRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            email: r.get::<Option<String>, _>("email"),
            is_email_verified: r.get::<Option<bool>, _>("isEmailVerified").unwrap_or(false),
            language: r.get::<Option<String>, _>("language"),
        }))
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

        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let token = r.get::<Option<String>, _>("deviceToken")?;
                if token.trim().is_empty() {
                    return None;
                }
                Some(UserPushDeviceRecord {
                    id: r.get::<Uuid, _>("_id").to_string(),
                    device_token: token,
                    device_name: r
                        .get::<Option<String>, _>("deviceName")
                        .unwrap_or_else(|| "Device".to_owned()),
                    device_type: r
                        .get::<Option<String>, _>("deviceType")
                        .unwrap_or_else(|| "Expo".to_owned()),
                })
            })
            .collect())
    }

    async fn find_incoming_call_policy(
        &self,
        policy_id: &str,
    ) -> Result<Option<PolicyPhoneOwnerRecord>, DbError> {
        let Ok(uuid) = parse_uuid(policy_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "projectCallSMSConfigId", "routingPhoneNumber", "callProviderPhoneNumberId"
            FROM "IncomingCallPolicy"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.and_then(|r| {
            let project_id = r.get::<Option<Uuid>, _>("projectId")?.to_string();
            Some(PolicyPhoneOwnerRecord {
                id: r.get::<Uuid, _>("_id").to_string(),
                project_id,
                project_call_sms_config_id: r
                    .get::<Option<Uuid>, _>("projectCallSMSConfigId")
                    .map(|u| u.to_string()),
                routing_phone_number: r.get::<Option<String>, _>("routingPhoneNumber"),
                call_provider_phone_number_id: r
                    .get::<Option<String>, _>("callProviderPhoneNumberId"),
            })
        }))
    }

    async fn is_phone_number_attached(&self, phone_number: &str) -> Result<bool, DbError> {
        let child_exists: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM "IncomingCallPolicyPhoneNumber"
                WHERE "phoneNumber" = $1 AND "deletedAt" IS NULL
            )
            "#,
        )
        .bind(phone_number)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if child_exists {
            return Ok(true);
        }
        let legacy_exists: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM "IncomingCallPolicy"
                WHERE "routingPhoneNumber" = $1 AND "deletedAt" IS NULL
            )
            "#,
        )
        .bind(phone_number)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(legacy_exists)
    }

    async fn attach_policy_phone_number(
        &self,
        params: &AttachPolicyPhoneNumber<'_>,
    ) -> Result<String, DbError> {
        let id = Uuid::new_v4();
        let now = Utc::now();
        let actor_uuid = params
            .actor_user_id
            .and_then(|raw| Uuid::try_parse(raw.trim()).ok());
        let actor_type = actor_uuid.map(|_| "User");
        sqlx::query(
            r#"
            INSERT INTO "IncomingCallPolicyPhoneNumber" (
                "_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId",
                "phoneNumber", "callProviderPhoneNumberId", "countryCode", "areaCode",
                "phoneNumberPurchasedAt",
                "createdByActorType", "createdByActorId",
                "lastModifiedAt", "lastModifiedByActorType", "lastModifiedByActorId", "lastModifiedByUserId",
                "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3, $4,
                $5, $6, $7, $8,
                $9,
                $10, $11,
                $9, $10, $11, $11,
                $9, $9, 1
            )
            "#,
        )
        .bind(id)
        .bind(parse_uuid(params.project_id)?)
        .bind(parse_uuid(params.policy_id)?)
        .bind(parse_uuid(params.config_id)?)
        .bind(params.phone_number)
        .bind(params.provider_phone_number_id)
        .bind(params.country_code)
        .bind(params.area_code)
        .bind(now)
        .bind(actor_type)
        .bind(actor_uuid)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(id.to_string())
    }

    async fn list_policy_phone_numbers(
        &self,
        policy_id: &str,
    ) -> Result<Vec<PolicyPhoneNumberRow>, DbError> {
        let Ok(uuid) = parse_uuid(policy_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"
            SELECT "_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId",
                   "phoneNumber", "callProviderPhoneNumberId"
            FROM "IncomingCallPolicyPhoneNumber"
            WHERE "incomingCallPolicyId" = $1 AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC, "_id" ASC
            "#,
        )
        .bind(uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(rows
            .into_iter()
            .filter_map(|r| {
                Some(PolicyPhoneNumberRow {
                    id: r.get::<Uuid, _>("_id").to_string(),
                    project_id: r.get::<Option<Uuid>, _>("projectId")?.to_string(),
                    incoming_call_policy_id: r
                        .get::<Option<Uuid>, _>("incomingCallPolicyId")?
                        .to_string(),
                    project_call_sms_config_id: r
                        .get::<Option<Uuid>, _>("projectCallSMSConfigId")
                        .map(|u| u.to_string()),
                    phone_number: r.get::<Option<String>, _>("phoneNumber")?,
                    call_provider_phone_number_id: r
                        .get::<Option<String>, _>("callProviderPhoneNumberId"),
                })
            })
            .collect())
    }

    async fn delete_policy_phone_number(&self, row_id: &str) -> Result<(), DbError> {
        let uuid = parse_uuid(row_id)?;
        sqlx::query(
            r#"
            UPDATE "IncomingCallPolicyPhoneNumber"
            SET "deletedAt" = NOW(), "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn clear_legacy_policy_phone_number(&self, policy_id: &str) -> Result<(), DbError> {
        let uuid = parse_uuid(policy_id)?;
        sqlx::query(
            r#"
            UPDATE "IncomingCallPolicy"
            SET "routingPhoneNumber" = NULL,
                "callProviderPhoneNumberId" = NULL,
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn find_preview_incident(
        &self,
        project_id: &str,
        incident_id: &str,
        caller_props: &InteractionProps,
    ) -> Result<Option<PreviewIncidentRecord>, DbError> {
        self.find_preview_incident_impl(project_id, incident_id, caller_props)
            .await
    }

    async fn list_preview_status_pages(
        &self,
        project_id: &str,
        monitor_ids: &[String],
        status_page_ids: &[String],
        event_type: &str,
        caller_props: &InteractionProps,
    ) -> Result<PreviewStatusPagesResult, DbError> {
        self.list_preview_status_pages_impl(
            project_id,
            monitor_ids,
            status_page_ids,
            event_type,
            caller_props,
        )
        .await
    }

    async fn load_preview_draft_metadata(
        &self,
        project_id: &str,
        severity_id: Option<&str>,
        label_ids: &[String],
    ) -> Result<PreviewDraftMetadata, DbError> {
        self.load_preview_draft_metadata_impl(project_id, severity_id, label_ids)
            .await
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
        let mut out = Vec::with_capacity(found.rows.len());
        for row in &found.rows {
            let (Some(id), Some(pid)) = (
                pg_string_field(row, "_id"),
                pg_string_field(row, "projectId"),
            ) else {
                continue;
            };
            out.push(ProjectCallSmsConfigRecord {
                id,
                project_id: pid,
                provider_type: pg_string_field(row, "providerType"),
                twilio_account_sid: pg_string_field(row, "twilioAccountSID"),
                twilio_auth_token: pg_string_field(row, "twilioAuthToken"),
                twilio_primary_phone_number: pg_string_field(row, "twilioPrimaryPhoneNumber"),
                twilio_call_voice: pg_string_field(row, "twilioCallVoice"),
                provider_config: row.get("providerConfig").cloned().filter(|v| !v.is_null()),
                provider_secrets: pg_string_field(row, "providerSecrets"),
            });
        }
        Ok(out)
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
                   "createdAt"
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
        Ok(row.map(|r| SmsLogCallbackRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r.get::<Option<Uuid>, _>("projectId").map(|u| u.to_string()),
            status: r.get::<Option<String>, _>("status"),
            status_callback_token: r.get::<Option<String>, _>("statusCallbackToken"),
            user_on_call_log_timeline_id: r
                .get::<Option<Uuid>, _>("userOnCallLogTimelineId")
                .map(|u| u.to_string()),
            created_at: r
                .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("createdAt")
                .ok()
                .flatten(),
        }))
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
            SELECT "_id", "projectId", "status", "statusCallbackToken", "userOnCallLogTimelineId",
                   "createdAt"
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
        Ok(row.map(|r| CallLogCallbackRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r.get::<Option<Uuid>, _>("projectId").map(|u| u.to_string()),
            status: r.get::<Option<String>, _>("status"),
            status_callback_token: r.get::<Option<String>, _>("statusCallbackToken"),
            user_on_call_log_timeline_id: r
                .get::<Option<Uuid>, _>("userOnCallLogTimelineId")
                .map(|u| u.to_string()),
            created_at: r
                .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("createdAt")
                .ok()
                .flatten(),
        }))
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
        Ok(row.and_then(|r| r.get::<Option<Value>, _>("callData")))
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
        let row = sqlx::query(
            r#"
            SELECT "detectVoicemailOnCalls"
            FROM "Project"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(row
            .and_then(|r| r.get::<Option<bool>, _>("detectVoicemailOnCalls"))
            .unwrap_or(true))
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

    async fn load_server_telephony_config(&self) -> Result<ServerTelephonyConfig, DbError> {
        Ok(
            load_server_telephony_config_via_service(&self.service, &|k| std::env::var(k).ok())
                .await,
        )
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
        let Some(row) = self
            .service
            .find_one_by_id(table, Uuid::nil(), None, &InteractionProps::root())
            .await?
        else {
            return Ok(EmailEventSecrets::default());
        };
        let sns_allowed_topic_arns = pg_string_field(&row, "amazonSesEventTopicArns")
            .map(|raw| {
                raw.split([',', '\n', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Ok(EmailEventSecrets {
            sendgrid_verification_key: pg_string_field(&row, "sendgridEventWebhookVerificationKey"),
            mailgun_signing_key: pg_string_field(&row, "mailgunWebhookSigningKey"),
            postmark_basic_username: pg_string_field(&row, "postmarkWebhookUsername"),
            postmark_basic_password: pg_string_field(&row, "postmarkWebhookPassword"),
            resend_webhook_secret: pg_string_field(&row, "resendWebhookSigningSecret"),
            sns_allowed_topic_arns,
            sns_cert_pem_by_url: std::collections::HashMap::new(),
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
        add_default_notification_rules_for_verified_method(
            &self.pool,
            &self.service,
            parse_uuid(&claimed.project_id)?,
            parse_uuid(&claimed.user_id)?,
            VerifiedNotificationMethod::Telegram(parse_uuid(&claimed.id)?),
        )
        .await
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

    async fn is_on_call_timeline_acknowledged(&self, timeline_id: &str) -> Result<bool, DbError> {
        let Ok(uuid) = parse_uuid(timeline_id) else {
            return Ok(false);
        };
        let acked: Option<bool> = sqlx::query_scalar(
            r#"
            SELECT (COALESCE("isAcknowledged", FALSE) OR "status" = 'Acknowledged')
            FROM "UserOnCallLogTimeline"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(acked.unwrap_or(false))
    }

    async fn apply_on_call_keypad_digit(
        &self,
        timeline_id: &str,
        digit: &str,
    ) -> Result<bool, DbError> {
        self.apply_on_call_keypad_digit_impl(timeline_id, digit)
            .await
    }

    async fn record_email_delivery_event(
        &self,
        provider: &str,
        kind: EmailDeliveryEventKind,
        message_ids: &[String],
        recipient: Option<&str>,
        detail: Option<&str>,
        code: Option<&str>,
    ) -> Result<u64, DbError> {
        self.record_email_delivery_event_impl(provider, kind, message_ids, recipient, detail, code)
            .await
    }

    async fn record_server_sending_health(
        &self,
        outcome: &ServerSendingOutcome,
    ) -> Result<(), DbError> {
        record_server_sending_outcome(&self.pool, outcome)
            .await
            .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn record_project_call_sms_sending_health(
        &self,
        _project_id: &str,
        _config_id: &str,
        outcome: &ProjectSendingOutcome,
    ) -> Result<(), DbError> {
        record_project_sending_outcome(&self.pool, outcome, None)
            .await
            .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn deactivate_push_device(&self, device_token: &str) -> Result<u64, DbError> {
        deactivate_gone_push_device(&self.pool, device_token, None)
            .await
            .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn load_or_create_vapid_keys(&self) -> Result<Option<VapidKeyPair>, DbError> {
        load_or_create_vapid_keys_via_service(
            &self.service,
            std::env::var("VAPID_PUBLIC_KEY").ok().as_deref(),
            std::env::var("VAPID_PRIVATE_KEY").ok().as_deref(),
        )
        .await
        .map_err(|e| DbError::Database(e.to_string()))
    }
}
