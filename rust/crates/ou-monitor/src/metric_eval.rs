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
    if !current_value.is_finite() || baseline.is_learning || baseline.sample_count < 5 {
        return None;
    }

    let sigma = anomaly_sigma(sensitivity);
    let use_median_mad = method.map(str::trim).is_some_and(|m| {
        m.eq_ignore_ascii_case("MedianMad") || m.eq_ignore_ascii_case("Median + MAD")
    });

    let center = if use_median_mad {
        baseline.median.unwrap_or(baseline.mean) * unit_scale_factor
    } else {
        baseline.mean * unit_scale_factor
    };
    let raw_spread = if use_median_mad {
        baseline.mad.map(|m| m * 1.4826).unwrap_or(baseline.stddev)
    } else {
        baseline.stddev
    };
    let total_spread = (raw_spread * raw_spread + baseline.level_variance.max(0.0)).sqrt()
        * unit_scale_factor.abs();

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

    let is_high = current_value > upper && minimum_count.is_none_or(|min_c| current_value >= min_c);
    let is_low = allow_low && current_value < lower;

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
    if baseline.is_learning || baseline.sample_count < 5 {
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
    evaluate_anomaly_value(
        subject,
        current_count,
        &adjusted,
        filter_type,
        sensitivity,
        method,
        minimum_count,
        true,
        1.0,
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

/// Checks whether a metric series has sufficient coverage across `[window_start_ms, window_end_ms]`
/// before firing an `All Values` (enforces StartsLate + Hole + Stale) or `Average` (enforces Stale)
/// filter. Skipped when `already_in_effect` is true.
///
/// Each data point is a time bucket stamped with its start, so it stands for `data_point_ms` from
/// there (`WindowCoverage.ts`'s `readingSpanMs`): a series is stale once the end of its newest
/// bucket lies more than the allowed gap before `freshness_ref_ms`, and two data points leave a
/// hole when more than the allowed gap lies between the end of one bucket and the start of the
/// next.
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
    if already_in_effect {
        return true;
    }
    if !matches!(agg_type, "All Values" | "Average") {
        return true;
    }
    if sorted_times_ms.is_empty() {
        return false;
    }

    let own_typical_gap = if sorted_times_ms.len() >= 3 {
        let mut gaps: Vec<i64> = sorted_times_ms
            .windows(2)
            .map(|w| w[1] - w[0])
            .filter(|&g| g > 0)
            .collect();
        if gaps.len() >= 2 {
            gaps.sort_unstable();
            Some(gaps[(gaps.len() - 1) / 2])
        } else {
            None
        }
    } else {
        None
    };

    let cadence_ms = own_typical_gap
        .or(monitor_interval_ms)
        .unwrap_or(data_point_ms)
        .max(data_point_ms.max(1_000));
    let allowed_gap_ms = ((cadence_ms as f64) * 1.5).round() as i64;

    let first = sorted_times_ms[0];
    let last = sorted_times_ms[sorted_times_ms.len() - 1];

    // Stale check applies to both `All Values` and `Average`.
    if freshness_ref_ms - (last + data_point_ms) > allowed_gap_ms {
        return false;
    }

    if agg_type == "All Values" {
        // Lone data point rule: if no cadence across the monitor yet, a single point
        // inside a window wider than one bucket isn't yet covered unless it spans the window.
        if sorted_times_ms.len() == 1 && window_end_ms - window_start_ms > allowed_gap_ms {
            return false;
        }
        if first - window_start_ms > allowed_gap_ms {
            return false;
        }
        for pair in sorted_times_ms.windows(2) {
            if pair[1] - (pair[0] + data_point_ms) > allowed_gap_ms {
                return false;
            }
        }
    }
    true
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
    /// from 0 to `window_end_ms`, by the window's end.
    fn covered(agg_type: &str, times_ms: &[i64], window_end_ms: i64) -> bool {
        check_metric_window_coverage(
            agg_type,
            times_ms,
            0,
            window_end_ms,
            MINUTE_MS,
            None,
            window_end_ms,
            false,
        )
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
}
