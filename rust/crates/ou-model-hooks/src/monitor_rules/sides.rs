//! What the rules match, and the SLO they fill: a monitor, a monitor group, a label and an SLO
//! each have the rules synced when a change of theirs can change what a rule matches.

use super::slos::{slos_with_rules, SloMonitors};
use super::status_pages::{MONITORS, MONITOR_GROUPS};
use super::{after, bad, id_of, ids_of, select, writes_any};
use crate::feed::columns;
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, PgService, UpdateBy,
};
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

/// A monitor: SLO rules match its labels, type, name and description, and status page rules all
/// but its type.
#[derive(Debug, Clone)]
pub(super) struct MonitorHooks {
    slos: SloMonitors,
}

impl MonitorHooks {
    /// The hooks, syncing SLOs with `slos`.
    pub(super) fn new(slos: SloMonitors) -> Self {
        Self { slos }
    }
}

#[async_trait]
impl ModelHooks for MonitorHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(id) = id_of(&created, "_id") {
            let by = InteractionProps::root();
            let on_slos = self.slos.sync_monitor(ctx.service, &id).await;
            on_create.steps_left.or_left(
                on_slos.map(|_| ()),
                (),
                "a new monitor could not be put on the SLOs its rules name",
            );
            let on_pages = MONITORS.sync_record(ctx.service, &id, &by).await;
            on_create.steps_left.or_left(
                on_pages.map(|_| ()),
                (),
                "a new monitor could not be put on the status pages its rules name",
            );
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let update_by = &on_update.update_by;
        let for_pages = writes_any(update_by, &["labels", "name", "description"]);
        let for_slos = for_pages || writes_any(update_by, &["monitorType"]);
        if for_slos {
            for id in updated_ids {
                self.slos
                    .sync_monitor_quietly(ctx.service, &id.to_string())
                    .await;
            }
        }
        if for_pages {
            for id in updated_ids {
                MONITORS
                    .sync_record_quietly(ctx.service, &id.to_string())
                    .await;
            }
        }
        Ok(())
    }
}

/// A monitor group: status page rules match its name and labels.
#[derive(Debug, Clone, Copy)]
pub(super) struct MonitorGroupHooks;

#[async_trait]
impl ModelHooks for MonitorGroupHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(id) = id_of(&created, "_id") {
            let by = InteractionProps::root();
            let on_pages = MONITOR_GROUPS.sync_record(ctx.service, &id, &by).await;
            on_create.steps_left.or_left(
                on_pages.map(|_| ()),
                (),
                "a new monitor group could not be put on the status pages its rules name",
            );
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if writes_any(&on_update.update_by, &["labels", "name"]) {
            for id in updated_ids {
                MONITOR_GROUPS
                    .sync_record_quietly(ctx.service, &id.to_string())
                    .await;
            }
        }
        Ok(())
    }
}

/// How the rules of one table name their labels.
struct LabelledRules {
    table: &'static str,
    /// The list, which a condition names too.
    labels: &'static str,
    /// Where the list is kept, and the column naming the rule there.
    join_table: &'static str,
    rule_column: &'static str,
    /// What is synced of a rule: the rule itself, or the SLO it is of.
    synced: &'static str,
}

const SLO_RULES: LabelledRules = LabelledRules {
    table: "ServiceLevelObjectiveMonitorRule",
    labels: "monitorLabels",
    join_table: "ServiceLevelObjectiveMonitorRuleMonitorLabel",
    rule_column: "serviceLevelObjectiveMonitorRuleId",
    synced: "serviceLevelObjectiveId",
};

const MONITOR_RULES: LabelledRules = LabelledRules {
    table: "StatusPageMonitorRule",
    labels: "monitorLabels",
    join_table: "StatusPageMonitorRuleMonitorLabel",
    rule_column: "statusPageMonitorRuleId",
    synced: "_id",
};

const MONITOR_GROUP_RULES: LabelledRules = LabelledRules {
    table: "StatusPageMonitorGroupRule",
    labels: "monitorGroupLabels",
    join_table: "StatusPageMonitorGroupRuleMonitorGroupLabel",
    rule_column: "statusPageMonitorGroupRuleId",
    synced: "_id",
};

