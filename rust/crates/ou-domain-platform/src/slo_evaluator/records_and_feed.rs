use super::*;
use crate::dashboards_integrations::resolve_in_progress_maintenance_state_ids;
use crate::slo_feed::{
    deployment_gate_changed_feed_parts, deployment_gate_color, format_policy_tier_threshold,
    policy_tier_changed_feed_parts, policy_tier_color, post_slo_feed_item,
    read_policy_tier_threshold, slo_feed_chat_markdown, slo_status_color,
    status_changed_feed_parts, text, to_slo_feed_markdown, SloFeedDeploymentGate,
    SloFeedPolicyTier, SloFeedRequestBudget, ERROR_BUDGET_POLICY_DEPLOYMENTS_ALLOWED,
    ERROR_BUDGET_POLICY_DEPLOYMENTS_FROZEN, ERROR_BUDGET_POLICY_TIER_CHANGED, GREEN_500, RED_500,
    STATUS_CHANGED,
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
            self.project_id,
            self.slo_id,
            STATUS_CHANGED,
            slo_status_color(status),
            feed_info,
            more,
            self.now,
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
        let parts = policy_tier_changed_feed_parts(
            slo_link,
            previous_name,
            new_tier.as_ref(),
            is_escalation,
            change.budget_remaining_pct,
            change.budget_remaining_seconds,
            change.request_budget,
            Some(SloFeedDeploymentGate {
                is_allowed: change.deployments_allowed,
                has_changed: change.gate_transition.is_some(),
            }),
        );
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
        project_id,
        slo_id,
        event_type,
        color,
        feed_info,
        more,
        now,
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

/// What a fired source's records say (`SloRecordDeclaration`).
#[derive(Debug)]
pub(super) struct SloRecordDeclaration {
    /// Why the records exist, in the evaluation's own words: never templated.
    pub(super) root_cause: String,
    /// The template variables, which the raised items quote too.
    pub(super) variables: SloTemplateVariables,
    pub(super) alert: SloRecordCopy,
    pub(super) incident: SloRecordCopy,
}

impl SloRecordDeclaration {
    pub(super) fn copy(&self, output: SloOutput) -> &SloRecordCopy {
        match output {
            SloOutput::Alert => &self.alert,
            SloOutput::Incident => &self.incident,
        }
    }
}

/// A tier as `{{policyTier}}` and its siblings read it (`toPolicyTierTemplateValues`).
pub(super) fn template_policy_tier(tier: &FullPolicyTier) -> SloTemplatePolicyTier<'_> {
    SloTemplatePolicyTier {
        name: &tier.record.name,
        threshold_percentage: tier.record.threshold_percentage,
        what_we_do: &tier.record.what_we_do,
    }
}

/// A burn rate rule's records (`buildBurnRateDeclaration`): its templates rendered with the
/// SLO and the burn that made it fire, or the built-in words - a request SLO's say requests.
pub(super) fn build_burn_rate_declaration(
    ctx: &RecordContext<'_>,
    rule: &FullBurnRateRule,
    long_burn: f64,
    short_burn: f64,
) -> SloRecordDeclaration {
    let burn = SloTemplateBurnRate {
        rule_name: &rule.name,
        threshold: rule.burn_rate_threshold,
        long_window_burn_rate: long_burn,
        short_window_burn_rate: short_burn,
        long_window_in_minutes: rule.long_window_minutes,
        short_window_in_minutes: rule.short_window_minutes,
    };
    let variables = SloTemplateVariables::new(&ctx.template, Some(&burn));
    let is_request_sli = ctx.is_request_sli();
    let built_in = SloBuiltInTemplates::burn_rate(is_request_sli);
    let render = |settings: &OutputSettings| {
        SloRecordCopy::render(
            settings.title_template.as_deref(),
            burn_rate_description_template(
                settings.description_template.as_deref(),
                is_request_sli,
            ),
            settings.remediation_notes_template.as_deref(),
            &built_in,
            &variables,
        )
    };
    let alert = render(&rule.outputs.alert);
    let incident = render(&rule.outputs.incident);
    let root_cause = FeedMarkdown::template(
        &[
            "Error budget burn rate breached the \"",
            "\" rule of SLO \"",
            "\".",
        ],
        &[
            MarkdownArg::Text(&rule.name),
            MarkdownArg::Text(ctx.slo_name),
        ],
    );
    SloRecordDeclaration {
        root_cause: root_cause.into_string(),
        variables,
        alert,
        incident,
    }
}

