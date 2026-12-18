//! `SecurityCase` model hooks (`SecurityCaseService.ts` parity, `#14475`):
//! - `on_before_create`: defaults `securityCaseStatusId` (project's New status),
//!   `securityCasePriorityId` (project's Medium/default priority), `source` (`Manual`),
//!   stamps `acknowledgedAt` / `containedAt` / `closedAt` / `closedByUserId` / `verdict`
//!   when opened in those stages, calculates SLA targets (`acknowledgeDueAt`, `containDueAt`,
//!   `nextDueAt`, `nextTargetCheckAt`, `nextStepCheckAt`), and atomically allocates
//!   `caseNumber` and `caseNumberWithPrefix` via `Project.securityCaseCounter`.
//! - `on_create_success`: queues the notices of a new case - to the people whose chosen
//!   priority it reaches, and to whoever it was opened assigned to
//!   (`security_case_notifications`) - writes the initial `SecurityCaseFeed` timeline entry and
//!   launches matching enabled `SecurityPlaybook`s (`trigger = 'Case Opened'`).
//! - `on_before_update` / `on_update_success`: tracks status, priority, assignee and team
//!   changes, stamping `acknowledgedAt`, `containedAt`, `closedAt`, `closedByUserId`,
//!   updating SLA target due times, writing `SecurityCaseFeed` timeline lines, and queueing
//!   the notices of a rise in priority and of an assignment.

use super::common::{
    date_of, date_text, enqueue, id_of, now, object, person_of, select, table, text_of,
    truthy_text_of, SecurityDataHookDeps,
};
use super::security_case_feed::{create_security_case_feed_item, SecurityCaseFeedItem};
use crate::security_case_notifications::{case_assigned_job, case_reached_priority_job};
use crate::security_case_values::CaseValues;
use crate::security_connections::source_alerts::case_closed_job;
use crate::security_signals::entities::{merge_security_entities, SecurityEntity};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgRow, UpdateBy,
};
use ou_security::log_parsers::js::{js_number_to_string, js_trim};
use ou_security::mitre::{normalize_mitre_ids, MitreIdKind};
use serde_json::{json, Map, Value};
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

const STATUS_KEYS: [&str; 2] = ["securityCaseStatusId", "securityCaseStatus"];
const PRIORITY_KEYS: [&str; 2] = ["securityCasePriorityId", "securityCasePriority"];
const ASSIGNEE_KEYS: [&str; 2] = ["assignedToUserId", "assignedToUser"];
const ASSIGNED_TEAM_KEYS: [&str; 2] = ["assignedToTeamId", "assignedToTeam"];

