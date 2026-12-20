//! Unified SLO evaluation worker engine (`Slo:EvaluateSlos`, `#14461` Finding 1).
//!
//! Replaces the broken stub in `ou-workers/src/executors/monitors.rs` with the
//! real, unified SLO engine sharing all math with [`crate::slo`]:
//! - Measures ALL 4 SLI types:
//!   1. `Monitor Uptime`: honors `multiMonitorMode` (`AnyDown` vs `MonitorSecondsAverage`),
//!      excludes `isMonitoringOff` and pre-`firstMeasuredAt` time, honors configured
//!      `downtimeMonitorStatuses` and falls back to ALL non-operational statuses
//!      (`COALESCE("isOperationalState", false) = false`) when none are specified.
//!   2. `Request Success` & `Request Latency`: queries ClickHouse `SpanItemV3` in
//!      settled 5-minute buckets (`plan_request_counting`), filtering `services`,
//!      entry spans, and `requestFilter`, writing `good.count`/`total.count` to
//!      `SloHistoryLocal` (`SloHistory`), and computing event SLI.
//!   3. `Metric`: validates `metricQueryConfig`, queries ClickHouse `MetricItemV3`
//!      (Counter good/total or Histogram threshold), writes `good.count`/`total.count`
//!      to `SloHistoryLocal`, and computes event SLI.
//! - Honors `windowType` (`Rolling` vs `Calendar Month` + `timezone`).
//! - Updates `ServiceLevelObjective`, then persists the `SloHistory` series the SLO's
//!   charts, burn-down and dashboard widget read (`sli.percent`,
//!   `error.budget.remaining.percent`, `burn.rate`, Node's `SloHistoryMetricName`; and
//!   `good.count`/`total.count` for event SLIs), and posts the same reading as
//!   `oneuptime.slo.*` metrics ([`crate::slo_metrics`]). A guard that stops the
//!   measurement posts the SLO's target only.
//! - Evaluates enabled `ServiceLevelObjectiveBurnRateRule`s (both long & short windows,
//!   refire suppression) and the tier the SLO is in of its error budget policy
//!   (`ServiceLevelObjectiveErrorBudgetPolicyTier`, with hysteresis via
//!   `compute_slo_policy_tier` and `evaluate_deploy_gate`, which also sets
//!   `deploymentsAllowed`/`deploymentsFrozenAt`). What they raise is created through the
//!   records' service, as Node's `AlertService.create` and `IncidentService.create` created
//!   it - so its number, first state, owners, label and owner rules, feed, channels and
//!   on-call pages are the hooks' - in the rule's or tier's own words
//!   ([`crate::slo_templates`]), with its root cause, remediation notes, privacy, labels,
//!   on-call policies and owners, and the SLO as its resource. What they have open is
//!   resolved through the state timeline's service, with why, once they recover.

use crate::dashboards_integrations::resolve_in_progress_maintenance_state_ids;
use crate::slo::{
    calendar_month_window, compute_burn_rate, compute_error_budget, compute_event_sli,
    compute_slo_policy_tier, compute_slo_status, compute_time_sli, evaluate_deploy_gate,
    floor_to_request_step, plan_request_counting, rolling_compliance_window,
    settled_request_step_end, validate_metric_query_config, TimeSliInput, SLO_REQUEST_STEP_MINUTES,
};
use crate::slo_feed::{
    deployment_gate_changed_feed_parts, deployment_gate_color, format_js_number,
    format_policy_tier_threshold, is_unmeasured_status, js_round, policy_tier_changed_feed_parts,
    policy_tier_color, post_slo_feed_item, read_policy_tier_threshold, slo_feed_chat_markdown,
    slo_markdown_link, slo_status_color, status_changed_feed_parts, text, to_slo_feed_markdown,
    SloFeedDeploymentGate, SloFeedPolicyTier, SloFeedRequestBudget, SloFeedStatusMeasurement,
    AT_RISK, BUDGET_EXHAUSTED, BURN_RATE_ALERT_RAISED, BURN_RATE_ALERT_RESOLVED,
    BURN_RATE_INCIDENT_DECLARED, BURN_RATE_INCIDENT_RESOLVED, ERROR_BUDGET_POLICY_ALERT_RAISED,
    ERROR_BUDGET_POLICY_ALERT_RESOLVED, ERROR_BUDGET_POLICY_DEPLOYMENTS_ALLOWED,
    ERROR_BUDGET_POLICY_DEPLOYMENTS_FROZEN, ERROR_BUDGET_POLICY_INCIDENT_DECLARED,
    ERROR_BUDGET_POLICY_INCIDENT_RESOLVED, ERROR_BUDGET_POLICY_TIER_CHANGED, GREEN_500, HEALTHY,
    MISCONFIGURED, PAUSED, RED_500, STATUS_CHANGED, WAITING,
};
use crate::slo_metric_counting::{
    count_metric_steps, newest_metric_point_type, slo_metric_uncounted_reason,
};
use crate::slo_metrics::{
    save_slo_guard_metrics, save_slo_metrics, status_metric_value, SloMetricSubject,
    SloMetricValues,
};
use crate::slo_notifications::{
    error_budget_policy_changes, post_slo_policy_change, post_slo_status_change,
    send_slo_status_change_notification, DeploymentGateTransition, SloStatusChangeNotice,
};
use crate::slo_request_filter::{
    normalize_slo_request_filter, parse_slo_request_filter, request_filter_statement,
    SloRequestFilterTerm,
};
use crate::slo_templates::{
    burn_rate_description_template, SloBuiltInTemplates, SloRecordCopy, SloTemplateBurnRate,
    SloTemplateContext, SloTemplatePolicyTier, SloTemplateVariables,
};
use crate::state::{
    MonitorTimelineEntry, SliType, SloErrorBudgetPolicyTierRecord, SloEventBucket,
    SloMetricQueryConfig, SloMultiMonitorMode, SloStatus, SloWindowType,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use futures::future::join_all;
use ou_config::EnvSource;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, parse_datetime_value, to_array_text,
    wire_value_to_f64, ChParamType, ClickHouseClient, QuerySettings, Statement, StatementGenerator,
    TimeoutOverflowMode,
};
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::{js, state_order, DashboardUrl};
use ou_monitor::probe_store::ACTIVE_SUBSCRIPTION_STATUSES;
use ou_monitor::records::RecordKind;
use ou_schema_ir::{find_ch_table, PgTableDescriptor};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::owner_notifications::resolve_resource_owners;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// How far ahead an evaluation schedules the next, in minutes (`SLO_EVALUATION_CADENCE_MINUTES`).
pub const SLO_EVALUATION_CADENCE_MINUTES: i64 = 5;
/// The least time between two status-change notifications of one SLO's owners, in minutes.
const STATUS_NOTIFICATION_MIN_INTERVAL_MINUTES: i64 = 60;
/// The at-risk threshold of an SLO that has none (`DEFAULT_AT_RISK_THRESHOLD_PERCENTAGE`).
const DEFAULT_AT_RISK_THRESHOLD_PERCENTAGE: f64 = 20.0;

/// The trailing window the current burn rate is read over, in minutes
/// (`SLO_CURRENT_BURN_RATE_WINDOW_MINUTES`).
pub const SLO_CURRENT_BURN_RATE_WINDOW_MINUTES: i64 = 60;

/// `SloHistory.metricName` of the SLI, in percent (`SloHistoryMetricName.SliPercent`).
pub const SLO_HISTORY_SLI_PERCENT: &str = "sli.percent";
/// `SloHistory.metricName` of the error budget left, in percent
/// (`SloHistoryMetricName.ErrorBudgetRemainingPercent`).
pub const SLO_HISTORY_ERROR_BUDGET_REMAINING_PERCENT: &str = "error.budget.remaining.percent";
/// `SloHistory.metricName` of the current burn rate (`SloHistoryMetricName.BurnRate`).
pub const SLO_HISTORY_BURN_RATE: &str = "burn.rate";

/// Summary of an SLO evaluation sweep.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SloEvaluationSummary {
    /// Number of due SLOs evaluated.
    pub evaluated: u64,
    /// Number of burn-rate alerts or incidents opened/resolved.
    pub burn_rate_actions: u64,
    /// Number of policy tier transitions or alerts/incidents opened/resolved.
    pub policy_tier_actions: u64,
    /// Number of SLOs marked `Misconfigured` due to invalid config.
    pub misconfigured: u64,
}

fn parse_sli_type(raw: &str) -> SliType {
    match raw {
        "Monitor Uptime" => SliType::MonitorUptime,
        "Request Success" => SliType::RequestSuccess,
        "Request Latency" => SliType::RequestLatency,
        "Metric" => SliType::Metric,
        _ => SliType::MonitorUptime,
    }
}

fn parse_window_type(raw: &str) -> SloWindowType {
    match raw {
        "Calendar Month" => SloWindowType::CalendarMonth,
        _ => SloWindowType::Rolling,
    }
}

fn parse_multi_monitor_mode(raw: &str) -> SloMultiMonitorMode {
    match raw {
        "Monitor Seconds Average" => SloMultiMonitorMode::MonitorSecondsAverage,
        _ => SloMultiMonitorMode::AnyDown,
    }
}

fn parse_slo_status(raw: Option<&str>) -> SloStatus {
    match raw.unwrap_or("Healthy") {
        "Healthy" => SloStatus::Healthy,
        "At Risk" => SloStatus::AtRisk,
        "Budget Exhausted" => SloStatus::BudgetExhausted,
        "Misconfigured" => SloStatus::Misconfigured,
        "Paused" => SloStatus::Paused,
        _ => SloStatus::Healthy,
    }
}

fn slo_status_str(status: SloStatus) -> &'static str {
    match status {
        SloStatus::Healthy => "Healthy",
        SloStatus::AtRisk => "At Risk",
        SloStatus::BudgetExhausted => "Budget Exhausted",
        SloStatus::Misconfigured => "Misconfigured",
        SloStatus::Paused => "Paused",
    }
}

/// Default number of due SLOs evaluated concurrently (`SLO_EVALUATION_CONCURRENCY`, `#14693`).
pub const DEFAULT_SLO_EVALUATION_CONCURRENCY: usize = 10;

/// Reads `SLO_EVALUATION_CONCURRENCY` (default `10`, minimum `1`, `#14693`).
pub fn slo_evaluation_concurrency_from_env(env: &EnvSource) -> usize {
    let mut warnings = Vec::new();
    let parsed = env.parse_int(
        "SLO_EVALUATION_CONCURRENCY",
        i64::try_from(DEFAULT_SLO_EVALUATION_CONCURRENCY).unwrap_or(10),
        Some(1),
        None,
        &mut warnings,
    );
    for warning in warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    usize::try_from(parsed)
        .unwrap_or(DEFAULT_SLO_EVALUATION_CONCURRENCY)
        .max(1)
}

