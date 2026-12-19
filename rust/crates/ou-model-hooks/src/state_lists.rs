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
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, MovedRow, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Maximum response target in minutes for `SecurityCasePriority` (`365 * 24 * 60` = 1 year),
/// matching `MAX_SECURITY_CASE_TARGET_IN_MINUTES` in `SecurityCaseTargets.ts`.
pub const MAX_SECURITY_CASE_TARGET_IN_MINUTES: i64 = 365 * 24 * 60;

/// Extra table-specific checks on top of the shared state-order and archivable-value guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExtraCheck {
    None,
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
        extra: ExtraCheck::None,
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

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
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
        .count_by(ref_table, query, None, &root_no_hooks(), false)
        .await?
        .count)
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
        if let Some(placement) = on_create.carry_forward.get::<Placement>() {
            state_order_guard::make_room(self.postgres.as_ref(), ctx.table.table_name, placement)
                .await;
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
        Ok(OnUpdate::new(update_by))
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
