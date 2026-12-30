//! What a custom notification channel's service can do about a page (Node's
//! `CustomChannelActions`, behind `CustomNotificationChannelAPI`'s
//! `POST /custom-notification-channel/page/<notification id>/<action>?token=`).
//!
//! Its POST to an action link acts on that one notification, as the person it paged - what
//! pressing the same button on the page's own link, in the Dashboard or in Slack would do:
//!
//! - `acknowledge` acknowledges their page, and with it the run and the record, as the page's
//!   own Acknowledge link does;
//! - `escalate` passes their page on to the next level and stops paging them;
//! - `resolve` resolves the record as the person: refused where their own permissions would
//!   refuse it in the Dashboard.
//!
//! Only with a token this server signed for the action links of that notification
//! (`CustomChannelActionToken`): those links can resolve as well as acknowledge, so a page
//! link's token - which a text message forwarded anywhere carries - is refused here, and so is
//! anything else. Only for a notification that goes out with these links: one on a custom
//! channel, or an SMS or a call, which carry them when the server sends through its own
//! gateway.

use crate::call_keypad::record_acknowledgement;
use crate::escalation::{PassOnReader, PassOnWords, TakenBefore, RECORD_LEFT_OPEN_MESSAGE};
use crate::page_links::decode_signed_claims;
use crate::state::{DomainError, IncidentsDomainState};
use chrono::{DateTime, Utc};
use ou_i18n::{ServerTranslator, DEFAULT_LANGUAGE};
use ou_model_hooks::state_order::{
    built_in_row, reached_built_in, state_list_of_table, to_state_list_row, StateListRow,
};
use ou_notifications::chat_members::{
    create_as_member, member_props, read_as_member, ChatMember, ChatRecordKind, ChatRefusal,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// What the action links' token is for (`CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE`): not a page
/// link's.
pub const CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE: &str = "custom-channel-action";

/// The query parameter, or body field, the token rides in (`CUSTOM_CHANNEL_ACTION_TOKEN_PARAM`).
pub const CUSTOM_CHANNEL_ACTION_TOKEN_PARAM: &str = "token";

/// What a request without a valid token, or for a notification that is gone, is told
/// (`CUSTOM_CHANNEL_INVALID_LINK_MESSAGE`).
pub const CUSTOM_CHANNEL_INVALID_LINK_MESSAGE: &str =
    "This link is not valid, or has expired. Act on this page in OneUptime instead.";

/// What a request for a notification that went out without these links is told
/// (`CUSTOM_CHANNEL_NOT_A_CHANNEL_PAGE_MESSAGE`).
pub const CUSTOM_CHANNEL_NOT_A_CHANNEL_PAGE_MESSAGE: &str =
    "This notification was not sent on a custom channel.";

/// What an acknowledgement that lost a race it could not tell apart is answered with
/// (`ON_CALL_NOTIFICATION_NOT_ACKNOWLEDGED_MESSAGE`).
pub const NOTIFICATION_NOT_ACKNOWLEDGED_MESSAGE: &str =
    "This notification could not be acknowledged just now. Please try again.";

/// No token OneUptime signs is anywhere near this long (`MAX_TOKEN_LENGTH`), in UTF-16 units.
const MAX_TOKEN_LENGTH: usize = 2048;

/// What a custom channel's service may ask of a page (`CustomChannelAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomChannelAction {
    /// Acknowledge the person's page.
    Acknowledge,
    /// Pass it on to the next level.
    Escalate,
    /// Resolve the record it is about.
    Resolve,
}

impl CustomChannelAction {
    /// The action a link's address names, if it is one (`isCustomChannelAction`).
    pub fn parse(action: &str) -> Option<Self> {
        match action {
            "acknowledge" => Some(Self::Acknowledge),
            "escalate" => Some(Self::Escalate),
            "resolve" => Some(Self::Resolve),
            _ => None,
        }
    }

    /// As an address and an answer name it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Acknowledge => "acknowledge",
            Self::Escalate => "escalate",
            Self::Resolve => "resolve",
        }
    }
}

/// What an action came to (`CustomChannelActionResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomChannelActionResult {
    /// The page is acknowledged now.
    Acknowledged,
    /// It was acknowledged already.
    AlreadyAcknowledged,
    /// It was passed on.
    Escalated,
    /// It could not be passed on.
    NotEscalated,
    /// The record is resolved now.
    Resolved,
    /// It was resolved already.
    AlreadyResolved,
}

