//! AI Insights' metric drift (Node's `MetricDriftDetector`): a stationary gauge or rate metric's
//! mean over the last seven days drifted far from its mean over the seven days before, by metric
//! and the stable entity it was sent for. Both weeks come from the hourly rollup the metric table
//! keeps (`MetricBaselineHourly`), including its `stddevPopMerge` and `quantileBFloat16Merge`
//! states, so high-variance bursty series and near-zero jitter are filtered out; candidate metric
//! metadata is checked against Postgres `"MetricType"` and ClickHouse `MetricItemV3` so monotonic
//! cumulative counters, uptime series, and ephemeral container/pod identities never emit noise.
//! It looks once a day, from 05:00 UTC.
//!
//! A drift is always Low and never routed to a fix: without what the metric means, its
//! direction is neither good nor bad (a 60% drop in latency is a win, in throughput an
//! outage). A look-here, nothing more. Deterministic: no LLM.

use std::collections::{BTreeSet, HashMap};

use async_trait::async_trait;
use ou_db_ch::{ChParamType, QueryGuardrailTier, QuerySettings, Statement, TimeoutOverflowMode};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use super::looks::LookSchedule;
use super::{
    to_fixed, DetectorContext, InsightCandidate, InsightDetector, METRIC_DRIFT, SEVERITY_LOW,
};

/// The samples each week needs in a cell before the two means compare
/// (`METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW`).
pub const METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW: f64 = 100.0;

/// The relative change of the mean that counts as drift (`METRIC_DRIFT_MIN_RELATIVE_CHANGE`).
pub const METRIC_DRIFT_MIN_RELATIVE_CHANGE: f64 = 0.5;

/// Minimum statistical separation (`|recent_mean - prior_mean| / reference_stddev`) required when a
/// series has non-zero variance, preventing noisy or bursty series from triggering on mean ratio
/// alone.
pub const METRIC_DRIFT_MIN_STDDEV_SEPARATION: f64 = 1.0;

/// Minimum prior-week baseline magnitude as a fraction of the metric's unit-aware noise floor,
/// preventing near-zero baselines from blowing up relative percentages.
const METRIC_DRIFT_BASELINE_FLOOR_FRACTION: f64 = 0.25;

/// The findings of a look, the biggest movers first (`METRIC_DRIFT_MAX_INSIGHTS`).
pub const METRIC_DRIFT_MAX_INSIGHTS: usize = 5;

/// The rows read of each week, by sample count (`DRIFT_MAX_ROWS_PER_WINDOW`).
pub const METRIC_DRIFT_ROWS_PER_WINDOW: usize = 500;

/// The hour (UTC) of its one look a day (`METRIC_DRIFT_SCAN_HOUR_IN_UTC`): an hour before
/// DataDrift's.
pub const METRIC_DRIFT_SCAN_HOUR_IN_UTC: i64 = 5;

/// Once a day, from 05:00 UTC (`METRIC_DRIFT_LOOK`).
pub const METRIC_DRIFT_LOOK: LookSchedule = LookSchedule {
    every_minutes: 24 * 60,
    offset_minutes: METRIC_DRIFT_SCAN_HOUR_IN_UTC * 60,
};

/// How long each week's read may run (`INTERACTIVE_READ_TIME_LIMIT`).
const READ_TIME_LIMIT_SECONDS: u32 = 45;

/// Which week a row is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriftWeek {
    /// The last seven days, today included.
    Recent,
    /// The seven days before them.
    Prior,
}

/// One metric's summary statistics over one week, for one entity (`MetricDriftWindowRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricDriftWindowRow {
    pub name: String,
    pub primary_entity_id: String,
    pub mean: f64,
    pub sample_count: f64,
    /// Population standard deviation from `MetricBaselineHourly` (`stddevPopMerge(stddevState)`).
    pub stddev: f64,
    /// Median from `MetricBaselineHourly` (`quantileBFloat16Merge(0.5)(medianState)`).
    pub median: Option<f64>,
    /// 95th percentile from `MetricBaselineHourly` (`quantileBFloat16Merge(0.95)(p95State)`).
    pub p95: Option<f64>,
    pub week: DriftWeek,
}

/// Catalog and ingest metadata for a `(metric_name, primary_entity_id)` cell, combining
/// PostgreSQL `"MetricType"` (`unit`, `isMonotonic`, `aggregationTemporality`) with ClickHouse
/// `MetricItemV3` semantics and container/pod workload linkage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricSeriesMetadata {
    pub unit: Option<String>,
    pub metric_point_type: Option<String>,
    pub is_monotonic: Option<bool>,
    pub aggregation_temporality: Option<String>,
    pub primary_entity_type: Option<String>,
    pub has_container_or_pod_key: bool,
    pub has_stable_workload: bool,
    pub entity_is_container_or_pod: bool,
}

/// A metric that drifted (`MetricDriftFinding`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricDriftFinding {
    pub metric_name: String,
    pub primary_entity_id: String,
    pub recent_mean: f64,
    pub prior_mean: f64,
    /// Signed: (recent - prior) / |prior|. Positive: the mean went up.
    pub relative_change: f64,
    pub recent_sample_count: f64,
    pub prior_sample_count: f64,
    pub prior_stddev: Option<f64>,
    pub recent_stddev: Option<f64>,
    pub stddev_separation: Option<f64>,
}

fn sanitize_non_negative(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

fn has_bounded_suffix(lower: &str, suffix: &str) -> bool {
    if lower == suffix {
        return true;
    }
    lower.strip_suffix(suffix).is_some_and(|prefix| {
        prefix.ends_with('.') || prefix.ends_with('_') || prefix.ends_with('-')
    })
}

fn has_token(lower: &str, token: &str) -> bool {
    lower.split(['.', '_', '-', '/']).any(|part| part == token)
}

/// Returns true when a metric name identifies a monotonic cumulative counter, uptime clock,
/// or boot/start timestamp that drifts upward by definition rather than representing a
/// stationary gauge or rate.
pub fn is_non_stationary_metric_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    // Uptime, age, and process/host start timestamps grow linearly with wall-clock time.
    // Match terminal forms so stationary availability gauges like `monitor.uptime.percent`
    // or `service.uptime.ratio` are preserved.
    const NON_STATIONARY_SUFFIXES: &[&str] = &[
        "uptime",
        "uptime_seconds",
        "uptime.seconds",
        "uptime_ms",
        "uptime.ms",
        "uptime_millis",
        "uptime_nanos",
        "age",
        "age_seconds",
        "age.seconds",
        "age_ms",
        "age.ms",
        "boot_time",
        "boot.time",
        "boot_time_seconds",
        "start_time",
        "start.time",
        "start_time_seconds",
        "created_timestamp",
        "creation_timestamp",
        "create_time",
        "created_time",
        // Cumulative counter conventions (Prometheus, OTel, Docker, cgroup, host).
        "total",
        "cumulative",
        "restarts",
        "restart_count",
        "restarts_count",
        "throttled_periods",
        "throttled_time",
        "cpu.time",
        "cpu_time",
        "cpu_time_seconds",
        "cpu_seconds",
        "cpu.usage.system",
        "cpu.usage.usermode",
        "cpu.usage.kernelmode",
        "cpu.usage.percpu",
    ];
    NON_STATIONARY_SUFFIXES
        .iter()
        .any(|suffix| has_bounded_suffix(&lower, suffix))
}

