//! Metric unit conversion, anomaly baseline evaluation, OLS forecasting, and
//! metric window coverage (`#14431` Finding 2, matching Node's `MetricUnitUtil.ts`,
//! `MetricHourBaseline.ts`, `CountAnomaly.ts`, `MetricForecast.ts`, and
//! `MetricWindowCoverage.ts`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

// ============================================================================
// 1. Unit Conversion (`MetricUnitUtil.ts`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitFamily {
    Bytes,
    Time,
    Percent,
    Bits,
}

fn unit_scale(raw: &str) -> Option<(UnitFamily, f64)> {
    let u = raw.trim();
    if u.is_empty() {
        return None;
    }
    match u.to_ascii_lowercase().as_str() {
        // Bytes (canonical: B)
        "b" | "byte" | "bytes" | "by" => Some((UnitFamily::Bytes, 1.0)),
        "kb" | "kby" => Some((UnitFamily::Bytes, 1e3)),
        "mb" | "mby" => Some((UnitFamily::Bytes, 1e6)),
        "gb" | "gby" => Some((UnitFamily::Bytes, 1e9)),
        "tb" | "tby" => Some((UnitFamily::Bytes, 1e12)),
        "pb" | "pby" => Some((UnitFamily::Bytes, 1e15)),
        "kib" | "kiby" => Some((UnitFamily::Bytes, 1024.0)),
        "mib" | "miby" => Some((UnitFamily::Bytes, 1024.0 * 1024.0)),
        "gib" | "giby" => Some((UnitFamily::Bytes, 1024.0 * 1024.0 * 1024.0)),
        "tib" | "tiby" => Some((UnitFamily::Bytes, 1024.0_f64.powi(4))),
        "pib" | "piby" => Some((UnitFamily::Bytes, 1024.0_f64.powi(5))),

        // Time (canonical: seconds)
        "ns" | "nanosecond" | "nanoseconds" => Some((UnitFamily::Time, 1e-9)),
        "us" | "µs" | "μs" | "microsecond" | "microseconds" => Some((UnitFamily::Time, 1e-6)),
        "ms" | "millisecond" | "milliseconds" => Some((UnitFamily::Time, 1e-3)),
        "s" | "sec" | "secs" | "second" | "seconds" => Some((UnitFamily::Time, 1.0)),
        "min" | "mins" | "minute" | "minutes" => Some((UnitFamily::Time, 60.0)),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some((UnitFamily::Time, 3600.0)),
        "d" | "day" | "days" => Some((UnitFamily::Time, 86_400.0)),

        // Percent (canonical: %; UCUM "1" is 0..1 fraction = 100%)
        "%" | "percent" | "pct" => Some((UnitFamily::Percent, 1.0)),
        "1" | "ratio" | "fraction" => Some((UnitFamily::Percent, 100.0)),

        // Bits (canonical: bit)
        "bit" | "bits" => Some((UnitFamily::Bits, 1.0)),
        "kbit" | "kilobit" | "kilobits" => Some((UnitFamily::Bits, 1e3)),
        "mbit" | "megabit" | "megabits" => Some((UnitFamily::Bits, 1e6)),
        "gbit" | "gigabit" | "gigabits" => Some((UnitFamily::Bits, 1e9)),
        "tbit" | "terabit" | "terabits" => Some((UnitFamily::Bits, 1e12)),

        _ => None,
    }
}

/// Converts `value` from `from_unit` to `to_unit` when both belong to the same unit family.
/// Unknown or cross-family unit pairs pass `value` through unchanged.
pub fn convert_metric_unit(value: f64, from_unit: Option<&str>, to_unit: Option<&str>) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let (Some(from), Some(to)) = (from_unit.and_then(unit_scale), to_unit.and_then(unit_scale))
    else {
        return value;
    };
    if from.0 != to.0 {
        return value;
    }
    if (from.1 - to.1).abs() < f64::EPSILON {
        return value;
    }
    value * from.1 / to.1
}

/// Returns the multiplicative factor converting `from_unit` to `to_unit` (`1.0` if incompatible).
pub fn unit_conversion_factor(from_unit: Option<&str>, to_unit: Option<&str>) -> f64 {
    convert_metric_unit(1.0, from_unit, to_unit)
}

// ============================================================================
// 2. ClickHouse Hour-of-Week Translation (`MetricHourBaseline.ts:953-983`)
// ============================================================================

