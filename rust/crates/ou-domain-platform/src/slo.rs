//! Complete Wave 5 SLO / SLI / Error Budget / Burn Rate / Policy Tier /
//! Release Check / Monthly Report engine and Axum routes.

use crate::state::{
    MonitorTimelineEntry, PlatformDomainState, SliType, SloBurnRateRuleRecord,
    SloErrorBudgetPolicyTierRecord, SloEventBucket, SloMetricKind, SloMetricQueryConfig,
    SloMultiMonitorMode, SloRecord, SloStatus, SloWindowType,
};
use crate::{
    assert_authenticated_project_principal, assert_can_write, assert_table_permission,
    PlatformError, RequestHeaders,
};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{
    DateTime, Datelike, Days, Duration, FixedOffset, LocalResult, Months, NaiveDate, NaiveDateTime,
    NaiveTime, Offset, TimeZone, Utc,
};
use chrono_tz::Tz;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::DatabaseRequestType;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Constants
// ============================================================================

/// Default rolling compliance window in days.
pub const DEFAULT_ROLLING_WINDOW_DAYS: u32 = 30;
/// Calendar month hours used to scale recommended burn rate thresholds.
pub const SLO_CALENDAR_MONTH_WINDOW_HOURS: f64 = 720.0;
/// Hysteresis recovery threshold (%) to leave `BudgetExhausted` or a `0%` policy tier.
pub const SLO_BUDGET_EXHAUSTED_RECOVERY_PERCENTAGE: f64 = 2.0;
/// Hysteresis recovery margin (%) above threshold `T` to leave `AtRisk` or tier `T > 0`.
pub const SLO_AT_RISK_RECOVERY_MARGIN_PERCENTAGE: f64 = 5.0;
/// Request/Event SLI bucket width in minutes (`SloHistory`).
pub const SLO_REQUEST_STEP_MINUTES: i64 = 5;
/// Settle delay in minutes before counting a completed 5-minute bucket.
pub const SLO_REQUEST_SETTLE_MINUTES: i64 = 2;
/// Number of already-counted steps restated on each evaluation for late-arriving spans.
pub const SLO_REQUEST_RESTATE_STEPS: i64 = 2;
/// Maximum span-counting chunk duration in minutes (6 hours).
pub const SLO_REQUEST_COUNT_CHUNK_MINUTES: i64 = 360;
/// Maximum backfill chunks evaluated per tick.
pub const SLO_REQUEST_MAX_BACKFILL_CHUNKS: usize = 4;
/// Retention of `SloHistory` 5-minute counts in days.
pub const SLO_HISTORY_RETENTION_DAYS: u32 = 400;
/// Reserved prefix for OneUptime's own internal telemetry metrics.
pub const SLO_METRIC_RESERVED_PREFIX: &str = "oneuptime.";
/// Maximum metric name length.
pub const SLO_METRIC_NAME_MAX_LENGTH: usize = 300;
/// Maximum metric filter length.
pub const SLO_METRIC_FILTER_MAX_LENGTH: usize = 500;
/// Maximum terms in a metric filter.
pub const SLO_METRIC_FILTER_MAX_TERMS: usize = 10;
/// Long-to-short window ratio (12:1) for multi-window burn rate rules.
pub const SLO_LONG_TO_SHORT_RATIO: u32 = 12;
/// Slow leak refire suppression minutes (24 hours).
pub const SLO_SLOW_LEAK_REFIRE_SUPPRESSION_MINUTES: u32 = 1440;
/// Slow leak max long window (3 days = 4320 minutes).
pub const SLO_SLOW_LEAK_MAX_LONG_WINDOW_MINUTES: u32 = 3 * 24 * 60;
/// Default release check window (minutes).
pub const RELEASE_CHECK_DEFAULT_WINDOW_MINUTES: u32 = 10;
/// Minimum release check window (minutes).
pub const RELEASE_CHECK_MIN_WINDOW_MINUTES: u32 = 1;
/// Maximum release check window (minutes).
pub const RELEASE_CHECK_MAX_WINDOW_MINUTES: u32 = 360;
/// Maximum `serviceVersion` string length in release check.
pub const RELEASE_CHECK_MAX_VERSION_LENGTH: usize = 200;

// ============================================================================
// Core Math Types
// ============================================================================

/// Half-open time interval `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeInterval {
    /// Inclusive start instant.
    pub start: DateTime<Utc>,
    /// Exclusive end instant.
    pub end: DateTime<Utc>,
}

/// Unrounded time-based Monitor Uptime SLI result.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeSliResult {
    /// Downtime seconds counted against the SLO (unrounded).
    pub bad_seconds: f64,
    /// Monitored denominator seconds (unrounded; `0.0` means no data).
    pub total_seconds: f64,
    /// Unrounded SLI percentage (`0..=100`, `100.0` when `total_seconds == 0.0`).
    pub sli_percentage: f64,
}

/// Unrounded event-based SLI result (Request Success, Request Latency, or Metric).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSliResult {
    /// Good events / requests counted.
    pub good_count: u64,
    /// Total events / requests counted.
    pub total_count: u64,
    /// Unrounded SLI percentage (`None` if `total_count == 0`).
    pub sli_percentage: Option<f64>,
}

/// Signed error budget computation result.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBudgetResult {
    /// Total error budget (`(1 - target/100) * total`).
    pub budget_total: f64,
    /// Error budget consumed (`bad`).
    pub budget_consumed: f64,
    /// Signed remaining budget (`budget_total - budget_consumed`; negative when overspent).
    pub budget_remaining: f64,
    /// Remaining budget percentage capped at `100.0` above and uncapped below `0.0`.
    pub budget_remaining_percentage: f64,
}

/// Resolved calendar month compliance window in an IANA timezone.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarMonthWindow {
    /// Start of the calendar month in the SLO's timezone.
    pub start_date: DateTime<Utc>,
    /// Exclusive start of the next calendar month in the SLO's timezone.
    pub end_date: DateTime<Utc>,
    /// Fixed real seconds in the full calendar month (reflects DST ±3600s).
    pub total_seconds_in_full_period: f64,
}

/// Request/Event 5-minute counting plan (`SloRequestSli`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestCountingPlan {
    /// Newest settled steps to count (including 2-step restatement).
    pub forward: Option<(DateTime<Utc>, DateTime<Utc>)>,
    /// Older 6-hour backfill chunks, newest first.
    pub backfill: Vec<(DateTime<Utc>, DateTime<Utc>)>,
    /// Earliest bucket start covered once `forward` runs.
    pub first_accumulated_bucket_start_at: DateTime<Utc>,
    /// Newest bucket end covered once `forward` runs.
    pub last_accumulated_bucket_end_at: DateTime<Utc>,
    /// Whether counting restarted (initial run or gap > 6h).
    pub is_restart: bool,
}

/// Histogram observation bucket (`le` upper bound and cumulative or bucket count).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistogramBucket {
    /// Upper bound (`f64::INFINITY` for `+Inf`).
    pub le: f64,
    /// Non-cumulative observation count in this bucket.
    pub count: u64,
}

/// Counter metric series delta sample.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CounterSeriesSample {
    /// Series attribute key-value map.
    pub attributes: BTreeMap<String, String>,
    /// Non-negative counter increase over the window.
    pub delta: u64,
}

/// Recommended multi-window burn rate rule descriptor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendedBurnRateRule {
    /// Rule name (`Fast burn`, `Slow burn`, `Slow leak`).
    pub name: String,
    /// Budget share spent in `long_window_in_minutes` (`2`, `5`, `10`).
    pub budget_percentage: f64,
    /// Burn rate threshold rounded to 2 decimal places.
    pub burn_rate_threshold: f64,
    /// Long lookback window in minutes.
    pub long_window_in_minutes: u32,
    /// Short confirmation window in minutes (`long / 12`).
    pub short_window_in_minutes: u32,
    /// Optional refire suppression minutes after alert resolves.
    pub refire_suppression_minutes: Option<u32>,
    /// Alert severity level (`MostSevere` or `LeastSevere`).
    pub alert_severity: String,
}

/// Recommended error budget policy tier template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendedPolicyTier {
    /// Tier name (`Caution`, `Reliability first`, `Budget exhausted`).
    pub name: String,
    /// Remaining budget threshold (`50`, `25`, `0`).
    pub threshold_percentage: f64,
    /// Team agreement markdown.
    pub what_we_do: String,
    /// Whether this tier freezes deployments (`true` for `Budget exhausted`).
    pub freezes_deployments: bool,
}

/// Deploy gate evaluation result preserving `deploymentsFrozenAt` across consecutive freezing tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployGateState {
    /// `false` while the active policy tier freezes deployments.
    pub deployments_allowed: bool,
    /// Instant when the current freeze began (preserved across consecutive freezing tiers).
    pub deployments_frozen_at: Option<DateTime<Utc>>,
}

/// Release check verdict (`Pass`, `Fail`, `NotEnoughData`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReleaseCheckVerdict {
    /// Window burned within `maxBurnRate` and deploy gate is open.
    Pass,
    /// Deploy gate is frozen or burn rate exceeded `maxBurnRate`.
    Fail,
    /// Fewer than `minimumRequestCount` events or zero measured monitor seconds.
    NotEnoughData,
}

