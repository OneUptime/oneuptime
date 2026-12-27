//! `SecurityCase` model hooks (`SecurityCaseService.ts` parity, `#14475`, `#14834`):
//! - `on_before_create` / `on_create_permitted`: defaults `securityCaseStatusId` (project's New
//!   status), `securityCasePriorityId` (project's Medium/default priority), `source` (`Manual`),
//!   stamps `acknowledgedAt` / `containedAt` / `closedAt` / `closedByUserId` / `verdict` when
//!   opened in those stages (`SecurityCaseStatuses.getCreatedStatusChange`), computes response
//!   targets (`getDueTimesForNewCase` + `getTargetBookkeeping`), sets `nextStepCheckAt`, and
//!   atomically allocates `caseNumber` and `caseNumberWithPrefix` via `Project.securityCaseCounter`.
//!   The notices of a new case (`security_case_notifications`) are queued in the transaction that
//!   writes it (`CaseNotices`): no case is there that nobody hears of.
//! - `on_create_success`: decides whether OneUptime AI holds the case's alerts
//!   (`security_case_ai_hold::on_case_opened`), and writes the initial `SecurityCaseFeed` timeline
//!   entry. The project's playbooks for a new case (`trigger = 'Case Opened'`) start in a job that
//!   is written with it (`security_case_follow_ups`).
//! - `on_before_update`: works out what a new status, priority, assignee or team changes on each
//!   case (`CaseChange`). Its close/reopen/ack/contain/target stamps
//!   (`getDueTimesAfterPriorityChange`, `getContainTargetAfterReopen`, `getTargetBookkeeping`),
//!   the timeline's line about its status, the closing of its source alerts (`CaseChanges`) and
//!   the notices of the change (`CaseNotices`) are written in the transaction that changes the
//!   case: all of it, or none and no change.
//! - `on_update_success`: marks AI closes undone on reopen
//!   (`SecurityCaseResponseEvents.closeWasReopened`), writes the lines about the priority and the
//!   assignee in Node's words and colors, and notifies `security_case_ai_hold::on_case_changed`
//!   when a held case changes.

use super::common::{
    date_of, date_text, id_of, is_another, now, object, select, table, text_of, truthy_text_of,
    SecurityDataHookDeps,
};
use super::security_case_feed::{create_security_case_feed_item, SecurityCaseFeedItem};
use super::security_case_lines::{
    assignee_changed, case_opened_by_person, priority_changed, status_changed,
};
use crate::security_case_ai_hold::{self, AiHoldOutcome, ORANGE_500, PURPLE_500};
use crate::security_case_follow_ups::{let_go, CaseOpenedByHand};
use crate::security_case_ingest::OPENED_BY_DETECTION_KEY;
use crate::security_case_notifications::kept_with::CaseNotices;
use crate::security_case_targets::{
    due_times_for_new_case, target_bookkeeping, target_changes_after_update, PriorityTargets,
    TargetMoments, TargetWrite,
};
use crate::security_case_values::{CaseValues, StateRow, StatusChange};
use crate::security_connections::source_alerts::case_closed_job;
use crate::security_signals::entities::{merge_security_entities, SecurityEntity};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_model_hooks::feed::{team_name, user_text, BLUE_500, GRAY_500, GREEN_500};
use ou_security::log_parsers::js::{js_number_to_string, js_trim};
use ou_security::mitre::{normalize_mitre_ids, MitreIdKind};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// `SecurityCaseFeedEventType.CaseOpened`.
pub const EVENT_CASE_OPENED: &str = "CaseOpened";
/// `SecurityCaseFeedEventType.StatusChanged`.
pub const EVENT_STATUS_CHANGED: &str = "StatusChanged";
/// `SecurityCaseFeedEventType.PriorityChanged`.
pub const EVENT_PRIORITY_CHANGED: &str = "PriorityChanged";
/// `SecurityCaseFeedEventType.AssigneeChanged`.
pub const EVENT_ASSIGNEE_CHANGED: &str = "AssigneeChanged";
/// Worker job name that runs a queued security playbook.
pub const RUN_PLAYBOOK_JOB_NAME: &str = "SecurityPlaybooks:RunPlaybook";

/// What an update a playbook made carries as its name (`SECURITY_CASE_PLAYBOOK_NAME_KEY`).
pub const PLAYBOOK_NAME_KEY: &str = "playbookName";
/// Set in `misc_data_props` when OneUptime AI makes the update (`SECURITY_CASE_AI_ACTOR_KEY`).
pub const AI_ACTOR_KEY: &str = "byOneUptimeAi";
/// Set in `misc_data_props` when step checks move the case to Contained
/// (`SECURITY_CASE_CONTAINED_BY_CHECKS_KEY`).
pub const CONTAINED_BY_CHECKS_KEY: &str = "containedByStepChecks";

const STATUS_KEYS: [&str; 2] = ["securityCaseStatusId", "securityCaseStatus"];
const PRIORITY_KEYS: [&str; 2] = ["securityCasePriorityId", "securityCasePriority"];
const ASSIGNEE_KEYS: [&str; 2] = ["assignedToUserId", "assignedToUser"];
const ASSIGNED_TEAM_KEYS: [&str; 2] = ["assignedToTeamId", "assignedToTeam"];
const CREATE_STAMPS_KEY: &str = "__ou_security_case_create_stamps";
const LIMIT_PER_PROJECT: u32 = 10_000;

/// What a closed case may turn out to be (`SecurityCaseVerdict`), in the order the close dialog
/// offers them.
pub(crate) const VERDICTS: [&str; 4] = [
    "True Positive",
    "Benign Positive",
    "False Positive",
    "Undetermined",
];

/// What a case whose title is empty is told.
pub const CASE_TITLE_REQUIRED: &str = "A case needs a title.";
/// What a case given another verdict is told.
pub const CASE_VERDICT_REFUSED: &str =
    "Verdict must be True Positive, Benign Positive, False Positive or Undetermined.";
/// What a change is told that cannot be saved whole.
pub const CASES_NOT_CHANGED: &str = "Nothing was changed: the statuses and priorities of the project's cases could not be read. Please try again.";
/// What a case given entities that are not a list is told.
pub const CASE_ENTITIES_REFUSED: &str = "Entities must be a list of { type, value }.";

fn is_valid_verdict(value: &str) -> bool {
    VERDICTS.contains(&value)
}

/// JavaScript's `String(value)`, for a value a write names.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number
            .as_f64()
            .map_or_else(|| number.to_string(), js_number_to_string),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => "null".to_string(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                item => js_string(item),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// Whether JavaScript reads `value` as false: absent, `null`, `false`, `0` or empty text.
fn is_falsy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => true,
        Some(Value::String(text)) => text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().is_none_or(|n| n == 0.0 || n.is_nan()),
        Some(_) => false,
    }
}

