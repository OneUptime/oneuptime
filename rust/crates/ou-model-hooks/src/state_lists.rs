//! Hooks for the five remaining project state/priority/label list tables not owned by
//! `ou-domain-incidents`:
//! - `MonitorStatus` (`state_order::MONITOR_STATUS` + `archivable_values::MONITOR_STATUS`)
//! - `ScheduledMaintenanceState` (`state_order::SCHEDULED_MAINTENANCE_STATE` + `archivable_values::SCHEDULED_MAINTENANCE_STATE`)
//! - `SecurityCaseStatus` (`state_order::SECURITY_CASE_STATUS` + `archivable_values::SECURITY_CASE_STATUS`)
//! - `SecurityCasePriority` (`state_order::SECURITY_CASE_PRIORITY` + `archivable_values::SECURITY_CASE_PRIORITY`)
//! - `Label` (`archivable_values::LABEL`)
//!
//! `IncidentState`, `AlertState`, `IncidentPostmortemStatus`, `IncidentSeverity`, `AlertSeverity`,
//! and `IncidentRole` are owned by `ou-domain-incidents` and MUST NOT be registered here.

use crate::archivable_value_guard;
use crate::archivable_values::{self, ArchivableValueDefinition};
use crate::js;
use crate::state_order::{self, StateListDefinition};
use crate::state_order_guard::{self, Placement};
use crate::unique_name::{self, UniqueNameRules};
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, MovedRow, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow,
    UpdateBy,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Maximum response target in minutes for `SecurityCasePriority` (`365 * 24 * 60` = 1 year),
/// matching `MAX_SECURITY_CASE_TARGET_IN_MINUTES` in `SecurityCaseTargets.ts`.
pub const MAX_SECURITY_CASE_TARGET_IN_MINUTES: i64 = 365 * 24 * 60;

/// Extra table-specific checks on top of the shared state-order and archivable-value guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExtraCheck {
    None,
    /// `MonitorStatus`: repoint soft-deleted monitors before delete and mark `NetworkSite`
    /// rollups due on create, relevant update, move, and delete (`MonitorStatusService.ts`).
    MonitorStatus,
    /// `SecurityCaseStatus`: refuse non-root delete while any `SecurityCase` references the status.
    SecurityCaseStatus,
    /// `SecurityCasePriority`: validate response targets on create/update and refuse non-root
    /// delete while any `SecurityCase` or `SecurityPlaybook` references the priority.
    SecurityCasePriority,
}

#[derive(Debug, Clone, Copy)]
struct StateListService {
    table_name: &'static str,
    list: &'static StateListDefinition,
    values: &'static ArchivableValueDefinition,
    delete_names_no_row: &'static str,
    keeps_order: bool,
    extra: ExtraCheck,
}

const STATE_LIST_SERVICES: [StateListService; 4] = [
    StateListService {
        table_name: "MonitorStatus",
        list: &state_order::MONITOR_STATUS,
        values: &archivable_values::MONITOR_STATUS,
        delete_names_no_row: "_id should be present when deleting Monitor Status. Please try the delete with objectId",
        keeps_order: false,
        extra: ExtraCheck::MonitorStatus,
    },
    StateListService {
        table_name: "ScheduledMaintenanceState",
        list: &state_order::SCHEDULED_MAINTENANCE_STATE,
        values: &archivable_values::SCHEDULED_MAINTENANCE_STATE,
        delete_names_no_row: "_id should be present when deleting scheduled maintenance states. Please try the delete with objectId",
        keeps_order: true,
        extra: ExtraCheck::None,
    },
    StateListService {
        table_name: "SecurityCaseStatus",
        list: &state_order::SECURITY_CASE_STATUS,
        values: &archivable_values::SECURITY_CASE_STATUS,
        delete_names_no_row: "_id should be present when deleting security case statuses. Please try the delete with objectId",
        keeps_order: true,
        extra: ExtraCheck::SecurityCaseStatus,
    },
    StateListService {
        table_name: "SecurityCasePriority",
        list: &state_order::SECURITY_CASE_PRIORITY,
        values: &archivable_values::SECURITY_CASE_PRIORITY,
        delete_names_no_row: "_id should be present when deleting security case priorities. Please try the delete with objectId",
        keeps_order: true,
        extra: ExtraCheck::SecurityCasePriority,
    },
];