/// Parsed and validated release check options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCheckOptions {
    /// Lookback window in minutes (`1..=360`, default `10`).
    pub window_in_minutes: u32,
    /// Maximum allowed burn rate (`> 0`, default `1.0`).
    pub max_burn_rate: f64,
    /// Minimum request/event count (`>= 0`, default `1`).
    pub minimum_request_count: u64,
    /// Optional `resource.service.version` filter for canary analysis.
    pub service_version: Option<String>,
    /// Whether to honor the SLO's error budget policy deploy gate (default `true`).
    pub include_deployment_gate: bool,
    /// When `true`, returns HTTP 412 if `!is_safe_to_continue` (default `false`).
    pub fail_with_status_code: bool,
}

/// Measured release check metrics over the requested window.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCheckMeasurement {
    /// Computed unrounded burn rate.
    pub burn_rate: f64,
    /// Unrounded SLI percentage (`None` when nothing was measured).
    pub sli_percentage: Option<f64>,
    /// Good request/event count (event SLIs).
    pub good_request_count: Option<u64>,
    /// Total request/event count (event SLIs).
    pub total_request_count: Option<u64>,
    /// Measured seconds (Monitor Uptime SLIs).
    pub measured_seconds: Option<f64>,
}

/// Evaluated release check decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCheckDecision {
    /// Verdict (`Pass`, `Fail`, `NotEnoughData`).
    pub verdict: ReleaseCheckVerdict,
    /// Boolean convenience for CI/Argo/Flagger gates.
    pub is_safe_to_continue: bool,
    /// Single-sentence explanation.
    pub reason: String,
}

// ============================================================================
// Pure SLO Engine Functions
// ============================================================================

/// Validates `0 < target_percentage < 100`, rejecting invalid targets with HTTP 400.
pub fn validate_target_percentage(target_percentage: f64) -> Result<(), PlatformError> {
    if !target_percentage.is_finite() || target_percentage <= 0.0 || target_percentage >= 100.0 {
        return Err(PlatformError::BadData(
            "SLO target percentage must be greater than 0 and less than 100.".to_string(),
        ));
    }
    Ok(())
}

/// Display-only floor rounding (NEVER used before threshold/status classification).
pub fn round_for_display(value: f64, decimal_places: u32) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let factor = 10_f64.powi(decimal_places.min(6) as i32);
    (value * factor).floor() / factor
}

/// Merges overlapping or adjacent half-open intervals into sorted disjoint intervals.
pub fn merge_intervals(intervals: &[TimeInterval]) -> Vec<TimeInterval> {
    let mut valid: Vec<TimeInterval> = intervals
        .iter()
        .copied()
        .filter(|iv| iv.end > iv.start)
        .collect();
    valid.sort_by_key(|iv| (iv.start, iv.end));

    let mut merged: Vec<TimeInterval> = Vec::with_capacity(valid.len());
    for iv in valid {
        if let Some(last) = merged.last_mut() {
            if iv.start <= last.end {
                if iv.end > last.end {
                    last.end = iv.end;
                }
                continue;
            }
        }
        merged.push(iv);
    }
    merged
}

/// Computes total duration of disjoint intervals in floating-point seconds.
fn sum_interval_seconds(intervals: &[TimeInterval]) -> f64 {
    intervals
        .iter()
        .map(|iv| (iv.end - iv.start).num_milliseconds() as f64 / 1000.0)
        .sum()
}

/// Clips a monitor's timeline entries to `[window_start, window_end]` while
/// excluding rows with `is_monitoring_off = true` and any time prior to `first_measured_at`.
/// Returns `(monitored_intervals, downtime_intervals, earliest_clipped_start)`.
fn extract_monitor_intervals(
    monitor_id: &str,
    timelines: &[MonitorTimelineEntry],
    downtime_status_ids: &HashSet<&str>,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    first_measured_at: Option<DateTime<Utc>>,
) -> (Vec<TimeInterval>, Vec<TimeInterval>, Option<DateTime<Utc>>) {
    let mut monitored = Vec::new();
    let mut downtime = Vec::new();
    let mut earliest: Option<DateTime<Utc>> = None;

    let effective_floor = match first_measured_at {
        Some(fma) if fma > window_start => fma,
        _ => window_start,
    };

    for row in timelines.iter().filter(|r| r.monitor_id == monitor_id) {
        let raw_end = row.ends_at.unwrap_or(window_end).min(window_end);
        let raw_start = row.starts_at.max(effective_floor);
        if raw_end <= raw_start {
            continue;
        }
        if row.is_monitoring_off {
            continue;
        }
        earliest = Some(match earliest {
            Some(prev) => prev.min(raw_start),
            None => raw_start,
        });
        let iv = TimeInterval {
            start: raw_start,
            end: raw_end,
        };
        monitored.push(iv);
        if downtime_status_ids.contains(row.status_id.as_str()) {
            downtime.push(iv);
        }
    }

    (
        merge_intervals(&monitored),
        merge_intervals(&downtime),
        earliest,
    )
}

/// Inputs for computing Monitor Uptime SLI (`compute_time_sli`).
#[derive(Debug, Clone, Copy)]
pub struct TimeSliInput<'a> {
    /// Attached monitor IDs.
    pub monitor_ids: &'a [String],
    /// Status timeline rows across attached monitors.
    pub timelines: &'a [MonitorTimelineEntry],
    /// Status IDs classified as downtime.
    pub downtime_status_ids: &'a [String],
    /// Optional `firstMeasuredAt` timestamp per monitor (prior time excluded).
    pub first_measured_at: &'a BTreeMap<String, DateTime<Utc>>,
    /// Window start instant.
    pub window_start: DateTime<Utc>,
    /// Window end instant (clipped at `now`).
    pub window_end: DateTime<Utc>,
    /// Current evaluation instant.
    pub now: DateTime<Utc>,
    /// Multi-monitor aggregation mode (`AnyDown` or `MonitorSecondsAverage`).
    pub mode: SloMultiMonitorMode,
}

/// Computes Monitor Uptime SLI (`AnyDown` or `MonitorSecondsAverage`), excluding
/// `isMonitoringOff` intervals and time before `firstMeasuredAt`. All outputs are unrounded.
pub fn compute_time_sli(input: TimeSliInput<'_>) -> TimeSliResult {
    let TimeSliInput {
        monitor_ids,
        timelines,
        downtime_status_ids,
        first_measured_at,
        window_start,
        window_end,
        now,
        mode,
    } = input;
    let clipped_end = window_end.min(now);
    if clipped_end <= window_start || monitor_ids.is_empty() || timelines.is_empty() {
        return TimeSliResult {
            bad_seconds: 0.0,
            total_seconds: 0.0,
            sli_percentage: 100.0,
        };
    }

    let dt_set: HashSet<&str> = downtime_status_ids.iter().map(String::as_str).collect();

    match mode {
        SloMultiMonitorMode::AnyDown => {
            let mut all_monitored = Vec::new();
            let mut all_downtime = Vec::new();
            let mut earliest: Option<DateTime<Utc>> = None;

            for mid in monitor_ids {
                let fma = first_measured_at.get(mid).copied();
                let (mon, down, e) = extract_monitor_intervals(
                    mid,
                    timelines,
                    &dt_set,
                    window_start,
                    clipped_end,
                    fma,
                );
                all_monitored.extend(mon);
                all_downtime.extend(down);
                if let Some(ev) = e {
                    earliest = Some(match earliest {
                        Some(prev) => prev.min(ev),
                        None => ev,
                    });
                }
            }

            let merged_monitored = merge_intervals(&all_monitored);
            let total_seconds = sum_interval_seconds(&merged_monitored);
            if total_seconds <= 0.0 || earliest.is_none() {
                return TimeSliResult {
                    bad_seconds: 0.0,
                    total_seconds: 0.0,
                    sli_percentage: 100.0,
                };
            }
            let merged_downtime = merge_intervals(&all_downtime);
            let bad_seconds = sum_interval_seconds(&merged_downtime).min(total_seconds);
            let sli_percentage = ((total_seconds - bad_seconds) / total_seconds) * 100.0;
            TimeSliResult {
                bad_seconds,
                total_seconds,
                sli_percentage,
            }
        }
        SloMultiMonitorMode::MonitorSecondsAverage => {
            let mut bad_seconds = 0.0;
            let mut total_seconds = 0.0;

            for mid in monitor_ids {
                let fma = first_measured_at.get(mid).copied();
                let (mon, down, _) = extract_monitor_intervals(
                    mid,
                    timelines,
                    &dt_set,
                    window_start,
                    clipped_end,
                    fma,
                );
                let mon_sec = sum_interval_seconds(&mon);
                if mon_sec <= 0.0 {
                    continue;
                }
                let down_sec = sum_interval_seconds(&down).min(mon_sec);
                total_seconds += mon_sec;
                bad_seconds += down_sec;
            }

            if total_seconds <= 0.0 {
                return TimeSliResult {
                    bad_seconds: 0.0,
                    total_seconds: 0.0,
                    sli_percentage: 100.0,
                };
            }
            TimeSliResult {
                bad_seconds,
                total_seconds,
                sli_percentage: (1.0 - bad_seconds / total_seconds) * 100.0,
            }
        }
    }
}

/// Floors an instant to the start of its 5-minute `SloHistory` step.
pub fn floor_to_request_step(at: DateTime<Utc>) -> DateTime<Utc> {
    let step_secs = SLO_REQUEST_STEP_MINUTES * 60;
    let floored = at.timestamp().div_euclid(step_secs) * step_secs;
    Utc.timestamp_opt(floored, 0).single().unwrap_or(at)
}