/// Translates ISO UTC hour-of-week (`0..167`, Monday 00:00 = 0) into the wrapped `UInt8`
/// value stored by ClickHouse's `MetricBaselineHourly` / `LogCountBaseline` / `SpanCountBaseline`
/// materialized views (`(toDayOfWeek(time, 1) - 1) * 24 + toHour(time)` where Monday=0 wraps to 232..255).
pub fn to_stored_hour_of_week(iso_hour_of_week: u8) -> u8 {
    (((u16::from(iso_hour_of_week)) + 256 - 24) % 256) as u8
}

/// Translates the wrapped `UInt8` stored by ClickHouse's baseline MVs back into ISO UTC
/// hour-of-week (`0..167`, Monday 00:00 = 0).
pub fn from_stored_hour_of_week(stored: u8) -> u8 {
    (((u16::from(stored)) + 24) % 256) as u8
}

/// Computes ISO UTC hour-of-week (`0..167`, Monday 00:00 = 0) for a UTC timestamp.
pub fn iso_hour_of_week(ts: chrono::DateTime<chrono::Utc>) -> u8 {
    use chrono::{Datelike, Timelike};
    let dow = ts.weekday().num_days_from_monday(); // 0..=6
    (dow * 24 + ts.hour()) as u8
}

// ============================================================================
// 3. Anomaly Detection (`MetricHourBaseline.ts`, `CountAnomaly.ts`)
// ============================================================================

/// Learned baseline statistics for a metric or count series (stored on the response by
/// `telemetry_monitor.rs` or computed inline from historical points).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LearnedBaseline {
    pub sample_count: u64,
    pub mean: f64,
    pub stddev: f64,
    pub median: Option<f64>,
    pub mad: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub earlier_weeks: u32,
    pub is_learning: bool,
    pub is_flat_history: bool,
    pub level_variance: f64,
}

/// Sensitivity -> sigma threshold (`MetricMonitorCriteria.ts`).
pub fn anomaly_sigma(sensitivity: Option<&str>) -> f64 {
    match sensitivity.map(str::trim).unwrap_or("Medium") {
        "High" | "high" => 2.0,
        "Low" | "low" => 4.0,
        _ => 3.0,
    }
}

/// Options controlling anomaly evaluation (`metricMonitorOptions.anomalyDetection`).
#[derive(Debug, Clone, Copy, Default)]
pub struct AnomalyEvalOptions<'a> {
    pub sensitivity: Option<&'a str>,
    pub method: Option<&'a str>,
    pub sigma_count: Option<f64>,
    pub min_samples: Option<u64>,
    pub minimum_count: Option<f64>,
    pub allow_low: bool,
    pub unit_scale_factor: f64,
}

/// Evaluates an anomaly filter (`Anomalously High`, `Anomalously Low`, `Anomalous`)
/// against `current_value` and `baseline`.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_anomaly_value(
    subject: &str,
    current_value: f64,
    baseline: &LearnedBaseline,
    filter_type: &str,
    sensitivity: Option<&str>,
    method: Option<&str>,
    minimum_count: Option<f64>,
    allow_low: bool,
    unit_scale_factor: f64,
) -> Option<String> {
    evaluate_anomaly_value_with_options(
        subject,
        current_value,
        baseline,
        filter_type,
        AnomalyEvalOptions {
            sensitivity,
            method,
            sigma_count: None,
            min_samples: None,
            minimum_count,
            allow_low,
            unit_scale_factor,
        },
    )
}

