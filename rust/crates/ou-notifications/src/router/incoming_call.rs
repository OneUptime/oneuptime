//! Incoming call routing endpoints (`POST /incoming-call/voice` and
//! `POST /incoming-call/dial-status/{callLogId}/{callLogItemId}`), ported from Node's
//! `packages/App/FeatureSet/Notification/API/IncomingCall.ts` (`#13925`).
//!
//! Routes incoming voice calls through `IncomingCallPolicy`, `IncomingCallPolicyPhoneNumber`,
//! `IncomingCallPolicyEscalationRule`, `UserIncomingCallNumber`/`UserCall`, and records
//! `IncomingCallLog` + `IncomingCallLogItem` in PostgreSQL.

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use serde::Deserialize;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

use super::call_keypad::verify_any_twilio_auth_token;
use super::stores::NotificationDataStore;
use super::{parse_form_params, twilio_webhook_urls, NotificationRouterState};
use crate::voice_sms::{
    get_call_voice_for_language, to_spoken_text, CatalogCallVoice, CALL_VOICES,
};

/// Default greeting spoken before dialing the first responder.
pub const DEFAULT_INCOMING_CALL_GREETING_MESSAGE: &str =
    "Please wait while we connect you to the on-call engineer.";

/// Default message spoken when every escalation rule rang and nobody answered.
pub const DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE: &str =
    "No one is available. Please try again later.";

/// Default message spoken when no rule has any available responder.
pub const DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE: &str =
    "We're sorry, but no on-call engineer is currently available.";

/// Message spoken when an incoming call policy is disabled.
pub const INCOMING_CALL_POLICY_OFF_MESSAGE: &str = "Sorry, this service is currently disabled.";

/// Message spoken when advancing from one unanswered responder to the next.
pub const INCOMING_CALL_NEXT_ENGINEER_MESSAGE: &str =
    "Connecting you to the next available engineer.";

/// Default ring timeout in seconds (`DEFAULT_INCOMING_CALL_RING_SECONDS`).
pub const DEFAULT_INCOMING_CALL_RING_SECONDS: i32 = 20;
/// Minimum Twilio `<Dial timeout>` seconds (`MIN_INCOMING_CALL_RING_SECONDS`).
pub const MIN_INCOMING_CALL_RING_SECONDS: i32 = 5;
/// Maximum Twilio `<Dial timeout>` seconds (`MAX_INCOMING_CALL_RING_SECONDS`).
pub const MAX_INCOMING_CALL_RING_SECONDS: i32 = 600;

const XML_DECLARATION: &str = r#"<?xml version="1.0" encoding="UTF-8"?>"#;

/// Clamps an escalation rule's ring timeout to Twilio's supported range `[5, 600]`,
/// defaulting to 20s when unset or non-positive (`getIncomingCallRingSeconds`).
pub fn incoming_call_ring_seconds(ring_seconds: Option<i32>) -> i32 {
    match ring_seconds {
        Some(n) if n > 0 => n.clamp(
            MIN_INCOMING_CALL_RING_SECONDS,
            MAX_INCOMING_CALL_RING_SECONDS,
        ),
        _ => DEFAULT_INCOMING_CALL_RING_SECONDS,
    }
}

/// Number of policy repeats allowed after all rules go unanswered
/// (`getIncomingCallPolicyRepeatsAllowed`): 0 when disabled; when enabled, 0 or unset counts as 1.
pub fn incoming_call_policy_repeats_allowed(
    repeat_enabled: bool,
    repeat_times: Option<i32>,
) -> i32 {
    if !repeat_enabled {
        return 0;
    }
    match repeat_times {
        None | Some(0) => 1,
        Some(n) if n < 0 => 0,
        Some(n) => n,
    }
}

/// Incoming call policy metadata needed by `/voice` and `/dial-status`.
#[derive(Debug, Clone)]
pub struct IncomingCallPolicyRecord {
    pub id: String,
    pub project_id: String,
    pub project_call_sms_config_id: Option<String>,
    pub is_enabled: bool,
    pub greeting_message: Option<String>,
    pub no_answer_message: Option<String>,
    pub no_one_available_message: Option<String>,
    pub greeting_language: Option<String>,
    pub repeat_policy_if_no_one_answers: bool,
    pub repeat_policy_if_no_one_answers_times: Option<i32>,
    pub routing_phone_number: Option<String>,
}

/// Escalation rule belonging to an [`IncomingCallPolicyRecord`].
#[derive(Debug, Clone)]
pub struct IncomingCallEscalationRuleRecord {
    pub id: String,
    pub order: i32,
    pub escalate_after_seconds: Option<i32>,
    pub user_id: Option<String>,
    pub on_call_duty_policy_schedule_id: Option<String>,
}

/// Resolved responder phone number for an escalation rule.
#[derive(Debug, Clone)]
pub struct IncomingCallResponder {
    pub user_id: String,
    pub phone_number: String,
}

/// Persisted `IncomingCallLog` record.
#[derive(Debug, Clone)]
pub struct IncomingCallLogRecord {
    pub id: String,
    pub project_id: String,
    pub incoming_call_policy_id: String,
    pub routing_phone_number: Option<String>,
    pub caller_phone_number: Option<String>,
    pub call_provider_call_id: Option<String>,
    pub status: String,
    pub current_escalation_rule_order: i32,
    pub repeat_count: i32,
    pub ended_at: Option<DateTime<Utc>>,
}