/// `normalizeWrite`: what a write of a case says, the one way - a title trimmed and never
/// empty, a status and a priority changed but never cleared, a verdict of the four, entities a
/// list of `{ type, value }` kept as a case keeps them, and ATT&CK ids as the matrix names them.
///
/// # Errors
///
/// What cannot be kept, in the words the case form shows.
pub fn normalize_case_write(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(title) = data.get("title").filter(|title| !title.is_null()) {
        let title = js_string(title);
        let title = js_trim(&title);
        if title.is_empty() {
            return Err(DbError::BadData(CASE_TITLE_REQUIRED.to_string()));
        }
        let title = title.to_string();
        data.insert("title".to_string(), Value::String(title));
    }
    for (keys, what) in [(&STATUS_KEYS, "status"), (&PRIORITY_KEYS, "priority")] {
        if keys.iter().any(|key| data.get(*key) == Some(&Value::Null)) {
            return Err(DbError::BadData(format!(
                "A case always has a {what}: choose another one instead of clearing it."
            )));
        }
    }
    if let Some(verdict) = data.get("verdict").filter(|verdict| !verdict.is_null()) {
        if !verdict.as_str().is_some_and(is_valid_verdict) {
            return Err(DbError::BadData(CASE_VERDICT_REFUSED.to_string()));
        }
    }
    if let Some(entities) = data.get("entities").filter(|entities| !entities.is_null()) {
        let Some(listed) = entities.as_array() else {
            return Err(DbError::BadData(CASE_ENTITIES_REFUSED.to_string()));
        };
        let listed: Vec<SecurityEntity> = listed
            .iter()
            .filter_map(|item| {
                let value = item.get("value")?.as_str()?;
                let entity_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
                Some(SecurityEntity::new(entity_type, value))
            })
            .collect();
        let merged = merge_security_entities(&[&listed]);
        data.insert("entities".to_string(), json!(merged));
    }
    for (column, kind) in [
        ("mitreTactics", MitreIdKind::Tactic),
        ("mitreTechniques", MitreIdKind::Technique),
    ] {
        if let Some(value) = data.get(column).filter(|value| !value.is_null()) {
            let ids: Vec<String> = value
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            data.insert(column.to_string(), json!(normalize_mitre_ids(&ids, kind)));
        }
    }
    Ok(())
}

/// Computed SLA due dates and check timestamps for a security case (`SecurityCaseTargets.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaseTargetDates {
    /// Acknowledge SLA deadline (or `None` when not configured / already met).
    pub acknowledge_due_at: Option<DateTime<Utc>>,
    /// Contain SLA deadline (or `None` when not configured / already met).
    pub contain_due_at: Option<DateTime<Utc>>,
    /// Earliest outstanding SLA due timestamp.
    pub next_due_at: Option<DateTime<Utc>>,
    /// Earliest time the target checker should next evaluate warnings/misses (last 20% window).
    pub next_target_check_at: Option<DateTime<Utc>>,
}

/// Computes `acknowledgeDueAt`, `containDueAt`, `nextDueAt`, and `nextTargetCheckAt`
/// matching Node's `SecurityCaseTargets.ts` (`getDueTimesForNewCase` + `getTargetBookkeeping`).
pub fn compute_case_targets(
    opened_at: DateTime<Utc>,
    acknowledge_within_minutes: Option<i64>,
    contain_within_minutes: Option<i64>,
    acknowledged_at: Option<DateTime<Utc>>,
    contained_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
) -> CaseTargetDates {
    let priority = PriorityTargets {
        acknowledge_within_in_minutes: acknowledge_within_minutes,
        contain_within_in_minutes: contain_within_minutes,
    };
    let (acknowledge_due_at, contain_due_at) = due_times_for_new_case(
        &priority,
        opened_at,
        acknowledged_at,
        contained_at,
        closed_at,
    );
    let moments = TargetMoments {
        created_at: Some(opened_at),
        acknowledged_at,
        contained_at,
        closed_at,
        acknowledge_due_at,
        contain_due_at,
        ..TargetMoments::default()
    };
    let (next_due_at, next_target_check_at) = target_bookkeeping(&moments, &priority);
    CaseTargetDates {
        acknowledge_due_at,
        contain_due_at,
        next_due_at,
        next_target_check_at,
    }
}

fn format_case_number_with_prefix(prefix: Option<&str>, counter: i64) -> String {
    match prefix.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => format!("{p}{counter}"),
        None => format!("#{counter}"),
    }
}

/// Whether the detection ingest opens the case, and no person.
fn is_opened_by_detection(create_by: &CreateBy) -> bool {
    let mark = create_by.misc_data_props.get(OPENED_BY_DETECTION_KEY);
    mark.and_then(Value::as_bool).unwrap_or(false)
}

/// The setup test's case, which nobody is told about and whose targets are never set
/// (`isSetupTestCase`).
fn is_setup_test_case(record: &PgRow) -> bool {
    truthy_text_of(record, "groupingKey")
        .is_some_and(crate::security_case_notifications::is_setup_test_grouping_key)
}

/// Metadata of a project's `SecurityCaseStatus` row (used when no PG pool is attached).
#[derive(Debug, Clone)]
struct StatusInfo {
    id: String,
    order: i64,
    is_new: bool,
    is_acknowledged: bool,
    is_contained: bool,
    is_closed: bool,
    is_archived: bool,
}

/// Metadata of a project's `SecurityCasePriority` row (used when no PG pool is attached).
#[derive(Debug, Clone)]
struct PriorityInfo {
    id: String,
    name: String,
    order: i64,
    is_medium: bool,
    is_archived: bool,
    acknowledge_within_minutes: Option<i64>,
    contain_within_minutes: Option<i64>,
}

async fn load_project_statuses(
    ctx: HookContext<'_>,
    project_id: &str,
) -> Result<Vec<StatusInfo>, DbError> {
    let status_table = table("SecurityCaseStatus")?;
    let query = object([("projectId", json!(project_id))]);
    let cols = select(&[
        "_id",
        "order",
        "isNewStatus",
        "isAcknowledgedStatus",
        "isContainedStatus",
        "isClosedStatus",
        "isArchived",
    ]);
    let mut sort = Map::new();
    sort.insert("order".to_string(), Value::String("ASC".to_string()));
    let rows = ctx
        .service
        .find_by(
            status_table,
            query,
            Some(&cols),
            Some(&sort),
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(id) = id_of(&row, "_id") else {
            continue;
        };
        out.push(StatusInfo {
            id,
            order: row.get("order").and_then(Value::as_i64).unwrap_or(0),
            is_new: row
                .get("isNewStatus")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            is_acknowledged: row
                .get("isAcknowledgedStatus")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            is_contained: row
                .get("isContainedStatus")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            is_closed: row
                .get("isClosedStatus")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            is_archived: row
                .get("isArchived")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        });
    }
    out.sort_by_key(|s| (s.order, s.id.clone()));
    Ok(out)
}