/// Evaluates an anomaly filter with full `metricMonitorOptions.anomalyDetection` options
/// (including `sigmaCount`, `minSamples`, and `"Median & MAD"`).
pub fn evaluate_anomaly_value_with_options(
    subject: &str,
    current_value: f64,
    baseline: &LearnedBaseline,
    filter_type: &str,
    options: AnomalyEvalOptions<'_>,
) -> Option<String> {
    let min_samples = options.min_samples.unwrap_or(5).max(1);
    if !current_value.is_finite() || baseline.is_learning || baseline.sample_count < min_samples {
        return None;
    }

    let sigma = options
        .sigma_count
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or_else(|| anomaly_sigma(options.sensitivity));
    let use_median_mad = options.method.map(str::trim).is_some_and(|m| {
        m.eq_ignore_ascii_case("Median & MAD")
            || m.eq_ignore_ascii_case("MedianMad")
            || m.eq_ignore_ascii_case("Median + MAD")
    });

    let scale = if options.unit_scale_factor == 0.0 {
        1.0
    } else {
        options.unit_scale_factor
    };
    let center = if use_median_mad {
        baseline.median.unwrap_or(baseline.mean) * scale
    } else {
        baseline.mean * scale
    };
    let raw_spread = if use_median_mad {
        baseline.mad.map(|m| m * 1.4826).unwrap_or(baseline.stddev)
    } else {
        baseline.stddev
    };
    let total_spread =
        (raw_spread * raw_spread + baseline.level_variance.max(0.0)).sqrt() * scale.abs();

    // Flat history rule (`leftFlatHistory`): if earlier values were identical (spread == 0),
    // do not alert while staying at that value; alert once current leaves `center ± |center|*1e-9`.
    let band = if total_spread <= 1e-12 {
        let eps = center.abs() * 1e-9;
        if (current_value - center).abs() <= eps.max(1e-12) {
            return None;
        }
        eps
    } else {
        sigma * total_spread
    };

    let upper = center + band;
    let lower = center - band;

    let is_high = current_value > upper
        && options
            .minimum_count
            .is_none_or(|min_c| current_value >= min_c);
    let is_low = options.allow_low && current_value < lower;

    let matched = match filter_type {
        "Anomalously High" => is_high,
        "Anomalously Low" => is_low,
        "Anomalous" => is_high || is_low,
        _ => false,
    };

    matched.then(|| {
        let dir = if is_high { "above" } else { "below" };
        format!(
            "{subject} value {:.4} is anomalously {dir} baseline {:.4} (band [{:.4}, {:.4}]).",
            current_value, center, lower, upper
        )
    })
}

/// Evaluates count anomaly (`CountAnomaly.ts`) with Poisson counting noise floor
/// `sqrt(max(mean, 1.0))` applied to spread.
pub fn evaluate_count_anomaly(
    subject: &str,
    current_count: f64,
    baseline: &LearnedBaseline,
    filter_type: &str,
    sensitivity: Option<&str>,
    method: Option<&str>,
    minimum_count: Option<f64>,
) -> Option<String> {
    evaluate_count_anomaly_with_options(
        subject,
        current_count,
        baseline,
        filter_type,
        AnomalyEvalOptions {
            sensitivity,
            method,
            sigma_count: None,
            min_samples: None,
            minimum_count,
            allow_low: true,
            unit_scale_factor: 1.0,
        },
    )
}

/// Evaluates count anomaly (`CountAnomaly.ts`) with full `AnomalyEvalOptions`
/// (`sigmaCount`, `minSamples`, `"Median & MAD"`, `minimumCount`).
pub fn evaluate_count_anomaly_with_options(
    subject: &str,
    current_count: f64,
    baseline: &LearnedBaseline,
    filter_type: &str,
    options: AnomalyEvalOptions<'_>,
) -> Option<String> {
    let min_samples = options.min_samples.unwrap_or(5).max(1);
    if baseline.is_learning || baseline.sample_count < min_samples {
        return None;
    }
    let mut adjusted = baseline.clone();
    let poisson_floor = adjusted.mean.max(1.0).sqrt();
    if adjusted.stddev < poisson_floor {
        adjusted.stddev = poisson_floor;
    }
    if let Some(mad) = adjusted.mad {
        if mad * 1.4826 < poisson_floor {
            adjusted.mad = Some(poisson_floor / 1.4826);
        }
    }
    evaluate_anomaly_value_with_options(
        subject,
        current_count,
        &adjusted,
        filter_type,
        AnomalyEvalOptions {
            allow_low: true,
            unit_scale_factor: 1.0,
            ..options
        },
    )
}

/// Computes a `LearnedBaseline` from a slice of earlier historical samples (e.g. from ClickHouse).
pub fn build_baseline_from_samples(
    samples: &[f64],
    earlier_weeks: u32,
    min_samples: u64,
) -> LearnedBaseline {
    let mut finite: Vec<f64> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    let n = finite.len() as u64;
    if n < min_samples || finite.is_empty() {
        return LearnedBaseline {
            sample_count: n,
            earlier_weeks,
            is_learning: true,
            ..LearnedBaseline::default()
        };
    }
    let mean = finite.iter().sum::<f64>() / (n as f64);
    let variance = finite
        .iter()
        .map(|v| {
            let d = *v - mean;
            d * d
        })
        .sum::<f64>()
        / (n as f64);
    let stddev = variance.sqrt();
    finite.sort_by(|a, b| a.total_cmp(b));
    let min = finite.first().copied();
    let max = finite.last().copied();
    let median = if finite.len() % 2 == 1 {
        finite[finite.len() / 2]
    } else {
        (finite[finite.len() / 2 - 1] + finite[finite.len() / 2]) / 2.0
    };
    let mut abs_devs: Vec<f64> = finite.iter().map(|v| (*v - median).abs()).collect();
    abs_devs.sort_by(|a, b| a.total_cmp(b));
    let mad = if abs_devs.len() % 2 == 1 {
        abs_devs[abs_devs.len() / 2]
    } else {
        (abs_devs[abs_devs.len() / 2 - 1] + abs_devs[abs_devs.len() / 2]) / 2.0
    };
    let is_flat = min
        .zip(max)
        .is_some_and(|(lo, hi)| (hi - lo).abs() <= 1e-12);
    LearnedBaseline {
        sample_count: n,
        mean,
        stddev,
        median: Some(median),
        mad: Some(mad),
        min,
        max,
        earlier_weeks,
        is_learning: false,
        is_flat_history: is_flat,
        level_variance: 0.0,
    }
}