/// Evaluates all enabled, non-archived, due SLOs (`nextEvaluationAt IS NULL OR nextEvaluationAt <= now`)
/// of active projects (`getDueSlos`: `ProjectService.getActiveProjectStatusQuery`), processing
/// due SLOs in parallel chunks sized by `SLO_EVALUATION_CONCURRENCY` (default `10`, `#14693`).
pub async fn evaluate_due_slos(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<SloEvaluationSummary, String> {
    evaluate_due_slos_until(deps, now, &ou_workers::execution::JobDeadline::none()).await
}

/// Same as [`evaluate_due_slos`], stopping cleanly between concurrency chunks once `deadline`
/// has passed.
pub async fn evaluate_due_slos_until(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<SloEvaluationSummary, String> {
    if deadline.has_passed() {
        return Ok(SloEvaluationSummary::default());
    }
    let mut summary = SloEvaluationSummary::default();
    let concurrency = slo_evaluation_concurrency_from_env(&deps.env);
    let active_statuses: Vec<String> = ACTIVE_SUBSCRIPTION_STATUSES
        .iter()
        .map(|status| (*status).to_string())
        .collect();
    let rows = sqlx::query(
        r#"SELECT s."_id", s."projectId"
           FROM "ServiceLevelObjective" s
           JOIN "Project" p ON p."_id" = s."projectId" AND p."deletedAt" IS NULL
           WHERE s."deletedAt" IS NULL
             AND COALESCE(s."isArchived", false) = false
             AND COALESCE(s."isEnabled", true) = true
             AND (s."nextEvaluationAt" IS NULL OR s."nextEvaluationAt" <= $1)
             AND COALESCE(p."isBlocked", false) = false
             AND (p."paymentProviderSubscriptionStatus" IS NULL
                  OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
             AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL
                  OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))
           ORDER BY s."nextEvaluationAt" ASC NULLS FIRST, s."_id" ASC
           LIMIT 200"#,
    )
    .bind(now)
    .bind(&active_statuses)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to query due SLOs: {err}"))?;

    let mut targets = Vec::with_capacity(rows.len());
    for row in rows {
        let slo_id: Uuid = row
            .try_get("_id")
            .map_err(|err| format!("SLO _id decode: {err}"))?;
        let project_id: Uuid = row
            .try_get("projectId")
            .map_err(|err| format!("SLO projectId decode: {err}"))?;
        targets.push((project_id, slo_id));
    }

    for chunk in targets.chunks(concurrency) {
        if deadline.has_passed() {
            break;
        }
        let results = join_all(chunk.iter().map(|&(project_id, slo_id)| async move {
            (
                project_id,
                slo_id,
                evaluate_single_slo(deps, project_id, slo_id, now).await,
            )
        }))
        .await;
        for (project_id, slo_id, outcome) in results {
            match outcome {
                Ok(one) => {
                    summary.evaluated += 1;
                    summary.burn_rate_actions += one.burn_rate_actions;
                    summary.policy_tier_actions += one.policy_tier_actions;
                    summary.misconfigured += one.misconfigured;
                }
                Err(err) => {
                    tracing::warn!(
                        slo_id = %slo_id,
                        project_id = %project_id,
                        error = %err,
                        "SLO evaluation failed for single SLO"
                    );
                }
            }
        }
    }

    Ok(summary)
}

/// Evaluates one specific SLO by `(project_id, slo_id)` at instant `now`, as Node's
/// `evaluateSlo` does: the cadence stamp first, then the measurement - or a guard that
/// stops it (Misconfigured, Paused, Waiting) and says why - then everything an evaluation
/// does with what it measured.
pub async fn evaluate_single_slo(
    deps: &ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    now: DateTime<Utc>,
) -> Result<SloEvaluationSummary, String> {
    let mut summary = SloEvaluationSummary::default();
    let row_opt = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "sliType",
                  "targetPercentage"::float8 AS "targetPercentage",
                  "windowType", "windowDays", "timezone", "multiMonitorMode",
                  "metricQueryConfig", "sloStatus", "atRiskThresholdPercentage",
                  "currentErrorBudgetPolicyTierId", "currentErrorBudgetPolicyTierName",
                  "deploymentsAllowed", "deploymentsFrozenAt", "statusChangeNotificationSentAt",
                  "latencyThresholdInMilliseconds"::float8 AS "latencyThresholdInMilliseconds",
                  "requestFilter", "lastAccumulatedBucketEndAt", "firstAccumulatedBucketStartAt",
                  "eventAccumulationFingerprint", "isEnabled", "isArchived"
           FROM "ServiceLevelObjective"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load SLO {slo_id}: {err}"))?;

    let Some(row) = row_opt else {
        return Ok(summary);
    };

    let is_enabled: bool = row
        .try_get::<Option<bool>, _>("isEnabled")
        .unwrap_or(Some(true))
        .unwrap_or(true);
    let is_archived: bool = row
        .try_get::<Option<bool>, _>("isArchived")
        .unwrap_or(Some(false))
        .unwrap_or(false);
    if !is_enabled || is_archived {
        return Ok(summary);
    }

    let name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_default();
    let sli_type_raw: String = row
        .try_get::<Option<String>, _>("sliType")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Monitor Uptime".to_string());
    let sli_type = parse_sli_type(&sli_type_raw);
    let target_percentage: f64 = row
        .try_get::<Option<f64>, _>("targetPercentage")
        .ok()
        .flatten()
        .unwrap_or(0.0);
    let window_type_raw: String = row
        .try_get("windowType")
        .unwrap_or_else(|_| "Rolling".to_string());
    let window_type = parse_window_type(&window_type_raw);
    let window_days_i32: Option<i32> = row.try_get("windowDays").unwrap_or(None);
    let window_days = window_days_i32
        .and_then(|d| u32::try_from(d).ok())
        .filter(|d| *d > 0);
    let timezone: Option<String> = row.try_get("timezone").unwrap_or(None);
    let multi_mode_raw: String = row
        .try_get("multiMonitorMode")
        .unwrap_or_else(|_| "Any Down".to_string());
    let multi_mode = parse_multi_monitor_mode(&multi_mode_raw);
    let metric_cfg_val: Option<Value> = row.try_get("metricQueryConfig").unwrap_or(None);
    // The status before this evaluation (`slo.sloStatus || Healthy`).
    let stored_status: String = row
        .try_get::<Option<String>, _>("sloStatus")
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| HEALTHY.to_string());
    let at_risk_threshold = row
        .try_get::<Option<i32>, _>("atRiskThresholdPercentage")
        .ok()
        .flatten()
        .map_or(DEFAULT_AT_RISK_THRESHOLD_PERCENTAGE, f64::from);
    let prev_tier_id: Option<String> = row
        .try_get::<Option<Uuid>, _>("currentErrorBudgetPolicyTierId")
        .unwrap_or(None)
        .map(|u| u.to_string());
    let prev_tier_name: Option<String> = row
        .try_get("currentErrorBudgetPolicyTierName")
        .unwrap_or(None);
    // Only an explicit false is a freeze (`isSloStoredDeploymentGateAllowed`).
    let stored_deployments_allowed = row
        .try_get::<Option<bool>, _>("deploymentsAllowed")
        .ok()
        .flatten()
        != Some(false);
    let prev_deployments_frozen_at: Option<DateTime<Utc>> =
        row.try_get("deploymentsFrozenAt").unwrap_or(None);
    let status_notification_sent_at: Option<DateTime<Utc>> = row
        .try_get("statusChangeNotificationSentAt")
        .unwrap_or(None);
    let latency_threshold_ms: Option<f64> = row
        .try_get::<Option<f64>, _>("latencyThresholdInMilliseconds")
        .unwrap_or(None)
        .filter(|v| v.is_finite() && *v >= 1.0)
        .map(js_round);
    let request_filter: Option<String> = row.try_get("requestFilter").unwrap_or(None);
    let last_accumulated: Option<DateTime<Utc>> =
        row.try_get("lastAccumulatedBucketEndAt").unwrap_or(None);
    let first_accumulated: Option<DateTime<Utc>> =
        row.try_get("firstAccumulatedBucketStartAt").unwrap_or(None);
    // What the counts were counted for (`eventAccumulationFingerprint`).
    let stored_fingerprint: Option<String> =
        row.try_get("eventAccumulationFingerprint").unwrap_or(None);

    // The cadence first: an evaluation that fails below is not retried every tick.
    stamp_cadence(&deps.pool, slo_id, now).await?;
    // The enabled burn rate rules: a request SLO counts back to their longest lookback.
    let rules = load_enabled_burn_rate_rules(&deps.pool, slo_id).await?;

    // The SLO's labels, stamped as `oneuptime.label.*` on its metrics.
    let label_names = load_slo_label_names(&deps.pool, slo_id).await?;
    let metric_subject = SloMetricSubject {
        project_id,
        slo_id,
        slo_name: Some(name.as_str()),
        label_names: &label_names,
    };
    let dashboard_url = DashboardUrl::from_env(&deps.env);
    let slo_link = slo_markdown_link(&dashboard_url, project_id, slo_id, &name);
    let guard = SloGuard {
        deps,
        project_id,
        slo_id,
        stored_status: &stored_status,
        metric_subject: &metric_subject,
        target_percentage,
        slo_markdown_link: &slo_link,
        now,
    };
    let target_is_valid = target_percentage > 0.0 && target_percentage < 100.0;

    // 1. Compute compliance window honoring Calendar Month + timezone vs Rolling days
    let (window_start, window_end) = match window_type {
        SloWindowType::CalendarMonth => match calendar_month_window(timezone.as_deref(), now) {
            Ok(cw) => (cw.start_date, cw.end_date.min(now)),
            Err(err) => {
                tracing::warn!(slo_id = %slo_id, error = %err, "Invalid calendar timezone");
                summary.misconfigured += 1;
                guard
                    .apply(
                        MISCONFIGURED,
                        "This SLO's time zone is not one OneUptime knows, so its calendar month cannot be measured. Choose its time zone in its settings.",
                    )
                    .await?;
                return Ok(summary);
            }
        },
        SloWindowType::Rolling => rolling_compliance_window(window_days, now),
    };

    // 2. Measure SLI over the compliance window, or stop at a guard that says why not.
    let is_event_sli = matches!(
        sli_type_raw.as_str(),
        "Request Success" | "Request Latency" | "Metric"
    );
    let mut measurement = if !is_event_sli {
        let m_ctx = load_monitor_uptime_context(&deps.pool, project_id, slo_id).await?;
        let reason = if sli_type_raw != "Monitor Uptime" {
            Some("This SLO's SLI type is not one OneUptime measures. Choose Monitor Uptime, Request Success, Request Latency or Metric.")
        } else if m_ctx.attached_monitor_count == 0 {
            Some("No monitors are attached to this SLO, so there is nothing to measure. Attach monitors, or add a monitor rule that matches some.")
        } else if !target_is_valid {
            Some("This SLO's target is outside the valid range - it must be greater than 0 and below 100.")
        } else if m_ctx.monitor_ids.is_empty() {
            Some("None of the monitors attached to this SLO exist any more.")
        } else {
            None
        };
        if let Some(reason) = reason {
            summary.misconfigured += 1;
            guard.apply(MISCONFIGURED, reason).await?;
            return Ok(summary);
        }
        if m_ctx.monitors.iter().all(|m| m.is_paused) {
            guard
                .apply(
                    PAUSED,
                    "Every monitor attached to this SLO is archived or disabled - by hand, by a manual incident or by a maintenance event - so there is no live signal to measure.",
                )
                .await?;
            return Ok(summary);
        }
        let res = compute_time_sli(TimeSliInput {
            monitor_ids: &m_ctx.monitor_ids,
            timelines: &m_ctx.timelines,
            downtime_status_ids: &m_ctx.downtime_status_ids,
            first_measured_at: &m_ctx.first_measured_at,
            window_start,
            window_end,
            now,
            mode: multi_mode,
        });
        if res.total_seconds <= 0.0 {
            // No time measured is no measurement, never a healthy 100%: Waiting while
            // nothing has checked the monitors yet, Misconfigured when they recorded no
            // status in the window.
            let waiting = m_ctx.is_waiting_for_first_check();
            if !waiting {
                summary.misconfigured += 1;
            }
            guard
                .apply(
                    if waiting { WAITING } else { MISCONFIGURED },
                    if waiting {
                        "Nothing has checked the monitors attached to this SLO yet, so it has no time to measure. It is measured automatically from their first check."
                    } else {
                        "The monitors attached to this SLO have not recorded any status in its window yet. It is measured automatically once they do."
                    },
                )
                .await?;
            return Ok(summary);
        }
        let budget = compute_error_budget(
            Some(res.bad_seconds),
            Some(res.sli_percentage),
            res.total_seconds,
            target_percentage,
        )
        .map_err(|e| e.to_string())?;
        let earliest_data = m_ctx.earliest_data();
        MeasuredSli {
            sli_percentage: res.sli_percentage,
            budget_remaining_pct: budget.budget_remaining_percentage,
            budget_total_seconds: Some(budget.budget_total),
            budget_remaining_seconds: Some(budget.budget_remaining),
            good_events: None,
            total_events: None,
            budget_total_events: None,
            budget_remaining_events: None,
            burn_rate: 0.0,
            monitor_ctx: Some(m_ctx),
            event_buckets: Vec::new(),
            earliest_data,
            windows_end: now,
        }
    } else {
        let is_metric = sli_type == SliType::Metric;
        let service_ids = load_slo_service_ids(&deps.pool, slo_id).await?;
        let metric_cfg: Option<SloMetricQueryConfig> = metric_cfg_val
            .clone()
            .and_then(|v| serde_json::from_value::<SloMetricQueryConfig>(v).ok());
        // A request filter reads spans: a Metric SLO has none to read.
        let filter = if is_metric {
            Ok(Vec::new())
        } else {
            parse_slo_request_filter(request_filter.as_deref())
        };
        let metric_error = if is_metric {
            match metric_cfg.as_ref() {
                None => Some(
                    "Choose the metric this SLO counts, such as http.server.request.duration."
                        .to_string(),
                ),
                Some(cfg) => validate_metric_query_config(cfg)
                    .err()
                    .map(|e| e.to_string()),
            }
        } else {
            None
        };
        let reason = if service_ids.is_empty() {
            Some(if is_metric {
                "No services are chosen for this SLO, so there is no metric to measure. Choose the services whose metric it measures.".to_string()
            } else {
                "No services are chosen for this SLO, so there are no requests to measure. Choose the services whose requests it measures.".to_string()
            })
        } else if let Some(error) = metric_error {
            Some(format!(
                "This SLO's metric cannot be counted: {error} Fix it in Settings, What It Measures."
            ))
        } else if let Err(error) = &filter {
            // Counting every request while the SLO says it counts some would be a wrong SLI.
            Some(format!(
                "This SLO's request filter cannot be read: {} Fix it in Settings, What It Measures.",
                error.message()
            ))
        } else if sli_type == SliType::RequestLatency && latency_threshold_ms.is_none() {
            Some("This SLO has no latency threshold, so no request can be measured as fast enough. Set the latency threshold in its settings.".to_string())
        } else if !target_is_valid {
            Some("This SLO's target is outside the valid range - it must be greater than 0 and below 100.".to_string())
        } else {
            None
        };
        if let Some(reason) = reason {
            summary.misconfigured += 1;
            guard.apply(MISCONFIGURED, &reason).await?;
            return Ok(summary);
        }
        let filter = filter.unwrap_or_default();
        let counter = match metric_cfg.as_ref().filter(|_| is_metric) {
            Some(config) => EventCounter::Metric {
                service_ids: &service_ids,
                config,
            },
            None => EventCounter::Requests {
                service_ids: &service_ids,
                sli_type,
                latency_threshold_ms,
                filter: &filter,
            },
        };
        // What the counts are counted for: another starts the counting again.
        let fingerprint = event_accumulation_fingerprint(
            &sli_type_raw,
            &service_ids,
            latency_threshold_ms,
            request_filter.as_deref().filter(|_| !is_metric),
            metric_cfg_val.as_ref().filter(|_| is_metric),
        );
        // Every window ends at the newest settled step, a few minutes behind now, so a step
        // is summed only once its events have arrived (`countedUntil`): a rolling window
        // reaches back from there, a calendar month from its first day.
        let counted_until = settled_request_step_end(now);
        let (window_start, window_end) = match window_type {
            SloWindowType::Rolling => rolling_compliance_window(window_days, counted_until),
            SloWindowType::CalendarMonth => (window_start, counted_until),
        };
        // The oldest time this evaluation needs counts for: the window's start, or the
        // longest burn rate rule's lookback when that is older.
        let longest_lookback = rules
            .iter()
            .map(|rule| i64::from(rule.long_window_minutes))
            .fold(SLO_CURRENT_BURN_RATE_WINDOW_MINUTES, i64::max);
        let needed_from = window_start.min(counted_until - Duration::minutes(longest_lookback));
        let counted = match deps.clickhouse.as_ref() {
            Some(ch) => {
                let counted = measure_events(
                    ch,
                    project_id,
                    slo_id,
                    &counter,
                    needed_from,
                    first_accumulated,
                    last_accumulated,
                    stored_fingerprint.as_deref() == Some(fingerprint.as_str()),
                    now,
                )
                .await?;
                // What the counts now cover, at once and without hooks: they are kept
                // already, so the next evaluation carries on from here whatever happens to
                // this one.
                sqlx::query(
                    r#"UPDATE "ServiceLevelObjective"
                       SET "firstAccumulatedBucketStartAt" = $2,
                           "lastAccumulatedBucketEndAt" = $3,
                           "eventAccumulationFingerprint" = $4
                       WHERE "_id" = $1"#,
                )
                .bind(slo_id)
                .bind(counted.first)
                .bind(counted.last)
                .bind(&fingerprint)
                .execute(&deps.pool)
                .await
                .map_err(|err| format!("Failed to save what SLO {slo_id} has counted: {err}"))?;
                Some(counted)
            }
            None => None,
        };
        // The steps of this counting only, from the oldest window the evaluation reads - a
        // burn rate rule's can reach back past the SLO's own - each sum keeping to its own
        // window: what a counting before it counted, before its services or its filter
        // changed, is not read (`getCountedWindowStart`).
        let read_from = counted.map_or(window_start, |counted| needed_from.max(counted.first));
        let buckets = if let Some(ch) = deps.clickhouse.as_ref() {
            load_slo_event_buckets_from_ch(ch, project_id, slo_id, read_from, window_end).await?
        } else {
            Vec::new()
        };
        let ev_res = compute_event_sli(&buckets, window_start, window_end, None);
        if ev_res.total_count == 0 {
            summary.misconfigured += 1;
            // A Metric SLO whose metric's points are of a kind it does not count - a gauge,
            // which every cloud metric is - waits for ever: its feed says why. Read only on
            // the way into Misconfigured, which is when the feed is told.
            let uncounted = match (deps.clickhouse.as_ref(), metric_cfg.as_ref()) {
                (Some(ch), Some(config)) if is_metric && stored_status != MISCONFIGURED => {
                    metric_uncounted_reason(
                        ch,
                        project_id,
                        &service_ids,
                        config,
                        (window_start, now),
                    )
                    .await
                }
                _ => None,
            };
            guard
                .apply(
                    MISCONFIGURED,
                    if let Some(reason) = uncounted {
                        reason
                    } else if is_metric {
                        "The services this SLO measures have not sent an event of its metric in its window yet. It is measured automatically once the metric reaches OneUptime."
                    } else {
                        "The services this SLO measures have not served a request in its window yet. It is measured automatically once their traces reach OneUptime."
                    },
                )
                .await?;
            return Ok(summary);
        }
        let good_f = ev_res.good_count as f64;
        let total_f = ev_res.total_count as f64;
        let sli_pct = ev_res.sli_percentage.unwrap_or(100.0);
        let bad = (total_f - good_f).max(0.0);
        let budget =
            compute_error_budget(Some(bad), ev_res.sli_percentage, total_f, target_percentage)
                .map_err(|e| e.to_string())?;
        let earliest_data = counted
            .map(|counted| counted.first)
            .or_else(|| buckets.iter().map(|b| b.bucket_start).min());
        MeasuredSli {
            sli_percentage: sli_pct,
            budget_remaining_pct: budget.budget_remaining_percentage,
            budget_total_seconds: None,
            budget_remaining_seconds: None,
            good_events: Some(good_f),
            total_events: Some(total_f),
            budget_total_events: Some(budget.budget_total),
            budget_remaining_events: Some(budget.budget_remaining),
            burn_rate: 0.0,
            monitor_ctx: None,
            event_buckets: buckets,
            earliest_data,
            windows_end: counted_until,
        }
    };

    // The current burn rate is the trailing hour's (`SLO_CURRENT_BURN_RATE_WINDOW_MINUTES`),
    // not the compliance window's: what the SLO page, its `burn.rate` history and its
    // `oneuptime.slo.burn.rate` metric say.
    measurement.burn_rate = measure_subwindow_burn_rate(
        sli_type,
        &measurement,
        multi_mode,
        target_percentage,
        measurement.windows_end - Duration::minutes(SLO_CURRENT_BURN_RATE_WINDOW_MINUTES),
        measurement.windows_end,
    )?
    .0;

    // A request SLI's budget, so its records say requests, never a duration.
    let request_budget = is_event_sli.then(|| SloFeedRequestBudget {
        sli_type: sli_type_raw.clone(),
        remaining_events: measurement.budget_remaining_events.unwrap_or(0.0),
    });
    let budget_remaining_seconds = measurement.budget_remaining_seconds.unwrap_or(0.0);

    // 3. The status, with hysteresis. The guards' statuses are never the math's: an SLO
    //    measured again after one classifies from its budget alone.
    let hysteresis_input = if is_unmeasured_status(&stored_status) {
        SloStatus::Healthy
    } else {
        parse_slo_status(Some(stored_status.as_str()))
    };
    let new_status = slo_status_str(compute_slo_status(
        measurement.budget_remaining_pct,
        hysteresis_input,
        at_risk_threshold,
    ));
    let status_changed = new_status != stored_status;
    // Owners hear of a move into At Risk or Budget Exhausted, at most once an hour - but an
    // escalation into Budget Exhausted is never held back.
    let is_escalation_to_exhausted =
        new_status == BUDGET_EXHAUSTED && stored_status != BUDGET_EXHAUSTED;
    let is_notification_rate_limit_cleared = status_notification_sent_at
        .is_none_or(|at| (now - at).num_minutes() >= STATUS_NOTIFICATION_MIN_INTERVAL_MINUTES);
    let should_notify_owners = status_changed
        && (new_status == AT_RISK || new_status == BUDGET_EXHAUSTED)
        && (is_escalation_to_exhausted || is_notification_rate_limit_cleared);

    // 4. The error budget policy's tier, with its hysteresis, and the deploy gate read off it.
    let all_tiers = load_policy_tiers(&deps.pool, slo_id).await?;
    let tier_records: Vec<SloErrorBudgetPolicyTierRecord> = all_tiers
        .iter()
        .filter(|t| t.is_enabled)
        .map(|t| t.record.clone())
        .collect();
    let active_tier = compute_slo_policy_tier(
        measurement.budget_remaining_pct,
        &tier_records,
        prev_tier_id.as_deref(),
    );
    let active_tier_id_opt = active_tier.map(|t| t.id.clone());
    let active_tier_name_opt = active_tier.map(|t| t.name.clone());
    let tier_changed = active_tier_id_opt != prev_tier_id;
    let deploy_gate = evaluate_deploy_gate(
        active_tier,
        if stored_deployments_allowed {
            None
        } else {
            prev_deployments_frozen_at
        },
        now,
    );
    let gate_transition = match (stored_deployments_allowed, deploy_gate.deployments_allowed) {
        (true, false) => Some(DeploymentGateTransition::Frozen),
        (false, true) => Some(DeploymentGateTransition::Allowed),
        _ => None,
    };

    // The re-read, as late as it can be: an SLO disabled, archived or deleted after the
    // sweep began stops here, before anything describes it.
    if !is_slo_still_evaluated(&deps.pool, slo_id).await? {
        log_slo_no_longer_evaluated(project_id, slo_id);
        return Ok(summary);
    }

    // 5. Persist updated SLO state to PostgreSQL
    let active_tier_uuid = active_tier_id_opt
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok());
    // The time the SLO entered its tier: now on a change, kept while it stays, and none
    // without a tier.
    let keep_entered_at = !tier_changed && active_tier_uuid.is_some();
    let entered_at = if tier_changed && active_tier_uuid.is_some() {
        Some(now)
    } else {
        None
    };
    sqlx::query(
        r#"UPDATE "ServiceLevelObjective"
           SET "currentSliPercentage" = $2::float8::numeric,
               "errorBudgetRemainingPercentage" = $3::float8::numeric,
               "errorBudgetTotalSeconds" = $4::float8::numeric,
               "errorBudgetRemainingSeconds" = $5::float8::numeric,
               "goodEventCount" = $6,
               "totalEventCount" = $7,
               "errorBudgetTotalEvents" = $8::float8::numeric,
               "errorBudgetRemainingEvents" = $9::float8::numeric,
               "currentBurnRate" = $10::float8::numeric,
               "sloStatus" = $11,
               "currentErrorBudgetPolicyTierId" = $12,
               "currentErrorBudgetPolicyTierName" = $13,
               "currentErrorBudgetPolicyTierEnteredAt" =
                   CASE WHEN $14 THEN "currentErrorBudgetPolicyTierEnteredAt" ELSE $15 END,
               "deploymentsAllowed" = $16,
               "deploymentsFrozenAt" = $17,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(slo_id)
    .bind(measurement.sli_percentage)
    .bind(measurement.budget_remaining_pct)
    .bind(measurement.budget_total_seconds.map(f64::round))
    .bind(measurement.budget_remaining_seconds.map(f64::round))
    .bind(measurement.good_events.map(|v| v.round() as i64))
    .bind(measurement.total_events.map(|v| v.round() as i64))
    .bind(measurement.budget_total_events)
    .bind(measurement.budget_remaining_events)
    .bind(measurement.burn_rate)
    .bind(new_status)
    .bind(active_tier_uuid)
    .bind(active_tier_name_opt.as_deref())
    .bind(keep_entered_at)
    .bind(entered_at)
    .bind(deploy_gate.deployments_allowed)
    .bind(deploy_gate.deployments_frozen_at)
    .execute(&deps.pool)
    .await
    .map_err(|err| format!("Failed to update ServiceLevelObjective {slo_id}: {err}"))?;

    // 6. What changed, after the write that committed it: the StatusChanged item, the
    //    policy's change on the feed and in the channels, and the status in the channels.
    let status_measurement = SloFeedStatusMeasurement {
        sli_percentage: measurement.sli_percentage,
        target_percentage,
        error_budget_remaining_percentage: measurement.budget_remaining_pct,
        error_budget_remaining_seconds: budget_remaining_seconds,
        request_budget: request_budget.clone(),
        current_burn_rate: measurement.burn_rate,
        current_burn_rate_window_in_minutes: SLO_CURRENT_BURN_RATE_WINDOW_MINUTES as f64,
        at_risk_threshold_percentage: at_risk_threshold,
    };
    if status_changed {
        let parts = status_changed_feed_parts(
            &slo_link,
            Some(stored_status.as_str()),
            new_status,
            Some(&status_measurement),
            None,
        );
        let (feed_info, more) = to_slo_feed_markdown(&parts);
        post_slo_feed_item(
            &deps.service,
            project_id,
            slo_id,
            STATUS_CHANGED,
            slo_status_color(new_status),
            feed_info,
            more,
            now,
        )
        .await;
    }
    let policy = PolicyChange {
        tier_changed,
        previous_tier_name: prev_tier_name.as_deref(),
        previous_tier: all_tiers
            .iter()
            .find(|t| prev_tier_id.as_deref() == Some(t.record.id.as_str())),
        new_tier: active_tier_id_opt
            .as_deref()
            .and_then(|id| all_tiers.iter().find(|t| t.record.id == id)),
        gate_transition,
        deployments_allowed: deploy_gate.deployments_allowed,
        budget_remaining_pct: measurement.budget_remaining_pct,
        budget_remaining_seconds,
        request_budget: request_budget.as_ref(),
    };
    post_policy_change(deps, project_id, slo_id, &slo_link, &policy, now).await;
    post_slo_status_change(
        deps,
        project_id,
        slo_id,
        Some(stored_status.as_str()),
        new_status,
        now,
        |from| {
            slo_feed_chat_markdown(&status_changed_feed_parts(
                &slo_link,
                from,
                new_status,
                Some(&status_measurement),
                None,
            ))
        },
    )
    .await;

    // 7. The reading: the history rows its charts read, then the same values as
    //    `oneuptime.slo.*` metrics. Each is non-fatal, as in Node: a ClickHouse failure
    //    must never cost the owners or the burn rate rules and tiers below.
    write_slo_history_snapshot(deps, project_id, slo_id, &measurement, now).await;
    let values = SloMetricValues {
        sli_percent: Some(measurement.sli_percentage),
        target_percent: Some(target_percentage),
        error_budget_remaining_percent: Some(measurement.budget_remaining_pct),
        // A request or metric SLI's budget is in requests: no seconds.
        error_budget_remaining_seconds: measurement.budget_remaining_seconds,
        burn_rate: Some(measurement.burn_rate),
        status: status_metric_value(new_status),
    };
    if let Err(err) = save_slo_metrics(deps, &metric_subject, &values).await {
        tracing::error!(
            slo_id = %slo_id,
            project_id = %project_id,
            "Slo:EvaluateSlos - Error writing SLO metrics for SLO {slo_id}: {err}"
        );
    }

    // 8. The owners, on a move into At Risk or Budget Exhausted. The rate limit is stamped
    //    only when somebody was reached.
    if should_notify_owners {
        let link = crate::slo_feed::slo_link(&dashboard_url, project_id, slo_id);
        let notified = send_slo_status_change_notification(
            deps,
            &SloStatusChangeNotice {
                project_id,
                slo_id,
                slo_name: &name,
                new_status,
                sli_percentage: measurement.sli_percentage,
                target_percentage,
                error_budget_remaining_percentage: measurement.budget_remaining_pct,
                error_budget_remaining_seconds: budget_remaining_seconds,
                request_budget: request_budget.as_ref(),
                slo_view_link: &link,
            },
        )
        .await;
        if notified {
            sqlx::query(
                r#"UPDATE "ServiceLevelObjective" SET "statusChangeNotificationSentAt" = $2
                   WHERE "_id" = $1"#,
            )
            .bind(slo_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(|err| {
                format!("Failed to stamp the status notification of SLO {slo_id}: {err}")
            })?;
        }
    }

    // 9. The burn rate rules, then the tiers' alerts and incidents.
    let current_tier = active_tier_id_opt
        .as_deref()
        .and_then(|id| all_tiers.iter().find(|t| t.record.id == id));
    let record_ctx = RecordContext {
        deps,
        project_id,
        slo_id,
        measures_monitors: !is_event_sli,
        slo_name: &name,
        dashboard_url: &dashboard_url,
        // What the records' templates read: the numbers this evaluation just saved, and the
        // tier it put the SLO in (`SloEvaluationContext`).
        template: SloTemplateContext {
            slo_id: slo_id.to_string(),
            slo_name: &name,
            slo_link: crate::slo_feed::slo_link(&dashboard_url, project_id, slo_id),
            slo_status: new_status,
            target_percentage,
            current_sli_percentage: measurement.sli_percentage,
            error_budget_remaining_percentage: measurement.budget_remaining_pct,
            error_budget_remaining_seconds: budget_remaining_seconds,
            request_budget: request_budget.as_ref(),
            is_calendar_month: window_type == SloWindowType::CalendarMonth,
            window_days,
            timezone: timezone.as_deref(),
            policy_tier: current_tier.map(template_policy_tier),
        },
        now,
    };
    for rule in &rules {
        match evaluate_burn_rate_rule(
            &record_ctx,
            rule,
            sli_type,
            &measurement,
            multi_mode,
            target_percentage,
        )
        .await
        {
            Ok(actions) => summary.burn_rate_actions += actions,
            Err(err) => tracing::error!(
                slo_id = %slo_id,
                project_id = %project_id,
                "Slo:EvaluateSlos - Error evaluating burn rate rule {} for SLO {slo_id}: {err}",
                rule.id
            ),
        }
    }
    // The tiers the SLO is not in first, so a superseded record closes before the new
    // tier's opens.
    let mut ordered: Vec<&FullPolicyTier> = all_tiers
        .iter()
        .filter(|t| t.is_enabled && Some(t.record.id.as_str()) != active_tier_id_opt.as_deref())
        .collect();
    ordered.extend(current_tier);
    for tier in ordered {
        match evaluate_policy_tier_outputs(&record_ctx, tier, current_tier).await {
            Ok(actions) => summary.policy_tier_actions += actions,
            Err(err) => tracing::error!(
                slo_id = %slo_id,
                project_id = %project_id,
                "Slo:EvaluateSlos - Error evaluating error budget policy tier {} for SLO {slo_id}: {err}",
                tier.id_uuid
            ),
        }
    }

    Ok(summary)
}

/// Marks the evaluation's cadence (`lastEvaluatedAt`, `nextEvaluationAt`), first and
/// without hooks, as Node's `updateColumnsByIdWithoutHooks` does: worker bookkeeping no
/// workflow or open page follows.
async fn stamp_cadence(pool: &PgPool, slo_id: Uuid, now: DateTime<Utc>) -> Result<(), String> {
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
async fn is_slo_still_evaluated(pool: &PgPool, slo_id: Uuid) -> Result<bool, String> {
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

fn log_slo_no_longer_evaluated(project_id: Uuid, slo_id: Uuid) {
    tracing::debug!(
        slo_id = %slo_id,
        project_id = %project_id,
        "Slo:EvaluateSlos - Skipping SLO {slo_id}: it was disabled, archived or deleted after this sweep started, so this evaluation writes nothing for it."
    );
}

/// A guard that stops the measurement (`setGuardStatusAndResolveOpenAlerts`): Waiting,
/// Misconfigured or Paused, and why.
struct SloGuard<'a> {
    deps: &'a ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    stored_status: &'a str,
    metric_subject: &'a SloMetricSubject<'a>,
    target_percentage: f64,
    slo_markdown_link: &'a MarkdownText,
    now: DateTime<Utc>,
}

impl SloGuard<'_> {
    /// Gives the SLO `status`, for `reason`. On the transition only, and only while the SLO
    /// is still evaluated: the target metric, the burn rate rules' open alerts and incidents
    /// resolved (nothing new can be raised while the SLO is not measured), then the status
    /// and its StatusChanged item - in that order, so a resolve that fails is tried again on
    /// the next tick. The error budget policy's tier and the deploy gate stay as they were:
    /// an unmeasured budget is not a recovered one. An unchanged status posts only the target.
    async fn apply(&self, status: &str, reason: &str) -> Result<(), String> {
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
fn burn_rate_fingerprint(slo_id: Uuid, rule_id: Uuid) -> String {
    format!("slo:{slo_id}:burn-rule:{rule_id}")
}

/// `getPolicyTierFingerprint`: the series a policy tier's records carry.
fn policy_tier_fingerprint(slo_id: Uuid, tier_id: &str) -> String {
    format!("slo:{slo_id}:policy-tier:{tier_id}")
}

/// What an evaluation did to the error budget policy, for its feed item and channel post.
struct PolicyChange<'a> {
    tier_changed: bool,
    previous_tier_name: Option<&'a str>,
    previous_tier: Option<&'a FullPolicyTier>,
    new_tier: Option<&'a FullPolicyTier>,
    gate_transition: Option<DeploymentGateTransition>,
    deployments_allowed: bool,
    budget_remaining_pct: f64,
    budget_remaining_seconds: f64,
    request_budget: Option<&'a SloFeedRequestBudget>,
}

fn feed_policy_tier(tier: &FullPolicyTier) -> SloFeedPolicyTier {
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
async fn post_policy_change(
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
struct RecordContext<'a> {
    deps: &'a ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    /// Whether the SLO measures monitors (Monitor Uptime), whose maintenance holds
    /// creation back.
    measures_monitors: bool,
    slo_name: &'a str,
    dashboard_url: &'a DashboardUrl,
    /// What the records' templates read of the SLO: the numbers this evaluation saved, and
    /// the tier of its error budget policy it put the SLO in.
    template: SloTemplateContext<'a>,
    now: DateTime<Utc>,
}

impl RecordContext<'_> {
    /// Whether the SLO's budget is counted in requests (or in a metric's events), so its
    /// records say so rather than a duration.
    fn is_request_sli(&self) -> bool {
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

    const fn kind(self) -> RecordKind {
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

    const fn state_table(self) -> &'static str {
        match self {
            Self::Alert => "AlertState",
            Self::Incident => "IncidentState",
        }
    }

    const fn severity_table(self) -> &'static str {
        match self {
            Self::Alert => "AlertSeverity",
            Self::Incident => "IncidentSeverity",
        }
    }

    const fn severity_column(self) -> &'static str {
        match self {
            Self::Alert => "alertSeverityId",
            Self::Incident => "incidentSeverityId",
        }
    }

    /// The record's number with the project's prefix, and its number.
    const fn number_columns(self) -> (&'static str, &'static str) {
        match self {
            Self::Alert => ("alertNumberWithPrefix", "alertNumber"),
            Self::Incident => ("incidentNumberWithPrefix", "incidentNumber"),
        }
    }

    /// Where the Dashboard shows the record, under the project.
    const fn route(self) -> &'static str {
        match self {
            Self::Alert => "alerts",
            Self::Incident => "incidents",
        }
    }

    /// The source's stamp of when it last raised this output.
    const fn created_column(self) -> &'static str {
        match self {
            Self::Alert => "lastAlertCreatedAt",
            Self::Incident => "lastIncidentCreatedAt",
        }
    }

    /// The source's stamp of when this output last closed.
    const fn resolved_column(self) -> &'static str {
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
struct OutputListTables {
    on_call_policies: &'static str,
    labels: &'static str,
    owner_users: &'static str,
    owner_teams: &'static str,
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
    const fn source_column(self) -> &'static str {
        match self {
            Self::BurnRateRule => "serviceLevelObjectiveBurnRateRuleId",
            Self::PolicyTier => "serviceLevelObjectiveErrorBudgetPolicyTierId",
        }
    }

    /// The join tables of `output`'s on-call policies, labels and owners.
    const fn list_tables(self, output: SloOutput) -> OutputListTables {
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
struct OutputSettings {
    severity_id: Option<Uuid>,
    title_template: Option<String>,
    description_template: Option<String>,
    remediation_notes_template: Option<String>,
    /// Only its owners and the project's admins see it (`isAlertPrivate`, `isIncidentPrivate`).
    is_private: bool,
}

/// What a rule or a tier sets for its records.
#[derive(Debug, Clone, Default)]
struct SourceOutputs {
    alert: OutputSettings,
    incident: OutputSettings,
    /// Whether the SLO's owners own its records too (`addSloOwnersAsOwners`).
    add_slo_owners: bool,
}

impl SourceOutputs {
    fn of(&self, output: SloOutput) -> &OutputSettings {
        match output {
            SloOutput::Alert => &self.alert,
            SloOutput::Incident => &self.incident,
        }
    }
}

/// A source row's output settings, each flag read as Node reads it (`=== true`).
fn read_outputs(row: &sqlx::postgres::PgRow) -> SourceOutputs {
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
struct RecordSource<'a> {
    kind: SourceKind,
    table: &'static str,
    id: Uuid,
    name: &'a str,
    fingerprint: String,
    /// "burn rate rule", in a sentence.
    noun: &'static str,
    /// "Burn rate rule", opening an item.
    feed_noun: &'static str,
    /// "rule", as in "this rule's alert".
    short_noun: &'static str,
    resolved_by_hand_follow_up: &'static str,
    alert_raised: &'static str,
    alert_resolved: &'static str,
    incident_declared: &'static str,
    incident_resolved: &'static str,
    should_create_alert: bool,
    should_create_incident: bool,
    auto_resolve_alert: bool,
    auto_resolve_incident: bool,
    /// The quiet time after an output closed before it may be raised again, in minutes.
    refire_suppression_minutes: i64,
    lifecycle: Lifecycle,
    outputs: &'a SourceOutputs,
}

impl RecordSource<'_> {
    /// "Burn rate rule <id>", how a log line opens about the source
    /// (`getSloRecordSourceLabel`).
    fn label(&self) -> String {
        format!("{} {}", self.feed_noun, self.id)
    }

    fn should_create(&self, output: SloOutput) -> bool {
        match output {
            SloOutput::Alert => self.should_create_alert,
            SloOutput::Incident => self.should_create_incident,
        }
    }

    fn auto_resolves(&self, output: SloOutput) -> bool {
        match output {
            SloOutput::Alert => self.auto_resolve_alert,
            SloOutput::Incident => self.auto_resolve_incident,
        }
    }

    fn raised_event(&self, output: SloOutput) -> &'static str {
        match output {
            SloOutput::Alert => self.alert_raised,
            SloOutput::Incident => self.incident_declared,
        }
    }

    fn resolved_event(&self, output: SloOutput) -> &'static str {
        match output {
            SloOutput::Alert => self.alert_resolved,
            SloOutput::Incident => self.incident_resolved,
        }
    }
}

