mod declaration;
mod records_db;

pub(super) use declaration::*;
pub(super) use records_db::*;
pub(crate) use records_db::{resolve_open_slo_records, SloRecordsDb};

use super::*;
use crate::dashboards_integrations::resolve_in_progress_maintenance_state_ids;
use crate::slo_feed::{
    deployment_gate_changed_feed_parts, deployment_gate_color, format_policy_tier_threshold,
    policy_tier_changed_feed_parts, policy_tier_color, post_slo_feed_item,
    read_policy_tier_threshold, slo_feed_chat_markdown, slo_status_color,
    status_changed_feed_parts, text, to_slo_feed_markdown, PolicyTierChangedFeedInput,
    SloFeedDeploymentGate, SloFeedItemInput, SloFeedPolicyTier, SloFeedRequestBudget,
    ERROR_BUDGET_POLICY_DEPLOYMENTS_ALLOWED, ERROR_BUDGET_POLICY_DEPLOYMENTS_FROZEN,
    ERROR_BUDGET_POLICY_TIER_CHANGED, GREEN_500, RED_500, STATUS_CHANGED,
};
use crate::slo_metrics::{save_slo_guard_metrics, SloMetricSubject};
use crate::slo_notifications::{
    error_budget_policy_changes, post_slo_policy_change, DeploymentGateTransition,
};
use crate::slo_templates::{
    burn_rate_description_template, SloBuiltInTemplates, SloRecordCopy, SloTemplateBurnRate,
    SloTemplateContext, SloTemplatePolicyTier, SloTemplateVariables,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::{state_order, DashboardUrl};
use ou_monitor::records::RecordKind;
use ou_schema_ir::PgTableDescriptor;
use ou_workers::executors::owner_notifications::resolve_resource_owners;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// Marks the evaluation's cadence (`lastEvaluatedAt`, `nextEvaluationAt`), first and
/// without hooks, as Node's `updateColumnsByIdWithoutHooks` does: worker bookkeeping no
/// workflow or open page follows.
pub(super) async fn stamp_cadence(
    pool: &PgPool,
    slo_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "ServiceLevelObjective"
           SET "lastEvaluatedAt" = $2, "nextEvaluationAt" = $3
           WHERE "_id" = $1"#,
    )
    .bind(slo_id)
    .bind(now)
    .bind(now + Duration::minutes(SLO_EVALUATION_CADENCE_MINUTES))
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to stamp the evaluation of SLO {slo_id}: {err}"))?;
    Ok(())
}

/// Whether the SLO is still enabled and unarchived now (`isSloStillEvaluated`): the sweep
/// read a snapshot, and an SLO turned off since is left as it was.
pub(super) async fn is_slo_still_evaluated(pool: &PgPool, slo_id: Uuid) -> Result<bool, String> {
    let flags: Option<(Option<bool>, Option<bool>)> = sqlx::query_as(
        r#"SELECT "isEnabled", "isArchived" FROM "ServiceLevelObjective"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(slo_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Failed to read whether SLO {slo_id} is still evaluated: {err}"))?;
    Ok(matches!(flags, Some((Some(true), Some(false)))))
}

pub(super) fn log_slo_no_longer_evaluated(project_id: Uuid, slo_id: Uuid) {
    tracing::debug!(
        slo_id = %slo_id,
        project_id = %project_id,
        "Slo:EvaluateSlos - Skipping SLO {slo_id}: it was disabled, archived or deleted after this sweep started, so this evaluation writes nothing for it."
    );
}

/// Tells open pages that an evaluation changed the SLO's numbers or its status: its page and
/// the list of SLOs read it again.
pub(super) async fn tell_open_pages_of_slo(deps: &ExecutorDeps, project_id: Uuid, slo_id: Uuid) {
    if let Some(table) = find_table("ServiceLevelObjective") {
        deps.service
            .tell_open_pages_of_update(table, slo_id, project_id)
            .await;
    }
}

/// A guard that stops the measurement (`setGuardStatusAndResolveOpenAlerts`): Waiting,
/// Misconfigured or Paused, and why.
pub(super) struct SloGuard<'a> {
    pub(super) deps: &'a ExecutorDeps,
    pub(super) project_id: Uuid,
    pub(super) slo_id: Uuid,
    pub(super) stored_status: &'a str,
    pub(super) metric_subject: &'a SloMetricSubject<'a>,
    pub(super) target_percentage: f64,
    pub(super) slo_markdown_link: &'a MarkdownText,
    pub(super) now: DateTime<Utc>,
}