fn is_delta_temporality(temporality: Option<&str>) -> bool {
    temporality.is_some_and(|t| t.to_ascii_lowercase().contains("delta"))
}

fn is_cumulative_temporality(temporality: Option<&str>) -> bool {
    temporality.is_some_and(|t| t.to_ascii_lowercase().contains("cumulative"))
}

/// Returns true when catalog or ingest metadata classifies a series as monotonic/cumulative
/// rather than a stationary gauge or per-interval delta/rate.
pub fn is_monotonic_or_cumulative_metadata(meta: &MetricSeriesMetadata) -> bool {
    let is_delta = is_delta_temporality(meta.aggregation_temporality.as_deref());
    let is_cumulative = is_cumulative_temporality(meta.aggregation_temporality.as_deref());

    // Monotonic counters without Delta temporality accumulate forever.
    if meta.is_monotonic == Some(true) && !is_delta {
        return true;
    }

    let point_type = meta
        .metric_point_type
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();

    // Cumulative Sum without explicit non-monotonic UpDownCounter semantics.
    if point_type.eq_ignore_ascii_case("sum") && is_cumulative && meta.is_monotonic != Some(false) {
        return true;
    }

    // Cumulative Histogram / ExponentialHistogram rows contribute their ever-growing `sum`
    // column into `MetricBaselineHourly`.
    if (point_type.eq_ignore_ascii_case("histogram")
        || point_type.eq_ignore_ascii_case("exponentialhistogram"))
        && is_cumulative
    {
        return true;
    }

    false
}

/// Returns true when `entity_id` itself is an ephemeral container ID or Kubernetes ReplicaSet pod
/// name rather than a stable service, host, or workload entity.
pub fn is_ephemeral_entity_id(entity_id: &str) -> bool {
    let trimmed = entity_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const EPHEMERAL_PREFIXES: &[&str] = &[
        "docker://",
        "containerd://",
        "cri-o://",
        "podman://",
        "container:",
        "pod:",
        "k8s-pod:",
        "k8s.pod:",
        "pod/",
    ];
    if EPHEMERAL_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return true;
    }

    // Full 64-char hex OCI/Docker container ID.
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return true;
    }

    // Short 12-char lowercase hex Docker container ID (contains at least one digit so
    // plain 12-letter English words aren't matched).
    if trimmed.len() == 12
        && trimmed
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && trimmed.bytes().any(|b| b.is_ascii_digit())
    {
        return true;
    }

    // Kubernetes Deployment ReplicaSet pod name: `<deployment>-<7..10 hash>-<5 suffix>`.
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() >= 3 {
        let pod_suffix = parts[parts.len() - 1];
        let rs_hash = parts[parts.len() - 2];
        let has_prefix = parts[..parts.len() - 2].iter().any(|p| !p.is_empty());
        let valid_rs_hash = (7..=10).contains(&rs_hash.len())
            && rs_hash
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z'))
            && rs_hash.bytes().any(|b| b.is_ascii_digit())
            && rs_hash.bytes().any(|b| b.is_ascii_lowercase());
        let valid_pod_suffix = pod_suffix.len() == 5
            && pod_suffix
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z'));
        if has_prefix && valid_rs_hash && valid_pod_suffix {
            return true;
        }
    }

    false
}

/// Returns true when metadata marks a series as belonging to an ephemeral container or pod
/// without a stable service/deployment/compose workload identity.
pub fn is_ephemeral_container_or_pod_metadata(meta: &MetricSeriesMetadata) -> bool {
    if meta.entity_is_container_or_pod {
        return true;
    }
    if let Some(entity_type) = meta.primary_entity_type.as_deref() {
        let trimmed = entity_type.trim();
        if trimmed.eq_ignore_ascii_case("container")
            || trimmed.eq_ignore_ascii_case("kubernetespod")
            || trimmed.eq_ignore_ascii_case("pod")
        {
            return true;
        }
    }
    meta.has_container_or_pod_key && !meta.has_stable_workload
}

fn is_memory_or_storage_name(lower: &str) -> bool {
    const TOKENS: &[&str] = &[
        "memory",
        "mem",
        "disk",
        "filesystem",
        "fs",
        "storage",
        "heap",
        "rss",
        "swap",
        "cache",
    ];
    TOKENS.iter().any(|token| has_token(lower, token))
}

fn is_ratio_or_utilization_name(lower: &str) -> bool {
    const TOKENS: &[&str] = &["utilization", "ratio", "fraction"];
    TOKENS.iter().any(|token| has_token(lower, token))
}

/// Unit-aware minimum absolute delta required for a week-over-week mean shift to count as drift
/// rather than idle or near-zero measurement jitter.
pub fn min_absolute_delta(metric_name: &str, unit: Option<&str>) -> f64 {
    let lower_name = metric_name.trim().to_ascii_lowercase();
    if let Some(raw_unit) = unit.map(str::trim).filter(|u| !u.is_empty()) {
        let lower_unit = raw_unit.to_ascii_lowercase();
        if matches!(lower_unit.as_str(), "%" | "percent" | "pct") {
            return 5.0;
        }
        if lower_unit == "ratio" || (raw_unit == "1" && is_ratio_or_utilization_name(&lower_name)) {
            return 0.05;
        }
        if matches!(lower_unit.as_str(), "ns" | "nanoseconds" | "nanosecond") {
            return 1_000_000.0;
        }
        if matches!(
            lower_unit.as_str(),
            "us" | "µs" | "μs" | "microseconds" | "microsecond"
        ) {
            return 1_000.0;
        }
        if matches!(lower_unit.as_str(), "ms" | "milliseconds" | "millisecond") {
            return 5.0;
        }
        if matches!(lower_unit.as_str(), "s" | "sec" | "seconds" | "second") {
            return 0.01;
        }
        if matches!(lower_unit.as_str(), "m" | "min" | "minutes" | "minute") {
            return 0.1;
        }
        if matches!(lower_unit.as_str(), "h" | "hr" | "hours" | "hour") {
            return 0.05;
        }
        if matches!(raw_unit, "By" | "B") || matches!(lower_unit.as_str(), "byte" | "bytes") {
            return if is_memory_or_storage_name(&lower_name) {
                1_048_576.0
            } else {
                1_024.0
            };
        }
        if matches!(raw_unit, "KiBy" | "KiB" | "kBy" | "KB") || lower_unit == "kilobytes" {
            return if is_memory_or_storage_name(&lower_name) {
                1_024.0
            } else {
                1.0
            };
        }
        if matches!(raw_unit, "MiBy" | "MiB" | "MBy" | "MB") || lower_unit == "megabytes" {
            return 1.0;
        }
        if matches!(raw_unit, "GiBy" | "GiB" | "GBy" | "GB") || lower_unit == "gigabytes" {
            return 0.05;
        }
        if lower_unit.ends_with("/s") {
            return 0.5;
        }
    }

    if has_token(&lower_name, "percent") || has_token(&lower_name, "pct") {
        return 5.0;
    }
    if is_ratio_or_utilization_name(&lower_name) {
        return 0.05;
    }
    if has_bounded_suffix(&lower_name, "ms")
        || has_bounded_suffix(&lower_name, "millis")
        || has_bounded_suffix(&lower_name, "milliseconds")
    {
        return 5.0;
    }
    if has_bounded_suffix(&lower_name, "seconds") || has_bounded_suffix(&lower_name, "sec") {
        return 0.01;
    }
    if has_bounded_suffix(&lower_name, "bytes") {
        return if is_memory_or_storage_name(&lower_name) {
            1_048_576.0
        } else {
            1_024.0
        };
    }

    1.0
}