/// Returns the end of the newest 5-minute step that has passed the 2-minute settle delay.
pub fn settled_request_step_end(now: DateTime<Utc>) -> DateTime<Utc> {
    floor_to_request_step(now - Duration::minutes(SLO_REQUEST_SETTLE_MINUTES))
}

/// Plans 5-minute `SloHistory` forward + restatement + 6-hour backfill
/// counting windows, as `planRequestCounting` does: counting starts over
/// when it is not the same counting as before (`is_same_counting` false),
/// when nothing was counted, when the saved range is inverted, when its end
/// is ahead of the newest settled step (a clock that went back) or more
/// than a chunk behind it. A restart counts the last chunk, never starting
/// past the settled end; otherwise the steps that settled since are counted,
/// with the last few restated, never before the first counted step.
pub fn plan_request_counting(
    now: DateTime<Utc>,
    window_start: DateTime<Utc>,
    first_accumulated_start: Option<DateTime<Utc>>,
    last_accumulated_end: Option<DateTime<Utc>>,
    is_same_counting: bool,
) -> RequestCountingPlan {
    let settled_end = settled_request_step_end(now);
    let chunk = Duration::minutes(SLO_REQUEST_COUNT_CHUNK_MINUTES);
    let restate = Duration::minutes(SLO_REQUEST_RESTATE_STEPS * SLO_REQUEST_STEP_MINUTES);
    let needed_from = floor_to_request_step(window_start);

    let saved = first_accumulated_start
        .zip(last_accumulated_end)
        .filter(|(first, last)| {
            is_same_counting
                && first <= last
                && *last <= settled_end
                && settled_end - *last <= chunk
        });

    let (forward, first, last, is_restart) = match saved {
        None => {
            let first = needed_from.max(settled_end - chunk).min(settled_end);
            let forward = (first < settled_end).then_some((first, settled_end));
            (forward, first, settled_end, true)
        }
        Some((first, last)) => {
            let forward = (last < settled_end).then(|| (first.max(last - restate), settled_end));
            (forward, first, last.max(settled_end), false)
        }
    };

    RequestCountingPlan {
        forward,
        backfill: build_backfill_chunks(first, needed_from, chunk),
        first_accumulated_bucket_start_at: first,
        last_accumulated_bucket_end_at: last,
        is_restart,
    }
}

fn build_backfill_chunks(
    mut cursor_end: DateTime<Utc>,
    target_start: DateTime<Utc>,
    chunk: Duration,
) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    let mut chunks = Vec::new();
    while cursor_end > target_start && chunks.len() < SLO_REQUEST_MAX_BACKFILL_CHUNKS {
        let from = (cursor_end - chunk).max(target_start);
        chunks.push((from, cursor_end));
        cursor_end = from;
    }
    chunks
}

/// Returns `true` if a trace span counts as an entry span (`root` or `SERVER` or `CONSUMER`).
pub fn is_entry_span(is_root: bool, span_kind: &str) -> bool {
    is_root
        || span_kind.eq_ignore_ascii_case("SERVER")
        || span_kind.eq_ignore_ascii_case("CONSUMER")
}

/// Classifies whether an entry span is good for Request Success (`!is_error`)
/// or Request Latency (`duration_ms <= threshold_ms`).
pub fn is_good_request_span(
    sli_type: SliType,
    is_error: bool,
    duration_ms: f64,
    latency_threshold_ms: f64,
) -> bool {
    match sli_type {
        SliType::RequestSuccess => !is_error,
        SliType::RequestLatency => duration_ms.is_finite() && duration_ms <= latency_threshold_ms,
        SliType::MonitorUptime | SliType::Metric => !is_error,
    }
}

/// Aggregates 5-minute `SloHistory` event buckets within `[window_start, window_end)`.
pub fn compute_event_sli(
    buckets: &[SloEventBucket],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    service_version: Option<&str>,
) -> EventSliResult {
    let mut good: u64 = 0;
    let mut total: u64 = 0;

    for b in buckets {
        if b.bucket_start < window_start || b.bucket_start >= window_end {
            continue;
        }
        if let Some(ver) = service_version {
            if b.service_version.as_deref() != Some(ver) {
                continue;
            }
        }
        good = good.saturating_add(b.good_count.min(b.total_count));
        total = total.saturating_add(b.total_count);
    }

    let sli_percentage = if total == 0 {
        None
    } else {
        Some((good as f64 / total as f64) * 100.0)
    };

    EventSliResult {
        good_count: good,
        total_count: total,
        sli_percentage,
    }
}

/// Validates a Metric SLO configuration (`SloMetricSli`), rejecting `oneuptime.*` metrics.
pub fn validate_metric_query_config(cfg: &SloMetricQueryConfig) -> Result<(), PlatformError> {
    let name = cfg.metric_name.trim();
    if name.is_empty() {
        return Err(PlatformError::BadData(
            "Choose the metric this SLO counts, such as http.server.request.duration.".to_string(),
        ));
    }
    if name.len() > SLO_METRIC_NAME_MAX_LENGTH {
        return Err(PlatformError::BadData(format!(
            "A metric name can be at most {SLO_METRIC_NAME_MAX_LENGTH} characters long."
        )));
    }
    if name
        .to_ascii_lowercase()
        .starts_with(SLO_METRIC_RESERVED_PREFIX)
    {
        return Err(PlatformError::BadData(
            "This is one of OneUptime's own metrics, not your services' events. Choose a metric your services send.".to_string(),
        ));
    }

    if let Some(ref f) = cfg.filter {
        validate_metric_filter(f)?;
    }

    match cfg.kind {
        SloMetricKind::Counter => {
            let gf = cfg.good_filter.as_deref().map(str::trim).unwrap_or("");
            if gf.is_empty() {
                return Err(PlatformError::BadData(
                    "Say which of the counter's events are good, such as @http.response.status_code:<500.".to_string(),
                ));
            }
            validate_metric_filter(gf)?;
        }
        SloMetricKind::Histogram => match cfg.good_at_or_under {
            Some(v) if v.is_finite() && v > 0.0 => {}
            _ => {
                return Err(PlatformError::BadData(
                    "Enter the value a good observation stays at or under: a number greater than 0, in the metric's own unit, such as 0.3.".to_string(),
                ));
            }
        },
    }

    Ok(())
}

fn validate_metric_filter(filter: &str) -> Result<(), PlatformError> {
    let trimmed = filter.trim();
    if trimmed.len() > SLO_METRIC_FILTER_MAX_LENGTH {
        return Err(PlatformError::BadData(format!(
            "A metric search can be at most {SLO_METRIC_FILTER_MAX_LENGTH} characters long."
        )));
    }
    let terms: Vec<&str> = trimmed.split_whitespace().collect();
    if terms.len() > SLO_METRIC_FILTER_MAX_TERMS {
        return Err(PlatformError::BadData(format!(
            "A metric search can have at most {SLO_METRIC_FILTER_MAX_TERMS} terms."
        )));
    }
    for term in terms {
        let stripped = term.strip_prefix('-').unwrap_or(term);
        if !stripped.starts_with('@') || !stripped.contains(':') {
            return Err(PlatformError::BadData(format!(
                "A metric search takes the metric's attributes, such as @http.route:/checkout* or @http.response.status_code:<500. \"{term}\" is not one."
            )));
        }
    }
    Ok(())
}

/// Evaluates whether a series' attributes match a simple `@key:pred` metric
/// search filter. A term that is not `@key:pred` - which
/// `validate_metric_filter` refuses, as Node's parseSloMetricSearch refuses
/// free text, so no saved filter has one - matches nothing.
pub fn matches_metric_filter(attributes: &BTreeMap<String, String>, filter: &str) -> bool {
    for raw_term in filter.split_whitespace() {
        let (negated, term) = match raw_term.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, raw_term),
        };
        let Some(rest) = term.strip_prefix('@') else {
            return false;
        };
        let Some((key, pred)) = rest.split_once(':') else {
            return false;
        };
        let actual = attributes.get(key).map(String::as_str);
        let matched = match actual {
            None => false,
            Some(val) => evaluate_attribute_predicate(val, pred),
        };
        if negated == matched {
            return false;
        }
    }
    true
}

fn evaluate_attribute_predicate(val: &str, pred: &str) -> bool {
    if let Some(bound) = pred.strip_prefix("<=") {
        return compare_numeric(val, bound, |a, b| a <= b);
    }
    if let Some(bound) = pred.strip_prefix(">=") {
        return compare_numeric(val, bound, |a, b| a >= b);
    }
    if let Some(bound) = pred.strip_prefix('<') {
        return compare_numeric(val, bound, |a, b| a < b);
    }
    if let Some(bound) = pred.strip_prefix('>') {
        return compare_numeric(val, bound, |a, b| a > b);
    }
    if let Some(prefix) = pred.strip_suffix('*') {
        return val.starts_with(prefix);
    }
    val == pred
}

fn compare_numeric(val: &str, bound: &str, cmp: impl FnOnce(f64, f64) -> bool) -> bool {
    match (val.parse::<f64>(), bound.parse::<f64>()) {
        (Ok(a), Ok(b)) => cmp(a, b),
        _ => false,
    }
}

