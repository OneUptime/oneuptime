//! The hooks of a project's lists of incident and alert states, incident and alert
//! severities, and postmortem statuses (Node's `IncidentStateService`, `AlertStateService`,
//! `IncidentSeverityService`, `AlertSeverityService` and `IncidentPostmortemStatusService`).
//!
//! The five services run the same two shared guards (`ou_model_hooks`'s `state_order_guard`
//! and `archivable_value_guard`), in the same order, and differ only in their words and in
//! which guards hold their updates, moves and deletes:
//!
//! - a state or a postmortem status keeps its list's built-in rows in order, and a project
//!   always has one of each;
//! - a severity has no built-in rows: an update of one is held to the archivable rules
//!   alone, and a delete of one pauses the team compliance rules it leaves with no severity
//!   (`TeamComplianceSettingService.getRulesScopedToAnyOf` and
//!   `pauseRulesLeftWithoutSeverities`).

use super::{columns, id_of, object, refuse, table, LIMIT_PER_PROJECT};
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, MovedRow, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_model_hooks::archivable_value_guard;
use ou_model_hooks::archivable_values::{self, ArchivableValueDefinition};
use ou_model_hooks::js;
use ou_model_hooks::state_order::{self, StateListDefinition};
use ou_model_hooks::state_order_guard::{self, Placement};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Registers the hooks of the five lists.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    postgres: Option<&PgPool>,
) -> Result<(), HookRegistryError> {
    for service in SERVICES {
        let hooks = ListHooks {
            service,
            postgres: postgres.cloned(),
        };
        registry.register(service.table_name, Arc::new(hooks))?;
    }
    Ok(())
}

/// The team compliance rules scoped by one kind of severity (`ComplianceSeverityKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ComplianceScope {
    /// The rule types scoped by severities of this kind (`ComplianceRule.getSeverityKind`).
    rule_types: [&'static str; 2],
    /// The relation a rule holds its severities of this kind in.
    severities_column: &'static str,
    /// What the severities are of, for the log.
    noun: &'static str,
}

impl ComplianceScope {
    /// Whether `rule` is one of these: its type is scoped by severities of this kind.
    fn holds(&self, rule: &PgRow) -> bool {
        let rule_type = rule.get("ruleType").and_then(Value::as_str);
        rule_type.is_some_and(|rule_type| self.rule_types.contains(&rule_type))
    }

    /// The severity ids of this kind `rule` holds, each once, trimmed and in lower case
    /// (`getSeverityIdsOfKind`, `getIds`).
    fn severity_ids(&self, rule: &PgRow) -> Vec<String> {
        let items = rule.get(self.severities_column).and_then(Value::as_array);
        let mut ids: Vec<String> = items
            .into_iter()
            .flatten()
            .filter_map(|item| item.get("_id").or_else(|| item.get("id")))
            .filter_map(Value::as_str)
            .map(|id| js::trim(id).to_lowercase())
            .filter(|id| !id.is_empty())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }
}

/// An incident severity's (`ComplianceSeverityKind.Incident`).
const INCIDENT_RULES: ComplianceScope = ComplianceScope {
    rule_types: ["HasIncidentOnCallRules", "HasIncidentEpisodeOnCallRules"],
    severities_column: "incidentSeverities",
    noun: "incident",
};

/// An alert severity's (`ComplianceSeverityKind.Alert`).
const ALERT_RULES: ComplianceScope = ComplianceScope {
    rule_types: ["HasAlertOnCallRules", "HasAlertEpisodeOnCallRules"],
    severities_column: "alertSeverities",
    noun: "alert",
};

/// What a list's Node service runs around its writes.
#[derive(Debug, Clone, Copy)]
struct ListService {
    table_name: &'static str,
    /// Its list (`STATE_LISTS[...]`).
    list: &'static StateListDefinition,
    /// Its archivable kind (`ARCHIVABLE_VALUES[...]`).
    values: &'static ArchivableValueDefinition,
    /// What a delete that names no row is refused with, unless it is OneUptime's.
    delete_names_no_row: &'static str,
    /// Whether its updates, moves and deletes are held to the list's built-in order.
    keeps_order: bool,
    /// For a severity, the team compliance rules its deletes pause.
    compliance: Option<ComplianceScope>,
}

