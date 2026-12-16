//! `SecurityCase` model hooks (`SecurityCaseService.ts` parity, `#14475`):
//! - `on_before_create`: defaults `securityCaseStatusId` (project's New status),
//!   `securityCasePriorityId` (project's Medium/default priority), `source` (`Manual`),
//!   stamps `acknowledgedAt` / `containedAt` / `closedAt` / `closedByUserId` / `verdict`
//!   when opened in those stages, calculates SLA targets (`acknowledgeDueAt`, `containDueAt`,
//!   `nextDueAt`, `nextTargetCheckAt`, `nextStepCheckAt`), and atomically allocates
//!   `caseNumber` and `caseNumberWithPrefix` via `Project.securityCaseCounter`.
//! - `on_create_success`: writes the initial `SecurityCaseFeed` timeline entry and
//!   launches matching enabled `SecurityPlaybook`s (`trigger = 'Case Opened'`).
//! - `on_before_update` / `on_update_success`: tracks status, priority, and assignee
//!   changes, stamping `acknowledgedAt`, `containedAt`, `closedAt`, `closedByUserId`,
//!   updating SLA target due times, and writing `SecurityCaseFeed` timeline lines.

use super::common::{
    date_of, date_text, enqueue, id_of, now, object, person_of, select, table, text_of,
    truthy_text_of, worker_job, SecurityDataHookDeps,
};
use super::security_case_feed::{create_security_case_feed_item, SecurityCaseFeedItem};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// `SecurityCaseFeedEventType.CaseCreated`.
pub const EVENT_CASE_CREATED: &str = "CaseCreated";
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

fn is_setup_test_case(record: &PgRow) -> bool {
    truthy_text_of(record, "groupingKey")
        .is_some_and(|key| key.starts_with("setup-test:") || key == "security-setup-test")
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
    new_priority_name: Option<String>,
    new_assignee_id: Option<Option<String>>,
    actor_user_id: Option<String>,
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

    async fn launch_matching_playbooks(
        &self,
        ctx: HookContext<'_>,
        project_id: &str,
        case_id: &str,
        priority_id: Option<&str>,
    ) {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return;
        };
        let (Ok(project_uuid), Ok(case_uuid)) = (
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(case_id.trim()),
        ) else {
            return;
        };

        // Determine the case's priority order so we only fire playbooks whose
        // minimumSecurityCasePriorityId has order >= case_priority.order (lower order = higher urgency).
        let case_priority_order: Option<i16> = if let Some(pid_str) = priority_id {
            if let Ok(pid) = Uuid::parse_str(pid_str.trim()) {
                sqlx::query_scalar(
                    r#"SELECT "order" FROM "SecurityCasePriority"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
            } else {
                None
            }
        } else {
            None
        };

        let playbooks: Vec<(Uuid, String, Option<Value>, Option<i16>)> = match sqlx::query_as(
            r#"SELECT pb."_id", pb."name", pb."steps", minp."order" AS "minOrder"
               FROM "SecurityPlaybook" pb
               LEFT JOIN "SecurityCasePriority" minp
                 ON minp."_id" = pb."minimumSecurityCasePriorityId" AND minp."deletedAt" IS NULL
               WHERE pb."projectId" = $1
                 AND pb."deletedAt" IS NULL
                 AND pb."isEnabled" = TRUE
                 AND pb."trigger" = 'Case Opened'
               ORDER BY pb."createdAt" ASC
               LIMIT 25"#,
        )
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, project_id, case_id, "SecurityCaseHooks: failed to query enabled playbooks");
                return;
            }
        };

        let Ok(run_table) = table("SecurityPlaybookRun") else {
            return;
        };

        for (pb_id, pb_name, steps_val, min_order) in playbooks {
            if let (Some(c_ord), Some(m_ord)) = (case_priority_order, min_order) {
                if c_ord > m_ord {
                    continue;
                }
            }
            let steps_arr = steps_val
                .as_ref()
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let step_results = build_initial_step_results(&steps_arr);

            let mut run_data = PgRow::new();
            run_data.insert("projectId".to_string(), json!(project_id));
            run_data.insert("securityCaseId".to_string(), json!(case_uuid.to_string()));
            run_data.insert("securityPlaybookId".to_string(), json!(pb_id.to_string()));
            run_data.insert("playbookName".to_string(), json!(pb_name));
            run_data.insert("trigger".to_string(), json!("Case Opened"));
            run_data.insert("status".to_string(), json!("Queued"));
            run_data.insert("steps".to_string(), Value::Array(steps_arr));
            run_data.insert("stepResults".to_string(), Value::Array(step_results));
            run_data.insert("currentStepIndex".to_string(), json!(0));

            let mut root = InteractionProps::root();
            root.ignore_hooks = true;
            match ctx
                .service
                .create_with(run_table, CreateBy::new(run_data, root))
                .await
            {
                Ok(created_run) => {
                    if let Some(run_id) = id_of(&created_run.record, "_id") {
                        let job = worker_job(
                            RUN_PLAYBOOK_JOB_NAME,
                            json!({ "projectId": project_id, "runId": run_id }),
                            StdDuration::ZERO,
                            Some(format!("security-playbook-run-{run_id}")),
                        );
                        enqueue(
                            Some(pool),
                            &job,
                            "SecurityCaseHooks: could not enqueue SecurityPlaybooks:RunPlaybook:",
                        )
                        .await;
                    }
                }
                Err(err) => {
                    tracing::warn!(%err, project_id, case_id, playbook_id = %pb_id, "SecurityCaseHooks: failed to create playbook run");
                }
            }
        }
    }
}