impl SloGuard<'_> {
    /// Gives the SLO `status`, for `reason`. On the transition only, and only while the SLO
    /// is still evaluated: the target metric, the burn rate rules' open alerts and incidents
    /// resolved (nothing new can be raised while the SLO is not measured), then the status
    /// and its StatusChanged item - in that order, so a resolve that fails is tried again on
    /// the next tick. The error budget policy's tier and the deploy gate stay as they were:
    /// an unmeasured budget is not a recovered one. An unchanged status posts only the target.
    pub(super) async fn apply(&self, status: &str, reason: &str) -> Result<(), String> {
        if self.stored_status == status {
            save_slo_guard_metrics(self.deps, self.metric_subject, Some(self.target_percentage))
                .await;
            return Ok(());
        }
        if !is_slo_still_evaluated(&self.deps.pool, self.slo_id).await? {
            log_slo_no_longer_evaluated(self.project_id, self.slo_id);
            return Ok(());
        }
        save_slo_guard_metrics(self.deps, self.metric_subject, Some(self.target_percentage)).await;
        resolve_open_records_of_slo_sources(
            SloRecordsDb::of(self.deps),
            SourceKind::BurnRateRule,
            self.project_id,
            self.slo_id,
            SLO_DISABLED_OR_DELETED_ROOT_CAUSE,
        )
        .await?;
        sqlx::query(
            r#"UPDATE "ServiceLevelObjective" SET "sloStatus" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(self.slo_id)
        .bind(status)
        .execute(&self.deps.pool)
        .await
        .map_err(|err| format!("Failed to set the status of SLO {}: {err}", self.slo_id))?;
        tell_open_pages_of_slo(self.deps, self.project_id, self.slo_id).await;
        let parts = status_changed_feed_parts(
            self.slo_markdown_link,
            Some(self.stored_status),
            status,
            None,
            Some(reason),
        );
        let (feed_info, more) = to_slo_feed_markdown(&parts);
        post_slo_feed_item(
            &self.deps.service,
            SloFeedItemInput {
                project_id: self.project_id,
                slo_id: self.slo_id,
                event_type: STATUS_CHANGED,
                display_color: slo_status_color(status),
                feed_info_in_markdown: feed_info,
                more_information_in_markdown: more,
                posted_at: self.now,
            },
        )
        .await;
        Ok(())
    }
}

/// What a resolve of an SLO's records says closed them when the SLO was disabled or deleted,
/// and a guard's (`SLO_DISABLED_OR_DELETED_ROOT_CAUSE`, the service's own wording, which the
/// guard path never overrides).
pub(crate) const SLO_DISABLED_OR_DELETED_ROOT_CAUSE: &str =
    "Auto-resolved because the Service Level Objective was disabled or deleted.";

/// What a resolve of an SLO's records says closed them when the SLO was archived
/// (`SLO_ARCHIVED_ROOT_CAUSE`).
pub(crate) const SLO_ARCHIVED_ROOT_CAUSE: &str =
    "Auto-resolved because the Service Level Objective was archived.";

