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
//!   refire suppression): creates real `"Alert"` (with `AlertState`, `AlertStateTimeline`,
//!   `AlertOnCallDutyPolicy`, and `on_call_policy_starter` paging) and/or `"Incident"`,
//!   and auto-resolves on recovery!
//! - Evaluates enabled `ServiceLevelObjectiveErrorBudgetPolicyTier`s (with hysteresis via
//!   `compute_slo_policy_tier` and `evaluate_deploy_gate`): updates tier columns,
//!   `deploymentsAllowed`/`deploymentsFrozenAt`, and creates/auto-resolves tier alerts
//!   and incidents!

use crate::dashboards_integrations::resolve_in_progress_maintenance_state_ids;
use crate::slo::{
    calendar_month_window, compute_burn_rate, compute_counter_metric_sli, compute_error_budget,
    compute_event_sli, compute_histogram_metric_sli, compute_slo_policy_tier, compute_slo_status,
    compute_time_sli, evaluate_deploy_gate, is_good_request_span, matches_metric_filter,
    plan_request_counting, rolling_compliance_window, validate_metric_query_config,
    CounterSeriesSample, HistogramBucket, TimeSliInput, SLO_REQUEST_STEP_MINUTES,
};
use crate::slo_feed::{
    deployment_gate_changed_feed_parts, deployment_gate_color, format_budget_duration,
    format_template_number, format_template_request_budget, is_unmeasured_status, js_round,
    policy_tier_changed_feed_parts, policy_tier_color, post_slo_feed_item,
    read_policy_tier_threshold, slo_feed_chat_markdown, slo_markdown_link, slo_status_color,
    status_changed_feed_parts, text, to_slo_feed_markdown, SloFeedDeploymentGate,
    SloFeedPolicyTier, SloFeedRequestBudget, SloFeedStatusMeasurement, AT_RISK, BUDGET_EXHAUSTED,
    BURN_RATE_ALERT_RAISED, BURN_RATE_ALERT_RESOLVED, BURN_RATE_INCIDENT_DECLARED,
    BURN_RATE_INCIDENT_RESOLVED, ERROR_BUDGET_POLICY_ALERT_RAISED,
    ERROR_BUDGET_POLICY_ALERT_RESOLVED, ERROR_BUDGET_POLICY_DEPLOYMENTS_ALLOWED,
    ERROR_BUDGET_POLICY_DEPLOYMENTS_FROZEN, ERROR_BUDGET_POLICY_INCIDENT_DECLARED,
    ERROR_BUDGET_POLICY_INCIDENT_RESOLVED, ERROR_BUDGET_POLICY_TIER_CHANGED, GREEN_500, HEALTHY,
    MISCONFIGURED, PAUSED, RED_500, STATUS_CHANGED, WAITING,
};
use crate::slo_metrics::{
    save_slo_guard_metrics, save_slo_metrics, status_metric_value, SloMetricSubject,
    SloMetricValues,
};
use crate::slo_notifications::{
    error_budget_policy_changes, post_slo_policy_change, post_slo_status_change,
    send_slo_status_change_notification, DeploymentGateTransition, SloStatusChangeNotice,
};
use crate::state::{
    MonitorTimelineEntry, SliType, SloErrorBudgetPolicyTierRecord, SloEventBucket, SloMetricKind,
    SloMetricQueryConfig, SloMultiMonitorMode, SloStatus, SloWindowType,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, parse_datetime_value, to_array_text,
    wire_value_to_f64, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use ou_monitor::probe_store::ACTIVE_SUBSCRIPTION_STATUSES;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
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

/// Evaluates all enabled, non-archived, due SLOs (`nextEvaluationAt IS NULL OR nextEvaluationAt <= now`)
/// of active projects (`getDueSlos`: `ProjectService.getActiveProjectStatusQuery`).
pub async fn evaluate_due_slos(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<SloEvaluationSummary, String> {
    let mut summary = SloEvaluationSummary::default();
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

    for row in rows {
        let slo_id: Uuid = row
            .try_get("_id")
            .map_err(|err| format!("SLO _id decode: {err}"))?;
        let project_id: Uuid = row
            .try_get("projectId")
            .map_err(|err| format!("SLO projectId decode: {err}"))?;
        match evaluate_single_slo(deps, project_id, slo_id, now).await {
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
                  "isEnabled", "isArchived"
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

    // The cadence first: an evaluation that fails below is not retried every tick.
    stamp_cadence(&deps.pool, slo_id, now).await?;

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
        }
    } else {
        let is_metric = sli_type == SliType::Metric;
        let service_ids = load_slo_service_ids(&deps.pool, slo_id).await?;
        let metric_cfg: Option<SloMetricQueryConfig> = metric_cfg_val
            .clone()
            .and_then(|v| serde_json::from_value::<SloMetricQueryConfig>(v).ok());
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
        let new_acc = match (deps.clickhouse.as_ref(), metric_cfg.as_ref()) {
            (Some(ch), Some(cfg)) if is_metric => {
                accumulate_metric_buckets(
                    ch,
                    project_id,
                    slo_id,
                    cfg,
                    window_start,
                    first_accumulated,
                    last_accumulated,
                    now,
                )
                .await?
            }
            (Some(ch), _) if !is_metric => {
                accumulate_request_buckets(
                    ch,
                    project_id,
                    slo_id,
                    &service_ids,
                    sli_type,
                    latency_threshold_ms,
                    request_filter.as_deref(),
                    window_start,
                    first_accumulated,
                    last_accumulated,
                    now,
                )
                .await?
            }
            _ => last_accumulated,
        };
        // What the counts now cover, at once: the next evaluation carries on from here
        // whatever happens to this one.
        if new_acc != last_accumulated {
            sqlx::query(
                r#"UPDATE "ServiceLevelObjective"
                   SET "lastAccumulatedBucketEndAt" = $2
                   WHERE "_id" = $1"#,
            )
            .bind(slo_id)
            .bind(new_acc)
            .execute(&deps.pool)
            .await
            .map_err(|err| format!("Failed to save what SLO {slo_id} has counted: {err}"))?;
        }
        let buckets = if let Some(ch) = deps.clickhouse.as_ref() {
            load_slo_event_buckets_from_ch(ch, project_id, slo_id, window_start, window_end).await?
        } else {
            Vec::new()
        };
        let ev_res = compute_event_sli(&buckets, window_start, window_end, None);
        if ev_res.total_count == 0 {
            summary.misconfigured += 1;
            guard
                .apply(
                    MISCONFIGURED,
                    if is_metric {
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
        let earliest_data = buckets.iter().map(|b| b.bucket_start).min();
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
        now - Duration::minutes(SLO_CURRENT_BURN_RATE_WINDOW_MINUTES),
        now,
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
    let record_ctx = RecordContext {
        deps,
        project_id,
        slo_id,
        measures_monitors: !is_event_sli,
        slo_name: &name,
        dashboard_url: &dashboard_url,
        budget_remaining_pct: measurement.budget_remaining_pct,
        budget_remaining_text: budget_remaining_text(
            budget_remaining_seconds,
            request_budget.as_ref(),
        ),
        now,
    };
    let rules = load_enabled_burn_rate_rules(&deps.pool, slo_id).await?;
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
    let current_tier = active_tier_id_opt
        .as_deref()
        .and_then(|id| all_tiers.iter().find(|t| t.record.id == id));
    // The tiers the SLO is not in first, so a superseded record closes before the new
    // tier's opens.
    let mut ordered: Vec<&FullPolicyTier> = all_tiers
        .iter()
        .filter(|t| t.is_enabled && Some(t.record.id.as_str()) != active_tier_id_opt.as_deref())
        .collect();
    ordered.extend(current_tier);
    for tier in ordered {
        match evaluate_policy_tier_outputs(
            &record_ctx,
            tier,
            current_tier,
            &name,
            measurement.burn_rate,
        )
        .await
        {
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
        resolve_open_burn_rate_records_for_slo(self.deps, self.project_id, self.slo_id, self.now)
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

/// Resolves what every burn rate rule of the SLO has open, alerts and incidents
/// (`resolveOpenBurnRateAlertsAndIncidentsForSlo`), and forgets that the rule had them open
/// without stamping a resolve (`clearOpenOutputStateForRule`): nothing just recovered, and a
/// resolve stamp would hold the rule back by its re-fire suppression once the SLO is
/// measured again. Each rule is tried, and the first failure is the answer.
async fn resolve_open_burn_rate_records_for_slo(
    deps: &ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let rule_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "ServiceLevelObjectiveBurnRateRule"
           WHERE "serviceLevelObjectiveId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load the burn rate rules of SLO {slo_id}: {err}"))?;
    let mut first_error = None;
    for rule_id in rule_ids {
        let fingerprint = burn_rate_fingerprint(slo_id, rule_id);
        let resolved = match (
            resolve_open_slo_alerts(&deps.pool, project_id, &fingerprint, now).await,
            resolve_open_slo_incidents(&deps.pool, project_id, &fingerprint, now).await,
        ) {
            (Ok(_), Ok(_)) => Ok(()),
            (Err(err), _) | (_, Err(err)) => Err(err),
        };
        let cleared = match resolved {
            Ok(()) => sqlx::query(
                r#"UPDATE "ServiceLevelObjectiveBurnRateRule"
                   SET "lastAlertCreatedAt" = NULL, "lastIncidentCreatedAt" = NULL
                   WHERE "_id" = $1"#,
            )
            .bind(rule_id)
            .execute(&deps.pool)
            .await
            .map(|_| ())
            .map_err(|err| {
                format!("Failed to clear the open outputs of burn rate rule {rule_id}: {err}")
            }),
            Err(err) => Err(err),
        };
        if let Err(err) = cleared {
            tracing::error!(
                slo_id = %slo_id,
                project_id = %project_id,
                "Error resolving open alerts and incidents for burn rate rule {rule_id} of SLO {slo_id}: {err}"
            );
            first_error.get_or_insert(err);
        }
    }
    first_error.map_or(Ok(()), Err)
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

/// The budget left, as a raised item quotes it (`{{errorBudgetRemaining}}`): `-45m 36s`, or
/// `-12 slow requests` for a request SLO.
fn budget_remaining_text(seconds: f64, request_budget: Option<&SloFeedRequestBudget>) -> String {
    match request_budget {
        Some(budget) => format_template_request_budget(budget),
        None => format_budget_duration(seconds),
    }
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
    budget_remaining_pct: f64,
    budget_remaining_text: String,
    now: DateTime<Utc>,
}

/// What raises a record - a burn rate rule or a tier of the error budget policy - and the
/// words its feed items use (`SloRecordSource`).
struct RecordSource<'a> {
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
    auto_resolve_alert: bool,
    auto_resolve_incident: bool,
    lifecycle: Lifecycle,
    /// The numbers a raised item quotes.
    measurement_lines: Vec<MarkdownText>,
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
    fn is_alert_open(&self) -> bool {
        is_open(self.last_alert_created_at, self.last_alert_resolved_at)
    }

    fn is_incident_open(&self) -> bool {
        is_open(
            self.last_incident_created_at,
            self.last_incident_resolved_at,
        )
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

/// Stamps `column` of the source's row at the evaluation's clock.
async fn stamp_source(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    column: &str,
) -> Result<(), String> {
    let sql = format!(
        r#"UPDATE "{}" SET "{column}" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
        source.table
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(source.id)
        .bind(ctx.now)
        .execute(&ctx.deps.pool)
        .await
        .map_err(|err| {
            format!(
                "Failed to stamp {column} of {} {}: {err}",
                source.noun, source.id
            )
        })?;
    Ok(())
}

/// A raised record on the SLO's feed (`postSloRecordRaisedFeedItem`): "Burn rate rule X
/// raised [Alert #12](...)", with its title and the numbers it carries.
async fn post_record_raised(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    is_alert: bool,
    record_id: Uuid,
    record_number: i32,
    title: &str,
) {
    let label = format!(
        "{} #{record_number}",
        if is_alert { "Alert" } else { "Incident" }
    );
    let route = if is_alert { "alerts" } else { "incidents" };
    let link = ctx
        .dashboard_url
        .add_route(&format!("/{}/{route}/{record_id}", ctx.project_id));
    let reference = FeedMarkdown::link(MarkdownArg::Text(&label), &link);
    let feed_info = FeedMarkdown::template(
        &["", " **", "** ", " ", "."],
        &[
            MarkdownArg::Text(source.feed_noun),
            MarkdownArg::Text(source.name),
            MarkdownArg::Text(if is_alert { "raised" } else { "declared" }),
            MarkdownArg::Markdown(&reference),
        ],
    );
    let title_line = FeedMarkdown::template(&["**Title:** ", ""], &[MarkdownArg::Text(title)]);
    let mut lines: Vec<MarkdownArg<'_>> = vec![MarkdownArg::Markdown(&title_line)];
    lines.extend(source.measurement_lines.iter().map(MarkdownArg::from));
    let more = FeedMarkdown::bullet_list(&lines, None);
    post_slo_feed_item(
        &ctx.deps.service,
        ctx.project_id,
        ctx.slo_id,
        if is_alert {
            source.alert_raised
        } else {
            source.incident_declared
        },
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
    is_alert: bool,
    by_hand: bool,
    root_cause: &MarkdownText,
) {
    let record = if is_alert { "alert" } else { "incident" };
    let created_verb = if is_alert { "raised" } else { "declared" };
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
        if is_alert {
            source.alert_resolved
        } else {
            source.incident_resolved
        },
        GREEN_500,
        feed_info.into_string(),
        more.into_string(),
        ctx.now,
    )
    .await;
}

/// Closes whichever of the source's outputs is open (`resolveSloRecordOutputs`), each from
/// its own lifecycle stamps, stamping and posting only those that closed. With
/// `honour_auto_resolve` (a measured recovery) an output whose auto-resolve is off is left
/// open, and only noticed once someone closed it. Says how many closed.
async fn resolve_source_outputs(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    root_cause: &MarkdownText,
    honour_auto_resolve: bool,
) -> Result<u64, String> {
    let mut closed = 0;
    let mut first_error = None;
    for is_alert in [true, false] {
        let (is_open, auto_resolve) = if is_alert {
            (source.lifecycle.is_alert_open(), source.auto_resolve_alert)
        } else {
            (
                source.lifecycle.is_incident_open(),
                source.auto_resolve_incident,
            )
        };
        if !is_open {
            continue;
        }
        let pool = &ctx.deps.pool;
        let outcome = if honour_auto_resolve && !auto_resolve {
            let still_open = if is_alert {
                has_open_slo_alert(pool, ctx.project_id, &source.fingerprint).await
            } else {
                has_open_slo_incident(pool, ctx.project_id, &source.fingerprint).await
            };
            still_open.map(|open| (!open).then_some(true))
        } else if is_alert {
            resolve_open_slo_alerts(pool, ctx.project_id, &source.fingerprint, ctx.now)
                .await
                .map(|_| Some(false))
        } else {
            resolve_open_slo_incidents(pool, ctx.project_id, &source.fingerprint, ctx.now)
                .await
                .map(|_| Some(false))
        };
        match outcome {
            Ok(Some(by_hand)) => {
                let column = if is_alert {
                    "lastAlertResolvedAt"
                } else {
                    "lastIncidentResolvedAt"
                };
                stamp_source(ctx, source, column).await?;
                post_record_resolved(ctx, source, is_alert, by_hand, root_cause).await;
                closed += 1;
            }
            Ok(None) => {}
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }
    first_error.map_or(Ok(closed), Err)
}

/// What a fired source creates, per output.
struct RecordCopy {
    title: String,
    description: String,
    severity_id: Option<Uuid>,
    on_call_policy_ids: Vec<Uuid>,
}

/// The source fired (`fireSloRecordSource`): each output it raises that is not open yet,
/// and not within its re-fire suppression, is created - or an open one adopted - stamped,
/// and posted. Scheduled maintenance of a monitor of the SLO holds creation back.
async fn fire_source(
    ctx: &RecordContext<'_>,
    source: &RecordSource<'_>,
    refire_suppression_minutes: i64,
    alert: Option<RecordCopy>,
    incident: Option<RecordCopy>,
) -> Result<u64, String> {
    let wants_alert = alert.is_some() && !source.lifecycle.is_alert_open();
    let wants_incident = incident.is_some() && !source.lifecycle.is_incident_open();
    if !wants_alert && !wants_incident {
        return Ok(0);
    }
    if is_any_slo_monitor_under_ongoing_maintenance(ctx).await? {
        tracing::debug!(
            slo_id = %ctx.slo_id,
            "Slo:EvaluateSlos - Skipping {} {}: a monitor of this SLO is under an active scheduled maintenance window.",
            source.noun,
            source.id
        );
        return Ok(0);
    }
    let mut created = 0;
    let mut first_error = None;
    if let (true, Some(copy)) = (wants_alert, alert) {
        if !is_within_refire_suppression(
            ctx.now,
            source.lifecycle.last_alert_resolved_at,
            refire_suppression_minutes,
        ) {
            match ensure_open_slo_alert(
                ctx.deps,
                ctx.project_id,
                &source.fingerprint,
                &copy.title,
                &copy.description,
                copy.severity_id,
                &copy.on_call_policy_ids,
                ctx.now,
            )
            .await
            {
                Ok(SloRecordOpen::Created { id, number }) => {
                    stamp_source(ctx, source, "lastAlertCreatedAt").await?;
                    post_record_raised(ctx, source, true, id, number, &copy.title).await;
                    created += 1;
                }
                Ok(SloRecordOpen::Adopted) => {
                    stamp_source(ctx, source, "lastAlertCreatedAt").await?;
                }
                Ok(SloRecordOpen::NotCreated) => {}
                Err(err) => {
                    first_error.get_or_insert(err);
                }
            }
        }
    }
    if let (true, Some(copy)) = (wants_incident, incident) {
        if !is_within_refire_suppression(
            ctx.now,
            source.lifecycle.last_incident_resolved_at,
            refire_suppression_minutes,
        ) {
            match ensure_open_slo_incident(
                ctx.deps,
                ctx.project_id,
                &source.fingerprint,
                &copy.title,
                &copy.description,
                copy.severity_id,
                &copy.on_call_policy_ids,
                ctx.now,
            )
            .await
            {
                Ok(SloRecordOpen::Created { id, number }) => {
                    stamp_source(ctx, source, "lastIncidentCreatedAt").await?;
                    post_record_raised(ctx, source, false, id, number, &copy.title).await;
                    created += 1;
                }
                Ok(SloRecordOpen::Adopted) => {
                    stamp_source(ctx, source, "lastIncidentCreatedAt").await?;
                }
                Ok(SloRecordOpen::NotCreated) => {}
                Err(err) => {
                    first_error.get_or_insert(err);
                }
            }
        }
    }
    first_error.map_or(Ok(created), Err)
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
    let fingerprint = burn_rate_fingerprint(ctx.slo_id, rule.id);
    let lifecycle = rule.lifecycle;
    let mut source = RecordSource {
        table: "ServiceLevelObjectiveBurnRateRule",
        id: rule.id,
        name: &rule.name,
        fingerprint,
        noun: "burn rate rule",
        feed_noun: "Burn rate rule",
        short_noun: "rule",
        resolved_by_hand_follow_up: "The burn has recovered, so the rule can fire again.",
        alert_raised: BURN_RATE_ALERT_RAISED,
        alert_resolved: BURN_RATE_ALERT_RESOLVED,
        incident_declared: BURN_RATE_INCIDENT_DECLARED,
        incident_resolved: BURN_RATE_INCIDENT_RESOLVED,
        auto_resolve_alert: rule.auto_resolve_alert,
        auto_resolve_incident: rule.auto_resolve_incident,
        lifecycle,
        measurement_lines: Vec::new(),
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
    let has_full_long_window = measurement
        .earliest_data
        .is_some_and(|earliest| earliest <= ctx.now - Duration::minutes(long_minutes));
    if has_full_long_window {
        let (long_burn, long_samples) = measure_subwindow_burn_rate(
            sli_type,
            measurement,
            multi_mode,
            target_percentage,
            ctx.now - Duration::minutes(long_minutes),
            ctx.now,
        )?;
        let (short_burn, _) = measure_subwindow_burn_rate(
            sli_type,
            measurement,
            multi_mode,
            target_percentage,
            ctx.now - Duration::minutes(i64::from(rule.short_window_minutes)),
            ctx.now,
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
            source.measurement_lines = burn_rate_measurement_lines(
                rule,
                long_burn,
                short_burn,
                ctx.budget_remaining_pct,
                &ctx.budget_remaining_text,
            );
            let template_burn = long_burn;
            let render = |template: &Option<String>, fallback: String| {
                template
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|t| {
                        render_slo_template(
                            t,
                            ctx.slo_name,
                            &rule.name,
                            ctx.budget_remaining_pct,
                            template_burn,
                        )
                    })
                    .unwrap_or(fallback)
            };
            let default_description = format!(
                "SLO **{}** breached burn-rate rule **{}** (threshold {:.2}x): long {}m burn = {:.2}x, short {}m burn = {:.2}x.",
                ctx.slo_name,
                rule.name,
                threshold,
                rule.long_window_minutes,
                long_burn,
                rule.short_window_minutes,
                short_burn
            );
            let alert = rule.should_create_alert.then(|| RecordCopy {
                title: render(
                    &rule.alert_title_template,
                    format!("SLO Burn Rate Alert: {} — {}", ctx.slo_name, rule.name),
                ),
                description: render(
                    &rule.alert_description_template,
                    default_description.clone(),
                ),
                severity_id: rule.alert_severity_id,
                on_call_policy_ids: rule.alert_on_call_policy_ids.clone(),
            });
            let incident = rule.should_create_incident.then(|| RecordCopy {
                title: render(
                    &rule.incident_title_template,
                    format!("SLO Burn Rate Incident: {} — {}", ctx.slo_name, rule.name),
                ),
                description: render(&rule.incident_description_template, default_description),
                severity_id: rule.incident_severity_id,
                on_call_policy_ids: rule.incident_on_call_policy_ids.clone(),
            });
            let refire = rule
                .refire_suppression_minutes
                .map(i64::from)
                .unwrap_or(long_minutes);
            return fire_source(ctx, &source, refire, alert, incident).await;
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

/// The numbers a burn rate rule's raised item quotes (`getBurnRateFeedMeasurementLines`).
fn burn_rate_measurement_lines(
    rule: &FullBurnRateRule,
    long_burn: f64,
    short_burn: f64,
    budget_remaining_pct: f64,
    budget_remaining_text: &str,
) -> Vec<MarkdownText> {
    let long_window = format_template_number(f64::from(rule.long_window_minutes));
    let short_window = format_template_number(f64::from(rule.short_window_minutes));
    let long_rate = format_template_number(long_burn);
    let short_rate = format_template_number(short_burn);
    let threshold = format_template_number(rule.burn_rate_threshold);
    let percent = format_template_number(budget_remaining_pct);
    vec![
        FeedMarkdown::template(
            &["**Burn rate over the last ", " minutes:** ", "x"],
            &[
                MarkdownArg::Text(&long_window),
                MarkdownArg::Text(&long_rate),
            ],
        ),
        FeedMarkdown::template(
            &["**Burn rate over the last ", " minutes:** ", "x"],
            &[
                MarkdownArg::Text(&short_window),
                MarkdownArg::Text(&short_rate),
            ],
        ),
        FeedMarkdown::template(&["**Threshold:** ", "x"], &[MarkdownArg::Text(&threshold)]),
        budget_measurement_line(&percent, budget_remaining_text),
    ]
}

fn budget_measurement_line(percent: &str, remaining: &str) -> MarkdownText {
    FeedMarkdown::template(
        &["**Error budget remaining:** ", "% (", ")"],
        &[MarkdownArg::Text(percent), MarkdownArg::Text(remaining)],
    )
}

/// One tier of the error budget policy (`evaluatePolicyTierOutputs`): the tier the SLO is in
/// raises what it is set to raise; any other resolves what it has open - superseded by a
/// more severe tier whatever its auto-resolve switches say, recovered as a burn rate rule
/// recovers.
async fn evaluate_policy_tier_outputs(
    ctx: &RecordContext<'_>,
    tier: &FullPolicyTier,
    current_tier: Option<&FullPolicyTier>,
    slo_name: &str,
    burn_rate: f64,
) -> Result<u64, String> {
    let threshold = format_template_number(tier.record.threshold_percentage);
    let mut source = RecordSource {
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
        auto_resolve_alert: tier.auto_resolve_alert,
        auto_resolve_incident: tier.auto_resolve_incident,
        lifecycle: tier.lifecycle,
        measurement_lines: Vec::new(),
    };
    let is_current = current_tier.is_some_and(|c| c.id_uuid == tier.id_uuid);
    if is_current {
        if !is_slo_still_evaluated(&ctx.deps.pool, ctx.slo_id).await? {
            return Ok(0);
        }
        let percent = format_template_number(ctx.budget_remaining_pct);
        source.measurement_lines = vec![
            budget_measurement_line(&percent, &ctx.budget_remaining_text),
            FeedMarkdown::template(
                &[
                    "**Tier applies while:** the error budget left is at or below ",
                    "%",
                ],
                &[MarkdownArg::Text(&threshold)],
            ),
        ];
        let render = |template: &Option<String>, fallback: String| {
            template
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|t| {
                    render_slo_template(
                        t,
                        slo_name,
                        &tier.record.name,
                        ctx.budget_remaining_pct,
                        burn_rate,
                    )
                })
                .unwrap_or(fallback)
        };
        let default_title = format!(
            "SLO Error Budget Policy Tier: {} ({})",
            slo_name, tier.record.name
        );
        let default_description = format!(
            "SLO **{slo_name}** entered error budget policy tier **{}** (remaining budget: {:.2}%). Action: {}",
            tier.record.name, ctx.budget_remaining_pct, tier.record.what_we_do
        );
        let alert = tier.should_create_alert.then(|| RecordCopy {
            title: render(&tier.alert_title_template, default_title.clone()),
            description: render(
                &tier.alert_description_template,
                default_description.clone(),
            ),
            severity_id: tier.alert_severity_id,
            on_call_policy_ids: Vec::new(),
        });
        let incident = tier.should_create_incident.then(|| RecordCopy {
            title: render(&tier.incident_title_template, default_title),
            description: render(&tier.incident_description_template, default_description),
            severity_id: tier.incident_severity_id,
            on_call_policy_ids: Vec::new(),
        });
        // A tier has no re-fire suppression: its hysteresis keeps it from flapping.
        return fire_source(ctx, &source, 0, alert, incident).await;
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
                MarkdownArg::Text(slo_name),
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
                MarkdownArg::Text(slo_name),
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
}

struct FullPolicyTier {
    id_uuid: Uuid,
    record: SloErrorBudgetPolicyTierRecord,
    is_enabled: bool,
    lifecycle: Lifecycle,
    should_create_alert: bool,
    should_create_incident: bool,
    alert_severity_id: Option<Uuid>,
    incident_severity_id: Option<Uuid>,
    alert_title_template: Option<String>,
    alert_description_template: Option<String>,
    incident_title_template: Option<String>,
    incident_description_template: Option<String>,
    auto_resolve_alert: bool,
    auto_resolve_incident: bool,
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
    alert_severity_id: Option<Uuid>,
    incident_severity_id: Option<Uuid>,
    alert_title_template: Option<String>,
    alert_description_template: Option<String>,
    incident_title_template: Option<String>,
    incident_description_template: Option<String>,
    auto_resolve_alert: bool,
    auto_resolve_incident: bool,
    alert_on_call_policy_ids: Vec<Uuid>,
    incident_on_call_policy_ids: Vec<Uuid>,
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

#[allow(clippy::too_many_arguments)]
async fn accumulate_request_buckets(
    ch: &ClickHouseClient,
    project_id: Uuid,
    slo_id: Uuid,
    service_ids: &[String],
    sli_type: SliType,
    latency_threshold_ms: Option<f64>,
    request_filter: Option<&str>,
    window_start: DateTime<Utc>,
    first_accumulated: Option<DateTime<Utc>>,
    last_accumulated: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, String> {
    let plan = plan_request_counting(now, window_start, first_accumulated, last_accumulated, true);
    let mut chunks: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::new();
    if let Some(fwd) = plan.forward {
        chunks.push(fwd);
    }
    chunks.extend(plan.backfill);
    if chunks.is_empty() {
        return Ok(last_accumulated);
    }
    let project_id_str = project_id.to_string();
    let mut max_end = last_accumulated;
    let mut history_points: Vec<(&'static str, DateTime<Utc>, f64)> = Vec::new();

    for (chunk_start, chunk_end) in chunks {
        let mut stmt = Statement::from_sql(
            "SELECT toStartOfInterval(startTime, INTERVAL 5 MINUTE) AS bucketStart, \
             statusCode, durationUnixNano, attributes \
             FROM ",
        );
        stmt.push_identifier(ch.database());
        stmt.push_sql(".SpanItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id_str.clone());
        stmt.push_sql(" AND primaryEntityId IN ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(service_ids));
        stmt.push_sql(" AND isEntrySpan = true AND startTime >= ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(chunk_start),
        );
        stmt.push_sql(" AND startTime < ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(chunk_end),
        );
        stmt.push_sql(" LIMIT 200000");

        let rows = ch
            .query_statement_json_values(&stmt, &QuerySettings::background())
            .await
            .map_err(|err| format!("Failed to query SpanItemV3 for SLO {slo_id}: {err}"))?;

        let mut counts_by_bucket: BTreeMap<DateTime<Utc>, (u64, u64)> = BTreeMap::new();
        for r in rows {
            let Some(bucket) = r
                .get("bucketStart")
                .and_then(|v| parse_datetime_value(v).ok())
            else {
                continue;
            };
            let attrs = extract_ch_map(r.get("attributes"));
            if let Some(filter) = request_filter.filter(|f| !f.trim().is_empty()) {
                if !matches_metric_filter(&attrs, filter) {
                    continue;
                }
            }
            let status_code = r
                .get("statusCode")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .unwrap_or(0) as i32;
            let duration_ns = r
                .get("durationUnixNano")
                .and_then(|v| {
                    v.as_i64()
                        .map(|n| n as f64)
                        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                })
                .unwrap_or(0.0);
            let duration_ms = duration_ns / 1_000_000.0;
            let is_error = status_code == 2;
            let good = is_good_request_span(
                sli_type,
                is_error,
                duration_ms,
                latency_threshold_ms.unwrap_or(f64::INFINITY),
            );
            let entry = counts_by_bucket.entry(bucket).or_insert((0, 0));
            entry.1 += 1;
            if good {
                entry.0 += 1;
            }
        }

        // Write settled 5-minute buckets to SloHistoryLocal
        let mut cur = chunk_start;
        while cur < chunk_end {
            if let Some((good, total)) = counts_by_bucket.get(&cur) {
                history_points.push(("good.count", cur, *good as f64));
                history_points.push(("total.count", cur, *total as f64));
            }
            cur += Duration::minutes(SLO_REQUEST_STEP_MINUTES);
        }
        max_end = Some(match max_end {
            Some(prev) => prev.max(chunk_end),
            None => chunk_end,
        });
    }

    if !history_points.is_empty() {
        write_slo_history_points(ch, project_id, slo_id, &history_points, now).await?;
    }
    Ok(max_end)
}

#[allow(clippy::too_many_arguments)]
async fn accumulate_metric_buckets(
    ch: &ClickHouseClient,
    project_id: Uuid,
    slo_id: Uuid,
    cfg: &SloMetricQueryConfig,
    window_start: DateTime<Utc>,
    first_accumulated: Option<DateTime<Utc>>,
    last_accumulated: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, String> {
    let plan = plan_request_counting(now, window_start, first_accumulated, last_accumulated, true);
    let mut chunks: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::new();
    if let Some(fwd) = plan.forward {
        chunks.push(fwd);
    }
    chunks.extend(plan.backfill);
    if chunks.is_empty() {
        return Ok(last_accumulated);
    }
    let project_id_str = project_id.to_string();
    let mut max_end = last_accumulated;
    let mut history_points: Vec<(&'static str, DateTime<Utc>, f64)> = Vec::new();

    for (chunk_start, chunk_end) in chunks {
        let mut stmt = Statement::from_sql(
            "SELECT toStartOfInterval(time, INTERVAL 5 MINUTE) AS bucketStart, \
             name, value, count, bucketCounts, explicitBounds, attributes \
             FROM ",
        );
        stmt.push_identifier(ch.database());
        stmt.push_sql(".MetricItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id_str.clone());
        stmt.push_sql(" AND name = ");
        stmt.push_param(ChParamType::String, cfg.metric_name.clone());
        stmt.push_sql(" AND time >= ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(chunk_start),
        );
        stmt.push_sql(" AND time < ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(chunk_end),
        );
        stmt.push_sql(" LIMIT 200000");

        let rows = ch
            .query_statement_json_values(&stmt, &QuerySettings::background())
            .await
            .map_err(|err| format!("Failed to query MetricItemV3 for SLO {slo_id}: {err}"))?;

        let mut counter_by_bucket: BTreeMap<DateTime<Utc>, Vec<CounterSeriesSample>> =
            BTreeMap::new();
        let mut hist_by_bucket: BTreeMap<DateTime<Utc>, Vec<HistogramBucket>> = BTreeMap::new();

        for r in rows {
            let Some(bucket) = r
                .get("bucketStart")
                .and_then(|v| parse_datetime_value(v).ok())
            else {
                continue;
            };
            let attrs = extract_ch_map(r.get("attributes"));

            match cfg.kind {
                SloMetricKind::Counter => {
                    let v = r
                        .get("value")
                        .and_then(|val| wire_value_to_f64(val, "value").ok())
                        .or_else(|| {
                            r.get("count")
                                .and_then(|val| wire_value_to_f64(val, "count").ok())
                        })
                        .unwrap_or(0.0);
                    if v <= 0.0 {
                        continue;
                    }
                    counter_by_bucket
                        .entry(bucket)
                        .or_default()
                        .push(CounterSeriesSample {
                            attributes: attrs,
                            delta: v.round() as u64,
                        });
                }
                SloMetricKind::Histogram => {
                    if let Some(ref f) = cfg.filter {
                        if !f.trim().is_empty() && !matches_metric_filter(&attrs, f) {
                            continue;
                        }
                    }
                    let bounds: Vec<f64> = r
                        .get("explicitBounds")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| wire_value_to_f64(x, "bound").ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    let bcounts: Vec<u64> = r
                        .get("bucketCounts")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| {
                                    wire_value_to_f64(x, "bucketCount")
                                        .ok()
                                        .map(|v| v.max(0.0).round() as u64)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let entry = hist_by_bucket.entry(bucket).or_default();
                    for (idx, count) in bcounts.into_iter().enumerate() {
                        let le = bounds.get(idx).copied().unwrap_or(f64::INFINITY);
                        entry.push(HistogramBucket { le, count });
                    }
                }
            }
        }

        match cfg.kind {
            SloMetricKind::Counter => {
                for (bucket, samples) in counter_by_bucket {
                    if let Ok(res) = compute_counter_metric_sli(cfg, &samples) {
                        history_points.push(("good.count", bucket, res.good_count as f64));
                        history_points.push(("total.count", bucket, res.total_count as f64));
                    }
                }
            }
            SloMetricKind::Histogram => {
                for (bucket, buckets) in hist_by_bucket {
                    if let Ok(res) = compute_histogram_metric_sli(cfg, &buckets) {
                        history_points.push(("good.count", bucket, res.good_count as f64));
                        history_points.push(("total.count", bucket, res.total_count as f64));
                    }
                }
            }
        }
        max_end = Some(match max_end {
            Some(prev) => prev.max(chunk_end),
            None => chunk_end,
        });
    }

    if !history_points.is_empty() {
        write_slo_history_points(ch, project_id, slo_id, &history_points, now).await?;
    }
    Ok(max_end)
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

    let mut by_bucket: BTreeMap<DateTime<Utc>, (u64, u64)> = BTreeMap::new();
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
        let entry = by_bucket.entry(bucket).or_insert((0, 0));
        match metric {
            "good.count" => entry.0 = val,
            "total.count" => entry.1 = val,
            _ => {}
        }
    }
    Ok(by_bucket
        .into_iter()
        .map(|(bucket_start, (good_count, total_count))| SloEventBucket {
            bucket_start,
            good_count,
            total_count,
            service_version: None,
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
                  "alertTitleTemplate", "alertDescriptionTemplate",
                  "incidentTitleTemplate", "incidentDescriptionTemplate",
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
            alert_severity_id: r.try_get("alertSeverityId").unwrap_or(None),
            incident_severity_id: r.try_get("incidentSeverityId").unwrap_or(None),
            alert_title_template: r.try_get("alertTitleTemplate").unwrap_or(None),
            alert_description_template: r.try_get("alertDescriptionTemplate").unwrap_or(None),
            incident_title_template: r.try_get("incidentTitleTemplate").unwrap_or(None),
            incident_description_template: r.try_get("incidentDescriptionTemplate").unwrap_or(None),
            auto_resolve_alert: r.try_get("autoResolveAlert").unwrap_or(true),
            auto_resolve_incident: r.try_get("autoResolveIncident").unwrap_or(true),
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
                  "alertTitleTemplate", "alertDescriptionTemplate",
                  "incidentTitleTemplate", "incidentDescriptionTemplate",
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
        let id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let alert_policies: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "onCallDutyPolicyId"
               FROM "ServiceLevelObjectiveBurnRateRuleOnCallDutyPolicy"
               WHERE "serviceLevelObjectiveBurnRateRuleId" = $1"#,
        )
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        let incident_policies: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "onCallDutyPolicyId"
               FROM "ServiceLevelObjectiveBurnRateRuleIncidentOnCallDutyPolicy"
               WHERE "serviceLevelObjectiveBurnRateRuleId" = $1"#,
        )
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        out.push(FullBurnRateRule {
            id,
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
            alert_severity_id: r.try_get("alertSeverityId").unwrap_or(None),
            incident_severity_id: r.try_get("incidentSeverityId").unwrap_or(None),
            alert_title_template: r.try_get("alertTitleTemplate").unwrap_or(None),
            alert_description_template: r.try_get("alertDescriptionTemplate").unwrap_or(None),
            incident_title_template: r.try_get("incidentTitleTemplate").unwrap_or(None),
            incident_description_template: r.try_get("incidentDescriptionTemplate").unwrap_or(None),
            auto_resolve_alert: r.try_get("autoResolveAlert").unwrap_or(true),
            auto_resolve_incident: r.try_get("autoResolveIncident").unwrap_or(true),
            alert_on_call_policy_ids: alert_policies,
            incident_on_call_policy_ids: incident_policies,
        });
    }
    Ok(out)
}

/// What asking for an SLO record found.
enum SloRecordOpen {
    /// One was created, with its number.
    Created { id: Uuid, number: i32 },
    /// One with the fingerprint was open already, which a previous evaluation created and
    /// did not record: it is adopted rather than created twice.
    Adopted,
    /// None could be created: the project has no state or severity for it.
    NotCreated,
}

/// Whether an alert with `fingerprint` is open (`findOpenSloRecordAlert`).
async fn has_open_slo_alert(
    pool: &PgPool,
    project_id: Uuid,
    fingerprint: &str,
) -> Result<bool, String> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "Alert" a
               JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
               WHERE a."projectId" = $1 AND a."deletedAt" IS NULL
                 AND a."seriesFingerprint" = $2
                 AND COALESCE(s."isResolvedState", false) = false
           )"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .fetch_one(pool)
    .await
    .map_err(|err| format!("Failed to check for an open SLO alert: {err}"))
}

/// Whether an incident with `fingerprint` is open (`findOpenSloRecordIncident`).
async fn has_open_slo_incident(
    pool: &PgPool,
    project_id: Uuid,
    fingerprint: &str,
) -> Result<bool, String> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "Incident" i
               JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
               WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
                 AND i."seriesFingerprint" = $2
                 AND COALESCE(s."isResolvedState", false) = false
           )"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .fetch_one(pool)
    .await
    .map_err(|err| format!("Failed to check for an open SLO incident: {err}"))
}

#[allow(clippy::too_many_arguments)]
async fn ensure_open_slo_alert(
    deps: &ExecutorDeps,
    project_id: Uuid,
    fingerprint: &str,
    title: &str,
    description: &str,
    preferred_severity_id: Option<Uuid>,
    on_call_policy_ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<SloRecordOpen, String> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT a."_id"
           FROM "Alert" a
           JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
           WHERE a."projectId" = $1
             AND a."deletedAt" IS NULL
             AND a."seriesFingerprint" = $2
             AND COALESCE(s."isResolvedState", false) = false
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Failed to check existing SLO Alert: {err}"))?;
    if existing.is_some() {
        return Ok(SloRecordOpen::Adopted);
    }

    let created_state_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY COALESCE("isCreatedState", false) DESC, "order" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load AlertState: {err}"))?;
    let Some(alert_state_id) = created_state_id else {
        return Ok(SloRecordOpen::NotCreated);
    };

    let severity_id: Option<Uuid> = if let Some(sev) = preferred_severity_id {
        Some(sev)
    } else {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(|err| format!("Failed to load AlertSeverity: {err}"))?
    };
    let Some(alert_severity_id) = severity_id else {
        return Ok(SloRecordOpen::NotCreated);
    };

    let mut tx = deps
        .pool
        .begin()
        .await
        .map_err(|err| format!("Failed to begin SLO alert tx: {err}"))?;

    let next_num: i32 = sqlx::query_scalar(
        r#"UPDATE "Project"
           SET "alertCounter" = COALESCE("alertCounter", 0) + 1
           WHERE "_id" = $1
           RETURNING "alertCounter""#,
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await
    .unwrap_or(None)
    .unwrap_or(1);

    let alert_id = Uuid::new_v4();
    let num_prefix = format!("#{next_num}");
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "projectId", "title", "description", "currentAlertStateId",
               "alertSeverityId", "alertNumber", "alertNumberWithPrefix",
               "seriesFingerprint", "isCreatedAutomatically", "version",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, true, 1, 'System', $10, $10)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(title.chars().take(100).collect::<String>())
    .bind(description)
    .bind(alert_state_id)
    .bind(alert_severity_id)
    .bind(next_num)
    .bind(&num_prefix)
    .bind(fingerprint)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|err| format!("Failed to insert SLO Alert: {err}"))?;

    sqlx::query(
        r#"INSERT INTO "AlertStateTimeline" (
               "_id", "projectId", "alertId", "alertStateId", "startsAt",
               "isOwnerNotified", "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, $5, false, 1, 'System', $5, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(alert_id)
    .bind(alert_state_id)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|err| format!("Failed to insert SLO AlertStateTimeline: {err}"))?;

    for policy_id in on_call_policy_ids {
        let _ = sqlx::query(
            r#"INSERT INTO "AlertOnCallDutyPolicy" ("alertId", "onCallDutyPolicyId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(alert_id)
        .bind(*policy_id)
        .execute(&mut *tx)
        .await;
    }

    tx.commit()
        .await
        .map_err(|err| format!("Failed to commit SLO Alert: {err}"))?;

    if !on_call_policy_ids.is_empty() {
        if let Some(starter) = deps.on_call_policy_starter.as_ref() {
            let _ = starter
                .start_policies_for_record("Alert", project_id, alert_id)
                .await;
        }
    }

    Ok(SloRecordOpen::Created {
        id: alert_id,
        number: next_num,
    })
}

#[allow(clippy::too_many_arguments)]
async fn ensure_open_slo_incident(
    deps: &ExecutorDeps,
    project_id: Uuid,
    fingerprint: &str,
    title: &str,
    description: &str,
    preferred_severity_id: Option<Uuid>,
    on_call_policy_ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<SloRecordOpen, String> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT i."_id"
           FROM "Incident" i
           JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
           WHERE i."projectId" = $1
             AND i."deletedAt" IS NULL
             AND i."seriesFingerprint" = $2
             AND COALESCE(s."isResolvedState", false) = false
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Failed to check existing SLO Incident: {err}"))?;
    if existing.is_some() {
        return Ok(SloRecordOpen::Adopted);
    }

    let created_state_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY COALESCE("isCreatedState", false) DESC, "order" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load IncidentState: {err}"))?;
    let Some(incident_state_id) = created_state_id else {
        return Ok(SloRecordOpen::NotCreated);
    };

    let severity_id: Option<Uuid> = if let Some(sev) = preferred_severity_id {
        Some(sev)
    } else {
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "order" ASC LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(|err| format!("Failed to load IncidentSeverity: {err}"))?
    };
    let Some(incident_severity_id) = severity_id else {
        return Ok(SloRecordOpen::NotCreated);
    };

    let mut tx = deps
        .pool
        .begin()
        .await
        .map_err(|err| format!("Failed to begin SLO incident tx: {err}"))?;

    let next_num: i32 = sqlx::query_scalar(
        r#"UPDATE "Project"
           SET "incidentCounter" = COALESCE("incidentCounter", 0) + 1
           WHERE "_id" = $1
           RETURNING "incidentCounter""#,
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await
    .unwrap_or(None)
    .unwrap_or(1);

    let incident_id = Uuid::new_v4();
    let num_prefix = format!("#{next_num}");
    let slug = format!("slo-incident-{}", incident_id.simple());
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "projectId", "title", "slug", "description", "currentIncidentStateId",
               "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix",
               "seriesFingerprint", "isCreatedAutomatically", "declaredAt", "version",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, true, $11, 1, 'System', $11, $11)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(title.chars().take(100).collect::<String>())
    .bind(&slug)
    .bind(description)
    .bind(incident_state_id)
    .bind(incident_severity_id)
    .bind(next_num)
    .bind(&num_prefix)
    .bind(fingerprint)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|err| format!("Failed to insert SLO Incident: {err}"))?;

    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline" (
               "_id", "projectId", "incidentId", "incidentStateId", "startsAt",
               "isOwnerNotified", "shouldStatusPageSubscribersBeNotified",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, $5, false, false, 1, 'System', $5, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(incident_id)
    .bind(incident_state_id)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|err| format!("Failed to insert SLO IncidentStateTimeline: {err}"))?;

    for policy_id in on_call_policy_ids {
        let _ = sqlx::query(
            r#"INSERT INTO "IncidentOnCallDutyPolicy" ("incidentId", "onCallDutyPolicyId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_id)
        .bind(*policy_id)
        .execute(&mut *tx)
        .await;
    }

    tx.commit()
        .await
        .map_err(|err| format!("Failed to commit SLO Incident: {err}"))?;

    if !on_call_policy_ids.is_empty() {
        if let Some(starter) = deps.on_call_policy_starter.as_ref() {
            let _ = starter
                .start_policies_for_record("Incident", project_id, incident_id)
                .await;
        }
    }

    Ok(SloRecordOpen::Created {
        id: incident_id,
        number: next_num,
    })
}

async fn resolve_open_slo_alerts(
    pool: &PgPool,
    project_id: Uuid,
    fingerprint: &str,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let resolved_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isResolvedState", false) = true
           ORDER BY "order" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Failed to load resolved AlertState: {err}"))?;
    let Some(resolved_id) = resolved_state else {
        return Ok(0);
    };

    let open_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT a."_id"
           FROM "Alert" a
           JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
           WHERE a."projectId" = $1 AND a."deletedAt" IS NULL
             AND a."seriesFingerprint" = $2
             AND COALESCE(s."isResolvedState", false) = false"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to find open SLO alerts to resolve: {err}"))?;

    for alert_id in &open_ids {
        let _ = sqlx::query(
            r#"UPDATE "AlertStateTimeline" SET "endsAt" = $2, "updatedAt" = NOW()
               WHERE "alertId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(*alert_id)
        .bind(now)
        .execute(pool)
        .await;
        let _ = sqlx::query(
            r#"INSERT INTO "AlertStateTimeline" (
                   "_id", "projectId", "alertId", "alertStateId", "startsAt",
                   "isOwnerNotified", "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, true, 1, 'System', $5, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(*alert_id)
        .bind(resolved_id)
        .bind(now)
        .execute(pool)
        .await;
        let _ = sqlx::query(
            r#"UPDATE "Alert" SET "currentAlertStateId" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
        )
        .bind(*alert_id)
        .bind(resolved_id)
        .execute(pool)
        .await;
    }
    Ok(open_ids.len() as u64)
}

async fn resolve_open_slo_incidents(
    pool: &PgPool,
    project_id: Uuid,
    fingerprint: &str,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let resolved_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isResolvedState", false) = true
           ORDER BY "order" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Failed to load resolved IncidentState: {err}"))?;
    let Some(resolved_id) = resolved_state else {
        return Ok(0);
    };

    let open_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT i."_id"
           FROM "Incident" i
           JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
           WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
             AND i."seriesFingerprint" = $2
             AND COALESCE(s."isResolvedState", false) = false"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to find open SLO incidents to resolve: {err}"))?;

    for inc_id in &open_ids {
        let _ = sqlx::query(
            r#"UPDATE "IncidentStateTimeline" SET "endsAt" = $2, "updatedAt" = NOW()
               WHERE "incidentId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(*inc_id)
        .bind(now)
        .execute(pool)
        .await;
        let _ = sqlx::query(
            r#"INSERT INTO "IncidentStateTimeline" (
                   "_id", "projectId", "incidentId", "incidentStateId", "startsAt",
                   "isOwnerNotified", "shouldStatusPageSubscribersBeNotified",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, true, false, 1, 'System', $5, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(*inc_id)
        .bind(resolved_id)
        .bind(now)
        .execute(pool)
        .await;
        let _ = sqlx::query(
            r#"UPDATE "Incident" SET "currentIncidentStateId" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#,
        )
        .bind(*inc_id)
        .bind(resolved_id)
        .execute(pool)
        .await;
    }
    Ok(open_ids.len() as u64)
}

fn render_slo_template(
    template: &str,
    slo_name: &str,
    item_name: &str,
    budget_remaining_pct: f64,
    burn_rate: f64,
) -> String {
    let mut vars = HashMap::new();
    vars.insert("{{sloName}}", slo_name.to_string());
    vars.insert("{{ruleName}}", item_name.to_string());
    vars.insert("{{tierName}}", item_name.to_string());
    vars.insert(
        "{{errorBudgetRemainingPercentage}}",
        format!("{budget_remaining_pct:.2}"),
    );
    vars.insert("{{burnRate}}", format!("{burn_rate:.2}"));
    let mut out = template.to_string();
    for (k, v) in vars {
        out = out.replace(k, &v);
    }
    out
}

fn floor_to_minute(at: DateTime<Utc>) -> DateTime<Utc> {
    let secs = at.timestamp();
    let floored = secs - secs.rem_euclid(60);
    DateTime::<Utc>::from_timestamp(floored, 0).unwrap_or(at)
}

fn extract_ch_map(val: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(obj) = val.and_then(Value::as_object) else {
        return out;
    };
    for (k, v) in obj {
        match v {
            Value::String(s) => {
                out.insert(k.clone(), s.clone());
            }
            Value::Number(n) => {
                out.insert(k.clone(), n.to_string());
            }
            Value::Bool(b) => {
                out.insert(k.clone(), b.to_string());
            }
            _ => {}
        }
    }
    out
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
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let summary = evaluate_due_slos(&self.deps, Utc::now())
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