// ============================================================================
// 4. OLS Linear Forecast (`MetricForecast.ts`)
// ============================================================================

/// Minimum share of window duration spanned by data points before forecasting.
const MINIMUM_HISTORY_SHARE: f64 = 0.5;

/// Evaluates `Forecast Above` / `Forecast Below` over time-stamped `(timestamp_ms, value)` points.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_metric_forecast(
    subject: &str,
    points: &[(i64, f64)],
    window_start_ms: i64,
    window_end_ms: i64,
    horizon_hours: f64,
    threshold: f64,
    filter_type: &str,
    data_point_ms: i64,
    freshness_ref_ms: i64,
) -> Option<String> {
    if !threshold.is_finite() || !horizon_hours.is_finite() || horizon_hours <= 0.0 {
        return None;
    }
    let mut pts: Vec<(i64, f64)> = points
        .iter()
        .copied()
        .filter(|(_, v)| v.is_finite())
        .collect();
    if pts.len() < 3 {
        return None;
    }
    pts.sort_by_key(|(t, _)| *t);

    let oldest_ms = pts[0].0;
    let newest_ms = pts[pts.len() - 1].0;
    let window_ms = (window_end_ms - window_start_ms).max(1) as f64;
    let history_ms = (newest_ms - oldest_ms) as f64;
    if history_ms < MINIMUM_HISTORY_SHARE * window_ms {
        return None;
    }

    // Stale guard: max(5% of window, 3 * data_point_ms).
    let stale_after_ms = (0.05 * window_ms).max((3 * data_point_ms.max(1_000)) as f64);
    if (freshness_ref_ms - newest_ms) as f64 > stale_after_ms {
        return None;
    }

    let n = pts.len() as f64;
    let mean_t = pts.iter().map(|(t, _)| *t as f64).sum::<f64>() / n;
    let mean_v = pts.iter().map(|(_, v)| *v).sum::<f64>() / n;
    let mut cov = 0.0;
    let mut var = 0.0;
    for (t, v) in &pts {
        let dt = *t as f64 - mean_t;
        cov += dt * (*v - mean_v);
        var += dt * dt;
    }
    if var <= 0.0 {
        return None;
    }
    let slope = cov / var;
    let target_ms = window_end_ms as f64 + horizon_hours * 3_600_000.0;
    let projected = mean_v + slope * (target_ms - mean_t);
    if !projected.is_finite() {
        return None;
    }

    let matched = match filter_type {
        "Forecast Above" => projected > threshold,
        "Forecast Below" => projected < threshold,
        _ => false,
    };
    matched.then(|| {
        let dir = if filter_type == "Forecast Above" {
            "above"
        } else {
            "below"
        };
        format!(
            "{subject} is forecast to reach {:.4} in {:.2} hour(s), which is {dir} threshold {:.4}.",
            projected, horizon_hours, threshold
        )
    })
}

// ============================================================================
// 5. Metric Window Coverage (`MetricWindowCoverage.ts`)
// ============================================================================

/// Three-state monitor cadence matching Node `MetricWindowCoverage.judge`'s
/// `monitorIntervalMs?: number | null | undefined`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorCadence {
    /// Monitor-wide cadence was not provided (`undefined`); judge series on its own data alone.
    Unknown,
    /// Monitor-wide cadence was pooled across all series and none had >= 2 distinct timestamps
    /// (`null`), enabling the lone-data-point rule (`MetricWindowCoverage.ts:285-305`).
    NoSeriesHasTwoPoints,
    /// Monitor-wide lower-median interval across series in milliseconds.
    Known(i64),
}