impl CustomChannelActionResult {
    /// As the answer names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Acknowledged => "acknowledged",
            Self::AlreadyAcknowledged => "alreadyAcknowledged",
            Self::Escalated => "escalated",
            Self::NotEscalated => "notEscalated",
            Self::Resolved => "resolved",
            Self::AlreadyResolved => "alreadyResolved",
        }
    }
}

/// The answer to the service's POST (`CustomChannelActionAnswer`): the message in English, for
/// the company's app to show as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomChannelActionAnswer {
    /// What was asked.
    pub action: CustomChannelAction,
    /// What came of it.
    pub result: CustomChannelActionResult,
    /// What to show the person.
    pub message: String,
}

impl CustomChannelActionAnswer {
    fn new(
        action: CustomChannelAction,
        result: CustomChannelActionResult,
        message: impl Into<String>,
    ) -> Self {
        Self {
            action,
            result,
            message: message.into(),
        }
    }

    /// The JSON the route answers with: `action`, `result` and `message`.
    pub fn to_json(&self) -> Value {
        json!({
            "action": self.action.as_str(),
            "result": self.result.as_str(),
            "message": self.message,
        })
    }
}

/// Whether `token` is one this server signed for the action links of notification
/// `notification_id`, and has not expired (`CustomChannelActionToken.isValid`). With no signing
/// key, no token is.
pub fn is_valid_action_token(
    token: Option<&str>,
    notification_id: Uuid,
    key: Option<&str>,
    now: DateTime<Utc>,
) -> bool {
    let (Some(token), Some(key)) = (token, key) else {
        return false;
    };
    if token.is_empty() || token.encode_utf16().count() > MAX_TOKEN_LENGTH {
        return false;
    }
    decode_signed_claims(token, key, now).is_some_and(|claims| {
        claims.get("purpose").and_then(Value::as_str) == Some(CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE)
            && claims
                .get("notification")
                .and_then(Value::as_str)
                .is_some_and(|named| named.eq_ignore_ascii_case(&notification_id.to_string()))
    })
}

/// The notification an action names, read as OneUptime.
#[derive(Debug, Clone)]
struct PagedNotification {
    id: Uuid,
    project_id: Uuid,
    user_id: Uuid,
    execution_log_id: Option<Uuid>,
    /// Whether it went out with action links: on a custom channel, or as an SMS or a call.
    carries_links: bool,
    /// The record it is about, and which: a page names exactly one.
    record: Option<(ChatRecordKind, Uuid)>,
}