impl LabelledRules {
    /// What to sync once `labels` are gone: what the rules that name one of them, in their list
    /// or in a condition, are synced by. None when it cannot be read, which is logged.
    async fn naming(&self, pool: &PgPool, labels: &[String]) -> Vec<String> {
        let Self {
            table,
            labels: column,
            join_table,
            rule_column,
            synced,
        } = self;
        let sql = format!(
            r#"SELECT DISTINCT r."{synced}"::text FROM "{table}" r
               WHERE r."deletedAt" IS NULL AND (
                   EXISTS (SELECT 1 FROM "{join_table}" l
                           WHERE l."{rule_column}" = r."_id" AND l."labelId"::text = ANY($1))
                   OR EXISTS (
                       SELECT 1 FROM jsonb_path_query(r."criteria", '$.filters[*]') asked
                       WHERE asked->>'field' = '{column}'
                         AND jsonb_typeof(asked->'value') = 'array' AND asked->'value' ?| $1))"#
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(labels)
            .fetch_all(pool)
            .await
            .unwrap_or_else(|error| {
                tracing::error!("the {table}s naming a deleted label could not be read: {error}");
                Vec::new()
            })
    }
}

/// A label: deleting it takes it off the rules that name it, with no write of theirs, so they
/// are synced once it is gone.
#[derive(Debug, Clone)]
pub(super) struct LabelHooks {
    slos: SloMonitors,
}

impl LabelHooks {
    /// The hooks, syncing SLOs with `slos`.
    pub(super) fn new(slos: SloMonitors) -> Self {
        Self { slos }
    }
}

/// What to sync once labels are gone.
#[derive(Default)]
struct NamedLabels {
    slos: Vec<String>,
    monitor_rules: Vec<String>,
    monitor_group_rules: Vec<String>,
}

#[async_trait]
impl ModelHooks for LabelHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let labels: Vec<String> = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &columns(&["_id"]))
            .await?
            .iter()
            .filter_map(|label| id_of(label, "_id"))
            .collect();
        let mut named = NamedLabels::default();
        if let (Some(pool), false) = (self.slos.pool(ctx.service), labels.is_empty()) {
            named = NamedLabels {
                slos: SLO_RULES.naming(pool, &labels).await,
                monitor_rules: MONITOR_RULES.naming(pool, &labels).await,
                monitor_group_rules: MONITOR_GROUP_RULES.naming(pool, &labels).await,
            };
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(named),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(named) = on_delete.carry_forward.take::<NamedLabels>() else {
            return Ok(());
        };
        for slo in &named.slos {
            self.slos.sync_slo_quietly(ctx.service, slo).await;
        }
        for rule in &named.monitor_rules {
            MONITORS.sync_rule_quietly(ctx.service, rule).await;
        }
        for rule in &named.monitor_group_rules {
            MONITOR_GROUPS.sync_rule_quietly(ctx.service, rule).await;
        }
        Ok(())
    }
}

/// An SLO: its rules fill it from its first moment, its monitors are its rules' to change while
/// one is enabled, and the older "Auto-Add Monitors With Labels" list still written by older
/// servers, forms and API clients becomes a rule.
#[derive(Debug, Clone)]
pub(super) struct SloHooks {
    slos: SloMonitors,
}

/// The SLOs an update writes the older list of, as they were before it.
struct BeforeLabels(Vec<PgRow>);

impl SloHooks {
    /// The hooks, syncing SLOs with `slos`.
    pub(super) fn new(slos: SloMonitors) -> Self {
        Self { slos }
    }

    /// While an SLO has an enabled rule, a person may only take off a monitor a person attached
    /// (`assertMonitorEditRespectsMonitorRules`): one added by hand would not be the rules', and
    /// one a rule attached would come back at the next sync.
    async fn check_monitors_edit(
        &self,
        service: &PgService,
        slos: &[PgRow],
        update_by: &UpdateBy,
    ) -> Result<(), DbError> {
        let ids: Vec<String> = slos.iter().filter_map(|slo| id_of(slo, "_id")).collect();
        let ruled = slos_with_rules(service, &ids, true).await?;
        for slo in slos {
            if !id_of(slo, "_id").is_some_and(|id| ruled.contains(&id)) {
                continue;
            }
            let has: BTreeSet<String> = ids_of(slo.get("monitors")).into_iter().collect();
            let next: BTreeSet<String> = ids_of(after(slo, update_by, "monitors").get("monitors"))
                .into_iter()
                .collect();
            if !next.is_subset(&has) {
                return Err(bad("This SLO's monitors are managed by its monitor rules. Disable the rules to add monitors by hand."));
            }
            let takes_off_a_rules = ids_of(slo.get("autoAddedMonitors"))
                .iter()
                .any(|monitor| has.contains(monitor) && !next.contains(monitor));
            if takes_off_a_rules {
                return Err(bad("A monitor rule attached this monitor, so removing it by hand would not stick: the rule would attach it again. Change or disable the rule to detach it."));
            }
        }
        Ok(())
    }

