//! Unified SLO evaluation worker engine (`Slo:EvaluateSlos`, `#14461` Finding 1).
//!
//! Shares all SLI and burn-rate math with [`crate::slo`]:
//! - Measures ALL 4 SLI types:
//!   1. `Monitor Uptime`: honors `multiMonitorMode` (`AnyDown` vs `MonitorSecondsAverage`),
//!      counts the time the status pages count (`slo::read_monitored_time`), honors configured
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
//! - Honors `serviceHours`: only they count, so the SLO's clock stands still outside them. Its
//!   windows end where the last of them did, a burn rate's reaches back over as much service time
//!   as it is long, and a calendar month's budget is that of the month's service hours.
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

mod measurement;
mod records_and_feed;

pub use measurement::*;
pub(crate) use records_and_feed::*;

use crate::security_arrivals::iso;
use crate::slo::{
    calendar_month_window, compute_error_budget, compute_event_sli, compute_slo_policy_tier,
    compute_slo_status, compute_time_sli, evaluate_deploy_gate, metric_problem,
    rolling_compliance_window, settled_request_step_end, what_counts, TimeSliInput,
};
use crate::slo_feed::{
    is_unmeasured_status, js_round, post_slo_feed_item, slo_feed_chat_markdown, slo_markdown_link,
    slo_status_color, status_changed_feed_parts, to_slo_feed_markdown, SloFeedItemInput,
    SloFeedRequestBudget, SloFeedStatusMeasurement, AT_RISK, BUDGET_EXHAUSTED, HEALTHY,
    MISCONFIGURED, PAUSED, STATUS_CHANGED, WAITING,
};
use crate::slo_metrics::{
    save_slo_metrics, status_metric_value, SloMetricSubject, SloMetricValues,
};
use crate::slo_notifications::{
    slo_status_message, DeploymentGateTransition, SloStatusChangeNotice,
};
use crate::slo_request_filter::parse_slo_request_filter;
use crate::slo_templates::SloTemplateContext;
use crate::state::{
    SliType, SloErrorBudgetPolicyTierRecord, SloMetricQueryConfig, SloMultiMonitorMode, SloStatus,
    SloWindowType,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use futures::stream::{self, StreamExt};
use ou_config::EnvSource;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_markdown::MarkdownText;
use ou_model_hooks::service_hours::{CountedTime, Period, ServiceHours};
use ou_model_hooks::DashboardUrl;
use ou_monitor::probe_store::ACTIVE_SUBSCRIPTION_STATUSES;
use ou_runtime::job_failures::one_failed;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

/// How far ahead an evaluation schedules the next, in minutes (`SLO_EVALUATION_CADENCE_MINUTES`).
pub const SLO_EVALUATION_CADENCE_MINUTES: i64 = 5;
/// How long before it is due an SLO is measured already, in seconds: runs begin a minute apart,
/// but each a little sooner or later, and the one five minutes on is to find it.
const SLO_DUE_AHEAD_SECONDS: i64 = 30;
/// The least time between two status-change notifications of one SLO's owners, in minutes.
pub(super) const STATUS_NOTIFICATION_MIN_INTERVAL_MINUTES: i64 = 60;
/// The at-risk threshold of an SLO that has none (`DEFAULT_AT_RISK_THRESHOLD_PERCENTAGE`).
pub(super) const DEFAULT_AT_RISK_THRESHOLD_PERCENTAGE: f64 = 20.0;

/// The trailing window the current burn rate is read over, in minutes
/// (`SLO_CURRENT_BURN_RATE_WINDOW_MINUTES`).
pub const SLO_CURRENT_BURN_RATE_WINDOW_MINUTES: i64 = 60;

/// How far back service hours are looked up, in days. A window made of them alone reaches back
/// further than it is long: one of three days about ten weeks, at an hour a day.
const SERVICE_HOURS_BACK_DAYS: i64 = 2 * 365;
/// How far ahead they are looked up, in days: to the end of any calendar month.
const SERVICE_HOURS_AHEAD_DAYS: i64 = 32;
/// Why an SLO waits that was measured outside its service hours alone, if at all.
const NOT_IN_SERVICE_HOURS_YET: &str = "Nothing has been measured during this SLO's service hours yet. It is measured automatically from the next ones.";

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

pub(super) fn parse_sli_type(raw: &str) -> SliType {
    match raw {
        "Monitor Uptime" => SliType::MonitorUptime,
        "Request Success" => SliType::RequestSuccess,
        "Request Latency" => SliType::RequestLatency,
        "Metric" => SliType::Metric,
        _ => SliType::MonitorUptime,
    }
}

pub(super) fn parse_window_type(raw: &str) -> SloWindowType {
    match raw {
        "Calendar Month" => SloWindowType::CalendarMonth,
        _ => SloWindowType::Rolling,
    }
}

pub(super) fn parse_multi_monitor_mode(raw: &str) -> SloMultiMonitorMode {
    match raw {
        "Monitor Seconds Average" => SloMultiMonitorMode::MonitorSecondsAverage,
        _ => SloMultiMonitorMode::AnyDown,
    }
}

pub(super) fn parse_slo_status(raw: Option<&str>) -> SloStatus {
    match raw.unwrap_or("Healthy") {
        "Healthy" => SloStatus::Healthy,
        "At Risk" => SloStatus::AtRisk,
        "Budget Exhausted" => SloStatus::BudgetExhausted,
        "Misconfigured" => SloStatus::Misconfigured,
        "Paused" => SloStatus::Paused,
        _ => SloStatus::Healthy,
    }
}

pub(super) fn slo_status_str(status: SloStatus) -> &'static str {
    match status {
        SloStatus::Healthy => "Healthy",
        SloStatus::AtRisk => "At Risk",
        SloStatus::BudgetExhausted => "Budget Exhausted",
        SloStatus::Waiting => "Waiting",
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

/// Evaluates every SLO that is due at `now`: see [`evaluate_due_slos_until`].
#[cfg(any(test, feature = "testkit"))]
pub async fn evaluate_due_slos(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<SloEvaluationSummary, String> {
    evaluate_due_slos_until(deps, now, &ou_workers::execution::JobDeadline::none()).await
}

/// Evaluates every SLO that is due at `now`, the longest overdue first,
/// `SLO_EVALUATION_CONCURRENCY` (default `10`, `#14693`) at a time. The next one starts as soon
/// as one is ready, so a slow one holds up no other, and none starts once `deadline` has passed:
/// those not reached are still due, so they lead the next run. The others are due with the run that
/// begins five minutes after this one, wherever they stand in the row.
pub async fn evaluate_due_slos_until(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<SloEvaluationSummary, String> {
    let started = Instant::now();
    let mut summary = SloEvaluationSummary::default();
    let due = due_slos(&deps.pool, now + Duration::seconds(SLO_DUE_AHEAD_SECONDS)).await?;
    let mut evaluations = stream::iter(due.into_iter().take_while(|_| !deadline.has_passed()))
        .map(|(project_id, slo_id)| async move {
            // A run lasts minutes: each SLO is measured up to its own turn.
            let turn = now + started.elapsed();
            let next = next_evaluation_at(now, turn);
            let outcome = evaluate_slo(deps, project_id, slo_id, turn, next).await;
            (project_id, slo_id, outcome)
        })
        .buffer_unordered(slo_evaluation_concurrency_from_env(&deps.env));
    while let Some((project_id, slo_id, outcome)) = evaluations.next().await {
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
                one_failed("SLOs", &err);
            }
        }
    }
    Ok(summary)
}

/// When an SLO is due again that had its turn at `turn`, in the run that began at `began`: with the
/// fifth run after the one of that minute. A run may last longer than the minute until the next.
fn next_evaluation_at(began: DateTime<Utc>, turn: DateTime<Utc>) -> DateTime<Utc> {
    let since_it_began = Duration::minutes((turn - began).num_minutes());
    began + since_it_began + Duration::minutes(SLO_EVALUATION_CADENCE_MINUTES)
}

/// The project and id of each enabled, unarchived SLO of an active project
/// (`ProjectService.getActiveProjectStatusQuery`) that is due at `now`, the longest overdue
/// first (`getDueSlos`).
async fn due_slos(pool: &PgPool, now: DateTime<Utc>) -> Result<Vec<(Uuid, Uuid)>, String> {
    let active_statuses: Vec<String> = ACTIVE_SUBSCRIPTION_STATUSES
        .iter()
        .map(|status| (*status).to_string())
        .collect();
    sqlx::query_as(
        r#"SELECT s."projectId", s."_id"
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
           ORDER BY s."nextEvaluationAt" ASC NULLS FIRST, s."_id" ASC"#,
    )
    .bind(now)
    .bind(&active_statuses)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to query due SLOs: {err}"))
}

struct LoadedSloRow {
    name: String,
    sli_type_raw: String,
    sli_type: SliType,
    target_percentage: f64,
    window_type: SloWindowType,
    window_days: Option<u32>,
    timezone: Option<String>,
    multi_mode: SloMultiMonitorMode,
    metric_cfg_val: Option<Value>,
    stored_status: String,
    at_risk_threshold: f64,
    prev_tier_id: Option<String>,
    prev_tier_name: Option<String>,
    stored_deployments_allowed: bool,
    prev_deployments_frozen_at: Option<DateTime<Utc>>,
    status_notification_sent_at: Option<DateTime<Utc>>,
    latency_threshold_ms: Option<f64>,
    request_filter: Option<String>,
    last_accumulated: Option<DateTime<Utc>>,
    first_accumulated: Option<DateTime<Utc>>,
    stored_fingerprint: Option<String>,
    /// The hours it is measured over; `None` around the clock.
    service_hours: Option<ServiceHours>,
}

async fn load_active_slo_row(
    pool: &PgPool,
    project_id: Uuid,
    slo_id: Uuid,
) -> Result<Option<LoadedSloRow>, String> {
    let row_opt = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "sliType",
                  "targetPercentage"::float8 AS "targetPercentage",
                  "windowType", "windowDays", "timezone", "multiMonitorMode",
                  "metricQueryConfig", "sloStatus", "atRiskThresholdPercentage",
                  "currentErrorBudgetPolicyTierId", "currentErrorBudgetPolicyTierName",
                  "deploymentsAllowed", "deploymentsFrozenAt", "statusChangeNotificationSentAt",
                  "latencyThresholdInMilliseconds"::float8 AS "latencyThresholdInMilliseconds",
                  "requestFilter", "lastAccumulatedBucketEndAt", "firstAccumulatedBucketStartAt",
                  "eventAccumulationFingerprint", "isEnabled", "isArchived",
                  "serviceHours", "serviceHoursTimezone", "serviceHoursHolidayCalendarId"
           FROM "ServiceLevelObjective"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Failed to load SLO {slo_id}: {err}"))?;

    let Some(row) = row_opt else {
        return Ok(None);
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
        return Ok(None);
    }

    let sli_type_raw: String = row
        .try_get::<Option<String>, _>("sliType")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Monitor Uptime".to_string());
    let window_type_raw: String = row
        .try_get("windowType")
        .unwrap_or_else(|_| "Rolling".to_string());
    let window_days_i32: Option<i32> = row.try_get("windowDays").unwrap_or(None);
    let multi_mode_raw: String = row
        .try_get("multiMonitorMode")
        .unwrap_or_else(|_| "Any Down".to_string());
    let service_hours = ServiceHours::of_row(pool, &row)
        .await
        .map_err(|err| format!("Failed to load the service hours of SLO {slo_id}: {err}"))?;

    Ok(Some(LoadedSloRow {
        name: row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default(),
        sli_type: parse_sli_type(&sli_type_raw),
        sli_type_raw,
        target_percentage: row
            .try_get::<Option<f64>, _>("targetPercentage")
            .ok()
            .flatten()
            .unwrap_or(0.0),
        window_type: parse_window_type(&window_type_raw),
        window_days: window_days_i32
            .and_then(|d| u32::try_from(d).ok())
            .filter(|d| *d > 0),
        timezone: row.try_get("timezone").unwrap_or(None),
        multi_mode: parse_multi_monitor_mode(&multi_mode_raw),
        metric_cfg_val: row.try_get("metricQueryConfig").unwrap_or(None),
        stored_status: row
            .try_get::<Option<String>, _>("sloStatus")
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| HEALTHY.to_string()),
        at_risk_threshold: row
            .try_get::<Option<i32>, _>("atRiskThresholdPercentage")
            .ok()
            .flatten()
            .map_or(DEFAULT_AT_RISK_THRESHOLD_PERCENTAGE, f64::from),
        prev_tier_id: row
            .try_get::<Option<Uuid>, _>("currentErrorBudgetPolicyTierId")
            .unwrap_or(None)
            .map(|u| u.to_string()),
        prev_tier_name: row
            .try_get("currentErrorBudgetPolicyTierName")
            .unwrap_or(None),
        stored_deployments_allowed: row
            .try_get::<Option<bool>, _>("deploymentsAllowed")
            .ok()
            .flatten()
            != Some(false),
        prev_deployments_frozen_at: row.try_get("deploymentsFrozenAt").unwrap_or(None),
        status_notification_sent_at: row
            .try_get("statusChangeNotificationSentAt")
            .unwrap_or(None),
        latency_threshold_ms: row
            .try_get::<Option<f64>, _>("latencyThresholdInMilliseconds")
            .unwrap_or(None)
            .filter(|v| v.is_finite() && *v >= 1.0)
            .map(js_round),
        request_filter: row.try_get("requestFilter").unwrap_or(None),
        last_accumulated: row.try_get("lastAccumulatedBucketEndAt").unwrap_or(None),
        first_accumulated: row.try_get("firstAccumulatedBucketStartAt").unwrap_or(None),
        stored_fingerprint: row.try_get("eventAccumulationFingerprint").unwrap_or(None),
        service_hours,
    }))
}

struct SloEvalTarget<'a> {
    deps: &'a ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    slo: &'a LoadedSloRow,
    /// The time that counts for it.
    service_time: &'a CountedTime,
    now: DateTime<Utc>,
}