/// Persisted `IncomingCallLogItem` record.
#[derive(Debug, Clone)]
pub struct IncomingCallLogItemRecord {
    pub id: String,
    pub project_id: String,
    pub incoming_call_log_id: String,
    pub incoming_call_policy_escalation_rule_id: Option<String>,
    pub user_id: Option<String>,
    pub user_phone_number: Option<String>,
    pub status: String,
    pub is_answered: bool,
}

/// Fields for creating a new `IncomingCallLog`.
#[derive(Debug, Clone)]
pub struct NewIncomingCallLog {
    pub project_id: String,
    pub incoming_call_policy_id: String,
    pub caller_phone_number: String,
    pub routing_phone_number: String,
    pub call_provider_call_id: String,
}

/// Fields for updating an existing `IncomingCallLog`.
#[derive(Debug, Clone, Default)]
pub struct IncomingCallLogPatch {
    pub status: Option<String>,
    pub status_message: Option<String>,
    pub current_escalation_rule_order: Option<i32>,
    pub repeat_count: Option<i32>,
    pub answered_by_user_id: Option<String>,
    pub ended_at: Option<DateTime<Utc>>,
}

/// Fields for creating a new `IncomingCallLogItem`.
#[derive(Debug, Clone)]
pub struct NewIncomingCallLogItem {
    pub project_id: String,
    pub incoming_call_log_id: String,
    pub incoming_call_policy_id: String,
    pub incoming_call_policy_escalation_rule_id: String,
    pub user_id: String,
    pub user_phone_number: String,
}

/// Fields for updating an existing `IncomingCallLogItem`.
#[derive(Debug, Clone, Default)]
pub struct IncomingCallLogItemPatch {
    pub status: Option<String>,
    pub dial_duration_in_seconds: Option<i32>,
    pub is_answered: Option<bool>,
    pub ended_at: Option<DateTime<Utc>>,
}

/// Pluggable persistence backend for incoming-call routing.
#[async_trait]
pub trait IncomingCallStore: Send + Sync + fmt::Debug {
    /// Looks up the policy attached to `phone_number` (child table first, legacy scalar fallback),
    /// returning `(policy, resolved_call_sms_config_id)`.
    async fn find_policy_by_phone(
        &self,
        phone_number: &str,
    ) -> Result<Option<(IncomingCallPolicyRecord, Option<String>)>, DbError>;

    async fn find_policy_by_id(
        &self,
        policy_id: &str,
    ) -> Result<Option<IncomingCallPolicyRecord>, DbError>;

    /// Resolves the `projectCallSMSConfigId` that provisioned `routing_phone_number` for `policy_id`.
    async fn find_phone_config_id(
        &self,
        policy_id: &str,
        routing_phone_number: Option<&str>,
    ) -> Result<Option<String>, DbError>;

    /// Reads the Twilio auth token for a `ProjectCallSMSConfig` row.
    async fn find_twilio_auth_token(&self, config_id: &str) -> Result<Option<String>, DbError>;

    /// Lists all escalation rules of `policy_id` ordered by `(order ASC, createdAt ASC)`.
    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<IncomingCallEscalationRuleRecord>, DbError>;

    /// Resolves a verified responder phone number for `rule` in `project_id`
    /// (`UserIncomingCallNumber` first, then `UserCall` fallback).
    async fn resolve_responder_for_rule(
        &self,
        project_id: &str,
        rule: &IncomingCallEscalationRuleRecord,
    ) -> Result<Option<IncomingCallResponder>, DbError>;

    async fn create_call_log(
        &self,
        log: &NewIncomingCallLog,
    ) -> Result<IncomingCallLogRecord, DbError>;

    async fn find_call_log_by_id(
        &self,
        call_log_id: &str,
    ) -> Result<Option<IncomingCallLogRecord>, DbError>;

    async fn update_call_log(
        &self,
        call_log_id: &str,
        patch: &IncomingCallLogPatch,
    ) -> Result<(), DbError>;

    async fn create_call_log_item(
        &self,
        item: &NewIncomingCallLogItem,
    ) -> Result<IncomingCallLogItemRecord, DbError>;

    async fn find_call_log_item_by_id(
        &self,
        item_id: &str,
    ) -> Result<Option<IncomingCallLogItemRecord>, DbError>;

    async fn update_call_log_item(
        &self,
        item_id: &str,
        patch: &IncomingCallLogItemPatch,
    ) -> Result<(), DbError>;
}

/// PostgreSQL-backed [`IncomingCallStore`].
#[derive(Clone)]
pub struct PgIncomingCallStore {
    pool: PgPool,
    data_store: Arc<dyn NotificationDataStore>,
}

impl fmt::Debug for PgIncomingCallStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgIncomingCallStore")
            .finish_non_exhaustive()
    }
}

impl PgIncomingCallStore {
    pub fn new(pool: PgPool, data_store: Arc<dyn NotificationDataStore>) -> Self {
        Self { pool, data_store }
    }
}

fn parse_uuid(raw: &str) -> Result<Uuid, DbError> {
    Uuid::try_parse(raw.trim()).map_err(|_| DbError::BadData(format!("Invalid UUID: {raw}")))
}