const SERVICES: [ListService; 5] = [
    ListService {
        table_name: "IncidentState",
        list: &state_order::INCIDENT_STATE,
        values: &archivable_values::INCIDENT_STATE,
        delete_names_no_row: "_id should be present when deleting incident states. Please try the delete with objectId",
        keeps_order: true,
        compliance: None,
    },
    ListService {
        table_name: "AlertState",
        list: &state_order::ALERT_STATE,
        values: &archivable_values::ALERT_STATE,
        delete_names_no_row: "_id should be present when deleting alert states. Please try the delete with objectId",
        keeps_order: true,
        compliance: None,
    },
    ListService {
        table_name: "IncidentPostmortemStatus",
        list: &state_order::INCIDENT_POSTMORTEM_STATUS,
        values: &archivable_values::INCIDENT_POSTMORTEM_STATUS,
        delete_names_no_row: "_id should be present when deleting postmortem statuses. Please try the delete with objectId",
        keeps_order: true,
        compliance: None,
    },
    ListService {
        table_name: "IncidentSeverity",
        list: &state_order::INCIDENT_SEVERITY,
        values: &archivable_values::INCIDENT_SEVERITY,
        delete_names_no_row: "_id should be present when deleting incident severities. Please try the delete with objectId",
        keeps_order: false,
        compliance: Some(INCIDENT_RULES),
    },
    ListService {
        table_name: "AlertSeverity",
        list: &state_order::ALERT_SEVERITY,
        values: &archivable_values::ALERT_SEVERITY,
        delete_names_no_row: "_id should be present when deleting alert severities. Please try the delete with objectId",
        keeps_order: false,
        compliance: Some(ALERT_RULES),
    },
];

/// What a severity's delete hands its success hook: the team compliance rules scoped to any
/// severity it is about to remove (`SeverityDeleteCarryForward`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct SeverityDelete {
    setting_ids: Vec<String>,
}

/// One list's hooks.
struct ListHooks {
    service: ListService,
    /// Where the rows a placed create steps aside are written (`make_room`).
    postgres: Option<PgPool>,
}

#[async_trait]
impl ModelHooks for ListHooks {
    /// A row created without a place goes where its list wants a new one, and a signed-in
    /// create that would put the built-in rows out of order, or archive a value OneUptime
    /// relies on, is refused.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let placement =
            state_order_guard::before_create(ctx, self.service.list, &mut create_by).await?;
        archivable_value_guard::before_create(ctx, self.service.values, &create_by).await?;
        Ok(match placement {
            Some(placement) => {
                OnCreate::with_carry_forward(create_by, CarryForward::new(placement))
            }
            None => OnCreate::new(create_by),
        })
    }

    /// The rows in a placed row's way step aside once it is saved
    /// (`applyListOrderCreatePlan`), and a new incident/alert severity backfills existing
    /// responders' notification rules onto it (`#14414` Finding 7).
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(placement) = on_create.carry_forward.get::<Placement>() {
            let postgres = self.postgres.as_ref();
            state_order_guard::make_room(postgres, ctx.table.table_name, placement).await;
        }
        if self.service.compliance.is_some() {
            if let Some(ref pool) = self.postgres {
                let project_id = id_of(&created, "projectId");
                if let Ok(proj_uuid) = Uuid::parse_str(&project_id) {
                    if let Err(err) =
                        crate::policy_runs::schedule_roster::backfill_notification_rules_for_project(
                            pool, proj_uuid,
                        )
                        .await
                    {
                        tracing::error!(
                            project_id = %proj_uuid,
                            error = %err,
                            "failed to backfill notification rules for new severity"
                        );
                    }
                }
            }
        }
        Ok(created)
    }

    /// A state or a postmortem status keeps its built-in rows in order; every value keeps the
    /// archivable rules.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if self.service.keeps_order {
            state_order_guard::before_update(ctx, self.service.list, &mut update_by).await?;
        }
        archivable_value_guard::before_update(ctx, self.service.values, &mut update_by).await?;
        Ok(OnUpdate::new(update_by))
    }

    /// A move of a state or a postmortem status keeps the built-in rows in order too.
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

    /// A delete names its row, unless it is OneUptime's. A project keeps one row of each
    /// built-in kind; a severity's delete reads the compliance rules scoped to it while
    /// their join rows still say so.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if js::is_falsy(delete_by.query.get("_id")) && !delete_by.props.is_root {
            return refuse(self.service.delete_names_no_row);
        }
        if self.service.keeps_order {
            state_order_guard::before_delete(ctx, self.service.list, &mut delete_by).await?;
        }
        let Some(scope) = self.service.compliance else {
            return Ok(OnDelete::new(delete_by));
        };
        let select = columns(&["_id", "projectId"]);
        let severities = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let setting_ids = rules_scoped_to_any_of(ctx, &scope, &severities).await?;
        let carry_forward = CarryForward::new(SeverityDelete { setting_ids });
        Ok(OnDelete::with_carry_forward(delete_by, carry_forward))
    }

    /// The compliance rules a severity delete left scoped to nothing are paused and marked:
    /// logged, as the delete has happened, when they can't be.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let (Some(scope), Some(carried)) = (
            self.service.compliance,
            on_delete.carry_forward.get::<SeverityDelete>(),
        ) else {
            return Ok(());
        };
        if carried.setting_ids.is_empty() {
            return Ok(());
        }
        let paused = pause_rules_left_without_severities(ctx, &scope, &carried.setting_ids).await;
        if let Err(error) = paused {
            let noun = scope.noun;
            let message = format!("Could not pause the team compliance rules left without a severity by an {noun} severity delete. They now check every {noun} severity until they are edited. {error}");
            tracing::error!("{message}");
        }
        Ok(())
    }
}