impl SloEvalTarget<'_> {
    /// From when the burn rates of the SLO read, over windows that end at `windows_end`: from the
    /// start of the longest one of `rules`, and at least of that of the current burn rate.
    fn burn_rates_from(
        &self,
        rules: &[FullBurnRateRule],
        windows_end: DateTime<Utc>,
    ) -> DateTime<Utc> {
        rules
            .iter()
            .map(|rule| i64::from(rule.long_window_minutes))
            .chain([SLO_CURRENT_BURN_RATE_WINDOW_MINUTES])
            .map(Duration::minutes)
            .filter_map(|length| self.service_time.back_from(windows_end, length))
            .fold(windows_end, Ord::min)
    }
}

async fn measure_monitor_uptime_sli(
    target: &SloEvalTarget<'_>,
    rules: &[FullBurnRateRule],
    target_is_valid: bool,
    (window_start, window_end): (DateTime<Utc>, DateTime<Utc>),
    calendar_period: Option<(f64, f64)>,
    guard: &SloGuard<'_>,
    summary: &mut SloEvaluationSummary,
) -> Result<Option<MeasuredSli>, String> {
    let &SloEvalTarget {
        deps,
        project_id,
        slo_id,
        slo,
        service_time,
        now,
    } = target;
    // On a calendar month's first days the burn rates reach back past its start.
    let needed_from = window_start.min(target.burn_rates_from(rules, window_end));
    let mut m_ctx =
        load_monitor_uptime_context(&deps.pool, project_id, slo_id, (needed_from, now)).await?;
    let was_monitored = !m_ctx.timelines.is_empty();
    m_ctx.timelines = what_counts(m_ctx.timelines, service_time);
    let reason = if slo.sli_type_raw != "Monitor Uptime" {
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
        return Ok(None);
    }
    if m_ctx.monitors.iter().all(|m| m.is_paused) {
        guard
            .apply(
                PAUSED,
                "Every monitor attached to this SLO is archived or disabled - by hand, by a manual incident or by a maintenance event - so there is no live signal to measure.",
            )
            .await?;
        return Ok(None);
    }
    let res = compute_time_sli(TimeSliInput {
        monitor_ids: &m_ctx.monitor_ids,
        timelines: &m_ctx.timelines,
        downtime_status_ids: &m_ctx.downtime_status_ids,
        window_start,
        window_end,
        now,
        mode: slo.multi_mode,
    });
    if res.total_seconds <= 0.0 {
        // No time measured is no measurement, never a healthy 100%: Waiting while
        // nothing has checked the monitors yet, or only outside the SLO's service hours,
        // Misconfigured when they recorded no status in the window.
        let (status, reason) = if m_ctx.is_waiting_for_first_check() {
            (WAITING, "Nothing has checked the monitors attached to this SLO yet, so it has no time to measure. It is measured automatically from their first check.")
        } else if was_monitored && slo.service_hours.is_some() {
            (WAITING, NOT_IN_SERVICE_HOURS_YET)
        } else {
            summary.misconfigured += 1;
            (MISCONFIGURED, "The monitors attached to this SLO have not recorded any status in its window yet. It is measured automatically once they do.")
        };
        guard.apply(status, reason).await?;
        return Ok(None);
    }
    // A4-T3-19 (`EvaluateSlos.ts:703-706,806-813,1332-1350`): for Calendar Month monitor
    // uptime SLOs, the error budget denominator covers the full calendar month rather than
    // only elapsed seconds so far. In Monitor Seconds Average mode, monitored seconds are
    // summed across all measured monitors, so each measured monitor contributes its own
    // elapsed seconds plus the remaining seconds in the month (#21733).
    let budget_denominator_seconds = match (calendar_period, slo.multi_mode) {
        (Some((_, seconds_left)), SloMultiMonitorMode::MonitorSecondsAverage) => {
            res.total_seconds + seconds_left * (res.measured_monitors.max(1) as f64)
        }
        (Some((full_period_seconds, _)), SloMultiMonitorMode::AnyDown) => full_period_seconds,
        (None, _) => res.total_seconds,
    };
    let budget = compute_error_budget(
        Some(res.bad_seconds),
        Some(res.sli_percentage),
        budget_denominator_seconds,
        slo.target_percentage,
    )
    .map_err(|e| e.to_string())?;
    let earliest_data = m_ctx.earliest_data();
    Ok(Some(MeasuredSli {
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
        service_time: service_time.clone(),
        windows_end: window_end,
    }))
}