fn policy_from_row(r: &sqlx::postgres::PgRow) -> IncomingCallPolicyRecord {
    IncomingCallPolicyRecord {
        id: r.get::<Uuid, _>("_id").to_string(),
        project_id: r
            .get::<Option<Uuid>, _>("projectId")
            .map(|u| u.to_string())
            .unwrap_or_default(),
        project_call_sms_config_id: r
            .get::<Option<Uuid>, _>("projectCallSMSConfigId")
            .map(|u| u.to_string()),
        is_enabled: r.get::<Option<bool>, _>("isEnabled").unwrap_or(true),
        greeting_message: r.get::<Option<String>, _>("greetingMessage"),
        no_answer_message: r.get::<Option<String>, _>("noAnswerMessage"),
        no_one_available_message: r.get::<Option<String>, _>("noOneAvailableMessage"),
        greeting_language: r.get::<Option<String>, _>("greetingLanguage"),
        repeat_policy_if_no_one_answers: r
            .get::<Option<bool>, _>("repeatPolicyIfNoOneAnswers")
            .unwrap_or(false),
        repeat_policy_if_no_one_answers_times: r
            .get::<Option<i32>, _>("repeatPolicyIfNoOneAnswersTimes"),
        routing_phone_number: r.get::<Option<String>, _>("routingPhoneNumber"),
    }
}