/// Computes a Counter Metric SLI from series delta samples.
pub fn compute_counter_metric_sli(
    cfg: &SloMetricQueryConfig,
    samples: &[CounterSeriesSample],
) -> Result<EventSliResult, PlatformError> {
    validate_metric_query_config(cfg)?;
    let good_filter = cfg.good_filter.as_deref().unwrap_or("");
    let base_filter = cfg.filter.as_deref().unwrap_or("");

    let mut good: u64 = 0;
    let mut total: u64 = 0;
    for sample in samples {
        if !base_filter.trim().is_empty() && !matches_metric_filter(&sample.attributes, base_filter)
        {
            continue;
        }
        total = total.saturating_add(sample.delta);
        if matches_metric_filter(&sample.attributes, good_filter) {
            good = good.saturating_add(sample.delta);
        }
    }
    let sli_percentage = if total == 0 {
        None
    } else {
        Some((good as f64 / total as f64) * 100.0)
    };
    Ok(EventSliResult {
        good_count: good,
        total_count: total,
        sli_percentage,
    })
}

/// Computes a Histogram Metric SLI from explicit buckets (`le <= good_at_or_under`).
pub fn compute_histogram_metric_sli(
    cfg: &SloMetricQueryConfig,
    buckets: &[HistogramBucket],
) -> Result<EventSliResult, PlatformError> {
    validate_metric_query_config(cfg)?;
    let threshold = cfg.good_at_or_under.unwrap_or(0.0);

    let mut good: u64 = 0;
    let mut total: u64 = 0;
    for bucket in buckets {
        total = total.saturating_add(bucket.count);
        if bucket.le <= threshold {
            good = good.saturating_add(bucket.count);
        }
    }
    let sli_percentage = if total == 0 {
        None
    } else {
        Some((good as f64 / total as f64) * 100.0)
    };
    Ok(EventSliResult {
        good_count: good,
        total_count: total,
        sli_percentage,
    })
}

/// Resolves a rolling compliance window clipped to `now`.
pub fn rolling_compliance_window(
    window_days: Option<u32>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let days = i64::from(
        window_days
            .filter(|d| *d > 0)
            .unwrap_or(DEFAULT_ROLLING_WINDOW_DAYS),
    );
    (now - Duration::days(days), now)
}

/// Looks a timezone up as moment-timezone's `Moment.tz.zone` does: in any
/// case, with `_` and `/` read alike.
fn find_zone(name: &str) -> Option<Tz> {
    let normalize = |text: &str| text.to_lowercase().replace('/', "_");
    let wanted = normalize(name);
    chrono_tz::TZ_VARIANTS
        .iter()
        .copied()
        .find(|zone| normalize(zone.name()) == wanted)
}

/// A wall time in `tz` as moment-timezone reads one when a moment is moved
/// to it: an ambiguous time keeps the offset the moment had (`kept`) when it
/// is one of the two, else - or for a moment made from the wall time
/// alone - takes the earlier; a time a DST gap skips is
/// read with the offset in force before the gap, which moves it forward by
/// the gap's length (00:00 on a day that starts at 01:00 is 01:00).
fn resolve_wall_time(tz: Tz, wall: NaiveDateTime, kept: Option<FixedOffset>) -> DateTime<Tz> {
    match tz.from_local_datetime(&wall) {
        LocalResult::Single(at) => at,
        LocalResult::Ambiguous(earlier, later) => {
            if Some(later.offset().fix()) == kept {
                later
            } else {
                earlier
            }
        }
        LocalResult::None => {
            let day_before = wall.checked_sub_signed(Duration::days(1)).unwrap_or(wall);
            let before_gap = tz.offset_from_utc_datetime(&day_before).fix();
            let instant = wall
                .checked_sub_signed(Duration::seconds(i64::from(before_gap.local_minus_utc())))
                .unwrap_or(wall);
            Utc.from_utc_datetime(&instant).with_timezone(&tz)
        }
    }
}

/// `Moment.tz(at, tz).startOf("month")`.
fn month_start(tz: Tz, at: DateTime<Utc>) -> DateTime<Tz> {
    let local = at.with_timezone(&tz);
    let first_day = local
        .date_naive()
        .checked_sub_days(Days::new(u64::from(local.day0())))
        .unwrap_or(local.date_naive());
    resolve_wall_time(
        tz,
        first_day.and_time(NaiveTime::MIN),
        Some(local.offset().fix()),
    )
}

/// `moment.clone().add(months, "months")`: the same wall time that many
/// months on, or None past the end of time.
fn add_months(at: DateTime<Tz>, months: u32) -> Option<DateTime<Tz>> {
    let wall = at.naive_local().checked_add_months(Months::new(months))?;
    Some(resolve_wall_time(
        at.timezone(),
        wall,
        Some(at.offset().fix()),
    ))
}

/// Resolves a `CalendarMonth` compliance window as
/// `SloUtil.getCalendarMonthWindow` does: in the SLO's timezone - none, or
/// an empty name, is UTC; any other is looked up as moment-timezone looks
/// it up, untrimmed - from the start of the month `at` is in to the same
/// wall time a month later, so `total_seconds_in_full_period` is the real
/// length of the month, DST included (+-3600s). A month whose midnight a
/// DST gap skips starts when the day does, as moment's does. A month that
/// ends past the end of time (chrono's, not JavaScript's) is refused.
pub fn calendar_month_window(
    timezone: Option<&str>,
    at: DateTime<Utc>,
) -> Result<CalendarMonthWindow, PlatformError> {
    let tz_name = timezone.filter(|name| !name.is_empty()).unwrap_or("UTC");
    let tz = find_zone(tz_name)
        .ok_or_else(|| PlatformError::BadData(format!("Unknown timezone: {tz_name}")))?;
    let start_local = month_start(tz, at);
    let end_local = add_months(start_local, 1)
        .ok_or_else(|| PlatformError::BadData(format!("Invalid month end in {tz_name}")))?;

    let start_date = start_local.with_timezone(&Utc);
    let end_date = end_local.with_timezone(&Utc);
    let total_seconds_in_full_period = (end_date - start_date).num_milliseconds() as f64 / 1000.0;

    Ok(CalendarMonthWindow {
        start_date,
        end_date,
        total_seconds_in_full_period,
    })
}

/// Computes signed error budget from `bad` (or `sli_percentage`) and `total`.
pub fn compute_error_budget(
    bad: Option<f64>,
    sli_percentage: Option<f64>,
    total: f64,
    target_percentage: f64,
) -> Result<ErrorBudgetResult, PlatformError> {
    validate_target_percentage(target_percentage)?;

    if bad.is_none() && sli_percentage.is_none() {
        return Err(PlatformError::BadData(
            "Either sliPercentage or bad must be provided to compute the error budget.".to_string(),
        ));
    }

    if total <= 0.0 {
        return Ok(ErrorBudgetResult {
            budget_total: 0.0,
            budget_consumed: 0.0,
            budget_remaining: 0.0,
            budget_remaining_percentage: 100.0,
        });
    }

    let allowed_bad_fraction = 1.0 - target_percentage / 100.0;
    let budget_total = allowed_bad_fraction * total;
    let budget_consumed = match bad {
        Some(b) => b,
        None => (1.0 - sli_percentage.unwrap_or(100.0) / 100.0) * total,
    };
    let budget_remaining = budget_total - budget_consumed;
    let budget_remaining_percentage = ((budget_remaining / budget_total) * 100.0).min(100.0);

    Ok(ErrorBudgetResult {
        budget_total,
        budget_consumed,
        budget_remaining,
        budget_remaining_percentage,
    })
}

/// Computes unrounded burn rate (`0.0` when `total == 0.0`).
pub fn compute_burn_rate(
    bad: f64,
    total: f64,
    target_percentage: f64,
) -> Result<f64, PlatformError> {
    validate_target_percentage(target_percentage)?;
    if total <= 0.0 {
        return Ok(0.0);
    }
    let allowed_bad_fraction = 1.0 - target_percentage / 100.0;
    Ok((bad / total) / allowed_bad_fraction)
}

/// Computes the 3 recommended multi-window burn rate rules scaled to the compliance window.
pub fn recommended_burn_rate_rules(
    window_type: SloWindowType,
    window_days: Option<u32>,
) -> Vec<RecommendedBurnRateRule> {
    let window_hours = match window_type {
        SloWindowType::CalendarMonth => SLO_CALENDAR_MONTH_WINDOW_HOURS,
        SloWindowType::Rolling => {
            f64::from(
                window_days
                    .filter(|d| *d > 0)
                    .unwrap_or(DEFAULT_ROLLING_WINDOW_DAYS),
            ) * 24.0
        }
    };

    let round2 = |v: f64| (v * 100.0).round() / 100.0;
    let threshold = |budget_pct: f64, long_min: u32| -> f64 {
        round2(((budget_pct / 100.0) * window_hours) / (f64::from(long_min) / 60.0))
    };

    let slow_leak_long =
        ((window_hours * 60.0 * 0.1).round() as u32).min(SLO_SLOW_LEAK_MAX_LONG_WINDOW_MINUTES);
    let slow_leak_short = (f64::from(slow_leak_long) / f64::from(SLO_LONG_TO_SHORT_RATIO))
        .round()
        .max(1.0) as u32;
    let slow_leak_refire = SLO_SLOW_LEAK_REFIRE_SUPPRESSION_MINUTES.min(slow_leak_long);

    vec![
        RecommendedBurnRateRule {
            name: "Fast burn".to_string(),
            budget_percentage: 2.0,
            burn_rate_threshold: threshold(2.0, 60),
            long_window_in_minutes: 60,
            short_window_in_minutes: 5,
            refire_suppression_minutes: None,
            alert_severity: "MostSevere".to_string(),
        },
        RecommendedBurnRateRule {
            name: "Slow burn".to_string(),
            budget_percentage: 5.0,
            burn_rate_threshold: threshold(5.0, 360),
            long_window_in_minutes: 360,
            short_window_in_minutes: 30,
            refire_suppression_minutes: None,
            alert_severity: "MostSevere".to_string(),
        },
        RecommendedBurnRateRule {
            name: "Slow leak".to_string(),
            budget_percentage: 10.0,
            burn_rate_threshold: threshold(10.0, slow_leak_long),
            long_window_in_minutes: slow_leak_long,
            short_window_in_minutes: slow_leak_short,
            refire_suppression_minutes: Some(slow_leak_refire),
            alert_severity: "LeastSevere".to_string(),
        },
    ]
}