/// Registers hooks for `MonitorStatus`, `ScheduledMaintenanceState`, `SecurityCaseStatus`,
/// `SecurityCasePriority`, and `Label`.
pub fn register_state_list_hooks(
    registry: &mut PgHookRegistry,
    postgres: Option<&PgPool>,
) -> Result<(), HookRegistryError> {
    for service in STATE_LIST_SERVICES {
        let hooks = StateListHooks {
            service,
            postgres: postgres.cloned(),
        };
        registry.register(service.table_name, Arc::new(hooks))?;
    }
    registry.register("Label", Arc::new(LabelHooks))?;
    Ok(())
}

/// Hooks for one ordered state/priority table.
#[derive(Debug, Clone)]
pub struct StateListHooks {
    service: StateListService,
    postgres: Option<PgPool>,
}

/// A priority's two response targets, by column, with what a refusal calls each
/// (`TARGET_COLUMNS`).
const TARGET_COLUMNS: [(&str, &str); 2] = [
    ("acknowledgeWithinInMinutes", "Acknowledge Within"),
    ("containWithinInMinutes", "Contain Within"),
];

/// `readTargetMinutes`: the minutes of a target written as a number or as the text of one, when
/// they are a whole number from 1 to a year.
fn read_target_minutes(value: &Value) -> Option<i64> {
    let minutes = match value {
        Value::String(text) if !js::trim(text).is_empty() => js::string_to_number(text),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        _ => f64::NAN,
    };
    let is_target = minutes.is_finite()
        && minutes.fract() == 0.0
        && (1.0..=MAX_SECURITY_CASE_TARGET_IN_MINUTES as f64).contains(&minutes);
    // Exact: a whole number of at most a year's minutes.
    is_target.then_some(minutes as i64)
}

/// `checkResponseTargets`: each response target a write names is a whole number of minutes from
/// 1 to a year, stored as that number, or empty for no target (`""` is stored as none).
fn check_priority_response_targets(data: &mut PgRow) -> Result<(), DbError> {
    for (column, name) in TARGET_COLUMNS {
        let minutes = match data.get(column) {
            None | Some(Value::Null) => continue,
            Some(Value::String(text)) if text.is_empty() => Value::Null,
            Some(value) => json!(read_target_minutes(value).ok_or_else(|| {
                DbError::BadData(format!(
                    "{name} must be a whole number of minutes from 1 to {MAX_SECURITY_CASE_TARGET_IN_MINUTES} (a year), or empty for no target."
                ))
            })?),
        };
        data.insert(column.to_string(), minutes);
    }
    Ok(())
}

/// Why a status cases are in is not deleted, and the two ways on (`getStatusInUseMessage`).
fn status_in_use_message(name: &str, cases: u64) -> String {
    let subject = if name.is_empty() {
        "This status".to_string()
    } else {
        format!("\"{name}\"")
    };
    let cases = if cases == 1 {
        "1 case is".to_string()
    } else {
        format!("{cases} cases are")
    };
    format!("{subject} can't be deleted: {cases} in it. Move them to another status first, or archive it so nobody picks it again.")
}