/// Positive gaps between consecutive sorted timestamps (`WindowCoverage.getGapsMs`).
pub fn gaps_ms(times_ms: &[i64]) -> Vec<i64> {
    let mut sorted = times_ms.to_vec();
    sorted.sort_unstable();
    sorted
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|&g| g > 0)
        .collect()
}

/// Lower median of positive gaps in milliseconds (`WindowCoverage.getTypicalGapMs`).
/// Of two gaps, returns the shorter so a hole cannot pull the cadence upward.
pub fn typical_gap_ms(gaps: &[i64]) -> Option<i64> {
    let mut positive: Vec<i64> = gaps.iter().copied().filter(|&g| g > 0).collect();
    if positive.is_empty() {
        return None;
    }
    positive.sort_unstable();
    Some(positive[(positive.len() - 1) / 2])
}

/// Pooled lower-median reporting interval across all series of a monitor
/// (`MetricWindowCoverage.getMonitorIntervalMs`). Returns `None` when no series
/// has two distinct timestamps in the window.
pub fn monitor_interval_ms_from_series(series_times: &[Vec<i64>]) -> Option<i64> {
    let mut pooled = Vec::new();
    for times in series_times {
        pooled.extend(gaps_ms(times));
    }
    typical_gap_ms(&pooled)
}

/// Newest data point timestamp across all series of a monitor
/// (`MetricWindowCoverage.getNewestDataPointMs`).
pub fn newest_data_point_ms_from_series(series_times: &[Vec<i64>]) -> Option<i64> {
    series_times
        .iter()
        .flat_map(|times| times.iter().copied())
        .max()
}

/// Input parameters for [`check_metric_window_coverage_with_cadence`].
#[derive(Debug, Clone, Copy)]
pub struct MetricWindowCoverageInput<'a> {
    pub agg_type: &'a str,
    pub sorted_times_ms: &'a [i64],
    pub window_start_ms: i64,
    pub window_end_ms: i64,
    pub data_point_ms: i64,
    pub monitor_cadence: MonitorCadence,
    pub freshness_ref_ms: i64,
    pub already_in_effect: bool,
}

/// Checks whether a metric series has sufficient coverage across `[window_start_ms, window_end_ms]`
/// before firing an `All Values` (enforces StartsLate + Hole + Stale) or `Average` (enforces Stale)
/// filter. Skipped when `already_in_effect` is true.
///
/// Each data point is a time bucket stamped with its start, so it stands for `data_point_ms` from
/// there (`WindowCoverage.ts`'s `readingSpanMs`). Passing `monitor_interval_ms: None` indicates
/// no series of the monitor had two distinct points in the window (matching TS `null`).
#[allow(clippy::too_many_arguments)]
pub fn check_metric_window_coverage(
    agg_type: &str,
    sorted_times_ms: &[i64],
    window_start_ms: i64,
    window_end_ms: i64,
    data_point_ms: i64,
    monitor_interval_ms: Option<i64>,
    freshness_ref_ms: i64,
    already_in_effect: bool,
) -> bool {
    let monitor_cadence = match monitor_interval_ms {
        Some(ms) => MonitorCadence::Known(ms),
        None => MonitorCadence::NoSeriesHasTwoPoints,
    };
    check_metric_window_coverage_with_cadence(&MetricWindowCoverageInput {
        agg_type,
        sorted_times_ms,
        window_start_ms,
        window_end_ms,
        data_point_ms,
        monitor_cadence,
        freshness_ref_ms,
        already_in_effect,
    })
}