fn quantile_shifted(
    recent_q: f64,
    prior_q: f64,
    mean_delta: f64,
    min_relative_change: f64,
    abs_floor: f64,
) -> bool {
    let delta = recent_q - prior_q;
    if delta * mean_delta <= 0.0 {
        return false;
    }
    let abs_q_delta = delta.abs();
    if abs_q_delta < abs_floor * 0.5 {
        return false;
    }
    let denom = prior_q.abs().max(abs_floor);
    abs_q_delta / denom >= min_relative_change * 0.25
}

fn effective_sensitivity(sensitivity_multiplier: f64) -> f64 {
    if sensitivity_multiplier.is_finite() && sensitivity_multiplier > 1.0 {
        sensitivity_multiplier
    } else {
        1.0
    }
}

/// Evaluates week-over-week metric drift without external catalog metadata (applying name,
/// entity-ID, noise-floor, stddev separation, and quantile checks).
pub fn evaluate_metric_drift(
    rows: &[MetricDriftWindowRow],
    sensitivity_multiplier: f64,
) -> Vec<MetricDriftFinding> {
    let empty: HashMap<(String, String), MetricSeriesMetadata> = HashMap::new();
    evaluate_metric_drift_with_metadata(rows, &empty, sensitivity_multiplier)
}

/// `evaluateDrift`: each cell's two weeks paired, with enough samples in both, excluding
/// monotonic/cumulative counters, uptime series, ephemeral container/pod entities, near-zero
/// jitter, and high-variance bursty series whose shift is within normal variance. Returns the
/// biggest movers first, five at most.
pub fn evaluate_metric_drift_with_metadata(
    rows: &[MetricDriftWindowRow],
    metadata: &HashMap<(String, String), MetricSeriesMetadata>,
    sensitivity_multiplier: f64,
) -> Vec<MetricDriftFinding> {
    let sensitivity = effective_sensitivity(sensitivity_multiplier);
    let min_relative_change = METRIC_DRIFT_MIN_RELATIVE_CHANGE * sensitivity;
    let min_stddev_separation = METRIC_DRIFT_MIN_STDDEV_SEPARATION * sensitivity;

    // The cells in the order their recent week was read, as a JavaScript Map keeps them.
    let mut recent: Vec<&MetricDriftWindowRow> = Vec::new();
    let mut recent_at: HashMap<(&str, &str), usize> = HashMap::new();
    let mut prior: HashMap<(&str, &str), &MetricDriftWindowRow> = HashMap::new();
    for row in rows {
        let cell = (row.name.as_str(), row.primary_entity_id.as_str());
        match row.week {
            DriftWeek::Recent => match recent_at.get(&cell) {
                Some(index) => recent[*index] = row,
                None => {
                    recent_at.insert(cell, recent.len());
                    recent.push(row);
                }
            },
            DriftWeek::Prior => {
                prior.insert(cell, row);
            }
        }
    }

    let mut findings: Vec<MetricDriftFinding> = Vec::new();
    for row in recent {
        let Some(before) = prior.get(&(row.name.as_str(), row.primary_entity_id.as_str())) else {
            continue;
        };
        if row.sample_count < METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW
            || before.sample_count < METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW
            || !row.mean.is_finite()
            || !before.mean.is_finite()
            || before.mean == 0.0
        {
            continue;
        }
        if is_non_stationary_metric_name(&row.name)
            || is_ephemeral_entity_id(&row.primary_entity_id)
        {
            continue;
        }
        let meta = metadata.get(&(row.name.clone(), row.primary_entity_id.clone()));
        if let Some(meta) = meta {
            if is_monotonic_or_cumulative_metadata(meta)
                || is_ephemeral_container_or_pod_metadata(meta)
            {
                continue;
            }
        }

        let mean_delta = row.mean - before.mean;
        let abs_delta = mean_delta.abs();
        let abs_floor = min_absolute_delta(&row.name, meta.and_then(|m| m.unit.as_deref()));
        if abs_delta < abs_floor
            || before.mean.abs() < abs_floor * METRIC_DRIFT_BASELINE_FLOOR_FRACTION
        {
            continue;
        }

        let relative_change = mean_delta / before.mean.abs();
        // A change that is no number is no drift.
        if !relative_change.is_finite() || relative_change.abs() < min_relative_change {
            continue;
        }

        let prior_sd = sanitize_non_negative(before.stddev);
        let recent_sd = sanitize_non_negative(row.stddev);
        let pooled_sd = ((prior_sd * prior_sd + recent_sd * recent_sd) / 2.0).sqrt();
        let reference_sd = prior_sd.max(pooled_sd);
        let stddev_separation = if reference_sd > 0.0 {
            let separation = abs_delta / reference_sd;
            if !separation.is_finite() || separation < min_stddev_separation {
                continue;
            }
            Some(separation)
        } else {
            None
        };

        // When quantile states are present from `MetricBaselineHourly`, require that at least one
        // of median or p95 shifted in the same direction as the mean so isolated <5% outlier
        // bursts cannot trigger week-over-week drift.
        if let (Some(rm), Some(pm), Some(rp95), Some(pp95)) =
            (row.median, before.median, row.p95, before.p95)
        {
            let median_moved = quantile_shifted(rm, pm, mean_delta, min_relative_change, abs_floor);
            let p95_moved =
                quantile_shifted(rp95, pp95, mean_delta, min_relative_change, abs_floor);
            if !median_moved && !p95_moved {
                continue;
            }
        }

        findings.push(MetricDriftFinding {
            metric_name: row.name.clone(),
            primary_entity_id: row.primary_entity_id.clone(),
            recent_mean: row.mean,
            prior_mean: before.mean,
            relative_change,
            recent_sample_count: row.sample_count,
            prior_sample_count: before.sample_count,
            prior_stddev: (reference_sd > 0.0).then_some(prior_sd),
            recent_stddev: (reference_sd > 0.0).then_some(recent_sd),
            stddev_separation,
        });
    }

    findings.sort_by(|a, b| {
        b.relative_change
            .abs()
            .total_cmp(&a.relative_change.abs())
            .then_with(|| {
                (a.metric_name.as_str(), a.primary_entity_id.as_str())
                    .cmp(&(b.metric_name.as_str(), b.primary_entity_id.as_str()))
            })
    });
    findings.truncate(METRIC_DRIFT_MAX_INSIGHTS);
    findings
}

