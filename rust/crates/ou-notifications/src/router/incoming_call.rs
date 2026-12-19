//! Incoming call routing endpoints (`POST /incoming-call/voice` and
//! `POST /incoming-call/dial-status/{callLogId}/{callLogItemId}`), ported from Node's
//! `packages/App/FeatureSet/Notification/API/IncomingCall.ts` (`#13925`).
//!
//! Routes incoming voice calls through `IncomingCallPolicy`, `IncomingCallPolicyPhoneNumber`,
//! `IncomingCallPolicyEscalationRule`, `UserIncomingCallNumber`/`UserCall`, and records
//! `IncomingCallLog` + `IncomingCallLogItem` in PostgreSQL.

use crate::email_log::EmailAbout;
use crate::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use crate::email_templates::EmailEnvelope;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use ou_i18n::ServerTranslator;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

use super::alt_callbacks::{
    parse_telephony_provider_kind, verify_telnyx_webhook_signature, verify_vonage_webhook_jwt,
    AltProviderCallbackSecrets,
};
use super::call_keypad::verify_any_twilio_auth_token;
use super::stores::{NotificationDataStore, ProjectCallSmsConfigRecord};
use super::{header_str, parse_form_params, twilio_webhook_urls, NotificationRouterState};
use crate::voice_sms::{
    get_call_voice_for_language, to_spoken_text, verify_plivo_v3_signature,
    verify_sip_voice_gateway_signature, CatalogCallVoice, TelephonyProviderKind, CALL_VOICES,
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

/// The no-one-available message a new policy is stored with
/// (`STORED_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE`): OneUptime's words, not the
/// team's, so a call says them in the policy's language.
pub const STORED_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE: &str =
    "We are sorry, but no on-call engineer is currently available. Please try again later or contact support.";

/// OneUptime's own messages (`ONEUPTIME_INCOMING_CALL_MESSAGES`): a policy
/// message that is one of them is said in the call's language.
pub const ONEUPTIME_INCOMING_CALL_MESSAGES: [&str; 6] = [
    DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
    DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE,
    DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
    STORED_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
    INCOMING_CALL_POLICY_OFF_MESSAGE,
    INCOMING_CALL_NEXT_ENGINEER_MESSAGE,
];

/// Whether `message` is one of OneUptime's own (`isOneUptimeIncomingCallMessage`).
pub fn is_oneuptime_incoming_call_message(message: Option<&str>) -> bool {
    let words = message.unwrap_or_default().trim();
    !words.is_empty() && ONEUPTIME_INCOMING_CALL_MESSAGES.contains(&words)
}

/// What a call says for one of a policy's messages (`getIncomingCallMessageWords`
/// with `getCallTranslator(language)`): the team's own words as stored; else
/// OneUptime's - the message kept, or `default_message` while it is empty -
/// worded in `language` from the server's locales.
pub fn incoming_call_message_words(
    message: Option<&str>,
    default_message: &str,
    language: &str,
) -> String {
    match message.filter(|m| !m.is_empty()) {
        Some(own) if !is_oneuptime_incoming_call_message(Some(own)) => own.to_owned(),
        stored => {
            let english = stored.map_or(default_message, str::trim);
            let worded = ServerTranslator::plain(Some(language)).translate_text(english);
            if worded.is_empty() {
                english.to_owned()
            } else {
                worded
            }
        }
    }
}

/// The language Twilio speaks a policy's greetings in
/// (`getIncomingCallGreetingSpeech(...).language`): the policy's, when a
/// voice speaks it, else English.
fn twilio_greeting_language(policy_language: Option<&str>) -> String {
    let language = policy_language.unwrap_or_default().trim();
    let spoken = language != "en"
        && greeting_voice(Some(language)).is_some_and(|voice| voice.reader_language == language);
    if spoken {
        language.to_owned()
    } else {
        "en".to_owned()
    }
}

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

    /// Reads the full `ProjectCallSMSConfig` row (including Telnyx/Vonage/Plivo/SIP provider
    /// type & secrets) for multi-provider webhook signature verification (`#14417` Finding 3).
    async fn find_call_sms_config(
        &self,
        _config_id: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
        Ok(None)
    }

    /// Notifies incoming-call policy owners (`IncomingCallPolicyOwnerUser` /
    /// `IncomingCallPolicyOwnerTeam` / fallback project owners) when an incoming call goes
    /// unanswered (`#14417` Finding 3).
    async fn notify_missed_call(
        &self,
        _mail_service: Option<&Arc<MailService>>,
        _public_base_url: &str,
        _policy: &IncomingCallPolicyRecord,
        _call_log: &IncomingCallLogRecord,
        _reason: &str,
    ) {
    }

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

    async fn resolve_schedule_candidate_users(
        &self,
        proj_uuid: Uuid,
        sched_uuid: Uuid,
    ) -> Result<Vec<Uuid>, DbError> {
        // 1. Read the schedule's current on-roster responder (`currentUserIdOnRoster`).
        let roster_user: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT "currentUserIdOnRoster"
            FROM "OnCallDutyPolicySchedule"
            WHERE "_id" = $1
              AND "projectId" = $2
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(sched_uuid)
        .bind(proj_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?
        .flatten();

        let base_user = match roster_user {
            Some(uid) => Some(uid),
            None => {
                // Fallback for freshly-created schedules before the first roster tick:
                // pick the first active layer's first layer user.
                sqlx::query_scalar::<_, Uuid>(
                    r#"
                    SELECT lu."userId"
                    FROM "OnCallDutyPolicyScheduleLayer" l
                    INNER JOIN "OnCallDutyPolicyScheduleLayerUser" lu
                      ON lu."onCallDutyPolicyScheduleLayerId" = l."_id"
                     AND lu."deletedAt" IS NULL
                    WHERE l."onCallDutyPolicyScheduleId" = $1
                      AND l."projectId" = $2
                      AND l."deletedAt" IS NULL
                      AND l."startsAt" <= NOW()
                    ORDER BY l."order" ASC, lu."order" ASC, lu."createdAt" ASC
                    LIMIT 1
                    "#,
                )
                .bind(sched_uuid)
                .bind(proj_uuid)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?
            }
        };

        let Some(base_uid) = base_user else {
            return Ok(Vec::new());
        };

        // 2. Check active `OnCallDutyPolicyUserOverride` covering `base_uid` at `NOW()`.
        //    If a substitute user (`routeAlertsToUserId`) is set, try the substitute first
        //    and fall back to `base_uid` if the substitute is not an active member with a phone.
        //    If `routeAlertsToUserId` is NULL (skip/OOO override), skip `base_uid`.
        let override_row: Option<(Option<Uuid>,)> = sqlx::query_as(
            r#"
            SELECT "routeAlertsToUserId"
            FROM "OnCallDutyPolicyUserOverride"
            WHERE "projectId" = $1
              AND "overrideUserId" = $2
              AND "startsAt" <= NOW()
              AND "endsAt" > NOW()
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1
            "#,
        )
        .bind(proj_uuid)
        .bind(base_uid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        match override_row {
            Some((Some(substitute_uid),)) => Ok(vec![substitute_uid, base_uid]),
            Some((None,)) => Ok(Vec::new()),
            None => Ok(vec![base_uid]),
        }
    }

    async fn lookup_verified_responder(
        &self,
        proj_uuid: Uuid,
        user_uuid: Uuid,
    ) -> Result<Option<IncomingCallResponder>, DbError> {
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

    async fn find_call_sms_config(
        &self,
        config_id: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
        self.data_store.find_call_sms_config(config_id).await
    }

    async fn notify_missed_call(
        &self,
        mail_service: Option<&Arc<MailService>>,
        public_base_url: &str,
        policy: &IncomingCallPolicyRecord,
        call_log: &IncomingCallLogRecord,
        reason: &str,
    ) {
        let Some(mail) = mail_service else {
            return;
        };
        let (Ok(proj_uuid), Ok(policy_uuid)) =
            (parse_uuid(&policy.project_id), parse_uuid(&policy.id))
        else {
            return;
        };
        let policy_name: String = sqlx::query_scalar(
            r#"SELECT "name" FROM "IncomingCallPolicy" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(policy_uuid)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "Incoming Call Policy".to_owned());

        let mut recipients: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT DISTINCT u."_id", u."email"
               FROM "User" u
               WHERE u."deletedAt" IS NULL
                 AND u."email" IS NOT NULL
                 AND BTRIM(u."email") <> ''
                 AND (
                     u."_id" IN (
                         SELECT "userId" FROM "IncomingCallPolicyOwnerUser"
                         WHERE "incomingCallPolicyId" = $1 AND "deletedAt" IS NULL
                     )
                     OR u."_id" IN (
                         SELECT tm."userId"
                         FROM "IncomingCallPolicyOwnerTeam" ot
                         INNER JOIN "TeamMember" tm ON tm."teamId" = ot."teamId"
                         WHERE ot."incomingCallPolicyId" = $1
                           AND ot."deletedAt" IS NULL
                           AND tm."deletedAt" IS NULL
                           AND tm."hasAcceptedInvitation" = TRUE
                     )
                 )"#,
        )
        .bind(policy_uuid)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        if recipients.is_empty() {
            recipients = sqlx::query_as(
                r#"SELECT DISTINCT u."_id", u."email"
                   FROM "TeamMember" tm
                   INNER JOIN "TeamPermission" tp ON tp."teamId" = tm."teamId" AND tp."deletedAt" IS NULL
                   INNER JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
                   WHERE tm."projectId" = $1
                     AND tm."deletedAt" IS NULL
                     AND tm."hasAcceptedInvitation" = TRUE
                     AND tp."permission" = 'ProjectOwner'
                     AND u."email" IS NOT NULL
                     AND BTRIM(u."email") <> ''"#,
            )
            .bind(proj_uuid)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();
        }

        let caller = call_log.caller_phone_number.as_deref().unwrap_or("unknown");
        let routed = call_log.routing_phone_number.as_deref().unwrap_or("");
        let log_url = format!(
            "{}/dashboard/{}/on-call-duty/incoming-call-policies/{}/logs",
            public_base_url.trim_end_matches('/'),
            policy.project_id,
            policy.id
        );
        let subject = format!("Missed incoming call on {policy_name}");
        let mut vars = Map::new();
        vars.insert("subject".to_owned(), json!(subject));
        vars.insert(
            "message".to_owned(),
            json!(format!(
                "<p>An incoming call from <strong>{}</strong> to <strong>{}</strong> on policy <strong>{}</strong> went unanswered.</p><p>Reason: {}</p><p><a href=\"{}\">View call logs</a></p>",
                escape_html(caller),
                escape_html(routed),
                escape_html(&policy_name),
                escape_html(reason),
                escape_html(&log_url),
            )),
        );
        for (uid, to_email) in recipients {
            let email = OutgoingEmail {
                to_email,
                envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_owned()),
                    vars: vars.clone(),
                    ..EmailEnvelope::default()
                },
                ..OutgoingEmail::default()
            };
            let opts = EmailSendOptions {
                project_id: Some(policy.project_id.clone()),
                about: EmailAbout {
                    user_id: Some(uid.to_string()),
                    ..EmailAbout::default()
                },
                ..EmailSendOptions::default()
            };
            let _ = mail.send(&email, &opts).await;
        }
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
        let Ok(proj_uuid) = parse_uuid(project_id) else {
            return Ok(None);
        };

        // Determine candidate user(s): direct `userId`, or currently on-call user from
        // `onCallDutyPolicyScheduleId` (honoring active overrides, `#14417` Finding 3).
        let candidate_user_ids: Vec<Uuid> = if let Some(user_id_str) = rule.user_id.as_deref() {
            match parse_uuid(user_id_str) {
                Ok(u) => vec![u],
                Err(_) => return Ok(None),
            }
        } else if let Some(sched_id_str) = rule.on_call_duty_policy_schedule_id.as_deref() {
            let Ok(sched_uuid) = parse_uuid(sched_id_str) else {
                return Ok(None);
            };
            self.resolve_schedule_candidate_users(proj_uuid, sched_uuid)
                .await?
        } else {
            return Ok(None);
        };

        for user_uuid in candidate_user_ids {
            if let Some(responder) = self.lookup_verified_responder(proj_uuid, user_uuid).await? {
                return Ok(Some(responder));
            }
        }
        Ok(None)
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

// ============================================================================
// The SIP voice gateway's answers (Node's SipVoiceGatewayIncomingCallProvider)
// ============================================================================

/// How the provider that sent an Incoming Call Policy webhook reads the
/// policy's answer (Node's `getResponseContentType` and `generate*Response`
/// of each call provider): TwiML, the SIP voice gateway's steps, a Vonage
/// NCCO, or Plivo XML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncomingCallAnswerFormat {
    /// `<Response>` TwiML: Twilio's, and Telnyx's TeXML.
    Twiml,
    /// A JSON array of `say`, `dial` and `hangup` steps, which the SIP voice
    /// gateway runs on the call (`rust/crates/ou-sip-gateway/src/inbound.rs`),
    /// spoken in `language` when the policy names none.
    SipGatewayActions { language: String },
    /// A Vonage NCCO (`application/json`): `talk` and `connect` actions, as Node's
    /// `VonageCallProvider` wrote them.
    VonageNcco,
    /// Plivo XML (`text/xml`): `<Speak>`, `<Dial>` and `<Hangup/>`, spoken in `voice` when
    /// the configuration names one, as Node's `PlivoCallProvider` wrote them.
    PlivoXml { voice: Option<String> },
}

impl IncomingCallAnswerFormat {
    /// The format of the provider the call's provisioning is on: the SIP voice gateway's
    /// steps when it is the gateway's, or the request carries the gateway's signature (only
    /// the gateway signs with `X-OneUptime-Signature`, and the request has been verified
    /// before this is asked); a Vonage NCCO for Vonage, Plivo XML for Plivo; TwiML otherwise.
    pub fn of_request(
        provider_config: Option<&ProjectCallSmsConfigRecord>,
        headers: &HeaderMap,
    ) -> Self {
        let kind = provider_config
            .and_then(|c| c.provider_type.as_deref())
            .and_then(parse_telephony_provider_kind);
        if kind == Some(TelephonyProviderKind::Vonage) {
            return Self::VonageNcco;
        }
        if kind == Some(TelephonyProviderKind::Plivo) {
            // `readPlivoConfig`: the configuration's `callVoice`, else the config's own voice.
            let voice = provider_config.and_then(|c| {
                c.provider_config
                    .as_ref()
                    .and_then(|cfg| cfg.get("callVoice"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .or_else(|| {
                        c.twilio_call_voice
                            .as_deref()
                            .map(str::trim)
                            .filter(|v| !v.is_empty())
                    })
                    .map(str::to_owned)
            });
            return Self::PlivoXml { voice };
        }
        if kind != Some(TelephonyProviderKind::SipVoiceGateway)
            && header_str(headers, "x-oneuptime-signature").is_none()
        {
            return Self::Twiml;
        }
        // `extractSipGatewaySettings`' voiceLanguage, else `en-US`.
        let configured = provider_config
            .and_then(|c| c.provider_config.as_ref())
            .and_then(|cfg| {
                ["voiceLanguage", "voice"].iter().find_map(|key| {
                    cfg.get(*key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                })
            });
        Self::SipGatewayActions {
            language: configured.unwrap_or("en-US").to_owned(),
        }
    }

    /// The language the provider speaks the policy's greetings in
    /// (`getGreetingLanguage`): Twilio's, the policy's when it has a voice of
    /// it, else English; Vonage's and Plivo's, the policy's, else `en-US`; the
    /// SIP voice gateway's, the policy's, else its own voice language.
    fn greeting_language(&self, policy_language: Option<&str>) -> String {
        match self {
            Self::Twiml => twilio_greeting_language(policy_language),
            Self::SipGatewayActions { language } => {
                sip_language(policy_language, language).to_owned()
            }
            Self::VonageNcco | Self::PlivoXml { .. } => {
                sip_language(policy_language, DEFAULT_PROVIDER_GREETING_LANGUAGE).to_owned()
            }
        }
    }

    /// What the call says for one of the policy's messages (`getSpokenMessage`),
    /// in the language the provider speaks its greetings in.
    fn spoken(
        &self,
        message: Option<&str>,
        default_message: &str,
        policy_language: Option<&str>,
    ) -> String {
        incoming_call_message_words(
            message,
            default_message,
            &self.greeting_language(policy_language),
        )
    }

    /// Hangs up, saying `message` first when there is one.
    fn hangup(&self, message: Option<&str>, language: Option<&str>) -> Response {
        match self {
            Self::Twiml => xml_response(generate_hangup_twiml(message, language)),
            Self::SipGatewayActions { language: default } => sip_actions_response(
                generate_hangup_sip_actions(message, sip_language(language, default)),
            ),
            Self::VonageNcco => ncco_response(generate_hangup_ncco(
                message,
                sip_language(language, DEFAULT_PROVIDER_GREETING_LANGUAGE),
            )),
            Self::PlivoXml { voice } => xml_response(generate_hangup_plivo_xml(
                message,
                sip_language(language, DEFAULT_PROVIDER_GREETING_LANGUAGE),
                voice.as_deref(),
            )),
        }
    }

    /// Says `message`, then dials `to_phone_number`.
    fn greeting_and_dial(
        &self,
        message: &str,
        to_phone_number: &str,
        from_phone_number: &str,
        timeout_seconds: i32,
        status_callback_url: &str,
        language: Option<&str>,
    ) -> Response {
        match self {
            Self::Twiml => xml_response(generate_greeting_and_dial_twiml(
                message,
                to_phone_number,
                from_phone_number,
                timeout_seconds,
                status_callback_url,
                language,
            )),
            Self::SipGatewayActions { language: default } => {
                sip_actions_response(generate_greeting_and_dial_sip_actions(
                    message,
                    to_phone_number,
                    from_phone_number,
                    timeout_seconds,
                    status_callback_url,
                    sip_language(language, default),
                ))
            }
            Self::VonageNcco => ncco_response(generate_greeting_and_dial_ncco(
                message,
                to_phone_number,
                from_phone_number,
                timeout_seconds,
                status_callback_url,
                sip_language(language, DEFAULT_PROVIDER_GREETING_LANGUAGE),
            )),
            Self::PlivoXml { voice } => xml_response(generate_greeting_and_dial_plivo_xml(
                message,
                to_phone_number,
                from_phone_number,
                timeout_seconds,
                status_callback_url,
                sip_language(language, DEFAULT_PROVIDER_GREETING_LANGUAGE),
                voice.as_deref(),
            )),
        }
    }

    /// Whether the numbers the provider names are digits without their `+` (Vonage's and
    /// Plivo's), which Node gave back their `+` (`ensureLeadingPlus`).
    fn names_numbers_without_plus(&self) -> bool {
        matches!(self, Self::VonageNcco | Self::PlivoXml { .. })
    }

    /// How the dialled responder's call ended, as the provider reports it on the dial-status
    /// route (Node's `parseDialStatusWebhook` of each provider); `None` for TwiML and the SIP
    /// voice gateway, which the route reads itself, and for a Vonage event of a call still on
    /// its way (`started`, `ringing`), which ends nothing.
    fn dial_result(
        &self,
        body: &[u8],
        params: &BTreeMap<String, Vec<String>>,
    ) -> Option<ProviderDialResult> {
        match self {
            Self::VonageNcco => vonage_dial_result(body, params),
            Self::PlivoXml { .. } => Some(plivo_dial_result(params)),
            Self::Twiml | Self::SipGatewayActions { .. } => None,
        }
    }
}

/// The greeting language Vonage and Plivo speak in when the policy names none
/// (`getGreetingLanguage`).
const DEFAULT_PROVIDER_GREETING_LANGUAGE: &str = "en-US";

/// How a dialled responder's call ended, as Vonage or Plivo reported it (`DialStatusData`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDialResult {
    /// `completed`, `busy`, `no-answer`, `canceled` or `failed`.
    pub status: &'static str,
    /// Whether the caller hung up while the responder's phone rang.
    pub caller_hung_up: bool,
    /// How long the dialled call lasted, when the provider said.
    pub duration_secs: Option<i32>,
}

/// A number field of a provider's report, as `Number(raw)` reads it: a JSON number, or text
/// that is one.
fn reported_seconds(value: Option<&Value>) -> Option<i32> {
    let seconds = match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    seconds.is_finite().then(|| {
        seconds
            .trunc()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    })
}

/// A Vonage event of the dialled leg, as Node's `VonageCallProvider.parseDialStatusWebhook`
/// read it: `completed` or `answered` answered it, `busy`, `timeout` or `unanswered` did not,
/// `cancelled` is the caller hanging up, anything else failed. An event of a call still on its
/// way (`started`, `ringing`) is no result: Vonage posts every state of the leg to its
/// `eventUrl`, and only the ones that end it move the policy on.
pub fn vonage_dial_result(
    body: &[u8],
    params: &BTreeMap<String, Vec<String>>,
) -> Option<ProviderDialResult> {
    let json: Option<Value> = serde_json::from_slice::<Value>(body)
        .ok()
        .filter(Value::is_object);
    let field = |name: &str| -> Option<Value> {
        json.as_ref()
            .and_then(|payload| payload.get(name).cloned())
            .or_else(|| first_param(params, &[name]).map(|v| Value::String(v.to_owned())))
    };
    let raw = field("status")
        .and_then(|status| status.as_str().map(str::to_owned))
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let status = match raw.as_str() {
        "started" | "ringing" => return None,
        "completed" | "answered" => "completed",
        "busy" => "busy",
        "timeout" | "unanswered" => "no-answer",
        "cancelled" | "canceled" => "canceled",
        _ => "failed",
    };
    Some(ProviderDialResult {
        status,
        caller_hung_up: matches!(raw.as_str(), "cancelled" | "canceled"),
        duration_secs: reported_seconds(field("duration").as_ref()),
    })
}

/// Plivo's `<Dial action>` report, as Node's `PlivoCallProvider.parseDialStatusWebhook` read
/// it: `DialStatus` (else `CallStatus`) `completed` or `answered` answered it, `busy`,
/// `no-answer` or `timeout` did not, `cancel` is the caller hanging up, anything else failed;
/// the caller hung up when the call is over (`CallStatus` `completed`) and the responder did not
/// answer.
pub fn plivo_dial_result(params: &BTreeMap<String, Vec<String>>) -> ProviderDialResult {
    let lower = |keys: &[&str]| -> String {
        first_param(params, keys)
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let raw = lower(&["DialStatus", "CallStatus"]);
    let call_status = lower(&["CallStatus"]);
    let status = match raw.as_str() {
        "completed" | "answered" => "completed",
        "busy" => "busy",
        "no-answer" | "timeout" => "no-answer",
        "cancel" | "canceled" => "canceled",
        _ => "failed",
    };
    let duration = first_param(params, &["DialBLegDuration"])
        .or_else(|| first_param(params, &["Duration"]))
        .map(|text| Value::String(text.to_owned()));
    ProviderDialResult {
        status,
        caller_hung_up: call_status == "completed" && status != "completed",
        duration_secs: reported_seconds(duration.as_ref()),
    }
}

/// A number with its `+`, as Node gave it to Vonage's and Plivo's (`ensureLeadingPlus`).
fn with_leading_plus(phone: &str) -> String {
    let trimmed = phone.trim();
    if trimmed.is_empty() || trimmed.starts_with('+') {
        trimmed.to_owned()
    } else {
        format!("+{trimmed}")
    }
}

/// A number without its `+`, as Vonage takes it (`stripLeadingPlus`).
fn without_leading_plus(phone: &str) -> &str {
    let trimmed = phone.trim();
    trimmed.strip_prefix('+').unwrap_or(trimmed)
}

/// Whether `phone` is digits alone, as Vonage and Plivo name a number.
fn is_bare_digits(phone: &str) -> bool {
    !phone.is_empty() && phone.bytes().all(|b| b.is_ascii_digit())
}

/// Vonage's hangup (`VonageCallProvider.generateHangupResponse`): a `talk` of `message` in
/// `language` when there is one, else an empty NCCO, which ends the call.
pub fn generate_hangup_ncco(message: Option<&str>, language: &str) -> String {
    match message.filter(|m| !m.is_empty()) {
        Some(text) => json!([{"action": "talk", "text": text, "language": language}]).to_string(),
        None => "[]".to_owned(),
    }
}

/// Vonage's greeting and dial (`generateEscalationResponse`): a `talk` of `message`, then a
/// `connect` to `to_phone_number` from `from_phone_number` (each without its `+`), whose events
/// are posted to `status_callback_url`.
pub fn generate_greeting_and_dial_ncco(
    message: &str,
    to_phone_number: &str,
    from_phone_number: &str,
    timeout_seconds: i32,
    status_callback_url: &str,
    language: &str,
) -> String {
    json!([
        {"action": "talk", "text": message, "language": language},
        {
            "action": "connect",
            "from": without_leading_plus(from_phone_number),
            "timeout": timeout_seconds,
            "eventUrl": [status_callback_url],
            "eventMethod": "POST",
            "endpoint": [{"type": "phone", "number": without_leading_plus(to_phone_number)}],
        },
    ])
    .to_string()
}

fn ncco_response(ncco: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        ncco,
    )
        .into_response()
}

/// `text` as Plivo XML holds it, in an element or an attribute (`escapePlivoXml`).
fn push_plivo_xml(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
}

/// A `<Speak>` of `message` in `language`, in `voice` when there is one (`renderSpeak`).
fn push_plivo_speak(out: &mut String, message: &str, language: &str, voice: Option<&str>) {
    out.push_str("<Speak");
    if let Some(voice) = voice {
        out.push_str(" voice=\"");
        push_plivo_xml(out, voice);
        out.push('"');
    }
    out.push_str(" language=\"");
    push_plivo_xml(out, language);
    out.push_str("\">");
    push_plivo_xml(out, message);
    out.push_str("</Speak>");
}

/// Plivo's hangup (`PlivoCallProvider.generateHangupResponse`): `<Hangup/>`, after a
/// `<Speak>` of `message` when there is one.
pub fn generate_hangup_plivo_xml(
    message: Option<&str>,
    language: &str,
    voice: Option<&str>,
) -> String {
    let mut inside = String::new();
    if let Some(text) = message.filter(|m| !m.is_empty()) {
        push_plivo_speak(&mut inside, text, language, voice);
    }
    inside.push_str("<Hangup/>");
    format!("{XML_DECLARATION}<Response>{inside}</Response>")
}

/// Plivo's greeting and dial (`generateEscalationResponse`): a `<Speak>` of `message`, then a
/// `<Dial>` of `to_phone_number`, whose outcome Plivo posts to `status_callback_url`.
pub fn generate_greeting_and_dial_plivo_xml(
    message: &str,
    to_phone_number: &str,
    from_phone_number: &str,
    timeout_seconds: i32,
    status_callback_url: &str,
    language: &str,
    voice: Option<&str>,
) -> String {
    let mut inside = String::new();
    push_plivo_speak(&mut inside, message, language, voice);
    inside.push_str("<Dial timeout=\"");
    inside.push_str(&timeout_seconds.to_string());
    inside.push_str("\" callerId=\"");
    push_plivo_xml(&mut inside, from_phone_number);
    inside.push_str("\" action=\"");
    push_plivo_xml(&mut inside, status_callback_url);
    inside.push_str("\" method=\"POST\"><Number>");
    push_plivo_xml(&mut inside, to_phone_number);
    inside.push_str("</Number></Dial>");
    format!("{XML_DECLARATION}<Response>{inside}</Response>")
}

/// `getGreetingLanguage`: the policy's greeting language, else the default.
fn sip_language<'a>(language: Option<&'a str>, default: &'a str) -> &'a str {
    language
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .unwrap_or(default)
}

/// The SIP voice gateway's hangup (`generateHangupResponse`): `hangup`, after
/// a `say` of `message` when there is one.
pub fn generate_hangup_sip_actions(message: Option<&str>, language: &str) -> String {
    let mut steps = Vec::new();
    if let Some(text) = message.filter(|m| !m.is_empty()) {
        steps.push(json!({"action": "say", "text": text, "language": language}));
    }
    steps.push(json!({"action": "hangup"}));
    Value::Array(steps).to_string()
}

/// The SIP voice gateway's greeting and dial (`generateEscalationResponse`):
/// a `say` of `message`, then a `dial` whose outcome is posted to
/// `status_callback_url`.
pub fn generate_greeting_and_dial_sip_actions(
    message: &str,
    to_phone_number: &str,
    from_phone_number: &str,
    timeout_seconds: i32,
    status_callback_url: &str,
    language: &str,
) -> String {
    json!([
        {"action": "say", "text": message, "language": language},
        {
            "action": "dial",
            "to": to_phone_number,
            "from": from_phone_number,
            "timeoutSeconds": timeout_seconds,
            "statusCallbackUrl": status_callback_url,
        },
    ])
    .to_string()
}

fn sip_actions_response(actions: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        actions,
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

/// Extracted incoming call webhook fields normalized across Twilio/Plivo (form-encoded),
/// Telnyx (JSON `data.payload`), and Vonage (JSON or form).
#[derive(Debug, Clone, Default)]
pub struct IncomingCallWebhookFields {
    pub called_phone: Option<String>,
    pub caller_phone: Option<String>,
    pub provider_call_id: Option<String>,
    pub dial_call_status: Option<String>,
    pub call_status: Option<String>,
    pub dial_duration_secs: Option<i32>,
}

/// Parses incoming-call webhook fields from either URL-encoded form parameters (Twilio, Plivo)
/// or JSON payloads (Telnyx Call Control, Vonage Voice, SIP Voice Gateway).
pub fn extract_incoming_call_fields(
    body: &[u8],
    params: &BTreeMap<String, Vec<String>>,
) -> IncomingCallWebhookFields {
    let mut fields = IncomingCallWebhookFields {
        called_phone: first_param(params, &["To", "Called", "to"]).map(str::to_owned),
        caller_phone: first_param(params, &["From", "Caller", "from"]).map(str::to_owned),
        provider_call_id: first_param(
            params,
            &[
                "CallSid",
                "callSid",
                "call_control_id",
                "CallUUID",
                "ALegUUID",
                "uuid",
            ],
        )
        .map(str::to_owned),
        dial_call_status: first_param(
            params,
            &[
                "DialCallStatus",
                "dialCallStatus",
                "DialBLegStatus",
                "status",
            ],
        )
        .map(str::to_owned),
        call_status: first_param(
            params,
            &["CallStatus", "callStatus", "CallStatus", "status"],
        )
        .map(str::to_owned),
        dial_duration_secs: first_param(
            params,
            &[
                "DialCallDuration",
                "dialCallDuration",
                "DialBLegDuration",
                "duration",
            ],
        )
        .and_then(|s| s.parse::<i32>().ok()),
    };

    if fields.called_phone.is_none() || fields.provider_call_id.is_none() {
        if let Ok(json_val) = serde_json::from_slice::<Value>(body) {
            // Telnyx Call Control nests fields under `data.payload`; Vonage & SIP place them at top level.
            let payload = json_val
                .get("data")
                .and_then(|d| d.get("payload"))
                .unwrap_or(&json_val);
            let read_str = |obj: &Value, keys: &[&str]| -> Option<String> {
                keys.iter().find_map(|k| {
                    obj.get(*k)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
            };
            if fields.called_phone.is_none() {
                fields.called_phone = read_str(payload, &["to", "To", "called", "destination"]);
            }
            if fields.caller_phone.is_none() {
                fields.caller_phone = read_str(payload, &["from", "From", "caller"]);
            }
            if fields.provider_call_id.is_none() {
                fields.provider_call_id = read_str(
                    payload,
                    &[
                        "call_control_id",
                        "call_leg_id",
                        "uuid",
                        "conversation_uuid",
                        "call_id",
                        // The SIP voice gateway's (`parseIncomingCallWebhook`).
                        "callId",
                        "CallSid",
                    ],
                );
            }
            if fields.dial_call_status.is_none() {
                fields.dial_call_status = read_str(
                    payload,
                    &["dial_call_status", "hangup_cause", "status", "state"],
                );
            }
            if fields.call_status.is_none() {
                fields.call_status = read_str(payload, &["status", "state"])
                    .or_else(|| read_str(&json_val, &["status"]));
            }
            if fields.dial_duration_secs.is_none() {
                fields.dial_duration_secs = payload.get("duration").and_then(|v| {
                    v.as_i64()
                        .map(|n| n as i32)
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i32>().ok()))
                });
            }
        }
    }

    fields
}

fn collect_config_secret(cfg: &ProjectCallSmsConfigRecord, keys: &[&str]) -> Option<String> {
    let sec_map = cfg
        .provider_secrets
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let cfg_map = cfg
        .provider_config
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for map in [&sec_map, &cfg_map] {
        for key in keys {
            if let Some(s) = map
                .get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_owned());
            }
        }
    }
    None
}

/// Outcome of verifying an incoming-call webhook across Twilio, Telnyx, Vonage, Plivo, and SIP
/// Voice Gateway (`#14417` Finding 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncomingCallAuthOutcome {
    /// Request signature matched a configured credential.
    Verified,
    /// No provider credentials were configured for this policy / installation.
    NotConfigured,
    /// Credentials were configured, but the request signature was missing or invalid.
    Forbidden,
}

/// Verifies an incoming-call webhook signature using the provisioning `ProjectCallSMSConfig`
/// (if present) plus server-level Twilio and alternative provider secrets.
#[allow(clippy::too_many_arguments)]
pub fn verify_incoming_call_webhook(
    provider_config: Option<&ProjectCallSmsConfigRecord>,
    twilio_tokens: &[String],
    alt_secrets: &AltProviderCallbackSecrets,
    headers: &HeaderMap,
    urls: &[String],
    params: &BTreeMap<String, Vec<String>>,
    raw_body: &[u8],
    now_epoch_secs: i64,
) -> IncomingCallAuthOutcome {
    let provider_kind = provider_config
        .and_then(|c| c.provider_type.as_deref())
        .and_then(parse_telephony_provider_kind);

    let mut telnyx_keys: Vec<String> = alt_secrets.telnyx_public_keys.clone();
    let mut vonage_secrets: Vec<String> = alt_secrets.vonage_signature_secrets.clone();
    let mut plivo_tokens: Vec<String> = alt_secrets.plivo_auth_tokens.clone();
    let mut sip_secrets: Vec<String> = alt_secrets.sip_gateway_secrets.clone();

    if let Some(cfg) = provider_config {
        if let Some(k) = collect_config_secret(
            cfg,
            &[
                "telnyxPublicKey",
                "publicKey",
                "webhookPublicKey",
                "telnyx_public_key",
            ],
        ) {
            telnyx_keys.insert(0, k);
        }
        if let Some(s) = collect_config_secret(
            cfg,
            &[
                "vonageSignatureSecret",
                "signatureSecret",
                "webhookSecret",
                "vonage_signature_secret",
            ],
        ) {
            vonage_secrets.insert(0, s);
        }
        if let Some(t) = collect_config_secret(cfg, &["plivoAuthToken", "authToken", "auth_token"])
        {
            plivo_tokens.insert(0, t);
        }
        // `gatewaySecret` first, the key the dashboard saves it under
        // (Node's extractSipGatewaySettings: gatewaySecret, then sharedSecret).
        if let Some(s) = collect_config_secret(
            cfg,
            &[
                "gatewaySecret",
                "sipWebhookSecret",
                "webhookSecret",
                "sharedSecret",
                "secret",
            ],
        ) {
            sip_secrets.insert(0, s);
        }
    }

    // 1. Check Telnyx Ed25519 signature when Telnyx header or Telnyx provider is active.
    let telnyx_sig = header_str(headers, "telnyx-signature-ed25519");
    let telnyx_ts = header_str(headers, "telnyx-timestamp");
    if (provider_kind == Some(TelephonyProviderKind::Telnyx) || telnyx_sig.is_some())
        && !telnyx_keys.is_empty()
    {
        if telnyx_keys.iter().any(|k| {
            verify_telnyx_webhook_signature(k, telnyx_ts, telnyx_sig, raw_body, now_epoch_secs)
        }) {
            return IncomingCallAuthOutcome::Verified;
        }
        if provider_kind == Some(TelephonyProviderKind::Telnyx) {
            return IncomingCallAuthOutcome::Forbidden;
        }
    }

    // 2. Check Vonage HS256 Bearer JWT when Authorization header or Vonage provider is active.
    let auth_hdr = header_str(headers, "authorization");
    if (provider_kind == Some(TelephonyProviderKind::Vonage) || auth_hdr.is_some())
        && !vonage_secrets.is_empty()
    {
        let body_opt = (!raw_body.is_empty()).then_some(raw_body);
        if vonage_secrets.iter().any(|sec| {
            verify_vonage_webhook_jwt(auth_hdr, sec, body_opt, now_epoch_secs)
                || verify_vonage_webhook_jwt(auth_hdr, sec, None, now_epoch_secs)
        }) {
            return IncomingCallAuthOutcome::Verified;
        }
        if provider_kind == Some(TelephonyProviderKind::Vonage) {
            return IncomingCallAuthOutcome::Forbidden;
        }
    }

    // 3. Check Plivo V3 signature when Plivo header or Plivo provider is active.
    let plivo_sig = header_str(headers, "x-plivo-signature-v3");
    let plivo_nonce = header_str(headers, "x-plivo-signature-v3-nonce");
    if (provider_kind == Some(TelephonyProviderKind::Plivo) || plivo_sig.is_some())
        && !plivo_tokens.is_empty()
    {
        if let (Some(sig), Some(nonce)) = (plivo_sig, plivo_nonce) {
            if plivo_tokens.iter().any(|tok| {
                urls.iter()
                    .any(|url| verify_plivo_v3_signature(tok, url, params, nonce, sig))
            }) {
                return IncomingCallAuthOutcome::Verified;
            }
        }
        if provider_kind == Some(TelephonyProviderKind::Plivo) {
            return IncomingCallAuthOutcome::Forbidden;
        }
    }

    // 4. Check SIP Voice Gateway HMAC signature when header or provider is active.
    let sip_sig = header_str(headers, "x-oneuptime-signature");
    if (provider_kind == Some(TelephonyProviderKind::SipVoiceGateway) || sip_sig.is_some())
        && !sip_secrets.is_empty()
    {
        if let (Some(sig), Ok(raw_body_str)) = (sip_sig, std::str::from_utf8(raw_body)) {
            if sip_secrets
                .iter()
                .any(|sec| verify_sip_voice_gateway_signature(raw_body_str, sig, sec))
            {
                return IncomingCallAuthOutcome::Verified;
            }
        }
        if provider_kind == Some(TelephonyProviderKind::SipVoiceGateway) {
            return IncomingCallAuthOutcome::Forbidden;
        }
    }

    // 5. Default: Twilio HMAC-SHA1 signature.
    if !twilio_tokens.is_empty() {
        if verify_any_twilio_auth_token(twilio_tokens, headers, urls, params) {
            return IncomingCallAuthOutcome::Verified;
        }
        return IncomingCallAuthOutcome::Forbidden;
    }

    // If any alternative secret was configured for the matched provider but did not verify,
    // deny rather than claiming misconfiguration.
    if !telnyx_keys.is_empty()
        || !vonage_secrets.is_empty()
        || !plivo_tokens.is_empty()
        || !sip_secrets.is_empty()
    {
        return IncomingCallAuthOutcome::Forbidden;
    }

    IncomingCallAuthOutcome::NotConfigured
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// `POST /incoming-call/voice` — handles a new incoming phone call routed by policy.
pub(crate) async fn handle_incoming_call_voice(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let params = parse_form_params(&body);
    let fields = extract_incoming_call_fields(&body, &params);
    let Some(called_phone) = fields.called_phone.as_deref() else {
        return plain_status(StatusCode::BAD_REQUEST, "Bad Request");
    };
    let caller_phone = fields.caller_phone.unwrap_or_else(|| "unknown".to_owned());
    let provider_call_id = fields.provider_call_id.unwrap_or_default();

    let Some(store) = &state.incoming_call_store else {
        return plain_status(StatusCode::BAD_REQUEST, "Configuration error");
    };

    // Vonage and Plivo name the number called by its digits alone, without the `+` it was
    // bought and is kept with: the policy is found by either.
    let mut routing_phone = called_phone.to_owned();
    let mut found = store.find_policy_by_phone(called_phone).await;
    if matches!(found, Ok(None)) && is_bare_digits(called_phone) {
        routing_phone = with_leading_plus(called_phone);
        found = store.find_policy_by_phone(&routing_phone).await;
    }
    let (policy, config_id) = match found {
        Ok(Some(found)) => found,
        Ok(None) => return plain_status(StatusCode::NOT_FOUND, "Policy not found"),
        Err(e) => {
            tracing::error!("Incoming call policy lookup failed: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    // Load provisioning config (for Twilio, Telnyx, Vonage, Plivo, or SIP Voice Gateway auth).
    let mut auth_tokens = Vec::new();
    let mut provider_config: Option<ProjectCallSmsConfigRecord> = None;
    if let Some(cfg_id) = config_id.as_deref() {
        match store.find_call_sms_config(cfg_id).await {
            Ok(Some(cfg)) => {
                if let Some(ref tok) = cfg.twilio_auth_token {
                    if !tok.is_empty() {
                        auth_tokens.push(tok.clone());
                    }
                }
                provider_config = Some(cfg);
            }
            Ok(None) => {}
            Err(e) => {
                tracing::error!("Failed to load call/SMS config for incoming call: {e}");
                return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
            }
        }
        if auth_tokens.is_empty() {
            match store.find_twilio_auth_token(cfg_id).await {
                Ok(Some(tok)) if !tok.is_empty() => auth_tokens.push(tok),
                Ok(_) => {}
                Err(e) => {
                    tracing::error!("Failed to load Twilio config for incoming call: {e}");
                    return plain_status(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                    );
                }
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
        if let Some(data_store) = &state.data_store {
            if let Ok(server_cfg) = data_store.load_server_telephony_config().await {
                if let Some(tok) = server_cfg.twilio_auth_token() {
                    if !auth_tokens.iter().any(|t| t == tok) {
                        auth_tokens.push(tok.to_owned());
                    }
                }
            }
        }
    }

    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    match verify_incoming_call_webhook(
        provider_config.as_ref(),
        &auth_tokens,
        &state.alt_callback_secrets,
        &headers,
        &urls,
        &params,
        &body,
        Utc::now().timestamp(),
    ) {
        IncomingCallAuthOutcome::Verified => {}
        IncomingCallAuthOutcome::NotConfigured => {
            return plain_status(StatusCode::BAD_REQUEST, "Policy not configured correctly");
        }
        IncomingCallAuthOutcome::Forbidden => {
            return plain_status(StatusCode::FORBIDDEN, "Forbidden");
        }
    }
    let answer = IncomingCallAnswerFormat::of_request(provider_config.as_ref(), &headers);
    // The caller's number with its `+`, as Node logged Vonage's and Plivo's
    // (`parseIncomingCallWebhook`).
    let caller_phone = if answer.names_numbers_without_plus() && caller_phone != "unknown" {
        with_leading_plus(&caller_phone)
    } else {
        caller_phone
    };

    let call_log = match store
        .create_call_log(&NewIncomingCallLog {
            project_id: policy.project_id.clone(),
            incoming_call_policy_id: policy.id.clone(),
            caller_phone_number: caller_phone,
            routing_phone_number: routing_phone.clone(),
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
        let policy_off = answer.spoken(
            None,
            INCOMING_CALL_POLICY_OFF_MESSAGE,
            policy.greeting_language.as_deref(),
        );
        return answer.hangup(Some(&policy_off), policy.greeting_language.as_deref());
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
        store
            .notify_missed_call(
                state.mail_service.as_ref(),
                &state.twilio_public_base_url,
                &policy,
                &call_log,
                "No on-call engineer was available to answer.",
            )
            .await;
        let msg = answer.spoken(
            policy.no_one_available_message.as_deref(),
            DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
            policy.greeting_language.as_deref(),
        );
        return answer.hangup(Some(&msg), policy.greeting_language.as_deref());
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

    let greeting = answer.spoken(
        policy.greeting_message.as_deref(),
        DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
        policy.greeting_language.as_deref(),
    );
    let callback_url =
        dial_status_callback_url(&state.twilio_public_base_url, &call_log.id, &item.id);
    let from_number = call_log
        .routing_phone_number
        .as_deref()
        .unwrap_or(&routing_phone);
    let ring_seconds = incoming_call_ring_seconds(first_rule.escalate_after_seconds);

    answer.greeting_and_dial(
        &greeting,
        &responder.phone_number,
        from_number,
        ring_seconds,
        &callback_url,
        policy.greeting_language.as_deref(),
    )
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
    let mut provider_config: Option<ProjectCallSmsConfigRecord> = None;
    if let Some(cfg_id) = config_id.as_deref() {
        if let Ok(Some(cfg)) = store.find_call_sms_config(cfg_id).await {
            if let Some(ref tok) = cfg.twilio_auth_token {
                if !tok.is_empty() {
                    auth_tokens.push(tok.clone());
                }
            }
            provider_config = Some(cfg);
        }
        if auth_tokens.is_empty() {
            if let Ok(Some(tok)) = store.find_twilio_auth_token(cfg_id).await {
                if !tok.is_empty() {
                    auth_tokens.push(tok);
                }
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
        if let Some(data_store) = &state.data_store {
            if let Ok(server_cfg) = data_store.load_server_telephony_config().await {
                if let Some(tok) = server_cfg.twilio_auth_token() {
                    if !auth_tokens.iter().any(|t| t == tok) {
                        auth_tokens.push(tok.to_owned());
                    }
                }
            }
        }
    }

    let params = parse_form_params(&body);
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    match verify_incoming_call_webhook(
        provider_config.as_ref(),
        &auth_tokens,
        &state.alt_callback_secrets,
        &headers,
        &urls,
        &params,
        &body,
        Utc::now().timestamp(),
    ) {
        IncomingCallAuthOutcome::Verified => {}
        IncomingCallAuthOutcome::NotConfigured => {
            return plain_status(StatusCode::BAD_REQUEST, "Configuration error");
        }
        IncomingCallAuthOutcome::Forbidden => {
            return plain_status(StatusCode::FORBIDDEN, "Forbidden");
        }
    }
    let answer = IncomingCallAnswerFormat::of_request(provider_config.as_ref(), &headers);

    let item = match store.find_call_log_item_by_id(call_log_item_id).await {
        Ok(Some(it)) => it,
        Ok(None) => return answer.hangup(None, None),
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
        return answer.hangup(None, None);
    }

    let result = match &answer {
        // Vonage and Plivo report the dialled call in words of their own
        // (`parseDialStatusWebhook`); a Vonage event of a call still ringing ends nothing.
        IncomingCallAnswerFormat::VonageNcco | IncomingCallAnswerFormat::PlivoXml { .. } => {
            match answer.dial_result(&body, &params) {
                Some(result) => result,
                None => return answer.hangup(None, None),
            }
        }
        IncomingCallAnswerFormat::Twiml | IncomingCallAnswerFormat::SipGatewayActions { .. } => {
            twilio_or_gateway_dial_result(&answer, &body, &params)
        }
    };
    let dial_duration_secs = result.duration_secs.unwrap_or(0);
    let is_answered = result.status == "completed";
    let caller_hung_up = !is_answered && result.caller_hung_up;

    let attempt_status = if is_answered {
        "Connected"
    } else if caller_hung_up {
        "CallerHungUp"
    } else {
        match result.status {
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
        return answer.hangup(None, None);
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
        return answer.hangup(None, None);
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
            &answer,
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
                &answer,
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
    store
        .notify_missed_call(
            state.mail_service.as_ref(),
            &state.twilio_public_base_url,
            &policy,
            &call_log,
            "Every escalation rule went unanswered.",
        )
        .await;
    let no_answer_msg = answer.spoken(
        policy.no_answer_message.as_deref(),
        DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE,
        policy.greeting_language.as_deref(),
    );
    answer.hangup(Some(&no_answer_msg), policy.greeting_language.as_deref())
}

/// The dialled responder's call as Twilio (`DialCallStatus`, `CallStatus`) or the SIP voice
/// gateway (`status`, `callerHungUp`) report it: answered when `completed` or `answered`; the
/// caller hung up when the call is over (`completed`, `canceled`) without an answer, or the
/// gateway says so outright (`callerHungUp`, as Node's SipVoiceGatewayIncomingCallProvider
/// read it).
fn twilio_or_gateway_dial_result(
    answer: &IncomingCallAnswerFormat,
    body: &[u8],
    params: &BTreeMap<String, Vec<String>>,
) -> ProviderDialResult {
    let fields = extract_incoming_call_fields(body, params);
    let dial_call_status = fields
        .dial_call_status
        .unwrap_or_default()
        .to_ascii_lowercase();
    let call_status = fields.call_status.unwrap_or_default().to_ascii_lowercase();
    let status = match dial_call_status.as_str() {
        "completed" | "answered" => "completed",
        "busy" => "busy",
        "failed" => "failed",
        _ => "no-answer",
    };
    let gateway_says_caller_hung_up = *answer != IncomingCallAnswerFormat::Twiml
        && serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|payload| payload.get("callerHungUp").and_then(Value::as_bool))
            == Some(true);
    ProviderDialResult {
        status,
        caller_hung_up: matches!(call_status.as_str(), "completed" | "canceled")
            || gateway_says_caller_hung_up,
        duration_secs: fields.dial_duration_secs,
    }
}

async fn dial_next_responder(
    answer: &IncomingCallAnswerFormat,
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

    let next_engineer = answer.spoken(
        None,
        INCOMING_CALL_NEXT_ENGINEER_MESSAGE,
        policy.greeting_language.as_deref(),
    );
    answer.greeting_and_dial(
        &next_engineer,
        &responder.phone_number,
        from_number,
        ring_seconds,
        &callback_url,
        policy.greeting_language.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::hmac;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use base64::Engine as _;

    fn sip_gateway_config(provider_config: Option<Value>) -> ProjectCallSmsConfigRecord {
        ProjectCallSmsConfigRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            provider_type: Some("SipVoiceGateway".to_owned()),
            twilio_account_sid: None,
            twilio_auth_token: None,
            twilio_primary_phone_number: None,
            twilio_call_voice: None,
            provider_config,
            provider_secrets: None,
        }
    }

    #[test]
    fn the_sip_voice_gateway_is_answered_with_its_json_steps_and_twilio_with_twiml(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let none = HeaderMap::new();
        let mut signed = HeaderMap::new();
        signed.insert("x-oneuptime-signature", "sha256=abc".parse()?);
        let gateway = sip_gateway_config(Some(json!({"voiceLanguage": " de-DE "})));
        let mut twilio = sip_gateway_config(None);
        twilio.provider_type = Some("Twilio".to_owned());

        // The gateway's provisioning, or its signature, picks its steps.
        assert_eq!(
            IncomingCallAnswerFormat::of_request(Some(&gateway), &none),
            IncomingCallAnswerFormat::SipGatewayActions {
                language: "de-DE".to_owned()
            }
        );
        assert_eq!(
            IncomingCallAnswerFormat::of_request(None, &signed),
            IncomingCallAnswerFormat::SipGatewayActions {
                language: "en-US".to_owned()
            }
        );
        assert_eq!(
            IncomingCallAnswerFormat::of_request(Some(&twilio), &none),
            IncomingCallAnswerFormat::Twiml
        );
        assert_eq!(
            IncomingCallAnswerFormat::of_request(None, &none),
            IncomingCallAnswerFormat::Twiml
        );

        // Node's SipVoiceGatewayIncomingCallProvider, step for step.
        let dial: Value = serde_json::from_str(&generate_greeting_and_dial_sip_actions(
            "Connecting you to SRE.",
            "+14155550101",
            "+14155550100",
            20,
            "https://oneuptime.example/notification/incoming-call/dial-status/a/b",
            "fr-FR",
        ))?;
        assert_eq!(
            dial,
            json!([
                {"action": "say", "text": "Connecting you to SRE.", "language": "fr-FR"},
                {"action": "dial", "to": "+14155550101", "from": "+14155550100",
                 "timeoutSeconds": 20,
                 "statusCallbackUrl": "https://oneuptime.example/notification/incoming-call/dial-status/a/b"},
            ])
        );
        let bye: Value = serde_json::from_str(&generate_hangup_sip_actions(None, "en-US"))?;
        assert_eq!(bye, json!([{"action": "hangup"}]));
        let said: Value =
            serde_json::from_str(&generate_hangup_sip_actions(Some("All busy."), "en-US"))?;
        assert_eq!(
            said,
            json!([
                {"action": "say", "text": "All busy.", "language": "en-US"},
                {"action": "hangup"},
            ])
        );
        assert_eq!(sip_language(Some(" "), "en-US"), "en-US");
        assert_eq!(sip_language(Some("ja-JP"), "en-US"), "ja-JP");
        Ok(())
    }

    #[test]
    fn vonage_is_answered_with_an_ncco_and_plivo_with_plivo_xml(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let none = HeaderMap::new();
        let mut vonage = sip_gateway_config(None);
        vonage.provider_type = Some("Vonage".to_owned());
        let mut plivo = sip_gateway_config(Some(json!({"callVoice": " WOMAN "})));
        plivo.provider_type = Some("Plivo".to_owned());
        let mut plivo_of_the_config = sip_gateway_config(None);
        plivo_of_the_config.provider_type = Some("Plivo".to_owned());
        plivo_of_the_config.twilio_call_voice = Some("MAN".to_owned());
        assert_eq!(
            IncomingCallAnswerFormat::of_request(Some(&vonage), &none),
            IncomingCallAnswerFormat::VonageNcco
        );
        assert_eq!(
            IncomingCallAnswerFormat::of_request(Some(&plivo), &none),
            IncomingCallAnswerFormat::PlivoXml {
                voice: Some("WOMAN".to_owned())
            }
        );
        assert_eq!(
            IncomingCallAnswerFormat::of_request(Some(&plivo_of_the_config), &none),
            IncomingCallAnswerFormat::PlivoXml {
                voice: Some("MAN".to_owned())
            }
        );

        // Node's VonageCallProvider, action for action.
        let dial: Value = serde_json::from_str(&generate_greeting_and_dial_ncco(
            "Connecting you to SRE.",
            "+14155550101",
            "+14155550100",
            20,
            "https://oneuptime.example/notification/incoming-call/dial-status/a/b",
            "de-DE",
        ))?;
        assert_eq!(
            dial,
            json!([
                {"action": "talk", "text": "Connecting you to SRE.", "language": "de-DE"},
                {"action": "connect", "from": "14155550100", "timeout": 20,
                 "eventUrl": ["https://oneuptime.example/notification/incoming-call/dial-status/a/b"],
                 "eventMethod": "POST",
                 "endpoint": [{"type": "phone", "number": "14155550101"}]},
            ])
        );
        assert_eq!(generate_hangup_ncco(None, "en-US"), "[]");
        assert_eq!(generate_hangup_ncco(Some(""), "en-US"), "[]");
        let said: Value = serde_json::from_str(&generate_hangup_ncco(Some("All busy."), "fr-FR"))?;
        assert_eq!(
            said,
            json!([{"action": "talk", "text": "All busy.", "language": "fr-FR"}])
        );

        // Node's PlivoCallProvider, character for character: `escapePlivoXml` everywhere.
        assert_eq!(
            generate_greeting_and_dial_plivo_xml(
                "R&D's \"line\" <1>",
                "+14155550101",
                "+14155550100",
                20,
                "https://oneuptime.example/notification/incoming-call/dial-status/a/b?x=1&y=2",
                "en-US",
                Some("WOMAN"),
            ),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response>\
             <Speak voice=\"WOMAN\" language=\"en-US\">R&amp;D&apos;s &quot;line&quot; &lt;1&gt;</Speak>\
             <Dial timeout=\"20\" callerId=\"+14155550100\" \
             action=\"https://oneuptime.example/notification/incoming-call/dial-status/a/b?x=1&amp;y=2\" \
             method=\"POST\"><Number>+14155550101</Number></Dial></Response>"
        );
        assert_eq!(
            generate_hangup_plivo_xml(Some("All busy."), "ja-JP", None),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response>\
             <Speak language=\"ja-JP\">All busy.</Speak><Hangup/></Response>"
        );
        assert_eq!(
            generate_hangup_plivo_xml(None, "en-US", Some("WOMAN")),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response><Hangup/></Response>"
        );
        Ok(())
    }

    #[test]
    fn vonage_and_plivo_reports_of_the_dialled_call_are_read_as_node_read_them() {
        let vonage = |body: &str| vonage_dial_result(body.as_bytes(), &BTreeMap::new());
        for (status, read, hung_up) in [
            ("completed", "completed", false),
            ("answered", "completed", false),
            ("busy", "busy", false),
            ("timeout", "no-answer", false),
            ("unanswered", "no-answer", false),
            ("cancelled", "canceled", true),
            ("canceled", "canceled", true),
            ("rejected", "failed", false),
            ("failed", "failed", false),
        ] {
            let result = vonage(&format!(r#"{{"uuid":"leg","status":"{status}"}}"#));
            assert_eq!(
                result.map(|r| (r.status, r.caller_hung_up)),
                Some((read, hung_up)),
                "{status}"
            );
        }
        // A call still on its way is no result.
        assert_eq!(vonage(r#"{"status":"started"}"#), None);
        assert_eq!(vonage(r#"{"status":" Ringing "}"#), None);
        assert_eq!(
            vonage(r#"{"status":"completed","duration":"42"}"#).and_then(|r| r.duration_secs),
            Some(42)
        );
        assert_eq!(
            vonage(r#"{"status":"completed","duration":7}"#).and_then(|r| r.duration_secs),
            Some(7)
        );

        let plivo = |pairs: &[(&str, &str)]| {
            plivo_dial_result(
                &pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), vec![(*v).to_owned()]))
                    .collect(),
            )
        };
        let answered = plivo(&[("DialStatus", "completed"), ("CallStatus", "completed")]);
        assert_eq!(
            (answered.status, answered.caller_hung_up),
            ("completed", false)
        );
        let busy = plivo(&[("DialStatus", "busy"), ("CallStatus", "in-progress")]);
        assert_eq!((busy.status, busy.caller_hung_up), ("busy", false));
        let timeout = plivo(&[("DialStatus", "timeout")]);
        assert_eq!(timeout.status, "no-answer");
        // The caller gone before anybody answered.
        let gone = plivo(&[
            ("DialStatus", "no-answer"),
            ("CallStatus", "completed"),
            ("DialBLegDuration", "3"),
            ("Duration", "9"),
        ]);
        assert_eq!(
            (gone.status, gone.caller_hung_up, gone.duration_secs),
            ("no-answer", true, Some(3))
        );
        // No DialStatus: CallStatus says it.
        assert_eq!(plivo(&[("CallStatus", "cancel")]).status, "canceled");
        assert_eq!(plivo(&[("Duration", "9")]).duration_secs, Some(9));
        assert_eq!(plivo(&[]).status, "failed");
    }

    #[test]
    fn numbers_get_and_lose_their_plus_as_node_s_providers_wrote_them() {
        assert_eq!(with_leading_plus("14155550100"), "+14155550100");
        assert_eq!(with_leading_plus(" +14155550100 "), "+14155550100");
        assert_eq!(with_leading_plus(""), "");
        assert_eq!(without_leading_plus("+14155550100"), "14155550100");
        assert_eq!(without_leading_plus("14155550100"), "14155550100");
        assert!(is_bare_digits("14155550100"));
        assert!(!is_bare_digits("+14155550100"));
        assert!(!is_bare_digits(""));
    }

    #[test]
    fn extracts_the_sip_voice_gateways_incoming_call_and_dial_status_fields() {
        let incoming = br#"{"callId":"gw-call-1","from":"+19998887777","to":"+14155550100"}"#;
        let fields = extract_incoming_call_fields(incoming, &parse_form_params(incoming));
        assert_eq!(fields.called_phone.as_deref(), Some("+14155550100"));
        assert_eq!(fields.caller_phone.as_deref(), Some("+19998887777"));
        assert_eq!(fields.provider_call_id.as_deref(), Some("gw-call-1"));

        let dialed = br#"{"callId":"gw-call-1","status":"busy","duration":0,"callerHungUp":false}"#;
        let status = extract_incoming_call_fields(dialed, &parse_form_params(dialed));
        assert_eq!(status.dial_call_status.as_deref(), Some("busy"));
        assert_eq!(status.dial_duration_secs, Some(0));
    }

    #[test]
    fn extracts_telnyx_and_vonage_json_incoming_call_fields() {
        let telnyx_body = br#"{"data":{"event_type":"call.initiated","payload":{"to":"+14155550100","from":"+14155550199","call_control_id":"v3:abc123"}}}"#;
        let fields = extract_incoming_call_fields(telnyx_body, &BTreeMap::new());
        assert_eq!(fields.called_phone.as_deref(), Some("+14155550100"));
        assert_eq!(fields.caller_phone.as_deref(), Some("+14155550199"));
        assert_eq!(fields.provider_call_id.as_deref(), Some("v3:abc123"));

        let vonage_body = br#"{"to":"14155550200","from":"14155550299","uuid":"vonage-call-1","status":"answered","duration":"42"}"#;
        let vfields = extract_incoming_call_fields(vonage_body, &BTreeMap::new());
        assert_eq!(vfields.called_phone.as_deref(), Some("14155550200"));
        assert_eq!(vfields.caller_phone.as_deref(), Some("14155550299"));
        assert_eq!(vfields.provider_call_id.as_deref(), Some("vonage-call-1"));
        assert_eq!(vfields.dial_duration_secs, Some(42));
    }

    #[test]
    fn verifies_telnyx_ed25519_and_vonage_hs256_incoming_call_webhooks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Telnyx Ed25519
        let seed = [7u8; 32];
        let kp = Ed25519KeyPair::from_seed_unchecked(&seed)?;
        let pub_b64 = STANDARD.encode(kp.public_key().as_ref());
        let body = br#"{"data":{"payload":{"to":"+14155550100"}}}"#;
        let ts = "1700000000";
        let mut msg = format!("{ts}|").into_bytes();
        msg.extend_from_slice(body);
        let sig = kp.sign(&msg);
        let mut headers = HeaderMap::new();
        headers.insert("telnyx-timestamp", ts.parse()?);
        headers.insert(
            "telnyx-signature-ed25519",
            STANDARD.encode(sig.as_ref()).parse()?,
        );
        let cfg = ProjectCallSmsConfigRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            provider_type: Some("Telnyx".to_owned()),
            twilio_account_sid: None,
            twilio_auth_token: None,
            twilio_primary_phone_number: None,
            twilio_call_voice: None,
            provider_config: None,
            provider_secrets: Some(json!({ "telnyxPublicKey": pub_b64 }).to_string()),
        };
        assert_eq!(
            verify_incoming_call_webhook(
                Some(&cfg),
                &[],
                &AltProviderCallbackSecrets::default(),
                &headers,
                &[],
                &BTreeMap::new(),
                body,
                1_700_000_010,
            ),
            IncomingCallAuthOutcome::Verified
        );
        // Tampered body must be forbidden
        assert_eq!(
            verify_incoming_call_webhook(
                Some(&cfg),
                &[],
                &AltProviderCallbackSecrets::default(),
                &headers,
                &[],
                &BTreeMap::new(),
                b"{}",
                1_700_000_010,
            ),
            IncomingCallAuthOutcome::Forbidden
        );

        // 2. Vonage HS256 Bearer JWT
        let secret = "vonage-super-secret";
        let hdr_b64 = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
        let pay_b64 = URL_SAFE_NO_PAD.encode(r#"{"exp":1700003600}"#);
        let signing_input = format!("{hdr_b64}.{pay_b64}");
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
        let jwt_sig = URL_SAFE_NO_PAD.encode(hmac::sign(&key, signing_input.as_bytes()).as_ref());
        let jwt = format!("Bearer {signing_input}.{jwt_sig}");
        let mut v_headers = HeaderMap::new();
        v_headers.insert("authorization", jwt.parse()?);
        let v_cfg = ProjectCallSmsConfigRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            provider_type: Some("Vonage".to_owned()),
            twilio_account_sid: None,
            twilio_auth_token: None,
            twilio_primary_phone_number: None,
            twilio_call_voice: None,
            provider_config: None,
            provider_secrets: Some(json!({ "vonageSignatureSecret": secret }).to_string()),
        };
        assert_eq!(
            verify_incoming_call_webhook(
                Some(&v_cfg),
                &[],
                &AltProviderCallbackSecrets::default(),
                &v_headers,
                &[],
                &BTreeMap::new(),
                b"{}",
                1_700_000_010,
            ),
            IncomingCallAuthOutcome::Verified
        );
        Ok(())
    }

    /// OneUptime's own messages are said in the language each provider speaks the policy's
    /// greetings in (`getSpokenMessage`), the team's own words as written.
    #[test]
    fn oneuptimes_words_are_said_in_the_language_each_provider_greets_in() {
        let greeting =
            "Bitte warten Sie, während wir Sie mit dem Bereitschaftsingenieur verbinden.";
        let stored = "Es tut uns leid, aber derzeit ist kein Bereitschaftsingenieur erreichbar. Bitte versuchen Sie es später erneut oder wenden Sie sich an den Support.";
        for answer in [
            IncomingCallAnswerFormat::Twiml,
            IncomingCallAnswerFormat::VonageNcco,
            IncomingCallAnswerFormat::PlivoXml { voice: None },
            IncomingCallAnswerFormat::SipGatewayActions {
                language: "en-US".to_owned(),
            },
        ] {
            let say = |message: Option<&str>, default: &str, language: Option<&str>| {
                answer.spoken(message, default, language)
            };
            // An emptied greeting, and none at all: OneUptime's, in German.
            for emptied in [None, Some("")] {
                assert_eq!(
                    say(emptied, DEFAULT_INCOMING_CALL_GREETING_MESSAGE, Some("de")),
                    greeting,
                    "{answer:?}"
                );
            }
            // The message a new policy is stored with is OneUptime's too.
            assert_eq!(
                say(
                    Some(STORED_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE),
                    DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
                    Some(" de ")
                ),
                stored,
                "{answer:?}"
            );
            // The team's own words: as written.
            assert_eq!(
                say(
                    Some("Hallo, hier ist das SRE-Team."),
                    DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
                    Some("de")
                ),
                "Hallo, hier ist das SRE-Team.",
                "{answer:?}"
            );
            // No language: English.
            assert_eq!(
                say(None, INCOMING_CALL_NEXT_ENGINEER_MESSAGE, None),
                INCOMING_CALL_NEXT_ENGINEER_MESSAGE,
                "{answer:?}"
            );
        }
        // Twilio speaks only a language it has a voice of (`getIncomingCallGreetingSpeech`).
        assert_eq!(
            IncomingCallAnswerFormat::Twiml.spoken(
                None,
                INCOMING_CALL_POLICY_OFF_MESSAGE,
                Some("de-DE")
            ),
            INCOMING_CALL_POLICY_OFF_MESSAGE
        );
        // The SIP voice gateway speaks its own voice language when the policy names none.
        assert_eq!(
            IncomingCallAnswerFormat::SipGatewayActions {
                language: "de".to_owned()
            }
            .spoken(None, DEFAULT_INCOMING_CALL_GREETING_MESSAGE, None),
            greeting
        );
    }
}
