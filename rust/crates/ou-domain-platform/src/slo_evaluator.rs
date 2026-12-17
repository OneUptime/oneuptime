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

use crate::slo::{
    calendar_month_window, compute_burn_rate, compute_counter_metric_sli, compute_error_budget,
    compute_event_sli, compute_histogram_metric_sli, compute_slo_policy_tier, compute_slo_status,
    compute_time_sli, evaluate_deploy_gate, is_good_request_span, matches_metric_filter,
    plan_request_counting, rolling_compliance_window, validate_metric_query_config,
    CounterSeriesSample, HistogramBucket, TimeSliInput, SLO_REQUEST_STEP_MINUTES,
};
use crate::slo_metrics::{
    save_slo_guard_metrics, save_slo_metrics, status_metric_value, SloMetricSubject,
    SloMetricValues,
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
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// How far ahead an evaluation schedules the next, in minutes (`SLO_EVALUATION_CADENCE_MINUTES`).
pub const SLO_EVALUATION_CADENCE_MINUTES: i64 = 5;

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

/// Evaluates all enabled, non-archived, due SLOs (`nextEvaluationAt IS NULL OR nextEvaluationAt <= now`).
pub async fn evaluate_due_slos(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<SloEvaluationSummary, String> {
    let mut summary = SloEvaluationSummary::default();
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId"
           FROM "ServiceLevelObjective"
           WHERE "deletedAt" IS NULL
             AND COALESCE("isArchived", false) = false
             AND COALESCE("isEnabled", true) = true
             AND ("nextEvaluationAt" IS NULL OR "nextEvaluationAt" <= $1)
           ORDER BY "nextEvaluationAt" ASC NULLS FIRST, "_id" ASC
           LIMIT 200"#,
    )
    .bind(now)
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

/// Evaluates one specific SLO by `(project_id, slo_id)` at instant `now`.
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
                  "deploymentsAllowed", "deploymentsFrozenAt",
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

    let name: String = row.try_get("name").unwrap_or_else(|_| "SLO".to_string());
    let sli_type_raw: String = row
        .try_get("sliType")
        .unwrap_or_else(|_| "Monitor Uptime".to_string());
    let sli_type = parse_sli_type(&sli_type_raw);
    let target_percentage: f64 = row.try_get("targetPercentage").unwrap_or(99.9);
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
    let prev_status = parse_slo_status(
        row.try_get::<Option<String>, _>("sloStatus")
            .unwrap_or(None)
            .as_deref(),
    );
    let at_risk_threshold = f64::from(
        row.try_get::<Option<i32>, _>("atRiskThresholdPercentage")
            .unwrap_or(Some(25))
            .unwrap_or(25),
    );
    let prev_tier_id: Option<String> = row
        .try_get::<Option<Uuid>, _>("currentErrorBudgetPolicyTierId")
        .unwrap_or(None)
        .map(|u| u.to_string());
    let prev_deployments_frozen_at: Option<DateTime<Utc>> =
        row.try_get("deploymentsFrozenAt").unwrap_or(None);
    let latency_threshold_ms: Option<f64> = row
        .try_get("latencyThresholdInMilliseconds")
        .unwrap_or(None);
    let request_filter: Option<String> = row.try_get("requestFilter").unwrap_or(None);
    let last_accumulated: Option<DateTime<Utc>> =
        row.try_get("lastAccumulatedBucketEndAt").unwrap_or(None);
    let first_accumulated: Option<DateTime<Utc>> =
        row.try_get("firstAccumulatedBucketStartAt").unwrap_or(None);

    // The SLO's labels, stamped as `oneuptime.label.*` on its metrics.
    let label_names = load_slo_label_names(&deps.pool, slo_id).await?;
    let metric_subject = SloMetricSubject {
        project_id,
        slo_id,
        slo_name: Some(name.as_str()),
        label_names: &label_names,
    };

    // 1. Compute compliance window honoring Calendar Month + timezone vs Rolling days
    let (window_start, window_end) = match window_type {
        SloWindowType::CalendarMonth => match calendar_month_window(timezone.as_deref(), now) {
            Ok(cw) => (cw.start_date, cw.end_date.min(now)),
            Err(err) => {
                mark_slo_misconfigured(&deps.pool, slo_id, now).await?;
                save_slo_guard_metrics(deps, &metric_subject, Some(target_percentage)).await;
                summary.misconfigured += 1;
                tracing::warn!(slo_id = %slo_id, error = %err, "Invalid calendar timezone");
                return Ok(summary);
            }
        },
        SloWindowType::Rolling => rolling_compliance_window(window_days, now),
    };

    // 2. Measure SLI over compliance window (and prepare helper closure for sub-window burn rates)
    let mut measurement = match sli_type {
        SliType::MonitorUptime => {
            let m_ctx = load_monitor_uptime_context(&deps.pool, project_id, slo_id).await?;
            if m_ctx.monitor_ids.is_empty() {
                mark_slo_misconfigured(&deps.pool, slo_id, now).await?;
                save_slo_guard_metrics(deps, &metric_subject, Some(target_percentage)).await;
                summary.misconfigured += 1;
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
            let budget = compute_error_budget(
                Some(res.bad_seconds),
                Some(res.sli_percentage),
                res.total_seconds,
                target_percentage,
            )
            .map_err(|e| e.to_string())?;
            let burn_rate =
                compute_burn_rate(res.bad_seconds, res.total_seconds, target_percentage)
                    .map_err(|e| e.to_string())?;
            MeasuredSli {
                has_data: res.total_seconds > 0.0,
                sli_percentage: res.sli_percentage,
                budget_remaining_pct: budget.budget_remaining_percentage,
                budget_total_seconds: Some(budget.budget_total),
                budget_remaining_seconds: Some(budget.budget_remaining),
                good_events: None,
                total_events: None,
                budget_total_events: None,
                budget_remaining_events: None,
                burn_rate,
                new_last_accumulated: last_accumulated,
                monitor_ctx: Some(m_ctx),
                event_buckets: Vec::new(),
            }
        }
        SliType::RequestSuccess | SliType::RequestLatency => {
            let service_ids = load_slo_service_ids(&deps.pool, slo_id).await?;
            if service_ids.is_empty() {
                mark_slo_misconfigured(&deps.pool, slo_id, now).await?;
                save_slo_guard_metrics(deps, &metric_subject, Some(target_percentage)).await;
                summary.misconfigured += 1;
                return Ok(summary);
            }
            let new_acc = if let Some(ch) = deps.clickhouse.as_ref() {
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
            } else {
                last_accumulated
            };
            let buckets = if let Some(ch) = deps.clickhouse.as_ref() {
                load_slo_event_buckets_from_ch(ch, project_id, slo_id, window_start, window_end)
                    .await?
            } else {
                Vec::new()
            };
            let ev_res = compute_event_sli(&buckets, window_start, window_end, None);
            let good_f = ev_res.good_count as f64;
            let total_f = ev_res.total_count as f64;
            let sli_pct = ev_res.sli_percentage.unwrap_or(100.0);
            let bad = (total_f - good_f).max(0.0);
            let budget =
                compute_error_budget(Some(bad), ev_res.sli_percentage, total_f, target_percentage)
                    .map_err(|e| e.to_string())?;
            let burn_rate =
                compute_burn_rate(bad, total_f, target_percentage).map_err(|e| e.to_string())?;
            MeasuredSli {
                has_data: ev_res.total_count > 0,
                sli_percentage: sli_pct,
                budget_remaining_pct: budget.budget_remaining_percentage,
                budget_total_seconds: None,
                budget_remaining_seconds: None,
                good_events: Some(good_f),
                total_events: Some(total_f),
                budget_total_events: Some(budget.budget_total),
                budget_remaining_events: Some(budget.budget_remaining),
                burn_rate,
                new_last_accumulated: new_acc,
                monitor_ctx: None,
                event_buckets: buckets,
            }
        }
        SliType::Metric => {
            let parsed_cfg: Option<SloMetricQueryConfig> =
                metric_cfg_val.and_then(|v| serde_json::from_value::<SloMetricQueryConfig>(v).ok());
            let Some(cfg) = parsed_cfg else {
                mark_slo_misconfigured(&deps.pool, slo_id, now).await?;
                save_slo_guard_metrics(deps, &metric_subject, Some(target_percentage)).await;
                summary.misconfigured += 1;
                return Ok(summary);
            };
            if validate_metric_query_config(&cfg).is_err() {
                mark_slo_misconfigured(&deps.pool, slo_id, now).await?;
                save_slo_guard_metrics(deps, &metric_subject, Some(target_percentage)).await;
                summary.misconfigured += 1;
                return Ok(summary);
            }
            let new_acc = if let Some(ch) = deps.clickhouse.as_ref() {
                accumulate_metric_buckets(
                    ch,
                    project_id,
                    slo_id,
                    &cfg,
                    window_start,
                    first_accumulated,
                    last_accumulated,
                    now,
                )
                .await?
            } else {
                last_accumulated
            };
            let buckets = if let Some(ch) = deps.clickhouse.as_ref() {
                load_slo_event_buckets_from_ch(ch, project_id, slo_id, window_start, window_end)
                    .await?
            } else {
                Vec::new()
            };
            let ev_res = compute_event_sli(&buckets, window_start, window_end, None);
            let good_f = ev_res.good_count as f64;
            let total_f = ev_res.total_count as f64;
            let sli_pct = ev_res.sli_percentage.unwrap_or(100.0);
            let bad = (total_f - good_f).max(0.0);
            let budget =
                compute_error_budget(Some(bad), ev_res.sli_percentage, total_f, target_percentage)
                    .map_err(|e| e.to_string())?;
            let burn_rate =
                compute_burn_rate(bad, total_f, target_percentage).map_err(|e| e.to_string())?;
            MeasuredSli {
                has_data: ev_res.total_count > 0,
                sli_percentage: sli_pct,
                budget_remaining_pct: budget.budget_remaining_percentage,
                budget_total_seconds: None,
                budget_remaining_seconds: None,
                good_events: Some(good_f),
                total_events: Some(total_f),
                budget_total_events: Some(budget.budget_total),
                budget_remaining_events: Some(budget.budget_remaining),
                burn_rate,
                new_last_accumulated: new_acc,
                monitor_ctx: None,
                event_buckets: buckets,
            }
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

    // 3. Determine SLO status with hysteresis
    let next_status = if !measurement.has_data {
        SloStatus::Healthy
    } else {
        compute_slo_status(
            measurement.budget_remaining_pct,
            prev_status,
            at_risk_threshold,
        )
    };
    let status_text = if !measurement.has_data {
        "Waiting"
    } else {
        slo_status_str(next_status)
    };

    // 4. Evaluate Error Budget Policy Tiers (hysteresis + deploy gate + alerts/incidents)
    let tier_rows = load_enabled_policy_tiers(&deps.pool, slo_id).await?;
    let tier_records: Vec<SloErrorBudgetPolicyTierRecord> =
        tier_rows.iter().map(|t| t.record.clone()).collect();
    let active_tier = if measurement.has_data {
        compute_slo_policy_tier(
            measurement.budget_remaining_pct,
            &tier_records,
            prev_tier_id.as_deref(),
        )
    } else {
        None
    };
    let active_tier_id_opt = active_tier.map(|t| t.id.clone());
    let active_tier_name_opt = active_tier.map(|t| t.name.clone());
    let deploy_gate = evaluate_deploy_gate(active_tier, prev_deployments_frozen_at, now);

    // 5. Persist updated SLO state to PostgreSQL
    let next_eval = now + Duration::minutes(SLO_EVALUATION_CADENCE_MINUTES);
    let active_tier_uuid = active_tier_id_opt
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok());
    let tier_changed = active_tier_id_opt != prev_tier_id;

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
               "lastEvaluatedAt" = $12,
               "nextEvaluationAt" = $13,
               "lastAccumulatedBucketEndAt" = COALESCE($14, "lastAccumulatedBucketEndAt"),
               "currentErrorBudgetPolicyTierId" = $15,
               "currentErrorBudgetPolicyTierName" = $16,
               "currentErrorBudgetPolicyTierEnteredAt" = CASE WHEN $17 THEN $12 ELSE "currentErrorBudgetPolicyTierEnteredAt" END,
               "deploymentsAllowed" = $18,
               "deploymentsFrozenAt" = $19,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(slo_id)
    .bind(if measurement.has_data { Some(measurement.sli_percentage) } else { None })
    .bind(if measurement.has_data { Some(measurement.budget_remaining_pct) } else { None })
    .bind(measurement.budget_total_seconds)
    .bind(measurement.budget_remaining_seconds)
    .bind(measurement.good_events.map(|v| v.round() as i64))
    .bind(measurement.total_events.map(|v| v.round() as i64))
    .bind(measurement.budget_total_events)
    .bind(measurement.budget_remaining_events)
    .bind(if measurement.has_data { Some(measurement.burn_rate) } else { None })
    .bind(status_text)
    .bind(now)
    .bind(next_eval)
    .bind(measurement.new_last_accumulated)
    .bind(active_tier_uuid)
    .bind(active_tier_name_opt.as_deref())
    .bind(tier_changed)
    .bind(deploy_gate.deployments_allowed)
    .bind(deploy_gate.deployments_frozen_at)
    .execute(&deps.pool)
    .await
    .map_err(|err| format!("Failed to update ServiceLevelObjective {slo_id}: {err}"))?;

    if measurement.has_data {
        // 6. The reading, after the state write: the history rows its charts read, then
        //    the same values as `oneuptime.slo.*` metrics. Each is non-fatal, as in Node:
        //    a ClickHouse failure must never cost the burn rate rules and tiers below.
        write_slo_history_snapshot(deps, project_id, slo_id, &measurement, now).await;
        let values = SloMetricValues {
            sli_percent: Some(measurement.sli_percentage),
            target_percent: Some(target_percentage),
            error_budget_remaining_percent: Some(measurement.budget_remaining_pct),
            // A request or metric SLI's budget is in requests: no seconds.
            error_budget_remaining_seconds: measurement.budget_remaining_seconds,
            burn_rate: Some(measurement.burn_rate),
            status: status_metric_value(status_text),
        };
        if let Err(err) = save_slo_metrics(deps, &metric_subject, &values).await {
            tracing::error!(
                slo_id = %slo_id,
                project_id = %project_id,
                "Slo:EvaluateSlos - Error writing SLO metrics for SLO {slo_id}: {err}"
            );
        }
    } else {
        // Nothing measured: the target only, which keeps the SLO in the dashboard's picker.
        save_slo_guard_metrics(deps, &metric_subject, Some(target_percentage)).await;
    }

    // 7. Execute Error Budget Policy Tier alert / incident actions
    for tier in &tier_rows {
        let is_active = active_tier_id_opt.as_deref() == Some(tier.record.id.as_str());
        let fp = format!("slo:{slo_id}:policy-tier:{}", tier.record.id);
        if is_active {
            if tier.should_create_alert {
                let title = tier
                    .alert_title_template
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|t| {
                        render_slo_template(
                            t,
                            &name,
                            &tier.record.name,
                            measurement.budget_remaining_pct,
                            measurement.burn_rate,
                        )
                    })
                    .unwrap_or_else(|| {
                        format!(
                            "SLO Error Budget Policy Tier: {} ({})",
                            name, tier.record.name
                        )
                    });
                let desc = tier
                    .alert_description_template
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|t| render_slo_template(t, &name, &tier.record.name, measurement.budget_remaining_pct, measurement.burn_rate))
                    .unwrap_or_else(|| {
                        format!(
                            "SLO **{name}** entered error budget policy tier **{}** (remaining budget: {:.2}%). Action: {}",
                            tier.record.name, measurement.budget_remaining_pct, tier.record.what_we_do
                        )
                    });
                if ensure_open_slo_alert(
                    deps,
                    project_id,
                    &fp,
                    &title,
                    &desc,
                    tier.alert_severity_id,
                    &[],
                    now,
                )
                .await?
                {
                    let _ = sqlx::query(
                        r#"UPDATE "ServiceLevelObjectiveErrorBudgetPolicyTier"
                           SET "lastAlertCreatedAt" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1"#,
                    )
                    .bind(tier.id_uuid)
                    .bind(now)
                    .execute(&deps.pool)
                    .await;
                    summary.policy_tier_actions += 1;
                }
            }
            if tier.should_create_incident {
                let title = tier
                    .incident_title_template
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|t| {
                        render_slo_template(
                            t,
                            &name,
                            &tier.record.name,
                            measurement.budget_remaining_pct,
                            measurement.burn_rate,
                        )
                    })
                    .unwrap_or_else(|| {
                        format!(
                            "SLO Error Budget Policy Tier: {} ({})",
                            name, tier.record.name
                        )
                    });
                let desc = tier
                    .incident_description_template
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|t| render_slo_template(t, &name, &tier.record.name, measurement.budget_remaining_pct, measurement.burn_rate))
                    .unwrap_or_else(|| {
                        format!(
                            "SLO **{name}** entered error budget policy tier **{}** (remaining budget: {:.2}%). Action: {}",
                            tier.record.name, measurement.budget_remaining_pct, tier.record.what_we_do
                        )
                    });
                if ensure_open_slo_incident(
                    deps,
                    project_id,
                    &fp,
                    &title,
                    &desc,
                    tier.incident_severity_id,
                    &[],
                    now,
                )
                .await?
                {
                    let _ = sqlx::query(
                        r#"UPDATE "ServiceLevelObjectiveErrorBudgetPolicyTier"
                           SET "lastIncidentCreatedAt" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1"#,
                    )
                    .bind(tier.id_uuid)
                    .bind(now)
                    .execute(&deps.pool)
                    .await;
                    summary.policy_tier_actions += 1;
                }
            }
        } else {
            if tier.auto_resolve_alert
                && resolve_open_slo_alerts(&deps.pool, project_id, &fp, now).await? > 0
            {
                let _ = sqlx::query(
                    r#"UPDATE "ServiceLevelObjectiveErrorBudgetPolicyTier"
                       SET "lastAlertResolvedAt" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(tier.id_uuid)
                .bind(now)
                .execute(&deps.pool)
                .await;
                summary.policy_tier_actions += 1;
            }
            if tier.auto_resolve_incident
                && resolve_open_slo_incidents(&deps.pool, project_id, &fp, now).await? > 0
            {
                let _ = sqlx::query(
                    r#"UPDATE "ServiceLevelObjectiveErrorBudgetPolicyTier"
                       SET "lastIncidentResolvedAt" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(tier.id_uuid)
                .bind(now)
                .execute(&deps.pool)
                .await;
                summary.policy_tier_actions += 1;
            }
        }
    }

    // 8. Evaluate Burn Rate Rules (multi-window: BOTH long AND short windows must exceed threshold)
    if measurement.has_data {
        let rules = load_enabled_burn_rate_rules(&deps.pool, slo_id).await?;
        for rule in rules {
            let (long_burn, long_samples) = measure_subwindow_burn_rate(
                sli_type,
                &measurement,
                multi_mode,
                target_percentage,
                now - Duration::minutes(i64::from(rule.long_window_minutes.max(1))),
                now,
            )?;
            let (short_burn, short_samples) = measure_subwindow_burn_rate(
                sli_type,
                &measurement,
                multi_mode,
                target_percentage,
                now - Duration::minutes(i64::from(rule.short_window_minutes.max(1))),
                now,
            )?;

            let min_samples = f64::from(rule.minimum_sample_count.unwrap_or(0));
            let enough_samples = long_samples >= min_samples && short_samples >= min_samples;
            let firing = enough_samples
                && long_burn >= rule.burn_rate_threshold
                && short_burn >= rule.burn_rate_threshold;
            let fp = format!("slo:{slo_id}:burn-rule:{}", rule.id);

            if firing {
                let suppressed = rule
                    .refire_suppression_minutes
                    .filter(|m| *m > 0)
                    .zip(rule.last_alert_created_at)
                    .is_some_and(|(mins, last)| {
                        now.signed_duration_since(last) < Duration::minutes(i64::from(mins))
                    });

                if !suppressed && rule.should_create_alert {
                    let title = rule
                        .alert_title_template
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|t| {
                            render_slo_template(
                                t,
                                &name,
                                &rule.name,
                                measurement.budget_remaining_pct,
                                long_burn,
                            )
                        })
                        .unwrap_or_else(|| {
                            format!("SLO Burn Rate Alert: {} — {}", name, rule.name)
                        });
                    let desc = rule
                        .alert_description_template
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|t| render_slo_template(t, &name, &rule.name, measurement.budget_remaining_pct, long_burn))
                        .unwrap_or_else(|| {
                            format!(
                                "SLO **{name}** breached burn-rate rule **{}** (threshold {:.2}x): long {}m burn = {:.2}x, short {}m burn = {:.2}x.",
                                rule.name, rule.burn_rate_threshold, rule.long_window_minutes, long_burn, rule.short_window_minutes, short_burn
                            )
                        });
                    if ensure_open_slo_alert(
                        deps,
                        project_id,
                        &fp,
                        &title,
                        &desc,
                        rule.alert_severity_id,
                        &rule.alert_on_call_policy_ids,
                        now,
                    )
                    .await?
                    {
                        let _ = sqlx::query(
                            r#"UPDATE "ServiceLevelObjectiveBurnRateRule"
                               SET "lastAlertCreatedAt" = $2, "updatedAt" = NOW()
                               WHERE "_id" = $1"#,
                        )
                        .bind(rule.id)
                        .bind(now)
                        .execute(&deps.pool)
                        .await;
                        summary.burn_rate_actions += 1;
                    }
                }

                if !suppressed && rule.should_create_incident {
                    let title = rule
                        .incident_title_template
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|t| {
                            render_slo_template(
                                t,
                                &name,
                                &rule.name,
                                measurement.budget_remaining_pct,
                                long_burn,
                            )
                        })
                        .unwrap_or_else(|| {
                            format!("SLO Burn Rate Incident: {} — {}", name, rule.name)
                        });
                    let desc = rule
                        .incident_description_template
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|t| render_slo_template(t, &name, &rule.name, measurement.budget_remaining_pct, long_burn))
                        .unwrap_or_else(|| {
                            format!(
                                "SLO **{name}** breached burn-rate rule **{}** (threshold {:.2}x): long {}m burn = {:.2}x, short {}m burn = {:.2}x.",
                                rule.name, rule.burn_rate_threshold, rule.long_window_minutes, long_burn, rule.short_window_minutes, short_burn
                            )
                        });
                    if ensure_open_slo_incident(
                        deps,
                        project_id,
                        &fp,
                        &title,
                        &desc,
                        rule.incident_severity_id,
                        &rule.incident_on_call_policy_ids,
                        now,
                    )
                    .await?
                    {
                        let _ = sqlx::query(
                            r#"UPDATE "ServiceLevelObjectiveBurnRateRule"
                               SET "lastIncidentCreatedAt" = $2, "updatedAt" = NOW()
                               WHERE "_id" = $1"#,
                        )
                        .bind(rule.id)
                        .bind(now)
                        .execute(&deps.pool)
                        .await;
                        summary.burn_rate_actions += 1;
                    }
                }
            } else {
                if rule.auto_resolve_alert
                    && resolve_open_slo_alerts(&deps.pool, project_id, &fp, now).await? > 0
                {
                    let _ = sqlx::query(
                        r#"UPDATE "ServiceLevelObjectiveBurnRateRule"
                           SET "lastAlertResolvedAt" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1"#,
                    )
                    .bind(rule.id)
                    .bind(now)
                    .execute(&deps.pool)
                    .await;
                    summary.burn_rate_actions += 1;
                }
                if rule.auto_resolve_incident
                    && resolve_open_slo_incidents(&deps.pool, project_id, &fp, now).await? > 0
                {
                    let _ = sqlx::query(
                        r#"UPDATE "ServiceLevelObjectiveBurnRateRule"
                           SET "lastIncidentResolvedAt" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1"#,
                    )
                    .bind(rule.id)
                    .bind(now)
                    .execute(&deps.pool)
                    .await;
                    summary.burn_rate_actions += 1;
                }
            }
        }
    }

    Ok(summary)
}