/// A source's four lifecycle stamps: an output is open while it was created after it was
/// last resolved (`isBurnRateRuleAlertFiring`).
#[derive(Debug, Clone, Copy, Default)]
struct Lifecycle {
    last_alert_created_at: Option<DateTime<Utc>>,
    last_alert_resolved_at: Option<DateTime<Utc>>,
    last_incident_created_at: Option<DateTime<Utc>>,
    last_incident_resolved_at: Option<DateTime<Utc>>,
}

fn is_open(created: Option<DateTime<Utc>>, resolved: Option<DateTime<Utc>>) -> bool {
    match (created, resolved) {
        (Some(created), Some(resolved)) => created > resolved,
        (Some(_), None) => true,
        _ => false,
    }
}

impl Lifecycle {
    fn is_open(&self, output: SloOutput) -> bool {
        match output {
            SloOutput::Alert => is_open(self.last_alert_created_at, self.last_alert_resolved_at),
            SloOutput::Incident => is_open(
                self.last_incident_created_at,
                self.last_incident_resolved_at,
            ),
        }
    }

    fn last_resolved_at(&self, output: SloOutput) -> Option<DateTime<Utc>> {
        match output {
            SloOutput::Alert => self.last_alert_resolved_at,
            SloOutput::Incident => self.last_incident_resolved_at,
        }
    }
}