#[async_trait]
impl IncomingCallStore for PgIncomingCallStore {
    async fn find_policy_by_phone(
        &self,
        phone_number: &str,
    ) -> Result<Option<(IncomingCallPolicyRecord, Option<String>)>, DbError> {
        // 1. Child table `IncomingCallPolicyPhoneNumber` is authoritative.
        let child = sqlx::query(
            r#"
            SELECT "incomingCallPolicyId", "projectCallSMSConfigId"
            FROM "IncomingCallPolicyPhoneNumber"
            WHERE "phoneNumber" = $1 AND "deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(phone_number)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        if let Some(child_row) = child {
            if let Some(policy_id) = child_row.get::<Option<Uuid>, _>("incomingCallPolicyId") {
                if let Some(policy) = self.find_policy_by_id(&policy_id.to_string()).await? {
                    let config_id = child_row
                        .get::<Option<Uuid>, _>("projectCallSMSConfigId")
                        .map(|u| u.to_string())
                        .or_else(|| policy.project_call_sms_config_id.clone());
                    return Ok(Some((policy, config_id)));
                }
            }
        }

        // 2. Rolling-upgrade fallback: legacy scalar column on `IncomingCallPolicy`.
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "projectCallSMSConfigId", "isEnabled",
                   "greetingMessage", "noAnswerMessage", "noOneAvailableMessage",
                   "greetingLanguage", "repeatPolicyIfNoOneAnswers",
                   "repeatPolicyIfNoOneAnswersTimes", "routingPhoneNumber"
            FROM "IncomingCallPolicy"
            WHERE "routingPhoneNumber" = $1 AND "deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(phone_number)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.map(|r| {
            let p = policy_from_row(&r);
            let cfg = p.project_call_sms_config_id.clone();
            (p, cfg)
        }))
    }

    async fn find_policy_by_id(
        &self,
        policy_id: &str,
    ) -> Result<Option<IncomingCallPolicyRecord>, DbError> {
        let Ok(uuid) = parse_uuid(policy_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "projectCallSMSConfigId", "isEnabled",
                   "greetingMessage", "noAnswerMessage", "noOneAvailableMessage",
                   "greetingLanguage", "repeatPolicyIfNoOneAnswers",
                   "repeatPolicyIfNoOneAnswersTimes", "routingPhoneNumber"
            FROM "IncomingCallPolicy"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(row.map(|r| policy_from_row(&r)))
    }

    async fn find_phone_config_id(
        &self,
        policy_id: &str,
        routing_phone_number: Option<&str>,
    ) -> Result<Option<String>, DbError> {
        let Ok(policy_uuid) = parse_uuid(policy_id) else {
            return Ok(None);
        };
        if let Some(phone) = routing_phone_number.filter(|s| !s.is_empty()) {
            let row = sqlx::query(
                r#"
                SELECT "projectCallSMSConfigId"
                FROM "IncomingCallPolicyPhoneNumber"
                WHERE "incomingCallPolicyId" = $1
                  AND "phoneNumber" = $2
                  AND "deletedAt" IS NULL
                LIMIT 1
                "#,
            )
            .bind(policy_uuid)
            .bind(phone)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            if let Some(r) = row {
                if let Some(cfg) = r.get::<Option<Uuid>, _>("projectCallSMSConfigId") {
                    return Ok(Some(cfg.to_string()));
                }
            }
        }
        Ok(None)
    }

    async fn find_twilio_auth_token(&self, config_id: &str) -> Result<Option<String>, DbError> {
        let cfg = self.data_store.find_call_sms_config(config_id).await?;
        Ok(cfg.and_then(|c| c.twilio_auth_token))
    }

    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<IncomingCallEscalationRuleRecord>, DbError> {
        let Ok(policy_uuid) = parse_uuid(policy_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"
            SELECT "_id", "order", "escalateAfterSeconds", "userId", "onCallDutyPolicyScheduleId"
            FROM "IncomingCallPolicyEscalationRule"
            WHERE "incomingCallPolicyId" = $1 AND "deletedAt" IS NULL
            ORDER BY "order" ASC, "createdAt" ASC
            "#,
        )
        .bind(policy_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(rows
            .into_iter()
            .map(|r| IncomingCallEscalationRuleRecord {
                id: r.get::<Uuid, _>("_id").to_string(),
                order: r.get::<Option<i32>, _>("order").unwrap_or(1),
                escalate_after_seconds: r.get::<Option<i32>, _>("escalateAfterSeconds"),
                user_id: r.get::<Option<Uuid>, _>("userId").map(|u| u.to_string()),
                on_call_duty_policy_schedule_id: r
                    .get::<Option<Uuid>, _>("onCallDutyPolicyScheduleId")
                    .map(|u| u.to_string()),
            })
            .collect())
    }

    async fn resolve_responder_for_rule(
        &self,
        project_id: &str,
        rule: &IncomingCallEscalationRuleRecord,
    ) -> Result<Option<IncomingCallResponder>, DbError> {
        let Some(user_id_str) = rule.user_id.as_deref() else {
            return Ok(None);
        };
        let Ok(proj_uuid) = parse_uuid(project_id) else {
            return Ok(None);
        };
        let Ok(user_uuid) = parse_uuid(user_id_str) else {
            return Ok(None);
        };

        // Ensure the responder is an active project member (`TeamMember` accepted invitation).
        let is_member: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM "TeamMember"
                WHERE "projectId" = $1
                  AND "userId" = $2
                  AND "hasAcceptedInvitation" = TRUE
                  AND "deletedAt" IS NULL
            )
            "#,
        )
        .bind(proj_uuid)
        .bind(user_uuid)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        if !is_member {
            return Ok(None);
        }

        // 1. Prefer verified `UserIncomingCallNumber`.
        let incoming_phone: Option<String> = sqlx::query_scalar(
            r#"
            SELECT "phone"
            FROM "UserIncomingCallNumber"
            WHERE "userId" = $1
              AND "projectId" = $2
              AND "isVerified" = TRUE
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            LIMIT 1
            "#,
        )
        .bind(user_uuid)
        .bind(proj_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?
        .flatten();

        if let Some(phone) = incoming_phone.filter(|p| !p.trim().is_empty()) {
            return Ok(Some(IncomingCallResponder {
                user_id: user_uuid.to_string(),
                phone_number: phone,
            }));
        }

        // 2. Fallback to verified `UserCall` (issue #11675).
        let call_phone: Option<String> = sqlx::query_scalar(
            r#"
            SELECT "phone"
            FROM "UserCall"
            WHERE "userId" = $1
              AND "projectId" = $2
              AND "isVerified" = TRUE
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            LIMIT 1
            "#,
        )
        .bind(user_uuid)
        .bind(proj_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?
        .flatten();

        Ok(call_phone
            .filter(|p| !p.trim().is_empty())
            .map(|phone| IncomingCallResponder {
                user_id: user_uuid.to_string(),
                phone_number: phone,
            }))
    }

    async fn create_call_log(
        &self,
        log: &NewIncomingCallLog,
    ) -> Result<IncomingCallLogRecord, DbError> {
        let id = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
            r#"
            INSERT INTO "IncomingCallLog" (
                "_id", "projectId", "incomingCallPolicyId",
                "callerPhoneNumber", "routingPhoneNumber", "callProviderCallId",
                "status", "startedAt", "currentEscalationRuleOrder", "repeatCount",
                "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3,
                $4, $5, $6,
                'Initiated', $7, 1, 0,
                $7, $7, 1
            )
            "#,
        )
        .bind(id)
        .bind(parse_uuid(&log.project_id)?)
        .bind(parse_uuid(&log.incoming_call_policy_id)?)
        .bind(&log.caller_phone_number)
        .bind(&log.routing_phone_number)
        .bind(&log.call_provider_call_id)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(IncomingCallLogRecord {
            id: id.to_string(),
            project_id: log.project_id.clone(),
            incoming_call_policy_id: log.incoming_call_policy_id.clone(),
            routing_phone_number: Some(log.routing_phone_number.clone()),
            caller_phone_number: Some(log.caller_phone_number.clone()),
            call_provider_call_id: Some(log.call_provider_call_id.clone()),
            status: "Initiated".to_owned(),
            current_escalation_rule_order: 1,
            repeat_count: 0,
            ended_at: None,
        })
    }

    async fn find_call_log_by_id(
        &self,
        call_log_id: &str,
    ) -> Result<Option<IncomingCallLogRecord>, DbError> {
        let Ok(uuid) = parse_uuid(call_log_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "incomingCallPolicyId", "routingPhoneNumber",
                   "callerPhoneNumber", "callProviderCallId", "status",
                   "currentEscalationRuleOrder", "repeatCount", "endedAt"
            FROM "IncomingCallLog"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.map(|r| IncomingCallLogRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r
                .get::<Option<Uuid>, _>("projectId")
                .map(|u| u.to_string())
                .unwrap_or_default(),
            incoming_call_policy_id: r
                .get::<Option<Uuid>, _>("incomingCallPolicyId")
                .map(|u| u.to_string())
                .unwrap_or_default(),
            routing_phone_number: r.get::<Option<String>, _>("routingPhoneNumber"),
            caller_phone_number: r.get::<Option<String>, _>("callerPhoneNumber"),
            call_provider_call_id: r.get::<Option<String>, _>("callProviderCallId"),
            status: r.get::<Option<String>, _>("status").unwrap_or_default(),
            current_escalation_rule_order: r
                .get::<Option<i32>, _>("currentEscalationRuleOrder")
                .unwrap_or(1),
            repeat_count: r.get::<Option<i32>, _>("repeatCount").unwrap_or(0),
            ended_at: r.get::<Option<DateTime<Utc>>, _>("endedAt"),
        }))
    }

    async fn update_call_log(
        &self,
        call_log_id: &str,
        patch: &IncomingCallLogPatch,
    ) -> Result<(), DbError> {
        let uuid = parse_uuid(call_log_id)?;
        let answered_by = patch
            .answered_by_user_id
            .as_deref()
            .and_then(|s| Uuid::try_parse(s).ok());
        sqlx::query(
            r#"
            UPDATE "IncomingCallLog"
            SET "status" = COALESCE($2, "status"),
                "statusMessage" = COALESCE($3, "statusMessage"),
                "currentEscalationRuleOrder" = COALESCE($4, "currentEscalationRuleOrder"),
                "repeatCount" = COALESCE($5, "repeatCount"),
                "answeredByUserId" = COALESCE($6, "answeredByUserId"),
                "endedAt" = COALESCE($7, "endedAt"),
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(patch.status.as_deref())
        .bind(patch.status_message.as_deref())
        .bind(patch.current_escalation_rule_order)
        .bind(patch.repeat_count)
        .bind(answered_by)
        .bind(patch.ended_at)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn create_call_log_item(
        &self,
        item: &NewIncomingCallLogItem,
    ) -> Result<IncomingCallLogItemRecord, DbError> {
        let id = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
            r#"
            INSERT INTO "IncomingCallLogItem" (
                "_id", "projectId", "incomingCallLogId", "incomingCallPolicyId",
                "incomingCallPolicyEscalationRuleId", "userId", "userPhoneNumber",
                "status", "startedAt", "isAnswered", "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3, $4,
                $5, $6, $7,
                'Ringing', $8, FALSE, $8, $8, 1
            )
            "#,
        )
        .bind(id)
        .bind(parse_uuid(&item.project_id)?)
        .bind(parse_uuid(&item.incoming_call_log_id)?)
        .bind(parse_uuid(&item.incoming_call_policy_id)?)
        .bind(parse_uuid(&item.incoming_call_policy_escalation_rule_id)?)
        .bind(parse_uuid(&item.user_id)?)
        .bind(&item.user_phone_number)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(IncomingCallLogItemRecord {
            id: id.to_string(),
            project_id: item.project_id.clone(),
            incoming_call_log_id: item.incoming_call_log_id.clone(),
            incoming_call_policy_escalation_rule_id: Some(
                item.incoming_call_policy_escalation_rule_id.clone(),
            ),
            user_id: Some(item.user_id.clone()),
            user_phone_number: Some(item.user_phone_number.clone()),
            status: "Ringing".to_owned(),
            is_answered: false,
        })
    }

    async fn find_call_log_item_by_id(
        &self,
        item_id: &str,
    ) -> Result<Option<IncomingCallLogItemRecord>, DbError> {
        let Ok(uuid) = parse_uuid(item_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "incomingCallLogId",
                   "incomingCallPolicyEscalationRuleId", "userId",
                   "userPhoneNumber", "status", "isAnswered"
            FROM "IncomingCallLogItem"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.map(|r| IncomingCallLogItemRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r
                .get::<Option<Uuid>, _>("projectId")
                .map(|u| u.to_string())
                .unwrap_or_default(),
            incoming_call_log_id: r
                .get::<Option<Uuid>, _>("incomingCallLogId")
                .map(|u| u.to_string())
                .unwrap_or_default(),
            incoming_call_policy_escalation_rule_id: r
                .get::<Option<Uuid>, _>("incomingCallPolicyEscalationRuleId")
                .map(|u| u.to_string()),
            user_id: r.get::<Option<Uuid>, _>("userId").map(|u| u.to_string()),
            user_phone_number: r.get::<Option<String>, _>("userPhoneNumber"),
            status: r.get::<Option<String>, _>("status").unwrap_or_default(),
            is_answered: r.get::<Option<bool>, _>("isAnswered").unwrap_or(false),
        }))
    }

    async fn update_call_log_item(
        &self,
        item_id: &str,
        patch: &IncomingCallLogItemPatch,
    ) -> Result<(), DbError> {
        let uuid = parse_uuid(item_id)?;
        sqlx::query(
            r#"
            UPDATE "IncomingCallLogItem"
            SET "status" = COALESCE($2, "status"),
                "dialDurationInSeconds" = COALESCE($3, "dialDurationInSeconds"),
                "isAnswered" = COALESCE($4, "isAnswered"),
                "endedAt" = COALESCE($5, "endedAt"),
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(patch.status.as_deref())
        .bind(patch.dial_duration_in_seconds)
        .bind(patch.is_answered)
        .bind(patch.ended_at)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }
}

