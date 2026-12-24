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
use crate::column_value::to_stored_boolean;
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
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Maximum response target in minutes for `SecurityCasePriority` (`365 * 24 * 60` = 1 year),
/// matching `MAX_SECURITY_CASE_TARGET_IN_MINUTES` in `SecurityCaseTargets.ts`.
pub const MAX_SECURITY_CASE_TARGET_IN_MINUTES: i64 = 365 * 24 * 60;

/// Extra table-specific checks on top of the shared state-order and archivable-value guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExtraCheck {
    None,
    /// `MonitorStatus`: a network site rolls up to one of its project's statuses, so the
    /// project's sites are due again when the statuses change; and a status only deleted
    /// monitors are in can be deleted (`MonitorStatusService`).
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

/// What a network site's rollup reads of each monitor status: which one the site rolls up to
/// follows these (`COLUMNS_A_SITE_ROLLUP_READS`, #12649).
const COLUMNS_A_SITE_ROLLUP_READS: [&str; 3] = ["priority", "isOperationalState", "isOfflineState"];

fn uuid_of(row: &PgRow, column: &str) -> Option<Uuid> {
    Uuid::parse_str(&relation_id::read(row.get(column)?)?).ok()
}

fn columns<const N: usize>(names: [&str; N]) -> Map<String, Value> {
    Map::from_iter(names.map(|name| (name.to_string(), json!(true))))
}

/// The monitor statuses an update or a delete writes, as they were before it.
struct StatusesBeforeWrite(Vec<PgRow>);

impl StatusesBeforeWrite {
    /// The projects of the statuses that were `written`, of those `is_meant` takes.
    fn projects(&self, written: &[Uuid], is_meant: impl Fn(&PgRow) -> bool) -> Vec<Uuid> {
        self.0
            .iter()
            .filter(|status| uuid_of(status, "_id").is_some_and(|id| written.contains(&id)))
            .filter(|status| is_meant(status))
            .filter_map(|status| uuid_of(status, "projectId"))
            .collect()
    }
}

/// Whether an update gives a status another value a site's rollup reads: a new name or color,
/// or the values it has already, change no rollup.
fn changes_what_site_rollups_read(status: &PgRow, data: &PgRow) -> bool {
    COLUMNS_A_SITE_ROLLUP_READS.iter().any(|column| {
        let Some(value) = data.get(*column) else {
            return false;
        };
        let was = status.get(*column).unwrap_or(&Value::Null);
        if *column == "priority" {
            js::to_number(value) != js::to_number(was)
        } else {
            to_stored_boolean(Some(value)).unwrap_or(false)
                != to_stored_boolean(Some(was)).unwrap_or(false)
        }
    })
}

/// Makes every site of these projects due for the sweep that rolls sites up, which a site is
/// otherwise only when one of its devices changes (`NetworkSiteService.markSitesOfProjectsDue`).
/// The change of the statuses stands whether or not this works, and every site comes due by
/// itself in time.
async fn mark_sites_due(pool: Option<&PgPool>, projects: &[Uuid]) {
    let Some(pool) = pool.filter(|_| !projects.is_empty()) else {
        return;
    };
    let marked = sqlx::query(
        r#"UPDATE "NetworkSite"
           SET "nextRollupDueAt" = $2
           WHERE "projectId" = ANY($1::uuid[])
             AND "deletedAt" IS NULL
             AND "nextRollupDueAt" > $2"#,
    )
    .bind(projects)
    .bind(Utc::now())
    .execute(pool)
    .await;
    if let Err(err) = marked {
        tracing::error!(
            error = %err,
            "Could not mark the network sites of projects due after their monitor statuses changed."
        );
    }
}