/// Whether an output resolved `last_resolved_at` is still within its re-fire suppression.
fn is_within_refire_suppression(
    now: DateTime<Utc>,
    last_resolved_at: Option<DateTime<Utc>>,
    minutes: i64,
) -> bool {
    last_resolved_at.is_some_and(|at| (now - at).num_minutes() < minutes)
}

/// Stamps `columns` of the source's row at the evaluation's clock, in one write.
async fn stamp_source(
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
struct SloRecordDeclaration {
    /// Why the records exist, in the evaluation's own words: never templated.
    root_cause: String,
    /// The template variables, which the raised items quote too.
    variables: SloTemplateVariables,
    alert: SloRecordCopy,
    incident: SloRecordCopy,
}

impl SloRecordDeclaration {
    fn copy(&self, output: SloOutput) -> &SloRecordCopy {
        match output {
            SloOutput::Alert => &self.alert,
            SloOutput::Incident => &self.incident,
        }
    }
}

/// A tier as `{{policyTier}}` and its siblings read it (`toPolicyTierTemplateValues`).
fn template_policy_tier(tier: &FullPolicyTier) -> SloTemplatePolicyTier<'_> {
    SloTemplatePolicyTier {
        name: &tier.record.name,
        threshold_percentage: tier.record.threshold_percentage,
        what_we_do: &tier.record.what_we_do,
    }
}