/// Shortlists `(name, primary_entity_id)` pairs that pass cheap baseline gates so catalog and
/// `MetricItemV3` metadata lookups only touch potential drift candidates.
fn shortlist_candidates(
    rows: &[MetricDriftWindowRow],
    sensitivity_multiplier: f64,
) -> Vec<(String, String)> {
    let min_relative_change =
        METRIC_DRIFT_MIN_RELATIVE_CHANGE * effective_sensitivity(sensitivity_multiplier);
    let mut prior: HashMap<(&str, &str), &MetricDriftWindowRow> = HashMap::new();
    for row in rows {
        if row.week == DriftWeek::Prior {
            prior.insert((row.name.as_str(), row.primary_entity_id.as_str()), row);
        }
    }
    let mut cells: BTreeSet<(String, String)> = BTreeSet::new();
    for row in rows {
        if row.week != DriftWeek::Recent {
            continue;
        }
        let Some(before) = prior.get(&(row.name.as_str(), row.primary_entity_id.as_str())) else {
            continue;
        };
        if row.sample_count < METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW
            || before.sample_count < METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW
            || !row.mean.is_finite()
            || !before.mean.is_finite()
            || before.mean == 0.0
        {
            continue;
        }
        if is_non_stationary_metric_name(&row.name)
            || is_ephemeral_entity_id(&row.primary_entity_id)
        {
            continue;
        }
        let relative_change = (row.mean - before.mean) / before.mean.abs();
        if !relative_change.is_finite() || relative_change.abs() < min_relative_change {
            continue;
        }
        cells.insert((row.name.clone(), row.primary_entity_id.clone()));
    }
    cells.into_iter().collect()
}

/// `formatChangePercent`: "+62%", "-71%".
pub fn format_change_percent(relative_change: f64) -> String {
    let percent = (relative_change * 100.0 + 0.5).floor();
    let shown = ou_telemetry::inventory::js::js_number_to_string(percent + 0.0);
    if percent >= 0.0 {
        format!("+{shown}%")
    } else {
        format!("{shown}%")
    }
}

/// `buildFingerprint`: one finding per metric and entity.
pub fn metric_drift_fingerprint(metric_name: &str, primary_entity_id: &str) -> String {
    format!("metric-drift:{metric_name}:{primary_entity_id}")
}

fn number(value: f64) -> Value {
    ou_telemetry::inventory::js::js_number_value(value)
}

fn count(value: f64) -> String {
    ou_telemetry::inventory::js::js_number_to_string(value)
}

/// The insight a drift becomes.
pub fn metric_drift_candidate(finding: &MetricDriftFinding) -> InsightCandidate {
    let change = format_change_percent(finding.relative_change);
    let mut lines = vec![
        "**Metric drift detected (week-over-week)**".to_string(),
        String::new(),
        format!("- Metric: `{}`", finding.metric_name),
    ];
    if !finding.primary_entity_id.is_empty() {
        lines.push(format!("- Entity: `{}`", finding.primary_entity_id));
    }
    lines.push(format!(
        "- Recent 7-day mean: {} ({} samples)",
        to_fixed(finding.recent_mean, 4),
        count(finding.recent_sample_count)
    ));
    lines.push(format!(
        "- Prior 7-day mean: {} ({} samples)",
        to_fixed(finding.prior_mean, 4),
        count(finding.prior_sample_count)
    ));
    lines.push(format!("- Relative change: {change}"));
    if let (Some(separation), Some(prior_sd)) = (finding.stddev_separation, finding.prior_stddev) {
        lines.push(format!(
            "- Statistical separation: {}σ (prior stddev {})",
            to_fixed(separation, 2),
            to_fixed(prior_sd, 4)
        ));
    }
    lines.push(String::new());
    lines.push(
        "Direction and goodness are metric-specific — this is a heads-up, not an alarm."
            .to_string(),
    );
    let mut drift = Map::new();
    drift.insert("metricName".to_string(), json!(finding.metric_name));
    if !finding.primary_entity_id.is_empty() {
        drift.insert(
            "primaryEntityId".to_string(),
            json!(finding.primary_entity_id),
        );
    }
    drift.insert("recentWeekMean".to_string(), number(finding.recent_mean));
    drift.insert("priorWeekMean".to_string(), number(finding.prior_mean));
    drift.insert(
        "relativeChangePercent".to_string(),
        number(finding.relative_change * 100.0),
    );
    drift.insert(
        "recentSampleCount".to_string(),
        number(finding.recent_sample_count),
    );
    drift.insert(
        "priorSampleCount".to_string(),
        number(finding.prior_sample_count),
    );
    if let Some(prior_sd) = finding.prior_stddev {
        drift.insert("priorWeekStddev".to_string(), number(prior_sd));
    }
    if let Some(recent_sd) = finding.recent_stddev {
        drift.insert("recentWeekStddev".to_string(), number(recent_sd));
    }
    if let Some(separation) = finding.stddev_separation {
        drift.insert("stddevSeparation".to_string(), number(separation));
    }
    InsightCandidate {
        insight_type: METRIC_DRIFT,
        fingerprint: metric_drift_fingerprint(&finding.metric_name, &finding.primary_entity_id),
        title: format!(
            "Metric drift: {} {change} week-over-week",
            finding.metric_name
        ),
        detail_markdown: lines.join("\n"),
        // Always Low: without what the metric means, a drift is neither good nor bad.
        severity: SEVERITY_LOW,
        evidence: json!({ "metricDrift": Value::Object(drift) }),
        service_name: None,
        resource_id: Uuid::parse_str(&finding.primary_entity_id).ok(),
        telemetry_service_id: None,
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: Some(finding.metric_name.clone()),
    }
}