/// Reads the notification `id`, as OneUptime; none when it is not there.
async fn read_notification(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<PagedNotification>, DomainError> {
    let row = sqlx::query(
        r#"SELECT "projectId", "userId", "onCallDutyPolicyExecutionLogId",
                  ("customNotificationChannelId" IS NOT NULL OR "userSmsId" IS NOT NULL
                   OR "userCallId" IS NOT NULL) AS "carriesLinks",
                  "triggeredByIncidentId", "triggeredByAlertId",
                  "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId"
           FROM "UserOnCallLogTimeline" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|error| DomainError::Internal(error.to_string()))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let (Some(project_id), Some(user_id)) = (
        row.try_get::<Option<Uuid>, _>("projectId").ok().flatten(),
        row.try_get::<Option<Uuid>, _>("userId").ok().flatten(),
    ) else {
        return Ok(None);
    };
    let of = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
    let record = [
        ("triggeredByIncidentId", ChatRecordKind::Incident),
        ("triggeredByAlertId", ChatRecordKind::Alert),
        (
            "triggeredByIncidentEpisodeId",
            ChatRecordKind::IncidentEpisode,
        ),
        ("triggeredByAlertEpisodeId", ChatRecordKind::AlertEpisode),
    ]
    .into_iter()
    .find_map(|(column, kind)| of(column).map(|record_id| (kind, record_id)));
    Ok(Some(PagedNotification {
        id,
        project_id,
        user_id,
        execution_log_id: of("onCallDutyPolicyExecutionLogId"),
        carries_links: row.try_get::<bool, _>("carriesLinks").unwrap_or(false),
        record,
    }))
}

/// Acts on notification `notification_id` as `action` asks, with `token`
/// (`CustomChannelActions.act`). Refused as Node refused it: an action it does not know, an id
/// that is none, a token that is not this notification's action links' or has expired, a
/// notification that is gone or went out without these links.
pub async fn act(
    state: &IncidentsDomainState,
    notification_id: &str,
    action: &str,
    token: Option<&str>,
) -> Result<CustomChannelActionAnswer, DomainError> {
    let Some(action) = CustomChannelAction::parse(action) else {
        return Err(DomainError::BadData(format!(
            "Unknown action: {action}. Use acknowledge, escalate or resolve."
        )));
    };
    let notification_id = Uuid::parse_str(notification_id.trim())
        .map_err(|_| DomainError::BadData("A notification id is required.".to_string()))?;
    if !is_valid_action_token(
        token,
        notification_id,
        state.token_signing_key(),
        state.clock.now(),
    ) {
        return Err(DomainError::NotAuthorized(
            CUSTOM_CHANNEL_INVALID_LINK_MESSAGE.to_string(),
        ));
    }
    let Some(pool) = state.incidents_store.pg_pool() else {
        return Err(DomainError::NotAuthorized(
            CUSTOM_CHANNEL_INVALID_LINK_MESSAGE.to_string(),
        ));
    };
    let Some(notification) = read_notification(pool, notification_id).await? else {
        return Err(DomainError::NotAuthorized(
            CUSTOM_CHANNEL_INVALID_LINK_MESSAGE.to_string(),
        ));
    };
    if !notification.carries_links {
        return Err(DomainError::NotAuthorized(
            CUSTOM_CHANNEL_NOT_A_CHANNEL_PAGE_MESSAGE.to_string(),
        ));
    }
    match action {
        CustomChannelAction::Acknowledge => acknowledge(state, &notification).await,
        CustomChannelAction::Escalate => escalate(state, &notification).await,
        CustomChannelAction::Resolve => resolve(state, pool, &notification).await,
    }
}

/// Acknowledges the page as its own Acknowledge link does: the notification, written only while
/// it is not acknowledged already, then the run and the record, credited to the person - or told
/// whose the record was before. A second press landing meanwhile acknowledges nothing again; a
/// page that is not acknowledged is never answered as if it were.
async fn acknowledge(
    state: &IncidentsDomainState,
    notification: &PagedNotification,
) -> Result<CustomChannelActionAnswer, DomainError> {
    let action = CustomChannelAction::Acknowledge;
    let already = || {
        CustomChannelActionAnswer::new(
            action,
            CustomChannelActionResult::AlreadyAcknowledged,
            "This page was already acknowledged.",
        )
    };
    let item = state
        .oncall_store
        .get_user_on_call_log_timeline(&notification.id.to_string())
        .await?
        .ok_or_else(|| {
            DomainError::NotAuthorized(CUSTOM_CHANNEL_INVALID_LINK_MESSAGE.to_string())
        })?;
    if let Some(answered) = record_acknowledgement(state, &item).await? {
        if answered.is_record_left_open {
            return Err(DomainError::ServiceUnavailable(
                RECORD_LEFT_OPEN_MESSAGE.to_string(),
            ));
        }
        let Some(taken) = answered.taken_before else {
            return Ok(CustomChannelActionAnswer::new(
                action,
                CustomChannelActionResult::Acknowledged,
                "Acknowledged.",
            ));
        };
        let result = match taken {
            TakenBefore::Acknowledged { .. } => CustomChannelActionResult::AlreadyAcknowledged,
            TakenBefore::Resolved | TakenBefore::Deleted => {
                CustomChannelActionResult::AlreadyResolved
            }
        };
        let words = ServerTranslator::plain(Some(DEFAULT_LANGUAGE));
        let message = taken.told(&words, answered.run.record_kind);
        return Ok(CustomChannelActionAnswer::new(action, result, message));
    }
    let acknowledged_meanwhile = state
        .oncall_store
        .get_user_on_call_log_timeline(&notification.id.to_string())
        .await?
        .is_some_and(|latest| latest.acknowledged_at.is_some());
    if acknowledged_meanwhile {
        Ok(already())
    } else {
        Err(DomainError::BadData(
            NOTIFICATION_NOT_ACKNOWLEDGED_MESSAGE.to_string(),
        ))
    }
}

/// Passes the page on to the next level and stops paging the person (`OnCallPagePassOn`), and
/// says what came of it, or why not.
async fn escalate(
    state: &IncidentsDomainState,
    notification: &PagedNotification,
) -> Result<CustomChannelActionAnswer, DomainError> {
    let action = CustomChannelAction::Escalate;
    let Some(run) = notification.execution_log_id else {
        return Ok(CustomChannelActionAnswer::new(
            action,
            CustomChannelActionResult::NotEscalated,
            "This page did not come from an on-call policy, so there is no next level to escalate it to.",
        ));
    };
    let user_id = notification.user_id.to_string();
    let reader = state.oncall_store.reader_of(&user_id).await?;
    let outcome = state
        .escalation_engine
        .pass_on_page(
            &run.to_string(),
            &user_id,
            None,
            Some(&notification.id.to_string()),
        )
        .await?;
    let words = PassOnWords::on_screen(PassOnReader::new(&reader, state.clock.now()));
    let result = if outcome.passed_on {
        CustomChannelActionResult::Escalated
    } else {
        CustomChannelActionResult::NotEscalated
    };
    Ok(CustomChannelActionAnswer::new(
        action,
        result,
        words.answer(&outcome, None),
    ))
}

/// How a record kind is resolved: the table of its states, the column a record names its
/// current one in, and the state timeline a resolve is written to with its state column.
fn resolving(
    kind: ChatRecordKind,
) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    match kind {
        ChatRecordKind::Incident => Some((
            "IncidentState",
            "currentIncidentStateId",
            "IncidentStateTimeline",
            "incidentStateId",
        )),
        ChatRecordKind::Alert => Some((
            "AlertState",
            "currentAlertStateId",
            "AlertStateTimeline",
            "alertStateId",
        )),
        ChatRecordKind::IncidentEpisode => Some((
            "IncidentState",
            "currentIncidentStateId",
            "IncidentEpisodeStateTimeline",
            "incidentStateId",
        )),
        ChatRecordKind::AlertEpisode => Some((
            "AlertState",
            "currentAlertStateId",
            "AlertEpisodeStateTimeline",
            "alertStateId",
        )),
        ChatRecordKind::ScheduledMaintenance | ChatRecordKind::SecurityCase => None,
    }
}