/// Same as [`check_metric_window_coverage`] with explicit three-state [`MonitorCadence`].
pub fn check_metric_window_coverage_with_cadence(input: &MetricWindowCoverageInput<'_>) -> bool {
    let MetricWindowCoverageInput {
        agg_type,
        sorted_times_ms,
        window_start_ms,
        window_end_ms,
        data_point_ms,
        monitor_cadence,
        freshness_ref_ms,
        already_in_effect,
    } = *input;
    if already_in_effect {
        return true;
    }
    if !matches!(agg_type, "All Values" | "Average") {
        return true;
    }
    if sorted_times_ms.is_empty() {
        return false;
    }

    let own_gaps = gaps_ms(sorted_times_ms);
    let cadence_ms = if own_gaps.len() >= 2 {
        typical_gap_ms(&own_gaps).unwrap_or(0)
    } else if let MonitorCadence::Known(mon_iv) = monitor_cadence {
        mon_iv
    } else {
        // 2-point series (1 gap) falls back to its own gap when no monitor cadence is known.
        typical_gap_ms(&own_gaps).unwrap_or(0)
    };

    let interval_ms = cadence_ms.max(data_point_ms.max(1_000));
    let allowed_gap_ms = ((interval_ms as f64) * 1.5).round() as i64;

    let first = sorted_times_ms[0];
    let last = sorted_times_ms[sorted_times_ms.len() - 1];

    // Walk back from newest point inside the window to detect holes (`WindowCoverage.ts:171-191`).
    let mut run_start_ms = last;
    let mut has_hole = false;
    if sorted_times_ms.len() >= 2 {
        for idx in (0..sorted_times_ms.len() - 1).rev() {
            if run_start_ms <= window_start_ms {
                break;
            }
            let hole_ms = sorted_times_ms[idx + 1] - (sorted_times_ms[idx] + data_point_ms);
            if hole_ms > allowed_gap_ms {
                has_hole = true;
                break;
            }
            run_start_ms = sorted_times_ms[idx];
        }
    }
    let clipped_run_start = run_start_ms.clamp(window_start_ms, window_end_ms);

    let since_newest_reading_ms = (window_end_ms - (last + data_point_ms)).max(0);
    let fresh_as_of = freshness_ref_ms.min(window_end_ms);
    let stale_for_ms = (fresh_as_of - (last + data_point_ms)).max(0);

    let is_stale = stale_for_ms > allowed_gap_ms;
    let starts_late = (first - window_start_ms) > allowed_gap_ms;
    let has_shortfall = is_stale || has_hole || starts_late;

    // Lone data point rule (`MetricWindowCoverage.ts:285-305`):
    // When no series of the monitor has two data points in the window, a single point
    // sitting strictly inside the window (past the newest edge by the clock AND at least
    // one bucket past window start) is taken to cover the window.
    let is_stale_by_clock = since_newest_reading_ms > allowed_gap_ms;
    if monitor_cadence == MonitorCadence::NoSeriesHasTwoPoints
        && own_gaps.is_empty()
        && has_shortfall
        && is_stale_by_clock
        && clipped_run_start - window_start_ms >= data_point_ms
    {
        return true;
    }

    match agg_type {
        "Average" => !is_stale,
        "All Values" => !has_shortfall,
        _ => true,
    }
}