    /// Acts on a write of the older list (`applyDeprecatedMonitorLabelWrite`): an SLO with any
    /// rule is decided by them, and keeps its monitors; another has the list become its rule, and
    /// is synced. A list sent again as it was becomes one only while an older server's monitors
    /// are attached by it, so saving an old form brings no deleted rule back.
    async fn apply_label_list(
        &self,
        service: &PgService,
        slos: &[PgRow],
        update_by: &UpdateBy,
    ) -> Result<(), DbError> {
        let ids: Vec<String> = slos.iter().filter_map(|slo| id_of(slo, "_id")).collect();
        let ruled = slos_with_rules(service, &ids, false).await?;
        let labels_of = |slo: &PgRow| -> BTreeSet<String> {
            ids_of(slo.get("monitorLabels")).into_iter().collect()
        };
        for slo in slos {
            let (Some(id), Some(project)) = (id_of(slo, "_id"), id_of(slo, "projectId")) else {
                continue;
            };
            let written = labels_of(&after(slo, update_by, "monitorLabels"));
            let is_changed = written != labels_of(slo);
            if ruled.contains(&id) {
                if is_changed {
                    tracing::warn!(
                        "a change of the older \"Auto-Add Monitors With Labels\" list of SLO {id} does nothing: its monitor rules decide which monitors it measures"
                    );
                }
                continue;
            }
            if !written.is_empty() {
                let slos = BTreeSet::from([id.clone()]);
                let adopted = self
                    .slos
                    .adopt_label_lists(service, &project, &slos, !is_changed)
                    .await;
                if let Err(error) = adopted {
                    // A sync without its rule would let go what the list attached.
                    tracing::error!(
                        "the older label list of SLO {id} could not become a rule; its monitors are not synced this time: {error}"
                    );
                    continue;
                }
            }
            self.slos.sync_slo_quietly(service, &id).await;
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for SloHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let (Some(id), Some(project)) = (id_of(&created, "_id"), id_of(&created, "projectId"))
        else {
            return Ok(created);
        };
        let CreateBy { data, .. } = &on_create.create_by;
        if !ids_of(data.get("monitorLabels")).is_empty() {
            let slos = BTreeSet::from([id.clone()]);
            let adopted = self
                .slos
                .adopt_label_lists(ctx.service, &project, &slos, false)
                .await;
            if let Err(error) = adopted {
                tracing::error!(
                    "the older label list of SLO {id} could not become a rule: {error}"
                );
            }
        }
        self.slos.sync_slo_quietly(ctx.service, &id).await;
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // The sync itself writes an SLO's monitors as OneUptime.
        let edits_monitors = !update_by.props.is_root && writes_any(&update_by, &["monitors"]);
        let writes_labels = writes_any(&update_by, &["monitorLabels"]);
        if !edits_monitors && !writes_labels {
            return Ok(OnUpdate::new(update_by));
        }
        let lists = ["monitors", "autoAddedMonitors", "monitorLabels"];
        let slos = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "projectId"], &lists),
            )
            .await?;
        if edits_monitors {
            self.check_monitors_edit(ctx.service, &slos, &update_by)
                .await?;
        }
        if !writes_labels {
            return Ok(OnUpdate::new(update_by));
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(BeforeLabels(slos)),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(BeforeLabels(mut slos)) = on_update.carry_forward.take::<BeforeLabels>() else {
            return Ok(());
        };
        slos.retain(|slo| {
            id_of(slo, "_id").is_some_and(|id| updated_ids.iter().any(|up| up.to_string() == id))
        });
        let applied = self
            .apply_label_list(ctx.service, &slos, &on_update.update_by)
            .await;
        if let Err(error) = applied {
            tracing::error!("a write of SLOs' older label lists could not be applied: {error}");
        }
        Ok(())
    }
}