// ============================================================================
// TwiML rendering for Incoming Call routing
// ============================================================================

fn push_xml_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

fn push_xml_attr(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
}

fn greeting_voice(language: Option<&str>) -> Option<&'static CatalogCallVoice> {
    let lang = language?.trim();
    if lang.is_empty() || lang.eq_ignore_ascii_case("en") {
        return None;
    }
    get_call_voice_for_language(CALL_VOICES.first(), Some(lang))
}

fn push_say(out: &mut String, message: &str, voice: Option<&CatalogCallVoice>) {
    let spoken = to_spoken_text(message);
    if spoken.trim().is_empty() {
        return;
    }
    out.push_str("<Say");
    if let Some(v) = voice {
        out.push_str(" voice=\"");
        push_xml_attr(out, v.value);
        out.push_str("\" language=\"");
        push_xml_attr(out, v.language);
        out.push('"');
    }
    out.push('>');
    push_xml_text(out, &spoken);
    out.push_str("</Say>");
}

/// Generates hangup TwiML, optionally speaking `message` first.
pub fn generate_hangup_twiml(message: Option<&str>, language: Option<&str>) -> String {
    let voice = greeting_voice(language);
    let mut inside = String::new();
    if let Some(msg) = message.filter(|m| !m.trim().is_empty()) {
        push_say(&mut inside, msg, voice);
    }
    inside.push_str("<Hangup/>");
    format!("{XML_DECLARATION}<Response>{inside}</Response>")
}