fn json_text(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn json_optional_text(row: &Value, key: &str) -> Option<String> {
    let value = json_text(row, key);
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn json_finite_f64(row: &Value, key: &str) -> Option<f64> {
    let value = match row.get(key) {
        Some(Value::Number(number)) => number.as_f64()?,
        Some(Value::String(text)) => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

fn json_flag(row: &Value, key: &str) -> bool {
    match row.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Value::String(s)) => matches!(s.trim(), "1" | "true" | "TRUE"),
        _ => false,
    }
}

/// `getWeekOverWeekDrift`'s rows, as the decision reads them.
pub fn to_drift_rows(rows: &[Value], week: DriftWeek) -> Vec<MetricDriftWindowRow> {
    rows.iter()
        .map(|row| MetricDriftWindowRow {
            name: json_text(row, "name"),
            primary_entity_id: json_text(row, "primaryEntityId"),
            mean: json_finite_f64(row, "mean").unwrap_or(0.0),
            sample_count: json_finite_f64(row, "sampleCount").unwrap_or(0.0),
            stddev: json_finite_f64(row, "stddev").unwrap_or(0.0).max(0.0),
            median: json_finite_f64(row, "median"),
            p95: json_finite_f64(row, "p95"),
            week,
        })
        .collect()
}

struct MetricTypeCatalogRow {
    unit: Option<String>,
    is_monotonic: Option<bool>,
    aggregation_temporality: Option<String>,
}

async fn load_series_metadata(
    ctx: &DetectorContext<'_>,
    clickhouse: &ou_db_ch::ClickHouseClient,
    settings: &QuerySettings,
    candidates: &[(String, String)],
) -> Result<HashMap<(String, String), MetricSeriesMetadata>, String> {
    if candidates.is_empty() {
        return Ok(HashMap::new());
    }

    let names: Vec<String> = candidates
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let entity_ids: Vec<String> = candidates
        .iter()
        .map(|(_, entity)| entity.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    // 1. Read catalog metadata (`unit`, `isMonotonic`, `aggregationTemporality`) from PostgreSQL
    // `"MetricType"`.
    let pg_rows = sqlx::query(
        r#"SELECT "name", "unit", "isMonotonic", "aggregationTemporality"
           FROM "MetricType"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "name" = ANY($2)"#,
    )
    .bind(ctx.project_id)
    .bind(&names)
    .fetch_all(ctx.pool)
    .await
    .map_err(|error| error.to_string())?;

    let mut catalog: HashMap<String, MetricTypeCatalogRow> = HashMap::new();
    for row in pg_rows {
        let name: String = row.try_get("name").map_err(|error| error.to_string())?;
        let unit: Option<String> = row.try_get("unit").map_err(|error| error.to_string())?;
        let is_monotonic: Option<bool> = row
            .try_get("isMonotonic")
            .map_err(|error| error.to_string())?;
        let aggregation_temporality: Option<String> = row
            .try_get("aggregationTemporality")
            .map_err(|error| error.to_string())?;
        catalog.insert(
            name,
            MetricTypeCatalogRow {
                unit,
                is_monotonic,
                aggregation_temporality,
            },
        );
    }

    // 2. Read point semantics (`metricPointType`, `isMonotonic`, `aggregationTemporality`) and
    // container/pod workload linkage from ClickHouse `MetricItemV3` for the shortlisted cells.
    let mut statement = Statement::new();
    statement
        .push_sql(
            "SELECT \
                name, \
                primaryEntityId, \
                anyIf(toString(coalesce(metricPointType, '')), toString(coalesce(metricPointType, '')) != '') AS detectedMetricPointType, \
                anyIf(toString(coalesce(primaryEntityType, '')), toString(coalesce(primaryEntityType, '')) != '') AS detectedPrimaryEntityType, \
                max(if(coalesce(isMonotonic, false), 1, 0)) AS hasMonotonic, \
                max(if(isNotNull(isMonotonic) AND NOT coalesce(isMonotonic, true), 1, 0)) AS hasNonMonotonic, \
                max(if(positionCaseInsensitiveUTF8(toString(coalesce(aggregationTemporality, '')), 'cumulative') > 0, 1, 0)) AS hasCumulative, \
                max(if(positionCaseInsensitiveUTF8(toString(coalesce(aggregationTemporality, '')), 'delta') > 0, 1, 0)) AS hasDelta, \
                max(if(\
                    containerEntityKey != '' \
                    OR k8sPodEntityKey != '' \
                    OR attributes['container.id'] != '' \
                    OR attributes['resource.container.id'] != '' \
                    OR attributes['k8s.pod.uid'] != '' \
                    OR attributes['resource.k8s.pod.uid'] != '' \
                    OR attributes['k8s.pod.name'] != '' \
                    OR attributes['resource.k8s.pod.name'] != '', \
                    1, 0)) AS hasContainerOrPodKey, \
                max(if(\
                    NOT (\
                        lowerUTF8(attributes['com.docker.compose.oneoff']) = 'true' \
                        OR lowerUTF8(attributes['resource.container.label.com.docker.compose.oneoff']) = 'true' \
                        OR lowerUTF8(attributes['org.testcontainers']) = 'true' \
                        OR lowerUTF8(attributes['resource.container.label.org.testcontainers']) = 'true'\
                    ) \
                    AND (\
                        serviceEntityKey != '' \
                        OR toString(coalesce(primaryEntityType, '')) IN ('OpenTelemetry', 'Service') \
                        OR attributes['k8s.deployment.name'] != '' \
                        OR attributes['resource.k8s.deployment.name'] != '' \
                        OR attributes['k8s.statefulset.name'] != '' \
                        OR attributes['resource.k8s.statefulset.name'] != '' \
                        OR attributes['k8s.daemonset.name'] != '' \
                        OR attributes['resource.k8s.daemonset.name'] != '' \
                        OR attributes['com.docker.compose.service'] != '' \
                        OR attributes['resource.container.label.com.docker.compose.service'] != '' \
                        OR attributes['com.docker.swarm.service.name'] != '' \
                        OR attributes['resource.container.label.com.docker.swarm.service.name'] != '' \
                        OR attributes['io.podman.compose.service'] != '' \
                        OR attributes['resource.container.label.io.podman.compose.service'] != ''\
                    ), \
                    1, 0)) AS hasStableWorkload, \
                max(if(\
                    primaryEntityId != '' \
                    AND (\
                        attributes['container.id'] = primaryEntityId \
                        OR attributes['resource.container.id'] = primaryEntityId \
                        OR attributes['k8s.pod.uid'] = primaryEntityId \
                        OR attributes['resource.k8s.pod.uid'] = primaryEntityId \
                        OR attributes['k8s.pod.name'] = primaryEntityId \
                        OR attributes['resource.k8s.pod.name'] = primaryEntityId\
                    ), \
                    1, 0)) AS entityIsContainerOrPod \
             FROM MetricItemV3 \
             WHERE projectId = ",
        )
        .push_param(ChParamType::String, ctx.project_id.to_string())
        .push_sql(" AND name IN ")
        .push_text_in_list(&names, false)
        .push_sql(" AND primaryEntityId IN ")
        .push_text_in_list(&entity_ids, false)
        .push_sql(" AND time >= today() - INTERVAL 14 DAY GROUP BY name, primaryEntityId");

    let ch_rows = clickhouse
        .query_statement_json_values(&statement, settings)
        .await
        .map_err(|error| error.to_string())?;

    let mut metadata: HashMap<(String, String), MetricSeriesMetadata> = HashMap::new();
    for (name, entity_id) in candidates {
        if let Some(cat) = catalog.get(name) {
            metadata.insert(
                (name.clone(), entity_id.clone()),
                MetricSeriesMetadata {
                    unit: cat.unit.clone(),
                    is_monotonic: cat.is_monotonic,
                    aggregation_temporality: cat.aggregation_temporality.clone(),
                    ..MetricSeriesMetadata::default()
                },
            );
        }
    }

    for row in &ch_rows {
        let name = json_text(row, "name");
        let entity_id = json_text(row, "primaryEntityId");
        let entry = metadata.entry((name.clone(), entity_id)).or_default();

        entry.metric_point_type = json_optional_text(row, "detectedMetricPointType");
        entry.primary_entity_type = json_optional_text(row, "detectedPrimaryEntityType");
        entry.has_container_or_pod_key = json_flag(row, "hasContainerOrPodKey");
        entry.has_stable_workload = json_flag(row, "hasStableWorkload");
        entry.entity_is_container_or_pod = json_flag(row, "entityIsContainerOrPod");

        let ch_monotonic = json_flag(row, "hasMonotonic");
        let ch_non_monotonic = json_flag(row, "hasNonMonotonic");
        if ch_monotonic {
            entry.is_monotonic = Some(true);
        } else if entry.is_monotonic.is_none() && ch_non_monotonic {
            entry.is_monotonic = Some(false);
        }

        let ch_cumulative = json_flag(row, "hasCumulative");
        let ch_delta = json_flag(row, "hasDelta");
        if ch_cumulative {
            entry.aggregation_temporality = Some("Cumulative".to_string());
        } else if ch_delta {
            entry.aggregation_temporality = Some("Delta".to_string());
        }
    }

    Ok(metadata)
}

/// Node's `MetricDriftDetector`. Reads the project's hourly rollup in ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct MetricDriftDetector;

#[async_trait]
impl InsightDetector for MetricDriftDetector {
    fn insight_type(&self) -> &'static str {
        METRIC_DRIFT
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        let settings = QuerySettings {
            max_execution_time_secs: Some(READ_TIME_LIMIT_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            tier: Some(QueryGuardrailTier::Interactive),
            bound_scan_memory: true,
            ..QuerySettings::default()
        };
        let mut rows = Vec::new();
        for (week, days) in [
            (DriftWeek::Recent, "day >= today() - INTERVAL 7 DAY"),
            (
                DriftWeek::Prior,
                "day BETWEEN today() - INTERVAL 14 DAY AND today() - INTERVAL 8 DAY",
            ),
        ] {
            let mut statement = Statement::new();
            statement
                .push_sql(
                    "SELECT name, primaryEntityId, avgMerge(meanState) AS mean, \
                     countMerge(sampleCountState) AS sampleCount, \
                     stddevPopMerge(stddevState) AS stddev, \
                     quantileBFloat16Merge(0.5)(medianState) AS median, \
                     quantileBFloat16Merge(0.95)(p95State) AS p95 \
                     FROM MetricBaselineHourly WHERE projectId = ",
                )
                .push_param(ChParamType::String, ctx.project_id.to_string())
                .push_sql(" AND ")
                .push_sql(days)
                .push_sql(" GROUP BY name, primaryEntityId ORDER BY sampleCount DESC LIMIT ")
                .push_param(
                    ChParamType::UInt64,
                    METRIC_DRIFT_ROWS_PER_WINDOW.to_string(),
                );
            let read = clickhouse
                .query_statement_json_values(&statement, &settings)
                .await
                .map_err(|error| error.to_string())?;
            rows.extend(to_drift_rows(&read, week));
        }

        let candidates = shortlist_candidates(&rows, ctx.sensitivity_multiplier);
        let metadata = load_series_metadata(ctx, clickhouse, &settings, &candidates).await?;

        Ok(
            evaluate_metric_drift_with_metadata(&rows, &metadata, ctx.sensitivity_multiplier)
                .iter()
                .map(metric_drift_candidate)
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        name: &str,
        entity: &str,
        mean: f64,
        samples: f64,
        week: DriftWeek,
    ) -> MetricDriftWindowRow {
        MetricDriftWindowRow {
            name: name.to_string(),
            primary_entity_id: entity.to_string(),
            mean,
            sample_count: samples,
            stddev: 0.0,
            median: None,
            p95: None,
            week,
        }
    }

    fn with_stats(
        mut row: MetricDriftWindowRow,
        stddev: f64,
        median: Option<f64>,
        p95: Option<f64>,
    ) -> MetricDriftWindowRow {
        row.stddev = stddev;
        row.median = median;
        row.p95 = p95;
        row
    }

    #[test]
    fn a_mean_that_moved_half_its_size_or_more_is_drift() {
        let rows = [
            row("latency", "svc", 162.0, 500.0, DriftWeek::Recent),
            row("latency", "svc", 100.0, 500.0, DriftWeek::Prior),
            // Moved less than half.
            row("throughput", "svc", 140.0, 500.0, DriftWeek::Recent),
            row("throughput", "svc", 100.0, 500.0, DriftWeek::Prior),
            // Too few samples in a week.
            row("queue", "svc", 900.0, 99.0, DriftWeek::Recent),
            row("queue", "svc", 100.0, 500.0, DriftWeek::Prior),
            // From nothing: no size.
            row("errors", "svc", 50.0, 500.0, DriftWeek::Recent),
            row("errors", "svc", 0.0, 500.0, DriftWeek::Prior),
            // Down, on a negative mean.
            row("balance", "", -29.0, 300.0, DriftWeek::Recent),
            row("balance", "", -100.0, 300.0, DriftWeek::Prior),
            // A recent week alone.
            row("new", "svc", 10.0, 500.0, DriftWeek::Recent),
        ];
        let found = evaluate_metric_drift(&rows, 1.0);
        let named: Vec<(&str, String)> = found
            .iter()
            .map(|finding| {
                (
                    finding.metric_name.as_str(),
                    format_change_percent(finding.relative_change),
                )
            })
            .collect();
        assert_eq!(
            named,
            [
                ("balance", "+71%".to_string()),
                ("latency", "+62%".to_string())
            ]
        );
        // A tuned-down detector needs a bigger move.
        assert_eq!(evaluate_metric_drift(&rows, 1.5).len(), 0);
        assert_eq!(evaluate_metric_drift(&rows, f64::NAN).len(), 2);
    }

    #[test]
    fn five_at_most_the_biggest_movers_first() {
        let mut rows = Vec::new();
        for index in 0..8 {
            let name = format!("metric.{index}");
            rows.push(row(
                &name,
                "svc",
                200.0 + f64::from(index) * 10.0,
                500.0,
                DriftWeek::Recent,
            ));
            rows.push(row(&name, "svc", 100.0, 500.0, DriftWeek::Prior));
        }
        let found = evaluate_metric_drift(&rows, 1.0);
        let names: Vec<&str> = found
            .iter()
            .map(|finding| finding.metric_name.as_str())
            .collect();
        assert_eq!(
            names,
            ["metric.7", "metric.6", "metric.5", "metric.4", "metric.3"]
        );
    }

    #[test]
    fn a_drift_is_a_low_insight_of_its_metric() {
        let candidate = metric_drift_candidate(&MetricDriftFinding {
            metric_name: "http.server.duration".to_string(),
            primary_entity_id: "svc-1".to_string(),
            recent_mean: 162.5,
            prior_mean: 100.0,
            relative_change: 0.625,
            recent_sample_count: 500.0,
            prior_sample_count: 480.0,
            prior_stddev: None,
            recent_stddev: None,
            stddev_separation: None,
        });
        assert_eq!(candidate.insight_type, "MetricDrift");
        assert_eq!(
            candidate.fingerprint,
            "metric-drift:http.server.duration:svc-1"
        );
        assert_eq!(candidate.resource_id, None);
        assert_eq!(
            candidate.title,
            "Metric drift: http.server.duration +63% week-over-week"
        );
        assert_eq!(candidate.severity, "Low");
        assert_eq!(
            candidate.detail_markdown,
            "**Metric drift detected (week-over-week)**\n\n- Metric: `http.server.duration`\n- Entity: `svc-1`\n- Recent 7-day mean: 162.5000 (500 samples)\n- Prior 7-day mean: 100.0000 (480 samples)\n- Relative change: +63%\n\nDirection and goodness are metric-specific — this is a heads-up, not an alarm."
        );
        assert_eq!(
            candidate.evidence,
            json!({ "metricDrift": {
                "metricName": "http.server.duration", "primaryEntityId": "svc-1",
                "recentWeekMean": 162.5, "priorWeekMean": 100, "relativeChangePercent": 62.5,
                "recentSampleCount": 500, "priorSampleCount": 480,
            } })
        );
        assert_eq!(
            candidate.metric_name.as_deref(),
            Some("http.server.duration")
        );
        assert_eq!(format_change_percent(-0.714), "-71%");
        assert_eq!(format_change_percent(0.0), "+0%");
        assert_eq!(format_change_percent(-0.004), "+0%");
    }

    #[test]
    fn excludes_uptime_and_monotonic_counter_names() {
        let noisy_names = [
            "container.uptime",
            "system.uptime",
            "process.uptime",
            "node_uptime_seconds",
            "container.cpu.usage.total",
            "http_requests_total",
            "container.restarts",
            "k8s.container.restarts",
            "process.cpu.time",
            "system.cpu.time",
            "container.cpu.throttling_data.throttled_periods",
            "container.cpu.throttling_data.throttled_time",
            "process.start_time",
            "host.boot_time",
        ];
        let mut rows = Vec::new();
        for name in noisy_names {
            rows.push(row(name, "svc-1", 1_000_000.0, 500.0, DriftWeek::Prior));
            rows.push(row(name, "svc-1", 2_500_000.0, 500.0, DriftWeek::Recent));
        }
        // Stationary availability percentage containing "uptime" is NOT a clock and still triggers.
        rows.push(row(
            "monitor.uptime.percent",
            "svc-1",
            99.0,
            500.0,
            DriftWeek::Prior,
        ));
        rows.push(row(
            "monitor.uptime.percent",
            "svc-1",
            45.0,
            500.0,
            DriftWeek::Recent,
        ));
        // Delta restart-increase metric is NOT the lifetime restart counter.
        rows.push(row(
            "container.restarts.increase",
            "svc-1",
            2.0,
            500.0,
            DriftWeek::Prior,
        ));
        rows.push(row(
            "container.restarts.increase",
            "svc-1",
            10.0,
            500.0,
            DriftWeek::Recent,
        ));

        let found = evaluate_metric_drift(&rows, 1.0);
        let names: Vec<&str> = found.iter().map(|f| f.metric_name.as_str()).collect();
        assert_eq!(
            names,
            ["container.restarts.increase", "monitor.uptime.percent"]
        );
    }

    #[test]
    fn excludes_monotonic_and_cumulative_metadata_but_allows_delta_and_updown_sum() {
        let rows = [
            // Monotonic cumulative Sum -> excluded.
            row("custom.bytes_sent", "svc-1", 100.0, 500.0, DriftWeek::Prior),
            row(
                "custom.bytes_sent",
                "svc-1",
                250.0,
                500.0,
                DriftWeek::Recent,
            ),
            // Monotonic counter with unspecified temporality -> excluded.
            row("custom.events", "svc-1", 100.0, 500.0, DriftWeek::Prior),
            row("custom.events", "svc-1", 250.0, 500.0, DriftWeek::Recent),
            // Cumulative Sum with unknown monotonicity -> excluded.
            row("custom.sum_cum", "svc-1", 100.0, 500.0, DriftWeek::Prior),
            row("custom.sum_cum", "svc-1", 250.0, 500.0, DriftWeek::Recent),
            // Cumulative Histogram -> excluded.
            row("custom.hist_cum", "svc-1", 100.0, 500.0, DriftWeek::Prior),
            row("custom.hist_cum", "svc-1", 250.0, 500.0, DriftWeek::Recent),
            // Delta Sum (per-interval rate/count) -> allowed!
            row("custom.rate_delta", "svc-1", 100.0, 500.0, DriftWeek::Prior),
            row(
                "custom.rate_delta",
                "svc-1",
                220.0,
                500.0,
                DriftWeek::Recent,
            ),
            // Non-monotonic UpDownCounter Sum (e.g. active connections) -> allowed!
            row(
                "custom.active_conns",
                "svc-1",
                100.0,
                500.0,
                DriftWeek::Prior,
            ),
            row(
                "custom.active_conns",
                "svc-1",
                190.0,
                500.0,
                DriftWeek::Recent,
            ),
        ];

        let mut metadata = HashMap::new();
        metadata.insert(
            ("custom.bytes_sent".to_string(), "svc-1".to_string()),
            MetricSeriesMetadata {
                metric_point_type: Some("Sum".to_string()),
                is_monotonic: Some(true),
                aggregation_temporality: Some("Cumulative".to_string()),
                ..MetricSeriesMetadata::default()
            },
        );
        metadata.insert(
            ("custom.events".to_string(), "svc-1".to_string()),
            MetricSeriesMetadata {
                is_monotonic: Some(true),
                ..MetricSeriesMetadata::default()
            },
        );
        metadata.insert(
            ("custom.sum_cum".to_string(), "svc-1".to_string()),
            MetricSeriesMetadata {
                metric_point_type: Some("Sum".to_string()),
                aggregation_temporality: Some("Cumulative".to_string()),
                ..MetricSeriesMetadata::default()
            },
        );
        metadata.insert(
            ("custom.hist_cum".to_string(), "svc-1".to_string()),
            MetricSeriesMetadata {
                metric_point_type: Some("Histogram".to_string()),
                aggregation_temporality: Some("Cumulative".to_string()),
                ..MetricSeriesMetadata::default()
            },
        );
        metadata.insert(
            ("custom.rate_delta".to_string(), "svc-1".to_string()),
            MetricSeriesMetadata {
                metric_point_type: Some("Sum".to_string()),
                is_monotonic: Some(true),
                aggregation_temporality: Some("Delta".to_string()),
                ..MetricSeriesMetadata::default()
            },
        );
        metadata.insert(
            ("custom.active_conns".to_string(), "svc-1".to_string()),
            MetricSeriesMetadata {
                metric_point_type: Some("Sum".to_string()),
                is_monotonic: Some(false),
                aggregation_temporality: Some("Cumulative".to_string()),
                ..MetricSeriesMetadata::default()
            },
        );

        let found = evaluate_metric_drift_with_metadata(&rows, &metadata, 1.0);
        let names: Vec<&str> = found.iter().map(|f| f.metric_name.as_str()).collect();
        assert_eq!(names, ["custom.rate_delta", "custom.active_conns"]);
    }

    #[test]
    fn excludes_idle_container_gauges_and_near_zero_jitter() {
        let rows = [
            // Idle container CPU utilization: 0.01 -> 0.02 (+100%, delta 0.01 < 0.05).
            row(
                "container.cpu.utilization",
                "host-1",
                0.01,
                500.0,
                DriftWeek::Prior,
            ),
            row(
                "container.cpu.utilization",
                "host-1",
                0.02,
                500.0,
                DriftWeek::Recent,
            ),
            // Idle container memory percent: 1.0% -> 2.0% (+100%, delta 1.0 < 5.0).
            row(
                "container.memory.percent",
                "host-1",
                1.0,
                500.0,
                DriftWeek::Prior,
            ),
            row(
                "container.memory.percent",
                "host-1",
                2.0,
                500.0,
                DriftWeek::Recent,
            ),
            // Near-zero latency in seconds: 0.001s -> 0.003s (+200%, delta 0.002s < 0.01s).
            row("rpc.duration", "svc-1", 0.001, 500.0, DriftWeek::Prior),
            row("rpc.duration", "svc-1", 0.003, 500.0, DriftWeek::Recent),
            // Near-zero unitless gauge: 0.01 -> 0.02 (+100%, delta 0.01 < 1.0).
            row("idle.gauge", "svc-1", 0.01, 500.0, DriftWeek::Prior),
            row("idle.gauge", "svc-1", 0.02, 500.0, DriftWeek::Recent),
            // Genuine CPU utilization regression: 0.15 -> 0.45 (+200%, delta 0.30 >= 0.05).
            row(
                "container.cpu.utilization",
                "host-2",
                0.15,
                500.0,
                DriftWeek::Prior,
            ),
            row(
                "container.cpu.utilization",
                "host-2",
                0.45,
                500.0,
                DriftWeek::Recent,
            ),
            // Genuine memory percent regression: 30% -> 72% (+140%, delta 42 >= 5.0).
            row(
                "container.memory.percent",
                "host-2",
                30.0,
                500.0,
                DriftWeek::Prior,
            ),
            row(
                "container.memory.percent",
                "host-2",
                72.0,
                500.0,
                DriftWeek::Recent,
            ),
            // Genuine duration regression in seconds: 0.05s -> 0.12s (+140%, delta 0.07s >= 0.01s).
            row("rpc.duration", "svc-2", 0.05, 500.0, DriftWeek::Prior),
            row("rpc.duration", "svc-2", 0.12, 500.0, DriftWeek::Recent),
        ];

        let mut metadata = HashMap::new();
        for entity in ["svc-1", "svc-2"] {
            metadata.insert(
                ("rpc.duration".to_string(), entity.to_string()),
                MetricSeriesMetadata {
                    unit: Some("s".to_string()),
                    ..MetricSeriesMetadata::default()
                },
            );
        }

        let found = evaluate_metric_drift_with_metadata(&rows, &metadata, 1.0);
        let cells: Vec<(&str, &str)> = found
            .iter()
            .map(|f| (f.metric_name.as_str(), f.primary_entity_id.as_str()))
            .collect();
        assert_eq!(
            cells,
            [
                ("container.cpu.utilization", "host-2"),
                ("container.memory.percent", "host-2"),
                ("rpc.duration", "svc-2"),
            ]
        );
    }

    #[test]
    fn excludes_high_variance_bursty_metrics_and_tail_outliers_but_catches_step_change() {
        let rows = [
            // Spiky batch CPU: mean shifted +60% (30 -> 48), but stddev is 40 -> separation 0.44σ < 1.0σ.
            with_stats(
                row(
                    "batch.cpu.percent",
                    "batch-svc",
                    30.0,
                    500.0,
                    DriftWeek::Prior,
                ),
                40.0,
                Some(20.0),
                Some(90.0),
            ),
            with_stats(
                row(
                    "batch.cpu.percent",
                    "batch-svc",
                    48.0,
                    500.0,
                    DriftWeek::Recent,
                ),
                42.0,
                Some(35.0),
                Some(95.0),
            ),
            // Isolated <5% tail outlier spike: median & p95 both flat at 10, mean jumped 10 -> 40.
            with_stats(
                row("api.outlier.ms", "api-svc", 10.0, 500.0, DriftWeek::Prior),
                0.0,
                Some(10.0),
                Some(10.0),
            ),
            with_stats(
                row("api.outlier.ms", "api-svc", 40.0, 500.0, DriftWeek::Recent),
                0.0,
                Some(10.0),
                Some(10.0),
            ),
            // Genuine low-variance step-change regression: 100ms -> 165ms, stddev 8ms -> ~8.1σ.
            with_stats(
                row(
                    "http.server.duration",
                    "checkout",
                    100.0,
                    500.0,
                    DriftWeek::Prior,
                ),
                8.0,
                Some(99.0),
                Some(114.0),
            ),
            with_stats(
                row(
                    "http.server.duration",
                    "checkout",
                    165.0,
                    500.0,
                    DriftWeek::Recent,
                ),
                8.0,
                Some(164.0),
                Some(180.0),
            ),
        ];

        let found = evaluate_metric_drift(&rows, 1.0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].metric_name, "http.server.duration");
        assert_eq!(found[0].primary_entity_id, "checkout");
        assert!(found[0].stddev_separation.is_some_and(|s| s > 8.0));

        let candidate = metric_drift_candidate(&found[0]);
        assert!(
            candidate
                .detail_markdown
                .contains("Statistical separation: 8.13σ (prior stddev 8.0000)"),
            "unexpected markdown: {}",
            candidate.detail_markdown
        );
        assert_eq!(candidate.evidence["metricDrift"]["priorWeekStddev"], 8);
        assert_eq!(candidate.evidence["metricDrift"]["recentWeekStddev"], 8);
    }

    #[test]
    fn excludes_ephemeral_container_ids_pod_names_and_unattached_containers() {
        let full_container_id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let short_container_id = "a1b2c3d4e5f6";
        let docker_uri = "docker://a1b2c3d4e5f6";
        let k8s_pod_name = "api-7d9f8c6b5d-x9k2p";
        let pod_uid = "550e8400-e29b-41d4-a716-446655440000";
        let unattached_docker_host = "11111111-2222-3333-4444-555555555555";
        let stable_compose_host = "66666666-7777-8888-9999-aaaaaaaaaaaa";

        let mut rows = Vec::new();
        for entity in [
            full_container_id,
            short_container_id,
            docker_uri,
            k8s_pod_name,
            pod_uid,
            unattached_docker_host,
            stable_compose_host,
        ] {
            rows.push(row(
                "container.memory.percent",
                entity,
                30.0,
                500.0,
                DriftWeek::Prior,
            ));
            rows.push(row(
                "container.memory.percent",
                entity,
                80.0,
                500.0,
                DriftWeek::Recent,
            ));
        }

        let mut metadata = HashMap::new();
        // Pod UID matches k8s.pod.uid attribute on the rows.
        metadata.insert(
            ("container.memory.percent".to_string(), pod_uid.to_string()),
            MetricSeriesMetadata {
                primary_entity_type: Some("KubernetesCluster".to_string()),
                has_container_or_pod_key: true,
                has_stable_workload: true,
                entity_is_container_or_pod: true,
                ..MetricSeriesMetadata::default()
            },
        );
        // Unattached / one-off container on a Docker host with no stable workload.
        metadata.insert(
            (
                "container.memory.percent".to_string(),
                unattached_docker_host.to_string(),
            ),
            MetricSeriesMetadata {
                primary_entity_type: Some("DockerHost".to_string()),
                has_container_or_pod_key: true,
                has_stable_workload: false,
                entity_is_container_or_pod: false,
                ..MetricSeriesMetadata::default()
            },
        );
        // Stable Compose workload on a Docker host.
        metadata.insert(
            (
                "container.memory.percent".to_string(),
                stable_compose_host.to_string(),
            ),
            MetricSeriesMetadata {
                primary_entity_type: Some("DockerHost".to_string()),
                has_container_or_pod_key: true,
                has_stable_workload: true,
                entity_is_container_or_pod: false,
                ..MetricSeriesMetadata::default()
            },
        );

        let found = evaluate_metric_drift_with_metadata(&rows, &metadata, 1.0);
        let entities: Vec<&str> = found.iter().map(|f| f.primary_entity_id.as_str()).collect();
        assert_eq!(entities, [stable_compose_host]);
    }
}

#[cfg(test)]
#[path = "metric_drift_tests.rs"]
mod coverage_tests;