/// Resolves what every source of `kind` of the SLO has open, alerts and then incidents, each
/// saying `root_cause`, and forgets that the source had them open without stamping a resolve
/// (`resolveOpenBurnRateAlertsAndIncidentsForSlo`, `resolveOpenPolicyTierAlertsAndIncidentsForSlo`,
/// each with its `clearOpenOutputStateFor...`): nothing just recovered, and a resolve stamp
/// would hold a rule back by its re-fire suppression once the SLO is measured again. Each
/// source is tried, and the first failure is the answer.
pub(crate) async fn resolve_open_records_of_slo_sources(
    db: SloRecordsDb<'_>,
    kind: SourceKind,
    project_id: Uuid,
    slo_id: Uuid,
    root_cause: &str,
) -> Result<(), String> {
    let sql = format!(
        r#"SELECT "_id" FROM "{}"
           WHERE "serviceLevelObjectiveId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        kind.table()
    );
    let source_ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(slo_id)
        .bind(project_id)
        .fetch_all(db.pool)
        .await
        .map_err(|err| format!("Failed to load the {}s of SLO {slo_id}: {err}", kind.noun()))?;
    let both = [
        (SloOutput::Alert, root_cause),
        (SloOutput::Incident, root_cause),
    ];
    let mut first_error = None;
    for source_id in source_ids {
        let resolved = resolve_open_source_records(db, kind, project_id, slo_id, source_id, &both)
            .await
            .first_error;
        let cleared = match resolved {
            None => clear_open_output_state(db, kind, source_id, &SloOutput::BOTH).await,
            Some(err) => Err(err),
        };
        if let Err(err) = cleared {
            tracing::error!(
                slo_id = %slo_id,
                project_id = %project_id,
                "Error resolving open alerts and incidents for {} {source_id} of SLO {slo_id}: {err}",
                kind.noun()
            );
            first_error.get_or_insert(err);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// What [`resolve_open_source_records`] closed, and the first failure.
#[derive(Debug, Default)]
pub(crate) struct SourceRecordsResolved {
    /// The outputs whose open records are all resolved now.
    pub(crate) closed: Vec<SloOutput>,
    /// The first output's failure, if one failed.
    pub(crate) first_error: Option<String>,
}

/// Resolves what the source `source_id` of `kind` has open of each output in `outputs`, each
/// saying its own root cause (`resolveOpenAlertsFor...`, `resolveOpenIncidentsFor...`). The
/// outputs are resolved independently: one that fails costs the other nothing.
pub(crate) async fn resolve_open_source_records(
    db: SloRecordsDb<'_>,
    kind: SourceKind,
    project_id: Uuid,
    slo_id: Uuid,
    source_id: Uuid,
    outputs: &[(SloOutput, &str)],
) -> SourceRecordsResolved {
    let fingerprint = kind.fingerprint(slo_id, source_id);
    let source = format!("SLO {} {source_id}", kind.noun());
    let mut resolved = SourceRecordsResolved::default();
    for (output, root_cause) in outputs {
        match resolve_open_slo_records(db, *output, project_id, &fingerprint, root_cause, &source)
            .await
        {
            Ok(()) => resolved.closed.push(*output),
            Err(err) => {
                resolved.first_error.get_or_insert(err);
            }
        }
    }
    resolved
}

/// Forgets that the source `source_id` of `kind` has `outputs` open, without stamping a
/// resolve and without hooks (`clearOpenOutputState`).
pub(crate) async fn clear_open_output_state(
    db: SloRecordsDb<'_>,
    kind: SourceKind,
    source_id: Uuid,
    outputs: &[SloOutput],
) -> Result<(), String> {
    if outputs.is_empty() {
        return Ok(());
    }
    let columns = outputs
        .iter()
        .map(|output| format!(r#""{}" = NULL"#, output.created_column()))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        r#"UPDATE "{}" SET {columns} WHERE "_id" = $1"#,
        kind.table()
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(source_id)
        .execute(db.pool)
        .await
        .map(|_| ())
        .map_err(|err| {
            format!(
                "Failed to clear the open outputs of {} {source_id}: {err}",
                kind.noun()
            )
        })
}

/// `getBurnRateFingerprint`: the series a burn rate rule's records carry.
pub(super) fn burn_rate_fingerprint(slo_id: Uuid, rule_id: Uuid) -> String {
    format!("slo:{slo_id}:burn-rule:{rule_id}")
}

/// `getPolicyTierFingerprint`: the series a policy tier's records carry.
pub(super) fn policy_tier_fingerprint(slo_id: Uuid, tier_id: &str) -> String {
    format!("slo:{slo_id}:policy-tier:{tier_id}")
}

/// What an evaluation did to the error budget policy, for its feed item and channel post.
pub(super) struct PolicyChange<'a> {
    pub(super) tier_changed: bool,
    pub(super) previous_tier_name: Option<&'a str>,
    pub(super) previous_tier: Option<&'a FullPolicyTier>,
    pub(super) new_tier: Option<&'a FullPolicyTier>,
    pub(super) gate_transition: Option<DeploymentGateTransition>,
    pub(super) deployments_allowed: bool,
    pub(super) budget_remaining_pct: f64,
    pub(super) budget_remaining_seconds: f64,
    pub(super) request_budget: Option<&'a SloFeedRequestBudget>,
}

pub(super) fn feed_policy_tier(tier: &FullPolicyTier) -> SloFeedPolicyTier {
    SloFeedPolicyTier {
        name: tier.record.name.clone(),
        threshold_percentage: Some(tier.record.threshold_percentage),
        what_we_do: Some(tier.record.what_we_do.clone()).filter(|w| !w.trim().is_empty()),
    }
}

/// What the error budget policy posts for an evaluation (`postPolicyChange`), after the
/// write that committed it: a tier change - which also says how it moved the deploy gate -
/// or else a flip of the gate, to the SLO's feed and then to the channels of the rules
/// that match what moved, in the item's own words. Never fails.
pub(super) async fn post_policy_change(
    deps: &ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    slo_link: &MarkdownText,
    change: &PolicyChange<'_>,
    now: DateTime<Utc>,
) {
    let (event_type, color, parts, changes) = if change.tier_changed {
        // Escalating: the new tier is more severe than the old one, or the old one is gone.
        let new_threshold = change
            .new_tier
            .and_then(|t| read_policy_tier_threshold(Some(t.record.threshold_percentage)));
        let is_escalation = match (new_threshold, change.previous_tier) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(new), Some(previous)) => {
                read_policy_tier_threshold(Some(previous.record.threshold_percentage))
                    .is_none_or(|old| new < old)
            }
        };
        let new_tier = change.new_tier.map(feed_policy_tier);
        let previous_name = change
            .previous_tier_name
            .filter(|n| !n.trim().is_empty())
            .or(change.previous_tier.map(|t| t.record.name.as_str()));
        let parts = policy_tier_changed_feed_parts(&PolicyTierChangedFeedInput {
            slo_markdown_link: slo_link,
            previous_tier_name: previous_name,
            new_tier: new_tier.as_ref(),
            is_escalation,
            error_budget_remaining_percentage: change.budget_remaining_pct,
            error_budget_remaining_seconds: change.budget_remaining_seconds,
            request_budget: change.request_budget,
            deployments: Some(SloFeedDeploymentGate {
                is_allowed: change.deployments_allowed,
                has_changed: change.gate_transition.is_some(),
            }),
        });
        (
            ERROR_BUDGET_POLICY_TIER_CHANGED,
            policy_tier_color(new_tier.as_ref()),
            parts,
            error_budget_policy_changes(
                true,
                change.new_tier.is_some(),
                is_escalation,
                change.gate_transition,
            ),
        )
    } else if let Some(transition) = change.gate_transition {
        let is_allowed = transition == DeploymentGateTransition::Allowed;
        let tier_name = change
            .new_tier
            .map(|t| t.record.name.as_str())
            .or(change.previous_tier_name)
            .unwrap_or_default();
        let parts = deployment_gate_changed_feed_parts(
            slo_link,
            tier_name,
            is_allowed,
            change.budget_remaining_pct,
            change.budget_remaining_seconds,
            change.request_budget,
        );
        (
            if is_allowed {
                ERROR_BUDGET_POLICY_DEPLOYMENTS_ALLOWED
            } else {
                ERROR_BUDGET_POLICY_DEPLOYMENTS_FROZEN
            },
            deployment_gate_color(is_allowed),
            parts,
            error_budget_policy_changes(
                false,
                change.new_tier.is_some(),
                false,
                change.gate_transition,
            ),
        )
    } else {
        return;
    };
    let (feed_info, more) = to_slo_feed_markdown(&parts);
    post_slo_feed_item(
        &deps.service,
        SloFeedItemInput {
            project_id,
            slo_id,
            event_type,
            display_color: color,
            feed_info_in_markdown: feed_info,
            more_information_in_markdown: more,
            posted_at: now,
        },
    )
    .await;
    post_slo_policy_change(
        deps,
        project_id,
        slo_id,
        &changes,
        &slo_feed_chat_markdown(&parts),
    )
    .await;
}

/// What raising or resolving an SLO's records needs, whichever source raises them.
pub(super) struct RecordContext<'a> {
    pub(super) deps: &'a ExecutorDeps,
    pub(super) project_id: Uuid,
    pub(super) slo_id: Uuid,
    /// Whether the SLO measures monitors (Monitor Uptime), whose maintenance holds
    /// creation back.
    pub(super) measures_monitors: bool,
    pub(super) slo_name: &'a str,
    pub(super) dashboard_url: &'a DashboardUrl,
    /// What the records' templates read of the SLO: the numbers this evaluation saved, and
    /// the tier of its error budget policy it put the SLO in.
    pub(super) template: SloTemplateContext<'a>,
    pub(super) now: DateTime<Utc>,
}

impl RecordContext<'_> {
    /// Whether the SLO's budget is counted in requests (or in a metric's events), so its
    /// records say so rather than a duration.
    pub(super) fn is_request_sli(&self) -> bool {
        self.template.request_budget.is_some()
    }
}