struct MonitorUptimeContext {
    monitor_ids: Vec<String>,
    downtime_status_ids: Vec<String>,
    first_measured_at: BTreeMap<String, DateTime<Utc>>,
    timelines: Vec<MonitorTimelineEntry>,
}

struct MeasuredSli {
    has_data: bool,
    sli_percentage: f64,
    budget_remaining_pct: f64,
    budget_total_seconds: Option<f64>,
    budget_remaining_seconds: Option<f64>,
    good_events: Option<f64>,
    total_events: Option<f64>,
    budget_total_events: Option<f64>,
    budget_remaining_events: Option<f64>,
    burn_rate: f64,
    new_last_accumulated: Option<DateTime<Utc>>,
    monitor_ctx: Option<MonitorUptimeContext>,
    event_buckets: Vec<SloEventBucket>,
}

struct FullPolicyTier {
    id_uuid: Uuid,
    record: SloErrorBudgetPolicyTierRecord,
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
    last_alert_created_at: Option<DateTime<Utc>>,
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

async fn mark_slo_misconfigured(
    pool: &PgPool,
    slo_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "ServiceLevelObjective"
           SET "sloStatus" = 'Misconfigured',
               "lastEvaluatedAt" = $2,
               "nextEvaluationAt" = $3,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(slo_id)
    .bind(now)
    .bind(now + Duration::minutes(SLO_EVALUATION_CADENCE_MINUTES))
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to mark SLO Misconfigured: {err}"))?;
    Ok(())
}

async fn load_monitor_uptime_context(
    pool: &PgPool,
    project_id: Uuid,
    slo_id: Uuid,
) -> Result<MonitorUptimeContext, String> {
    let monitor_rows = sqlx::query(
        r#"SELECT m."_id", m."firstMeasuredAt"
           FROM "ServiceLevelObjectiveMonitor" j
           JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
           WHERE j."serviceLevelObjectiveId" = $1
           ORDER BY m."_id" ASC"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SLO monitors: {err}"))?;