/// Parses a `LearnedBaseline` from a JSON value embedded in a monitor response.
pub fn parse_learned_baseline(val: Option<&Value>) -> Option<LearnedBaseline> {
    let v = val?;
    serde_json::from_value::<LearnedBaseline>(v.clone()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE_MS: i64 = 60_000;

    /// Whether `agg_type` may be judged over minute buckets starting at `times_ms`, in a window
    /// from 0 to `window_end_ms`, by the window's end (judged alone, without monitor-wide cadence).
    fn covered(agg_type: &str, times_ms: &[i64], window_end_ms: i64) -> bool {
        check_metric_window_coverage_with_cadence(&MetricWindowCoverageInput {
            agg_type,
            sorted_times_ms: times_ms,
            window_start_ms: 0,
            window_end_ms,
            data_point_ms: MINUTE_MS,
            monitor_cadence: MonitorCadence::Unknown,
            freshness_ref_ms: window_end_ms,
            already_in_effect: false,
        })
    }

    /// A bucket stands for the minute after its start (`WindowCoverage.ts`), so a series is stale
    /// once its newest bucket ended more than a minute and a half before the window's end. One
    /// that started 100s before the end has data until 40s before it: a reading taken 55s into
    /// its minute, judged 45s later.
    #[test]
    fn a_series_is_stale_from_the_end_of_its_newest_bucket() {
        let end = 10 * MINUTE_MS;
        assert!(covered("Average", &[end - 100_000], end));
        assert!(covered("Average", &[end - 150_000], end));
        assert!(!covered("Average", &[end - 151_000], end));
        // Every minute from 0 to 7: the newest bucket ends at 8 minutes.
        let every_minute: Vec<i64> = (0..8).map(|m| m * MINUTE_MS).collect();
        assert!(covered("All Values", &every_minute, 8 * MINUTE_MS + 90_000));
        assert!(!covered(
            "All Values",
            &every_minute,
            8 * MINUTE_MS + 91_000
        ));
    }

    /// Between two buckets, the time neither stands for may be a minute and a half: one missing
    /// bucket is bridged, two are a hole. Average judges what arrived, holes and all.
    #[test]
    fn all_values_bridges_one_missing_bucket_and_not_two() {
        let minutes = |at: &[i64]| at.iter().map(|m| m * MINUTE_MS).collect::<Vec<_>>();
        assert!(covered(
            "All Values",
            &minutes(&[0, 1, 2, 4]),
            5 * MINUTE_MS
        ));
        assert!(!covered(
            "All Values",
            &minutes(&[0, 1, 2, 5]),
            6 * MINUTE_MS
        ));
        assert!(covered("Average", &minutes(&[0, 1, 2, 5]), 6 * MINUTE_MS));
    }

    #[test]
    fn unit_conversion_handles_bytes_iec_time_percent_and_bits() {
        // 8 GiB in bytes -> GB / GiB
        let eight_gb_in_bytes = 8_000_000_000.0;
        assert!((convert_metric_unit(eight_gb_in_bytes, Some("B"), Some("GB")) - 8.0).abs() < 1e-9);
        assert!(
            (convert_metric_unit(8.0 * 1024.0_f64.powi(3), Some("bytes"), Some("GiB")) - 8.0).abs()
                < 1e-9
        );
        // Fraction 0.95 -> 95%
        assert!((convert_metric_unit(0.95, Some("1"), Some("%")) - 95.0).abs() < 1e-9);
        // 500 ms -> 0.5 s
        assert!((convert_metric_unit(500.0, Some("ms"), Some("s")) - 0.5).abs() < 1e-9);
        // Cross-family passes through unchanged
        assert!((convert_metric_unit(42.0, Some("B"), Some("ms")) - 42.0).abs() < 1e-9);
    }

    #[test]
    fn stored_hour_of_week_roundtrips_including_monday_wrap() {
        // Monday 00:00 (ISO 0) wraps to 232 in ClickHouse MV!
        assert_eq!(to_stored_hour_of_week(0), 232);
        assert_eq!(from_stored_hour_of_week(232), 0);
        // Tuesday 00:00 (ISO 24) stores as 0!
        assert_eq!(to_stored_hour_of_week(24), 0);
        assert_eq!(from_stored_hour_of_week(0), 24);
        for h in 0..168u8 {
            assert_eq!(from_stored_hour_of_week(to_stored_hour_of_week(h)), h);
        }
    }

    #[test]
    fn anomaly_and_forecast_fire_accurately() {
        let base = build_baseline_from_samples(&[10.0, 11.0, 9.0, 10.5, 9.5, 10.0], 2, 5);
        assert!(!base.is_learning);
        assert!(evaluate_anomaly_value(
            "CPU",
            25.0,
            &base,
            "Anomalously High",
            Some("Medium"),
            None,
            None,
            true,
            1.0
        )
        .is_some());
        assert!(evaluate_anomaly_value(
            "CPU",
            10.2,
            &base,
            "Anomalously High",
            Some("Medium"),
            None,
            None,
            true,
            1.0
        )
        .is_none());

        // Linear ramp +10 per hour over 10 hours -> in +2 hours reaches 120 (> 110).
        let start = 1_700_000_000_000i64;
        let pts: Vec<(i64, f64)> = (0..=10)
            .map(|h| (start + h * 3_600_000, (h * 10) as f64))
            .collect();
        let end = start + 10 * 3_600_000;
        assert!(evaluate_metric_forecast(
            "Disk",
            &pts,
            start,
            end,
            2.0,
            110.0,
            "Forecast Above",
            3_600_000,
            end
        )
        .is_some());
        assert!(evaluate_metric_forecast(
            "Disk",
            &pts,
            start,
            end,
            2.0,
            150.0,
            "Forecast Above",
            3_600_000,
            end
        )
        .is_none());
    }

    #[test]
    fn metric_window_coverage_lone_point_two_point_and_late_freshness_match_node() {
        let end = 15 * MINUTE_MS;

        // 1. Lone data point inside window when no monitor series has 2 points (`None` / `NoSeriesHasTwoPoints`):
        //    strictly inside (stale by clock AND >= 1 bucket after window start) -> covered!
        assert!(check_metric_window_coverage(
            "All Values",
            &[5 * MINUTE_MS],
            0,
            end,
            MINUTE_MS,
            None,
            end,
            false
        ));
        assert!(check_metric_window_coverage(
            "Average",
            &[5 * MINUTE_MS],
            0,
            end,
            MINUTE_MS,
            None,
            end,
            false
        ));
        // Brand-new lone point at right edge (not stale by clock) -> waits!
        assert!(!check_metric_window_coverage(
            "All Values",
            &[14 * MINUTE_MS],
            0,
            end,
            MINUTE_MS,
            None,
            end,
            false
        ));
        // Lone point in first bucket (about to age off left edge) -> waits!
        assert!(!check_metric_window_coverage(
            "All Values",
            &[30_000],
            0,
            end,
            MINUTE_MS,
            None,
            end,
            false
        ));
        // Lone point when another series / cadenceMetricAlias reports every minute -> waits!
        assert!(!check_metric_window_coverage(
            "All Values",
            &[5 * MINUTE_MS],
            0,
            end,
            MINUTE_MS,
            Some(MINUTE_MS),
            end,
            false
        ));

        // 2. Two-point series (5-minute collector over 10-minute window) infers 5m cadence from own_gaps
        //    when monitor_interval_ms is None.
        assert!(check_metric_window_coverage(
            "All Values",
            &[2 * MINUTE_MS, 7 * MINUTE_MS],
            0,
            10 * MINUTE_MS,
            MINUTE_MS,
            None,
            10 * MINUTE_MS,
            false
        ));

        // 3. Late-arriving CloudWatch metric (newest point 15m behind wall-clock end=30m):
        //    comparing against wall-clock rejects it, while freshness_ref = newest + bucket accepts it!
        let cw_end = 30 * MINUTE_MS;
        let cw_pts: Vec<i64> = (0..=15).map(|m| m * MINUTE_MS).collect();
        let cw_newest = 15 * MINUTE_MS;
        assert!(!check_metric_window_coverage(
            "All Values",
            &cw_pts,
            0,
            cw_end,
            MINUTE_MS,
            Some(MINUTE_MS),
            cw_end,
            false
        ));
        assert!(check_metric_window_coverage(
            "All Values",
            &cw_pts,
            0,
            cw_end,
            MINUTE_MS,
            Some(MINUTE_MS),
            cw_newest + MINUTE_MS,
            false
        ));
    }

    #[test]
    fn anomaly_honors_median_and_mad_ampersand_sigma_count_and_min_samples() {
        // Skewed baseline: mean=100, stddev=80 (wide mean band), median=10, mad=1 (tight median band).
        let skewed = LearnedBaseline {
            sample_count: 8,
            mean: 100.0,
            stddev: 80.0,
            median: Some(10.0),
            mad: Some(1.0),
            min: Some(8.0),
            max: Some(800.0),
            earlier_weeks: 2,
            is_learning: false,
            is_flat_history: false,
            level_variance: 0.0,
        };
        // Under Mean & Std Dev, value 25 is well inside 100 ± 240.
        assert!(evaluate_anomaly_value_with_options(
            "Latency",
            25.0,
            &skewed,
            "Anomalously High",
            AnomalyEvalOptions {
                sensitivity: Some("Medium"),
                method: Some("Mean & Std Dev"),
                allow_low: true,
                unit_scale_factor: 1.0,
                ..AnomalyEvalOptions::default()
            }
        )
        .is_none());
        // Under canonical "Median & MAD" (with ampersand), band is 10 ± 3*1.4826 = [5.55, 14.45] -> 25 fires!
        assert!(evaluate_anomaly_value_with_options(
            "Latency",
            25.0,
            &skewed,
            "Anomalously High",
            AnomalyEvalOptions {
                sensitivity: Some("Medium"),
                method: Some("Median & MAD"),
                allow_low: true,
                unit_scale_factor: 1.0,
                ..AnomalyEvalOptions::default()
            }
        )
        .is_some());
        // Custom `sigma_count = 12.0` widens Median & MAD band to 10 ± 17.79 = 27.79 -> 25 does NOT fire!
        assert!(evaluate_anomaly_value_with_options(
            "Latency",
            25.0,
            &skewed,
            "Anomalously High",
            AnomalyEvalOptions {
                sensitivity: Some("High"),
                method: Some("Median & MAD"),
                sigma_count: Some(12.0),
                allow_low: true,
                unit_scale_factor: 1.0,
                ..AnomalyEvalOptions::default()
            }
        )
        .is_none());
        // Custom `min_samples = 10` suppresses alert because sample_count is 8 < 10!
        assert!(evaluate_anomaly_value_with_options(
            "Latency",
            25.0,
            &skewed,
            "Anomalously High",
            AnomalyEvalOptions {
                sensitivity: Some("Medium"),
                method: Some("Median & MAD"),
                min_samples: Some(10),
                allow_low: true,
                unit_scale_factor: 1.0,
                ..AnomalyEvalOptions::default()
            }
        )
        .is_none());
    }
}