/// One of the two records a rule or a tier raises (`SloRecordOutputKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SloOutput {
    Alert,
    Incident,
}

impl SloOutput {
    /// Both, the alert first, as Node handles them.
    pub(crate) const BOTH: [Self; 2] = [Self::Alert, Self::Incident];

    pub(super) const fn kind(self) -> RecordKind {
        match self {
            Self::Alert => RecordKind::Alert,
            Self::Incident => RecordKind::Incident,
        }
    }

    pub(crate) const fn noun(self) -> &'static str {
        match self {
            Self::Alert => "alert",
            Self::Incident => "incident",
        }
    }

    pub(super) const fn state_table(self) -> &'static str {
        match self {
            Self::Alert => "AlertState",
            Self::Incident => "IncidentState",
        }
    }

    pub(super) const fn severity_table(self) -> &'static str {
        match self {
            Self::Alert => "AlertSeverity",
            Self::Incident => "IncidentSeverity",
        }
    }

    pub(super) const fn severity_column(self) -> &'static str {
        match self {
            Self::Alert => "alertSeverityId",
            Self::Incident => "incidentSeverityId",
        }
    }

    /// The record's number with the project's prefix, and its number.
    pub(super) const fn number_columns(self) -> (&'static str, &'static str) {
        match self {
            Self::Alert => ("alertNumberWithPrefix", "alertNumber"),
            Self::Incident => ("incidentNumberWithPrefix", "incidentNumber"),
        }
    }

    /// Where the Dashboard shows the record, under the project.
    pub(super) const fn route(self) -> &'static str {
        match self {
            Self::Alert => "alerts",
            Self::Incident => "incidents",
        }
    }

    /// The source's stamp of when it last raised this output.
    pub(super) const fn created_column(self) -> &'static str {
        match self {
            Self::Alert => "lastAlertCreatedAt",
            Self::Incident => "lastIncidentCreatedAt",
        }
    }

    /// The source's stamp of when this output last closed.
    pub(super) const fn resolved_column(self) -> &'static str {
        match self {
            Self::Alert => "lastAlertResolvedAt",
            Self::Incident => "lastIncidentResolvedAt",
        }
    }
}

