//! Hooks of the on-call rules (`AlertOnCallRuleService.ts`, `IncidentOnCallRuleService.ts`,
//! `AlertEpisodeOnCallRuleService.ts`, `IncidentEpisodeOnCallRuleService.ts`):
//!
//! - what a rule says about when it pages can be followed ([`when_to_page`]);
//! - an alert rule's Alert Owner conditions name people and teams of its own project
//!   (`RuleCriteriaOwnerIds.ts`);
//! - an alert or incident rule set to another When to Page, disabled or deleted no longer lets
//!   OneUptime AI respond first, and the pages AI holds for its policies go to people at once
//!   (`AiFirstResponderRules.ts`).

mod when_to_page;

use super::project_id_of;
use crate::deps::AiFirstResponderHandoffRelay;
use crate::js;
use async_trait::async_trait;
use ou_db_pg::metadata::find_table;
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedRelay};
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use uuid::Uuid;
use when_to_page::AFTER_ONEUPTIME_AI;

/// The field of an alert rule's conditions that names people and teams.
const OWNERS_FIELD: &str = "alertOwners";

/// At most how many rows of a project a lookup reads.
const LIMIT_PER_PROJECT: u32 = 10_000;

/// Why the pages AI held go to people, on each page's run.
const RULE_STOPPED_HOLDING: &str = "The on-call rule no longer lets OneUptime AI respond first.";

/// What sets one table of on-call rules apart from the others.
#[derive(Debug, Clone, Copy)]
pub(super) struct OnCallRuleKind {
    /// The table linking a rule to its policies, and its column of the rule, for the kinds
    /// that let OneUptime AI respond first: it investigates alerts and incidents, not episodes.
    ai_holds_through: Option<(&'static str, &'static str)>,
    /// Whether its conditions may name the owners of what it matches.
    names_owners: bool,
}

impl OnCallRuleKind {
    pub(super) const ALERT: Self = Self {
        ai_holds_through: Some(("AlertOnCallRuleOnCallDutyPolicy", "alertOnCallRuleId")),
        names_owners: true,
    };

    pub(super) const INCIDENT: Self = Self {
        ai_holds_through: Some(("IncidentOnCallRuleOnCallDutyPolicy", "incidentOnCallRuleId")),
        names_owners: false,
    };

    pub(super) const EPISODE: Self = Self {
        ai_holds_through: None,
        names_owners: false,
    };
}

#[derive(Debug, Clone)]
pub(super) struct OnCallRuleHooks {
    pub(super) kind: OnCallRuleKind,
    pub(super) handoff: AiFirstResponderHandoffRelay,
    pub(super) run_feed: OnCallRunFeedRelay,
}

// ============================================================================
// Alert Owner conditions
// ============================================================================

fn is_owner_filter(filter: &Value) -> bool {
    filter.get("field").and_then(Value::as_str) == Some(OWNERS_FIELD)
}

fn owner_filters(criteria: Option<&Value>) -> impl Iterator<Item = &Value> {
    criteria
        .and_then(|criteria| criteria.get("filters")?.as_array())
        .into_iter()
        .flatten()
        .filter(|filter| is_owner_filter(filter))
}

/// An id as the database writes one.
fn as_stored(id: &str) -> String {
    js::trim(id).to_lowercase()
}

/// Every id the owner conditions name.
fn owner_ids_named(criteria: Option<&Value>) -> HashSet<String> {
    owner_filters(criteria)
        .filter_map(|filter| filter.get("value"))
        .flat_map(|value| match value {
            Value::Array(ids) => ids.iter().collect(),
            id => vec![id],
        })
        .filter_map(Value::as_str)
        .map(as_stored)
        .collect()
}