/// Filters `recommended_burn_rate_rules` down to rules not yet present on the SLO
/// (matching by case-insensitive name OR exact `long_window_in_minutes`).
pub fn missing_recommended_burn_rate_rules(
    window_type: SloWindowType,
    window_days: Option<u32>,
    existing: &[SloBurnRateRuleRecord],
) -> Vec<RecommendedBurnRateRule> {
    recommended_burn_rate_rules(window_type, window_days)
        .into_iter()
        .filter(|rec| {
            !existing.iter().any(|rule| {
                rule.name.trim().eq_ignore_ascii_case(rec.name.trim())
                    || rule.long_window_in_minutes == rec.long_window_in_minutes
            })
        })
        .collect()
}

/// Computes SLO status from unrounded `budget_remaining_percentage` with hysteresis:
/// - Immediate entry: `<= 0%` (`BudgetExhausted`), `<= at_risk_threshold` (`AtRisk`).
/// - Hysteresis exit: `>= 2%` to leave `BudgetExhausted`; `>= at_risk_threshold + 5%` to leave `AtRisk`.
pub fn compute_slo_status(
    budget_remaining_percentage: f64,
    current_status: SloStatus,
    at_risk_threshold_percentage: f64,
) -> SloStatus {
    if budget_remaining_percentage <= 0.0 {
        return SloStatus::BudgetExhausted;
    }
    if current_status == SloStatus::BudgetExhausted
        && budget_remaining_percentage < SLO_BUDGET_EXHAUSTED_RECOVERY_PERCENTAGE
    {
        return SloStatus::BudgetExhausted;
    }
    if budget_remaining_percentage <= at_risk_threshold_percentage {
        return SloStatus::AtRisk;
    }
    if current_status == SloStatus::AtRisk
        && budget_remaining_percentage
            < at_risk_threshold_percentage + SLO_AT_RISK_RECOVERY_MARGIN_PERCENTAGE
    {
        return SloStatus::AtRisk;
    }
    SloStatus::Healthy
}

/// Returns the exit threshold percentage for a policy tier with `threshold_percentage`.
pub fn policy_tier_exit_percentage(threshold_percentage: f64) -> f64 {
    if threshold_percentage <= 0.0 {
        SLO_BUDGET_EXHAUSTED_RECOVERY_PERCENTAGE
    } else {
        threshold_percentage + SLO_AT_RISK_RECOVERY_MARGIN_PERCENTAGE
    }
}

/// Computes the active Error Budget Policy Tier with exact hysteresis matching `SloErrorBudgetPolicy.ts`.
pub fn compute_slo_policy_tier<'a>(
    budget_remaining_percentage: f64,
    tiers: &'a [SloErrorBudgetPolicyTierRecord],
    current_tier_id: Option<&str>,
) -> Option<&'a SloErrorBudgetPolicyTierRecord> {
    let mut sorted: Vec<&SloErrorBudgetPolicyTierRecord> = tiers
        .iter()
        .filter(|t| {
            t.threshold_percentage.is_finite() && (0.0..=100.0).contains(&t.threshold_percentage)
        })
        .collect();
    // sortSloPolicyTiers: by threshold, then by id trimmed and lower-cased.
    let normalized_id = |tier: &SloErrorBudgetPolicyTierRecord| tier.id.trim().to_lowercase();
    sorted.sort_by(|a, b| {
        a.threshold_percentage
            .total_cmp(&b.threshold_percentage)
            .then_with(|| normalized_id(a).cmp(&normalized_id(b)))
    });

    let current_tier = current_tier_id.and_then(|cid| {
        sorted
            .iter()
            .copied()
            .find(|t| t.id.eq_ignore_ascii_case(cid.trim()))
    });

    if !budget_remaining_percentage.is_finite() {
        return current_tier;
    }

    let tier_for_budget = sorted
        .iter()
        .copied()
        .find(|t| budget_remaining_percentage <= t.threshold_percentage);

    let Some(cur) = current_tier else {
        return tier_for_budget;
    };

    if let Some(target) = tier_for_budget {
        if target.threshold_percentage <= cur.threshold_percentage {
            return Some(target);
        }
    }

    if budget_remaining_percentage < policy_tier_exit_percentage(cur.threshold_percentage) {
        return Some(cur);
    }

    tier_for_budget
}

/// Evaluates the SLO deploy gate, preserving `deployments_frozen_at` across consecutive freezing tiers.
pub fn evaluate_deploy_gate(
    active_tier: Option<&SloErrorBudgetPolicyTierRecord>,
    previous_frozen_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> DeployGateState {
    let frozen = active_tier.is_some_and(|t| t.freezes_deployments);
    if frozen {
        DeployGateState {
            deployments_allowed: false,
            deployments_frozen_at: Some(previous_frozen_at.unwrap_or(now)),
        }
    } else {
        DeployGateState {
            deployments_allowed: true,
            deployments_frozen_at: None,
        }
    }
}

/// Returns the 3 recommended Error Budget Policy Tiers (`Caution 50%`, `Reliability first 25%`,
/// `Budget exhausted 0%` with `freezes_deployments = true`).
pub fn recommended_policy_tiers() -> Vec<RecommendedPolicyTier> {
    vec![
        RecommendedPolicyTier {
            name: "Caution".to_string(),
            threshold_percentage: 50.0,
            what_we_do: "Review recent error sources and pay down reliability debt before starting risky rollouts.".to_string(),
            freezes_deployments: false,
        },
        RecommendedPolicyTier {
            name: "Reliability first".to_string(),
            threshold_percentage: 25.0,
            what_we_do: "Prioritize reliability fixes and postmortem action items over new feature launches.".to_string(),
            freezes_deployments: false,
        },
        RecommendedPolicyTier {
            name: "Budget exhausted".to_string(),
            threshold_percentage: 0.0,
            what_we_do: "Freeze non-emergency feature deployments until the error budget recovers.".to_string(),
            freezes_deployments: true,
        },
    ]
}

/// Filters `recommended_policy_tiers` down to tiers whose threshold is not yet present on the SLO.
pub fn missing_recommended_policy_tiers(
    existing: &[SloErrorBudgetPolicyTierRecord],
) -> Vec<RecommendedPolicyTier> {
    recommended_policy_tiers()
        .into_iter()
        .filter(|rec| {
            !existing.iter().any(|tier| {
                (tier.threshold_percentage - rec.threshold_percentage).abs() < 1e-9
                    || tier.name.trim().eq_ignore_ascii_case(rec.name.trim())
            })
        })
        .collect()
}

/// Parses and validates release check options merged from query parameters and optional JSON body.
pub fn parse_release_check_options(
    input: &Map<String, Value>,
) -> Result<ReleaseCheckOptions, PlatformError> {
    let window_in_minutes = match input.get("windowInMinutes") {
        None | Some(Value::Null) => RELEASE_CHECK_DEFAULT_WINDOW_MINUTES,
        Some(v) => {
            let parsed = parse_whole_i64(v).ok_or_else(|| {
                PlatformError::BadData(format!(
                    "windowInMinutes must be a whole number of minutes from {RELEASE_CHECK_MIN_WINDOW_MINUTES} to {RELEASE_CHECK_MAX_WINDOW_MINUTES}."
                ))
            })?;
            if !(i64::from(RELEASE_CHECK_MIN_WINDOW_MINUTES)
                ..=i64::from(RELEASE_CHECK_MAX_WINDOW_MINUTES))
                .contains(&parsed)
            {
                return Err(PlatformError::BadData(format!(
                    "windowInMinutes must be a whole number of minutes from {RELEASE_CHECK_MIN_WINDOW_MINUTES} to {RELEASE_CHECK_MAX_WINDOW_MINUTES}."
                )));
            }
            parsed as u32
        }
    };

    let max_burn_rate = match input.get("maxBurnRate") {
        None | Some(Value::Null) => 1.0,
        Some(v) => {
            let parsed = parse_f64(v).ok_or_else(|| {
                PlatformError::BadData(
                    "maxBurnRate must be a number greater than 0, such as 1 (the window met the SLO's target) or 2.".to_string(),
                )
            })?;
            if !parsed.is_finite() || parsed <= 0.0 {
                return Err(PlatformError::BadData(
                    "maxBurnRate must be a number greater than 0, such as 1 (the window met the SLO's target) or 2.".to_string(),
                ));
            }
            parsed
        }
    };

    let minimum_request_count = match input.get("minimumRequestCount") {
        None | Some(Value::Null) => 1,
        Some(v) => {
            let parsed = parse_whole_i64(v).ok_or_else(|| {
                PlatformError::BadData(
                    "minimumRequestCount must be a whole number of requests from 0 up.".to_string(),
                )
            })?;
            if parsed < 0 {
                return Err(PlatformError::BadData(
                    "minimumRequestCount must be a whole number of requests from 0 up.".to_string(),
                ));
            }
            parsed as u64
        }
    };

    let service_version = match input.get("serviceVersion") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.len() > RELEASE_CHECK_MAX_VERSION_LENGTH {
                return Err(PlatformError::BadData(format!(
                    "serviceVersion must be the service.version of the release, at most {RELEASE_CHECK_MAX_VERSION_LENGTH} characters."
                )));
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(_) => {
            return Err(PlatformError::BadData(format!(
                "serviceVersion must be the service.version of the release, at most {RELEASE_CHECK_MAX_VERSION_LENGTH} characters."
            )));
        }
    };

    let include_deployment_gate = parse_bool_option(input.get("includeDeploymentGate"), true)?;
    let fail_with_status_code = parse_bool_option(input.get("failWithStatusCode"), false)?;

    Ok(ReleaseCheckOptions {
        window_in_minutes,
        max_burn_rate,
        minimum_request_count,
        service_version,
        include_deployment_gate,
        fail_with_status_code,
    })
}

fn parse_whole_i64(val: &Value) -> Option<i64> {
    match val {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<i64>().ok()
            }
        }
        _ => None,
    }
}