/// A burn rate rule or a tier of the error budget policy, and where its outputs' lists are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceKind {
    BurnRateRule,
    PolicyTier,
}

/// The join tables one output's lists are kept in.
#[derive(Debug, Clone, Copy)]
pub(super) struct OutputListTables {
    pub(super) on_call_policies: &'static str,
    pub(super) labels: &'static str,
    pub(super) owner_users: &'static str,
    pub(super) owner_teams: &'static str,
}

impl SourceKind {
    /// The source's table.
    pub(crate) const fn table(self) -> &'static str {
        match self {
            Self::BurnRateRule => "ServiceLevelObjectiveBurnRateRule",
            Self::PolicyTier => "ServiceLevelObjectiveErrorBudgetPolicyTier",
        }
    }

    /// What the logs call the source, after "SLO".
    pub(crate) const fn noun(self) -> &'static str {
        match self {
            Self::BurnRateRule => "burn rate rule",
            Self::PolicyTier => "error budget policy tier",
        }
    }

    /// The series the source `id` of SLO `slo_id` gives its records.
    pub(crate) fn fingerprint(self, slo_id: Uuid, id: Uuid) -> String {
        match self {
            Self::BurnRateRule => burn_rate_fingerprint(slo_id, id),
            Self::PolicyTier => policy_tier_fingerprint(slo_id, &id.to_string()),
        }
    }

    /// The column of the join tables that names the source.
    pub(super) const fn source_column(self) -> &'static str {
        match self {
            Self::BurnRateRule => "serviceLevelObjectiveBurnRateRuleId",
            Self::PolicyTier => "serviceLevelObjectiveErrorBudgetPolicyTierId",
        }
    }

    /// The join tables of `output`'s on-call policies, labels and owners.
    pub(super) const fn list_tables(self, output: SloOutput) -> OutputListTables {
        match (self, output) {
            (Self::BurnRateRule, SloOutput::Alert) => OutputListTables {
                on_call_policies: "ServiceLevelObjectiveBurnRateRuleOnCallDutyPolicy",
                labels: "ServiceLevelObjectiveBurnRateRuleAlertLabel",
                owner_users: "ServiceLevelObjectiveBurnRateRuleAlertOwnerUser",
                owner_teams: "ServiceLevelObjectiveBurnRateRuleAlertOwnerTeam",
            },
            (Self::BurnRateRule, SloOutput::Incident) => OutputListTables {
                on_call_policies: "ServiceLevelObjectiveBurnRateRuleIncidentOnCallDutyPolicy",
                labels: "ServiceLevelObjectiveBurnRateRuleIncidentLabel",
                owner_users: "ServiceLevelObjectiveBurnRateRuleIncidentOwnerUser",
                owner_teams: "ServiceLevelObjectiveBurnRateRuleIncidentOwnerTeam",
            },
            (Self::PolicyTier, SloOutput::Alert) => OutputListTables {
                on_call_policies: "SloErrorBudgetPolicyTierAlertOnCallDutyPolicy",
                labels: "SloErrorBudgetPolicyTierAlertLabel",
                owner_users: "SloErrorBudgetPolicyTierAlertOwnerUser",
                owner_teams: "SloErrorBudgetPolicyTierAlertOwnerTeam",
            },
            (Self::PolicyTier, SloOutput::Incident) => OutputListTables {
                on_call_policies: "SloErrorBudgetPolicyTierIncidentOnCallDutyPolicy",
                labels: "SloErrorBudgetPolicyTierIncidentLabel",
                owner_users: "SloErrorBudgetPolicyTierIncidentOwnerUser",
                owner_teams: "SloErrorBudgetPolicyTierIncidentOwnerTeam",
            },
        }
    }
}

/// What a rule or a tier sets for one of its two records.
#[derive(Debug, Clone, Default)]
pub(super) struct OutputSettings {
    pub(super) severity_id: Option<Uuid>,
    pub(super) title_template: Option<String>,
    pub(super) description_template: Option<String>,
    pub(super) remediation_notes_template: Option<String>,
    /// Only its owners and the project's admins see it (`isAlertPrivate`, `isIncidentPrivate`).
    pub(super) is_private: bool,
}

/// What a rule or a tier sets for its records.
#[derive(Debug, Clone, Default)]
pub(super) struct SourceOutputs {
    pub(super) alert: OutputSettings,
    pub(super) incident: OutputSettings,
    /// Whether the SLO's owners own its records too (`addSloOwnersAsOwners`).
    pub(super) add_slo_owners: bool,
}

impl SourceOutputs {
    pub(super) fn of(&self, output: SloOutput) -> &OutputSettings {
        match output {
            SloOutput::Alert => &self.alert,
            SloOutput::Incident => &self.incident,
        }
    }
}