async fn load_project_priorities(
    ctx: HookContext<'_>,
    project_id: &str,
) -> Result<Vec<PriorityInfo>, DbError> {
    let priority_table = table("SecurityCasePriority")?;
    let query = object([("projectId", json!(project_id))]);
    let cols = select(&[
        "_id",
        "name",
        "order",
        "isMediumPriority",
        "isArchived",
        "acknowledgeWithinInMinutes",
        "containWithinInMinutes",
    ]);
    let mut sort = Map::new();
    sort.insert("order".to_string(), Value::String("ASC".to_string()));
    let rows = ctx
        .service
        .find_by(
            priority_table,
            query,
            Some(&cols),
            Some(&sort),
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(id) = id_of(&row, "_id") else {
            continue;
        };
        out.push(PriorityInfo {
            id,
            name: text_of(&row, "name").unwrap_or("Medium").to_string(),
            order: row.get("order").and_then(Value::as_i64).unwrap_or(0),
            is_medium: row
                .get("isMediumPriority")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            is_archived: row
                .get("isArchived")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            acknowledge_within_minutes: row
                .get("acknowledgeWithinInMinutes")
                .and_then(Value::as_i64),
            contain_within_minutes: row.get("containWithinInMinutes").and_then(Value::as_i64),
        });
    }
    out.sort_by_key(|p| (p.order, p.id.clone()));
    Ok(out)
}

fn pick_default_status(statuses: &[StatusInfo]) -> Option<&StatusInfo> {
    statuses
        .iter()
        .find(|s| !s.is_archived && s.is_new)
        .or_else(|| statuses.iter().find(|s| !s.is_archived && !s.is_closed))
        .or_else(|| statuses.first())
}

fn pick_default_priority(priorities: &[PriorityInfo]) -> Option<&PriorityInfo> {
    priorities
        .iter()
        .find(|p| !p.is_archived && p.is_medium)
        .or_else(|| {
            priorities
                .iter()
                .find(|p| !p.is_archived && p.name.eq_ignore_ascii_case("medium"))
        })
        .or_else(|| priorities.iter().find(|p| !p.is_archived))
        .or_else(|| priorities.first())
}

/// What a change stamps on its `SecurityCase` row, past the hooks (`SecurityCaseService.recordChanges`).
#[derive(Debug, Default)]
struct CaseStamps {
    verdict: Option<Option<String>>,
    acknowledged_at: Option<Option<DateTime<Utc>>>,
    contained_at: Option<Option<DateTime<Utc>>>,
    closed_at: Option<Option<DateTime<Utc>>>,
    closed_by_user_id: Option<Option<Uuid>>,
    next_step_check_at: Option<Option<DateTime<Utc>>>,
    ai_response_state: Option<Option<String>>,
    ai_next_look_at: Option<Option<DateTime<Utc>>>,
    ai_closed_at: Option<Option<DateTime<Utc>>>,
    targets: TargetWrite,
}

impl CaseStamps {
    fn is_empty(&self) -> bool {
        self.verdict.is_none()
            && self.acknowledged_at.is_none()
            && self.contained_at.is_none()
            && self.closed_at.is_none()
            && self.closed_by_user_id.is_none()
            && self.next_step_check_at.is_none()
            && self.ai_response_state.is_none()
            && self.ai_next_look_at.is_none()
            && self.ai_closed_at.is_none()
            && self.targets.is_empty()
    }
}