/// What a closed case may turn out to be (`SecurityCaseVerdict`), in the order the close dialog
/// offers them.
const VERDICTS: [&str; 4] = [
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
/// What a case given entities that are not a list is told.
pub const CASE_ENTITIES_REFUSED: &str = "Entities must be a list of { type, value }.";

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
    // A case always has a status and a priority: which ones a project has is the project
    // reference check's and the archived value check's.
    for (keys, what) in [(&STATUS_KEYS, "status"), (&PRIORITY_KEYS, "priority")] {
        if keys.iter().any(|key| data.get(*key) == Some(&Value::Null)) {
            return Err(DbError::BadData(format!(
                "A case always has a {what}: choose another one instead of clearing it."
            )));
        }
    }
    if let Some(verdict) = data.get("verdict").filter(|verdict| !verdict.is_null()) {
        if !verdict
            .as_str()
            .is_some_and(|verdict| VERDICTS.contains(&verdict))
        {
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
/// What an update a playbook made carries as its name (`SECURITY_CASE_PLAYBOOK_NAME_KEY`).
pub const PLAYBOOK_NAME_KEY: &str = "playbookName";
/// Where an update carries OneUptime's stamps from `on_before_update` to `on_update_permitted`.
/// Only this hook writes it: `on_before_update` drops a request's first, and the API never hands
/// a request's one on, as its name begins with `__`.
const STAMPS_KEY: &str = "__ou_security_case_stamps";

/// Stamps `key` with `value` unless the update writes it already.
fn stamp_once(data: &PgRow, stamps: &mut Map<String, Value>, key: &str, value: Value) {
    if !data.contains_key(key) {
        stamps.entry(key.to_string()).or_insert(value);
    }
}
const LIMIT_PER_PROJECT: u32 = 200;

/// Metadata of a project's `SecurityCaseStatus` row.
#[derive(Debug, Clone)]
struct StatusInfo {
    id: String,
    name: String,
    order: i64,
    is_new: bool,
    is_acknowledged: bool,
    is_contained: bool,
    is_closed: bool,
    is_archived: bool,
}

/// Metadata of a project's `SecurityCasePriority` row.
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
    if closed_at.is_some() {
        return CaseTargetDates {
            acknowledge_due_at: None,
            contain_due_at: None,
            next_due_at: None,
            next_target_check_at: None,
        };
    }

    let ack_due = if acknowledged_at.is_none() {
        acknowledge_within_minutes
            .filter(|m| *m > 0)
            .map(|m| opened_at + Duration::minutes(m))
    } else {
        None
    };

    let contain_due = if contained_at.is_none() {
        contain_within_minutes
            .filter(|m| *m > 0)
            .map(|m| opened_at + Duration::minutes(m))
    } else {
        None
    };

    let next_due = match (ack_due, contain_due) {
        (Some(a), Some(c)) => Some(a.min(c)),
        (Some(a), None) => Some(a),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    };

    // Warning fires in the last fifth (80% elapsed) of each target window.
    let warn_time = |due: DateTime<Utc>| -> DateTime<Utc> {
        let total_ms = (due - opened_at).num_milliseconds().max(0);
        let warn_offset_ms = (total_ms * 4) / 5;
        opened_at + Duration::milliseconds(warn_offset_ms)
    };

    let ack_check = ack_due.map(warn_time);
    let contain_check = contain_due.map(warn_time);
    let next_target_check = match (ack_check, contain_check) {
        (Some(a), Some(c)) => Some(a.min(c)),
        (Some(a), None) => Some(a),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    };

    CaseTargetDates {
        acknowledge_due_at: ack_due,
        contain_due_at: contain_due,
        next_due_at: next_due,
        next_target_check_at: next_target_check,
    }
}

fn format_case_number_with_prefix(prefix: Option<&str>, counter: i64) -> String {
    match prefix.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => format!("{p}{counter}"),
        None => format!("#{counter}"),
    }
}

/// The setup test's case, which nobody is told about and whose targets are never set
/// (`isSetupTestCase`): the one grouped by the setup test's documentation address.
fn is_setup_test_case(record: &PgRow) -> bool {
    truthy_text_of(record, "groupingKey")
        .is_some_and(crate::security_case_notifications::is_setup_test_grouping_key)
}

async fn load_project_statuses(
    ctx: HookContext<'_>,
    project_id: &str,
) -> Result<Vec<StatusInfo>, DbError> {
    let status_table = table("SecurityCaseStatus")?;
    let query = object([("projectId", json!(project_id))]);
    let cols = select(&[
        "_id",
        "name",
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
            name: text_of(&row, "name").unwrap_or("New").to_string(),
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

/// Carried across `on_before_update` -> `on_update_success` for timeline entries.
#[derive(Debug)]
struct CaseUpdateCarry {
    prior_rows: Vec<PgRow>,
    new_status_name: Option<String>,
    /// The status the update moves the cases to, when it moves them.
    new_status_id: Option<String>,
    new_priority_name: Option<String>,
    new_priority_id: Option<String>,
    new_assignee_id: Option<Option<String>>,
    new_team_id: Option<Option<String>>,
    actor_user_id: Option<String>,
    /// Who made the update, as Node's `props.userId` names them: who is not told of it.
    notified_actor_id: Option<String>,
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

    async fn allocate_case_number(&self, project_id: &str) -> Result<(i64, String), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok((1, "#1".to_string()));
        };
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return Ok((1, "#1".to_string()));
        };
        let row: Option<(i32, Option<String>)> = sqlx::query_as(
            r#"UPDATE "Project"
               SET "securityCaseCounter" = COALESCE("securityCaseCounter", 0) + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               RETURNING "securityCaseCounter", "securityCaseNumberPrefix""#,
        )
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        match row {
            Some((counter, prefix)) => {
                let c = i64::from(counter);
                let formatted = format_case_number_with_prefix(prefix.as_deref(), c);
                Ok((c, formatted))
            }
            None => Ok((1, "#1".to_string())),
        }
    }

    /// Queues the case's notice that it reached somebody's priority, a moment from now
    /// (`SecurityCaseNotifications.caseReachedPriority`). Never fails the write.
    async fn queue_reached_priority(&self, project_id: &str, case_id: &str, actor: Option<&str>) {
        let job = case_reached_priority_job(project_id, case_id, actor);
        let what = format!(
            "SecurityCaseNotifications: could not queue a PriorityReached notification for case {case_id}:"
        );
        enqueue(self.deps.postgres.as_ref(), &job, &what).await;
    }

    /// Queues the case's notice that it was assigned to `user_id`, `team_id` or both
    /// (`SecurityCaseNotifications.caseAssigned`). Never fails the write.
    async fn queue_assigned(
        &self,
        project_id: &str,
        case_id: &str,
        user_id: Option<&str>,
        team_id: Option<&str>,
        actor: Option<&str>,
        playbook_name: Option<&str>,
    ) {
        let Some(job) =
            case_assigned_job(project_id, case_id, user_id, team_id, actor, playbook_name)
        else {
            return;
        };
        let what = format!(
            "SecurityCaseNotifications: could not queue an Assigned notification for case {case_id}:"
        );
        enqueue(self.deps.postgres.as_ref(), &job, &what).await;
    }

    /// The case closed with this update - its new status is closed, its old one was not: its
    /// alerts are closed where they came from, on a job of their own, never waited on
    /// (`SecurityCaseSourceAlerts.caseClosed`). Never fails the write.
    async fn queue_source_alerts_closing(
        &self,
        prior: &PgRow,
        project_id: &str,
        case_id: &str,
        carry: &CaseUpdateCarry,
        values_by_project: &mut std::collections::HashMap<String, CaseValues>,
    ) {
        let uuid = |id: Option<&str>| id.and_then(|id| Uuid::parse_str(id.trim()).ok());
        let Some(new_status) = uuid(carry.new_status_id.as_deref()) else {
            return;
        };
        let old_status = uuid(id_of(prior, "securityCaseStatusId").as_deref());
        let (Some(pool), Some(project)) = (self.deps.postgres.as_ref(), uuid(Some(project_id)))
        else {
            return;
        };
        if old_status == Some(new_status) {
            return;
        }
        if !values_by_project.contains_key(project_id) {
            match CaseValues::read(pool, project).await {
                Ok(values) => {
                    values_by_project.insert(project_id.to_string(), values);
                }
                Err(error) => {
                    tracing::error!(
                        %error,
                        "SecurityCaseService: could not read the case statuses of project {project_id}"
                    );
                    return;
                }
            }
        }
        let closes = values_by_project.get(project_id).is_some_and(|values| {
            values.is_closed(Some(new_status)) && !values.is_closed(old_status)
        });
        if closes {
            let what = format!(
                "SecurityCaseSourceAlerts: could not queue the closing of case {case_id}'s alerts:"
            );
            enqueue(Some(pool), &case_closed_job(project_id, case_id), &what).await;
        }
    }

    /// One updated case's notices (`recordChanges`): its priority went up - it may reach
    /// somebody's chosen priority now, where a fall tells nobody - and it went to another
    /// person or team, who are told.
    async fn queue_notices(
        &self,
        prior: &PgRow,
        project_id: &str,
        case_id: &str,
        carry: &CaseUpdateCarry,
        playbook_name: Option<&str>,
        values_by_project: &mut std::collections::HashMap<String, CaseValues>,
    ) {
        let actor = carry.notified_actor_id.as_deref();
        let same = |a: Option<&str>, b: Option<&str>| {
            a.map(str::to_ascii_lowercase) == b.map(str::to_ascii_lowercase)
        };
        let uuid = |id: Option<&str>| id.and_then(|id| Uuid::parse_str(id.trim()).ok());
        let old_priority = id_of(prior, "securityCasePriorityId");
        if let Some(new_priority) = carry.new_priority_id.as_deref() {
            if !same(Some(new_priority), old_priority.as_deref()) {
                if let (Some(pool), Some(project)) =
                    (self.deps.postgres.as_ref(), uuid(Some(project_id)))
                {
                    if !values_by_project.contains_key(project_id) {
                        match CaseValues::read(pool, project).await {
                            Ok(values) => {
                                values_by_project.insert(project_id.to_string(), values);
                            }
                            Err(error) => tracing::error!(
                                %error,
                                "SecurityCaseService: could not read the case priorities of project {project_id}"
                            ),
                        }
                    }
                    let rose = values_by_project.get(project_id).is_some_and(|values| {
                        values
                            .is_more_urgent(uuid(Some(new_priority)), uuid(old_priority.as_deref()))
                    });
                    if rose {
                        self.queue_reached_priority(project_id, case_id, actor)
                            .await;
                    }
                }
            }
        }
        let old_user = id_of(prior, "assignedToUserId");
        let old_team = id_of(prior, "assignedToTeamId");
        let user_changed = carry
            .new_assignee_id
            .as_ref()
            .is_some_and(|new| !same(new.as_deref(), old_user.as_deref()));
        let team_changed = carry
            .new_team_id
            .as_ref()
            .is_some_and(|new| !same(new.as_deref(), old_team.as_deref()));
        if user_changed || team_changed {
            // Told: the person it now is, or the team it moved to.
            let user = carry
                .new_assignee_id
                .clone()
                .flatten()
                .filter(|_| user_changed);
            let team = carry.new_team_id.clone().flatten().filter(|_| team_changed);
            self.queue_assigned(
                project_id,
                case_id,
                user.as_deref(),
                team.as_deref(),
                actor,
                playbook_name,
            )
            .await;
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

        // Normalize relation ID keys (accept either `*Id` or nested relation object).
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

        let statuses = load_project_statuses(ctx, &project_id).await?;
        let priorities = load_project_priorities(ctx, &project_id).await?;

        let status_id = match relation_id::read_consistent(&create_by.data, &STATUS_KEYS, "Status")?
        {
            Some(id) => id,
            None => pick_default_status(&statuses)
                .map(|s| s.id.clone())
                .ok_or_else(|| {
                    DbError::BadData(
                        "This project has no case status to open a case at. Add one under Security Events > Settings.".to_string(),
                    )
                })?,
        };
        create_by
            .data
            .insert("securityCaseStatusId".to_string(), json!(status_id));
        create_by.data.remove("securityCaseStatus");

        let priority_id =
            match relation_id::read_consistent(&create_by.data, &PRIORITY_KEYS, "Priority")? {
                Some(id) => id,
                None => pick_default_priority(&priorities)
                    .map(|p| p.id.clone())
                    .ok_or_else(|| {
                        DbError::BadData(
                            "This project has no case priority to open a case at. Add one under Security Events > Settings.".to_string(),
                        )
                    })?,
            };
        create_by
            .data
            .insert("securityCasePriorityId".to_string(), json!(priority_id));
        create_by.data.remove("securityCasePriority");

        if truthy_text_of(&create_by.data, "source").is_none() && !create_by.props.is_root {
            create_by.data.insert("source".to_string(), json!("Manual"));
        }

        let current_now = now();
        let status_info = statuses.iter().find(|s| s.id == status_id);
        let priority_info = priorities.iter().find(|p| p.id == priority_id);

        let is_closed = status_info.is_some_and(|s| s.is_closed);
        let is_contained = status_info.is_some_and(|s| s.is_contained || s.is_closed);
        let is_acked = status_info
            .is_some_and(|s| s.is_acknowledged || s.is_contained || s.is_closed)
            || id_of(&create_by.data, "assignedToUserId").is_some();

        let ack_at = is_acked.then_some(current_now);
        let contain_at = is_contained.then_some(current_now);
        let close_at = is_closed.then_some(current_now);

        if let Some(at) = ack_at {
            create_by
                .data
                .entry("acknowledgedAt".to_string())
                .or_insert_with(|| json!(date_text(at)));
        }
        if let Some(at) = contain_at {
            create_by
                .data
                .entry("containedAt".to_string())
                .or_insert_with(|| json!(date_text(at)));
        }
        if let Some(at) = close_at {
            create_by
                .data
                .entry("closedAt".to_string())
                .or_insert_with(|| json!(date_text(at)));
            create_by
                .data
                .entry("verdict".to_string())
                .or_insert_with(|| json!("Undetermined"));
            if let Some(uid) = person_of(&create_by.props) {
                create_by
                    .data
                    .entry("closedByUserId".to_string())
                    .or_insert_with(|| json!(uid));
            }
        } else {
            create_by.data.remove("verdict");
        }

        if !is_setup_test_case(&create_by.data) {
            let targets = compute_case_targets(
                current_now,
                priority_info.and_then(|p| p.acknowledge_within_minutes),
                priority_info.and_then(|p| p.contain_within_minutes),
                ack_at,
                contain_at,
                close_at,
            );
            if let Some(at) = targets.acknowledge_due_at {
                create_by
                    .data
                    .insert("acknowledgeDueAt".to_string(), json!(date_text(at)));
            }
            if let Some(at) = targets.contain_due_at {
                create_by
                    .data
                    .insert("containDueAt".to_string(), json!(date_text(at)));
            }
            if let Some(at) = targets.next_due_at {
                create_by
                    .data
                    .insert("nextDueAt".to_string(), json!(date_text(at)));
            }
            if let Some(at) = targets.next_target_check_at {
                create_by
                    .data
                    .insert("nextTargetCheckAt".to_string(), json!(date_text(at)));
            }
            if !is_closed {
                create_by
                    .data
                    .insert("nextStepCheckAt".to_string(), json!(date_text(current_now)));
            }
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        // Populate computed columns after client permission validation.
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
        // Whoever's chosen priority the new case reaches is told, a moment from now, and
        // whoever it was opened assigned to. The person who opened it is not told about it, and
        // nobody is told about the setup test's case.
        if !is_setup_test_case(&created) {
            let actor = on_create.create_by.props.user_id.clone();
            self.queue_reached_priority(&project_id, &case_id, actor.as_deref())
                .await;
            self.queue_assigned(
                &project_id,
                &case_id,
                id_of(&created, "assignedToUserId").as_deref(),
                id_of(&created, "assignedToTeamId").as_deref(),
                actor.as_deref(),
                None,
            )
            .await;
        }

        // A case the detection ingest opened has its first detection attached right after: the
        // ingest - not this hook - writes its line and starts the Case Opened playbooks, once
        // the case has the detection their conditions read (`openedByDetection`).
        let opened_by_detection = on_create
            .create_by
            .misc_data_props
            .get(crate::security_case_ingest::OPENED_BY_DETECTION_KEY)
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if opened_by_detection {
            return Ok(created);
        }

        create_security_case_feed_item(
            ctx.service,
            &SecurityCaseFeedItem {
                project_id: &project_id,
                security_case_id: &case_id,
                feed_info_in_markdown: "🗂️ Opened this case.",
                event_type: EVENT_CASE_OPENED,
                more_information_in_markdown: None,
                display_color: None,
                user_id: person_of(&on_create.create_by.props),
                posted_at: None,
            },
        )
        .await;

        if !is_setup_test_case(&created) {
            if let (Some(pool), Ok(project), Ok(case)) = (
                self.deps.postgres.as_ref(),
                Uuid::parse_str(project_id.trim()),
                Uuid::parse_str(case_id.trim()),
            ) {
                crate::security_case_ingest::launch_playbooks_for_case(
                    ctx.service,
                    pool,
                    project,
                    case,
                    crate::security_case_ingest::TRIGGER_CASE_OPENED,
                    None,
                )
                .await;
            }
        }

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Only this hook names the stamps it writes a stage later: never the request.
        update_by.misc_data_props.remove(STAMPS_KEY);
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
            match &uid {
                Some(u) => {
                    update_by
                        .data
                        .insert("assignedToUserId".to_string(), json!(u));
                }
                None => {
                    update_by
                        .data
                        .insert("assignedToUserId".to_string(), Value::Null);
                }
            }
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
            "createdAt",
            "securityCaseStatusId",
            "securityCasePriorityId",
            "assignedToUserId",
            "assignedToTeamId",
            "acknowledgedAt",
            "containedAt",
            "closedAt",
        ]);
        let prior_rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
            .await?;

        let Some(first_project_id) = prior_rows.first().and_then(|r| id_of(r, "projectId")) else {
            return Ok(OnUpdate::new(update_by));
        };

        let current_now = now();
        // What OneUptime stamps on the case: written once the update has passed the checks a
        // person's write goes through (`on_update_permitted`), which refuse a person's write
        // of these columns - as Node wrote them after the update.
        let mut stamps: Map<String, Value> = Map::new();
        let mut new_status_name = None;
        let mut new_priority_name = None;

        if let Some(ref sid) = new_status_id {
            let statuses = load_project_statuses(ctx, &first_project_id).await?;
            if let Some(st) = statuses.iter().find(|s| s.id == *sid) {
                new_status_name = Some(st.name.clone());
                let any_unacked = prior_rows
                    .iter()
                    .any(|r| r.get("acknowledgedAt").is_none_or(Value::is_null));
                let any_uncontained = prior_rows
                    .iter()
                    .any(|r| r.get("containedAt").is_none_or(Value::is_null));

                if (st.is_acknowledged || st.is_contained || st.is_closed) && any_unacked {
                    stamp_once(
                        &update_by.data,
                        &mut stamps,
                        "acknowledgedAt",
                        json!(date_text(current_now)),
                    );
                }
                if (st.is_contained || st.is_closed) && any_uncontained {
                    stamp_once(
                        &update_by.data,
                        &mut stamps,
                        "containedAt",
                        json!(date_text(current_now)),
                    );
                }
                if st.is_closed {
                    stamp_once(
                        &update_by.data,
                        &mut stamps,
                        "closedAt",
                        json!(date_text(current_now)),
                    );
                    if let Some(uid) = person_of(&update_by.props) {
                        stamp_once(&update_by.data, &mut stamps, "closedByUserId", json!(uid));
                    }
                    stamps.insert("nextDueAt".to_string(), Value::Null);
                    stamps.insert("nextTargetCheckAt".to_string(), Value::Null);
                } else {
                    // Reopening clears closedAt.
                    let any_was_closed = prior_rows
                        .iter()
                        .any(|r| r.get("closedAt").is_some_and(|v| !v.is_null()));
                    if any_was_closed {
                        stamps.insert("closedAt".to_string(), Value::Null);
                        stamps.insert("closedByUserId".to_string(), Value::Null);
                    }
                }
            }
        }

        if matches!(new_assignee_id, Some(Some(_))) {
            let any_unacked = prior_rows
                .iter()
                .any(|r| r.get("acknowledgedAt").is_none_or(Value::is_null));
            if any_unacked {
                stamp_once(
                    &update_by.data,
                    &mut stamps,
                    "acknowledgedAt",
                    json!(date_text(current_now)),
                );
            }
        }

        if let Some(ref pid) = new_priority_id {
            let priorities = load_project_priorities(ctx, &first_project_id).await?;
            if let Some(pr) = priorities.iter().find(|p| p.id == *pid) {
                new_priority_name = Some(pr.name.clone());
                if prior_rows.len() == 1 {
                    let row = &prior_rows[0];
                    let opened_at = row
                        .get("createdAt")
                        .and_then(date_of)
                        .unwrap_or(current_now);
                    let ack_at = stamps
                        .get("acknowledgedAt")
                        .or_else(|| update_by.data.get("acknowledgedAt"))
                        .and_then(date_of)
                        .or_else(|| row.get("acknowledgedAt").and_then(date_of));
                    let contain_at = stamps
                        .get("containedAt")
                        .or_else(|| update_by.data.get("containedAt"))
                        .and_then(date_of)
                        .or_else(|| row.get("containedAt").and_then(date_of));
                    let close_at = stamps
                        .get("closedAt")
                        .or_else(|| update_by.data.get("closedAt"))
                        .and_then(date_of)
                        .or_else(|| row.get("closedAt").and_then(date_of));
                    let targets = compute_case_targets(
                        opened_at,
                        pr.acknowledge_within_minutes,
                        pr.contain_within_minutes,
                        ack_at,
                        contain_at,
                        close_at,
                    );
                    stamps.insert(
                        "acknowledgeDueAt".to_string(),
                        targets
                            .acknowledge_due_at
                            .map(|d| json!(date_text(d)))
                            .unwrap_or(Value::Null),
                    );
                    stamps.insert(
                        "containDueAt".to_string(),
                        targets
                            .contain_due_at
                            .map(|d| json!(date_text(d)))
                            .unwrap_or(Value::Null),
                    );
                    stamps.insert(
                        "nextDueAt".to_string(),
                        targets
                            .next_due_at
                            .map(|d| json!(date_text(d)))
                            .unwrap_or(Value::Null),
                    );
                    stamps.insert(
                        "nextTargetCheckAt".to_string(),
                        targets
                            .next_target_check_at
                            .map(|d| json!(date_text(d)))
                            .unwrap_or(Value::Null),
                    );
                }
            }
        }

        if !stamps.is_empty() {
            update_by
                .misc_data_props
                .insert(STAMPS_KEY.to_string(), Value::Object(stamps));
        }
        let actor_user_id = person_of(&update_by.props).map(ToString::to_string);
        let notified_actor_id = update_by.props.user_id.clone();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(CaseUpdateCarry {
                prior_rows,
                new_status_name,
                new_status_id,
                new_priority_name,
                new_priority_id,
                new_assignee_id,
                new_team_id,
                actor_user_id,
                notified_actor_id,
            }),
        ))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(Value::Object(stamps)) = update_by.misc_data_props.remove(STAMPS_KEY) {
            update_by.data.extend(stamps);
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<CaseUpdateCarry>() else {
            return Ok(());
        };
        let playbook_name = on_update
            .update_by
            .misc_data_props
            .get(PLAYBOOK_NAME_KEY)
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        // Each project's priorities, read once for the update's cases, to tell a rise.
        let mut values_by_project: std::collections::HashMap<String, CaseValues> =
            std::collections::HashMap::new();

        for row in &carry.prior_rows {
            let (Some(project_id), Some(case_id)) = (id_of(row, "projectId"), id_of(row, "_id"))
            else {
                continue;
            };
            self.queue_notices(
                row,
                &project_id,
                &case_id,
                &carry,
                playbook_name.as_deref(),
                &mut values_by_project,
            )
            .await;
            self.queue_source_alerts_closing(
                row,
                &project_id,
                &case_id,
                &carry,
                &mut values_by_project,
            )
            .await;
            if let Some(ref st_name) = carry.new_status_name {
                create_security_case_feed_item(
                    ctx.service,
                    &SecurityCaseFeedItem {
                        project_id: &project_id,
                        security_case_id: &case_id,
                        feed_info_in_markdown: &format!("Case status changed to **{st_name}**."),
                        event_type: EVENT_STATUS_CHANGED,
                        more_information_in_markdown: None,
                        display_color: None,
                        user_id: carry.actor_user_id.as_deref(),
                        posted_at: None,
                    },
                )
                .await;
            }
            if let Some(ref pr_name) = carry.new_priority_name {
                create_security_case_feed_item(
                    ctx.service,
                    &SecurityCaseFeedItem {
                        project_id: &project_id,
                        security_case_id: &case_id,
                        feed_info_in_markdown: &format!("Case priority changed to **{pr_name}**."),
                        event_type: EVENT_PRIORITY_CHANGED,
                        more_information_in_markdown: None,
                        display_color: None,
                        user_id: carry.actor_user_id.as_deref(),
                        posted_at: None,
                    },
                )
                .await;
            }
            if let Some(ref assignee) = carry.new_assignee_id {
                let text = match assignee {
                    Some(uid) => format!("Case assigned to user `{uid}`."),
                    None => "Case unassigned.".to_string(),
                };
                create_security_case_feed_item(
                    ctx.service,
                    &SecurityCaseFeedItem {
                        project_id: &project_id,
                        security_case_id: &case_id,
                        feed_info_in_markdown: &text,
                        event_type: EVENT_ASSIGNEE_CHANGED,
                        more_information_in_markdown: None,
                        display_color: None,
                        user_id: carry.actor_user_id.as_deref(),
                        posted_at: None,
                    },
                )
                .await;
            }
        }

        Ok(())
    }
}