/// The marked option of a rule a severity delete left with nothing to check
/// (`SEVERITIES_DELETED_OPTION`).
const SEVERITIES_DELETED_OPTION: &str = "severitiesDeleted";

/// Node's `TeamComplianceSettingService.getRulesScopedToAnyOf`: the rules of `kind` scoped to
/// any of `severities`, read as OneUptime before the delete, while their join rows still say
/// so. Paused rules among them.
async fn rules_scoped_to_any_of(
    ctx: HookContext<'_>,
    scope: &ComplianceScope,
    severities: &[PgRow],
) -> Result<Vec<String>, DbError> {
    let mut by_project: Vec<(String, Vec<String>)> = Vec::new();
    let deleted = severities
        .iter()
        .map(|severity| (id_of(severity, "projectId"), id_of(severity, "_id")))
        .filter(|(project, id)| !project.is_empty() && !id.is_empty());
    for (project, id) in deleted {
        let id = id.to_lowercase();
        match by_project.iter_mut().find(|(known, _)| *known == project) {
            Some((_, ids)) => ids.push(id),
            None => by_project.push((project, vec![id])),
        }
    }
    let rules_table = table("TeamComplianceSetting")?;
    let select = object([
        ("_id", json!(true)),
        ("ruleType", json!(true)),
        ("incidentSeverities", json!({"_id": true})),
        ("alertSeverities", json!({"_id": true})),
    ]);
    let root = InteractionProps::root();
    let mut setting_ids = Vec::new();
    for (project_id, deleted) in by_project {
        let query = object([
            ("projectId", json!(project_id)),
            (
                "ruleType",
                json!({"_type": "Includes", "value": scope.rule_types}),
            ),
        ]);
        let rules = ctx
            .service
            .find_by(
                rules_table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &root,
                false,
            )
            .await?;
        let scoped = rules.rows.iter().filter(|rule| {
            scope.holds(rule)
                && scope
                    .severity_ids(rule)
                    .iter()
                    .any(|id| deleted.contains(id))
        });
        setting_ids.extend(scoped.map(|rule| id_of(rule, "_id")));
    }
    Ok(setting_ids)
}

/// Node's `TeamComplianceSettingService.pauseRulesLeftWithoutSeverities`: of `setting_ids`,
/// the rules of `kind` now left with no severity of it are paused and marked, each keeping its
/// other options - read again, so a rule whose severity survived stays as it is. Written as
/// OneUptime, one write per set of options.
async fn pause_rules_left_without_severities(
    ctx: HookContext<'_>,
    scope: &ComplianceScope,
    setting_ids: &[String],
) -> Result<(), DbError> {
    let rules_table = table("TeamComplianceSetting")?;
    let select = object([
        ("_id", json!(true)),
        ("ruleType", json!(true)),
        ("enabled", json!(true)),
        ("options", json!(true)),
        ("incidentSeverities", json!({"_id": true})),
        ("alertSeverities", json!({"_id": true})),
    ]);
    let query = object([("_id", json!({"_type": "Includes", "value": setting_ids}))]);
    let root = InteractionProps::root();
    let rules = ctx
        .service
        .find_by(
            rules_table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            &root,
            false,
        )
        .await?;
    // Rule ids by the options they are written with, marked.
    let mut to_pause: Vec<(Map<String, Value>, Vec<String>)> = Vec::new();
    let left_without = rules
        .rows
        .iter()
        .filter(|rule| scope.holds(rule) && scope.severity_ids(rule).is_empty());
    for rule in left_without {
        let mut options = rule
            .get("options")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let is_marked = options.get(SEVERITIES_DELETED_OPTION) == Some(&Value::Bool(true));
        let is_paused = rule.get("enabled") == Some(&Value::Bool(false));
        if is_paused && is_marked {
            continue;
        }
        options.insert(SEVERITIES_DELETED_OPTION.to_string(), Value::Bool(true));
        let id = id_of(rule, "_id");
        match to_pause.iter_mut().find(|(known, _)| *known == options) {
            Some((_, ids)) => ids.push(id),
            None => to_pause.push((options, vec![id])),
        }
    }
    for (options, ids) in to_pause {
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let query = object([("_id", json!({"_type": "Includes", "value": ids}))]);
        let pause = object([
            ("enabled", json!(false)),
            ("options", Value::Object(options)),
        ]);
        let mut update_by = UpdateBy::new(query, pause, root.clone());
        update_by.limit = limit;
        ctx.service.update_by(rules_table, update_by).await?;
    }
    Ok(())
}