/// Builds initial pending step results from a playbook's `steps` JSON array.
pub(crate) fn build_initial_step_results(steps: &[Value]) -> Vec<Value> {
    steps
        .iter()
        .enumerate()
        .map(|(idx, step)| {
            let step_id = step
                .get("id")
                .or_else(|| step.get("stepId"))
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("step-{}", idx + 1));
            let title = step
                .get("title")
                .or_else(|| step.get("name"))
                .or_else(|| step.get("action"))
                .and_then(Value::as_str)
                .unwrap_or("Playbook Step")
                .to_string();
            let action = step
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            json!({
                "stepId": step_id,
                "stepIndex": idx,
                "title": title,
                "action": action,
                "status": "Pending",
                "targets": [],
            })
        })
        .collect()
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

        let title = truthy_text_of(&create_by.data, "title")
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| DbError::BadData("A case needs a title.".to_string()))?
            .to_string();
        create_by
            .data
            .insert("title".to_string(), Value::String(title));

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
                        "This project has no security case statuses configured. See Security Events > Settings > Case Statuses.".to_string(),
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
                            "This project has no security case priorities configured. See Security Events > Settings > Case Priorities.".to_string(),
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
        let title = truthy_text_of(&created, "title")
            .or_else(|| truthy_text_of(&on_create.create_by.data, "title"))
            .unwrap_or("Security Case");
        let case_num = truthy_text_of(&created, "caseNumberWithPrefix").unwrap_or("");
        let source = truthy_text_of(&created, "source").unwrap_or("Manual");
        let label = if case_num.is_empty() {
            format!("Case opened: **{title}** (source: {source}).")
        } else {
            format!("Case {case_num} opened: **{title}** (source: {source}).")
        };

        create_security_case_feed_item(
            ctx.service,
            &SecurityCaseFeedItem {
                project_id: &project_id,
                security_case_id: &case_id,
                feed_info_in_markdown: &label,
                event_type: EVENT_CASE_CREATED,
                more_information_in_markdown: None,
                display_color: None,
                user_id: person_of(&on_create.create_by.props),
                posted_at: None,
            },
        )
        .await;

        let priority_id = id_of(&created, "securityCasePriorityId")
            .or_else(|| id_of(&on_create.create_by.data, "securityCasePriorityId"));
        if !is_setup_test_case(&created) {
            self.launch_matching_playbooks(ctx, &project_id, &case_id, priority_id.as_deref())
                .await;
        }

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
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

        if new_status_id.is_none() && new_priority_id.is_none() && new_assignee_id.is_none() {
            return Ok(OnUpdate::new(update_by));
        }

        let sel = select(&[
            "_id",
            "projectId",
            "createdAt",
            "securityCaseStatusId",
            "securityCasePriorityId",
            "assignedToUserId",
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
                    update_by
                        .data
                        .entry("acknowledgedAt".to_string())
                        .or_insert_with(|| json!(date_text(current_now)));
                }
                if (st.is_contained || st.is_closed) && any_uncontained {
                    update_by
                        .data
                        .entry("containedAt".to_string())
                        .or_insert_with(|| json!(date_text(current_now)));
                }
                if st.is_closed {
                    update_by
                        .data
                        .entry("closedAt".to_string())
                        .or_insert_with(|| json!(date_text(current_now)));
                    if let Some(uid) = person_of(&update_by.props) {
                        update_by
                            .data
                            .entry("closedByUserId".to_string())
                            .or_insert_with(|| json!(uid));
                    }
                    update_by.data.insert("nextDueAt".to_string(), Value::Null);
                    update_by
                        .data
                        .insert("nextTargetCheckAt".to_string(), Value::Null);
                } else {
                    // Reopening clears closedAt.
                    let any_was_closed = prior_rows
                        .iter()
                        .any(|r| r.get("closedAt").is_some_and(|v| !v.is_null()));
                    if any_was_closed {
                        update_by.data.insert("closedAt".to_string(), Value::Null);
                        update_by
                            .data
                            .insert("closedByUserId".to_string(), Value::Null);
                    }
                }
            }
        }

        if matches!(new_assignee_id, Some(Some(_))) {
            let any_unacked = prior_rows
                .iter()
                .any(|r| r.get("acknowledgedAt").is_none_or(Value::is_null));
            if any_unacked {
                update_by
                    .data
                    .entry("acknowledgedAt".to_string())
                    .or_insert_with(|| json!(date_text(current_now)));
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
                    let ack_at = update_by
                        .data
                        .get("acknowledgedAt")
                        .and_then(date_of)
                        .or_else(|| row.get("acknowledgedAt").and_then(date_of));
                    let contain_at = update_by
                        .data
                        .get("containedAt")
                        .and_then(date_of)
                        .or_else(|| row.get("containedAt").and_then(date_of));
                    let close_at = update_by
                        .data
                        .get("closedAt")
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
                    update_by.data.insert(
                        "acknowledgeDueAt".to_string(),
                        targets
                            .acknowledge_due_at
                            .map(|d| json!(date_text(d)))
                            .unwrap_or(Value::Null),
                    );
                    update_by.data.insert(
                        "containDueAt".to_string(),
                        targets
                            .contain_due_at
                            .map(|d| json!(date_text(d)))
                            .unwrap_or(Value::Null),
                    );
                    update_by.data.insert(
                        "nextDueAt".to_string(),
                        targets
                            .next_due_at
                            .map(|d| json!(date_text(d)))
                            .unwrap_or(Value::Null),
                    );
                    update_by.data.insert(
                        "nextTargetCheckAt".to_string(),
                        targets
                            .next_target_check_at
                            .map(|d| json!(date_text(d)))
                            .unwrap_or(Value::Null),
                    );
                }
            }
        }

        let actor_user_id = person_of(&update_by.props).map(ToString::to_string);
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(CaseUpdateCarry {
                prior_rows,
                new_status_name,
                new_priority_name,
                new_assignee_id,
                actor_user_id,
            }),
        ))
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

        for row in &carry.prior_rows {
            let (Some(project_id), Some(case_id)) = (id_of(row, "projectId"), id_of(row, "_id"))
            else {
                continue;
            };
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