/// Moves deleted monitors that are still in one of `statuses`, which are about to be deleted,
/// to a status their project keeps: the operational one new monitors start in, or else any.
///
/// A deleted monitor keeps its row and the status it was in last, and that would keep the
/// status from being deleted. One a monitor of the project is in is still refused.
async fn move_deleted_monitors_off(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    statuses: &[PgRow],
) -> Result<(), DbError> {
    let Some(pool) = pool else {
        return Ok(());
    };
    let mut by_project: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for status in statuses {
        if let (Some(id), Some(project)) = (uuid_of(status, "_id"), uuid_of(status, "projectId")) {
            by_project.entry(project).or_default().push(id);
        }
    }
    for (project, deleted) in by_project {
        let kept = ctx
            .service
            .find_by(
                ctx.table,
                Map::from_iter([("projectId".to_string(), json!(project))]),
                Some(&columns(["_id", "isOperationalState"])),
                Some(&Map::from_iter([
                    ("priority".to_string(), json!("ASC")),
                    ("createdAt".to_string(), json!("ASC")),
                ])),
                0,
                ou_wire::LIMIT_MAX,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?
            .rows;
        let kept: Vec<(Uuid, bool)> = kept
            .iter()
            .filter_map(|status| {
                let is_operational = status.get("isOperationalState") == Some(&json!(true));
                Some((uuid_of(status, "_id")?, is_operational))
            })
            .filter(|(id, _)| !deleted.contains(id))
            .collect();
        let operational = kept.iter().find(|(_, is_operational)| *is_operational);
        let Some((status, _)) = operational.or(kept.first()) else {
            continue;
        };
        sqlx::query(
            r#"UPDATE "Monitor"
               SET "currentMonitorStatusId" = $1
               WHERE "projectId" = $2
                 AND "deletedAt" IS NOT NULL
                 AND "currentMonitorStatusId" = ANY($3::uuid[])"#,
        )
        .bind(status)
        .bind(project)
        .bind(&deleted)
        .execute(pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
    }
    Ok(())
}

impl StateListHooks {
    fn pool<'a>(&'a self, ctx: HookContext<'a>) -> Option<&'a PgPool> {
        self.postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
    }

    fn keeps_monitor_statuses(&self) -> bool {
        self.service.extra == ExtraCheck::MonitorStatus
    }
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
        let pool = self.pool(ctx);
        if let Some(placement) = on_create.carry_forward.get::<Placement>() {
            state_order_guard::make_room(pool, ctx.table.table_name, placement).await;
        }
        if self.keeps_monitor_statuses() {
            // A site may roll up to the new status.
            mark_sites_due(pool, uuid_of(&created, "projectId").as_slice()).await;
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
        let is_read_by_rollups = COLUMNS_A_SITE_ROLLUP_READS
            .iter()
            .any(|column| update_by.data.contains_key(*column));
        if self.keeps_monitor_statuses() && is_read_by_rollups {
            let [priority, is_operational, is_offline] = COLUMNS_A_SITE_ROLLUP_READS;
            let select = columns(["_id", "projectId", priority, is_operational, is_offline]);
            let statuses = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(StatusesBeforeWrite(statuses)),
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
        if let Some(before) = on_update.carry_forward.take::<StatusesBeforeWrite>() {
            let data = &on_update.update_by.data;
            let projects = before.projects(updated_ids, |status| {
                changes_what_site_rollups_read(status, data)
            });
            mark_sites_due(self.pool(ctx), &projects).await;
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
        _changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        if self.keeps_monitor_statuses() {
            // Its priority changed, and those of the statuses it moved past.
            mark_sites_due(self.pool(ctx), uuid_of(row, "projectId").as_slice()).await;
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

        if self.keeps_monitor_statuses() {
            let select = columns(["_id", "projectId"]);
            let statuses = ctx
                .service
                .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
                .await?;
            move_deleted_monitors_off(ctx, self.pool(ctx), &statuses).await?;
            return Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(StatusesBeforeWrite(statuses)),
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
        if let Some(before) = on_delete.carry_forward.take::<StatusesBeforeWrite>() {
            // A site that rolled up to it holds no status now, or rolls up to another.
            let projects = before.projects(deleted_ids, |_| true);
            mark_sites_due(self.pool(ctx), &projects).await;
        }
        Ok(())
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
    taken_by_archived: Some(|name| {
        archivable_value_guard::archived_namesake_refusal(&archivable_values::LABEL, name)
    }),
    renamed_together: LABELS_RENAMED_TOGETHER_REFUSAL,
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