/// The states of `project_id` in `table`, as the state list rules read them.
async fn project_states(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
) -> Result<Vec<StateListRow>, DomainError> {
    let Some(definition) = state_list_of_table(table) else {
        return Ok(Vec::new());
    };
    let sql = format!(
        r#"SELECT to_jsonb(s) AS "row" FROM "{table}" s
           WHERE s."projectId" = $1 AND s."deletedAt" IS NULL"#
    );
    let rows: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|error| DomainError::Internal(error.to_string()))?;
    Ok(rows
        .iter()
        .filter_map(Value::as_object)
        .map(|row| to_state_list_row(definition, row))
        .collect())
}

/// The words a refusal of the person's is answered with; something passing that stopped it is
/// answered as such, in the words that ask them to try again.
fn refused(refusal: ChatRefusal) -> DomainError {
    match refusal {
        ChatRefusal::Said(text) => DomainError::NotAuthorized(text),
        ChatRefusal::NotConnected => {
            DomainError::NotAuthorized(CUSTOM_CHANNEL_INVALID_LINK_MESSAGE.to_string())
        }
        ChatRefusal::Unavailable(text) => DomainError::ServiceUnavailable(text),
    }
}

/// Resolves the record that the page the notification `id` is of is about, as its person: what
/// a key does that is pressed on a call which offers it.
pub(crate) async fn resolve_record_of(
    state: &IncidentsDomainState,
    id: Uuid,
) -> Result<CustomChannelActionAnswer, DomainError> {
    let gone = || DomainError::BadData("This page is gone.".to_string());
    let pool = state.incidents_store.pg_pool().ok_or_else(gone)?;
    let notification = read_notification(pool, id).await?.ok_or_else(gone)?;
    resolve(state, pool, &notification).await
}