/// A tier's records (`buildPolicyTierDeclaration`): its templates rendered with the SLO, its
/// budget and the tier, or the built-in policy tier words.
pub(super) fn build_policy_tier_declaration(
    ctx: &RecordContext<'_>,
    tier: &FullPolicyTier,
) -> SloRecordDeclaration {
    // The tier raising the records is the tier the SLO is in.
    let template = SloTemplateContext {
        policy_tier: Some(template_policy_tier(tier)),
        ..ctx.template.clone()
    };
    let variables = SloTemplateVariables::new(&template, None);
    let built_in = SloBuiltInTemplates::POLICY_TIER;
    let render = |settings: &OutputSettings| {
        SloRecordCopy::render(
            settings.title_template.as_deref(),
            settings.description_template.as_deref(),
            settings.remediation_notes_template.as_deref(),
            &built_in,
            &variables,
        )
    };
    let alert = render(&tier.outputs.alert);
    let incident = render(&tier.outputs.incident);
    let threshold = format_policy_tier_threshold(Some(tier.record.threshold_percentage));
    let root_cause = FeedMarkdown::template(
        &[
            "The error budget left of SLO \"",
            "\" is at or below ",
            ", the \"",
            "\" tier of its error budget policy.",
        ],
        &[
            MarkdownArg::Text(ctx.slo_name),
            MarkdownArg::Text(&threshold),
            MarkdownArg::Text(&tier.record.name),
        ],
    );
    SloRecordDeclaration {
        root_cause: root_cause.into_string(),
        variables,
        alert,
        incident,
    }
}

/// The numbers a raised item quotes, the ones the record carries
/// (`getBurnRateFeedMeasurementLines`, `getPolicyTierFeedMeasurementLines`). SLO data, so a
/// private record's item shows them too.
pub(super) fn feed_measurement_lines(
    kind: SourceKind,
    variables: &SloTemplateVariables,
) -> Vec<MarkdownText> {
    let budget = FeedMarkdown::template(
        &["**Error budget remaining:** ", "% (", ")"],
        &[
            MarkdownArg::Text(&variables.error_budget_remaining_percentage),
            MarkdownArg::Text(&variables.error_budget_remaining),
        ],
    );
    match kind {
        SourceKind::BurnRateRule => vec![
            FeedMarkdown::template(
                &["**Burn rate over the last ", " minutes:** ", "x"],
                &[
                    MarkdownArg::Text(&variables.long_window_in_minutes),
                    MarkdownArg::Text(&variables.long_window_burn_rate),
                ],
            ),
            FeedMarkdown::template(
                &["**Burn rate over the last ", " minutes:** ", "x"],
                &[
                    MarkdownArg::Text(&variables.short_window_in_minutes),
                    MarkdownArg::Text(&variables.short_window_burn_rate),
                ],
            ),
            FeedMarkdown::template(
                &["**Threshold:** ", "x"],
                &[MarkdownArg::Text(&variables.burn_rate_threshold)],
            ),
            budget,
        ],
        SourceKind::PolicyTier => vec![
            budget,
            FeedMarkdown::template(
                &[
                    "**Tier applies while:** the error budget left is at or below ",
                    "%",
                ],
                &[MarkdownArg::Text(
                    &variables.policy_tier_threshold_percentage,
                )],
            ),
        ],
    }
}

/// A raised record on the SLO's feed (`postSloRecordRaisedFeedItem`): "Burn rate rule X
/// raised [Alert #12](...)", with its title and the numbers it carries. A private record's
/// item says only that the source raised a private one, and the numbers: every project
/// member reads the SLO's feed, and only the record's owners and the project's admins may
/// read the record.
pub(super) async fn post_record_raised(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    output: SloOutput,
    record_id: Option<Uuid>,
    record_number: Option<&str>,
    is_private: bool,
    declaration: &SloRecordDeclaration,
) {
    let is_alert = output == SloOutput::Alert;
    let measurement_lines = feed_measurement_lines(source.kind, &declaration.variables);
    let (feed_info, first_line) = if is_private {
        (
            FeedMarkdown::template(
                &["", " **", "** ", "."],
                &[
                    MarkdownArg::Text(source.feed_noun),
                    MarkdownArg::Text(source.name),
                    MarkdownArg::Text(if is_alert {
                        "raised a private alert"
                    } else {
                        "declared a private incident"
                    }),
                ],
            ),
            FeedMarkdown::template(
                &[
                    "**Visibility:** Private - only its owners and Project Admins can see this ",
                    ".",
                ],
                &[MarkdownArg::Text(output.noun())],
            ),
        )
    } else {
        let label = match record_number {
            Some(number) => format!("{} {number}", if is_alert { "Alert" } else { "Incident" }),
            None => (if is_alert { "an alert" } else { "an incident" }).to_string(),
        };
        let reference = match record_id {
            Some(id) => {
                let link = ctx.dashboard_url.add_route(&format!(
                    "/{}/{}/{id}",
                    ctx.project_id,
                    output.route()
                ));
                FeedMarkdown::link(MarkdownArg::Text(&label), &link)
            }
            None => text(&label),
        };
        (
            FeedMarkdown::template(
                &["", " **", "** ", " ", "."],
                &[
                    MarkdownArg::Text(source.feed_noun),
                    MarkdownArg::Text(source.name),
                    MarkdownArg::Text(if is_alert { "raised" } else { "declared" }),
                    MarkdownArg::Markdown(&reference),
                ],
            ),
            FeedMarkdown::template(
                &["**Title:** ", ""],
                &[MarkdownArg::Text(&declaration.copy(output).title)],
            ),
        )
    };
    let mut lines: Vec<MarkdownArg<'_>> = vec![MarkdownArg::Markdown(&first_line)];
    lines.extend(measurement_lines.iter().map(MarkdownArg::from));
    let more = FeedMarkdown::bullet_list(&lines, None);
    post_slo_feed_item(
        &ctx.deps.service,
        ctx.project_id,
        ctx.slo_id,
        source.raised_event(output),
        RED_500,
        feed_info.into_string(),
        more.into_string(),
        ctx.now,
    )
    .await;
}