/// Generates greeting + `<Dial>` TwiML forwarding the incoming caller to `to_phone_number`.
pub fn generate_greeting_and_dial_twiml(
    message: &str,
    to_phone_number: &str,
    from_phone_number: &str,
    timeout_seconds: i32,
    status_callback_url: &str,
    language: Option<&str>,
) -> String {
    let voice = greeting_voice(language);
    let mut inside = String::new();
    push_say(&mut inside, message, voice);
    inside.push_str("<Dial timeout=\"");
    inside.push_str(&timeout_seconds.to_string());
    inside.push_str("\" callerId=\"");
    push_xml_attr(&mut inside, from_phone_number);
    inside.push_str("\" action=\"");
    push_xml_attr(&mut inside, status_callback_url);
    inside.push_str("\" method=\"POST\"><Number>");
    push_xml_text(&mut inside, to_phone_number);
    inside.push_str("</Number></Dial>");
    format!("{XML_DECLARATION}<Response>{inside}</Response>")
}

fn xml_response(xml: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/xml; charset=utf-8")],
        xml,
    )
        .into_response()
}

fn plain_status(status: StatusCode, body: &'static str) -> Response {
    (status, body).into_response()
}

fn first_param<'a>(params: &'a BTreeMap<String, Vec<String>>, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(val) = params
            .get(*key)
            .and_then(|v| v.first())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            return Some(val);
        }
    }
    None
}

/// Gap-safe rule ordering matching Node's `getIncomingCallRulesToTry`:
/// skips already-dialled rule and every rule before it in `(order ASC, createdAt ASC)`.
fn rules_after<'a>(
    rules: &'a [IncomingCallEscalationRuleRecord],
    dialled_rule_id: Option<&str>,
    dialled_order: Option<i32>,
) -> Vec<&'a IncomingCallEscalationRuleRecord> {
    if let Some(id) = dialled_rule_id {
        if let Some(idx) = rules.iter().position(|r| r.id.eq_ignore_ascii_case(id)) {
            return rules[idx + 1..].iter().collect();
        }
    }
    if let Some(order) = dialled_order {
        return rules.iter().filter(|r| r.order > order).collect();
    }
    rules.iter().collect()
}

async fn next_rule_with_responder(
    store: &dyn IncomingCallStore,
    policy_id: &str,
    project_id: &str,
    dialled_rule_id: Option<&str>,
    dialled_order: Option<i32>,
) -> Result<Option<(IncomingCallEscalationRuleRecord, IncomingCallResponder)>, DbError> {
    let rules = store.list_escalation_rules(policy_id).await?;
    for rule in rules_after(&rules, dialled_rule_id, dialled_order) {
        if let Some(responder) = store.resolve_responder_for_rule(project_id, rule).await? {
            return Ok(Some((rule.clone(), responder)));
        }
    }
    Ok(None)
}

fn dial_status_callback_url(public_base: &str, call_log_id: &str, item_id: &str) -> String {
    format!(
        "{}/notification/incoming-call/dial-status/{call_log_id}/{item_id}",
        public_base.trim_end_matches('/')
    )
}