/// Holds the owner conditions of `criteria` to the project's own teams and members, but for the
/// ids in `kept`: those a rule named already, one since removed from the project among them.
/// Each id is written back as the database writes ids.
async fn check_owners_named(
    ctx: HookContext<'_>,
    project_id: &str,
    criteria: &mut Value,
    kept: &HashSet<String>,
) -> Result<(), DbError> {
    let mut to_find: Vec<String> = Vec::new();
    let filters = criteria.get_mut("filters").and_then(Value::as_array_mut);
    for filter in filters.into_iter().flatten().filter(|f| is_owner_filter(f)) {
        let Some(Value::Array(value)) = filter.get_mut("value") else {
            continue;
        };
        let ids: Vec<String> = value
            .iter()
            .filter_map(Value::as_str)
            .map(as_stored)
            .collect();
        *value = ids.iter().map(|id| json!(id)).collect();
        // Whether they are ids at all is the conditions' own check.
        to_find.extend(
            ids.into_iter()
                .filter(|id| !kept.contains(id) && Uuid::parse_str(id).is_ok()),
        );
    }
    let mut found = HashSet::new();
    for (table, column) in [("Team", "_id"), ("TeamMember", "userId")] {
        let ids: BTreeSet<&String> = to_find.iter().filter(|id| !found.contains(*id)).collect();
        if !ids.is_empty() {
            found.extend(ids_of_project(ctx, project_id, table, column, &ids).await?);
        }
    }
    match to_find.iter().find(|id| !found.contains(*id)) {
        None => Ok(()),
        Some(id) => Err(DbError::BadData(format!(
            "An owner condition names a person or team that is not in this project: {id}. Pick people and teams of the project."
        ))),
    }
}

/// Those of `ids` that `column` of the project's rows of `table` holds.
async fn ids_of_project(
    ctx: HookContext<'_>,
    project_id: &str,
    table: &str,
    column: &str,
    ids: &BTreeSet<&String>,
) -> Result<Vec<String>, DbError> {
    let Some(table) = find_table(table) else {
        return Ok(Vec::new());
    };
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        (
            column.to_string(),
            json!({"_type": "Includes", "value": ids}),
        ),
    ]);
    let select = Map::from_iter([(column.to_string(), Value::Bool(true))]);
    let props = InteractionProps::root();
    let found = ctx
        .service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            &props,
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| row.get(column).and_then(relation_id::read))
        .map(|id| as_stored(&id))
        .collect())
}

// ============================================================================
// The pages OneUptime AI holds
// ============================================================================

/// A policy a rule pages, with the rule's project.
#[derive(Debug, Clone, Copy)]
struct RulePolicy {
    rule_id: Uuid,
    project_id: Uuid,
    policy_id: Uuid,
}

/// Whether an update to the rule stops it holding pages for OneUptime AI.
fn is_stopping_holds(written: &PgRow) -> bool {
    written
        .get("whenToPage")
        .is_some_and(|when| when != AFTER_ONEUPTIME_AI)
        || written.get("isEnabled") == Some(&Value::Bool(false))
}

impl OnCallRuleHooks {
    /// The policies of these rules, deleted or not.
    async fn policies_of(
        &self,
        ctx: HookContext<'_>,
        rule_ids: &[Uuid],
    ) -> Result<Vec<RulePolicy>, DbError> {
        let (Some((links, rule_column)), Some(pool)) =
            (self.kind.ai_holds_through, ctx.service.primary_pool())
        else {
            return Ok(Vec::new());
        };
        let rules = ctx.table.table_name;
        let policies: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT rule."_id", rule."projectId", link."onCallDutyPolicyId"
               FROM "{rules}" rule JOIN "{links}" link ON link."{rule_column}" = rule."_id"
               WHERE rule."_id" = ANY($1)"#
        )))
        .bind(rule_ids)
        .fetch_all(pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
        Ok(policies
            .into_iter()
            .map(|(rule_id, project_id, policy_id)| RulePolicy {
                rule_id,
                project_id,
                policy_id,
            })
            .collect())
    }

    /// Hands the pages AI holds for these policies to people. A run does not say which rule
    /// held it, so every hold of the policies goes. Never fails: the rules are written already.
    async fn hand_off(&self, ctx: HookContext<'_>, policies: &[RulePolicy]) {
        let mut by_project: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for policy in policies {
            by_project
                .entry(policy.project_id)
                .or_default()
                .insert(policy.policy_id);
        }
        for (project_id, policy_ids) in by_project {
            let policy_ids: Vec<Uuid> = policy_ids.into_iter().collect();
            if let Some(handoff) = self.handoff.get() {
                handoff
                    .hand_off_for_policies(project_id, &policy_ids, RULE_STOPPED_HOLDING)
                    .await;
                continue;
            }
            let Some(pool) = ctx.service.primary_pool() else {
                continue;
            };
            match start_held_runs(pool, project_id, &policy_ids).await {
                Ok(run_ids) => {
                    for run_id in run_ids {
                        self.run_feed
                            .tell_run(run_id, OnCallRunFeedNews::StartedFromWaiting)
                            .await;
                    }
                }
                Err(err) => tracing::error!(
                    project_id = %project_id,
                    error = %err,
                    "OneUptime AI could not hand off the pages it holds for changed on-call rules"
                ),
            }
        }
    }
}