/// A resolved record on the SLO's feed (`postSloRecordResolvedFeedItem`), posted once its
/// resolve stamp is written; one closed by hand while auto-resolve is off says so.
pub(super) async fn post_record_resolved(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    output: SloOutput,
    by_hand: bool,
    root_cause: &MarkdownText,
) {
    let record = output.noun();
    let created_verb = if output == SloOutput::Alert {
        "raised"
    } else {
        "declared"
    };
    let (feed_info, more) = if by_hand {
        (
            FeedMarkdown::template(
                &["The ", " ", " by ", " **", "** was resolved by hand. ", ""],
                &[
                    MarkdownArg::Text(record),
                    MarkdownArg::Text(created_verb),
                    MarkdownArg::Text(source.noun),
                    MarkdownArg::Text(source.name),
                    MarkdownArg::Text(source.resolved_by_hand_follow_up),
                ],
            ),
            FeedMarkdown::template(
                &[
                    "Auto-resolve is off for this ",
                    "'s ",
                    ", so it stayed open until someone resolved it.",
                ],
                &[
                    MarkdownArg::Text(source.short_noun),
                    MarkdownArg::Text(record),
                ],
            ),
        )
    } else {
        (
            FeedMarkdown::template(
                &["The ", " ", " by ", " **", "** was resolved."],
                &[
                    MarkdownArg::Text(record),
                    MarkdownArg::Text(created_verb),
                    MarkdownArg::Text(source.noun),
                    MarkdownArg::Text(source.name),
                ],
            ),
            FeedMarkdown::template(&["**Reason:** ", ""], &[MarkdownArg::Markdown(root_cause)]),
        )
    };
    post_slo_feed_item(
        &ctx.deps.service,
        ctx.project_id,
        ctx.slo_id,
        source.resolved_event(output),
        GREEN_500,
        feed_info.into_string(),
        more.into_string(),
        ctx.now,
    )
    .await;
}