/// Why a priority cases are at, or playbooks run from, is not deleted, and the two ways on
/// (`getPriorityInUseMessage`).
fn priority_in_use_message(name: &str, cases: u64, playbooks: u64) -> String {
    let subject = if name.is_empty() {
        "This priority".to_string()
    } else {
        format!("\"{name}\"")
    };
    let mut uses: Vec<String> = Vec::new();
    if cases > 0 {
        uses.push(if cases == 1 {
            "1 case is at it".to_string()
        } else {
            format!("{cases} cases are at it")
        });
    }
    if playbooks > 0 {
        uses.push(if playbooks == 1 {
            "1 playbook runs from it".to_string()
        } else {
            format!("{playbooks} playbooks run from it")
        });
    }
    format!(
        "{subject} can't be deleted: {}. Change them to another priority first, or archive it so nobody picks it again.",
        uses.join(" and ")
    )
}

async fn count_referencing(
    ctx: HookContext<'_>,
    ref_table_name: &str,
    fk_column: &str,
    ids: &[String],
) -> Result<u64, DbError> {
    if ids.is_empty() {
        return Ok(0);
    }
    let Some(ref_table) = find_pg_table(ref_table_name) else {
        return Ok(0);
    };
    let mut query = Map::new();
    query.insert(
        fk_column.to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    Ok(ctx
        .service
        .count_by(
            ref_table,
            query,
            None,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?
        .count)
}

struct MonitorStatusBeforeWriteCarry {
    statuses: Vec<PgRow>,
}

const MONITOR_STATUS_ROLLUP_COLUMNS: [&str; 3] =
    ["priority", "isOperationalState", "isOfflineState"];

fn read_uuid_field(row: &PgRow, col: &str) -> Option<Uuid> {
    row.get(col)
        .and_then(relation_id::read)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

fn value_as_f64(val: Option<&Value>) -> Option<f64> {
    match val? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn value_as_bool(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
        Some(Value::Number(n)) => n.as_i64().is_some_and(|v| v != 0),
        _ => false,
    }
}

fn changes_what_site_rollups_read(status: &PgRow, data: &PgRow) -> bool {
    for col in MONITOR_STATUS_ROLLUP_COLUMNS {
        let Some(incoming) = data.get(col) else {
            continue;
        };
        let changed = if col == "priority" {
            value_as_f64(Some(incoming)) != value_as_f64(status.get(col))
        } else {
            value_as_bool(Some(incoming)) != value_as_bool(status.get(col))
        };
        if changed {
            return true;
        }
    }
    false
}

async fn mark_network_sites_due(pool: Option<&PgPool>, project_ids: &[Uuid]) {
    let Some(pool) = pool else {
        return;
    };
    let mut deduped: Vec<Uuid> = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    for &pid in project_ids {
        if seen.insert(pid) {
            deduped.push(pid);
        }
    }
    if deduped.is_empty() {
        return;
    }
    let now = Utc::now();
    if let Err(err) = sqlx::query(
        r#"UPDATE "NetworkSite"
           SET "nextRollupDueAt" = $2
           WHERE "projectId" = ANY($1::uuid[])
             AND "deletedAt" IS NULL
             AND "nextRollupDueAt" > $2"#,
    )
    .bind(&deduped)
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            error = %err,
            "StateListHooks: failed to mark NetworkSite rollups due after MonitorStatus change"
        );
    }
}

async fn repoint_soft_deleted_monitors_for_deleted_statuses(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    statuses: &[PgRow],
) -> Result<(), DbError> {
    let Some(pool) = pool else {
        return Ok(());
    };
    let mut by_project: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for status in statuses {
        let (Some(id), Some(pid)) = (
            read_uuid_field(status, "_id"),
            read_uuid_field(status, "projectId"),
        ) else {
            continue;
        };
        by_project.entry(pid).or_default().push(id);
    }
    for (project_id, deleting_ids) in by_project {
        if deleting_ids.is_empty() {
            continue;
        }
        let deleting_set: HashSet<Uuid> = deleting_ids.iter().copied().collect();
        let mut q = Map::new();
        q.insert("projectId".to_string(), Value::String(project_id.to_string()));
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("isOperationalState".to_string(), Value::Bool(true)),
            ("priority".to_string(), Value::Bool(true)),
            ("createdAt".to_string(), Value::Bool(true)),
        ]);
        let sort = Map::from_iter([
            ("priority".to_string(), Value::String("ASC".to_string())),
            ("createdAt".to_string(), Value::String("ASC".to_string())),
        ]);
        let found = ctx
            .service
            .find_by(
                ctx.table,
                q,
                Some(&sel),
                Some(&sort),
                0,
                ou_wire::LIMIT_MAX,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?;
        let mut fallback_op: Option<Uuid> = None;
        let mut fallback_any: Option<Uuid> = None;
        for row in &found.rows {
            let Some(sid) = read_uuid_field(row, "_id") else {
                continue;
            };
            if deleting_set.contains(&sid) {
                continue;
            }
            if fallback_any.is_none() {
                fallback_any = Some(sid);
            }
            if fallback_op.is_none() && value_as_bool(row.get("isOperationalState")) {
                fallback_op = Some(sid);
            }
        }
        let Some(fallback_id) = fallback_op.or(fallback_any) else {
            continue;
        };
        sqlx::query(
            r#"UPDATE "Monitor"
               SET "currentMonitorStatusId" = $1
               WHERE "projectId" = $2
                 AND "deletedAt" IS NOT NULL
                 AND "currentMonitorStatusId" = ANY($3::uuid[])"#,
        )
        .bind(fallback_id)
        .bind(project_id)
        .bind(&deleting_ids)
        .execute(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for StateListHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let placement =
            state_order_guard::before_create(ctx, self.service.list, &mut create_by).await?;
        if self.service.extra == ExtraCheck::SecurityCasePriority {
            check_priority_response_targets(&mut create_by.data)?;
        }
        archivable_value_guard::before_create(ctx, self.service.values, &create_by).await?;
        Ok(match placement {
            Some(placement) => {
                OnCreate::with_carry_forward(create_by, CarryForward::new(placement))
            }
            None => OnCreate::new(create_by),
        })
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let pool = self.postgres.as_ref().or_else(|| ctx.service.primary_pool());
        if let Some(placement) = on_create.carry_forward.get::<Placement>() {
            state_order_guard::make_room(pool, ctx.table.table_name, placement).await;
        }
        if self.service.extra == ExtraCheck::MonitorStatus {
            if let Some(pid) = read_uuid_field(&created, "projectId") {
                mark_network_sites_due(pool, &[pid]).await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if self.service.keeps_order {
            state_order_guard::before_update(ctx, self.service.list, &mut update_by).await?;
        }
        if self.service.extra == ExtraCheck::SecurityCasePriority {
            check_priority_response_targets(&mut update_by.data)?;
        }
        archivable_value_guard::before_update(ctx, self.service.values, &mut update_by).await?;
        if self.service.extra == ExtraCheck::MonitorStatus
            && MONITOR_STATUS_ROLLUP_COLUMNS
                .iter()
                .any(|c| update_by.data.contains_key(*c))
        {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("projectId".to_string(), Value::Bool(true)),
                ("priority".to_string(), Value::Bool(true)),
                ("isOperationalState".to_string(), Value::Bool(true)),
                ("isOfflineState".to_string(), Value::Bool(true)),
            ]);
            let statuses = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(MonitorStatusBeforeWriteCarry { statuses }),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if self.service.extra != ExtraCheck::MonitorStatus || updated_ids.is_empty() {
            return Ok(());
        }
        let Some(carry) = on_update
            .carry_forward
            .take::<MonitorStatusBeforeWriteCarry>()
        else {
            return Ok(());
        };
        let written: HashSet<Uuid> = updated_ids.iter().copied().collect();
        let projects: Vec<Uuid> = carry
            .statuses
            .iter()
            .filter(|status| {
                read_uuid_field(status, "_id").is_some_and(|id| written.contains(&id))
                    && changes_what_site_rollups_read(status, &on_update.update_by.data)
            })
            .filter_map(|status| read_uuid_field(status, "projectId"))
            .collect();
        if !projects.is_empty() {
            let pool = self.postgres.as_ref().or_else(|| ctx.service.primary_pool());
            mark_network_sites_due(pool, &projects).await;
        }
        Ok(())
    }

    async fn on_before_move_in_list(
        &self,
        ctx: HookContext<'_>,
        _id: Uuid,
        changed_rows: &[MovedRow],
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if self.service.keeps_order {
            state_order_guard::before_move(ctx, self.service.list, changed_rows, props).await?;
        }
        Ok(())
    }

    async fn on_move_in_list_success(
        &self,
        ctx: HookContext<'_>,
        row: &PgRow,
        changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        if self.service.extra != ExtraCheck::MonitorStatus {
            return Ok(());
        }
        let mut project_id = read_uuid_field(row, "projectId");
        if project_id.is_none() {
            if let Some(first) = changed_rows.first() {
                let mut q = Map::new();
                q.insert("_id".to_string(), Value::String(first.id.clone()));
                let sel = Map::from_iter([("projectId".to_string(), Value::Bool(true))]);
                if let Ok(found) = ctx
                    .service
                    .find_by(
                        ctx.table,
                        q,
                        Some(&sel),
                        None,
                        0,
                        1,
                        &InteractionProps::root_no_hooks(),
                        false,
                    )
                    .await
                {
                    project_id = found
                        .rows
                        .first()
                        .and_then(|r| read_uuid_field(r, "projectId"));
                }
            }
        }
        if let Some(pid) = project_id {
            let pool = self.postgres.as_ref().or_else(|| ctx.service.primary_pool());
            mark_network_sites_due(pool, &[pid]).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if js::is_falsy(delete_by.query.get("_id")) && !delete_by.props.is_root {
            return Err(DbError::BadData(
                self.service.delete_names_no_row.to_string(),
            ));
        }

        // Run state_order_guard::before_delete on all four tables (including MonitorStatus,
        // which protects built-in operational/offline rows even though keeps_order is false).
        state_order_guard::before_delete(ctx, self.service.list, &mut delete_by).await?;

        if self.service.extra == ExtraCheck::MonitorStatus {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("projectId".to_string(), Value::Bool(true)),
            ]);
            let statuses = ctx
                .service
                .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
                .await?;
            let pool = self.postgres.as_ref().or_else(|| ctx.service.primary_pool());
            repoint_soft_deleted_monitors_for_deleted_statuses(ctx, pool, &statuses).await?;
            return Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(MonitorStatusBeforeWriteCarry { statuses }),
            ));
        }

        if !delete_by.props.is_root && self.service.extra != ExtraCheck::None {
            // A status cases are in, or a priority cases are at or playbooks run from, is never
            // deleted: each row the delete removes is refused with what uses it.
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("name".to_string(), Value::Bool(true)),
            ]);
            let targets = ctx
                .service
                .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
                .await?;
            for target in &targets {
                let Some(id) = target.get("_id").and_then(Value::as_str) else {
                    continue;
                };
                let ids = [id.to_string()];
                let name = target
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let refusal = if self.service.extra == ExtraCheck::SecurityCaseStatus {
                    let cases =
                        count_referencing(ctx, "SecurityCase", "securityCaseStatusId", &ids)
                            .await?;
                    (cases > 0).then(|| status_in_use_message(name, cases))
                } else {
                    let cases =
                        count_referencing(ctx, "SecurityCase", "securityCasePriorityId", &ids)
                            .await?;
                    let playbooks = count_referencing(
                        ctx,
                        "SecurityPlaybook",
                        "minimumSecurityCasePriorityId",
                        &ids,
                    )
                    .await?;
                    (cases > 0 || playbooks > 0)
                        .then(|| priority_in_use_message(name, cases, playbooks))
                };
                if let Some(refusal) = refusal {
                    return Err(DbError::BadData(refusal));
                }
            }
        }

        Ok(OnDelete::new(delete_by))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if self.service.extra != ExtraCheck::MonitorStatus || deleted_ids.is_empty() {
            return Ok(());
        }
        let Some(carry) = on_delete
            .carry_forward
            .take::<MonitorStatusBeforeWriteCarry>()
        else {
            return Ok(());
        };
        let removed: HashSet<Uuid> = deleted_ids.iter().copied().collect();
        let projects: Vec<Uuid> = carry
            .statuses
            .iter()
            .filter(|status| read_uuid_field(status, "_id").is_some_and(|id| removed.contains(&id)))
            .filter_map(|status| read_uuid_field(status, "projectId"))
            .collect();
        if !projects.is_empty() {
            let pool = self.postgres.as_ref().or_else(|| ctx.service.primary_pool());
            mark_network_sites_due(pool, &projects).await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// `LABEL_NAME_TAKEN_REFUSAL`, with the name as it reads.
pub fn label_name_taken_refusal(name: &str) -> String {
    format!("There is already a label called {name} in this project. Pick another name.")
}

/// `LABELS_RENAMED_TOGETHER_REFUSAL`.
pub const LABELS_RENAMED_TOGETHER_REFUSAL: &str =
    "Several labels cannot be given one name. Rename one label at a time.";

/// How a label's name is held unique in its project (`LabelService.onBeforeUpdateUniqueCheck`).
const LABEL_NAME_RULES: UniqueNameRules = UniqueNameRules {
    taken: label_name_taken_refusal,
    renamed_together: LABELS_RENAMED_TOGETHER_REFUSAL,
    archivable: Some(&archivable_values::LABEL),
};

/// Hooks for `Label` (Node's `LabelService`): enforces `archivable_values::LABEL`, and holds a
/// label's name unique in its project - names that differ only in white space or case are one
/// (`UniqueNameInProject`) - refused in the label's own words, on a create and on a rename.
#[derive(Debug, Default, Clone, Copy)]
pub struct LabelHooks;

#[async_trait]
impl ModelHooks for LabelHooks {
    /// A label's name is held unique here, in its own words (`getUniqueColumnsCheckedOnUpdate`):
    /// a label saved with the name it has is never refused.
    fn unique_columns_checked_on_update(&self) -> Vec<&'static str> {
        vec!["name"]
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = create_by
            .data
            .get("projectId")
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let Some(project_id) = project_id else {
            return Err(DbError::BadData(
                "Project ID is required to create a label.".to_string(),
            ));
        };

        archivable_value_guard::before_create(ctx, &archivable_values::LABEL, &create_by).await?;

        if let Some(name) = create_by.data.get("name").and_then(Value::as_str) {
            if let Some(namesake) =
                unique_name::find_namesake(&ctx, &project_id, name, None, true).await?
            {
                // Node named the label in service that has it (`NameTakenBy.find`, `isArchived:
                // false`): the archived ones were answered by the guard above.
                let taken_by = if namesake.get("isArchived") == Some(&Value::Bool(true)) {
                    ou_db_pg::TakenBy::default()
                } else {
                    unique_name::holder_of(&ctx, &namesake, &create_by.props).await
                };
                return Err(DbError::NameTaken {
                    message: label_name_taken_refusal(&unique_name::normalize_name(name)),
                    key_columns: vec!["projectId".to_string(), "name".to_string()],
                    constraint: None,
                    taken_by: Some(Box::new(taken_by)),
                });
            }
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        archivable_value_guard::before_update(ctx, &archivable_values::LABEL, &mut update_by)
            .await?;
        unique_name::refuse_rename_clash(&ctx, &mut update_by, &LABEL_NAME_RULES).await?;
        Ok(OnUpdate::new(update_by))
    }
}
