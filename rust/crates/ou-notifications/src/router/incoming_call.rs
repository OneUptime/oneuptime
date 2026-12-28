//! Incoming call routing endpoints (`POST /incoming-call/voice` and
//! `POST /incoming-call/dial-status/{callLogId}/{callLogItemId}`), ported from Node's
//! `packages/App/FeatureSet/Notification/API/IncomingCall.ts` (`#13925`), and
//! `POST /incoming-call/ended`, which hears that a call is over.
//!
//! Routes incoming voice calls through `IncomingCallPolicy`, `IncomingCallPolicyPhoneNumber`,
//! `IncomingCallPolicyEscalationRule`, `UserIncomingCallNumber`/`UserCall`, and records
//! `IncomingCallLog` + `IncomingCallLogItem` in PostgreSQL.

use crate::missed_calls::{tell_owners_of_missed_call, CallEnd, MissedCallReason};
use crate::on_call_duty::OnCallDutyRelay;
use crate::phone_number_providers::NumberAccount;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{announce_insert, announce_upsert, DbError};
use ou_i18n::ServerTranslator;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Row};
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
    /// Chosen before it is written, so that a write that is made again writes one log.
    pub id: Uuid,
    pub project_id: String,
    pub incoming_call_policy_id: String,
    pub caller_phone_number: String,
    pub routing_phone_number: String,
    /// Empty when the provider named none.
    pub call_provider_call_id: String,
    pub started_at: DateTime<Utc>,
    /// A call of the same provider call id that ended before this is another one.
    pub same_call_ended_after: DateTime<Utc>,
}

/// Fields for updating an existing `IncomingCallLog`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
    /// Chosen before it is written, so that a write that is made again writes one attempt.
    pub id: Uuid,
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

    /// The call and SMS configuration `config_id`, whose secrets a webhook is checked with. None
    /// for one that is gone, and for one that takes no calls: used for SMS only, or of a
    /// provider whose calls do not reach OneUptime.
    async fn find_call_sms_config(
        &self,
        config_id: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError>;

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

    /// The log of the call, created unless there is one already: a provider that got no answer
    /// asks again about the same call.
    async fn find_or_create_call_log(
        &self,
        log: &NewIncomingCallLog,
    ) -> Result<IncomingCallLogRecord, DbError>;

    async fn find_call_log_by_id(
        &self,
        call_log_id: &str,
    ) -> Result<Option<IncomingCallLogRecord>, DbError>;

    /// Has a call that is over end in its log after a little while, unless what became of the
    /// phone that rang ends it before.
    async fn end_call(&self, end: &CallEnd) -> Result<(), DbError>;

    /// Writes what becomes of a call. The write that ends one which reached nobody also sees to
    /// it that the policy's owners are told ([`crate::missed_calls`]).
    async fn update_call_log(
        &self,
        call_log_id: &str,
        patch: &IncomingCallLogPatch,
    ) -> Result<(), DbError>;

    /// Writes down that somebody is rung, together with what the log of the call says of it.
    async fn create_call_log_item(
        &self,
        item: &NewIncomingCallLogItem,
        call_log: &IncomingCallLogPatch,
    ) -> Result<(), DbError>;

    /// The attempt of the call that has not ended yet: whom its provider was told to ring, or
    /// would have been had the answer arrived.
    async fn find_ringing_call_log_item(
        &self,
        call_log_id: &str,
    ) -> Result<Option<IncomingCallLogItemRecord>, DbError>;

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
    on_call_duty: OnCallDutyRelay,
}

impl fmt::Debug for PgIncomingCallStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgIncomingCallStore")
            .finish_non_exhaustive()
    }
}

impl PgIncomingCallStore {
    pub fn new(pool: PgPool, data_store: Arc<dyn NotificationDataStore>) -> Self {
        Self {
            pool,
            data_store,
            on_call_duty: OnCallDutyRelay::default(),
        }
    }

    /// Works out who is on call in the schedule a rule names.
    #[must_use]
    pub fn with_on_call_duty(mut self, duty: OnCallDutyRelay) -> Self {
        self.on_call_duty = duty;
        self
    }

    /// Whom a rule of the schedule rings now: whoever is on call in it, or the person they
    /// cover for once they have left the project.
    async fn on_call_in_schedule(
        &self,
        project_id: Uuid,
        schedule_id: Uuid,
    ) -> Result<Option<Uuid>, DbError> {
        let duty = self.on_call_duty.duty()?;
        let Some(on_call) = duty.on_call_in_schedule(project_id, schedule_id).await? else {
            return Ok(None);
        };
        let Some(covered) = on_call.covered_user_id else {
            return Ok(Some(on_call.user_id));
        };
        match self.is_member(project_id, on_call.user_id).await {
            Ok(false) => Ok(Some(covered)),
            Ok(true) => Ok(Some(on_call.user_id)),
            // Not known: the number is read only of a member anyway.
            Err(error) => {
                tracing::error!(%project_id, %schedule_id, error = %error, "whether the person covering a schedule is a member could not be read");
                Ok(Some(on_call.user_id))
            }
        }
    }