fn parse_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok()
            }
        }
        _ => None,
    }
}

fn parse_bool_option(val: Option<&Value>, default: bool) -> Result<bool, PlatformError> {
    match val {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::String(s)) => match s.trim() {
            "" => Ok(default),
            "true" | "1" => Ok(true),
            "false" | "0" => Ok(false),
            _ => Err(PlatformError::BadData(
                "includeDeploymentGate and failWithStatusCode must be true or false.".to_string(),
            )),
        },
        Some(_) => Err(PlatformError::BadData(
            "includeDeploymentGate and failWithStatusCode must be true or false.".to_string(),
        )),
    }
}

/// Evaluates the exact 4-step SLO release check decision:
/// 1. Frozen deploy gate -> `Fail`
/// 2. `total < minimumRequestCount` (event SLI) or `!measuredSeconds` (monitor SLI) -> `NotEnoughData`
///    (with `minimumRequestCount == 0 && total == 0` -> `Pass`)
/// 3. `burnRate > maxBurnRate` -> `Fail`
/// 4. Else -> `Pass`.
pub fn decide_release_check(
    sli_type: SliType,
    target_percentage: f64,
    options: &ReleaseCheckOptions,
    measurement: &ReleaseCheckMeasurement,
    deployments_allowed: bool,
    policy_tier_name: Option<&str>,
) -> ReleaseCheckDecision {
    let mins = options.window_in_minutes;
    let window_label = format!("{mins} minute{}", if mins == 1 { "" } else { "s" });

    // Step 1: frozen deploy gate
    if options.include_deployment_gate && !deployments_allowed {
        let reason = match policy_tier_name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(tier) => format!(
                "Deployments are frozen: this SLO is in the \"{tier}\" tier of its error budget policy, which freezes deployments."
            ),
            None => "Deployments are frozen by this SLO's error budget policy.".to_string(),
        };
        return ReleaseCheckDecision {
            verdict: ReleaseCheckVerdict::Fail,
            is_safe_to_continue: false,
            reason,
        };
    }

    // Step 2: sufficient data check
    if sli_type.is_event_sli() {
        let total = measurement.total_request_count.unwrap_or(0);
        let noun = if sli_type == SliType::Metric {
            "event"
        } else {
            "request"
        };
        let ver_suffix = options
            .service_version
            .as_deref()
            .map(|v| format!(" of version {v}"))
            .unwrap_or_default();

        if total < options.minimum_request_count {
            return ReleaseCheckDecision {
                verdict: ReleaseCheckVerdict::NotEnoughData,
                is_safe_to_continue: false,
                reason: format!(
                    "Only {total} {noun}{}{ver_suffix} in the last {window_label}, and this check needs at least {} {noun}{} to judge.",
                    if total == 1 { "" } else { "s" },
                    options.minimum_request_count,
                    if options.minimum_request_count == 1 { "" } else { "s" }
                ),
            };
        }
        if total == 0 {
            return ReleaseCheckDecision {
                verdict: ReleaseCheckVerdict::Pass,
                is_safe_to_continue: true,
                reason: format!(
                    "No {noun}s{ver_suffix} in the last {window_label}, so nothing burned the error budget."
                ),
            };
        }
    } else if measurement.measured_seconds.unwrap_or(0.0) <= 0.0 {
        return ReleaseCheckDecision {
            verdict: ReleaseCheckVerdict::NotEnoughData,
            is_safe_to_continue: false,
            reason: format!(
                "This SLO's monitors recorded no status in the last {window_label}, so there is nothing to judge."
            ),
        };
    }

    // Step 3: burn rate comparison (unrounded float!)
    let sli_suffix = match measurement.sli_percentage {
        Some(pct) => format!(" (SLI {pct:.3}% against the {target_percentage:.3}% target)"),
        None => String::new(),
    };
    if measurement.burn_rate > options.max_burn_rate {
        return ReleaseCheckDecision {
            verdict: ReleaseCheckVerdict::Fail,
            is_safe_to_continue: false,
            reason: format!(
                "The last {window_label} burned the error budget at {:.2}x, faster than the {:.2}x this check allows{sli_suffix}.",
                measurement.burn_rate, options.max_burn_rate
            ),
        };
    }

    // Step 4: pass
    ReleaseCheckDecision {
        verdict: ReleaseCheckVerdict::Pass,
        is_safe_to_continue: true,
        reason: format!(
            "The last {window_label} burned the error budget at {:.2}x, within the {:.2}x this check allows{sli_suffix}.",
            measurement.burn_rate, options.max_burn_rate
        ),
    }
}

// ============================================================================
// HTTP Routes
// ============================================================================

/// Builds all SLO, Burn Rate Rule, and Error Budget Policy Tier routes (relative to `/api`).
pub fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route(
            "/service-level-objective/{id}/release-check",
            get(release_check_handler).post(release_check_handler),
        )
        .route(
            "/service-level-objective/{id}/monthly-report",
            get(monthly_report_handler),
        )
        .route(
            "/service-level-objective-burn-rate-rule/recommended-rules",
            post(recommended_rules_handler),
        )
        .route(
            "/service-level-objective-burn-rate-rule/recommended-rules/add",
            post(add_recommended_rules_handler),
        )
        .route(
            "/service-level-objective-burn-rate-rule/recommended-rules/bulk",
            post(bulk_recommended_rules_handler),
        )
        .route(
            "/service-level-objective-burn-rate-rule/recommended-rules/bulk/add",
            post(bulk_add_recommended_rules_handler),
        )
        .route(
            "/service-level-objective-error-budget-policy-tier/recommended-policy",
            post(recommended_policy_handler),
        )
        .route(
            "/service-level-objective-error-budget-policy-tier/recommended-policy/add",
            post(add_recommended_policy_handler),
        )
        .route(
            "/service-level-objective-error-budget-policy-tier/recommended-policy/bulk",
            post(bulk_recommended_policy_handler),
        )
        .route(
            "/service-level-objective-error-budget-policy-tier/recommended-policy/bulk/add",
            post(bulk_add_recommended_policy_handler),
        )
}

async fn release_check_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(slo_id): Path<String>,
    Query(query_params): Query<HashMap<String, String>>,
    body: Option<Json<Value>>,
) -> Result<Response, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "ServiceLevelObjective",
        DatabaseRequestType::Read,
        "Checking a release against an SLO takes a role that can read SLOs.",
    )?;

    let trimmed_id = slo_id.trim();
    if Uuid::parse_str(trimmed_id).is_err() {
        return Err(PlatformError::BadData(
            "The SLO's ID in the address is not a valid ID. Copy it from the SLO's page or its API.".to_string(),
        ));
    }

    let mut merged = Map::new();
    for (k, v) in query_params {
        merged.insert(k, Value::String(v));
    }
    if let Some(Json(Value::Object(body_map))) = body {
        for (k, v) in body_map {
            merged.insert(k, v);
        }
    }

    let options = parse_release_check_options(&merged)?;
    let slo = state
        .store
        .get_slo(&project_id, trimmed_id)
        .await?
        .ok_or_else(|| {
            PlatformError::NotFound(
                "Service Level Objective not found. Check the SLO's ID, and that it belongs to the project you are signed in to.".to_string(),
            )
        })?;

    validate_target_percentage(slo.target_percentage)?;

    let now = state.config.now();
    let window_start = now - Duration::minutes(i64::from(options.window_in_minutes));
    let measurement = measure_slo_window(
        &slo,
        window_start,
        now,
        now,
        options.service_version.as_deref(),
    )?;

    let decision = decide_release_check(
        slo.sli_type,
        slo.target_percentage,
        &options,
        &measurement,
        slo.deployments_allowed,
        slo.active_policy_tier_name.as_deref(),
    );

    let mut payload = json!({
        "isSafeToContinue": decision.is_safe_to_continue,
        "verdict": decision.verdict,
        "reason": decision.reason,
        "sloId": slo.id,
        "sloName": slo.name,
        "sliType": slo.sli_type,
        "targetPercentage": slo.target_percentage,
        "windowInMinutes": options.window_in_minutes,
        "maxBurnRate": options.max_burn_rate,
        "burnRate": measurement.burn_rate,
        "sliPercentage": measurement.sli_percentage,
        "deploymentsAllowed": slo.deployments_allowed,
        "errorBudgetPolicyTier": slo.active_policy_tier_name,
        "sloStatus": slo.status,
        "checkedAt": now.to_rfc3339(),
    });

    // `payload` is an object literal, so indexing it inserts.
    if slo.sli_type.is_event_sli() {
        payload["goodRequestCount"] = json!(measurement.good_request_count.unwrap_or(0));
        payload["totalRequestCount"] = json!(measurement.total_request_count.unwrap_or(0));
        payload["minimumRequestCount"] = json!(options.minimum_request_count);
        payload["serviceVersion"] = json!(options.service_version);
    }

    if options.fail_with_status_code && !decision.is_safe_to_continue {
        return Err(PlatformError::PreconditionFailed(payload));
    }

    Ok((StatusCode::OK, Json(payload)).into_response())
}