/// Closes whichever of the source's outputs is open (`resolveSloRecordOutputs`), each from
/// its own lifecycle stamps: both are tried, those that closed are stamped in one write and
/// then posted, and the first failure is the answer. With `honour_auto_resolve` (a measured
/// recovery) an output whose auto-resolve is off is left open, and only noticed once
/// someone closed it. Says how many closed.
pub(super) async fn resolve_source_outputs(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    root_cause: &MarkdownText,
    honour_auto_resolve: bool,
) -> Result<u64, String> {
    // Each output that closed, and whether by hand.
    let mut closed: Vec<(SloOutput, bool)> = Vec::new();
    let mut first_error = None;
    for output in SloOutput::BOTH {
        if !source.lifecycle.is_open(output) {
            continue;
        }
        match close_output(ctx, source, output, root_cause, honour_auto_resolve).await {
            Ok(Some(by_hand)) => closed.push((output, by_hand)),
            Ok(None) => {}
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }
    if !closed.is_empty() {
        let columns: Vec<&str> = closed
            .iter()
            .map(|(output, _)| output.resolved_column())
            .collect();
        stamp_source(ctx, source, &columns).await?;
        // Posted once the stamp is written: a stamp that fails leaves the output to close
        // again on the next evaluation, which must not post it twice.
        for (output, by_hand) in &closed {
            post_record_resolved(ctx, source, *output, *by_hand, root_cause).await;
        }
    }
    first_error.map_or(Ok(closed.len() as u64), Err)
}

/// One output of [`resolve_source_outputs`] (`closeSloRecordOutput`): `Some(true)` once
/// someone closed it by hand while its auto-resolve is off, `Some(false)` once resolved
/// here, `None` while it must stay open.
pub(super) async fn close_output(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    output: SloOutput,
    root_cause: &MarkdownText,
    honour_auto_resolve: bool,
) -> Result<Option<bool>, String> {
    if honour_auto_resolve && !source.auto_resolves(output) {
        let still_open = find_open_slo_record(
            SloRecordsDb::of(ctx.deps),
            output,
            ctx.project_id,
            &source.fingerprint,
        )
        .await?
        .is_some();
        return Ok((!still_open).then_some(true));
    }
    resolve_open_slo_records(
        SloRecordsDb::of(ctx.deps),
        output,
        ctx.project_id,
        &source.fingerprint,
        root_cause.as_str(),
        &format!("SLO {} {}", source.noun, source.id),
    )
    .await?;
    Ok(Some(false))
}

/// The source fired (`fireSloRecordSource`): each output it raises that is not open yet,
/// and not within its re-fire suppression, is created - or an open one adopted - and those
/// that opened are stamped in one write, even when the other failed, whose failure is then
/// the answer. Scheduled maintenance of a monitor of the SLO holds creation back.
pub(super) async fn fire_source(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    declaration: &SloRecordDeclaration,
) -> Result<u64, String> {
    let wants =
        |output: SloOutput| source.should_create(output) && !source.lifecycle.is_open(output);
    if !SloOutput::BOTH.into_iter().any(wants) {
        return Ok(0);
    }
    if is_any_slo_monitor_under_ongoing_maintenance(ctx).await? {
        tracing::debug!(
            slo_id = %ctx.slo_id,
            project_id = %ctx.project_id,
            "Slo:EvaluateSlos - Skipping {} {}: a monitor of this SLO is under an active scheduled maintenance window.",
            source.noun,
            source.id
        );
        return Ok(0);
    }
    // The SLO's owners, read once for both outputs and only when one asks for them.
    let mut slo_owners: Option<Vec<Uuid>> = None;
    let mut opened: Vec<&str> = Vec::new();
    let mut created = 0;
    let mut first_error = None;
    for output in SloOutput::BOTH {
        if !wants(output) {
            continue;
        }
        if is_within_refire_suppression(
            ctx.now,
            source.lifecycle.last_resolved_at(output),
            source.refire_suppression_minutes,
        ) {
            tracing::debug!(
                slo_id = %ctx.slo_id,
                project_id = %ctx.project_id,
                "Slo:EvaluateSlos - Skipping the {noun} of {} {}: within the {}-minute re-fire suppression window after the last {noun} resolve.",
                source.noun,
                source.id,
                source.refire_suppression_minutes,
                noun = output.noun()
            );
            continue;
        }
        match open_slo_record(ctx, source, output, declaration, &mut slo_owners).await {
            Ok(SloRecordOpen::Created) => {
                opened.push(output.created_column());
                created += 1;
            }
            Ok(SloRecordOpen::Adopted) => opened.push(output.created_column()),
            Ok(SloRecordOpen::NotCreated) => {}
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }
    if !opened.is_empty() {
        stamp_source(ctx, source, &opened).await?;
    }
    first_error.map_or(Ok(created), Err)
}

/// What asking for an SLO record found.
pub(super) enum SloRecordOpen {
    /// One was created.
    Created,
    /// One with the fingerprint was open already, which a previous evaluation created and
    /// did not record: it is adopted rather than created twice.
    Adopted,
    /// None was created: creation is switched off, or the project has no severity for it.
    NotCreated,
}

/// Raises `output` of the source (`createSloRecordAlert`, `declareSloRecordIncident`) through
/// the records' service, as OneUptime itself: with the declaration's words, the source's
/// severity (else the project's first that is not archived), its privacy, the on-call
/// policies and labels of its that the project still has, its owners - and the SLO's, when
/// it asks - and the SLO as the record's resource, never the SLO's monitors (a resolve
/// would give them back their status). An incident is shown on no status page and tells
/// no subscriber. An open record it had not recorded is adopted instead.
pub(super) async fn open_slo_record(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    output: SloOutput,
    declaration: &SloRecordDeclaration,
    slo_owners: &mut Option<Vec<Uuid>>,
) -> Result<SloRecordOpen, String> {
    let deps = ctx.deps;
    let noun = output.noun();
    let label = source.label();
    let is_alert = output == SloOutput::Alert;
    if find_open_slo_record(
        SloRecordsDb::of(deps),
        output,
        ctx.project_id,
        &source.fingerprint,
    )
    .await?
    .is_some()
    {
        tracing::debug!(
            slo_id = %ctx.slo_id,
            project_id = %ctx.project_id,
            "Slo:EvaluateSlos - {label} already has an open {noun} that it had not recorded; adopting it instead of {} a duplicate.",
            if is_alert { "creating" } else { "declaring" }
        );
        return Ok(SloRecordOpen::Adopted);
    }
    if is_creation_disabled(deps, output) {
        tracing::debug!(
            slo_id = %ctx.slo_id,
            project_id = %ctx.project_id,
            "Slo:EvaluateSlos - Skipping the {noun} of {} {}: automatic {noun} creation is disabled by environment configuration.",
            source.noun,
            source.id
        );
        return Ok(SloRecordOpen::NotCreated);
    }
    let settings = source.outputs.of(output);
    let severity_id = match settings.severity_id {
        Some(severity_id) => Some(severity_id),
        None => default_severity(deps, output, ctx.project_id).await?,
    };
    let Some(severity_id) = severity_id else {
        tracing::error!(
            slo_id = %ctx.slo_id,
            project_id = %ctx.project_id,
            "Slo:EvaluateSlos - Cannot {} the {noun} of {} {}: project has no {noun} severity.",
            if is_alert { "create" } else { "declare" },
            source.noun,
            source.id
        );
        return Ok(SloRecordOpen::NotCreated);
    };
    let copy = declaration.copy(output);
    let lists = load_output_lists(&deps.pool, source, output).await?;

    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    data.insert("title".to_string(), json!(copy.title));
    data.insert("description".to_string(), json!(copy.description));
    data.insert("rootCause".to_string(), json!(declaration.root_cause));
    data.insert(
        output.severity_column().to_string(),
        json!(severity_id.to_string()),
    );
    data.insert("seriesFingerprint".to_string(), json!(source.fingerprint));
    data.insert("isCreatedAutomatically".to_string(), json!(true));
    if output == SloOutput::Incident {
        // An engineering signal about the error budget: both default to true on the model.
        data.insert("isVisibleOnStatusPage".to_string(), json!(false));
        data.insert(
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated".to_string(),
            json!(false),
        );
    }
    if let Some(notes) = &copy.remediation_notes {
        data.insert("remediationNotes".to_string(), json!(notes));
    }
    if settings.is_private {
        data.insert("isPrivate".to_string(), json!(true));
    }
    let on_call_policies = usable_in_project(
        ctx,
        &label,
        output,
        &lists.on_call_policies,
        "OnCallDutyPolicy",
        "on-call policy",
    )
    .await?;
    data.insert(
        "onCallDutyPolicies".to_string(),
        json!(uuid_texts(&on_call_policies)),
    );
    let labels = usable_in_project(ctx, &label, output, &lists.labels, "Label", "label").await?;
    if !labels.is_empty() {
        data.insert("labels".to_string(), json!(uuid_texts(&labels)));
    }
    data.insert(
        "serviceLevelObjectives".to_string(),
        json!([ctx.slo_id.to_string()]),
    );

    let mut create = CreateBy::new(data, InteractionProps::root());
    create.misc_data_props = record_owners(ctx, source, output, &lists, slo_owners).await;
    let created = deps
        .service
        .create_with(record_table(output.kind().table())?, create)
        .await
        .map_err(|err| {
            format!(
                "Failed to create the {noun} of {} {}: {err}",
                source.noun, source.id
            )
        })?;

    // The record exists from here on: nothing below may fail, so it is stamped.
    let record = &created.record;
    let record_id = record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok());
    let (number_with_prefix_column, number_column) = output.number_columns();
    // "ALT-12" when the project numbers with a prefix, "#12" otherwise (`formatRecordNumber`).
    let record_number = record
        .get(number_with_prefix_column)
        .and_then(Value::as_str)
        .filter(|number| !number.is_empty())
        .map(str::to_string)
        .or_else(|| {
            record
                .get(number_column)
                .and_then(Value::as_i64)
                .map(|number| format!("#{number}"))
        });
    // The source's switch, or a create hook that made it private.
    let is_private = settings.is_private || record.get("isPrivate") == Some(&Value::Bool(true));
    post_record_raised(
        ctx,
        source,
        output,
        record_id,
        record_number.as_deref(),
        is_private,
        declaration,
    )
    .await;
    Ok(SloRecordOpen::Created)
}

/// Whether `DISABLE_AUTOMATIC_ALERT_CREATION` or `DISABLE_AUTOMATIC_INCIDENT_CREATION` turns
/// off what OneUptime raises of `output` on its own (`DisableAutomatic*Creation`).
pub(super) fn is_creation_disabled(deps: &ExecutorDeps, output: SloOutput) -> bool {
    // A value that is not a switch is warned about where the server starts.
    let mut warnings = Vec::new();
    deps.env
        .parse_switch(output.kind().disabling_env(), false, false, &mut warnings)
}

/// The project's first severity of `output` that is not archived: a default OneUptime
/// picks itself is never an archived one.
pub(super) async fn default_severity(
    deps: &ExecutorDeps,
    output: SloOutput,
    project_id: Uuid,
) -> Result<Option<Uuid>, String> {
    let sql = format!(
        r#"SELECT "_id" FROM "{}"
           WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC LIMIT 1"#,
        output.severity_table()
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(|err| format!("Failed to read the {}: {err}", output.severity_table()))
}

/// What one output's lists hold.
#[derive(Debug, Default)]
pub(super) struct OutputListIds {
    pub(super) on_call_policies: Vec<Uuid>,
    pub(super) labels: Vec<Uuid>,
    pub(super) owner_users: Vec<Uuid>,
    pub(super) owner_teams: Vec<Uuid>,
}

/// The on-call policies, labels and owners the source sets for `output`, read only when it
/// raises one.
pub(super) async fn load_output_lists(
    pool: &PgPool,
    source: &RecordSource<'_>,
    output: SloOutput,
) -> Result<OutputListIds, String> {
    let tables = source.kind.list_tables(output);
    let column = source.kind.source_column();
    Ok(OutputListIds {
        on_call_policies: read_join_ids(
            pool,
            tables.on_call_policies,
            column,
            "onCallDutyPolicyId",
            source.id,
        )
        .await?,
        labels: read_join_ids(pool, tables.labels, column, "labelId", source.id).await?,
        owner_users: read_join_ids(pool, tables.owner_users, column, "userId", source.id).await?,
        owner_teams: read_join_ids(pool, tables.owner_teams, column, "teamId", source.id).await?,
    })
}

/// The `target` ids `join_table` holds for `source_id`.
pub(super) async fn read_join_ids(
    pool: &PgPool,
    join_table: &str,
    source_column: &str,
    target: &str,
    source_id: Uuid,
) -> Result<Vec<Uuid>, String> {
    let sql = format!(
        r#"SELECT "{target}" FROM "{join_table}" WHERE "{source_column}" = $1 ORDER BY "{target}" ASC"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(source_id)
        .fetch_all(pool)
        .await
        .map_err(|err| format!("Failed to read {join_table} of {source_id}: {err}"))
}

/// Of `ids`, each once, those `table_name` holds in the project; the rest are named in an
/// error and left out (`getRecordsUsableInProject`): the records' service refuses a record
/// of another project, and a refused create would stop the source raising anything.
pub(super) async fn usable_in_project(
    ctx: &RecordContext<'_>,
    label: &str,
    output: SloOutput,
    ids: &[Uuid],
    table_name: &str,
    model: &str,
) -> Result<Vec<Uuid>, String> {
    let mut seen = HashSet::new();
    let unique: Vec<Uuid> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
    if unique.is_empty() {
        return Ok(unique);
    }
    let sql = format!(
        r#"SELECT "_id" FROM "{table_name}"
           WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    let found: HashSet<Uuid> = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(&unique)
        .bind(ctx.project_id)
        .fetch_all(&ctx.deps.pool)
        .await
        .map_err(|err| format!("Failed to read the {table_name} rows {label} names: {err}"))?
        .into_iter()
        .collect();
    let (usable, dropped): (Vec<Uuid>, Vec<Uuid>) =
        unique.into_iter().partition(|id| found.contains(id));
    if !dropped.is_empty() {
        let dropped: Vec<String> = uuid_texts(&dropped);
        tracing::error!(
            slo_id = %ctx.slo_id,
            project_id = %ctx.project_id,
            "Slo:EvaluateSlos - {label} references {model} {}, which does not exist in this project. Creating the {} without it.",
            dropped.join(", "),
            output.noun()
        );
    }
    Ok(usable)
}

pub(super) fn uuid_texts(ids: &[Uuid]) -> Vec<String> {
    ids.iter().map(Uuid::to_string).collect()
}

/// The owners `output` is created with (`getSloRecordOwners`), as its create hands them over
/// (`HandedOverOwners.toMiscDataProps`), notified: the source's own and, when it asks, the
/// SLO's. A user who is a member of a team being added is left out - the team covers them,
/// and its members would be told twice. Never fails: a read that fails costs the
/// de-duplication, or the SLO's owners, never the record.
pub(super) async fn record_owners(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    output: SloOutput,
    lists: &OutputListIds,
    slo_owners: &mut Option<Vec<Uuid>>,
) -> Map<String, Value> {
    if source.outputs.add_slo_owners && slo_owners.is_none() {
        *slo_owners = Some(load_slo_owner_users(ctx).await);
    }
    let slo_owner_ids: &[Uuid] = match slo_owners.as_deref() {
        Some(ids) if source.outputs.add_slo_owners => ids,
        _ => &[],
    };
    let mut seen = HashSet::new();
    let mut users: Vec<Uuid> = lists
        .owner_users
        .iter()
        .chain(slo_owner_ids)
        .copied()
        .filter(|id| seen.insert(*id))
        .collect();
    let mut seen = HashSet::new();
    let teams: Vec<Uuid> = lists
        .owner_teams
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .collect();
    if !users.is_empty() && !teams.is_empty() {
        match team_member_ids(&ctx.deps.pool, &teams).await {
            Ok(covered) => users.retain(|id| !covered.contains(id)),
            Err(err) => tracing::error!(
                slo_id = %ctx.slo_id,
                project_id = %ctx.project_id,
                "Slo:EvaluateSlos - Could not de-duplicate the owners of the {} {} {} is creating; handing them over as requested: {err}",
                output.noun(),
                source.noun,
                source.id
            ),
        }
    }
    let mut misc = Map::new();
    if users.is_empty() && teams.is_empty() {
        return misc;
    }
    let ids = |ids: &[Uuid]| {
        Value::Array(
            ids.iter()
                .map(|id| json!({"_type": "ObjectID", "value": id.to_string()}))
                .collect(),
        )
    };
    misc.insert("ownerUsers".to_string(), ids(&users));
    misc.insert("ownerTeams".to_string(), ids(&teams));
    misc.insert("notifyOwners".to_string(), Value::Bool(true));
    misc
}

/// The SLO's owners - its owner users and its owner teams' members, who are members of the
/// project (`ServiceLevelObjectiveService.findOwners`). A read that fails is logged and
/// reads as none: the source's own owners are still added.
pub(super) async fn load_slo_owner_users(ctx: &RecordContext<'_>) -> Vec<Uuid> {
    match resolve_resource_owners(
        &ctx.deps.pool,
        ctx.project_id,
        "ServiceLevelObjectiveOwnerUser",
        "ServiceLevelObjectiveOwnerTeam",
        "serviceLevelObjectiveId",
        ctx.slo_id,
        false,
    )
    .await
    {
        Ok((owners, _)) => owners,
        Err(err) => {
            tracing::error!(
                slo_id = %ctx.slo_id,
                project_id = %ctx.project_id,
                "Slo:EvaluateSlos - Could not load the owners of SLO {} to add to its burn rate alerts and incidents: {err}",
                ctx.slo_id
            );
            Vec::new()
        }
    }
}

/// The members of `teams` (`TeamMemberService.getUsersInTeams`).
pub(super) async fn team_member_ids(
    pool: &PgPool,
    teams: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, Uuid>(
        r#"SELECT DISTINCT "userId" FROM "TeamMember"
           WHERE "teamId" = ANY($1) AND "userId" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(teams)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect())
}

/// The table `name`.
pub(super) fn record_table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_table(name).ok_or_else(|| format!("No table is named {name}."))
}

/// Where an SLO's alerts and incidents are found and resolved: the records' service, whose
/// hooks move a record when its state timeline grows, and the pool reads go through. The
/// evaluation's, and the SLO, burn rate rule and policy tier hooks' (`SloRecordSourceSettings`).
#[derive(Clone, Copy)]
pub(crate) struct SloRecordsDb<'a> {
    /// The records' service, hooks and all.
    pub(crate) service: &'a PgService,
    /// The primary database.
    pub(crate) pool: &'a PgPool,
}

impl<'a> SloRecordsDb<'a> {
    /// The evaluation's.
    pub(super) fn of(deps: &'a ExecutorDeps) -> Self {
        Self {
            service: &deps.service,
            pool: &deps.pool,
        }
    }
}

/// The project's states of `output`'s records, as Node's `ResolvedStateUtil` tells them
/// apart: the resolved state is the first state from the top flagged resolved, and every
/// state at or below it is resolved.
#[derive(Debug, Default)]
pub(super) struct RecordStates {
    pub(super) resolved: Option<Uuid>,
    pub(super) unresolved: Vec<Uuid>,
}

pub(super) async fn record_states(
    db: SloRecordsDb<'_>,
    output: SloOutput,
    project_id: Uuid,
) -> Result<RecordStates, String> {
    let state_table = output.state_table();
    let definition = state_order::state_list_of_table(state_table)
        .ok_or_else(|| format!("No state list is defined for {state_table}."))?;
    let select: Map<String, Value> = [
        "_id",
        "order",
        "createdAt",
        "isCreatedState",
        "isAcknowledgedState",
        "isResolvedState",
    ]
    .into_iter()
    .map(|column| (column.to_string(), Value::Bool(true)))
    .collect();
    let found = db
        .service
        .find_by(
            record_table(state_table)?,
            Map::from_iter([("projectId".to_string(), json!(project_id.to_string()))]),
            Some(&select),
            None,
            0,
            500,
            &InteractionProps::root(),
            false,
        )
        .await
        .map_err(|err| format!("Failed to read the project's {state_table} rows: {err}"))?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|row| state_order::to_state_list_row(definition, row))
        .collect();
    let resolved = state_order::built_in_row(&rows, "isResolvedState")
        .and_then(|row| Uuid::parse_str(&row.id).ok());
    let unresolved = state_order::sort_rows(&rows)
        .into_iter()
        .filter(|row| {
            !row.has("isResolvedState")
                && state_order::reached_built_in(definition, &rows, row) != Some("isResolvedState")
        })
        .filter_map(|row| Uuid::parse_str(&row.id).ok())
        .collect();
    Ok(RecordStates {
        resolved,
        unresolved,
    })
}

/// The open records of `output` with `fingerprint`: those in a state above the project's
/// resolved one.
pub(super) async fn open_slo_records(
    db: SloRecordsDb<'_>,
    output: SloOutput,
    project_id: Uuid,
    fingerprint: &str,
    unresolved: &[Uuid],
) -> Result<Vec<Uuid>, String> {
    if unresolved.is_empty() {
        return Ok(Vec::new());
    }
    let kind = output.kind();
    let sql = format!(
        r#"SELECT "_id" FROM "{}"
           WHERE "projectId" = $1 AND "seriesFingerprint" = $2 AND "{}" = ANY($3)
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
        kind.table(),
        kind.current_state_column()
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(fingerprint)
        .bind(unresolved)
        .fetch_all(db.pool)
        .await
        .map_err(|err| format!("Failed to read the open SLO {}s: {err}", output.noun()))
}

/// The one open record of `output` a source may have, found by its fingerprint
/// (`findOpenSloRecordAlert`, `findOpenSloRecordIncident`).
pub(super) async fn find_open_slo_record(
    db: SloRecordsDb<'_>,
    output: SloOutput,
    project_id: Uuid,
    fingerprint: &str,
) -> Result<Option<Uuid>, String> {
    let states = record_states(db, output, project_id).await?;
    Ok(
        open_slo_records(db, output, project_id, fingerprint, &states.unresolved)
            .await?
            .into_iter()
            .next(),
    )
}

/// Resolves every open record of `output` with `fingerprint`, saying `root_cause`
/// (`resolveOpenAlertsByFingerprint`, `resolveOpenIncidentsByFingerprint`): a state timeline
/// row into the project's resolved state, through its service, whose hooks move the record.
/// One that is resolved already - a race with a hook resolving it too - is left alone; one
/// that fails costs the others nothing, and the first failure is the answer.
pub(crate) async fn resolve_open_slo_records(
    db: SloRecordsDb<'_>,
    output: SloOutput,
    project_id: Uuid,
    fingerprint: &str,
    root_cause: &str,
    source_description: &str,
) -> Result<(), String> {
    let states = record_states(db, output, project_id).await?;
    let open = open_slo_records(db, output, project_id, fingerprint, &states.unresolved).await?;
    if open.is_empty() {
        return Ok(());
    }
    // Read only once something is open: a project with nothing open needs no resolved state.
    let resolved = states
        .resolved
        .ok_or_else(|| "No resolved state found for the project".to_string())?;
    let kind = output.kind();
    let timeline = record_table(kind.timeline_table())?;
    let mut first_error = None;
    for record_id in open {
        let mut data = Map::new();
        data.insert(
            kind.timeline_record_column().to_string(),
            json!(record_id.to_string()),
        );
        data.insert(
            kind.timeline_state_column().to_string(),
            json!(resolved.to_string()),
        );
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("rootCause".to_string(), json!(root_cause));
        match db
            .service
            .create(timeline, data, &InteractionProps::root(), Vec::new())
            .await
        {
            Ok(_) => {}
            Err(DbError::BadData(message)) if message == kind.same_state_message() => {
                tracing::debug!(
                    "{record_id} - {} already in resolved state; skipping duplicate state timeline (concurrent race).",
                    kind.table()
                );
            }
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    "Error resolving open {} {record_id} for {source_description}: {err}",
                    output.noun()
                );
                first_error.get_or_insert(format!(
                    "Failed to resolve {} {record_id}: {err}",
                    output.noun()
                ));
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Whether a monitor of the SLO is attached to a scheduled maintenance event in progress -
/// in its project's ongoing state, or a state of its own placed between ongoing and ended
/// (`isAnySloMonitorUnderOngoingMaintenance`). Never for a request SLI, which measures no
/// monitors.
pub(super) async fn is_any_slo_monitor_under_ongoing_maintenance(
    ctx: &RecordContext<'_>,
) -> Result<bool, String> {
    if !ctx.measures_monitors {
        return Ok(false);
    }
    let state_ids: Vec<Uuid> =
        resolve_in_progress_maintenance_state_ids(&ctx.deps.service, &ctx.project_id.to_string())
            .await
            .map_err(|err| format!("Failed to read the in-progress maintenance states: {err}"))?
            .iter()
            .filter_map(|id| Uuid::try_parse(id).ok())
            .collect();
    if state_ids.is_empty() {
        return Ok(false);
    }
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1
               FROM "ScheduledMaintenance" sm
               JOIN "ScheduledMaintenanceMonitor" smm ON smm."scheduledMaintenanceId" = sm."_id"
               JOIN "ServiceLevelObjectiveMonitor" slom ON slom."monitorId" = smm."monitorId"
               WHERE sm."projectId" = $1 AND sm."deletedAt" IS NULL
                 AND sm."currentScheduledMaintenanceStateId" = ANY($2)
                 AND slom."serviceLevelObjectiveId" = $3
           )"#,
    )
    .bind(ctx.project_id)
    .bind(&state_ids)
    .bind(ctx.slo_id)
    .fetch_one(&ctx.deps.pool)
    .await
    .map_err(|err| {
        format!(
            "Failed to read the maintenance of SLO {}'s monitors: {err}",
            ctx.slo_id
        )
    })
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