async fn write_case_stamps(
    connection: &mut PgConnection,
    case_id: Uuid,
    stamps: &CaseStamps,
) -> Result<(), sqlx::Error> {
    if stamps.is_empty() {
        return Ok(());
    }
    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(r#"UPDATE "SecurityCase" SET "#);
    let mut sep = qb.separated(", ");

    if let Some(ref v) = stamps.verdict {
        sep.push(r#""verdict" = "#).push_bind_unseparated(v.clone());
    }
    if let Some(v) = stamps.acknowledged_at {
        sep.push(r#""acknowledgedAt" = "#).push_bind_unseparated(v);
    }
    if let Some(v) = stamps.contained_at {
        sep.push(r#""containedAt" = "#).push_bind_unseparated(v);
    }
    if let Some(v) = stamps.closed_at {
        sep.push(r#""closedAt" = "#).push_bind_unseparated(v);
    }
    if let Some(v) = stamps.closed_by_user_id {
        sep.push(r#""closedByUserId" = "#).push_bind_unseparated(v);
    }
    if let Some(v) = stamps.next_step_check_at {
        sep.push(r#""nextStepCheckAt" = "#).push_bind_unseparated(v);
    }
    if let Some(ref v) = stamps.ai_response_state {
        sep.push(r#""aiResponseState" = "#)
            .push_bind_unseparated(v.clone());
    }
    if let Some(v) = stamps.ai_next_look_at {
        sep.push(r#""aiNextLookAt" = "#).push_bind_unseparated(v);
    }
    if let Some(v) = stamps.ai_closed_at {
        sep.push(r#""aiClosedAt" = "#).push_bind_unseparated(v);
    }
    if let Some(v) = stamps.targets.acknowledge_due_at {
        sep.push(r#""acknowledgeDueAt" = "#)
            .push_bind_unseparated(v);
    }
    if let Some(v) = stamps.targets.contain_due_at {
        sep.push(r#""containDueAt" = "#).push_bind_unseparated(v);
    }
    if let Some(v) = stamps.targets.acknowledge_warned_at {
        sep.push(r#""acknowledgeWarnedAt" = "#)
            .push_bind_unseparated(v);
    }
    if let Some(v) = stamps.targets.contain_warned_at {
        sep.push(r#""containWarnedAt" = "#).push_bind_unseparated(v);
    }
    if let Some(v) = stamps.targets.contain_missed_at {
        sep.push(r#""containMissedAt" = "#).push_bind_unseparated(v);
    }
    if let Some(v) = stamps.targets.next_due_at {
        sep.push(r#""nextDueAt" = "#).push_bind_unseparated(v);
    }
    if let Some(v) = stamps.targets.next_target_check_at {
        sep.push(r#""nextTargetCheckAt" = "#)
            .push_bind_unseparated(v);
    }

    qb.push(r#" WHERE "_id" = "#).push_bind(case_id);
    qb.build().execute(connection).await?;
    Ok(())
}

/// Marks OneUptime AI's latest `CloseCase` action on `case_id` as undone when a person reopens
/// the case (`SecurityCaseResponseEvents.closeWasReopened`). Never fails the caller.
async fn record_ai_close_reopened(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    user_id: Option<Uuid>,
    now: DateTime<Utc>,
) {
    let latest_id: Option<Uuid> = match sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "SecurityCaseAiAction"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "kind" = 'CloseCase'
             AND "status" = 'Done'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(case_id)
    .fetch_optional(pool)
    .await
    {
        Ok(id) => id,
        Err(error) => {
            tracing::error!(
                %error,
                "SecurityCaseResponseEvents: could not look up AI close action for case {case_id}"
            );
            return;
        }
    };
    let Some(action_id) = latest_id else {
        return;
    };
    if let Err(error) = sqlx::query(
        r#"UPDATE "SecurityCaseAiAction"
           SET "status" = 'Undone',
               "reason" = 'UndoneByPerson',
               "undoneAt" = $1,
               "undoneByUserId" = $2
           WHERE "_id" = $3"#,
    )
    .bind(now)
    .bind(user_id)
    .bind(action_id)
    .execute(pool)
    .await
    {
        tracing::error!(
            %error,
            "SecurityCaseResponseEvents: could not record that case {case_id}, which OneUptime AI closed, was reopened"
        );
    }
}

fn moments_of(row: &PgRow) -> TargetMoments {
    let dt = |col: &str| row.get(col).and_then(date_of);
    TargetMoments {
        created_at: dt("createdAt"),
        acknowledged_at: dt("acknowledgedAt"),
        contained_at: dt("containedAt"),
        closed_at: dt("closedAt"),
        acknowledge_due_at: dt("acknowledgeDueAt"),
        contain_due_at: dt("containDueAt"),
        acknowledge_warned_at: dt("acknowledgeWarnedAt"),
        acknowledge_missed_at: dt("acknowledgeMissedAt"),
        contain_warned_at: dt("containWarnedAt"),
        contain_missed_at: dt("containMissedAt"),
    }
}

fn parse_uuid(value: Option<&str>) -> Option<Uuid> {
    value.and_then(|s| Uuid::parse_str(s.trim()).ok())
}

async fn resolve_user_name(service: &PgService, user_id: &str, project_id: &str) -> String {
    user_text(service, user_id, Some(project_id))
        .await
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "a user".to_string())
}

async fn resolve_team_name(service: &PgService, team_id: &str) -> String {
    team_name(service, team_id)
        .await
        .ok()
        .flatten()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "a team".to_string())
}

/// What an update asks of the cases it writes, and who asks.
#[derive(Debug)]
struct CaseUpdate {
    new_status_id: Option<String>,
    new_priority_id: Option<String>,
    new_assignee_id: Option<Option<String>>,
    new_team_id: Option<Option<String>>,
    requested_verdict: Option<String>,
    closing_note: Option<String>,
    /// `props.user_id` of the update, matching Node's `onUpdate.updateBy.props.userId`.
    actor_user_id: Option<String>,
    playbook_name: Option<String>,
    by_oneuptime_ai: bool,
    by_step_checks: bool,
}

/// The name of a status or a priority a case had or has, as its timeline says it.
fn name_on_timeline(row: Option<&StateRow>) -> &str {
    row.map(|row| row.name.as_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("an earlier one")
}

impl CaseUpdate {
    fn actor(&self) -> Option<&str> {
        self.actor_user_id.as_deref().filter(|id| !id.is_empty())
    }

    fn ai_name(&self) -> Option<&'static str> {
        self.by_oneuptime_ai.then_some("OneUptime AI")
    }

    /// The status it gives the case `row`, when that is another one than the case has.
    fn new_status_of(&self, row: &PgRow) -> Option<&str> {
        let new_id = self.new_status_id.as_deref();
        new_id.filter(|_| is_another(new_id, row, "securityCaseStatusId"))
    }

    /// The priority it gives the case `row`, when that is another one than the case has.
    fn new_priority_of(&self, row: &PgRow) -> Option<&str> {
        let new_id = self.new_priority_id.as_deref();
        new_id.filter(|_| is_another(new_id, row, "securityCasePriorityId"))
    }

    /// Whether it changes the person the case `row` is assigned to.
    fn changes_assignee_of(&self, row: &PgRow) -> bool {
        let new = self.new_assignee_id.as_ref();
        new.is_some_and(|new| is_another(new.as_deref(), row, "assignedToUserId"))
    }

    /// What it changes of the case `row` at `at`, with the case's project's `values`.
    fn change_of(&self, row: &PgRow, values: Option<&CaseValues>, at: DateTime<Utc>) -> CaseChange {
        let mut change = CaseChange::default();
        if let Some(new_status_id) = self.new_status_of(row) {
            self.change_status(row, new_status_id, values, at, &mut change);
        }
        let old_priority_id = id_of(row, "securityCasePriorityId");
        let new_priority_id = self.new_priority_of(row);
        if let (Some(new_id), Some(values)) = (new_priority_id, values) {
            change.priority_rose = values.is_more_urgent(
                parse_uuid(Some(new_id)),
                parse_uuid(old_priority_id.as_deref()),
            );
        }
        let is_given_to_a_person = self.changes_assignee_of(row)
            && self.new_assignee_id.as_ref().is_some_and(Option::is_some);
        if is_given_to_a_person && row.get("acknowledgedAt").and_then(date_of).is_none() {
            change.stamps.acknowledged_at = Some(Some(at));
        }

        // The response targets (`getTargetChanges`).
        if let Some(values) = values {
            let priority_id = self
                .new_priority_id
                .as_deref()
                .or(old_priority_id.as_deref());
            let priority_targets = values.priority(parse_uuid(priority_id)).map_or_else(
                PriorityTargets::default,
                |p| PriorityTargets {
                    acknowledge_within_in_minutes: p.acknowledge_within_in_minutes,
                    contain_within_in_minutes: p.contain_within_in_minutes,
                },
            );
            change.stamps.targets = target_changes_after_update(
                &moments_of(row),
                row.get("nextDueAt").and_then(date_of),
                row.get("nextTargetCheckAt").and_then(date_of),
                change.stamps.acknowledged_at,
                change.stamps.contained_at,
                change.stamps.closed_at,
                new_priority_id.is_some().then_some(change.priority_rose),
                &priority_targets,
                is_setup_test_case(row),
                at,
            );
        }
        change
    }

    /// What the status `new_status_id` changes of the case `row`: its stamps, and the line that
    /// tells of it.
    fn change_status(
        &self,
        row: &PgRow,
        new_status_id: &str,
        values: Option<&CaseValues>,
        at: DateTime<Utc>,
        change: &mut CaseChange,
    ) {
        let old_status = parse_uuid(id_of(row, "securityCaseStatusId").as_deref());
        let new_status = parse_uuid(Some(new_status_id));
        let old_verdict = text_of(row, "verdict").map(str::to_string);
        let requested_verdict = self
            .requested_verdict
            .clone()
            .filter(|verdict| is_valid_verdict(verdict));
        let moves = values
            .map(|values| values.status_change(old_status, new_status))
            .unwrap_or_default();
        let is_closed_now = values.is_some_and(|values| values.is_closed(new_status));
        let stamps = &mut change.stamps;
        let mut verdict_for_line: Option<String> = None;

        if moves.closes {
            let verdict = requested_verdict
                .or(old_verdict)
                .unwrap_or_else(|| "Undetermined".to_string());
            stamps.verdict = Some(Some(verdict.clone()));
            stamps.closed_at = Some(Some(at));
            stamps.closed_by_user_id = Some(parse_uuid(self.actor()));
            stamps.next_step_check_at = Some(None);
            if truthy_text_of(row, "aiResponseState").is_some() {
                stamps.ai_response_state = Some(Some("Finished".to_string()));
            }
            stamps.ai_next_look_at = Some(None);
            if self.by_oneuptime_ai {
                stamps.ai_closed_at = Some(Some(at));
            }
            verdict_for_line = Some(verdict);
        } else if moves.reopens {
            stamps.verdict = Some(None);
            stamps.closed_at = Some(None);
            stamps.closed_by_user_id = Some(None);
            if row.get("aiClosedAt").and_then(date_of).is_some() {
                stamps.ai_closed_at = Some(None);
                change.reopens_what_ai_closed = true;
            }
            if !is_setup_test_case(row) {
                stamps.next_step_check_at = Some(Some(at));
            }
        } else if is_closed_now {
            verdict_for_line = requested_verdict.or(old_verdict);
        }

        if moves.acknowledges && row.get("acknowledgedAt").and_then(date_of).is_none() {
            stamps.acknowledged_at = Some(Some(at));
        }
        if moves.contains && row.get("containedAt").and_then(date_of).is_none() {
            stamps.contained_at = Some(Some(at));
        }

        change.closes = moves.closes;
        change.status_line = Some(StatusLine {
            id: Uuid::now_v7(),
            markdown: status_changed(
                name_on_timeline(values.and_then(|values| values.status(old_status))),
                name_on_timeline(values.and_then(|values| values.status(new_status))),
                verdict_for_line.as_deref(),
                Some(moves.reopens),
                self.playbook_name.as_deref(),
                self.ai_name(),
                self.by_step_checks && moves.contains,
            ),
            closing_note: self
                .closing_note
                .clone()
                .filter(|note| moves.closes && !note.is_empty()),
            color: if is_closed_now { GREEN_500 } else { PURPLE_500 },
        });
    }
}

/// The line on a case's timeline about its new status.
#[derive(Debug)]
struct StatusLine {
    id: Uuid,
    markdown: String,
    /// What whoever closed the case wrote about it.
    closing_note: Option<String>,
    color: &'static str,
}

/// What an update changes of one case, worked out before it is saved.
#[derive(Debug, Default)]
struct CaseChange {
    stamps: CaseStamps,
    status_line: Option<StatusLine>,
    closes: bool,
    reopens_what_ai_closed: bool,
    priority_rose: bool,
}

/// What an update writes of its cases' changes in the transaction that changes them: once a case
/// is closed it has its closing date, and its timeline the note, whatever happens next.
#[derive(Debug)]
struct CaseChanges {
    by_case: HashMap<Uuid, CaseChange>,
    actor: Option<Uuid>,
    at: DateTime<Utc>,
}

#[async_trait]
impl WritesWithRecord for CaseChanges {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "projectId"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let id = |column| parse_uuid(id_of(after, column).as_deref());
        let (Some(case_id), Some(project_id)) = (id("_id"), id("projectId")) else {
            return Ok(());
        };
        let Some(change) = self.by_case.get(&case_id) else {
            return Ok(());
        };
        let failed = |error: sqlx::Error| {
            DbError::Database(format!("What changes with a security case: {error}"))
        };
        write_case_stamps(connection, case_id, &change.stamps)
            .await
            .map_err(failed)?;
        let Some(line) = &change.status_line else {
            return Ok(());
        };
        sqlx::query(
            r#"INSERT INTO "SecurityCaseFeed" (
                   "_id", "version", "projectId", "securityCaseId", "feedInfoInMarkdown",
                   "moreInformationInMarkdown", "securityCaseFeedEventType", "displayColor",
                   "userId", "postedAt", "createdByActorType"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'System')"#,
        )
        .bind(line.id)
        .bind(project_id)
        .bind(case_id)
        .bind(&line.markdown)
        .bind(&line.closing_note)
        .bind(EVENT_STATUS_CHANGED)
        .bind(line.color)
        .bind(self.actor)
        .bind(self.at)
        .execute(connection)
        .await
        .map_err(failed)?;
        Ok(())
    }
}

/// Carried across `on_before_update` -> `on_update_success`.
#[derive(Debug)]
struct CaseUpdateCarry {
    prior_rows: Vec<PgRow>,
    update: CaseUpdate,
    values: HashMap<Uuid, CaseValues>,
    changes: Arc<CaseChanges>,
}

struct CaseChangeContext<'a> {
    service: &'a PgService,
    row: &'a PgRow,
    project_id: &'a str,
    case_id: &'a str,
    update: &'a CaseUpdate,
}

/// Model hooks for `SecurityCase` (`SecurityCaseService.ts`).
#[derive(Debug, Clone)]
pub struct SecurityCaseHooks {
    deps: SecurityDataHookDeps,
}

impl SecurityCaseHooks {
    /// Builds `SecurityCaseHooks` using `deps`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }

    /// Atomically increments `Project.securityCaseCounter` (never below
    /// `Project.securityCaseNumbersStartAt`) and formats `caseNumberWithPrefix`.
    async fn allocate_case_number(&self, project_id: &str) -> Result<(i64, String), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok((1, "#1".to_string()));
        };
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DbError::BadData("Invalid projectId.".to_string()))?;
        let row: Option<(Option<i64>, Option<String>)> = sqlx::query_as(
            r#"UPDATE "Project"
               SET "securityCaseCounter" = GREATEST(
                   COALESCE("securityCaseCounter", 0) + 1,
                   COALESCE("securityCaseNumbersStartAt", 0)
               )
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               RETURNING "securityCaseCounter"::bigint, "securityCaseNumberPrefix""#,
        )
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(format!("Failed to allocate security case number: {e}")))?;

        match row {
            Some((counter, prefix)) => {
                let c = counter.unwrap_or(1);
                let formatted = format_case_number_with_prefix(prefix.as_deref(), c);
                Ok((c, formatted))
            }
            None => Err(DbError::BadData(format!(
                "OneUptime could not read the next number (securityCaseCounter) of project {project_id}, so none was taken. Try again."
            ))),
        }
    }

    /// The statuses and priorities of the projects that `rows` are of. Without them nothing is
    /// saved: a case would be closed without a closing date, and its alerts would stay open.
    async fn values_of(&self, rows: &[PgRow]) -> Result<HashMap<Uuid, CaseValues>, DbError> {
        let mut values = HashMap::new();
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(values);
        };
        let projects: BTreeSet<Uuid> = rows
            .iter()
            .filter_map(|row| parse_uuid(id_of(row, "projectId").as_deref()))
            .collect();
        for project_id in projects {
            let read = CaseValues::read(pool, project_id).await.map_err(|error| {
                tracing::error!(
                    %error,
                    "SecurityCaseService: could not read case values of project {project_id}"
                );
                DbError::ServiceUnavailable(CASES_NOT_CHANGED.to_string())
            })?;
            values.insert(project_id, read);
        }
        Ok(values)
    }

    async fn record_assignee_change(
        &self,
        ctx: &CaseChangeContext<'_>,
        user_changed: bool,
        team_changed: bool,
    ) {
        let CaseChangeContext {
            service,
            row,
            project_id,
            case_id,
            update,
        } = *ctx;
        let actor = update.actor();
        let playbook_name = update.playbook_name.as_deref();
        let effective_user = if user_changed {
            update.new_assignee_id.clone().flatten()
        } else {
            id_of(row, "assignedToUserId")
        };
        let effective_team = if team_changed {
            update.new_team_id.clone().flatten()
        } else {
            id_of(row, "assignedToTeamId")
        };

        let resolved_user = match effective_user.as_deref() {
            Some(uid) => Some(resolve_user_name(service, uid, project_id).await),
            None => None,
        };
        let resolved_team = match effective_team.as_deref() {
            Some(tid) => Some(resolve_team_name(service, tid).await),
            None => None,
        };
        let md = assignee_changed(
            resolved_user.as_deref(),
            resolved_team.as_deref(),
            playbook_name,
        );
        create_security_case_feed_item(
            service,
            &SecurityCaseFeedItem {
                project_id,
                security_case_id: case_id,
                feed_info_in_markdown: &md,
                event_type: EVENT_ASSIGNEE_CHANGED,
                more_information_in_markdown: None,
                display_color: Some(GRAY_500),
                user_id: actor,
                posted_at: None,
            },
        )
        .await;
    }

    /// Records what follows one case's `change` once it is saved: that its line is there, AI's
    /// close undone, the lines about its priority and its assignee, and the reaction of an AI hold
    /// (`SecurityCaseService.recordChanges`).
    async fn record_case_changes(
        &self,
        ctx: &CaseChangeContext<'_>,
        change: &CaseChange,
        values: Option<&CaseValues>,
    ) {
        let CaseChangeContext {
            service,
            row,
            project_id,
            case_id,
            update,
        } = *ctx;
        let current_now = now();
        let actor_str = update.actor();
        let actor_uuid = parse_uuid(actor_str);
        let playbook_name = update.playbook_name.as_deref();
        let records = (
            self.deps.postgres.as_ref(),
            parse_uuid(Some(project_id)),
            parse_uuid(Some(case_id)),
        );

        if let Some(line) = &change.status_line {
            service
                .announce_insert("SecurityCaseFeed", &[line.id])
                .await;
        }
        if let ((Some(pool), Some(p), Some(c)), true) = (records, change.reopens_what_ai_closed) {
            record_ai_close_reopened(pool, p, c, actor_uuid, current_now).await;
        }

        if let Some(new_priority_id) = update.new_priority_of(row) {
            let priority = |id: Option<&str>| values.and_then(|v| v.priority(parse_uuid(id)));
            let old_priority_id = id_of(row, "securityCasePriorityId");
            let md = priority_changed(
                name_on_timeline(priority(old_priority_id.as_deref())),
                name_on_timeline(priority(Some(new_priority_id))),
                playbook_name,
                update.ai_name(),
            );
            create_security_case_feed_item(
                service,
                &SecurityCaseFeedItem {
                    project_id,
                    security_case_id: case_id,
                    feed_info_in_markdown: &md,
                    event_type: EVENT_PRIORITY_CHANGED,
                    more_information_in_markdown: None,
                    display_color: Some(ORANGE_500),
                    user_id: actor_str,
                    posted_at: None,
                },
            )
            .await;
        }

        let user_changed = update.changes_assignee_of(row);
        let team_changed = update
            .new_team_id
            .as_ref()
            .is_some_and(|new| is_another(new.as_deref(), row, "assignedToTeamId"));
        if user_changed || team_changed {
            self.record_assignee_change(ctx, user_changed, team_changed)
                .await;
        }

        if truthy_text_of(row, "aiHoldOutcome") == Some(AiHoldOutcome::Holding.as_str()) {
            if let (Some(pool), Some(p), Some(c)) = records {
                let is_persons_change = actor_uuid.is_some()
                    && playbook_name.is_none()
                    && !update.by_oneuptime_ai
                    && !update.by_step_checks;
                security_case_ai_hold::on_case_changed(
                    pool,
                    service,
                    p,
                    c,
                    is_persons_change.then_some(actor_uuid).flatten(),
                    user_changed && update.new_assignee_id.as_ref().is_some_and(Option::is_some),
                    change.status_line.is_some(),
                    change.priority_rose,
                    current_now,
                )
                .await;
            }
        }
    }
}

#[async_trait]
impl ModelHooks for SecurityCaseHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        create_by.misc_data_props.remove(CREATE_STAMPS_KEY);
        let project_id = id_of(&create_by.data, "projectId")
            .or_else(|| create_by.props.normalized_tenant_id())
            .ok_or_else(|| DbError::BadData("A case needs a project.".to_string()))?;
        create_by
            .data
            .entry("projectId".to_string())
            .or_insert_with(|| json!(project_id));

        if is_falsy(create_by.data.get("title")) {
            return Err(DbError::BadData(CASE_TITLE_REQUIRED.to_string()));
        }
        normalize_case_write(&mut create_by.data)?;

        if let Some(uid) =
            relation_id::read_consistent(&create_by.data, &ASSIGNEE_KEYS, "Assignee")?
        {
            create_by
                .data
                .insert("assignedToUserId".to_string(), json!(uid));
            create_by.data.remove("assignedToUser");
        }
        if let Some(tid) =
            relation_id::read_consistent(&create_by.data, &ASSIGNED_TEAM_KEYS, "Team")?
        {
            create_by
                .data
                .insert("assignedToTeamId".to_string(), json!(tid));
            create_by.data.remove("assignedToTeam");
        }

        let requested_status =
            relation_id::read_consistent(&create_by.data, &STATUS_KEYS, "Status")?;
        let requested_priority =
            relation_id::read_consistent(&create_by.data, &PRIORITY_KEYS, "Priority")?;

        let (status_id, priority_id, status_change, priority_targets) = if let (
            Some(pool),
            Some(project_uuid),
        ) =
            (self.deps.postgres.as_ref(), parse_uuid(Some(&project_id)))
        {
            let values = CaseValues::read(pool, project_uuid)
                .await
                .map_err(DbError::Database)?;
            let status_id = match requested_status {
                    Some(id) => id,
                    None => values
                        .new_status()
                        .map(|id| id.to_string())
                        .ok_or_else(|| {
                            DbError::BadData(
                                "This project has no case status to open a case at. Add one under Security Events > Settings.".to_string(),
                            )
                        })?,
                };
            let priority_id = match requested_priority {
                    Some(id) => id,
                    None => values
                        .priority_for_severity("Medium")
                        .or_else(|| values.highest_priority().map(|p| p.id))
                        .map(|id| id.to_string())
                        .ok_or_else(|| {
                            DbError::BadData(
                                "This project has no case priority to open a case at. Add one under Security Events > Settings.".to_string(),
                            )
                        })?,
                };
            let change = values.created_status_change(parse_uuid(Some(&status_id)));
            let p_targets = values.priority(parse_uuid(Some(&priority_id))).map_or_else(
                PriorityTargets::default,
                |p| PriorityTargets {
                    acknowledge_within_in_minutes: p.acknowledge_within_in_minutes,
                    contain_within_in_minutes: p.contain_within_in_minutes,
                },
            );
            (status_id, priority_id, change, p_targets)
        } else {
            let statuses = load_project_statuses(ctx, &project_id).await?;
            let priorities = load_project_priorities(ctx, &project_id).await?;
            let status_id = match requested_status {
                    Some(id) => id,
                    None => pick_default_status(&statuses)
                        .map(|s| s.id.clone())
                        .ok_or_else(|| {
                            DbError::BadData(
                                "This project has no case status to open a case at. Add one under Security Events > Settings.".to_string(),
                            )
                        })?,
                };
            let priority_id = match requested_priority {
                    Some(id) => id,
                    None => pick_default_priority(&priorities)
                        .map(|p| p.id.clone())
                        .ok_or_else(|| {
                            DbError::BadData(
                                "This project has no case priority to open a case at. Add one under Security Events > Settings.".to_string(),
                            )
                        })?,
                };
            let s_info = statuses.iter().find(|s| s.id == status_id);
            let change = StatusChange {
                acknowledges: s_info
                    .is_some_and(|s| s.is_acknowledged || s.is_contained || s.is_closed),
                contains: s_info.is_some_and(|s| s.is_contained && !s.is_closed),
                closes: s_info.is_some_and(|s| s.is_closed),
                reopens: false,
            };
            let p_info = priorities.iter().find(|p| p.id == priority_id);
            let p_targets = PriorityTargets {
                acknowledge_within_in_minutes: p_info.and_then(|p| p.acknowledge_within_minutes),
                contain_within_in_minutes: p_info.and_then(|p| p.contain_within_minutes),
            };
            (status_id, priority_id, change, p_targets)
        };

        create_by
            .data
            .insert("securityCaseStatusId".to_string(), json!(status_id));
        create_by.data.remove("securityCaseStatus");
        create_by
            .data
            .insert("securityCasePriorityId".to_string(), json!(priority_id));
        create_by.data.remove("securityCasePriority");

        if truthy_text_of(&create_by.data, "source").is_none() && !create_by.props.is_root {
            create_by.data.insert("source".to_string(), json!("Manual"));
        }

        let current_now = now();
        let is_acked =
            status_change.acknowledges || id_of(&create_by.data, "assignedToUserId").is_some();
        let ack_at = is_acked.then_some(current_now);
        let contain_at = status_change.contains.then_some(current_now);
        let close_at = status_change.closes.then_some(current_now);

        let mut create_stamps = Map::new();
        if let Some(at) = ack_at {
            if !create_by.data.contains_key("acknowledgedAt") {
                create_stamps.insert("acknowledgedAt".to_string(), json!(date_text(at)));
            }
        }
        if let Some(at) = contain_at {
            if !create_by.data.contains_key("containedAt") {
                create_stamps.insert("containedAt".to_string(), json!(date_text(at)));
            }
        }
        if let Some(at) = close_at {
            if !create_by.data.contains_key("closedAt") {
                create_stamps.insert("closedAt".to_string(), json!(date_text(at)));
            }
            if !create_by
                .data
                .get("verdict")
                .and_then(Value::as_str)
                .is_some_and(is_valid_verdict)
            {
                create_stamps.insert("verdict".to_string(), json!("Undetermined"));
            }
            if let Some(uid) = create_by.props.user_id.as_deref().filter(|u| !u.is_empty()) {
                if !create_by.data.contains_key("closedByUserId") {
                    create_stamps.insert("closedByUserId".to_string(), json!(uid));
                }
            }
        } else {
            create_by.data.remove("verdict");
        }

        if !is_setup_test_case(&create_by.data) {
            let (ack_due, contain_due) = due_times_for_new_case(
                &priority_targets,
                current_now,
                ack_at,
                contain_at,
                close_at,
            );
            let moments = TargetMoments {
                created_at: Some(current_now),
                acknowledged_at: ack_at,
                contained_at: contain_at,
                closed_at: close_at,
                acknowledge_due_at: ack_due,
                contain_due_at: contain_due,
                ..TargetMoments::default()
            };
            let (next_due, next_check) = target_bookkeeping(&moments, &priority_targets);
            if let Some(at) = ack_due {
                create_stamps.insert("acknowledgeDueAt".to_string(), json!(date_text(at)));
            }
            if let Some(at) = contain_due {
                create_stamps.insert("containDueAt".to_string(), json!(date_text(at)));
            }
            if let Some(at) = next_due {
                create_stamps.insert("nextDueAt".to_string(), json!(date_text(at)));
            }
            if let Some(at) = next_check {
                create_stamps.insert("nextTargetCheckAt".to_string(), json!(date_text(at)));
            }
            if !status_change.closes {
                create_stamps.insert("nextStepCheckAt".to_string(), json!(date_text(current_now)));
            }
        }

        if !create_stamps.is_empty() {
            create_by
                .misc_data_props
                .insert(CREATE_STAMPS_KEY.to_string(), Value::Object(create_stamps));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if let Some(Value::Object(stamps)) = on_create
            .create_by
            .misc_data_props
            .remove(CREATE_STAMPS_KEY)
        {
            on_create.create_by.data.extend(stamps);
        }
        if let Some(project_id) = id_of(&on_create.create_by.data, "projectId") {
            let (counter, formatted) = self.allocate_case_number(&project_id).await?;
            on_create
                .create_by
                .data
                .insert("caseNumber".to_string(), json!(counter));
            on_create
                .create_by
                .data
                .insert("caseNumberWithPrefix".to_string(), json!(formatted));
        }
        on_create
            .create_by
            .data
            .entry("detectionCount".to_string())
            .or_insert_with(|| json!(0));
        let notices = CaseNotices {
            actor: on_create.create_by.props.user_id.clone(),
            ..CaseNotices::default()
        };
        on_create.create_by.writes.push(Arc::new(notices));
        // One that a detection opens is written with what the detection starts.
        let is_by_hand = !is_opened_by_detection(&on_create.create_by);
        if is_by_hand && !is_setup_test_case(&on_create.create_by.data) {
            let writes = &mut on_create.create_by.writes;
            writes.push(Arc::new(CaseOpenedByHand));
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(project_id) =
            id_of(&created, "projectId").or_else(|| id_of(&on_create.create_by.data, "projectId"))
        else {
            return Ok(created);
        };
        let Some(case_id) = id_of(&created, "_id") else {
            return Ok(created);
        };
        let opened_by_detection = is_opened_by_detection(&on_create.create_by);

        if !is_setup_test_case(&created) {
            if let (Some(pool), Some(p), Some(c)) = (
                self.deps.postgres.as_ref(),
                parse_uuid(Some(&project_id)),
                parse_uuid(Some(&case_id)),
            ) {
                security_case_ai_hold::on_case_opened(
                    pool,
                    ctx.service,
                    p,
                    c,
                    opened_by_detection,
                    now(),
                )
                .await;
            }
        }

        if opened_by_detection {
            return Ok(created);
        }

        let opened_line = case_opened_by_person();
        create_security_case_feed_item(
            ctx.service,
            &SecurityCaseFeedItem {
                project_id: &project_id,
                security_case_id: &case_id,
                feed_info_in_markdown: &opened_line,
                event_type: EVENT_CASE_OPENED,
                more_information_in_markdown: None,
                display_color: Some(BLUE_500),
                user_id: on_create
                    .create_by
                    .props
                    .user_id
                    .as_deref()
                    .filter(|u| !u.is_empty()),
                posted_at: None,
            },
        )
        .await;

        let case = parse_uuid(Some(&case_id));
        if let Some((pool, case)) = self.deps.postgres.as_ref().zip(case) {
            let_go(pool, case).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        normalize_case_write(&mut update_by.data)?;
        let new_status_id = relation_id::read_consistent(&update_by.data, &STATUS_KEYS, "Status")?;
        if let Some(ref sid) = new_status_id {
            update_by
                .data
                .insert("securityCaseStatusId".to_string(), json!(sid));
            update_by.data.remove("securityCaseStatus");
        }
        let new_priority_id =
            relation_id::read_consistent(&update_by.data, &PRIORITY_KEYS, "Priority")?;
        if let Some(ref pid) = new_priority_id {
            update_by
                .data
                .insert("securityCasePriorityId".to_string(), json!(pid));
            update_by.data.remove("securityCasePriority");
        }
        let assignee_written = update_by.data.contains_key("assignedToUserId")
            || update_by.data.contains_key("assignedToUser");
        let new_assignee_id = if assignee_written {
            let uid = relation_id::read_consistent(&update_by.data, &ASSIGNEE_KEYS, "Assignee")?;
            update_by.data.insert(
                "assignedToUserId".to_string(),
                uid.as_ref().map_or(Value::Null, |u| json!(u)),
            );
            update_by.data.remove("assignedToUser");
            Some(uid)
        } else {
            None
        };
        let team_written = update_by.data.contains_key("assignedToTeamId")
            || update_by.data.contains_key("assignedToTeam");
        let new_team_id = if team_written {
            let tid = relation_id::read_consistent(&update_by.data, &ASSIGNED_TEAM_KEYS, "Team")?;
            update_by.data.insert(
                "assignedToTeamId".to_string(),
                tid.as_ref().map_or(Value::Null, |t| json!(t)),
            );
            update_by.data.remove("assignedToTeam");
            Some(tid)
        } else {
            None
        };

        if new_status_id.is_none()
            && new_priority_id.is_none()
            && new_assignee_id.is_none()
            && new_team_id.is_none()
        {
            return Ok(OnUpdate::new(update_by));
        }

        let sel = select(&[
            "_id",
            "projectId",
            "groupingKey",
            "createdAt",
            "securityCaseStatusId",
            "securityCasePriorityId",
            "verdict",
            "assignedToUserId",
            "assignedToTeamId",
            "acknowledgedAt",
            "containedAt",
            "closedAt",
            "acknowledgeDueAt",
            "containDueAt",
            "acknowledgeWarnedAt",
            "acknowledgeMissedAt",
            "containWarnedAt",
            "containMissedAt",
            "nextDueAt",
            "nextTargetCheckAt",
            "aiResponseState",
            "aiClosedAt",
            "aiHoldOutcome",
        ]);
        let prior_rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
            .await?;

        if prior_rows.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let values = self.values_of(&prior_rows).await?;

        let requested_verdict = update_by
            .data
            .get("verdict")
            .and_then(Value::as_str)
            .map(str::to_string);
        let closing_note = update_by
            .data
            .get("closingNote")
            .and_then(Value::as_str)
            .map(str::to_string);
        let props = &update_by.misc_data_props;
        let is_set = |key: &str| props.get(key).and_then(Value::as_bool).unwrap_or(false);
        let update = CaseUpdate {
            new_status_id,
            new_priority_id,
            new_assignee_id,
            new_team_id,
            requested_verdict,
            closing_note,
            actor_user_id: update_by.props.user_id.clone(),
            playbook_name: truthy_text_of(props, PLAYBOOK_NAME_KEY).map(str::to_string),
            by_oneuptime_ai: is_set(AI_ACTOR_KEY),
            by_step_checks: is_set(CONTAINED_BY_CHECKS_KEY),
        };

        let at = now();
        let mut by_case = HashMap::new();
        for row in &prior_rows {
            let (Some(project_id), Some(case_id)) = (id_of(row, "projectId"), id_of(row, "_id"))
            else {
                continue;
            };
            let (Some(project), Some(case)) =
                (parse_uuid(Some(&project_id)), parse_uuid(Some(&case_id)))
            else {
                continue;
            };
            let change = update.change_of(row, values.get(&project), at);
            if change.closes {
                let job = case_closed_job(&project_id, &case_id);
                update_by.jobs.insert(case, job);
            }
            by_case.insert(case, change);
        }
        let risen = by_case.iter().filter(|(_, change)| change.priority_rose);
        let notices = CaseNotices {
            actor: update.actor_user_id.clone(),
            playbook_name: update.playbook_name.clone(),
            risen: risen.map(|(case, _)| *case).collect(),
        };
        update_by.writes.push(Arc::new(notices));
        let changes = Arc::new(CaseChanges {
            by_case,
            actor: parse_uuid(update.actor()),
            at,
        });
        update_by.writes.push(Arc::<CaseChanges>::clone(&changes));

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(CaseUpdateCarry {
                prior_rows,
                update,
                values,
                changes,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<CaseUpdateCarry>() else {
            return Ok(());
        };
        for row in &carry.prior_rows {
            let (Some(project_id), Some(case_id)) = (id_of(row, "projectId"), id_of(row, "_id"))
            else {
                continue;
            };
            let change = parse_uuid(Some(&case_id))
                .filter(|case| updated_ids.contains(case))
                .and_then(|case| carry.changes.by_case.get(&case));
            let Some(change) = change else {
                continue;
            };
            let values = parse_uuid(Some(&project_id)).and_then(|id| carry.values.get(&id));
            self.record_case_changes(
                &CaseChangeContext {
                    service: ctx.service,
                    row,
                    project_id: &project_id,
                    case_id: &case_id,
                    update: &carry.update,
                },
                change,
                values,
            )
            .await;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn security_case_number_respects_start_at_and_refuses_missing_project() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (
                   "_id", "version", "name", "slug",
                   "securityCaseCounter", "securityCaseNumbersStartAt", "securityCaseNumberPrefix"
               ) VALUES ($1, 1, 'Acme', 'acme-sec-case', 0, 1000, 'SEC-')"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;

        let hooks = SecurityCaseHooks::new(SecurityDataHookDeps {
            postgres: Some(pool.clone()),
            ..SecurityDataHookDeps::default()
        });
        let pid = project_id.to_string();

        assert_eq!(
            hooks.allocate_case_number(&pid).await?,
            (1000, "SEC-1000".to_string())
        );
        assert_eq!(
            hooks.allocate_case_number(&pid).await?,
            (1001, "SEC-1001".to_string())
        );

        // Raising securityCaseNumbersStartAt jumps to the new floor.
        sqlx::query(r#"UPDATE "Project" SET "securityCaseNumbersStartAt" = 5000 WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await?;
        assert_eq!(
            hooks.allocate_case_number(&pid).await?,
            (5000, "SEC-5000".to_string())
        );
        assert_eq!(
            hooks.allocate_case_number(&pid).await?,
            (5001, "SEC-5001".to_string())
        );

        // Soft-deleted or missing project is refused instead of returning #1.
        let missing = Uuid::new_v4().to_string();
        assert!(matches!(
            hooks.allocate_case_number(&missing).await,
            Err(DbError::BadData(_))
        ));
        sqlx::query(r#"UPDATE "Project" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await?;
        assert!(matches!(
            hooks.allocate_case_number(&pid).await,
            Err(DbError::BadData(_))
        ));

        Ok(())
    }
}