fn measure_slo_window(
    slo: &SloRecord,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    now: DateTime<Utc>,
    service_version: Option<&str>,
) -> Result<ReleaseCheckMeasurement, PlatformError> {
    if slo.sli_type.is_event_sli() {
        let ev = compute_event_sli(
            &slo.event_buckets,
            window_start,
            window_end,
            service_version,
        );
        let bad = ev.total_count.saturating_sub(ev.good_count) as f64;
        let burn_rate = compute_burn_rate(bad, ev.total_count as f64, slo.target_percentage)?;
        Ok(ReleaseCheckMeasurement {
            burn_rate,
            sli_percentage: ev.sli_percentage,
            good_request_count: Some(ev.good_count),
            total_request_count: Some(ev.total_count),
            measured_seconds: None,
        })
    } else {
        let time_sli = compute_time_sli(TimeSliInput {
            monitor_ids: &slo.monitor_ids,
            timelines: &slo.monitor_timelines,
            downtime_status_ids: &slo.downtime_status_ids,
            first_measured_at: &slo.monitor_first_measured_at,
            window_start,
            window_end,
            now,
            mode: slo.multi_monitor_mode,
        });
        let burn_rate = compute_burn_rate(
            time_sli.bad_seconds,
            time_sli.total_seconds,
            slo.target_percentage,
        )?;
        Ok(ReleaseCheckMeasurement {
            burn_rate,
            sli_percentage: (time_sli.total_seconds > 0.0).then_some(time_sli.sli_percentage),
            good_request_count: None,
            total_request_count: None,
            measured_seconds: Some(time_sli.total_seconds),
        })
    }
}

/// The months a monthly report asks for, as `parseSloMonthlyReportPeriod`
/// reads its query: the last `months` (1 to 24, the current one included),
/// or one calendar `year` from 2000 to the year after this one (in UTC); the
/// last 12 months when neither is given.
#[derive(Debug, Clone, Copy)]
enum ReportPeriod {
    LastMonths(u32),
    Year(i32),
}

const REPORT_MONTHS_MESSAGE: &str = "The months option must be a whole number from 1 to 24: how many months the report covers, ending with the current month.";
const REPORT_YEAR_MESSAGE: &str =
    "The year option must be a calendar year from 2000 to this year, such as 2025.";
const REPORT_BOTH_MESSAGE: &str = "Ask for either months or year, not both: months covers the last few months, and year one calendar year.";

fn parse_report_period(
    query: &HashMap<String, String>,
    now: DateTime<Utc>,
) -> Result<ReportPeriod, PlatformError> {
    // readWholeNumber: digits, with spaces around them allowed.
    let whole_number = |value: &String| value.trim().parse::<u64>().ok();
    let given = |key: &str| query.get(key).filter(|value| !value.is_empty());
    match (given("months"), given("year")) {
        (Some(_), Some(_)) => Err(PlatformError::BadData(REPORT_BOTH_MESSAGE.to_string())),
        (None, Some(year)) => whole_number(year)
            .and_then(|year| i32::try_from(year).ok())
            .filter(|year| (2000..=now.year() + 1).contains(year))
            .map(ReportPeriod::Year)
            .ok_or_else(|| PlatformError::BadData(REPORT_YEAR_MESSAGE.to_string())),
        (Some(months), None) => whole_number(months)
            .and_then(|months| u32::try_from(months).ok())
            .filter(|months| (1..=24).contains(months))
            .map(ReportPeriod::LastMonths)
            .ok_or_else(|| PlatformError::BadData(REPORT_MONTHS_MESSAGE.to_string())),
        (None, None) => Ok(ReportPeriod::LastMonths(12)),
    }
}

/// The zone a report's months are cut in, as `getSloMonthlyReportTimezone`:
/// the SLO's own, trimmed, or UTC when it has none or names one that is not
/// known.
fn report_timezone(timezone: Option<&str>) -> Tz {
    find_zone(timezone.unwrap_or("").trim()).unwrap_or(Tz::UTC)
}

/// A report's months, oldest first, as `getSloReportMonths` lists them: from
/// the first month of the period, each a month of wall time after the one
/// before, up to the month `now` is in - a month that has not started is
/// left out.
fn report_months(
    period: ReportPeriod,
    tz: Tz,
    now: DateTime<Utc>,
) -> Vec<(DateTime<Tz>, DateTime<Tz>)> {
    let this_month = month_start(tz, now);
    let (first, count) = match period {
        ReportPeriod::LastMonths(months) => {
            let wall = this_month
                .naive_local()
                .checked_sub_months(Months::new(months.saturating_sub(1)))
                .unwrap_or(this_month.naive_local());
            let first = resolve_wall_time(tz, wall, Some(this_month.offset().fix()));
            (first, months)
        }
        ReportPeriod::Year(year) => {
            // A year from 2000 to next year always has a 1 January.
            let january = NaiveDate::from_ymd_opt(year, 1, 1).unwrap_or_default();
            (
                resolve_wall_time(tz, january.and_time(NaiveTime::MIN), None),
                12,
            )
        }
    };
    (0..count)
        .map_while(|index| add_months(first, index).zip(add_months(first, index + 1)))
        .take_while(|(start, _)| start.with_timezone(&Utc) <= now)
        .collect()
}

async fn monthly_report_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(slo_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "ServiceLevelObjective",
        DatabaseRequestType::Read,
        "Reading an SLO's monthly report takes a role that can read SLOs.",
    )?;

    let trimmed_id = slo_id.trim();
    if Uuid::parse_str(trimmed_id).is_err() {
        return Err(PlatformError::BadData(
            "The SLO's ID in the address is not a valid ID. Copy it from the SLO's page or its API.".to_string(),
        ));
    }

    let now = state.config.now();
    let period = parse_report_period(&query, now)?;

    let slo = state
        .store
        .get_slo(&project_id, trimmed_id)
        .await?
        .ok_or_else(|| {
            PlatformError::NotFound(
                "Service Level Objective not found. Check the SLO's ID, and that it belongs to the project you are signed in to.".to_string(),
            )
        })?;
    validate_target_percentage(slo.target_percentage)?;

    let tz = report_timezone(slo.timezone.as_deref());
    let tz_name = tz.name();
    let months = report_months(period, tz, now);
    let mut months_json = Vec::with_capacity(months.len());
    let mut sum_bad = 0.0;
    let mut sum_total = 0.0;

    for (start, end) in months {
        let win = CalendarMonthWindow {
            start_date: start.with_timezone(&Utc),
            end_date: end.with_timezone(&Utc),
            total_seconds_in_full_period: (end - start).num_milliseconds() as f64 / 1000.0,
        };
        let (bad, total, sli_pct) = if slo.sli_type.is_event_sli() {
            let ev = compute_event_sli(&slo.event_buckets, win.start_date, win.end_date, None);
            (
                ev.total_count.saturating_sub(ev.good_count) as f64,
                ev.total_count as f64,
                ev.sli_percentage.unwrap_or(100.0),
            )
        } else {
            let res = compute_time_sli(TimeSliInput {
                monitor_ids: &slo.monitor_ids,
                timelines: &slo.monitor_timelines,
                downtime_status_ids: &slo.downtime_status_ids,
                first_measured_at: &slo.monitor_first_measured_at,
                window_start: win.start_date,
                window_end: win.end_date,
                now,
                mode: slo.multi_monitor_mode,
            });
            (res.bad_seconds, res.total_seconds, res.sli_percentage)
        };
        let denominator =
            if slo.window_type == SloWindowType::CalendarMonth && !slo.sli_type.is_event_sli() {
                win.total_seconds_in_full_period
            } else {
                total
            };
        let budget = compute_error_budget(Some(bad), None, denominator, slo.target_percentage)?;
        sum_bad += bad;
        sum_total += total;
        let local_start = win.start_date.with_timezone(&tz);
        months_json.push(json!({
            "year": local_start.year(),
            "month": local_start.month(),
            "startDate": win.start_date.to_rfc3339(),
            "endDate": win.end_date.to_rfc3339(),
            "totalSecondsInFullPeriod": win.total_seconds_in_full_period,
            "sliPercentage": sli_pct,
            "sliDisplayPercentage": round_for_display(sli_pct, 3),
            "budgetRemainingPercentage": budget.budget_remaining_percentage,
            "met": sli_pct >= slo.target_percentage,
        }));
    }

    let overall_sli = if sum_total > 0.0 {
        ((sum_total - sum_bad) / sum_total) * 100.0
    } else {
        100.0
    };
    let monitors: Vec<Value> = slo
        .monitor_ids
        .iter()
        .map(|mid| {
            json!({
                "monitorId": mid,
                "name": slo.monitor_names.get(mid).map(String::as_str).unwrap_or(""),
            })
        })
        .collect();

    Ok(Json(json!({
        "sloId": slo.id,
        "sloName": slo.name,
        "targetPercentage": slo.target_percentage,
        "timezone": tz_name,
        "months": months_json,
        "total": {
            "bad": sum_bad,
            "total": sum_total,
            "sliPercentage": overall_sli,
            "sliDisplayPercentage": round_for_display(overall_sli, 3),
        },
        "monitors": monitors,
    })))
}