/// A source row's output settings, each flag read as Node reads it (`=== true`).
pub(super) fn read_outputs(row: &sqlx::postgres::PgRow) -> SourceOutputs {
    let flag = |column: &str| row.try_get::<Option<bool>, _>(column).ok().flatten() == Some(true);
    let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
    let id = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
    SourceOutputs {
        alert: OutputSettings {
            severity_id: id("alertSeverityId"),
            title_template: text("alertTitleTemplate"),
            description_template: text("alertDescriptionTemplate"),
            remediation_notes_template: text("alertRemediationNotes"),
            is_private: flag("isAlertPrivate"),
        },
        incident: OutputSettings {
            severity_id: id("incidentSeverityId"),
            title_template: text("incidentTitleTemplate"),
            description_template: text("incidentDescriptionTemplate"),
            remediation_notes_template: text("incidentRemediationNotes"),
            is_private: flag("isIncidentPrivate"),
        },
        add_slo_owners: flag("addSloOwnersAsOwners"),
    }
}

/// What raises a record - a burn rate rule or a tier of the error budget policy - and the
/// words its feed items use (`SloRecordSource`).
pub(super) struct RecordSource<'a> {
    pub(super) kind: SourceKind,
    pub(super) table: &'static str,
    pub(super) id: Uuid,
    pub(super) name: &'a str,
    pub(super) fingerprint: String,
    /// "burn rate rule", in a sentence.
    pub(super) noun: &'static str,
    /// "Burn rate rule", opening an item.
    pub(super) feed_noun: &'static str,
    /// "rule", as in "this rule's alert".
    pub(super) short_noun: &'static str,
    pub(super) resolved_by_hand_follow_up: &'static str,
    pub(super) alert_raised: &'static str,
    pub(super) alert_resolved: &'static str,
    pub(super) incident_declared: &'static str,
    pub(super) incident_resolved: &'static str,
    pub(super) should_create_alert: bool,
    pub(super) should_create_incident: bool,
    pub(super) auto_resolve_alert: bool,
    pub(super) auto_resolve_incident: bool,
    /// The quiet time after an output closed before it may be raised again, in minutes.
    pub(super) refire_suppression_minutes: i64,
    pub(super) lifecycle: Lifecycle,
    pub(super) outputs: &'a SourceOutputs,
}

impl RecordSource<'_> {
    /// "Burn rate rule <id>", how a log line opens about the source
    /// (`getSloRecordSourceLabel`).
    pub(super) fn label(&self) -> String {
        format!("{} {}", self.feed_noun, self.id)
    }

    pub(super) fn should_create(&self, output: SloOutput) -> bool {
        match output {
            SloOutput::Alert => self.should_create_alert,
            SloOutput::Incident => self.should_create_incident,
        }
    }

    pub(super) fn auto_resolves(&self, output: SloOutput) -> bool {
        match output {
            SloOutput::Alert => self.auto_resolve_alert,
            SloOutput::Incident => self.auto_resolve_incident,
        }
    }

    pub(super) fn raised_event(&self, output: SloOutput) -> &'static str {
        match output {
            SloOutput::Alert => self.alert_raised,
            SloOutput::Incident => self.incident_declared,
        }
    }

    pub(super) fn resolved_event(&self, output: SloOutput) -> &'static str {
        match output {
            SloOutput::Alert => self.alert_resolved,
            SloOutput::Incident => self.incident_resolved,
        }
    }
}

/// A source's four lifecycle stamps: an output is open while it was created after it was
/// last resolved (`isBurnRateRuleAlertFiring`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Lifecycle {
    pub(super) last_alert_created_at: Option<DateTime<Utc>>,
    pub(super) last_alert_resolved_at: Option<DateTime<Utc>>,
    pub(super) last_incident_created_at: Option<DateTime<Utc>>,
    pub(super) last_incident_resolved_at: Option<DateTime<Utc>>,
}

pub(super) fn is_open(created: Option<DateTime<Utc>>, resolved: Option<DateTime<Utc>>) -> bool {
    match (created, resolved) {
        (Some(created), Some(resolved)) => created > resolved,
        (Some(_), None) => true,
        _ => false,
    }
}

impl Lifecycle {
    pub(super) fn is_open(&self, output: SloOutput) -> bool {
        match output {
            SloOutput::Alert => is_open(self.last_alert_created_at, self.last_alert_resolved_at),
            SloOutput::Incident => is_open(
                self.last_incident_created_at,
                self.last_incident_resolved_at,
            ),
        }
    }

    pub(super) fn last_resolved_at(&self, output: SloOutput) -> Option<DateTime<Utc>> {
        match output {
            SloOutput::Alert => self.last_alert_resolved_at,
            SloOutput::Incident => self.last_incident_resolved_at,
        }
    }
}

/// Whether an output resolved `last_resolved_at` is still within its re-fire suppression.
pub(super) fn is_within_refire_suppression(
    now: DateTime<Utc>,
    last_resolved_at: Option<DateTime<Utc>>,
    minutes: i64,
) -> bool {
    last_resolved_at.is_some_and(|at| (now - at).num_minutes() < minutes)
}