/// `POST /incoming-call/voice` — handles a new incoming phone call routed by policy.
pub(crate) async fn handle_incoming_call_voice(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let params = parse_form_params(&body);
    let Some(called_phone) = first_param(&params, &["To", "Called", "to"]) else {
        return plain_status(StatusCode::BAD_REQUEST, "Bad Request");
    };
    let caller_phone = first_param(&params, &["From", "Caller", "from"])
        .unwrap_or("unknown")
        .to_owned();
    let provider_call_id = first_param(&params, &["CallSid", "callSid", "call_control_id"])
        .unwrap_or("")
        .to_owned();

    let Some(store) = &state.incoming_call_store else {
        return plain_status(StatusCode::BAD_REQUEST, "Configuration error");
    };

    let (policy, config_id) = match store.find_policy_by_phone(called_phone).await {
        Ok(Some(found)) => found,
        Ok(None) => return plain_status(StatusCode::NOT_FOUND, "Policy not found"),
        Err(e) => {
            tracing::error!("Incoming call policy lookup failed: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    // Verify Twilio webhook signature using the config that provisioned this number.
    let mut auth_tokens = Vec::new();
    if let Some(cfg_id) = config_id.as_deref() {
        match store.find_twilio_auth_token(cfg_id).await {
            Ok(Some(tok)) if !tok.is_empty() => auth_tokens.push(tok),
            Ok(_) => {}
            Err(e) => {
                tracing::error!("Failed to load Twilio config for incoming call: {e}");
                return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
            }
        }
    }
    if auth_tokens.is_empty() {
        if let Some(server_tok) = state
            .twilio_webhook_auth_token
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            auth_tokens.push(server_tok.to_owned());
        }
    }
    if auth_tokens.is_empty() {
        return plain_status(StatusCode::BAD_REQUEST, "Policy not configured correctly");
    }

    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    if !verify_any_twilio_auth_token(&auth_tokens, &headers, &urls, &params) {
        return plain_status(StatusCode::FORBIDDEN, "Forbidden");
    }

    let call_log = match store
        .create_call_log(&NewIncomingCallLog {
            project_id: policy.project_id.clone(),
            incoming_call_policy_id: policy.id.clone(),
            caller_phone_number: caller_phone,
            routing_phone_number: called_phone.to_owned(),
            call_provider_call_id: provider_call_id,
        })
        .await
    {
        Ok(log) => log,
        Err(e) => {
            tracing::error!("Failed to create IncomingCallLog: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    if !policy.is_enabled {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    status: Some("Failed".to_owned()),
                    status_message: Some("Incoming call policy is disabled.".to_owned()),
                    ended_at: Some(Utc::now()),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
        return xml_response(generate_hangup_twiml(
            Some(INCOMING_CALL_POLICY_OFF_MESSAGE),
            policy.greeting_language.as_deref(),
        ));
    }

    let first =
        match next_rule_with_responder(store.as_ref(), &policy.id, &policy.project_id, None, None)
            .await
        {
            Ok(res) => res,
            Err(e) => {
                tracing::error!("Failed to resolve incoming call escalation rule: {e}");
                return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
            }
        };

    let Some((first_rule, responder)) = first else {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    status: Some("NoAnswer".to_owned()),
                    status_message: Some("No on-call engineer available.".to_owned()),
                    ended_at: Some(Utc::now()),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
        let msg = policy
            .no_one_available_message
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE);
        return xml_response(generate_hangup_twiml(
            Some(msg),
            policy.greeting_language.as_deref(),
        ));
    };

    if first_rule.order != 1 {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    current_escalation_rule_order: Some(first_rule.order),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
    }

    let item = match store
        .create_call_log_item(&NewIncomingCallLogItem {
            project_id: policy.project_id.clone(),
            incoming_call_log_id: call_log.id.clone(),
            incoming_call_policy_id: policy.id.clone(),
            incoming_call_policy_escalation_rule_id: first_rule.id.clone(),
            user_id: responder.user_id.clone(),
            user_phone_number: responder.phone_number.clone(),
        })
        .await
    {
        Ok(item) => item,
        Err(e) => {
            tracing::error!("Failed to create IncomingCallLogItem: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    let greeting = policy
        .greeting_message
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_INCOMING_CALL_GREETING_MESSAGE);
    let callback_url =
        dial_status_callback_url(&state.twilio_public_base_url, &call_log.id, &item.id);
    let from_number = call_log
        .routing_phone_number
        .as_deref()
        .unwrap_or(called_phone);
    let ring_seconds = incoming_call_ring_seconds(first_rule.escalate_after_seconds);

    xml_response(generate_greeting_and_dial_twiml(
        greeting,
        &responder.phone_number,
        from_number,
        ring_seconds,
        &callback_url,
        policy.greeting_language.as_deref(),
    ))
}

#[derive(Debug, Deserialize)]
pub(crate) struct DialStatusQuery {
    #[serde(rename = "callLogId")]
    call_log_id: Option<String>,
    #[serde(rename = "callLogItemId", alias = "itemId")]
    call_log_item_id: Option<String>,
}

/// `POST /incoming-call/dial-status/{callLogId}/{callLogItemId}` — handles dial completion,
/// escalation to the next rule, policy repetition, or final missed-call hangup.
pub(crate) async fn handle_incoming_call_dial_status_path(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, call_log_item_id)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_incoming_call_dial_status_inner(
        state,
        &call_log_id,
        &call_log_item_id,
        uri,
        headers,
        body,
    )
    .await
}

/// `POST /incoming-call/dial-status?callLogId=...&callLogItemId=...` query-parameter variant.
pub(crate) async fn handle_incoming_call_dial_status_query(
    State(state): State<Arc<NotificationRouterState>>,
    Query(q): Query<DialStatusQuery>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (Some(call_log_id), Some(call_log_item_id)) = (q.call_log_id, q.call_log_item_id) else {
        return plain_status(StatusCode::BAD_REQUEST, "Invalid webhook URL");
    };
    handle_incoming_call_dial_status_inner(
        state,
        &call_log_id,
        &call_log_item_id,
        uri,
        headers,
        body,
    )
    .await
}

async fn handle_incoming_call_dial_status_inner(
    state: Arc<NotificationRouterState>,
    call_log_id: &str,
    call_log_item_id: &str,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.incoming_call_store else {
        return plain_status(StatusCode::BAD_REQUEST, "Configuration error");
    };

    let call_log = match store.find_call_log_by_id(call_log_id).await {
        Ok(Some(log)) => log,
        Ok(None) => return plain_status(StatusCode::NOT_FOUND, "Call log not found"),
        Err(e) => {
            tracing::error!("Failed to load IncomingCallLog: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    let policy = match store
        .find_policy_by_id(&call_log.incoming_call_policy_id)
        .await
    {
        Ok(Some(p)) => p,
        Ok(None) => return plain_status(StatusCode::BAD_REQUEST, "Configuration error"),
        Err(e) => {
            tracing::error!("Failed to load IncomingCallPolicy: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    let config_id = match store
        .find_phone_config_id(&policy.id, call_log.routing_phone_number.as_deref())
        .await
    {
        Ok(Some(id)) => Some(id),
        Ok(None) => policy.project_call_sms_config_id.clone(),
        Err(e) => {
            tracing::error!("Failed to resolve phone config for dial-status: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    let mut auth_tokens = Vec::new();
    if let Some(cfg_id) = config_id.as_deref() {
        if let Ok(Some(tok)) = store.find_twilio_auth_token(cfg_id).await {
            if !tok.is_empty() {
                auth_tokens.push(tok);
            }
        }
    }
    if auth_tokens.is_empty() {
        if let Some(server_tok) = state
            .twilio_webhook_auth_token
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            auth_tokens.push(server_tok.to_owned());
        }
    }
    if auth_tokens.is_empty() {
        return plain_status(StatusCode::BAD_REQUEST, "Configuration error");
    }

    let params = parse_form_params(&body);
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    if !verify_any_twilio_auth_token(&auth_tokens, &headers, &urls, &params) {
        return plain_status(StatusCode::FORBIDDEN, "Forbidden");
    }

    let item = match store.find_call_log_item_by_id(call_log_item_id).await {
        Ok(Some(it)) => it,
        Ok(None) => return xml_response(generate_hangup_twiml(None, None)),
        Err(e) => {
            tracing::error!("Failed to load IncomingCallLogItem: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    if !item.incoming_call_log_id.eq_ignore_ascii_case(&call_log.id) {
        return plain_status(
            StatusCode::BAD_REQUEST,
            "Call log item does not belong to this call log",
        );
    }

    // Idempotency: if the call already ended, do not dial anyone again.
    if call_log.ended_at.is_some() {
        return xml_response(generate_hangup_twiml(None, None));
    }

    let dial_call_status = first_param(&params, &["DialCallStatus", "dialCallStatus"])
        .unwrap_or("")
        .to_ascii_lowercase();
    let call_status = first_param(&params, &["CallStatus", "callStatus"])
        .unwrap_or("")
        .to_ascii_lowercase();
    let dial_duration_secs = first_param(&params, &["DialCallDuration", "dialCallDuration"])
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);

    let is_answered = matches!(dial_call_status.as_str(), "completed" | "answered");
    let caller_hung_up = !is_answered && matches!(call_status.as_str(), "completed" | "canceled");

    let attempt_status = if is_answered {
        "Connected"
    } else if caller_hung_up {
        "CallerHungUp"
    } else {
        match dial_call_status.as_str() {
            "busy" => "Busy",
            "failed" => "Failed",
            _ => "NoAnswer",
        }
    };

    let now = Utc::now();
    let _ = store
        .update_call_log_item(
            &item.id,
            &IncomingCallLogItemPatch {
                status: Some(attempt_status.to_owned()),
                dial_duration_in_seconds: Some(dial_duration_secs),
                is_answered: Some(is_answered),
                ended_at: Some(now),
            },
        )
        .await;

    if is_answered {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    status: Some("Completed".to_owned()),
                    answered_by_user_id: item.user_id.clone(),
                    ended_at: Some(now),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
        return xml_response(generate_hangup_twiml(None, None));
    }

    if caller_hung_up {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    status: Some("CallerHungUp".to_owned()),
                    ended_at: Some(now),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
        return xml_response(generate_hangup_twiml(None, None));
    }

    // Advance to the next escalation rule with an available responder.
    if let Ok(Some((next_rule, next_responder))) = next_rule_with_responder(
        store.as_ref(),
        &policy.id,
        &policy.project_id,
        item.incoming_call_policy_escalation_rule_id.as_deref(),
        Some(call_log.current_escalation_rule_order),
    )
    .await
    {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    current_escalation_rule_order: Some(next_rule.order),
                    status: Some("Escalated".to_owned()),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
        return dial_next_responder(
            store.as_ref(),
            &state.twilio_public_base_url,
            &policy,
            &call_log,
            &next_rule,
            &next_responder,
        )
        .await;
    }

    // Repeat policy from first available rule if repeats remain.
    let repeats_allowed = incoming_call_policy_repeats_allowed(
        policy.repeat_policy_if_no_one_answers,
        policy.repeat_policy_if_no_one_answers_times,
    );
    if call_log.repeat_count < repeats_allowed {
        if let Ok(Some((repeat_rule, repeat_responder))) =
            next_rule_with_responder(store.as_ref(), &policy.id, &policy.project_id, None, None)
                .await
        {
            let _ = store
                .update_call_log(
                    &call_log.id,
                    &IncomingCallLogPatch {
                        current_escalation_rule_order: Some(repeat_rule.order),
                        repeat_count: Some(call_log.repeat_count + 1),
                        status: Some("Escalated".to_owned()),
                        ..IncomingCallLogPatch::default()
                    },
                )
                .await;
            return dial_next_responder(
                store.as_ref(),
                &state.twilio_public_base_url,
                &policy,
                &call_log,
                &repeat_rule,
                &repeat_responder,
            )
            .await;
        }
    }

    // Nobody answered and no repeats left.
    let _ = store
        .update_call_log(
            &call_log.id,
            &IncomingCallLogPatch {
                status: Some("NoAnswer".to_owned()),
                ended_at: Some(now),
                ..IncomingCallLogPatch::default()
            },
        )
        .await;
    let no_answer_msg = policy
        .no_answer_message
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE);
    xml_response(generate_hangup_twiml(
        Some(no_answer_msg),
        policy.greeting_language.as_deref(),
    ))
}

async fn dial_next_responder(
    store: &dyn IncomingCallStore,
    public_base: &str,
    policy: &IncomingCallPolicyRecord,
    call_log: &IncomingCallLogRecord,
    rule: &IncomingCallEscalationRuleRecord,
    responder: &IncomingCallResponder,
) -> Response {
    let next_item = match store
        .create_call_log_item(&NewIncomingCallLogItem {
            project_id: policy.project_id.clone(),
            incoming_call_log_id: call_log.id.clone(),
            incoming_call_policy_id: policy.id.clone(),
            incoming_call_policy_escalation_rule_id: rule.id.clone(),
            user_id: responder.user_id.clone(),
            user_phone_number: responder.phone_number.clone(),
        })
        .await
    {
        Ok(item) => item,
        Err(e) => {
            tracing::error!("Failed to create escalation IncomingCallLogItem: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };
    let callback_url = dial_status_callback_url(public_base, &call_log.id, &next_item.id);
    let from_number = call_log
        .routing_phone_number
        .as_deref()
        .or(policy.routing_phone_number.as_deref())
        .unwrap_or("");
    let ring_seconds = incoming_call_ring_seconds(rule.escalate_after_seconds);

    xml_response(generate_greeting_and_dial_twiml(
        INCOMING_CALL_NEXT_ENGINEER_MESSAGE,
        &responder.phone_number,
        from_number,
        ring_seconds,
        &callback_url,
        policy.greeting_language.as_deref(),
    ))
}