    async fn is_member(&self, project_id: Uuid, user_id: Uuid) -> Result<bool, DbError> {
        sqlx::query_scalar(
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
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn lookup_verified_responder(
        &self,
        proj_uuid: Uuid,
        user_uuid: Uuid,
    ) -> Result<Option<IncomingCallResponder>, DbError> {
        if !self.is_member(proj_uuid, user_uuid).await? {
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

fn table_col_err(table: &'static str, col: &'static str) -> impl FnOnce(sqlx::Error) -> DbError {
    move |e| DbError::Database(format!("Failed reading {table}.{col}: {e}"))
}

fn policy_from_row(r: &sqlx::postgres::PgRow) -> Result<IncomingCallPolicyRecord, DbError> {
    let id = row_id(r, "IncomingCallPolicy")?;
    let project_id: Option<Uuid> =
        r.try_get("projectId")
            .map_err(row_col_err("IncomingCallPolicy", id, "projectId"))?;
    let project_call_sms_config_id: Option<Uuid> = r.try_get("projectCallSMSConfigId").map_err(
        row_col_err("IncomingCallPolicy", id, "projectCallSMSConfigId"),
    )?;
    let is_enabled: Option<bool> =
        r.try_get("isEnabled")
            .map_err(row_col_err("IncomingCallPolicy", id, "isEnabled"))?;
    let repeat_policy_if_no_one_answers: Option<bool> = r
        .try_get("repeatPolicyIfNoOneAnswers")
        .map_err(row_col_err(
            "IncomingCallPolicy",
            id,
            "repeatPolicyIfNoOneAnswers",
        ))?;
    Ok(IncomingCallPolicyRecord {
        id: id.to_string(),
        project_id: project_id.map(|u| u.to_string()).unwrap_or_default(),
        project_call_sms_config_id: project_call_sms_config_id.map(|u| u.to_string()),
        is_enabled: is_enabled.unwrap_or(true),
        greeting_message: r.try_get("greetingMessage").map_err(row_col_err(
            "IncomingCallPolicy",
            id,
            "greetingMessage",
        ))?,
        no_answer_message: r.try_get("noAnswerMessage").map_err(row_col_err(
            "IncomingCallPolicy",
            id,
            "noAnswerMessage",
        ))?,
        no_one_available_message: r.try_get("noOneAvailableMessage").map_err(row_col_err(
            "IncomingCallPolicy",
            id,
            "noOneAvailableMessage",
        ))?,
        greeting_language: r.try_get("greetingLanguage").map_err(row_col_err(
            "IncomingCallPolicy",
            id,
            "greetingLanguage",
        ))?,
        repeat_policy_if_no_one_answers: repeat_policy_if_no_one_answers.unwrap_or(false),
        repeat_policy_if_no_one_answers_times: r
            .try_get("repeatPolicyIfNoOneAnswersTimes")
            .map_err(row_col_err(
                "IncomingCallPolicy",
                id,
                "repeatPolicyIfNoOneAnswersTimes",
            ))?,
        routing_phone_number: r.try_get("routingPhoneNumber").map_err(row_col_err(
            "IncomingCallPolicy",
            id,
            "routingPhoneNumber",
        ))?,
    })
}

/// The columns [`call_log_from_row`] reads.
const CALL_LOG_COLUMNS: &str = r#""_id", "projectId", "incomingCallPolicyId", "routingPhoneNumber",
    "callerPhoneNumber", "callProviderCallId", "status",
    "currentEscalationRuleOrder", "repeatCount", "endedAt""#;

fn call_log_from_row(r: &sqlx::postgres::PgRow) -> Result<IncomingCallLogRecord, DbError> {
    let id = row_id(r, "IncomingCallLog")?;
    let project_id: Option<Uuid> =
        r.try_get("projectId")
            .map_err(row_col_err("IncomingCallLog", id, "projectId"))?;
    let incoming_call_policy_id: Option<Uuid> = r
        .try_get("incomingCallPolicyId")
        .map_err(row_col_err("IncomingCallLog", id, "incomingCallPolicyId"))?;
    let status: Option<String> =
        r.try_get("status")
            .map_err(row_col_err("IncomingCallLog", id, "status"))?;
    let current_escalation_rule_order: Option<i32> = r
        .try_get("currentEscalationRuleOrder")
        .map_err(row_col_err(
            "IncomingCallLog",
            id,
            "currentEscalationRuleOrder",
        ))?;
    let repeat_count: Option<i32> =
        r.try_get("repeatCount")
            .map_err(row_col_err("IncomingCallLog", id, "repeatCount"))?;
    Ok(IncomingCallLogRecord {
        id: id.to_string(),
        project_id: project_id.map(|u| u.to_string()).unwrap_or_default(),
        incoming_call_policy_id: incoming_call_policy_id
            .map(|u| u.to_string())
            .unwrap_or_default(),
        routing_phone_number: r.try_get("routingPhoneNumber").map_err(row_col_err(
            "IncomingCallLog",
            id,
            "routingPhoneNumber",
        ))?,
        caller_phone_number: r.try_get("callerPhoneNumber").map_err(row_col_err(
            "IncomingCallLog",
            id,
            "callerPhoneNumber",
        ))?,
        call_provider_call_id: r.try_get("callProviderCallId").map_err(row_col_err(
            "IncomingCallLog",
            id,
            "callProviderCallId",
        ))?,
        status: status.unwrap_or_default(),
        current_escalation_rule_order: current_escalation_rule_order.unwrap_or(1),
        repeat_count: repeat_count.unwrap_or(0),
        ended_at: r
            .try_get("endedAt")
            .map_err(row_col_err("IncomingCallLog", id, "endedAt"))?,
    })
}

/// The columns [`call_log_item_from_row`] reads.
const CALL_LOG_ITEM_COLUMNS: &str = r#""_id", "projectId", "incomingCallLogId",
    "incomingCallPolicyEscalationRuleId", "userId", "userPhoneNumber", "status", "isAnswered""#;

fn call_log_item_from_row(r: &sqlx::postgres::PgRow) -> Result<IncomingCallLogItemRecord, DbError> {
    let id = row_id(r, "IncomingCallLogItem")?;
    let project_id: Option<Uuid> =
        r.try_get("projectId")
            .map_err(row_col_err("IncomingCallLogItem", id, "projectId"))?;
    let incoming_call_log_id: Option<Uuid> = r
        .try_get("incomingCallLogId")
        .map_err(row_col_err("IncomingCallLogItem", id, "incomingCallLogId"))?;
    let incoming_call_policy_escalation_rule_id: Option<Uuid> = r
        .try_get("incomingCallPolicyEscalationRuleId")
        .map_err(row_col_err(
            "IncomingCallLogItem",
            id,
            "incomingCallPolicyEscalationRuleId",
        ))?;
    let user_id: Option<Uuid> =
        r.try_get("userId")
            .map_err(row_col_err("IncomingCallLogItem", id, "userId"))?;
    let status: Option<String> =
        r.try_get("status")
            .map_err(row_col_err("IncomingCallLogItem", id, "status"))?;
    let is_answered: Option<bool> =
        r.try_get("isAnswered")
            .map_err(row_col_err("IncomingCallLogItem", id, "isAnswered"))?;
    Ok(IncomingCallLogItemRecord {
        id: id.to_string(),
        project_id: project_id.map(|u| u.to_string()).unwrap_or_default(),
        incoming_call_log_id: incoming_call_log_id
            .map(|u| u.to_string())
            .unwrap_or_default(),
        incoming_call_policy_escalation_rule_id: incoming_call_policy_escalation_rule_id
            .map(|u| u.to_string()),
        user_id: user_id.map(|u| u.to_string()),
        user_phone_number: r.try_get("userPhoneNumber").map_err(row_col_err(
            "IncomingCallLogItem",
            id,
            "userPhoneNumber",
        ))?,
        status: status.unwrap_or_default(),
        is_answered: is_answered.unwrap_or(false),
    })
}

/// Whether the write that made the log `now` of `before` ended a call that reached nobody.
pub(crate) fn was_missed_now(before: &Value, now: &Value) -> bool {
    let text = |name: &str| now.get(name).and_then(Value::as_str);
    let is_over = |log: &Value| log.get("endedAt").is_some_and(|ended| !ended.is_null());
    !is_over(before)
        && is_over(now)
        && MissedCallReason::of(text("status").unwrap_or_default(), text("statusMessage")).is_some()
}

/// Writes `patch` into the log `id`, in the transaction `connection` is in: the row before and
/// after it, unless there is none. With the end of the call goes how long it lasted.
pub(crate) async fn write_call_log(
    connection: &mut PgConnection,
    id: Uuid,
    patch: &IncomingCallLogPatch,
) -> Result<Option<(Value, Value)>, DbError> {
    let answered_by = patch
        .answered_by_user_id
        .as_deref()
        .and_then(|s| Uuid::try_parse(s).ok());
    sqlx::query_as(
        r#"
        UPDATE "IncomingCallLog" log
        SET "status" = COALESCE($2, log."status"),
            "statusMessage" = COALESCE($3, log."statusMessage"),
            "currentEscalationRuleOrder" = COALESCE($4, log."currentEscalationRuleOrder"),
            "repeatCount" = COALESCE($5, log."repeatCount"),
            "answeredByUserId" = COALESCE($6, log."answeredByUserId"),
            "endedAt" = CASE WHEN $7::timestamptz IS NULL THEN log."endedAt"
                             ELSE GREATEST($7, log."startedAt") END,
            "callDurationInSeconds" = CASE WHEN $7 IS NULL THEN log."callDurationInSeconds"
                ELSE COALESCE(EXTRACT(EPOCH FROM GREATEST($7, log."startedAt") - log."startedAt"), 0)::integer
                END,
            "updatedAt" = NOW()
        FROM (
            SELECT * FROM "IncomingCallLog"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            FOR UPDATE
        ) was
        WHERE log."_id" = was."_id"
        RETURNING to_jsonb(was), to_jsonb(log)
        "#,
    )
    .bind(id)
    .bind(patch.status.as_deref())
    .bind(patch.status_message.as_deref())
    .bind(patch.current_escalation_rule_order)
    .bind(patch.repeat_count)
    .bind(answered_by)
    .bind(patch.ended_at)
    .fetch_optional(connection)
    .await
    .map_err(|error| DbError::Database(error.to_string()))
}

/// Tells of a write into the log `id` what [`write_call_log`] gave.
pub(crate) async fn announce_call_log(id: Uuid, written: Option<&(Value, Value)>) {
    if let Some((before, now)) = written {
        announce_upsert("IncomingCallLog", id, Some(before), now).await;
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
            let policy_id: Option<Uuid> =
                child_row
                    .try_get("incomingCallPolicyId")
                    .map_err(table_col_err(
                        "IncomingCallPolicyPhoneNumber",
                        "incomingCallPolicyId",
                    ))?;
            if let Some(policy_id) = policy_id {
                if let Some(policy) = self.find_policy_by_id(&policy_id.to_string()).await? {
                    let config_id: Option<Uuid> = child_row
                        .try_get("projectCallSMSConfigId")
                        .map_err(table_col_err(
                            "IncomingCallPolicyPhoneNumber",
                            "projectCallSMSConfigId",
                        ))?;
                    let config_id = config_id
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

        row.as_ref()
            .map(|r| {
                let p = policy_from_row(r)?;
                let cfg = p.project_call_sms_config_id.clone();
                Ok((p, cfg))
            })
            .transpose()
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
        row.as_ref().map(policy_from_row).transpose()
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
                let cfg: Option<Uuid> =
                    r.try_get("projectCallSMSConfigId").map_err(row_col_err(
                        "IncomingCallPolicyPhoneNumber",
                        policy_uuid,
                        "projectCallSMSConfigId",
                    ))?;
                if let Some(cfg) = cfg {
                    return Ok(Some(cfg.to_string()));
                }
            }
        }
        Ok(None)
    }

    async fn find_call_sms_config(
        &self,
        config_id: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
        let Ok(id) = parse_uuid(config_id) else {
            return Ok(None);
        };
        let service = self.data_store.pg_service().ok_or_else(|| {
            DbError::Database("the incoming call store has no database service".to_owned())
        })?;
        let account = NumberAccount::read(service, id).await?;
        Ok(account
            .filter(NumberAccount::answers_calls)
            .map(|account| account.record))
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

        rows.into_iter()
            .map(|r| {
                let id = row_id(&r, "IncomingCallPolicyEscalationRule")?;
                let order: Option<i32> = r.try_get("order").map_err(row_col_err(
                    "IncomingCallPolicyEscalationRule",
                    id,
                    "order",
                ))?;
                let escalate_after_seconds: Option<i32> =
                    r.try_get("escalateAfterSeconds").map_err(row_col_err(
                        "IncomingCallPolicyEscalationRule",
                        id,
                        "escalateAfterSeconds",
                    ))?;
                let user_id: Option<Uuid> = r.try_get("userId").map_err(row_col_err(
                    "IncomingCallPolicyEscalationRule",
                    id,
                    "userId",
                ))?;
                let on_call_duty_policy_schedule_id: Option<Uuid> = r
                    .try_get("onCallDutyPolicyScheduleId")
                    .map_err(row_col_err(
                        "IncomingCallPolicyEscalationRule",
                        id,
                        "onCallDutyPolicyScheduleId",
                    ))?;
                Ok(IncomingCallEscalationRuleRecord {
                    id: id.to_string(),
                    order: order.unwrap_or(1),
                    escalate_after_seconds,
                    user_id: user_id.map(|u| u.to_string()),
                    on_call_duty_policy_schedule_id: on_call_duty_policy_schedule_id
                        .map(|u| u.to_string()),
                })
            })
            .collect()
    }

    async fn resolve_responder_for_rule(
        &self,
        project_id: &str,
        rule: &IncomingCallEscalationRuleRecord,
    ) -> Result<Option<IncomingCallResponder>, DbError> {
        let Ok(proj_uuid) = parse_uuid(project_id) else {
            return Ok(None);
        };

        // The person the rule names, or whoever is on call in its schedule.
        let user_id = if let Some(user_id) = rule.user_id.as_deref() {
            parse_uuid(user_id).ok()
        } else if let Some(Ok(schedule_id)) = rule
            .on_call_duty_policy_schedule_id
            .as_deref()
            .map(parse_uuid)
        {
            self.on_call_in_schedule(proj_uuid, schedule_id).await?
        } else {
            None
        };
        match user_id {
            Some(user_id) => self.lookup_verified_responder(proj_uuid, user_id).await,
            None => Ok(None),
        }
    }

    async fn find_or_create_call_log(
        &self,
        log: &NewIncomingCallLog,
    ) -> Result<IncomingCallLogRecord, DbError> {
        let database = |e: sqlx::Error| DbError::Database(e.to_string());
        let policy_id = parse_uuid(&log.incoming_call_policy_id)?;
        let call_id = &log.call_provider_call_id;
        let mut tx = self.pool.begin().await.map_err(database)?;
        if !call_id.is_empty() {
            // Of two requests about one call, the second finds what the first one wrote.
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(format!("incoming-call:{policy_id}:{call_id}"))
                .execute(&mut *tx)
                .await
                .map_err(database)?;
            let known = format!(
                r#"
                SELECT {CALL_LOG_COLUMNS}
                FROM "IncomingCallLog"
                WHERE "callProviderCallId" = $1
                  AND "incomingCallPolicyId" = $2
                  AND "deletedAt" IS NULL
                  AND ("endedAt" IS NULL OR "endedAt" > $3)
                ORDER BY "createdAt" DESC
                LIMIT 1
                "#
            );
            let known = sqlx::query(sqlx::AssertSqlSafe(known))
                .bind(call_id)
                .bind(policy_id)
                .bind(log.same_call_ended_after)
                .fetch_optional(&mut *tx)
                .await
                .map_err(database)?;
            if let Some(row) = known {
                return call_log_from_row(&row);
            }
        }
        let inserted = sqlx::query(
            r#"
            INSERT INTO "IncomingCallLog" (
                "_id", "projectId", "incomingCallPolicyId",
                "callerPhoneNumber", "routingPhoneNumber", "callProviderCallId",
                "status", "startedAt", "currentEscalationRuleOrder", "repeatCount",
                "createdAt", "updatedAt", "version", "createdByActorType"
            ) VALUES (
                $1, $2, $3,
                $4, $5, $6,
                'Initiated', $7, 1, 0,
                NOW(), NOW(), 1, 'System'
            )
            ON CONFLICT ("_id") DO NOTHING
            "#,
        )
        .bind(log.id)
        .bind(parse_uuid(&log.project_id)?)
        .bind(policy_id)
        .bind(&log.caller_phone_number)
        .bind(&log.routing_phone_number)
        .bind(call_id)
        .bind(log.started_at)
        .execute(&mut *tx)
        .await
        .map_err(database)?;
        tx.commit().await.map_err(database)?;
        if inserted.rows_affected() > 0 {
            announce_insert("IncomingCallLog", &[log.id]).await;
        }

        Ok(IncomingCallLogRecord {
            id: log.id.to_string(),
            project_id: log.project_id.clone(),
            incoming_call_policy_id: log.incoming_call_policy_id.clone(),
            routing_phone_number: Some(log.routing_phone_number.clone()),
            caller_phone_number: Some(log.caller_phone_number.clone()),
            call_provider_call_id: Some(call_id.clone()),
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
        let by_id = format!(
            r#"SELECT {CALL_LOG_COLUMNS} FROM "IncomingCallLog" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(by_id))
            .bind(uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        row.as_ref().map(call_log_from_row).transpose()
    }

    async fn end_call(&self, end: &CallEnd) -> Result<(), DbError> {
        let database = |error: sqlx::Error| DbError::Database(error.to_string());
        let mut connection = self.pool.acquire().await.map_err(database)?;
        end.job().queue_on(&mut connection).await.map_err(database)
    }

    async fn update_call_log(
        &self,
        call_log_id: &str,
        patch: &IncomingCallLogPatch,
    ) -> Result<(), DbError> {
        let uuid = parse_uuid(call_log_id)?;
        let database = |error: sqlx::Error| DbError::Database(error.to_string());
        let mut transaction = self.pool.begin().await.map_err(database)?;
        let written = write_call_log(&mut transaction, uuid, patch).await?;
        if (written.as_ref()).is_some_and(|(before, now)| was_missed_now(before, now)) {
            (tell_owners_of_missed_call(uuid).queue_on(&mut transaction))
                .await
                .map_err(database)?;
        }
        transaction.commit().await.map_err(database)?;
        announce_call_log(uuid, written.as_ref()).await;
        Ok(())
    }

    async fn create_call_log_item(
        &self,
        item: &NewIncomingCallLogItem,
        call_log: &IncomingCallLogPatch,
    ) -> Result<(), DbError> {
        let database = |e: sqlx::Error| DbError::Database(e.to_string());
        let call_log_id = parse_uuid(&item.incoming_call_log_id)?;
        let mut tx = self.pool.begin().await.map_err(database)?;
        sqlx::query(
            r#"
            INSERT INTO "IncomingCallLogItem" (
                "_id", "projectId", "incomingCallLogId", "incomingCallPolicyId",
                "incomingCallPolicyEscalationRuleId", "userId", "userPhoneNumber",
                "status", "startedAt", "isAnswered", "createdAt", "updatedAt", "version",
                "createdByActorType"
            ) VALUES (
                $1, $2, $3, $4,
                $5, $6, $7,
                'Ringing', $8, FALSE, $8, $8, 1, 'System'
            )
            ON CONFLICT ("_id") DO NOTHING
            "#,
        )
        .bind(item.id)
        .bind(parse_uuid(&item.project_id)?)
        .bind(call_log_id)
        .bind(parse_uuid(&item.incoming_call_policy_id)?)
        .bind(parse_uuid(&item.incoming_call_policy_escalation_rule_id)?)
        .bind(parse_uuid(&item.user_id)?)
        .bind(&item.user_phone_number)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .map_err(database)?;
        let written = if *call_log == IncomingCallLogPatch::default() {
            None
        } else {
            write_call_log(&mut tx, call_log_id, call_log).await?
        };
        tx.commit().await.map_err(database)?;
        announce_call_log(call_log_id, written.as_ref()).await;
        Ok(())
    }

    async fn find_ringing_call_log_item(
        &self,
        call_log_id: &str,
    ) -> Result<Option<IncomingCallLogItemRecord>, DbError> {
        let uuid = parse_uuid(call_log_id)?;
        let ringing = format!(
            r#"
            SELECT {CALL_LOG_ITEM_COLUMNS}
            FROM "IncomingCallLogItem"
            WHERE "incomingCallLogId" = $1
              AND "status" = 'Ringing'
              AND "endedAt" IS NULL
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1
            "#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(ringing))
            .bind(uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        row.as_ref().map(call_log_item_from_row).transpose()
    }

    async fn find_call_log_item_by_id(
        &self,
        item_id: &str,
    ) -> Result<Option<IncomingCallLogItemRecord>, DbError> {
        let Ok(uuid) = parse_uuid(item_id) else {
            return Ok(None);
        };
        let by_id = format!(
            r#"SELECT {CALL_LOG_ITEM_COLUMNS} FROM "IncomingCallLogItem" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(by_id))
            .bind(uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        row.as_ref().map(call_log_item_from_row).transpose()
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

mod call;
mod formats;
mod handlers;
mod patience;
mod webhook_auth;

pub use formats::{
    generate_greeting_and_dial_ncco, generate_greeting_and_dial_plivo_xml,
    generate_greeting_and_dial_sip_actions, generate_greeting_and_dial_twiml, generate_hangup_ncco,
    generate_hangup_plivo_xml, generate_hangup_sip_actions, generate_hangup_twiml,
    plivo_dial_result, vonage_dial_result, GreetingSpeech, IncomingCallAnswerFormat,
    ProviderDialResult,
};
pub use handlers::{extract_incoming_call_fields, IncomingCallWebhookFields};
pub(crate) use handlers::{
    handle_incoming_call_dial_status_path, handle_incoming_call_dial_status_query,
    handle_incoming_call_ended, handle_incoming_call_voice,
};

#[cfg(test)]
mod tests {
    use super::formats::{is_bare_digits, sip_language, with_leading_plus, without_leading_plus};
    use super::*;
    use crate::router::stores::ProjectCallSmsConfigRecord;
    use crate::router::{answers, parse_form_params};
    use crate::voice_sms::get_call_voice;
    use axum::http::{header, HeaderMap, HeaderValue};
    use http_body_util::BodyExt as _;
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    fn sip_gateway_config(provider_config: Option<Value>) -> ProjectCallSmsConfigRecord {
        ProjectCallSmsConfigRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            provider_type: Some("SipVoiceGateway".to_owned()),
            provider_config,
            ..ProjectCallSmsConfigRecord::default()
        }
    }

    #[test]
    fn the_sip_voice_gateway_is_answered_with_its_json_steps_and_twilio_with_twiml(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut twilio = sip_gateway_config(None);
        let steps_in =
            |settings: Option<Value>| IncomingCallAnswerFormat::of(&sip_gateway_config(settings));
        for (settings, language) in [
            (
                Some(json!({ "voiceLanguage": " de-DE ", "voice": "fr-FR" })),
                "de-DE",
            ),
            (Some(json!({ "voice": "fr-FR" })), "fr-FR"),
            (Some(json!({ "voiceLanguage": " " })), "en-US"),
            (None, "en-US"),
        ] {
            let language = language.to_owned();
            assert_eq!(
                steps_in(settings),
                IncomingCallAnswerFormat::SipGatewayActions { language }
            );
        }
        for provider_type in [Some("Twilio"), None] {
            twilio.provider_type = provider_type.map(str::to_owned);
            assert_eq!(
                IncomingCallAnswerFormat::of(&twilio),
                IncomingCallAnswerFormat::Twiml { voice: None }
            );
        }
        twilio.provider_type = Some("Telnyx".to_owned());
        assert_eq!(
            IncomingCallAnswerFormat::of(&twilio),
            IncomingCallAnswerFormat::Texml { voice: None }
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
        let mut vonage = sip_gateway_config(None);
        vonage.provider_type = Some("Vonage".to_owned());
        let mut plivo = sip_gateway_config(Some(json!({"callVoice": " WOMAN "})));
        plivo.provider_type = Some("Plivo".to_owned());
        let mut plivo_of_the_config = sip_gateway_config(None);
        plivo_of_the_config.provider_type = Some("Plivo".to_owned());
        plivo_of_the_config.twilio_call_voice = Some("MAN".to_owned());
        assert_eq!(
            IncomingCallAnswerFormat::of(&vonage),
            IncomingCallAnswerFormat::VonageNcco
        );
        assert_eq!(
            IncomingCallAnswerFormat::of(&plivo),
            IncomingCallAnswerFormat::PlivoXml {
                voice: Some("WOMAN".to_owned())
            }
        );
        assert_eq!(
            IncomingCallAnswerFormat::of(&plivo_of_the_config),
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

        // Node's PlivoCallProvider, character for character: `escapePlivoXml` everywhere. What
        // XML cannot carry is left out.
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
            generate_hangup_plivo_xml(Some("All\u{b} busy."), "ja-JP", None),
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

    /// What comes after the thousandth field of a form is not read: Node refused such a form.
    #[test]
    fn a_form_is_read_up_to_its_thousandth_field() -> Result<(), Box<dyn std::error::Error>> {
        let form = format!("{}To=%2B14155550100", "a=1&".repeat(5_000));
        let params = parse_form_params(form.as_bytes());
        assert_eq!(params.get("a").map(Vec::len), Some(1_000));
        assert_eq!(params.len(), 1);

        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        let body = answers::express_body(&headers, form.as_bytes(), "request-1")
            .map_err(|refused| format!("refused with {}", refused.status()))?;
        assert_eq!(body["a"].as_array().map(Vec::len), Some(1_000));
        assert!(body.get("To").is_none());
        Ok(())
    }

    /// A Telnyx voice speaks one language: the policy's is spoken by one that does.
    #[tokio::test]
    async fn telnyx_greets_in_a_voice_that_speaks_the_policys_language(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (voice, language, say) in [
            (
                None,
                Some("de"),
                r#"<Say voice="Polly.Vicki-Neural" language="de-DE">"#,
            ),
            (
                Some("Polly.Matthew-Neural"),
                Some("de"),
                r#"<Say voice="Polly.Daniel-Neural" language="de-DE">"#,
            ),
            // Its maker has only a woman's voice for Dutch, and none for Russian.
            (
                Some("Polly.Matthew-Neural"),
                Some("nl"),
                r#"<Say voice="Polly.Laura-Neural" language="nl-NL">"#,
            ),
            (
                Some("Polly.Matthew-Neural"),
                Some("ru"),
                r#"<Say voice="Polly.Matthew-Neural" language="ru">"#,
            ),
            // Not one of OneUptime's: as it is configured.
            (
                Some("Azure.de-DE-KatjaNeural"),
                Some("de"),
                r#"<Say voice="Azure.de-DE-KatjaNeural" language="de">"#,
            ),
            (
                Some("Polly.Matthew-Neural"),
                None,
                r#"<Say voice="Polly.Matthew-Neural" language="en-US">"#,
            ),
            (None, None, r#"<Say language="en-US">"#),
        ] {
            let answer = IncomingCallAnswerFormat::Texml {
                voice: voice.map(str::to_owned),
            };
            let answers = [
                answer.hangup(Some("Hallo"), language),
                answer.greeting_and_dial("Hallo", "+1", "+2", 20, "https://x.test", language),
            ];
            for said in answers {
                let said = said.into_body().collect().await?.to_bytes();
                let said = String::from_utf8(said.to_vec())?;
                assert!(said.contains(say), "{voice:?} {language:?}: {said}");
            }
        }
        Ok(())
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

    /// OneUptime's own messages are said in the language each provider speaks the policy's
    /// greetings in (`getSpokenMessage`), the team's own words as written.
    #[test]
    fn oneuptimes_words_are_said_in_the_language_each_provider_greets_in() {
        let greeting =
            "Bitte warten Sie, während wir Sie mit dem Bereitschaftsingenieur verbinden.";
        let stored = "Es tut uns leid, aber derzeit ist kein Bereitschaftsingenieur erreichbar. Bitte versuchen Sie es später erneut oder wenden Sie sich an den Support.";
        let twilio = |voice: Option<&str>| IncomingCallAnswerFormat::Twiml {
            voice: get_call_voice(voice),
        };
        for answer in [
            twilio(Some("Polly.Matthew-Neural")),
            IncomingCallAnswerFormat::Texml { voice: None },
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
        // Twilio speaks a language only when a voice was chosen and one of its kind speaks it
        // (`getIncomingCallGreetingSpeech`).
        for (answer, language) in [
            (twilio(Some("Polly.Matthew-Neural")), "de-DE"),
            (twilio(None), "de"),
        ] {
            assert_eq!(
                answer.spoken(None, INCOMING_CALL_POLICY_OFF_MESSAGE, Some(language)),
                INCOMING_CALL_POLICY_OFF_MESSAGE,
                "{answer:?}"
            );
        }
        // The SIP voice gateway speaks its own voice language when the policy names none.
        assert_eq!(
            IncomingCallAnswerFormat::SipGatewayActions {
                language: "de".to_owned()
            }
            .spoken(None, DEFAULT_INCOMING_CALL_GREETING_MESSAGE, None),
            greeting
        );
    }

    #[tokio::test]
    async fn incoming_call_row_readers_handle_nullable_columns_and_errors_without_panicking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let data_store = Arc::new(crate::router::stores::PgNotificationDataStore::new(
            pool.clone(),
            service,
        ));
        let store = PgIncomingCallStore::new(pool.clone(), data_store);

        let project_id = Uuid::new_v4();
        let policy_id = Uuid::new_v4();
        let rule_id = Uuid::new_v4();
        let log_id = Uuid::new_v4();
        let item_id = Uuid::new_v4();
        let phone = "+14155550199";

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Null Incoming Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("nic-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "IncomingCallPolicy" (
                   "_id", "version", "projectId", "name", "slug",
                   "projectCallSMSConfigId", "isEnabled",
                   "greetingMessage", "noAnswerMessage", "noOneAvailableMessage",
                   "greetingLanguage", "repeatPolicyIfNoOneAnswers",
                   "repeatPolicyIfNoOneAnswersTimes", "routingPhoneNumber"
               ) VALUES (
                   $1, 1, $2, 'Null Policy', $3,
                   NULL, TRUE,
                   NULL, NULL, NULL,
                   NULL, FALSE,
                   1, $4
               )"#,
        )
        .bind(policy_id)
        .bind(project_id)
        .bind(format!("np-{}", policy_id.simple()))
        .bind(phone)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "IncomingCallPolicyEscalationRule" (
                   "_id", "version", "projectId", "incomingCallPolicyId",
                   "order", "escalateAfterSeconds", "userId", "onCallDutyPolicyScheduleId"
               ) VALUES ($1, 1, $2, $3, 1, 20, NULL, NULL)"#,
        )
        .bind(rule_id)
        .bind(project_id)
        .bind(policy_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "IncomingCallLog" (
                   "_id", "version", "projectId", "incomingCallPolicyId",
                   "routingPhoneNumber", "callerPhoneNumber", "callProviderCallId",
                   "status", "currentEscalationRuleOrder", "repeatCount", "endedAt"
               ) VALUES ($1, 1, $2, $3, NULL, NULL, NULL, 'Initiated', NULL, NULL, NULL)"#,
        )
        .bind(log_id)
        .bind(project_id)
        .bind(policy_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "IncomingCallLogItem" (
                   "_id", "version", "projectId", "incomingCallLogId",
                   "incomingCallPolicyEscalationRuleId", "userId", "userPhoneNumber",
                   "status", "isAnswered"
               ) VALUES ($1, 1, $2, $3, NULL, NULL, NULL, 'Ringing', FALSE)"#,
        )
        .bind(item_id)
        .bind(project_id)
        .bind(log_id)
        .execute(&pool)
        .await?;

        let (found_policy, cfg_id) = store
            .find_policy_by_phone(phone)
            .await?
            .ok_or("expected policy by phone")?;
        assert_eq!(found_policy.id, policy_id.to_string());
        assert!(cfg_id.is_none());
        assert!(found_policy.greeting_message.is_none());
        assert!(found_policy.greeting_language.is_none());

        let rules = store.list_escalation_rules(&policy_id.to_string()).await?;
        assert_eq!(rules.len(), 1);
        assert!(rules[0].user_id.is_none());
        assert!(rules[0].on_call_duty_policy_schedule_id.is_none());

        let log = store
            .find_call_log_by_id(&log_id.to_string())
            .await?
            .ok_or("expected IncomingCallLog")?;
        assert_eq!(log.id, log_id.to_string());
        assert!(log.caller_phone_number.is_none());
        assert!(log.ended_at.is_none());
        assert_eq!(log.current_escalation_rule_order, 1);

        let item = store
            .find_call_log_item_by_id(&item_id.to_string())
            .await?
            .ok_or("expected IncomingCallLogItem")?;
        assert_eq!(item.id, item_id.to_string());
        assert!(item.user_id.is_none());
        assert!(item.user_phone_number.is_none());

        // Malformed rows return structured DbError naming table and column instead of panicking.
        let bad_row = sqlx::query(r#"SELECT 1 AS "wrong""#)
            .fetch_one(&pool)
            .await?;
        let policy_err = policy_from_row(&bad_row)
            .err()
            .ok_or("expected IncomingCallPolicy._id error")?;
        assert!(
            policy_err.to_string().contains("IncomingCallPolicy._id"),
            "{policy_err}"
        );
        let log_err = call_log_from_row(&bad_row)
            .err()
            .ok_or("expected IncomingCallLog._id error")?;
        assert!(
            log_err.to_string().contains("IncomingCallLog._id"),
            "{log_err}"
        );
        let item_err = call_log_item_from_row(&bad_row)
            .err()
            .ok_or("expected IncomingCallLogItem._id error")?;
        assert!(
            item_err.to_string().contains("IncomingCallLogItem._id"),
            "{item_err}"
        );

        Ok(())
    }
}