/// Stamps `columns` of the source's row at the evaluation's clock, in one write.
pub(super) async fn stamp_source(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    columns: &[&str],
) -> Result<(), String> {
    let assignments: Vec<String> = columns
        .iter()
        .map(|column| format!(r#""{column}" = $2"#))
        .collect();
    let sql = format!(
        r#"UPDATE "{}" SET {}, "updatedAt" = NOW() WHERE "_id" = $1"#,
        source.table,
        assignments.join(", ")
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(source.id)
        .bind(ctx.now)
        .execute(&ctx.deps.pool)
        .await
        .map_err(|err| {
            format!(
                "Failed to stamp {} of {} {}: {err}",
                columns.join(", "),
                source.noun,
                source.id
            )
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slo_evaluator::measurement::FullPolicyTier;
    use crate::slo_feed::slo_markdown_link;
    use crate::slo_notifications::DeploymentGateTransition;
    use crate::state::SloErrorBudgetPolicyTierRecord;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_markdown::FeedMarkdown;
    use std::sync::Arc;

    fn mk_tier(id: Uuid, name: &str, threshold: f64) -> FullPolicyTier {
        FullPolicyTier {
            id_uuid: id,
            record: SloErrorBudgetPolicyTierRecord {
                id: id.to_string(),
                slo_id: Uuid::nil().to_string(),
                project_id: Uuid::nil().to_string(),
                name: name.to_string(),
                threshold_percentage: threshold,
                freezes_deployments: threshold <= 0.0,
                what_we_do: "Pause risky changes.".to_string(),
            },
            is_enabled: true,
            lifecycle: Lifecycle::default(),
            should_create_alert: false,
            should_create_incident: false,
            auto_resolve_alert: true,
            auto_resolve_incident: true,
            outputs: SourceOutputs::default(),
        }
    }

    #[tokio::test]
    async fn post_policy_change_record_resolved_and_ongoing_maintenance_check_work_in_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let deps = ExecutorDeps::new(pool.clone(), service, Arc::new(LocalCacheBackend::new(32)));

        let project_id = Uuid::new_v4();
        let slo_id = Uuid::new_v4();
        let mon_status_id = Uuid::new_v4();
        let monitor_id = Uuid::new_v4();
        let maint_state_id = Uuid::new_v4();
        let maint_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'SLO Eval Rec', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("slo-rec-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective"
                 ("_id", "version", "projectId", "name", "slug", "targetPercentage", "windowDays", "windowType", "sliType", "sloStatus", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Orders SLO', $3, 99.9, 30, 'Rolling', 'Monitor Uptime', 'Healthy', NOW(), NOW())"#,
        )
        .bind(slo_id)
        .bind(project_id)
        .bind(format!("orders-slo-{}", slo_id.simple()))
        .execute(&pool)
        .await?;

        let dash = DashboardUrl::new(true, "oneuptime.test");
        let link = slo_markdown_link(&dash, project_id, slo_id, "Orders SLO");
        let warn_tier = mk_tier(Uuid::new_v4(), "Warn", 50.0);
        let freeze_tier = mk_tier(Uuid::new_v4(), "Freeze", 0.0);
        let now = Utc::now();

        // 1. Escalation with tier change + gate freeze
        post_policy_change(
            &deps,
            project_id,
            slo_id,
            &link,
            &PolicyChange {
                tier_changed: true,
                previous_tier_name: Some("Warn"),
                previous_tier: Some(&warn_tier),
                new_tier: Some(&freeze_tier),
                gate_transition: Some(DeploymentGateTransition::Frozen),
                deployments_allowed: false,
                budget_remaining_pct: -2.0,
                budget_remaining_seconds: -60.0,
                request_budget: None,
            },
            now,
        )
        .await;

        // 2. Gate-only transition (tier unchanged, deployments allowed again)
        post_policy_change(
            &deps,
            project_id,
            slo_id,
            &link,
            &PolicyChange {
                tier_changed: false,
                previous_tier_name: Some("Freeze"),
                previous_tier: Some(&freeze_tier),
                new_tier: Some(&freeze_tier),
                gate_transition: Some(DeploymentGateTransition::Allowed),
                deployments_allowed: true,
                budget_remaining_pct: 10.0,
                budget_remaining_seconds: 300.0,
                request_budget: None,
            },
            now,
        )
        .await;

        // 3. No-op (neither tier nor gate changed)
        post_policy_change(
            &deps,
            project_id,
            slo_id,
            &link,
            &PolicyChange {
                tier_changed: false,
                previous_tier_name: None,
                previous_tier: None,
                new_tier: None,
                gate_transition: None,
                deployments_allowed: true,
                budget_remaining_pct: 90.0,
                budget_remaining_seconds: 1000.0,
                request_budget: None,
            },
            now,
        )
        .await;

        // 4. post_record_resolved (alert + incident, by_hand true + false)
        let ctx = RecordContext {
            deps: &deps,
            project_id,
            slo_id,
            measures_monitors: false,
            slo_name: "Orders SLO",
            dashboard_url: &dash,
            template: SloTemplateContext {
                slo_id: slo_id.to_string(),
                slo_name: "Orders SLO",
                slo_link: "https://oneuptime.test/slo".to_string(),
                slo_status: "Healthy",
                target_percentage: 99.9,
                current_sli_percentage: 99.95,
                error_budget_remaining_percentage: 80.0,
                error_budget_remaining_seconds: 1800.0,
                request_budget: None,
                is_calendar_month: false,
                window_days: Some(30),
                timezone: Some("UTC"),
                policy_tier: None,
            },
            now,
        };
        let src = RecordSource {
            kind: SourceKind::BurnRateRule,
            table: "ServiceLevelObjectiveBurnRateRule",
            id: Uuid::new_v4(),
            name: "Fast Burn",
            fingerprint: "fp-1".into(),
            noun: "burn rate rule",
            feed_noun: "Burn rate rule",
            short_noun: "rule",
            resolved_by_hand_follow_up: "It can raise again.",
            alert_raised: "BurnRateAlertRaised",
            alert_resolved: "BurnRateAlertResolved",
            incident_declared: "BurnRateIncidentDeclared",
            incident_resolved: "BurnRateIncidentResolved",
            should_create_alert: true,
            should_create_incident: true,
            auto_resolve_alert: true,
            auto_resolve_incident: true,
            refire_suppression_minutes: 0,
            lifecycle: Lifecycle::default(),
            outputs: &SourceOutputs::default(),
        };
        let reason = FeedMarkdown::template(&["Recovered"], &[]);
        post_record_resolved(&ctx, &src, SloOutput::Alert, true, &reason).await;
        post_record_resolved(&ctx, &src, SloOutput::Incident, false, &reason).await;

        let feed_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ServiceLevelObjectiveFeed" WHERE "serviceLevelObjectiveId" = $1"#,
        )
        .bind(slo_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(feed_count, 4);

        // 5. is_any_slo_monitor_under_ongoing_maintenance: false for non-monitor SLI, true when ongoing maintenance attached
        assert!(!is_any_slo_monitor_under_ongoing_maintenance(&ctx).await?);

        let mut mon_ctx = ctx;
        mon_ctx.measures_monitors = true;
        assert!(!is_any_slo_monitor_under_ongoing_maintenance(&mon_ctx).await?);

        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Op', $3, '#00ff00', 1, true, NOW(), NOW())"#,
        )
        .bind(mon_status_id)
        .bind(project_id)
        .bind(format!("op-{}", mon_status_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Ord Mon', $3, 'Website', $4, NOW(), NOW())"#,
        )
        .bind(monitor_id)
        .bind(project_id)
        .bind(format!("om-{}", monitor_id.simple()))
        .bind(mon_status_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
               VALUES ($1, $2)"#,
        )
        .bind(slo_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState"
                 ("_id", "version", "projectId", "name", "slug", "color", "order", "isOngoingState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Ongoing', $3, '#ffaa00', 2, true, NOW(), NOW())"#,
        )
        .bind(maint_state_id)
        .bind(project_id)
        .bind(format!("ongoing-{}", maint_state_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance"
                 ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'DB Upgrade', $3, $4, NOW() - INTERVAL '10 minutes', NOW() + INTERVAL '1 hour', NOW(), NOW())"#,
        )
        .bind(maint_id)
        .bind(project_id)
        .bind(format!("maint-{}", maint_id.simple()))
        .bind(maint_state_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId")
               VALUES ($1, $2)"#,
        )
        .bind(maint_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;

        assert!(is_any_slo_monitor_under_ongoing_maintenance(&mon_ctx).await?);

        // Cleanup
        let _ = sqlx::query(
            r#"DELETE FROM "ScheduledMaintenanceMonitor" WHERE "scheduledMaintenanceId" = $1"#,
        )
        .bind(maint_id)
        .execute(&pool)
        .await;
        let _ = sqlx::query(r#"DELETE FROM "ScheduledMaintenance" WHERE "_id" = $1"#)
            .bind(maint_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "ScheduledMaintenanceState" WHERE "_id" = $1"#)
            .bind(maint_state_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(
            r#"DELETE FROM "ServiceLevelObjectiveMonitor" WHERE "serviceLevelObjectiveId" = $1"#,
        )
        .bind(slo_id)
        .execute(&pool)
        .await;
        let _ = sqlx::query(r#"DELETE FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "MonitorStatus" WHERE "_id" = $1"#)
            .bind(mon_status_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(
            r#"DELETE FROM "ServiceLevelObjectiveFeed" WHERE "serviceLevelObjectiveId" = $1"#,
        )
        .bind(slo_id)
        .execute(&pool)
        .await;
        let _ = sqlx::query(r#"DELETE FROM "ServiceLevelObjective" WHERE "_id" = $1"#)
            .bind(slo_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await;
        Ok(())
    }
}
