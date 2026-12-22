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
use chrono::{DateTime, Utc};
use ou_config::escape::escape_html;
use ou_db_pg::DbError;
use ou_i18n::ServerTranslator;
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

use super::stores::{NotificationDataStore, ProjectCallSmsConfigRecord};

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
pub(super) fn twilio_greeting_language(policy_language: Option<&str>) -> String {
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
            if let Err(err) = mail.send(&email, &opts).await {
                tracing::warn!(
                    error = %err,
                    policy_id = %policy.id,
                    user_id = %uid,
                    "Failed to send unanswered incoming-call fallback notification email"
                );
            }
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

mod formats;
mod handlers;

pub use formats::{
    generate_greeting_and_dial_ncco, generate_greeting_and_dial_plivo_xml,
    generate_greeting_and_dial_sip_actions, generate_greeting_and_dial_twiml, generate_hangup_ncco,
    generate_hangup_plivo_xml, generate_hangup_sip_actions, generate_hangup_twiml,
    plivo_dial_result, vonage_dial_result, IncomingCallAnswerFormat, ProviderDialResult,
};
pub use handlers::{
    extract_incoming_call_fields, verify_incoming_call_webhook, IncomingCallAuthOutcome,
    IncomingCallWebhookFields,
};
pub(crate) use handlers::{
    handle_incoming_call_dial_status_path, handle_incoming_call_dial_status_query,
    handle_incoming_call_voice,
};

use formats::greeting_voice;

#[cfg(test)]
mod tests {
    use super::formats::{is_bare_digits, sip_language, with_leading_plus, without_leading_plus};
    use super::*;
    use crate::router::alt_callbacks::AltProviderCallbackSecrets;
    use crate::router::parse_form_params;
    use crate::router::stores::ProjectCallSmsConfigRecord;
    use aws_lc_rs::hmac;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use axum::http::HeaderMap;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use base64::Engine as _;
    use serde_json::Value;
    use std::collections::BTreeMap;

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