async fn measure_event_sli(
    target: &SloEvalTarget<'_>,
    rules: &[FullBurnRateRule],
    target_is_valid: bool,
    guard: &SloGuard<'_>,
    summary: &mut SloEvaluationSummary,
) -> Result<Option<MeasuredSli>, String> {
    let &SloEvalTarget {
        deps,
        project_id,
        slo_id,
        slo,
        service_time,
        now,
    } = target;
    let is_metric = slo.sli_type == SliType::Metric;
    let service_ids = load_slo_service_ids(&deps.pool, slo_id).await?;
    let metric_cfg: Option<SloMetricQueryConfig> = slo
        .metric_cfg_val
        .clone()
        .and_then(|v| serde_json::from_value::<SloMetricQueryConfig>(v).ok());
    // A request filter reads spans: a Metric SLO has none to read.
    let filter = if is_metric {
        Ok(Vec::new())
    } else {
        parse_slo_request_filter(slo.request_filter.as_deref())
    };
    let metric_error = if is_metric {
        metric_problem(metric_cfg.as_ref())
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
    } else if slo.sli_type == SliType::RequestLatency && slo.latency_threshold_ms.is_none() {
        Some("This SLO has no latency threshold, so no request can be measured as fast enough. Set the latency threshold in its settings.".to_string())
    } else if !target_is_valid {
        Some("This SLO's target is outside the valid range - it must be greater than 0 and below 100.".to_string())
    } else {
        None
    };
    if let Some(reason) = reason {
        summary.misconfigured += 1;
        guard.apply(MISCONFIGURED, &reason).await?;
        return Ok(None);
    }
    let filter = filter.unwrap_or_default();
    let counter = match metric_cfg.as_ref().filter(|_| is_metric) {
        Some(config) => EventCounter::Metric {
            service_ids: &service_ids,
            config,
        },
        None => EventCounter::Requests {
            service_ids: &service_ids,
            sli_type: slo.sli_type,
            latency_threshold_ms: slo.latency_threshold_ms,
            filter: &filter,
        },
    };
    // What the counts are counted for: another starts the counting again.
    let fingerprint = event_accumulation_fingerprint(
        &slo.sli_type_raw,
        &service_ids,
        slo.latency_threshold_ms,
        slo.request_filter.as_deref().filter(|_| !is_metric),
        slo.metric_cfg_val.as_ref().filter(|_| is_metric),
    );
    // Every window ends at the newest settled step, a few minutes behind now, so a step
    // is summed only once its events have arrived (`countedUntil`): a rolling window
    // reaches back from there, and a calendar month is the month that `counted_until`
    // closes (a hair before it, so during the first minutes of a new month before its
    // first settled step arrives, the evaluation keeps measuring the closing month
    // instead of producing an empty window that marks the SLO Misconfigured and closes
    // open burn rate alerts; #21734). Outside the SLO's service hours they end where the
    // last of them did.
    let settled_until = settled_request_step_end(now);
    let Some(counted_until) = service_time.counted_until(settled_until) else {
        guard.apply(WAITING, NOT_IN_SERVICE_HOURS_YET).await?;
        return Ok(None);
    };
    let (window_start, window_end) = match slo.window_type {
        SloWindowType::Rolling => rolling_compliance_window(slo.window_days, counted_until),
        SloWindowType::CalendarMonth => {
            let cw = calendar_month_window(
                slo.timezone.as_deref(),
                counted_until - Duration::milliseconds(1),
            )
            .map_err(|err| err.to_string())?;
            (cw.start_date, counted_until)
        }
    };
    // The oldest time this evaluation needs counts for: the window's start, or the
    // longest burn rate rule's lookback when that is older.
    let needed_from = window_start.min(target.burn_rates_from(rules, counted_until));
    let counted = match deps.clickhouse.as_ref() {
        Some(ch) => {
            let counted = measure_events(
                ch,
                &EventMeasurementInput {
                    project_id,
                    slo_id,
                    counter: &counter,
                    needed_from,
                    stored_first: slo.first_accumulated,
                    stored_last: slo.last_accumulated,
                    is_same_counting: slo.stored_fingerprint.as_deref()
                        == Some(fingerprint.as_str()),
                    now,
                },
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
    let read_from = counted.map_or(window_start, |counted| needed_from.max(counted.first));
    let mut buckets = if let Some(ch) = deps.clickhouse.as_ref() {
        load_slo_event_buckets_from_ch(ch, project_id, slo_id, read_from, settled_until).await?
    } else {
        Vec::new()
    };
    let has_events = buckets.iter().any(|bucket| bucket.total_count > 0);
    // The steps are counted around the clock, so other service hours need no other counts.
    buckets.retain(|bucket| service_time.holds(bucket.bucket_start));
    let ev_res = compute_event_sli(&buckets, window_start, window_end, None);
    if ev_res.total_count == 0 && has_events && slo.service_hours.is_some() {
        guard.apply(WAITING, NOT_IN_SERVICE_HOURS_YET).await?;
        return Ok(None);
    }
    if ev_res.total_count == 0 {
        summary.misconfigured += 1;
        let uncounted = match (deps.clickhouse.as_ref(), metric_cfg.as_ref()) {
            (Some(ch), Some(config)) if is_metric && slo.stored_status != MISCONFIGURED => {
                metric_uncounted_reason(ch, project_id, &service_ids, config, (window_start, now))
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
        return Ok(None);
    }
    let good_f = ev_res.good_count as f64;
    let total_f = ev_res.total_count as f64;
    let sli_pct = ev_res.sli_percentage.unwrap_or(100.0);
    let bad = (total_f - good_f).max(0.0);
    let budget = compute_error_budget(
        Some(bad),
        ev_res.sli_percentage,
        total_f,
        slo.target_percentage,
    )
    .map_err(|e| e.to_string())?;
    let earliest_data = counted
        .map(|counted| counted.first)
        .or_else(|| buckets.iter().map(|b| b.bucket_start).min());
    Ok(Some(MeasuredSli {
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
        service_time: service_time.clone(),
        windows_end: counted_until,
    }))
}

struct EvaluatedSloOutcome<'a> {
    new_status: &'static str,
    status_changed: bool,
    should_notify_owners: bool,
    active_tier_id_opt: Option<String>,
    active_tier_name_opt: Option<String>,
    tier_changed: bool,
    deployments_allowed: bool,
    deployments_frozen_at: Option<DateTime<Utc>>,
    gate_transition: Option<DeploymentGateTransition>,
    budget_remaining_seconds: f64,
    request_budget: Option<SloFeedRequestBudget>,
    all_tiers: &'a [FullPolicyTier],
}

async fn persist_and_notify_slo_evaluation(
    target: &SloEvalTarget<'_>,
    measurement: &MeasuredSli,
    outcome: &EvaluatedSloOutcome<'_>,
    metric_subject: &SloMetricSubject<'_>,
    dashboard_url: &DashboardUrl,
    slo_link: &MarkdownText,
) -> Result<(), String> {
    let &SloEvalTarget {
        deps,
        project_id,
        slo_id,
        slo,
        now,
        ..
    } = target;
    let active_tier_uuid = outcome
        .active_tier_id_opt
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok());
    // The seconds stand in columns of whole numbers, as the events that were counted do.
    let whole = |number: Option<f64>| json!(number.map(|v| v.round() as i64));
    let mut state = vec![
        ("currentSliPercentage", json!(measurement.sli_percentage)),
        (
            "errorBudgetRemainingPercentage",
            json!(measurement.budget_remaining_pct),
        ),
        (
            "errorBudgetTotalSeconds",
            whole(measurement.budget_total_seconds),
        ),
        (
            "errorBudgetRemainingSeconds",
            whole(measurement.budget_remaining_seconds),
        ),
        ("goodEventCount", whole(measurement.good_events)),
        ("totalEventCount", whole(measurement.total_events)),
        (
            "errorBudgetTotalEvents",
            json!(measurement.budget_total_events),
        ),
        (
            "errorBudgetRemainingEvents",
            json!(measurement.budget_remaining_events),
        ),
        ("currentBurnRate", json!(measurement.burn_rate)),
        ("sloStatus", json!(outcome.new_status)),
        ("currentErrorBudgetPolicyTierId", json!(active_tier_uuid)),
        (
            "currentErrorBudgetPolicyTierName",
            json!(outcome.active_tier_name_opt),
        ),
        ("deploymentsAllowed", json!(outcome.deployments_allowed)),
        (
            "deploymentsFrozenAt",
            json!(outcome.deployments_frozen_at.map(iso)),
        ),
    ];
    if outcome.tier_changed || active_tier_uuid.is_none() {
        let entered_at = active_tier_uuid.map(|_| iso(now));
        state.push(("currentErrorBudgetPolicyTierEnteredAt", json!(entered_at)));
    }
    let status_measurement = SloFeedStatusMeasurement {
        sli_percentage: measurement.sli_percentage,
        target_percentage: slo.target_percentage,
        error_budget_remaining_percentage: measurement.budget_remaining_pct,
        error_budget_remaining_seconds: outcome.budget_remaining_seconds,
        request_budget: outcome.request_budget.clone(),
        current_burn_rate: measurement.burn_rate,
        current_burn_rate_window_in_minutes: SLO_CURRENT_BURN_RATE_WINDOW_MINUTES as f64,
        at_risk_threshold_percentage: slo.at_risk_threshold,
    };
    let mut status_message = slo_status_message(
        deps,
        project_id,
        slo_id,
        Some(slo.stored_status.as_str()),
        outcome.new_status,
        now,
        |from| {
            slo_feed_chat_markdown(&status_changed_feed_parts(
                slo_link,
                from,
                outcome.new_status,
                Some(&status_measurement),
                None,
            ))
        },
    )
    .await;

    // What people are to be told of the status is owed with it, so that none of it is lost: the
    // channels, and the owners on a move into At Risk or Budget Exhausted.
    let mut owed: Vec<Arc<dyn WritesWithRecord>> = Vec::new();
    if outcome.status_changed {
        if let Some(message) = status_message.take() {
            owed.push(Arc::new(message));
        }
    }
    if outcome.should_notify_owners {
        let notice = SloStatusChangeNotice {
            project_id,
            slo_id,
            slo_name: slo.name.clone(),
            new_status: outcome.new_status.to_string(),
            sli_percentage: measurement.sli_percentage,
            target_percentage: slo.target_percentage,
            error_budget_remaining_percentage: measurement.budget_remaining_pct,
            error_budget_remaining_seconds: outcome.budget_remaining_seconds,
            request_budget: outcome.request_budget.clone(),
            slo_view_link: crate::slo_feed::slo_link(dashboard_url, project_id, slo_id),
        };
        owed.push(Arc::new(notice.owed_at(now)));
    }
    // The workflows that wait for the status, and the pages open on the SLO, hear of what this
    // write changes. The evaluation's other writes are bookkeeping, and nobody is told of them.
    (deps.service)
        .write_columns_with("ServiceLevelObjective", slo_id, state, owed)
        .await
        .map_err(|err| format!("Failed to update ServiceLevelObjective {slo_id}: {err}"))?;

    // 6. What changed, after the write that committed it: the StatusChanged item, the policy's
    //    change on the feed and in the channels, and a status that was held back for the
    //    channels.
    if outcome.status_changed {
        let parts = status_changed_feed_parts(
            slo_link,
            Some(slo.stored_status.as_str()),
            outcome.new_status,
            Some(&status_measurement),
            None,
        );
        let (feed_info, more) = to_slo_feed_markdown(&parts);
        post_slo_feed_item(
            &deps.service,
            SloFeedItemInput {
                project_id,
                slo_id,
                event_type: STATUS_CHANGED,
                display_color: slo_status_color(outcome.new_status),
                feed_info_in_markdown: feed_info,
                more_information_in_markdown: more,
                posted_at: now,
            },
        )
        .await;
    }
    let policy = PolicyChange {
        tier_changed: outcome.tier_changed,
        previous_tier_name: slo.prev_tier_name.as_deref(),
        previous_tier: outcome
            .all_tiers
            .iter()
            .find(|t| slo.prev_tier_id.as_deref() == Some(t.record.id.as_str())),
        new_tier: outcome
            .active_tier_id_opt
            .as_deref()
            .and_then(|id| outcome.all_tiers.iter().find(|t| t.record.id == id)),
        gate_transition: outcome.gate_transition,
        deployments_allowed: outcome.deployments_allowed,
        budget_remaining_pct: measurement.budget_remaining_pct,
        budget_remaining_seconds: outcome.budget_remaining_seconds,
        request_budget: outcome.request_budget.as_ref(),
    };
    post_policy_change(deps, project_id, slo_id, slo_link, &policy, now).await;
    if let Some(message) = status_message {
        // The next evaluation finds it still to be said.
        if let Err(err) = message.write_down(&deps.pool).await {
            tracing::error!(
                slo_id = %slo_id,
                project_id = %project_id,
                "Slo:EvaluateSlos - Could not have the status of SLO {slo_id} posted: {err}"
            );
            one_failed("SLOs", &err);
        }
    }

    // 7. History snapshot and `oneuptime.slo.*` metrics (non-fatal on ClickHouse failure).
    write_slo_history_snapshot(deps, project_id, slo_id, measurement, now).await;
    let values = SloMetricValues {
        sli_percent: Some(measurement.sli_percentage),
        target_percent: Some(slo.target_percentage),
        error_budget_remaining_percent: Some(measurement.budget_remaining_pct),
        error_budget_remaining_seconds: measurement.budget_remaining_seconds,
        burn_rate: Some(measurement.burn_rate),
        status: status_metric_value(outcome.new_status),
    };
    if let Err(err) = save_slo_metrics(deps, metric_subject, &values).await {
        tracing::error!(
            slo_id = %slo_id,
            project_id = %project_id,
            "Slo:EvaluateSlos - Error writing SLO metrics for SLO {slo_id}: {err}"
        );
        one_failed("SLOs", &err);
    }
    Ok(())
}

async fn evaluate_slo_rules_and_tiers(
    target: &SloEvalTarget<'_>,
    is_event_sli: bool,
    measurement: &MeasuredSli,
    outcome: &EvaluatedSloOutcome<'_>,
    rules: &[FullBurnRateRule],
    dashboard_url: &DashboardUrl,
    summary: &mut SloEvaluationSummary,
) {
    let &SloEvalTarget {
        deps,
        project_id,
        slo_id,
        slo,
        now,
        ..
    } = target;
    let current_tier = outcome
        .active_tier_id_opt
        .as_deref()
        .and_then(|id| outcome.all_tiers.iter().find(|t| t.record.id == id));
    let record_ctx = RecordContext {
        deps,
        project_id,
        slo_id,
        measures_monitors: !is_event_sli,
        slo_name: &slo.name,
        dashboard_url,
        template: SloTemplateContext {
            slo_id: slo_id.to_string(),
            slo_name: &slo.name,
            slo_link: crate::slo_feed::slo_link(dashboard_url, project_id, slo_id),
            slo_status: outcome.new_status,
            target_percentage: slo.target_percentage,
            current_sli_percentage: measurement.sli_percentage,
            error_budget_remaining_percentage: measurement.budget_remaining_pct,
            error_budget_remaining_seconds: outcome.budget_remaining_seconds,
            request_budget: outcome.request_budget.as_ref(),
            is_calendar_month: slo.window_type == SloWindowType::CalendarMonth,
            window_days: slo.window_days,
            timezone: slo.timezone.as_deref(),
            service_hours_timezone: slo.service_hours.as_ref().map(ServiceHours::timezone),
            policy_tier: current_tier.map(template_policy_tier),
        },
        now,
    };
    for rule in rules {
        match evaluate_burn_rate_rule(
            &record_ctx,
            rule,
            slo.sli_type,
            measurement,
            slo.multi_mode,
            slo.target_percentage,
        )
        .await
        {
            Ok(actions) => summary.burn_rate_actions += actions,
            Err(err) => {
                tracing::error!(
                    slo_id = %slo_id,
                    project_id = %project_id,
                    "Slo:EvaluateSlos - Error evaluating burn rate rule {} for SLO {slo_id}: {err}",
                    rule.id
                );
                one_failed("burn rate rules", &err);
            }
        }
    }
    // The tiers the SLO is not in first, so a superseded record closes before the new
    // tier's opens.
    let mut ordered: Vec<&FullPolicyTier> = outcome
        .all_tiers
        .iter()
        .filter(|t| {
            t.is_enabled && Some(t.record.id.as_str()) != outcome.active_tier_id_opt.as_deref()
        })
        .collect();
    ordered.extend(current_tier);
    for tier in ordered {
        match evaluate_policy_tier_outputs(&record_ctx, tier, current_tier).await {
            Ok(actions) => summary.policy_tier_actions += actions,
            Err(err) => {
                tracing::error!(
                    slo_id = %slo_id,
                    project_id = %project_id,
                    "Slo:EvaluateSlos - Error evaluating error budget policy tier {} for SLO {slo_id}: {err}",
                    tier.id_uuid
                );
                one_failed("error budget policies", &err);
            }
        }
    }
}

/// Evaluates one specific SLO by `(project_id, slo_id)` at instant `now`. It is due again five
/// minutes later.
#[cfg(any(test, feature = "testkit"))]
pub async fn evaluate_single_slo(
    deps: &ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    now: DateTime<Utc>,
) -> Result<SloEvaluationSummary, String> {
    evaluate_slo(deps, project_id, slo_id, now, next_evaluation_at(now, now)).await
}

/// Evaluates an SLO at instant `now`, as Node's `evaluateSlo` does: the cadence stamp first - it is
/// due again at `next` - then the measurement - or a guard that stops it (Misconfigured, Paused,
/// Waiting) and says why - then everything an evaluation does with what it measured.
async fn evaluate_slo(
    deps: &ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    now: DateTime<Utc>,
    next: DateTime<Utc>,
) -> Result<SloEvaluationSummary, String> {
    let mut summary = SloEvaluationSummary::default();
    let Some(slo) = load_active_slo_row(&deps.pool, project_id, slo_id).await? else {
        return Ok(summary);
    };

    // The cadence first: an evaluation that fails below is not retried every tick.
    stamp_cadence(&deps.pool, slo_id, now, next).await?;
    // The enabled burn rate rules: an SLO is measured back to their longest lookback.
    let rules = load_enabled_burn_rate_rules(&deps.pool, slo_id).await?;

    // The SLO's labels, stamped as `oneuptime.label.*` on its metrics.
    let label_names = load_slo_label_names(&deps.pool, slo_id).await?;
    let metric_subject = SloMetricSubject {
        project_id,
        slo_id,
        slo_name: Some(slo.name.as_str()),
        label_names: &label_names,
    };
    let dashboard_url = DashboardUrl::from_env(&deps.env);
    let slo_link = slo_markdown_link(&dashboard_url, project_id, slo_id, &slo.name);
    let guard = SloGuard {
        deps,
        project_id,
        slo_id,
        stored_status: &slo.stored_status,
        metric_subject: &metric_subject,
        target_percentage: slo.target_percentage,
        slo_markdown_link: &slo_link,
        now,
    };
    let target_is_valid = slo.target_percentage > 0.0 && slo.target_percentage < 100.0;

    // The time that counts. Outside its service hours the SLO's clock stands still: its windows
    // end where the last of them did, and go on with the next.
    let service_time = CountedTime::in_period(
        slo.service_hours.as_ref(),
        (
            now - Duration::days(SERVICE_HOURS_BACK_DAYS),
            now + Duration::days(SERVICE_HOURS_AHEAD_DAYS),
        ),
    );
    let Some(windows_end) = service_time.counted_until(now) else {
        guard.apply(WAITING, NOT_IN_SERVICE_HOURS_YET).await?;
        return Ok(summary);
    };

    // 1. Compute compliance window honoring Calendar Month + timezone vs Rolling days
    let (window_start, window_end, calendar_period) = match slo.window_type {
        SloWindowType::CalendarMonth => match calendar_month_window(
            slo.timezone.as_deref(),
            // A month begins with its first service hour: until then the last one is measured.
            if service_time.is_around_the_clock() {
                now
            } else {
                windows_end - Duration::milliseconds(1)
            },
        ) {
            Ok(cw) => {
                let clipped_end = cw.end_date.min(windows_end);
                let seconds_of = |period: Period| {
                    service_time.of(period).num_milliseconds().max(0) as f64 / 1000.0
                };
                (
                    cw.start_date,
                    clipped_end,
                    Some((
                        seconds_of((cw.start_date, cw.end_date)),
                        seconds_of((clipped_end, cw.end_date)),
                    )),
                )
            }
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
        SloWindowType::Rolling => {
            let (s, e) = rolling_compliance_window(slo.window_days, windows_end);
            (s, e, None)
        }
    };

    // 2. Measure SLI over the compliance window, or stop at a guard that says why not.
    let is_event_sli = matches!(
        slo.sli_type_raw.as_str(),
        "Request Success" | "Request Latency" | "Metric"
    );
    let eval_target = SloEvalTarget {
        deps,
        project_id,
        slo_id,
        slo: &slo,
        service_time: &service_time,
        now,
    };
    let maybe_measurement = if !is_event_sli {
        measure_monitor_uptime_sli(
            &eval_target,
            &rules,
            target_is_valid,
            (window_start, window_end),
            calendar_period,
            &guard,
            &mut summary,
        )
        .await?
    } else {
        measure_event_sli(&eval_target, &rules, target_is_valid, &guard, &mut summary).await?
    };
    let Some(mut measurement) = maybe_measurement else {
        return Ok(summary);
    };

    measurement.burn_rate = match measurement.last(SLO_CURRENT_BURN_RATE_WINDOW_MINUTES) {
        Some(window) => {
            measure_subwindow_burn_rate(
                slo.sli_type,
                &measurement,
                slo.multi_mode,
                slo.target_percentage,
                window,
            )?
            .0
        }
        None => 0.0,
    };

    let request_budget = is_event_sli.then(|| SloFeedRequestBudget {
        sli_type: slo.sli_type_raw.clone(),
        remaining_events: measurement.budget_remaining_events.unwrap_or(0.0),
    });
    let budget_remaining_seconds = measurement.budget_remaining_seconds.unwrap_or(0.0);

    // 3. The status, with hysteresis.
    let hysteresis_input = if is_unmeasured_status(&slo.stored_status) {
        SloStatus::Healthy
    } else {
        parse_slo_status(Some(slo.stored_status.as_str()))
    };
    let new_status = slo_status_str(compute_slo_status(
        measurement.budget_remaining_pct,
        hysteresis_input,
        slo.at_risk_threshold,
    ));
    let status_changed = new_status != slo.stored_status;
    let is_escalation_to_exhausted =
        new_status == BUDGET_EXHAUSTED && slo.stored_status != BUDGET_EXHAUSTED;
    let is_notification_rate_limit_cleared = slo
        .status_notification_sent_at
        .is_none_or(|at| (now - at).num_minutes() >= STATUS_NOTIFICATION_MIN_INTERVAL_MINUTES);
    let should_notify_owners = status_changed
        && (new_status == AT_RISK || new_status == BUDGET_EXHAUSTED)
        && (is_escalation_to_exhausted || is_notification_rate_limit_cleared);

    // 4. Error budget policy tier and deployment gate.
    let all_tiers = load_policy_tiers(&deps.pool, slo_id).await?;
    let tier_records: Vec<SloErrorBudgetPolicyTierRecord> = all_tiers
        .iter()
        .filter(|t| t.is_enabled)
        .map(|t| t.record.clone())
        .collect();
    let active_tier = compute_slo_policy_tier(
        measurement.budget_remaining_pct,
        &tier_records,
        slo.prev_tier_id.as_deref(),
    );
    let active_tier_id_opt = active_tier.map(|t| t.id.clone());
    let active_tier_name_opt = active_tier.map(|t| t.name.clone());
    let tier_changed = active_tier_id_opt != slo.prev_tier_id;
    let deploy_gate = evaluate_deploy_gate(
        active_tier,
        if slo.stored_deployments_allowed {
            None
        } else {
            slo.prev_deployments_frozen_at
        },
        now,
    );
    let gate_transition = match (
        slo.stored_deployments_allowed,
        deploy_gate.deployments_allowed,
    ) {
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

    let outcome = EvaluatedSloOutcome {
        new_status,
        status_changed,
        should_notify_owners,
        active_tier_id_opt,
        active_tier_name_opt,
        tier_changed,
        deployments_allowed: deploy_gate.deployments_allowed,
        deployments_frozen_at: deploy_gate.deployments_frozen_at,
        gate_transition,
        budget_remaining_seconds,
        request_budget,
        all_tiers: &all_tiers,
    };

    persist_and_notify_slo_evaluation(
        &eval_target,
        &measurement,
        &outcome,
        &metric_subject,
        &dashboard_url,
        &slo_link,
    )
    .await?;

    evaluate_slo_rules_and_tiers(
        &eval_target,
        is_event_sli,
        &measurement,
        &outcome,
        &rules,
        &dashboard_url,
        &mut summary,
    )
    .await;

    Ok(summary)
}

// ============================================================================
// Worker Executor
// ============================================================================

/// `DomainJobExecutor` for `Slo:EvaluateSlos`.
#[derive(Debug)]
pub struct SloEvaluateExecutor {
    pub(super) deps: ExecutorDeps,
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
    use crate::state::MonitorTimelineEntry;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_domain_incidents::hooks::{
        register_model_hooks as register_record_hooks, IncidentsHookDeps,
    };
    use ou_jobs::PgJobQueue;
    use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
    use ou_workers::execution::JobDeadline;
    use std::sync::Arc;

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

    #[test]
    fn an_slo_is_due_with_the_fifth_run_after_the_minute_of_its_turn() {
        let began = Utc::now();
        for (seconds, minutes) in [(0, 5), (1, 5), (59, 5), (60, 6), (150, 7)] {
            assert_eq!(
                next_evaluation_at(began, began + Duration::seconds(seconds)),
                began + Duration::minutes(minutes),
                "{seconds} seconds after the run began"
            );
        }
    }

    #[test]
    fn parse_helpers_and_monitor_context_cover_all_variants() {
        assert_eq!(parse_sli_type("Monitor Uptime"), SliType::MonitorUptime);
        assert_eq!(parse_sli_type("Request Success"), SliType::RequestSuccess);
        assert_eq!(parse_sli_type("Request Latency"), SliType::RequestLatency);
        assert_eq!(parse_sli_type("Metric"), SliType::Metric);
        assert_eq!(parse_sli_type("Other"), SliType::MonitorUptime);

        assert_eq!(
            parse_window_type("Calendar Month"),
            SloWindowType::CalendarMonth
        );
        assert_eq!(parse_window_type("Rolling"), SloWindowType::Rolling);
        assert_eq!(
            parse_multi_monitor_mode("Monitor Seconds Average"),
            SloMultiMonitorMode::MonitorSecondsAverage
        );
        assert_eq!(
            parse_multi_monitor_mode("AnyDown"),
            SloMultiMonitorMode::AnyDown
        );

        for (raw, expected) in [
            (Some("Healthy"), SloStatus::Healthy),
            (Some("At Risk"), SloStatus::AtRisk),
            (Some("Budget Exhausted"), SloStatus::BudgetExhausted),
            (Some("Misconfigured"), SloStatus::Misconfigured),
            (Some("Paused"), SloStatus::Paused),
            (Some("Unknown"), SloStatus::Healthy),
            (None, SloStatus::Healthy),
        ] {
            let parsed = parse_slo_status(raw);
            assert_eq!(parsed, expected);
            assert!(!slo_status_str(parsed).is_empty());
        }

        // metric_fingerprint_parts edge cases: non-object, Counter, bool goodAtOrUnder
        assert!(metric_fingerprint_parts(&json!("not-an-obj")).is_none());
        let counter_fp = metric_fingerprint_parts(&json!({
            "metricName": "req_total",
            "kind": "Counter",
            "goodFilter": "@status:200",
            "filter": "@env:prod"
        }));
        assert!(counter_fp
            .as_deref()
            .is_some_and(|s| s.contains("Counter") && s.contains("@status:200")));
        let bool_hist = metric_fingerprint_parts(&json!({
            "metricName": "dur",
            "kind": "Histogram",
            "goodAtOrUnder": true
        }));
        assert!(bool_hist
            .as_deref()
            .is_some_and(|s| s.contains("\"goodAtOrUnder\":1")));

        // MonitorUptimeContext helpers
        let t1 = Utc::now() - Duration::hours(2);
        let ctx_waiting = MonitorUptimeContext {
            attached_monitor_count: 1,
            monitor_ids: vec!["m1".to_string()],
            monitors: vec![SloMonitorFacts {
                is_paused: false,
                is_never_measured: true,
            }],
            downtime_status_ids: Vec::new(),
            timelines: vec![MonitorTimelineEntry {
                monitor_id: "m1".to_string(),
                status_id: "s1".to_string(),
                starts_at: t1,
                ends_at: None,
                is_monitoring_off: false,
            }],
        };
        assert!(ctx_waiting.is_waiting_for_first_check());
        assert_eq!(ctx_waiting.earliest_data(), Some(t1));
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

    #[tokio::test]
    async fn live_pg_and_ch_evaluate_due_slos_covers_guards_rules_tiers_and_event_slis(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let ch_bundle = ou_db_ch::testing::fresh_clickhouse_tables(&[
            "SloHistory",
            "SpanItemV3",
            "MetricItemV3",
        ])
        .await?;

        let now = Utc::now();
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let mut hooks = PgHookRegistry::new();
        register_base_model_hooks(
            &mut hooks,
            &ModelHookDeps::default().with_postgres(pool.clone()),
        )?;
        register_record_hooks(
            &mut hooks,
            &IncidentsHookDeps::default()
                .with_postgres(pool.clone())
                .with_encryption_secret("slo-eval-test-secret"),
        )?;
        let pg_svc = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: "slo-eval-test-secret".to_string(),
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        let mut deps =
            ExecutorDeps::new(pool.clone(), pg_svc, Arc::new(LocalCacheBackend::new(64)));
        if let Some((_, ref ch_client)) = ch_bundle {
            deps.clickhouse = Some(ch_client.clone());
        }

        // Expired deadline returns empty summary immediately.
        let expired = JobDeadline::new(Some(now - Duration::seconds(1)));
        let skipped = evaluate_due_slos_until(&deps, now, &expired)
            .await
            .map_err(|e| format!("expired deadline: {e}"))?;
        assert_eq!(skipped.evaluated, 0);

        let project_id = Uuid::new_v4();
        let svc_id = Uuid::new_v4();
        let mon_paused_id = Uuid::new_v4();
        let mon_wait_id = Uuid::new_v4();
        let mon_notl_id = Uuid::new_v4();
        let mon_live_id = Uuid::new_v4();
        let status_up = Uuid::new_v4();
        let status_down = Uuid::new_v4();
        let alert_state_created = Uuid::new_v4();
        let alert_state_resolved = Uuid::new_v4();
        let alert_sev = Uuid::new_v4();
        let inc_state_created = Uuid::new_v4();
        let inc_state_resolved = Uuid::new_v4();
        let inc_sev = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'SLO Eval Project', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("slo-eval-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Checkout API', $3, NOW(), NOW())"#,
        )
        .bind(svc_id)
        .bind(project_id)
        .bind(format!("svc-{}", svc_id.simple()))
        .execute(&pool)
        .await?;

        for (sid, name, is_op, prio) in [
            (status_up, "Operational", true, 1),
            (status_down, "Offline", false, 2),
        ] {
            sqlx::query(
                r#"INSERT INTO "MonitorStatus"
                     ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, '#00ff00', $5, $6, NOW(), NOW())"#,
            )
            .bind(sid)
            .bind(project_id)
            .bind(name)
            .bind(format!("ms-{}", sid.simple()))
            .bind(prio)
            .bind(is_op)
            .execute(&pool)
            .await?;
        }

        for (sid, name, order, created, resolved) in [
            (alert_state_created, "Triggered", 1, true, false),
            (alert_state_resolved, "Resolved", 2, false, true),
        ] {
            sqlx::query(
                r#"INSERT INTO "AlertState"
                     ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, $6, NOW(), NOW())"#,
            )
            .bind(sid)
            .bind(project_id)
            .bind(name)
            .bind(order)
            .bind(created)
            .bind(resolved)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "AlertSeverity"
                 ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1, NOW(), NOW())"#,
        )
        .bind(alert_sev)
        .bind(project_id)
        .bind(format!("asev-{}", alert_sev.simple()))
        .execute(&pool)
        .await?;

        for (sid, name, order, created, resolved) in [
            (inc_state_created, "Identified", 1, true, false),
            (inc_state_resolved, "Resolved", 2, false, true),
        ] {
            sqlx::query(
                r#"INSERT INTO "IncidentState"
                     ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, $6, $7, NOW(), NOW())"#,
            )
            .bind(sid)
            .bind(project_id)
            .bind(name)
            .bind(format!("is-{}", sid.simple()))
            .bind(order)
            .bind(created)
            .bind(resolved)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity"
                 ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'SEV1', $3, '#ff0000', 1, NOW(), NOW())"#,
        )
        .bind(inc_sev)
        .bind(project_id)
        .bind(format!("isev-{}", inc_sev.simple()))
        .execute(&pool)
        .await?;

        // 4 monitors: paused, never-measured (waiting), measured-but-no-timeline, live-measured
        for (mid, name, disabled, mon_type, first_check) in [
            (
                mon_paused_id,
                "Paused Mon",
                true,
                "Website",
                Some(now - Duration::hours(6)),
            ),
            (mon_wait_id, "Waiting Mon", false, "Website", None),
            (
                mon_notl_id,
                "NoTL Mon",
                false,
                "Website",
                Some(now - Duration::hours(6)),
            ),
            (
                mon_live_id,
                "Live Mon",
                false,
                "Website",
                Some(now - Duration::hours(6)),
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "Monitor"
                     ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
                      "disableActiveMonitoring", "firstMeasuredAt", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, NOW(), NOW())"#,
            )
            .bind(mid)
            .bind(project_id)
            .bind(name)
            .bind(format!("mon-{}", mid.simple()))
            .bind(mon_type)
            .bind(status_up)
            .bind(disabled)
            .bind(first_check)
            .execute(&pool)
            .await?;
        }

        // Timeline on mon_live_id: 3h operational, then 3h offline -> heavy budget burn!
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline"
                 ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, NOW(), NOW()),
                      ($7, 1, $2, $3, $8, $6, NULL, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mon_live_id)
        .bind(status_up)
        .bind(now - Duration::hours(6))
        .bind(now - Duration::hours(3))
        .bind(Uuid::new_v4())
        .bind(status_down)
        .execute(&pool)
        .await?;

        // Seed SLO rows covering guard branches + live monitor uptime + event SLIs
        let slo_unknown = Uuid::new_v4();
        let slo_nomon = Uuid::new_v4();
        let slo_bad_target = Uuid::new_v4();
        let slo_paused = Uuid::new_v4();
        let slo_waiting = Uuid::new_v4();
        let slo_notl = Uuid::new_v4();
        let slo_bad_tz = Uuid::new_v4();
        let slo_req_nosvc = Uuid::new_v4();
        let slo_req_badfilter = Uuid::new_v4();
        let slo_lat_nothresh = Uuid::new_v4();
        let slo_metric_nocfg = Uuid::new_v4();
        let slo_metric_badcfg = Uuid::new_v4();
        let slo_req_empty = Uuid::new_v4();
        let slo_metric_empty = Uuid::new_v4();
        let slo_live_mon = Uuid::new_v4();

        let seed_slo = |id: Uuid,
                        name: &'static str,
                        sli_type: &'static str,
                        target: f64,
                        wtype: &'static str,
                        tz: Option<&'static str>,
                        req_filter: Option<&'static str>,
                        lat_ms: Option<f64>,
                        metric_cfg: Option<Value>| {
            let pool = pool.clone();
            async move {
                sqlx::query(
                    r#"INSERT INTO "ServiceLevelObjective"
                         ("_id", "version", "projectId", "name", "slug", "sliType", "targetPercentage",
                          "windowType", "windowDays", "timezone", "requestFilter",
                          "latencyThresholdInMilliseconds", "metricQueryConfig",
                          "multiMonitorMode", "sloStatus", "isEnabled", "isArchived",
                          "atRiskThresholdPercentage", "deploymentsAllowed", "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 7, $8, $9, $10, $11, 'AnyDown', 'Healthy',
                               true, false, 25.0, true, NOW(), NOW())"#,
                )
                .bind(id)
                .bind(project_id)
                .bind(name)
                .bind(format!("slo-{}", id.simple()))
                .bind(sli_type)
                .bind(target)
                .bind(wtype)
                .bind(tz)
                .bind(req_filter)
                .bind(lat_ms)
                .bind(metric_cfg)
                .execute(&pool)
                .await
            }
        };

        seed_slo(
            slo_unknown,
            "Unknown",
            "UnknownSli",
            99.0,
            "Rolling",
            None,
            None,
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_nomon,
            "NoMon",
            "Monitor Uptime",
            99.0,
            "Rolling",
            None,
            None,
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_bad_target,
            "BadTarget",
            "Monitor Uptime",
            100.0,
            "Rolling",
            None,
            None,
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_paused,
            "PausedSlo",
            "Monitor Uptime",
            99.0,
            "Rolling",
            None,
            None,
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_waiting,
            "WaitingSlo",
            "Monitor Uptime",
            99.0,
            "Rolling",
            None,
            None,
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_notl,
            "NoTlSlo",
            "Monitor Uptime",
            99.0,
            "Rolling",
            None,
            None,
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_bad_tz,
            "BadTz",
            "Monitor Uptime",
            99.0,
            "Calendar Month",
            Some("Mars/Olympus"),
            None,
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_req_nosvc,
            "ReqNoSvc",
            "Request Success",
            99.0,
            "Rolling",
            None,
            None,
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_req_badfilter,
            "ReqBadFilter",
            "Request Success",
            99.0,
            "Rolling",
            None,
            Some("@bad:::\"unterminated"),
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_lat_nothresh,
            "LatNoThresh",
            "Request Latency",
            99.0,
            "Rolling",
            None,
            None,
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_metric_nocfg,
            "MetricNoCfg",
            "Metric",
            99.0,
            "Rolling",
            None,
            None,
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_metric_badcfg,
            "MetricBadCfg",
            "Metric",
            99.0,
            "Rolling",
            None,
            None,
            None,
            Some(json!({ "kind": "Counter", "metricName": "", "goodFilter": "" })),
        )
        .await?;
        seed_slo(
            slo_req_empty,
            "ReqEmpty",
            "Request Success",
            99.0,
            "Rolling",
            None,
            None,
            None,
            None,
        )
        .await?;
        seed_slo(
            slo_metric_empty,
            "MetricEmpty",
            "Metric",
            99.0,
            "Rolling",
            None,
            None,
            None,
            Some(json!({ "kind": "Counter", "metricName": "http.reqs", "goodFilter": "@status:200" })),
        )
        .await?;
        seed_slo(
            slo_live_mon,
            "LiveMonSlo",
            "Monitor Uptime",
            99.9,
            "Rolling",
            None,
            None,
            None,
            None,
        )
        .await?;

        // Attach monitors & services
        for (slo, mon) in [
            (slo_bad_target, mon_live_id),
            (slo_paused, mon_paused_id),
            (slo_waiting, mon_wait_id),
            (slo_notl, mon_notl_id),
            (slo_live_mon, mon_live_id),
        ] {
            sqlx::query(
                r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
                   VALUES ($1, $2)"#,
            )
            .bind(slo)
            .bind(mon)
            .execute(&pool)
            .await?;
        }
        for slo in [
            slo_req_badfilter,
            slo_lat_nothresh,
            slo_metric_nocfg,
            slo_metric_badcfg,
            slo_req_empty,
            slo_metric_empty,
        ] {
            sqlx::query(
                r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
                   VALUES ($1, $2)"#,
            )
            .bind(slo)
            .bind(svc_id)
            .execute(&pool)
            .await?;
        }

        // Attach 2 burn rate rules (1 invalid threshold, 1 firing threshold) + 2 policy tiers on slo_live_mon
        let rule_invalid = Uuid::new_v4();
        let rule_fire = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveBurnRateRule"
                 ("_id", "version", "projectId", "serviceLevelObjectiveId", "name", "burnRateThreshold",
                  "longWindowInMinutes", "shortWindowInMinutes", "isEnabled",
                  "shouldCreateAlert", "shouldCreateIncident", "autoResolveAlert", "autoResolveIncident",
                  "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Invalid Rule', 0.0, 60, 5, true, true, false, true, true, NOW(), NOW()),
                      ($4, 1, $2, $3, 'Fast Burn', 2.0, 60, 5, true, true, true, true, true, NOW(), NOW())"#,
        )
        .bind(rule_invalid)
        .bind(project_id)
        .bind(slo_live_mon)
        .bind(rule_fire)
        .execute(&pool)
        .await?;

        let tier_warn = Uuid::new_v4();
        let tier_crit = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveErrorBudgetPolicyTier"
                 ("_id", "version", "projectId", "serviceLevelObjectiveId", "name",
                  "thresholdPercentage", "whatWeDo", "freezesDeployments", "isEnabled",
                  "shouldCreateAlert", "shouldCreateIncident", "autoResolveAlert", "autoResolveIncident",
                  "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Warning Tier', 50.0, 'Slow releases', false, true, true, false, true, true, NOW(), NOW()),
                      ($4, 1, $2, $3, 'Freeze Tier', 10.0, 'Freeze deploys', true, true, true, true, true, true, NOW(), NOW())"#,
        )
        .bind(tier_warn)
        .bind(project_id)
        .bind(slo_live_mon)
        .bind(tier_crit)
        .execute(&pool)
        .await?;

        // Run evaluate_due_slos across all 15 SLOs!
        let summary = evaluate_due_slos(&deps, now)
            .await
            .map_err(|e| format!("evaluate_due_slos: {e}"))?;
        assert!(summary.evaluated >= 15);
        assert!(summary.misconfigured >= 11);
        assert!(summary.burn_rate_actions >= 2);
        assert!(summary.policy_tier_actions >= 2);

        // Verify live SLO moved to Budget Exhausted and froze deployments
        let (status_after, deploys_allowed): (String, bool) = sqlx::query_as(
            r#"SELECT "sloStatus", "deploymentsAllowed" FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
        )
        .bind(slo_live_mon)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status_after, BUDGET_EXHAUSTED);
        assert!(!deploys_allowed);

        // Now recover monitor to 100% operational timeline & re-evaluate slo_live_mon so
        // open burn-rate + policy-tier alerts & incidents auto-resolve!
        sqlx::query(r#"DELETE FROM "MonitorStatusTimeline" WHERE "monitorId" = $1"#)
            .bind(mon_live_id)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline"
                 ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, NULL, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mon_live_id)
        .bind(status_up)
        .bind(now - Duration::hours(6))
        .execute(&pool)
        .await?;

        let recovery = evaluate_single_slo(
            &deps,
            project_id,
            slo_live_mon,
            now + Duration::minutes(SLO_EVALUATION_CADENCE_MINUTES * 2),
        )
        .await
        .map_err(|e| format!("recovery eval: {e}"))?;
        assert!(recovery.burn_rate_actions >= 2);
        assert!(recovery.policy_tier_actions >= 2);

        // Non-existent SLO returns empty summary
        let missing = evaluate_single_slo(&deps, project_id, Uuid::new_v4(), now)
            .await
            .map_err(|e| format!("missing slo: {e}"))?;
        assert_eq!(missing.evaluated, 0);

        Ok(())
    }
}