/// Resolves the record the page is about as the person (`WorkspaceMemberActions`): with what
/// they may do in the project now, read as they read it, moved into the project's resolved
/// state by the state timeline row the Dashboard's state panel writes - so it is refused where
/// theirs would be, and what follows a resolve follows. A record resolved already is said to be.
async fn resolve(
    state: &IncidentsDomainState,
    pool: &PgPool,
    notification: &PagedNotification,
) -> Result<CustomChannelActionAnswer, DomainError> {
    let action = CustomChannelAction::Resolve;
    let Some((kind, record_id)) = notification.record else {
        return Err(DomainError::BadData(
            "This page is not about a record that can be resolved.".to_string(),
        ));
    };
    let Some((states_table, current_column, timeline, state_column)) = resolving(kind) else {
        return Err(DomainError::BadData(
            "This page is not about a record that can be resolved.".to_string(),
        ));
    };
    let service = state.record_service().ok_or_else(|| {
        DomainError::Internal("The records' service is not set up on this server.".to_string())
    })?;
    let noun = kind.noun();
    let doing = format!("resolve this {noun}");
    let props = member_props(
        pool,
        Some(state.auth_resolver.as_ref()),
        notification.project_id,
        notification.user_id,
    )
    .await
    .map_err(refused)?;
    let member = ChatMember {
        project_id: notification.project_id,
        user_id: notification.user_id,
        props,
    };
    let record = read_as_member(
        &service,
        pool,
        &member,
        kind,
        record_id,
        &[current_column],
        &doing,
    )
    .await
    .map_err(refused)?;
    let states = project_states(pool, states_table, notification.project_id).await?;
    let definition = state_list_of_table(states_table);
    let current = record
        .get(current_column)
        .and_then(|value| match value {
            Value::String(id) => Some(id.to_ascii_lowercase()),
            Value::Object(relation) => relation
                .get("_id")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase),
            _ => None,
        })
        .and_then(|id| states.iter().find(|row| row.id.eq_ignore_ascii_case(&id)));
    let is_resolved = match (definition, current) {
        (Some(definition), Some(current)) => {
            reached_built_in(definition, &states, current) == Some("isResolvedState")
        }
        _ => false,
    };
    if is_resolved {
        return Ok(CustomChannelActionAnswer::new(
            action,
            CustomChannelActionResult::AlreadyResolved,
            format!("This {noun} was already resolved."),
        ));
    }
    let resolved_state = built_in_row(&states, "isResolvedState").ok_or_else(|| {
        DomainError::BadData(
            "Resolved state not found for this project. Please add resolved state from settings."
                .to_string(),
        )
    })?;
    let mut data = Map::new();
    data.insert(kind.key().to_string(), json!(record_id.to_string()));
    data.insert(state_column.to_string(), json!(resolved_state.id));
    create_as_member(&service, &member, timeline, data, Map::new(), &doing)
        .await
        .map_err(refused)?;
    Ok(CustomChannelActionAnswer::new(
        action,
        CustomChannelActionResult::Resolved,
        "Resolved.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_action_is_one_of_three() {
        for action in ["acknowledge", "escalate", "resolve"] {
            assert_eq!(
                CustomChannelAction::parse(action).map(CustomChannelAction::as_str),
                Some(action)
            );
        }
        assert_eq!(CustomChannelAction::parse("Acknowledge"), None);
        assert_eq!(CustomChannelAction::parse("delete"), None);
    }

    #[test]
    fn only_this_notifications_action_links_token_is_taken() {
        let key = "a-signing-key-long-enough-for-hs256-0123456789";
        let notification = Uuid::new_v4();
        let now = Utc::now();
        let sign = |claims: Value| ou_crypto::sign_hs256_jwt(&claims, key).unwrap_or_default();
        let exp = now.timestamp() + 3600;
        let action_token = sign(json!({
            "purpose": CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
            "notification": notification.to_string().to_uppercase(),
            "exp": exp,
        }));
        assert!(is_valid_action_token(
            Some(&action_token),
            notification,
            Some(key),
            now
        ));
        // Another notification's, a page link's, an expired one, and one signed otherwise.
        assert!(!is_valid_action_token(
            Some(&action_token),
            Uuid::new_v4(),
            Some(key),
            now
        ));
        let page_link = sign(json!({
            "purpose": "on-call-page",
            "notification": notification.to_string(),
            "exp": exp,
        }));
        assert!(!is_valid_action_token(
            Some(&page_link),
            notification,
            Some(key),
            now
        ));
        let expired = sign(json!({
            "purpose": CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
            "notification": notification.to_string(),
            "exp": now.timestamp() - 1,
        }));
        assert!(!is_valid_action_token(
            Some(&expired),
            notification,
            Some(key),
            now
        ));
        assert!(!is_valid_action_token(
            Some(&action_token),
            notification,
            Some("another-key-long-enough-for-hs256-0123456789"),
            now
        ));
        assert!(!is_valid_action_token(None, notification, Some(key), now));
        assert!(!is_valid_action_token(
            Some(&action_token),
            notification,
            None,
            now
        ));
    }

    #[test]
    fn the_answer_names_what_was_asked_and_what_came_of_it() {
        let answer = CustomChannelActionAnswer::new(
            CustomChannelAction::Resolve,
            CustomChannelActionResult::AlreadyResolved,
            "This incident was already resolved.",
        );
        assert_eq!(
            answer.to_json(),
            json!({
                "action": "resolve",
                "result": "alreadyResolved",
                "message": "This incident was already resolved.",
            })
        );
    }
}