    let mut monitor_uuids = Vec::with_capacity(monitor_rows.len());
    let mut monitor_ids = Vec::with_capacity(monitor_rows.len());
    let mut first_measured_at = BTreeMap::new();
    for r in monitor_rows {
        let id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let fm: Option<DateTime<Utc>> = r.try_get("firstMeasuredAt").unwrap_or(None);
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
        monitor_ids,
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

async fn load_enabled_policy_tiers(
    pool: &PgPool,
    slo_id: Uuid,
) -> Result<Vec<FullPolicyTier>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "serviceLevelObjectiveId", "name",
                  "thresholdPercentage"::float8 AS "thresholdPercentage",
                  "whatWeDo", COALESCE("freezesDeployments", false) AS "freezesDeployments",
                  COALESCE("shouldCreateAlert", false) AS "shouldCreateAlert",
                  COALESCE("shouldCreateIncident", false) AS "shouldCreateIncident",
                  "alertSeverityId", "incidentSeverityId",
                  "alertTitleTemplate", "alertDescriptionTemplate",
                  "incidentTitleTemplate", "incidentDescriptionTemplate",
                  COALESCE("autoResolveAlert", true) AS "autoResolveAlert",
                  COALESCE("autoResolveIncident", true) AS "autoResolveIncident"
           FROM "ServiceLevelObjectiveErrorBudgetPolicyTier"
           WHERE "serviceLevelObjectiveId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isEnabled", true) = true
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
                  "lastAlertCreatedAt",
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
            last_alert_created_at: r.try_get("lastAlertCreatedAt").unwrap_or(None),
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
) -> Result<bool, String> {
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
        return Ok(false);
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
        return Ok(false);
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
        return Ok(false);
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

    Ok(true)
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
) -> Result<bool, String> {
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
        return Ok(false);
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
        return Ok(false);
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
        return Ok(false);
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

    Ok(true)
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