/// A burn rate rule's records (`buildBurnRateDeclaration`): its templates rendered with the
/// SLO and the burn that made it fire, or the built-in words - a request SLO's say requests.
fn build_burn_rate_declaration(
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
fn build_policy_tier_declaration(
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
fn feed_measurement_lines(kind: SourceKind, variables: &SloTemplateVariables) -> Vec<MarkdownText> {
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
async fn post_record_raised(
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
async fn post_record_resolved(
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
async fn resolve_source_outputs(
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
async fn close_output(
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
async fn fire_source(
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
enum SloRecordOpen {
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
async fn open_slo_record(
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
fn is_creation_disabled(deps: &ExecutorDeps, output: SloOutput) -> bool {
    // A value that is not a switch is warned about where the server starts.
    let mut warnings = Vec::new();
    deps.env
        .parse_switch(output.kind().disabling_env(), false, false, &mut warnings)
}

/// The project's first severity of `output` that is not archived: a default OneUptime
/// picks itself is never an archived one.
async fn default_severity(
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
struct OutputListIds {
    on_call_policies: Vec<Uuid>,
    labels: Vec<Uuid>,
    owner_users: Vec<Uuid>,
    owner_teams: Vec<Uuid>,
}

/// The on-call policies, labels and owners the source sets for `output`, read only when it
/// raises one.
async fn load_output_lists(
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
async fn read_join_ids(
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
async fn usable_in_project(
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

fn uuid_texts(ids: &[Uuid]) -> Vec<String> {
    ids.iter().map(Uuid::to_string).collect()
}

/// The owners `output` is created with (`getSloRecordOwners`), as its create hands them over
/// (`HandedOverOwners.toMiscDataProps`), notified: the source's own and, when it asks, the
/// SLO's. A user who is a member of a team being added is left out - the team covers them,
/// and its members would be told twice. Never fails: a read that fails costs the
/// de-duplication, or the SLO's owners, never the record.
async fn record_owners(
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
async fn load_slo_owner_users(ctx: &RecordContext<'_>) -> Vec<Uuid> {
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
async fn team_member_ids(pool: &PgPool, teams: &[Uuid]) -> Result<HashSet<Uuid>, sqlx::Error> {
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
fn record_table(name: &str) -> Result<&'static PgTableDescriptor, String> {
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
    fn of(deps: &'a ExecutorDeps) -> Self {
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
struct RecordStates {
    resolved: Option<Uuid>,
    unresolved: Vec<Uuid>,
}

async fn record_states(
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
async fn open_slo_records(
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
async fn find_open_slo_record(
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
async fn is_any_slo_monitor_under_ongoing_maintenance(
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

/// One burn rate rule (`evaluateBurnRateRule`): it fires on a full long window when both
/// windows breach its threshold (and the long one counted enough requests); a breached long
/// window with a recovered short one holds; otherwise what it has open is resolved.
async fn evaluate_burn_rate_rule(
    ctx: &RecordContext<'_>,
    rule: &FullBurnRateRule,
    sli_type: SliType,
    measurement: &MeasuredSli,
    multi_mode: SloMultiMonitorMode,
    target_percentage: f64,
) -> Result<u64, String> {
    let source = RecordSource {
        kind: SourceKind::BurnRateRule,
        table: "ServiceLevelObjectiveBurnRateRule",
        id: rule.id,
        name: &rule.name,
        fingerprint: burn_rate_fingerprint(ctx.slo_id, rule.id),
        noun: "burn rate rule",
        feed_noun: "Burn rate rule",
        short_noun: "rule",
        resolved_by_hand_follow_up: "The burn has recovered, so the rule can fire again.",
        alert_raised: BURN_RATE_ALERT_RAISED,
        alert_resolved: BURN_RATE_ALERT_RESOLVED,
        incident_declared: BURN_RATE_INCIDENT_DECLARED,
        incident_resolved: BURN_RATE_INCIDENT_RESOLVED,
        should_create_alert: rule.should_create_alert,
        should_create_incident: rule.should_create_incident,
        auto_resolve_alert: rule.auto_resolve_alert,
        auto_resolve_incident: rule.auto_resolve_incident,
        // Its long window unless it says otherwise.
        refire_suppression_minutes: rule
            .refire_suppression_minutes
            .map_or(i64::from(rule.long_window_minutes), i64::from),
        lifecycle: rule.lifecycle,
        outputs: &rule.outputs,
    };
    if rule.burn_rate_threshold.is_nan()
        || rule.burn_rate_threshold <= 0.0
        || rule.long_window_minutes == 0
        || rule.short_window_minutes == 0
    {
        let root_cause = text("Auto-resolved because this SLO burn rate rule no longer has a valid threshold and window configuration, so it can no longer justify staying open.");
        return resolve_source_outputs(ctx, &source, &root_cause, false).await;
    }
    let long_minutes = i64::from(rule.long_window_minutes);
    // Both windows end where the measurement's do: a request SLI's at its newest settled
    // step, so a 5-minute window holds the newest counted step rather than none.
    let windows_end = measurement.windows_end;
    let has_full_long_window = measurement
        .earliest_data
        .is_some_and(|earliest| earliest <= windows_end - Duration::minutes(long_minutes));
    if has_full_long_window {
        let (long_burn, long_samples) = measure_subwindow_burn_rate(
            sli_type,
            measurement,
            multi_mode,
            target_percentage,
            windows_end - Duration::minutes(long_minutes),
            windows_end,
        )?;
        let (short_burn, _) = measure_subwindow_burn_rate(
            sli_type,
            measurement,
            multi_mode,
            target_percentage,
            windows_end - Duration::minutes(i64::from(rule.short_window_minutes)),
            windows_end,
        )?;
        // A request SLI's windows are counted in requests: a rule does not fire on fewer
        // than its minimum in its long window. Every second is a sample of a time SLI.
        let enough_samples = sli_type == SliType::MonitorUptime
            || rule
                .minimum_sample_count
                .filter(|m| *m > 0)
                .is_none_or(|minimum| long_samples >= f64::from(minimum));
        let threshold = rule.burn_rate_threshold;
        if long_burn >= threshold && short_burn >= threshold && enough_samples {
            if !is_slo_still_evaluated(&ctx.deps.pool, ctx.slo_id).await? {
                return Ok(0);
            }
            let declaration = build_burn_rate_declaration(ctx, rule, long_burn, short_burn);
            return fire_source(ctx, &source, &declaration).await;
        }
        // A breached long window with a recovered short one is neither firing nor resolved.
        if long_burn >= threshold {
            return Ok(0);
        }
    }
    let root_cause = if has_full_long_window {
        text("Burn rate dropped below threshold.")
    } else if sli_type == SliType::MonitorUptime {
        FeedMarkdown::template(
            &[
                "The SLO no longer has ",
                " minutes of monitoring history, so this burn rate rule can no longer justify an open alert or incident.",
            ],
            &[MarkdownArg::Text(&rule.long_window_minutes.to_string())],
        )
    } else {
        FeedMarkdown::template(
            &[
                "The SLO no longer has ",
                " minutes of counted requests, so this burn rate rule can no longer justify an open alert or incident.",
            ],
            &[MarkdownArg::Text(&rule.long_window_minutes.to_string())],
        )
    };
    resolve_source_outputs(ctx, &source, &root_cause, has_full_long_window).await
}

/// One tier of the error budget policy (`evaluatePolicyTierOutputs`): the tier the SLO is in
/// raises what it is set to raise; any other resolves what it has open - superseded by a
/// more severe tier whatever its auto-resolve switches say, recovered as a burn rate rule
/// recovers.
async fn evaluate_policy_tier_outputs(
    ctx: &RecordContext<'_>,
    tier: &FullPolicyTier,
    current_tier: Option<&FullPolicyTier>,
) -> Result<u64, String> {
    let source = RecordSource {
        kind: SourceKind::PolicyTier,
        table: "ServiceLevelObjectiveErrorBudgetPolicyTier",
        id: tier.id_uuid,
        name: &tier.record.name,
        fingerprint: policy_tier_fingerprint(ctx.slo_id, &tier.record.id),
        noun: "error budget policy tier",
        feed_noun: "Error budget policy tier",
        short_noun: "tier",
        resolved_by_hand_follow_up: "The SLO has left the tier, so the tier can raise it again.",
        alert_raised: ERROR_BUDGET_POLICY_ALERT_RAISED,
        alert_resolved: ERROR_BUDGET_POLICY_ALERT_RESOLVED,
        incident_declared: ERROR_BUDGET_POLICY_INCIDENT_DECLARED,
        incident_resolved: ERROR_BUDGET_POLICY_INCIDENT_RESOLVED,
        should_create_alert: tier.should_create_alert,
        should_create_incident: tier.should_create_incident,
        auto_resolve_alert: tier.auto_resolve_alert,
        auto_resolve_incident: tier.auto_resolve_incident,
        // A tier has no re-fire suppression: its hysteresis keeps it from flapping.
        refire_suppression_minutes: 0,
        lifecycle: tier.lifecycle,
        outputs: &tier.outputs,
    };
    let is_current = current_tier.is_some_and(|c| c.id_uuid == tier.id_uuid);
    if is_current {
        if !is_slo_still_evaluated(&ctx.deps.pool, ctx.slo_id).await? {
            return Ok(0);
        }
        let declaration = build_policy_tier_declaration(ctx, tier);
        return fire_source(ctx, &source, &declaration).await;
    }
    let superseded = current_tier
        .filter(|current| current.record.threshold_percentage < tier.record.threshold_percentage);
    let root_cause = match superseded {
        Some(current) => FeedMarkdown::template(
            &[
                "Superseded: SLO \"",
                "\" entered the more severe \"",
                "\" tier of its error budget policy.",
            ],
            &[
                MarkdownArg::Text(ctx.slo_name),
                MarkdownArg::Text(&current.record.name),
            ],
        ),
        None => FeedMarkdown::template(
            &[
                "The error budget of SLO \"",
                "\" recovered out of the \"",
                "\" tier of its error budget policy.",
            ],
            &[
                MarkdownArg::Text(ctx.slo_name),
                MarkdownArg::Text(&tier.record.name),
            ],
        ),
    };
    // Superseded is not a recovery: the record no longer describes the SLO.
    resolve_source_outputs(ctx, &source, &root_cause, superseded.is_none()).await
}

struct MonitorUptimeContext {
    /// The monitors the SLO's join rows name, whether they exist or not.
    attached_monitor_count: i64,
    monitor_ids: Vec<String>,
    /// What the guards read of each monitor that exists.
    monitors: Vec<SloMonitorFacts>,
    downtime_status_ids: Vec<String>,
    first_measured_at: BTreeMap<String, DateTime<Utc>>,
    timelines: Vec<MonitorTimelineEntry>,
}

/// What the guards read of one monitor of the SLO.
struct SloMonitorFacts {
    /// Archived, or its active monitoring off - by hand, by a manual incident or by a
    /// maintenance event (`MonitorPauseState.isPaused`).
    is_paused: bool,
    /// Nothing has measured it yet, and something checks it (`MonitorFirstCheck.isNeverMeasured`).
    is_never_measured: bool,
}

impl MonitorUptimeContext {
    /// Whether the SLO waits for its monitors' first check (`areSloMonitorsWaitingForFirstCheck`):
    /// some monitor is not paused, and nothing has measured any of those.
    fn is_waiting_for_first_check(&self) -> bool {
        let mut not_paused = self.monitors.iter().filter(|m| !m.is_paused).peekable();
        not_paused.peek().is_some() && not_paused.all(|m| m.is_never_measured)
    }

    /// How far back the monitors' data reaches: the earliest status a monitor recorded
    /// after its first check (`getEarliestEventStartDate`).
    fn earliest_data(&self) -> Option<DateTime<Utc>> {
        self.timelines
            .iter()
            .map(|t| match self.first_measured_at.get(&t.monitor_id) {
                Some(first) => t.starts_at.max(*first),
                None => t.starts_at,
            })
            .min()
    }
}

struct MeasuredSli {
    sli_percentage: f64,
    budget_remaining_pct: f64,
    budget_total_seconds: Option<f64>,
    budget_remaining_seconds: Option<f64>,
    good_events: Option<f64>,
    total_events: Option<f64>,
    budget_total_events: Option<f64>,
    budget_remaining_events: Option<f64>,
    burn_rate: f64,
    monitor_ctx: Option<MonitorUptimeContext>,
    event_buckets: Vec<SloEventBucket>,
    /// How far back the measured data reaches, for a burn rate rule's full-window gate.
    earliest_data: Option<DateTime<Utc>>,
    /// Where every window of the measurement ends - its burn rates' included: now for a
    /// monitor's time, and the newest settled step for requests or a metric's events
    /// (`countedUntil`), whose steps are summed only once their events have arrived.
    windows_end: DateTime<Utc>,
}

struct FullPolicyTier {
    id_uuid: Uuid,
    record: SloErrorBudgetPolicyTierRecord,
    is_enabled: bool,
    lifecycle: Lifecycle,
    should_create_alert: bool,
    should_create_incident: bool,
    auto_resolve_alert: bool,
    auto_resolve_incident: bool,
    outputs: SourceOutputs,
}

struct FullBurnRateRule {
    id: Uuid,
    name: String,
    burn_rate_threshold: f64,
    long_window_minutes: u32,
    short_window_minutes: u32,
    minimum_sample_count: Option<i32>,
    refire_suppression_minutes: Option<i32>,
    lifecycle: Lifecycle,
    should_create_alert: bool,
    should_create_incident: bool,
    auto_resolve_alert: bool,
    auto_resolve_incident: bool,
    outputs: SourceOutputs,
}

fn measure_subwindow_burn_rate(
    sli_type: SliType,
    measured: &MeasuredSli,
    multi_mode: SloMultiMonitorMode,
    target_percentage: f64,
    window_start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<(f64, f64), String> {
    match sli_type {
        SliType::MonitorUptime => {
            let Some(ref m_ctx) = measured.monitor_ctx else {
                return Ok((0.0, 0.0));
            };
            let res = compute_time_sli(TimeSliInput {
                monitor_ids: &m_ctx.monitor_ids,
                timelines: &m_ctx.timelines,
                downtime_status_ids: &m_ctx.downtime_status_ids,
                first_measured_at: &m_ctx.first_measured_at,
                window_start,
                window_end: now,
                now,
                mode: multi_mode,
            });
            let br = compute_burn_rate(res.bad_seconds, res.total_seconds, target_percentage)
                .map_err(|e| e.to_string())?;
            Ok((br, res.total_seconds))
        }
        SliType::RequestSuccess | SliType::RequestLatency | SliType::Metric => {
            let res = compute_event_sli(&measured.event_buckets, window_start, now, None);
            let total_f = res.total_count as f64;
            let good_f = res.good_count as f64;
            let bad = (total_f - good_f).max(0.0);
            let br =
                compute_burn_rate(bad, total_f, target_percentage).map_err(|e| e.to_string())?;
            Ok((br, total_f))
        }
    }
}

async fn load_monitor_uptime_context(
    pool: &PgPool,
    project_id: Uuid,
    slo_id: Uuid,
) -> Result<MonitorUptimeContext, String> {
    let attached_monitor_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ServiceLevelObjectiveMonitor"
           WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo_id)
    .fetch_one(pool)
    .await
    .map_err(|err| format!("Failed to count SLO monitors: {err}"))?;
    let monitor_rows = sqlx::query(
        r#"SELECT m."_id", m."firstMeasuredAt", m."monitorType",
                  COALESCE(m."isArchived", false) AS "isArchived",
                  COALESCE(m."disableActiveMonitoring", false) AS "disableActiveMonitoring",
                  COALESCE(m."disableActiveMonitoringBecauseOfManualIncident", false)
                      AS "disableActiveMonitoringBecauseOfManualIncident",
                  COALESCE(m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", false)
                      AS "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent"
           FROM "ServiceLevelObjectiveMonitor" j
           JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
           WHERE j."serviceLevelObjectiveId" = $1 AND m."projectId" = $2
           ORDER BY m."_id" ASC"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SLO monitors: {err}"))?;

    let mut monitor_uuids = Vec::with_capacity(monitor_rows.len());
    let mut monitor_ids = Vec::with_capacity(monitor_rows.len());
    let mut monitors = Vec::with_capacity(monitor_rows.len());
    let mut first_measured_at = BTreeMap::new();
    for r in monitor_rows {
        let id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let fm: Option<DateTime<Utc>> = r.try_get("firstMeasuredAt").unwrap_or(None);
        let monitor_type: Option<String> = r.try_get("monitorType").unwrap_or(None);
        let flag = |column: &str| r.try_get::<bool, _>(column).unwrap_or(false);
        monitors.push(SloMonitorFacts {
            is_paused: flag("isArchived")
                || flag("disableActiveMonitoring")
                || flag("disableActiveMonitoringBecauseOfManualIncident")
                || flag("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent"),
            is_never_measured: fm.is_none()
                && monitor_type
                    .as_deref()
                    .is_some_and(|t| !t.is_empty() && t != "Manual"),
        });
        monitor_uuids.push(id);
        let id_str = id.to_string();
        if let Some(ts) = fm {
            first_measured_at.insert(id_str.clone(), ts);
        }
        monitor_ids.push(id_str);
    }

    let down_rows = sqlx::query(
        r#"SELECT "monitorStatusId"
           FROM "ServiceLevelObjectiveDownMonitorStatus"
           WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SLO downtime statuses: {err}"))?;

    let mut downtime_status_ids: Vec<String> = down_rows
        .iter()
        .filter_map(|r| r.try_get::<Uuid, _>("monitorStatusId").ok())
        .map(|u| u.to_string())
        .collect();

    // Critical fallback (#14461): when no explicit downtime statuses are attached,
    // ALL non-operational monitor statuses (Degraded, Offline, etc.) count as downtime.
    if downtime_status_ids.is_empty() {
        let non_op = sqlx::query(
            r#"SELECT "_id" FROM "MonitorStatus"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND COALESCE("isOperationalState", false) = false"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|err| format!("Failed to load fallback non-operational MonitorStatus: {err}"))?;
        downtime_status_ids = non_op
            .iter()
            .filter_map(|r| r.try_get::<Uuid, _>("_id").ok())
            .map(|u| u.to_string())
            .collect();
    }

    let timelines = if monitor_uuids.is_empty() {
        Vec::new()
    } else {
        let trows = sqlx::query(
            r#"SELECT "monitorId", "monitorStatusId",
                      COALESCE("startsAt", "createdAt") AS "startsAt",
                      "endsAt", COALESCE("isMonitoringOff", false) AS "isMonitoringOff"
               FROM "MonitorStatusTimeline"
               WHERE "monitorId" = ANY($1) AND "deletedAt" IS NULL
               ORDER BY COALESCE("startsAt", "createdAt") ASC, "_id" ASC"#,
        )
        .bind(&monitor_uuids)
        .fetch_all(pool)
        .await
        .map_err(|err| format!("Failed to load MonitorStatusTimeline: {err}"))?;
        let mut out = Vec::with_capacity(trows.len());
        for t in trows {
            out.push(MonitorTimelineEntry {
                monitor_id: t
                    .try_get::<Uuid, _>("monitorId")
                    .map_err(|e| e.to_string())?
                    .to_string(),
                status_id: t
                    .try_get::<Uuid, _>("monitorStatusId")
                    .map_err(|e| e.to_string())?
                    .to_string(),
                starts_at: t.try_get("startsAt").map_err(|e| e.to_string())?,
                ends_at: t.try_get("endsAt").unwrap_or(None),
                is_monitoring_off: t.try_get("isMonitoringOff").unwrap_or(false),
            });
        }
        out
    };

    Ok(MonitorUptimeContext {
        attached_monitor_count,
        monitor_ids,
        monitors,
        downtime_status_ids,
        first_measured_at,
        timelines,
    })
}

async fn load_slo_service_ids(pool: &PgPool, slo_id: Uuid) -> Result<Vec<String>, String> {
    let rows = sqlx::query(
        r#"SELECT "serviceId" FROM "ServiceLevelObjectiveService"
           WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SLO services: {err}"))?;
    Ok(rows
        .iter()
        .filter_map(|r| r.try_get::<Uuid, _>("serviceId").ok())
        .map(|u| u.to_string())
        .collect())
}

/// How long one count of a range may run (`SLO_REQUEST_COUNT_TIME_LIMIT_SECONDS`).
const SLO_REQUEST_COUNT_TIME_LIMIT_SECONDS: u32 = 45;

/// How long older pieces are counted in one evaluation, at most
/// (`SLO_REQUEST_BACKFILL_TIME_BUDGET_MILLISECONDS`): the worker measures every SLO in turn,
/// so a busy project's history is filled in over several evaluations rather than in one.
const SLO_REQUEST_BACKFILL_TIME_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// The good and total events of each 5-minute step of what was counted.
type StepCounts = BTreeMap<DateTime<Utc>, (u64, u64)>;

/// What an evaluation's counting covers now (`SloRequestMeasurement`): from its first counted
/// step to the end of its last.
#[derive(Debug, Clone, Copy)]
struct CountedSteps {
    first: DateTime<Utc>,
    last: DateTime<Utc>,
}

/// What counts an event SLO's events over a range of steps.
enum EventCounter<'a> {
    /// A request SLO's entry spans of its services, those its filter keeps.
    Requests {
        service_ids: &'a [String],
        sli_type: SliType,
        latency_threshold_ms: Option<f64>,
        filter: &'a [SloRequestFilterTerm],
    },
    /// A Metric SLO's metric, of its services' points.
    Metric {
        service_ids: &'a [String],
        config: &'a SloMetricQueryConfig,
    },
}

/// What a request or metric SLO's counts are counted for (`SloRequestCounting.getFingerprint`):
/// its SLI type, its services, a Request Latency SLO's threshold, its request filter when it
/// has one, and a Metric SLO's metric; another starts the counting again. Written as Node's
/// `JSON.stringify` writes the same object, key by key, so a fingerprint Node kept matches.
pub fn event_accumulation_fingerprint(
    sli_type: &str,
    service_ids: &[String],
    latency_threshold_ms: Option<f64>,
    request_filter: Option<&str>,
    metric_query_config: Option<&Value>,
) -> String {
    let mut service_ids: Vec<&str> = service_ids.iter().map(String::as_str).collect();
    service_ids.sort_unstable();
    service_ids.dedup();
    let text = |value: &str| Value::String(value.to_string()).to_string();
    let threshold = latency_threshold_ms
        .filter(|threshold| {
            sli_type == "Request Latency" && threshold.is_finite() && *threshold != 0.0
        })
        .map_or_else(|| "null".to_string(), format_js_number);
    let mut json = format!(
        r#"{{"version":1,"sliType":{},"serviceIds":[{}],"latencyThresholdInMilliseconds":{threshold}"#,
        text(sli_type),
        service_ids
            .iter()
            .copied()
            .map(text)
            .collect::<Vec<_>>()
            .join(","),
    );
    if let Some(filter) = normalize_slo_request_filter(request_filter) {
        json.push_str(&format!(r#","requestFilter":{}"#, text(filter)));
    }
    if sli_type == "Metric" {
        if let Some(parts) = metric_query_config.and_then(metric_fingerprint_parts) {
            json.push_str(&format!(r#","metric":{parts}"#));
        }
    }
    json.push('}');
    hex::encode(Sha256::digest(json.as_bytes()))
}

/// A Metric SLO's metric as its fingerprint reads it (`getSloMetricQueryFingerprintParts` of
/// `normalizeSloMetricQueryConfig`), as JSON; `None` for a configuration that is no object.
fn metric_fingerprint_parts(config: &Value) -> Option<String> {
    let config = config.as_object()?;
    let trimmed = |key: &str| {
        config
            .get(key)
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|value| !value.is_empty())
    };
    let text = |value: &str| Value::String(value.to_string()).to_string();
    let kind = config
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| matches!(*kind, "Counter" | "Histogram"));
    // `positiveNumberOrUndefined`: any finite number, despite its name.
    let number = |key: &str| -> Option<f64> {
        let number = match config.get(key)? {
            Value::Number(number) => number.as_f64()?,
            Value::String(text) if !text.is_empty() => js::string_to_number(text),
            Value::Bool(flag) => f64::from(u8::from(*flag)),
            _ => return None,
        };
        number.is_finite().then_some(number)
    };
    let or_null = |value: Option<String>| value.unwrap_or_else(|| "null".to_string());
    let mut parts = format!(
        r#"{{"metricName":{}"#,
        text(trimmed("metricName").unwrap_or(""))
    );
    if let Some(kind) = kind {
        parts.push_str(&format!(r#","kind":{}"#, text(kind)));
    }
    let good_filter = (kind == Some("Counter"))
        .then(|| trimmed("goodFilter").map(text))
        .flatten();
    let good_at_or_under = (kind == Some("Histogram"))
        .then(|| number("goodAtOrUnder").map(format_js_number))
        .flatten();
    parts.push_str(&format!(
        r#","goodFilter":{},"goodAtOrUnder":{},"filter":{}}}"#,
        or_null(good_filter),
        or_null(good_at_or_under),
        or_null(trimmed("filter").map(text)),
    ));
    Some(parts)
}

/// The start of every step of `[from, to)` (`listRequestStepStarts`).
fn step_starts((from, to): (DateTime<Utc>, DateTime<Utc>)) -> Vec<DateTime<Utc>> {
    let mut starts = Vec::new();
    let mut at = floor_to_request_step(from);
    while at < to {
        starts.push(at);
        at += Duration::minutes(SLO_REQUEST_STEP_MINUTES);
    }
    starts
}

/// A count ClickHouse answered, which may arrive as text; anything else is none (`toCount`).
fn to_count(value: Option<&Value>) -> u64 {
    let count = value
        .and_then(|value| wire_value_to_f64(value, "count").ok())
        .unwrap_or(0.0);
    if count.is_finite() && count > 0.0 {
        count.round() as u64
    } else {
        0
    }
}

/// The good and total requests of every step of `range` (`buildCountStatement`, `countRange`):
/// counted in ClickHouse from the entry spans of the SLO's services in the range, within their
/// retention, that its filter keeps; bad when their status is Error (Request Success) or when
/// they took longer than the threshold (Request Latency). A step without requests counts zero.
#[allow(clippy::too_many_arguments)]
async fn count_request_range(
    ch: &ClickHouseClient,
    project_id: Uuid,
    service_ids: &[String],
    sli_type: SliType,
    latency_threshold_ms: Option<f64>,
    filter: &[SloRequestFilterTerm],
    range: (DateTime<Utc>, DateTime<Utc>),
) -> Result<StepCounts, String> {
    let mut counts: StepCounts = step_starts(range)
        .into_iter()
        .map(|step| (step, (0, 0)))
        .collect();
    if counts.is_empty() {
        return Ok(counts);
    }
    let span_table = find_ch_table("SpanItemV3").ok_or("The SpanItemV3 table is not known.")?;
    let generator = StatementGenerator::new(span_table, ch.database());
    let step_seconds = SLO_REQUEST_STEP_MINUTES * 60;
    let mut stmt = Statement::from_sql(format!(
        "SELECT intDiv(toUnixTimestamp(startTime), {step_seconds}) * {step_seconds} AS stepStart, count() AS totalCount, "
    ));
    if sli_type == SliType::RequestLatency {
        let threshold_ns = js_round(latency_threshold_ms.unwrap_or(0.0) * 1_000_000.0);
        stmt.push_sql("countIf(durationUnixNano > ");
        stmt.push_param(ChParamType::Int64, format!("{}", threshold_ns as i64));
        stmt.push_sql(") AS badCount");
    } else {
        // `statusCode = 2` reads an Unset span as good, as OpenTelemetry means it.
        stmt.push_sql("countIf(statusCode = 2) AS badCount");
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(ch.database());
    stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(range.0),
    );
    stmt.push_sql(" AND startTime < ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(range.1),
    );
    stmt.push_sql(" AND isEntrySpan = 1 AND primaryEntityId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(service_ids));
    stmt.push_sql(" AND retentionDate >= now()");
    stmt.append(
        &request_filter_statement(&generator, filter)
            .map_err(|err| format!("The request filter could not be compiled: {err}"))?,
    );
    stmt.push_sql(" GROUP BY stepStart");
    let settings = QuerySettings {
        max_execution_time_secs: Some(SLO_REQUEST_COUNT_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    };
    let rows = ch
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|err| format!("Failed to count the requests: {err}"))?;
    for row in rows {
        let step = row
            .get("stepStart")
            .and_then(|value| wire_value_to_f64(value, "stepStart").ok())
            .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds as i64, 0));
        // A span outside the range cannot be in it: a step is never invented.
        let Some(entry) = step.and_then(|step| counts.get_mut(&step)) else {
            continue;
        };
        let total = to_count(row.get("totalCount"));
        let bad = to_count(row.get("badCount")).min(total);
        *entry = (total - bad, total);
    }
    Ok(counts)
}

/// The good and total events of every step of `range`, by `counter`.
async fn count_event_range(
    ch: &ClickHouseClient,
    project_id: Uuid,
    counter: &EventCounter<'_>,
    range: (DateTime<Utc>, DateTime<Utc>),
) -> Result<StepCounts, String> {
    match counter {
        EventCounter::Requests {
            service_ids,
            sli_type,
            latency_threshold_ms,
            filter,
        } => {
            count_request_range(
                ch,
                project_id,
                service_ids,
                *sli_type,
                *latency_threshold_ms,
                filter,
                range,
            )
            .await
        }
        EventCounter::Metric {
            service_ids,
            config,
        } => count_metric_range(ch, project_id, service_ids, config, range).await,
    }
}

/// One evaluation's counting, start to finish (`SloRequestCounting.measure`): the plan, the
/// newest steps counted - a failure is the evaluation's, measured again on its next cadence
/// with its cursors where they were - then older pieces while time allows, a failure of
/// which only stops them, and the counts kept in `SloHistory`, zeros included, so a step
/// counted again replaces what was there.
#[allow(clippy::too_many_arguments)]
async fn measure_events(
    ch: &ClickHouseClient,
    project_id: Uuid,
    slo_id: Uuid,
    counter: &EventCounter<'_>,
    needed_from: DateTime<Utc>,
    stored_first: Option<DateTime<Utc>>,
    stored_last: Option<DateTime<Utc>>,
    is_same_counting: bool,
    now: DateTime<Utc>,
) -> Result<CountedSteps, String> {
    let plan = plan_request_counting(
        now,
        needed_from,
        stored_first,
        stored_last,
        is_same_counting,
    );
    let mut counted = StepCounts::new();
    if let Some(forward) = plan.forward {
        counted.extend(count_event_range(ch, project_id, counter, forward).await?);
    }
    let mut first = plan.first_accumulated_bucket_start_at;
    let backfill_started = std::time::Instant::now();
    for piece in plan.backfill {
        if backfill_started.elapsed() >= SLO_REQUEST_BACKFILL_TIME_BUDGET {
            break;
        }
        match count_event_range(ch, project_id, counter, piece).await {
            Ok(counts) => {
                counted.extend(counts);
                first = piece.0;
            }
            Err(err) => {
                tracing::error!(
                    slo_id = %slo_id,
                    project_id = %project_id,
                    "SloRequestCounting - Could not count the requests of SLO {slo_id} from {} to {}; the next evaluation counts them: {err}",
                    piece.0.to_rfc3339(),
                    piece.1.to_rfc3339()
                );
                break;
            }
        }
    }
    if !counted.is_empty() {
        let points: Vec<(&str, DateTime<Utc>, f64)> = counted
            .iter()
            .flat_map(|(step, (good, total))| {
                [
                    ("good.count", *step, *good as f64),
                    ("total.count", *step, *total as f64),
                ]
            })
            .collect();
        write_slo_history_points(ch, project_id, slo_id, &points, now).await?;
    }
    Ok(CountedSteps {
        first,
        last: plan.last_accumulated_bucket_end_at,
    })
}

/// A Metric SLO's good and total events of every step of `range`, a step without events
/// counting zero (`SloMetricCounting.countRange`): each series' increases of its services'
/// points, counted in ClickHouse. A step's events are kept as whole events.
async fn count_metric_range(
    ch: &ClickHouseClient,
    project_id: Uuid,
    service_ids: &[String],
    config: &SloMetricQueryConfig,
    range: (DateTime<Utc>, DateTime<Utc>),
) -> Result<StepCounts, String> {
    let mut counts: StepCounts = step_starts(range)
        .into_iter()
        .map(|step| (step, (0, 0)))
        .collect();
    if counts.is_empty() || service_ids.is_empty() {
        return Ok(counts);
    }
    let steps = count_metric_steps(
        ch,
        &project_id.to_string(),
        service_ids,
        config,
        range,
        SLO_REQUEST_STEP_MINUTES * 60,
    )
    .await?;
    for (step, good, total) in steps {
        // A point outside the range cannot be in it: a step is never invented.
        let Some(entry) =
            DateTime::<Utc>::from_timestamp(step, 0).and_then(|step| counts.get_mut(&step))
        else {
            continue;
        };
        *entry = (good.round() as u64, total.round() as u64);
    }
    Ok(counts)
}

/// Why a Metric SLO that counted nothing counted nothing, when its metric's newest point
/// says so (`getSloMetricUncountedReasonOf`); `None` when that point is of the kind it counts,
/// there is none, or it cannot be read, which is logged.
async fn metric_uncounted_reason(
    ch: &ClickHouseClient,
    project_id: Uuid,
    service_ids: &[String],
    config: &SloMetricQueryConfig,
    range: (DateTime<Utc>, DateTime<Utc>),
) -> Option<&'static str> {
    match newest_metric_point_type(
        ch,
        &project_id.to_string(),
        service_ids,
        &config.metric_name,
        range,
    )
    .await
    {
        Ok(point_type) => slo_metric_uncounted_reason(point_type.as_deref(), Some(config.kind)),
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                "Slo:EvaluateSlos - Error reading the kind of a Metric SLO's metric: {err}"
            );
            None
        }
    }
}

async fn load_slo_event_buckets_from_ch(
    ch: &ClickHouseClient,
    project_id: Uuid,
    slo_id: Uuid,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Result<Vec<SloEventBucket>, String> {
    let mut stmt =
        Statement::from_sql("SELECT bucketStart, metricName, argMax(value, version) AS val FROM ");
    stmt.push_identifier(ch.database());
    stmt.push_sql(".SloHistory WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND sloId = ");
    stmt.push_param(ChParamType::String, slo_id.to_string());
    stmt.push_sql(" AND metricName IN ('good.count', 'total.count') AND bucketStart >= ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(window_start),
    );
    stmt.push_sql(" AND bucketStart <= ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(window_end),
    );
    stmt.push_sql(" GROUP BY bucketStart, metricName ORDER BY bucketStart ASC");

    let rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::background())
        .await
        .map_err(|err| format!("Failed to read SloHistory buckets: {err}"))?;

    let mut by_bucket: BTreeMap<DateTime<Utc>, (Option<u64>, Option<u64>)> = BTreeMap::new();
    for r in rows {
        let Some(bucket) = r
            .get("bucketStart")
            .and_then(|v| parse_datetime_value(v).ok())
        else {
            continue;
        };
        let metric = r.get("metricName").and_then(Value::as_str).unwrap_or("");
        let val = r
            .get("val")
            .and_then(|v| wire_value_to_f64(v, "val").ok())
            .unwrap_or(0.0)
            .max(0.0)
            .round() as u64;
        let entry = by_bucket.entry(bucket).or_insert((None, None));
        match metric {
            "good.count" => entry.0 = Some(val),
            "total.count" => entry.1 = Some(val),
            _ => {}
        }
    }
    // A step missing one of its two rows is left out, rather than read as all good or all
    // bad (`appendCountedSteps`).
    Ok(by_bucket
        .into_iter()
        .filter_map(|(bucket_start, counts)| match counts {
            (Some(good_count), Some(total_count)) => Some(SloEventBucket {
                bucket_start,
                good_count,
                total_count,
                service_version: None,
            }),
            _ => None,
        })
        .collect())
}

/// The names of the SLO's labels (the `labels` relation `getDueSlos` reads).
async fn load_slo_label_names(pool: &PgPool, slo_id: Uuid) -> Result<Vec<String>, String> {
    sqlx::query_scalar(
        r#"SELECT l."name"
           FROM "ServiceLevelObjectiveLabel" sl
           JOIN "Label" l ON l."_id" = sl."labelId" AND l."deletedAt" IS NULL
           WHERE sl."serviceLevelObjectiveId" = $1
           ORDER BY l."name" ASC"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load the labels of SLO {slo_id}: {err}"))
}

/// The evaluation's three history rows, each in the minute-floored bucket of
/// `now`, with the unrounded values the SLO now shows (`sli.percent`,
/// `error.budget.remaining.percent`, `burn.rate`). Non-fatal: a failure is
/// logged.
async fn write_slo_history_snapshot(
    deps: &ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    measurement: &MeasuredSli,
    now: DateTime<Utc>,
) {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return;
    };
    let bucket_start = floor_to_minute(now);
    let points = [
        (
            SLO_HISTORY_SLI_PERCENT,
            bucket_start,
            measurement.sli_percentage,
        ),
        (
            SLO_HISTORY_ERROR_BUDGET_REMAINING_PERCENT,
            bucket_start,
            measurement.budget_remaining_pct,
        ),
        (SLO_HISTORY_BURN_RATE, bucket_start, measurement.burn_rate),
    ];
    if let Err(err) = write_slo_history_points(ch, project_id, slo_id, &points, now).await {
        tracing::error!(
            slo_id = %slo_id,
            project_id = %project_id,
            "Slo:EvaluateSlos - Error writing history rows for SLO {slo_id}: {err}"
        );
    }
}

/// `SloHistoryService.insertHistoryRows`: one batch sharing one `version`
/// (the write's milliseconds), so a bucket written twice keeps the later
/// write; a value that is not a finite number is skipped.
async fn write_slo_history_points(
    ch: &ClickHouseClient,
    project_id: Uuid,
    slo_id: Uuid,
    points: &[(&str, DateTime<Utc>, f64)],
    now: DateTime<Utc>,
) -> Result<(), String> {
    if points.iter().all(|(_, _, value)| !value.is_finite()) {
        return Ok(());
    }
    let version = u64::try_from(now.timestamp_millis().max(1)).unwrap_or(1);
    let created_at = format_clickhouse_datetime(now);
    let mut ndjson = String::new();
    for (metric_name, bucket, value) in points {
        if !value.is_finite() {
            continue;
        }
        let row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "sloId": slo_id.to_string(),
            "metricName": metric_name,
            "bucketStart": format_clickhouse_datetime(*bucket),
            "value": value,
            "version": version,
            "createdAt": created_at,
        });
        ndjson.push_str(&row.to_string());
        ndjson.push('\n');
    }
    ch.insert_json_each_row_bytes("SloHistory", ndjson.as_bytes())
        .await
        .map_err(|err| format!("Failed to write SloHistory rows: {err}"))?;
    Ok(())
}

/// A source row's four lifecycle stamps.
fn read_lifecycle(row: &sqlx::postgres::PgRow) -> Lifecycle {
    Lifecycle {
        last_alert_created_at: row.try_get("lastAlertCreatedAt").unwrap_or(None),
        last_alert_resolved_at: row.try_get("lastAlertResolvedAt").unwrap_or(None),
        last_incident_created_at: row.try_get("lastIncidentCreatedAt").unwrap_or(None),
        last_incident_resolved_at: row.try_get("lastIncidentResolvedAt").unwrap_or(None),
    }
}

/// The tiers of the SLO's error budget policy - all of them, disabled ones included, so a
/// tier change can say how severe the tier it left was; only enabled tiers apply.
async fn load_policy_tiers(pool: &PgPool, slo_id: Uuid) -> Result<Vec<FullPolicyTier>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "serviceLevelObjectiveId", "name",
                  "thresholdPercentage"::float8 AS "thresholdPercentage",
                  "whatWeDo", COALESCE("freezesDeployments", false) AS "freezesDeployments",
                  COALESCE("isEnabled", true) AS "isEnabled",
                  COALESCE("shouldCreateAlert", false) AS "shouldCreateAlert",
                  COALESCE("shouldCreateIncident", false) AS "shouldCreateIncident",
                  "alertSeverityId", "incidentSeverityId",
                  "alertTitleTemplate", "alertDescriptionTemplate", "alertRemediationNotes",
                  "incidentTitleTemplate", "incidentDescriptionTemplate",
                  "incidentRemediationNotes",
                  "isAlertPrivate", "isIncidentPrivate", "addSloOwnersAsOwners",
                  COALESCE("autoResolveAlert", true) AS "autoResolveAlert",
                  COALESCE("autoResolveIncident", true) AS "autoResolveIncident",
                  "lastAlertCreatedAt", "lastAlertResolvedAt",
                  "lastIncidentCreatedAt", "lastIncidentResolvedAt"
           FROM "ServiceLevelObjectiveErrorBudgetPolicyTier"
           WHERE "serviceLevelObjectiveId" = $1
             AND "deletedAt" IS NULL
           ORDER BY "thresholdPercentage" ASC, "_id" ASC"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SLO policy tiers: {err}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let id_uuid: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let proj_uuid: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        out.push(FullPolicyTier {
            id_uuid,
            record: SloErrorBudgetPolicyTierRecord {
                id: id_uuid.to_string(),
                slo_id: slo_id.to_string(),
                project_id: proj_uuid.to_string(),
                name: r.try_get("name").unwrap_or_default(),
                threshold_percentage: r.try_get("thresholdPercentage").unwrap_or(0.0),
                what_we_do: r.try_get("whatWeDo").unwrap_or_default(),
                freezes_deployments: r.try_get("freezesDeployments").unwrap_or(false),
            },
            is_enabled: r.try_get("isEnabled").unwrap_or(true),
            lifecycle: read_lifecycle(&r),
            should_create_alert: r.try_get("shouldCreateAlert").unwrap_or(false),
            should_create_incident: r.try_get("shouldCreateIncident").unwrap_or(false),
            auto_resolve_alert: r.try_get("autoResolveAlert").unwrap_or(true),
            auto_resolve_incident: r.try_get("autoResolveIncident").unwrap_or(true),
            outputs: read_outputs(&r),
        });
    }
    Ok(out)
}

async fn load_enabled_burn_rate_rules(
    pool: &PgPool,
    slo_id: Uuid,
) -> Result<Vec<FullBurnRateRule>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name",
                  "burnRateThreshold"::float8 AS "burnRateThreshold",
                  "longWindowInMinutes", "shortWindowInMinutes",
                  "minimumSampleCount", "refireSuppressionMinutes",
                  "lastAlertCreatedAt", "lastAlertResolvedAt",
                  "lastIncidentCreatedAt", "lastIncidentResolvedAt",
                  COALESCE("shouldCreateAlert", true) AS "shouldCreateAlert",
                  COALESCE("shouldCreateIncident", false) AS "shouldCreateIncident",
                  "alertSeverityId", "incidentSeverityId",
                  "alertTitleTemplate", "alertDescriptionTemplate", "alertRemediationNotes",
                  "incidentTitleTemplate", "incidentDescriptionTemplate",
                  "incidentRemediationNotes",
                  "isAlertPrivate", "isIncidentPrivate", "addSloOwnersAsOwners",
                  COALESCE("autoResolveAlert", true) AS "autoResolveAlert",
                  COALESCE("autoResolveIncident", true) AS "autoResolveIncident"
           FROM "ServiceLevelObjectiveBurnRateRule"
           WHERE "serviceLevelObjectiveId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isEnabled", true) = true
           ORDER BY "burnRateThreshold" DESC, "_id" ASC"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SLO burn rate rules: {err}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(FullBurnRateRule {
            id: r.try_get("_id").map_err(|e| e.to_string())?,
            name: r.try_get("name").unwrap_or_default(),
            burn_rate_threshold: r.try_get("burnRateThreshold").unwrap_or(14.4),
            long_window_minutes: u32::try_from(
                r.try_get::<i32, _>("longWindowInMinutes").unwrap_or(60),
            )
            .unwrap_or(60),
            short_window_minutes: u32::try_from(
                r.try_get::<i32, _>("shortWindowInMinutes").unwrap_or(5),
            )
            .unwrap_or(5),
            minimum_sample_count: r.try_get("minimumSampleCount").unwrap_or(None),
            refire_suppression_minutes: r.try_get("refireSuppressionMinutes").unwrap_or(None),
            lifecycle: read_lifecycle(&r),
            should_create_alert: r.try_get("shouldCreateAlert").unwrap_or(true),
            should_create_incident: r.try_get("shouldCreateIncident").unwrap_or(false),
            auto_resolve_alert: r.try_get("autoResolveAlert").unwrap_or(true),
            auto_resolve_incident: r.try_get("autoResolveIncident").unwrap_or(true),
            outputs: read_outputs(&r),
        });
    }
    Ok(out)
}

fn floor_to_minute(at: DateTime<Utc>) -> DateTime<Utc> {
    let secs = at.timestamp();
    let floored = secs - secs.rem_euclid(60);
    DateTime::<Utc>::from_timestamp(floored, 0).unwrap_or(at)
}

// ============================================================================
// Worker Executor
// ============================================================================

/// `DomainJobExecutor` for `Slo:EvaluateSlos`.
#[derive(Debug)]
pub struct SloEvaluateExecutor {
    deps: ExecutorDeps,
}

impl SloEvaluateExecutor {
    /// Creates a new SLO evaluation executor.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for SloEvaluateExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let summary = evaluate_due_slos_until(&self.deps, Utc::now(), &ctx.deadline)
            .await
            .map_err(HandlerError::Failed)?;
        Ok(JobExecutionResult {
            records_processed: summary.evaluated,
            summary: format!(
                "Evaluated {} SLOs (burn_rate_actions={}, policy_tier_actions={}, misconfigured={})",
                summary.evaluated,
                summary.burn_rate_actions,
                summary.policy_tier_actions,
                summary.misconfigured
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE: &str = "a0000000-0000-4000-8000-000000000001";

    #[test]
    fn slo_evaluation_concurrency_defaults_to_10_and_parses_env() {
        assert_eq!(
            slo_evaluation_concurrency_from_env(&EnvSource::new()),
            DEFAULT_SLO_EVALUATION_CONCURRENCY
        );
        assert_eq!(
            slo_evaluation_concurrency_from_env(&EnvSource::from_pairs([(
                "SLO_EVALUATION_CONCURRENCY",
                "4"
            )])),
            4
        );
        assert_eq!(
            slo_evaluation_concurrency_from_env(&EnvSource::from_pairs([(
                "SLO_EVALUATION_CONCURRENCY",
                "0"
            )])),
            DEFAULT_SLO_EVALUATION_CONCURRENCY
        );
    }

    /// Each expected value is Node's own: `crypto.createHash("sha256")` of `JSON.stringify` of
    /// the object `SloRequestCounting.getFingerprint` builds, so a fingerprint Node kept on an
    /// SLO still matches and its counts are not counted again.
    #[test]
    fn the_counting_fingerprint_is_the_one_node_kept() {
        let services = [SERVICE.to_string()];
        let success =
            event_accumulation_fingerprint("Request Success", &services, None, None, None);
        assert_eq!(
            success,
            "6b8de2351b9bed38a70c9dc875e13ed31c1876de5565b403fa90b5edd789f26c"
        );
        // A Request Success SLO's threshold plays no part, nor does a blank filter.
        assert_eq!(
            event_accumulation_fingerprint(
                "Request Success",
                &services,
                Some(250.0),
                Some("  "),
                None
            ),
            success
        );
        assert_eq!(
            event_accumulation_fingerprint(
                "Request Latency",
                &[
                    SERVICE.to_string(),
                    "0b6b2c8e-1b38-4c5e-9b1a-6f1b2a3c4d5e".to_string(),
                    SERVICE.to_string(),
                ],
                Some(250.0),
                Some("  @http.route:/checkout* name:\"POST /checkout\" "),
                None,
            ),
            "8b02e277697ceea43846b2086f8ec4fc5597ea46f24188ae81ecaf081b046d0d"
        );
        let histogram = json!({
            "metricName": " http.server.request.duration ",
            "kind": "Histogram",
            "goodAtOrUnder": "0.5",
            "goodFilter": "a counter's only",
        });
        assert_eq!(
            event_accumulation_fingerprint("Metric", &services, None, None, Some(&histogram)),
            "793d2528e773145b299aa5faa73148a4ee996cef28ede8b1792c99314b10d946"
        );
        let no_kind = json!({ "filter": " @k:v " });
        assert_eq!(
            event_accumulation_fingerprint("Metric", &services, None, None, Some(&no_kind)),
            "44aa881114ec754cad6b71fa4c4067da9927396edba17e5cb1df30f10e09c1d2"
        );
    }

    #[test]
    fn a_range_is_its_five_minute_steps() -> Result<(), &'static str> {
        let at = |minutes: i64| {
            DateTime::<Utc>::from_timestamp(1_700_000_100 + minutes * 60, 0).ok_or("a time")
        };
        assert_eq!(
            step_starts((at(0)?, at(15)?)),
            vec![at(0)?, at(5)?, at(10)?]
        );
        assert_eq!(step_starts((at(2)?, at(7)?)), vec![at(0)?, at(5)?]);
        assert!(step_starts((at(5)?, at(5)?)).is_empty());
        Ok(())
    }

    #[test]
    fn a_count_clickhouse_answers_is_read_as_node_reads_it() {
        assert_eq!(to_count(Some(&json!("12"))), 12);
        assert_eq!(to_count(Some(&json!(7))), 7);
        assert_eq!(to_count(Some(&json!(-3))), 0);
        assert_eq!(to_count(Some(&json!("none"))), 0);
        assert_eq!(to_count(None), 0);
    }
}