async fn recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = state
        .store
        .get_slo(&project_id, &slo_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;
    let existing = state.store.list_burn_rate_rules(&slo.id).await?;
    let recommended = recommended_burn_rate_rules(slo.window_type, slo.window_days);
    let missing = missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing);

    Ok(Json(json!({
        "serviceLevelObjectiveId": slo.id,
        "recommended": recommended,
        "missing": missing,
        "existingCount": existing.len(),
    })))
}

async fn add_recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state.assert_product_is_on(ProductKey::Slos).await?;
    assert_can_write(&principal)?;
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = state
        .store
        .get_slo(&project_id, &slo_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;

    let existing = state.store.list_burn_rate_rules(&slo.id).await?;
    let missing = missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing);
    let created: Vec<SloBurnRateRuleRecord> = missing
        .into_iter()
        .map(|r| SloBurnRateRuleRecord {
            id: Uuid::new_v4().to_string(),
            slo_id: slo.id.clone(),
            project_id: project_id.clone(),
            name: r.name,
            budget_percentage: r.budget_percentage,
            burn_rate_threshold: r.burn_rate_threshold,
            long_window_in_minutes: r.long_window_in_minutes,
            short_window_in_minutes: r.short_window_in_minutes,
            refire_suppression_minutes: r.refire_suppression_minutes,
            alert_severity: r.alert_severity,
            is_enabled: true,
        })
        .collect();
    let added_count = created.len();
    state.store.add_burn_rate_rules(created.clone()).await?;

    Ok(Json(json!({
        "serviceLevelObjectiveId": slo.id,
        "addedCount": added_count,
        "added": created,
    })))
}

async fn bulk_recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let Some(slo) = state.store.get_slo(&project_id, &slo_id).await? else {
            results.push(refused_bulk_result(&slo_id, "rules"));
            continue;
        };
        let existing = state.store.list_burn_rate_rules(&slo.id).await?;
        let missing =
            missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing);
        let status = if missing.is_empty() {
            "NothingMissing"
        } else {
            "Missing"
        };
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "rules": missing,
            "message": null,
        }));
    }
    Ok(Json(json!({ "results": results })))
}

async fn bulk_add_recommended_rules_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state.assert_product_is_on(ProductKey::Slos).await?;
    assert_can_write(&principal)?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let Some(slo) = state.store.get_slo(&project_id, &slo_id).await? else {
            results.push(refused_bulk_result(&slo_id, "rules"));
            continue;
        };
        let existing = state.store.list_burn_rate_rules(&slo.id).await?;
        let created: Vec<SloBurnRateRuleRecord> =
            missing_recommended_burn_rate_rules(slo.window_type, slo.window_days, &existing)
                .into_iter()
                .map(|r| SloBurnRateRuleRecord {
                    id: Uuid::new_v4().to_string(),
                    slo_id: slo.id.clone(),
                    project_id: project_id.clone(),
                    name: r.name,
                    budget_percentage: r.budget_percentage,
                    burn_rate_threshold: r.burn_rate_threshold,
                    long_window_in_minutes: r.long_window_in_minutes,
                    short_window_in_minutes: r.short_window_in_minutes,
                    refire_suppression_minutes: r.refire_suppression_minutes,
                    alert_severity: r.alert_severity,
                    is_enabled: true,
                })
                .collect();
        let status = if created.is_empty() {
            "NothingMissing"
        } else {
            "Added"
        };
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "rules": created,
            "message": null,
        }));
        state.store.add_burn_rate_rules(created).await?;
    }
    Ok(Json(json!({ "results": results })))
}

async fn recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = state
        .store
        .get_slo(&project_id, &slo_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;
    let existing = state.store.list_policy_tiers(&slo.id).await?;
    let recommended = recommended_policy_tiers();
    let missing = missing_recommended_policy_tiers(&existing);

    Ok(Json(json!({
        "serviceLevelObjectiveId": slo.id,
        "recommended": recommended,
        "missing": missing,
        "existingCount": existing.len(),
    })))
}

async fn add_recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state.assert_product_is_on(ProductKey::Slos).await?;
    assert_can_write(&principal)?;
    let slo_id = required_body_string(&body, "serviceLevelObjectiveId")?;
    let slo = state
        .store
        .get_slo(&project_id, &slo_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Service Level Objective not found.".to_string()))?;

    let existing = state.store.list_policy_tiers(&slo.id).await?;
    let missing = missing_recommended_policy_tiers(&existing);
    let created: Vec<SloErrorBudgetPolicyTierRecord> = missing
        .into_iter()
        .map(|t| SloErrorBudgetPolicyTierRecord {
            id: Uuid::new_v4().to_string(),
            slo_id: slo.id.clone(),
            project_id: project_id.clone(),
            name: t.name,
            threshold_percentage: t.threshold_percentage,
            what_we_do: t.what_we_do,
            freezes_deployments: t.freezes_deployments,
        })
        .collect();
    let added_count = created.len();
    state.store.add_policy_tiers(created.clone()).await?;

    Ok(Json(json!({
        "serviceLevelObjectiveId": slo.id,
        "addedCount": added_count,
        "added": created,
    })))
}

async fn bulk_recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let Some(slo) = state.store.get_slo(&project_id, &slo_id).await? else {
            results.push(refused_bulk_result(&slo_id, "tiers"));
            continue;
        };
        let existing = state.store.list_policy_tiers(&slo.id).await?;
        let missing = missing_recommended_policy_tiers(&existing);
        let status = if missing.is_empty() {
            "NothingMissing"
        } else {
            "Missing"
        };
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "tiers": missing,
            "message": null,
        }));
    }
    Ok(Json(json!({ "results": results })))
}

async fn bulk_add_recommended_policy_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state.assert_product_is_on(ProductKey::Slos).await?;
    assert_can_write(&principal)?;
    let slo_ids = read_bulk_slo_ids(&body)?;
    let mut results = Vec::with_capacity(slo_ids.len());
    for slo_id in slo_ids {
        let Some(slo) = state.store.get_slo(&project_id, &slo_id).await? else {
            results.push(refused_bulk_result(&slo_id, "tiers"));
            continue;
        };
        let existing = state.store.list_policy_tiers(&slo.id).await?;
        let created: Vec<SloErrorBudgetPolicyTierRecord> =
            missing_recommended_policy_tiers(&existing)
                .into_iter()
                .map(|t| SloErrorBudgetPolicyTierRecord {
                    id: Uuid::new_v4().to_string(),
                    slo_id: slo.id.clone(),
                    project_id: project_id.clone(),
                    name: t.name,
                    threshold_percentage: t.threshold_percentage,
                    what_we_do: t.what_we_do,
                    freezes_deployments: t.freezes_deployments,
                })
                .collect();
        let status = if created.is_empty() {
            "NothingMissing"
        } else {
            "Added"
        };
        results.push(json!({
            "serviceLevelObjectiveId": slo_id,
            "status": status,
            "tiers": created,
            "message": null,
        }));
        state.store.add_policy_tiers(created).await?;
    }
    Ok(Json(json!({ "results": results })))
}

fn required_body_string(body: &Value, key: &str) -> Result<String, PlatformError> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| PlatformError::BadData(format!("{key} is required.")))
}

/// The most SLOs one bulk request names, as
/// SLO_RECOMMENDED_BURN_RATE_RULES_BULK_MAX_SLOS.
const SLO_BULK_MAX_SLOS: usize = 100;
const SLO_BULK_NO_IDS_MESSAGE: &str =
    "serviceLevelObjectiveIds must be a list of Service Level Objective IDs.";

/// The SLOs a bulk request names, as `readServiceLevelObjectiveIds` reads
/// them: a list of one to 100 SLO IDs, counted as sent, each named once -
/// trimmed, and in any case - in the order first named. Anything else is a
/// 400.
fn read_bulk_slo_ids(body: &Value) -> Result<Vec<String>, PlatformError> {
    let no_ids = || PlatformError::BadData(SLO_BULK_NO_IDS_MESSAGE.to_string());
    let entries = body
        .get("serviceLevelObjectiveIds")
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty())
        .ok_or_else(no_ids)?;
    if entries.len() > SLO_BULK_MAX_SLOS {
        return Err(PlatformError::BadData(format!(
            "serviceLevelObjectiveIds can name at most {SLO_BULK_MAX_SLOS} SLOs. Send the rest in another request."
        )));
    }
    let mut ids: Vec<String> = Vec::with_capacity(entries.len());
    for entry in entries {
        let id = entry
            .as_str()
            .map(str::trim)
            .filter(|id| Uuid::parse_str(id).is_ok())
            .ok_or_else(no_ids)?;
        if !ids.iter().any(|seen| seen.eq_ignore_ascii_case(id)) {
            ids.push(id.to_string());
        }
    }
    Ok(ids)
}

/// A bulk result for an SLO the caller cannot find - another project's
/// included, which says nothing about it: Refused, nothing to add.
fn refused_bulk_result(slo_id: &str, items_key: &str) -> Value {
    let mut result = json!({
        "serviceLevelObjectiveId": slo_id,
        "status": "Refused",
        "message": "Service Level Objective not found.",
    });
    result[items_key] = json!([]);
    result
}