/// Starts every run of these policies that waits for OneUptime AI: the worker that pages the
/// runs whose time has come (`OnCallDutyPolicyExecutionLog:ExecutePendingExecutions`) pages it.
async fn start_held_runs(
    pool: &PgPool,
    project_id: Uuid,
    policy_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Scheduled',
               "statusMessage" = 'Execution started.',
               "pagingStartsAt" = NOW(),
               "aiHoldOutcome" = 'Handed off',
               "pagingStartedEarlyReason" = $3,
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "projectId" = $1 AND "onCallDutyPolicyId" = ANY($2)
             AND "status" = 'Waiting' AND "aiHoldOutcome" = 'Holding'
             AND "deletedAt" IS NULL
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(policy_ids)
    .bind(RULE_STOPPED_HOLDING)
    .fetch_all(pool)
    .await
}

fn uuid_of(row: &PgRow, column: &str) -> Option<Uuid> {
    let id = row.get(column).and_then(relation_id::read)?;
    Uuid::parse_str(id.trim()).ok()
}

#[async_trait]
impl ModelHooks for OnCallRuleHooks {
    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        when_to_page::check_create(&mut create_by.data, self.kind.ai_holds_through.is_some())
    }

    async fn check_update_before_references(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        when_to_page::check_update(ctx, update_by, self.kind.ai_holds_through.is_some()).await
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // OneUptime's own writes name what they found themselves.
        if self.kind.names_owners && !create_by.props.is_root {
            let project_id = project_id_of(&create_by.data, &create_by.props);
            let criteria = create_by.data.get_mut("criteria");
            if let (Some(project_id), Some(criteria)) = (project_id, criteria) {
                check_owners_named(ctx, &project_id, criteria, &HashSet::new()).await?;
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let names_owners = self.kind.names_owners
            && !update_by.props.is_root
            && owner_filters(update_by.data.get("criteria"))
                .next()
                .is_some();
        if names_owners {
            let select = Map::from_iter(
                ["projectId", "criteria"].map(|column| (column.to_string(), Value::Bool(true))),
            );
            let rules = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if let Some(criteria) = update_by.data.get_mut("criteria") {
                for rule in &rules {
                    if let Some(project_id) = rule.get("projectId").and_then(relation_id::read) {
                        let kept = owner_ids_named(rule.get("criteria"));
                        check_owners_named(ctx, &project_id, criteria, &kept).await?;
                    }
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if self.kind.ai_holds_through.is_none()
            || updated_ids.is_empty()
            || !is_stopping_holds(&on_update.update_by.data)
        {
            return Ok(());
        }
        match self.policies_of(ctx, updated_ids).await {
            Ok(policies) => self.hand_off(ctx, &policies).await,
            Err(err) => tracing::error!(
                table = ctx.table.table_name,
                error = %err,
                "Could not read the policies of changed on-call rules; the pages OneUptime AI holds for them wait for their time to run out"
            ),
        }
        Ok(())
    }

    /// The policies of the rules a delete removes, read while they are there, with the delete
    /// held to them. The pages go to people once it has removed them.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if self.kind.ai_holds_through.is_none() {
            return Ok(OnDelete::new(delete_by));
        }
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let rules = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let rule_ids: Vec<Uuid> = rules
            .iter()
            .filter_map(|rule| uuid_of(rule, "_id"))
            .collect();
        let policies = self.policies_of(ctx, &rule_ids).await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(policies),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let policies = on_delete.carry_forward.take::<Vec<RulePolicy>>();
        let mut policies = policies.unwrap_or_default();
        policies.retain(|policy| deleted_ids.contains(&policy.rule_id));
        self.hand_off(ctx, &policies).await;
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
