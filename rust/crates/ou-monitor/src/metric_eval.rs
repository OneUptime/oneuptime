//! Metric unit conversion, OLS forecasting, and metric window coverage (`#14431` Finding 2,
//! matching Node's `MetricUnitUtil.ts`, `MetricForecast.ts`, and `MetricWindowCoverage.ts`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
        "kb" | "kilobyte" | "kilobytes" | "kby" => Some((UnitFamily::Bytes, 1e3)),
        "mb" | "megabyte" | "megabytes" | "mby" => Some((UnitFamily::Bytes, 1e6)),
        "gb" | "gigabyte" | "gigabytes" | "gby" => Some((UnitFamily::Bytes, 1e9)),
        "tb" | "terabyte" | "terabytes" | "tby" => Some((UnitFamily::Bytes, 1e12)),
        "pb" | "petabyte" | "petabytes" | "pby" => Some((UnitFamily::Bytes, 1e15)),
        "kib" | "kiby" | "kibibyte" | "kibibytes" => Some((UnitFamily::Bytes, 1024.0)),
        "mib" | "miby" | "mebibyte" | "mebibytes" => Some((UnitFamily::Bytes, 1024.0 * 1024.0)),
        "gib" | "giby" | "gibibyte" | "gibibytes" => {
            Some((UnitFamily::Bytes, 1024.0 * 1024.0 * 1024.0))
        }
        "tib" | "tiby" | "tebibyte" | "tebibytes" => Some((UnitFamily::Bytes, 1024.0_f64.powi(4))),
        "pib" | "piby" | "pebibyte" | "pebibytes" => Some((UnitFamily::Bytes, 1024.0_f64.powi(5))),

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

/// The base unit that `unit` is a multiple of, and how many of it one is: 1,000 `B` for a `kB`.
pub(crate) fn scale_of_unit(unit: &str) -> Option<(&'static str, f64)> {
    let (family, factor) = unit_scale(unit)?;
    let base = match family {
        UnitFamily::Bytes => "B",
        UnitFamily::Time => "sec",
        UnitFamily::Percent => "%",
        UnitFamily::Bits => "bit",
    };
    Some((base, factor))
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
#[cfg(any(test, feature = "testkit"))]
pub fn unit_conversion_factor(from_unit: Option<&str>, to_unit: Option<&str>) -> f64 {
    convert_metric_unit(1.0, from_unit, to_unit)
}

// ============================================================================
// 2. When a series' data arrived (`MetricSeriesArrivalUtil.ts`)
// ============================================================================

/// How many times how often a series reports, or its data arrives, it may go without before it
/// counts as missing: a window that starts mid-cycle has its first data point up to one interval
/// in, and the half absorbs jitter. Between two data points it bridges one missing one.
const REPORTING_TOLERANCE: f64 = 1.5;

/// When a metric series' data arrived at OneUptime, as opposed to the time its data points
/// measure (`MetricSeriesArrival`). Data that is late - a source late by design, a collector
/// whose clock runs behind - keeps arriving, and data that stopped does not: only this tells
/// the two apart.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricSeriesArrival {
    /// How long before the end of the window nothing new had arrived.
    pub since_newest_arrival_ms: f64,
    /// How long after the time it measures the newest data point arrived.
    pub lag_ms: f64,
    /// How often data arrives, when it arrived in more than one minute.
    pub arrival_interval_ms: Option<f64>,
}

/// What a read of a series' rows says about when they arrived, in milliseconds since 1970.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeriesArrivalRead {
    pub newest_arrival_ms: f64,
    pub oldest_arrival_ms: f64,
    /// How many distinct minutes something arrived in.
    pub arrival_minutes: f64,
    pub newest_point_arrival_ms: f64,
    pub newest_point_time_ms: f64,
}

impl MetricSeriesArrival {
    /// A series' arrival as of `as_of_ms`, the end of the window its rows were read over. `None`
    /// when the read gave no usable time.
    pub fn from_read(as_of_ms: i64, read: SeriesArrivalRead) -> Option<Self> {
        let is_time = |ms: f64| ms.is_finite() && ms > 0.0;
        let newest = read.newest_arrival_ms;
        if as_of_ms <= 0 || !is_time(newest) {
            return None;
        }
        let oldest = if is_time(read.oldest_arrival_ms) {
            read.oldest_arrival_ms.min(newest)
        } else {
            newest
        };
        // Shared out over the minutes something arrived in, not the rows: a source that writes
        // five minutes of data points at once arrives every five minutes.
        let span = newest - oldest;
        let minutes = read.arrival_minutes.floor();
        let arrival_interval_ms =
            (minutes >= 2.0 && span >= 60_000.0).then_some(span / (minutes - 1.0));
        let lag_ms = if is_time(read.newest_point_arrival_ms) && is_time(read.newest_point_time_ms)
        {
            (read.newest_point_arrival_ms - read.newest_point_time_ms).max(0.0)
        } else {
            0.0
        };
        Some(Self {
            since_newest_arrival_ms: (as_of_ms as f64 - newest).max(0.0),
            lag_ms,
            arrival_interval_ms,
        })
    }

    /// The arrival of a formula, from those of the queries it reads: as fresh as the stalest of
    /// them, as late as the latest, and as seldom as the slowest. A query whose arrivals were not
    /// read was not behind, and is left out; `None` when none was read.
    pub fn combined(arrivals: impl IntoIterator<Item = Option<Self>>) -> Option<Self> {
        let later = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        arrivals.into_iter().flatten().reduce(|a, b| Self {
            since_newest_arrival_ms: a.since_newest_arrival_ms.max(b.since_newest_arrival_ms),
            lag_ms: a.lag_ms.max(b.lag_ms),
            arrival_interval_ms: later(a.arrival_interval_ms, b.arrival_interval_ms),
        })
    }

    /// The arrival of a formula that reads nothing but counts: it has a point wherever any of
    /// them has one, so it is as fresh as the freshest. `None`, which is fresh, when the arrivals
    /// of one were not read.
    pub(crate) fn freshest(arrivals: impl IntoIterator<Item = Option<Self>>) -> Option<Self> {
        let arrivals: Option<Vec<Self>> = arrivals.into_iter().collect();
        let since = |arrival: &Self| arrival.since_newest_arrival_ms;
        arrivals?
            .into_iter()
            .min_by(|a, b| since(a).total_cmp(&since(b)))
    }
}

// ============================================================================
// 3. OLS Linear Forecast (`MetricForecast.ts`)
// ============================================================================

/// Minimum share of window duration spanned by data points before forecasting.
const MINIMUM_HISTORY_SHARE: f64 = 0.5;
const HOUR_IN_MS: f64 = 3_600_000.0;

/// What a forecast follows the trend of, and how far.
#[derive(Debug, Clone, Copy)]
pub struct MetricForecastInput<'a> {
    /// `(time in milliseconds, value)`, in any order.
    pub points: &'a [(i64, f64)],
    pub window_start_ms: i64,
    pub window_end_ms: i64,
    pub horizon_hours: f64,
    pub threshold: f64,
    pub filter_type: &'a str,
    /// How long one data point stands for: the width of the time buckets.
    pub data_point_ms: i64,
    /// The newest data point of any of the monitor's series, for a monitor whose data may all
    /// arrive late: the series' newest one is measured against it, not against the window's end.
    pub monitor_newest_data_point_ms: Option<i64>,
    /// When the series' data arrived, when that was read. It decides on its own whether the
    /// series is stale.
    pub arrival: Option<MetricSeriesArrival>,
}

/// Where the trend of a series is headed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MetricForecast {
    /// Where the trend says the metric is now.
    pub(crate) now: f64,
    /// Where it says it is at the end of the horizon.
    pub(crate) projected: f64,
    /// Below 0 when it falls.
    pub(crate) change_per_day: f64,
    /// How long until it crosses the threshold: 0 when it is past it, `None` when it is flat or
    /// heads away.
    pub(crate) reaches_threshold_in_ms: Option<f64>,
    /// How many data points the trend was fitted to.
    pub(crate) samples: usize,
    pub(crate) window_ms: i64,
    /// How far ahead it looks.
    pub(crate) horizon_hours: f64,
    /// Whether it is about a rise above the threshold, and not a fall below it.
    pub(crate) is_above: bool,
}

/// What a forecast makes of the data points of a series.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ForecastOutcome {
    /// The trend is past the threshold at the end of the horizon.
    Met(MetricForecast),
    NotMet(MetricForecast),
    /// There is too little data to read a trend from.
    Learning {
        data_points: usize,
        /// How far apart the oldest and the newest of them are.
        history_ms: f64,
    },
    /// The data stopped coming: how old its newest data point is.
    Stale {
        age_ms: f64,
    },
}

impl MetricForecast {
    /// The trend of the points, followed to the end of the horizon. `None` when their data is too
    /// short or too old to say.
    pub(crate) fn of(input: &MetricForecastInput<'_>) -> Option<Self> {
        if !input.threshold.is_finite() {
            return None;
        }
        match evaluate_metric_forecast(input) {
            ForecastOutcome::Met(forecast) | ForecastOutcome::NotMet(forecast) => Some(forecast),
            ForecastOutcome::Learning { .. } | ForecastOutcome::Stale { .. } => None,
        }
    }
}

/// Evaluates `Forecast Above` / `Forecast Below`: where the trend of the points is at the end of
/// the horizon.
pub fn evaluate_metric_forecast(input: &MetricForecastInput<'_>) -> ForecastOutcome {
    let MetricForecastInput {
        window_start_ms,
        window_end_ms,
        horizon_hours,
        threshold,
        ..
    } = *input;
    let mut pts: Vec<(i64, f64)> = input
        .points
        .iter()
        .copied()
        .filter(|(_, v)| v.is_finite())
        .collect();
    pts.sort_by_key(|(t, _)| *t);
    let oldest_ms = pts.first().map_or(0, |(t, _)| *t);
    let newest_ms = pts.last().map_or(0, |(t, _)| *t);
    let window_ms = (window_end_ms - window_start_ms).max(1) as f64;
    let history_ms = (newest_ms - oldest_ms) as f64;
    let learning = ForecastOutcome::Learning {
        data_points: pts.len(),
        history_ms,
    };
    if pts.len() < 3 || history_ms < MINIMUM_HISTORY_SHARE * window_ms {
        return learning;
    }

    // Stale, its data stopped coming: older than 5% of the window, or than three data points.
    let stale_after_ms = (0.05 * window_ms).max((3 * input.data_point_ms.max(1_000)) as f64);
    let (is_stale, reference) = match input.arrival {
        // Data that comes in batches may also go one and a half batches without a new one.
        Some(arrival) => {
            let interval = arrival.arrival_interval_ms.unwrap_or(0.0);
            let stale_after_ms = stale_after_ms.max(interval * REPORTING_TOLERANCE);
            let is_stale = arrival.since_newest_arrival_ms > stale_after_ms;
            (is_stale, window_end_ms)
        }
        None => {
            let reference = input.monitor_newest_data_point_ms.unwrap_or(window_end_ms);
            ((reference - newest_ms) as f64 > stale_after_ms, reference)
        }
    };
    if is_stale {
        return ForecastOutcome::Stale {
            age_ms: (reference - newest_ms).max(0) as f64,
        };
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
        return learning;
    }
    let slope = cov / var;
    let value_at = |ms: f64| mean_v + slope * (ms - mean_t);
    let now = value_at(window_end_ms as f64);
    let projected = value_at(window_end_ms as f64 + horizon_hours * HOUR_IN_MS);
    if !projected.is_finite() {
        return learning;
    }
    let is_above = input.filter_type == "Forecast Above";
    let is_past = |value: f64| (is_above && value > threshold) || (!is_above && value < threshold);
    let is_heading_there = (is_above && slope > 0.0) || (!is_above && slope < 0.0);
    let reaches_threshold_in_ms = match (is_past(now), is_heading_there) {
        (true, _) => Some(0.0),
        (false, true) => Some((threshold - now) / slope),
        (false, false) => None,
    };
    let forecast = MetricForecast {
        now,
        projected,
        change_per_day: slope * 24.0 * HOUR_IN_MS,
        reaches_threshold_in_ms,
        samples: pts.len(),
        window_ms: (window_end_ms - window_start_ms).max(0),
        horizon_hours,
        is_above,
    };
    if is_past(projected) {
        ForecastOutcome::Met(forecast)
    } else {
        ForecastOutcome::NotMet(forecast)
    }
}

// ============================================================================
// 4. Metric Window Coverage (`MetricWindowCoverage.ts`, `WindowCoverage.ts`)
// ============================================================================

/// How far apart the data points of every series of one query or formula are, and how far they
/// reach: what a series with too few data points of its own is judged by.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EverySeriesTimes {
    /// How many times each gap, in milliseconds, lies between two data points in a row.
    gaps: BTreeMap<i64, u64>,
    newest_ms: Option<i64>,
}

impl EverySeriesTimes {
    fn of_one(times_ms: &[i64]) -> Self {
        let mut times = Self::default();
        times.add_series(times_ms);
        times
    }

    /// Adds the data points of one more series, in any order.
    pub fn add_series(&mut self, times_ms: &[i64]) {
        for gap in gaps_ms(times_ms) {
            *self.gaps.entry(gap).or_default() += 1;
        }
        self.newest_ms = self.newest_ms.max(times_ms.iter().copied().max());
    }

    /// The newest data point of any series.
    pub fn newest_ms(&self) -> Option<i64> {
        self.newest_ms
    }

    /// How often the series report (`getMonitorIntervalMs`): the lower median of the gaps between
    /// the data points in a row of every series, and of every series of `also`, pooled. `None`
    /// when no series has two.
    pub fn interval_ms(&self, also: Option<&Self>) -> Option<i64> {
        let mut gaps = self.gaps.clone();
        for (gap, count) in also.into_iter().flat_map(|also| &also.gaps) {
            *gaps.entry(*gap).or_default() += count;
        }
        let count: u64 = gaps.values().sum();
        let mut up_to_the_median = count.div_ceil(2);
        for (gap, count) in gaps {
            if up_to_the_median <= count {
                return Some(gap);
            }
            up_to_the_median -= count;
        }
        None
    }
}

/// The gaps between data points in a row, oldest first. Two at the same time say nothing of how
/// often a series reports.
pub(crate) fn gaps_ms(times_ms: &[i64]) -> Vec<i64> {
    let mut sorted = times_ms.to_vec();
    sorted.sort_unstable();
    sorted
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .filter(|gap| *gap > 0)
        .collect()
}

/// Why the data points of a series do not cover the window they are judged over. Of several, the
/// most recent one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowShortfall {
    /// Its data stopped part way through.
    Stale,
    /// Two of its data points are further apart than it reports.
    Hole,
    /// Its first data point is too far after the window's start: it only just appeared.
    StartsLate,
}

/// What a series waits for before the window it is judged over can be judged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowWait {
    pub shortfall: WindowShortfall,
    /// How much of the window the newest data points cover without a hole.
    pub covered_ms: i64,
    /// How long the hole before them is, when there is one.
    pub hole_ms: Option<i64>,
    /// How long nothing new has come: no data, when it is known when that arrived, or else no
    /// data point.
    pub silent_ms: f64,
}

/// One series, and what its monitor's other series say of it.
#[derive(Debug, Clone, Copy)]
pub struct MetricWindowCoverageInput<'a> {
    /// The start of each data point's time bucket, in any order.
    pub times_ms: &'a [i64],
    pub window_start_ms: i64,
    pub window_end_ms: i64,
    /// How long one data point stands for: the width of the time buckets.
    pub data_point_ms: i64,
    /// How often the monitor's series report, when any of them shows it
    /// ([`EverySeriesTimes::interval_ms`]).
    pub monitor_interval_ms: Option<i64>,
    /// The newest data point of any of the monitor's series, for a monitor whose data may all
    /// arrive late: a series is then stale when its data stopped well before the others' did.
    pub monitor_newest_data_point_ms: Option<i64>,
    /// When the series' data arrived, when that was read. It decides on its own whether the
    /// series is stale.
    pub arrival: Option<MetricSeriesArrival>,
}

/// What the data points of a series need to cover the window, or `None` when they do: "All
/// Values" waits for it, and "Average" for data that has not stopped, before the window can be
/// judged.
///
/// `Array.every()` is true of a single reading, so without this a series that only just appeared
/// would match "all values over the last 15 minutes" off its first bad reading.
pub fn metric_window_wait(input: &MetricWindowCoverageInput<'_>) -> Option<WindowWait> {
    let mut times = input.times_ms.to_vec();
    times.sort_unstable();
    let (Some(&oldest), Some(&newest)) = (times.first(), times.last()) else {
        return Some(WindowWait {
            shortfall: WindowShortfall::Stale,
            covered_ms: 0,
            hole_ms: None,
            silent_ms: (input.window_end_ms - input.window_start_ms) as f64,
        });
    };
    let own = EverySeriesTimes::of_one(&times);
    let own_gaps: u64 = own.gaps.values().sum();
    // Its own cadence once it has two gaps to go by. With fewer - a series that only just
    // appeared, or whose two data points straddle a hole - how often the monitor's series report.
    let cadence = if own_gaps >= 2 {
        own.interval_ms(None)
    } else {
        input.monitor_interval_ms.or_else(|| own.interval_ms(None))
    };
    let data_point = input.data_point_ms;
    let interval = cadence.unwrap_or(0).max(data_point) as f64;
    let allowed_gap = interval * REPORTING_TOLERANCE;

    // Followed back from the newest data point until a hole, or the start of the window: a hole
    // before the window says nothing about it.
    let mut run_start = newest;
    let mut hole_ms = None;
    for time in times.iter().rev().skip(1) {
        if run_start <= input.window_start_ms {
            break;
        }
        let gap = run_start - (time + data_point);
        if gap as f64 > allowed_gap {
            hole_ms = Some(gap);
            break;
        }
        run_start = *time;
    }

    let newest_ends = newest + data_point;
    let is_stale = match input.arrival {
        Some(arrival) => {
            let interval = interval.max(arrival.arrival_interval_ms.unwrap_or(0.0));
            arrival.since_newest_arrival_ms > interval * REPORTING_TOLERANCE
        }
        None => {
            let fresh_as_of = input
                .monitor_newest_data_point_ms
                .map_or(input.window_end_ms, |monitor_newest| {
                    (monitor_newest + data_point).min(input.window_end_ms)
                });
            (fresh_as_of - newest_ends) as f64 > allowed_gap
        }
    };
    let shortfall = if is_stale {
        WindowShortfall::Stale
    } else if hole_ms.is_some() {
        WindowShortfall::Hole
    } else if (oldest - input.window_start_ms) as f64 > allowed_gap {
        WindowShortfall::StartsLate
    } else {
        return None;
    };

    // When no series has two data points in the window, it is no longer than the metric's own
    // interval - a collector that reads every ten minutes, watched over five - and waiting for
    // coverage would wait for ever. So a data point inside the window is judged on its value: not
    // while it is among the newest, where its series may only just have started, and not in the
    // window's first bucket, where it is the last one of a series that stopped. Its age is read
    // by the clock, as measured against the monitor's newest data point the only one is never old.
    let is_old_by_the_clock = (input.window_end_ms - newest_ends) as f64 > allowed_gap;
    let is_lone = input.monitor_interval_ms.is_none() && own_gaps == 0;
    let in_window = |time: i64| time.clamp(input.window_start_ms, input.window_end_ms);
    let run_start = in_window(run_start);
    if is_lone && is_old_by_the_clock && run_start - input.window_start_ms >= data_point {
        return None;
    }
    let since_newest = (input.window_end_ms - newest_ends).max(0) as f64;
    Some(WindowWait {
        shortfall,
        covered_ms: in_window(newest_ends) - run_start,
        hole_ms,
        silent_ms: input
            .arrival
            .map_or(since_newest, |arrival| arrival.since_newest_arrival_ms),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE_MS: i64 = 60_000;

    fn metric_window_shortfall(input: &MetricWindowCoverageInput<'_>) -> Option<WindowShortfall> {
        metric_window_wait(input).map(|wait| wait.shortfall)
    }

    /// Why data points in the minutes `at` do not cover the 15 minutes from 0, by the window's
    /// end. The minutes are of the only series, unless the monitor's series report every
    /// `monitor_minutes`.
    fn shortfall(at: &[f64], monitor_minutes: Option<i64>) -> Option<WindowShortfall> {
        metric_window_shortfall(&coverage_input(&minutes(at), monitor_minutes))
    }

    fn minutes(at: &[f64]) -> Vec<i64> {
        at.iter().map(|at| (at * MINUTE_MS as f64) as i64).collect()
    }

    fn coverage_input(
        times_ms: &[i64],
        monitor_minutes: Option<i64>,
    ) -> MetricWindowCoverageInput<'_> {
        let own = EverySeriesTimes::of_one(times_ms);
        MetricWindowCoverageInput {
            times_ms,
            window_start_ms: 0,
            window_end_ms: 15 * MINUTE_MS,
            data_point_ms: MINUTE_MS,
            monitor_interval_ms: monitor_minutes
                .map(|minutes| minutes * MINUTE_MS)
                .or_else(|| own.interval_ms(None)),
            monitor_newest_data_point_ms: None,
            arrival: None,
        }
    }

    /// A bucket stands for the minute after its start (`WindowCoverage.ts`), so a series is stale
    /// once its newest bucket ended more than a minute and a half before the window's end.
    #[test]
    fn a_series_is_stale_from_the_end_of_its_newest_bucket() {
        let until = |newest: f64| {
            let mut at: Vec<f64> = (0..12).map(f64::from).collect();
            at.push(newest);
            shortfall(&at, None)
        };
        assert_eq!(until(12.5), None);
        assert_eq!(until(12.49), Some(WindowShortfall::Stale));
    }

    /// Between two buckets, the time neither stands for may be a minute and a half: one missing
    /// bucket is bridged, two are a hole. A hole before the window says nothing about it.
    #[test]
    fn one_missing_bucket_is_bridged_and_two_are_a_hole() {
        let without = |missing: &[i32]| {
            let at: Vec<f64> = (0..15)
                .filter(|minute| !missing.contains(minute))
                .map(f64::from)
                .collect();
            shortfall(&at, None)
        };
        assert_eq!(without(&[]), None);
        assert_eq!(without(&[7]), None);
        assert_eq!(without(&[7, 8]), Some(WindowShortfall::Hole));
        assert_eq!(without(&[0]), None);
        assert_eq!(without(&[0, 1]), Some(WindowShortfall::StartsLate));
        // The most recent shortfall is the one named.
        assert_eq!(without(&[0, 1, 7, 8]), Some(WindowShortfall::Hole));
        assert_eq!(without(&[7, 8, 12, 13, 14]), Some(WindowShortfall::Stale));
        let mut before = vec![-3.0];
        before.extend((0..15).map(f64::from));
        assert_eq!(shortfall(&before, None), None);
    }

    /// The only data point of a monitor whose series never show two is judged on its value,
    /// unless it is among the newest, where its series may only just have started, or in the
    /// window's first minute, where it is the last one of a series that stopped.
    #[test]
    fn a_lone_data_point_is_judged_inside_the_window_only() {
        for (at, expected) in [
            (0.5, Some(WindowShortfall::Stale)),
            (1.0, None),
            (5.0, None),
            (12.49, None),
            (12.5, Some(WindowShortfall::StartsLate)),
            (14.0, Some(WindowShortfall::StartsLate)),
        ] {
            assert_eq!(shortfall(&[at], None), expected, "at {at}");
        }
        // Another series, or the query named for its cadence, reports every minute: this one
        // stopped, or only just appeared.
        assert_eq!(shortfall(&[5.0], Some(1)), Some(WindowShortfall::Stale));
        assert_eq!(
            shortfall(&[14.0], Some(1)),
            Some(WindowShortfall::StartsLate)
        );
        assert_eq!(shortfall(&[], None), Some(WindowShortfall::Stale));
    }

    /// Two data points show how often a series reports when no other series does; with others to
    /// go by, they may straddle a hole.
    #[test]
    fn two_data_points_are_judged_by_how_often_the_monitor_reports() {
        assert_eq!(shortfall(&[2.0, 9.0], None), None);
        assert_eq!(shortfall(&[2.0, 9.0], Some(7)), None);
        assert_eq!(
            shortfall(&[2.0, 13.0], Some(1)),
            Some(WindowShortfall::Hole)
        );
        // With two gaps of its own, a series is judged by them, whatever the others do.
        assert_eq!(shortfall(&[1.0, 6.0, 11.0], Some(1)), None);
    }

    /// Data that is late by design is measured against the monitor's newest, and against when it
    /// arrived when that is known.
    #[test]
    fn late_data_is_fresh_while_it_keeps_arriving() {
        let until_five: Vec<i64> = minutes(&[0.0, 1.0, 2.0, 3.0, 4.0]);
        let late = coverage_input(&until_five, None);
        assert_eq!(metric_window_shortfall(&late), Some(WindowShortfall::Stale));
        let reaching = |newest: f64| MetricWindowCoverageInput {
            monitor_newest_data_point_ms: Some((newest * MINUTE_MS as f64) as i64),
            ..late
        };
        assert_eq!(metric_window_shortfall(&reaching(4.0)), None);
        assert_eq!(metric_window_shortfall(&reaching(5.5)), None);
        assert_eq!(
            metric_window_shortfall(&reaching(5.6)),
            Some(WindowShortfall::Stale)
        );
        let arrived = |since_minutes: f64, every_minutes: Option<f64>| {
            let arrival = MetricSeriesArrival {
                since_newest_arrival_ms: since_minutes * MINUTE_MS as f64,
                lag_ms: 0.0,
                arrival_interval_ms: every_minutes.map(|minutes| minutes * MINUTE_MS as f64),
            };
            // It decides on its own, whatever the monitor's newest data point.
            metric_window_shortfall(&MetricWindowCoverageInput {
                arrival: Some(arrival),
                ..reaching(4.0)
            })
        };
        assert_eq!(arrived(1.5, None), None);
        assert_eq!(arrived(1.6, None), Some(WindowShortfall::Stale));
        assert_eq!(arrived(7.5, Some(5.0)), None);
        assert_eq!(arrived(7.6, Some(5.0)), Some(WindowShortfall::Stale));
    }

    /// The gaps of every series are pooled, and the lower median taken: a hole among beats, or
    /// one slow series among many, does not slow the monitor down.
    #[test]
    fn the_cadence_of_a_monitor_is_the_lower_median_of_every_gap() {
        let every_series = |series: &[&[f64]]| {
            let mut times = EverySeriesTimes::default();
            for at in series {
                times.add_series(&minutes(at));
            }
            times
        };
        let interval = |series: &[&[f64]]| every_series(series).interval_ms(None);
        assert_eq!(interval(&[]), None);
        assert_eq!(interval(&[&[1.0], &[2.0]]), None);
        assert_eq!(interval(&[&[1.0, 1.0, 6.0]]), Some(5 * MINUTE_MS));
        assert_eq!(interval(&[&[1.0, 2.0, 9.0]]), Some(MINUTE_MS));
        assert_eq!(
            interval(&[&[0.0, 5.0, 10.0], &[1.0, 2.0]]),
            Some(5 * MINUTE_MS)
        );
        let beat = every_series(&[&[0.0, 1.0, 2.0, 3.0]]);
        let slow = every_series(&[&[0.0, 5.0], &[7.0]]);
        assert_eq!(slow.interval_ms(Some(&beat)), Some(MINUTE_MS));
        assert_eq!(slow.newest_ms(), Some(7 * MINUTE_MS));
    }

    #[test]
    fn an_arrival_is_read_as_of_the_end_of_the_window() {
        let at = |minutes: f64| minutes * MINUTE_MS as f64;
        let read = SeriesArrivalRead {
            newest_arrival_ms: at(100.0),
            oldest_arrival_ms: at(80.0),
            arrival_minutes: 5.0,
            newest_point_arrival_ms: at(99.0),
            newest_point_time_ms: at(92.0),
        };
        let as_of = 103 * MINUTE_MS;
        let arrival = MetricSeriesArrival::from_read(as_of, read);
        assert_eq!(
            arrival,
            Some(MetricSeriesArrival {
                since_newest_arrival_ms: at(3.0),
                lag_ms: at(7.0),
                // 20 minutes over the four spaces between five minutes with arrivals.
                arrival_interval_ms: Some(at(5.0)),
            })
        );
        // One minute with arrivals, or minutes less than a minute apart, say nothing of how often.
        for read in [
            SeriesArrivalRead {
                arrival_minutes: 1.0,
                ..read
            },
            SeriesArrivalRead {
                oldest_arrival_ms: at(99.5),
                arrival_minutes: 2.0,
                ..read
            },
            SeriesArrivalRead {
                oldest_arrival_ms: 0.0,
                ..read
            },
        ] {
            let arrival = MetricSeriesArrival::from_read(as_of, read);
            assert_eq!(
                arrival.and_then(|arrival| arrival.arrival_interval_ms),
                None
            );
        }
        let nothing = SeriesArrivalRead {
            newest_arrival_ms: 0.0,
            ..read
        };
        assert_eq!(MetricSeriesArrival::from_read(as_of, nothing), None);

        // A formula is as fresh as the stalest of its queries, whichever were read.
        let fresh = MetricSeriesArrival {
            since_newest_arrival_ms: at(1.0),
            lag_ms: at(9.0),
            arrival_interval_ms: None,
        };
        assert_eq!(
            MetricSeriesArrival::combined([arrival, None, Some(fresh)]),
            Some(MetricSeriesArrival {
                since_newest_arrival_ms: at(3.0),
                lag_ms: at(9.0),
                arrival_interval_ms: Some(at(5.0)),
            })
        );
        assert_eq!(MetricSeriesArrival::combined([None, None]), None);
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

    /// Ten hours of data that grows by ten an hour, forecast two hours on: 120.
    #[test]
    fn a_forecast_follows_the_trend_to_its_horizon() {
        const HOUR_MS: i64 = 60 * MINUTE_MS;
        let ramp = |hours: std::ops::RangeInclusive<i64>| {
            hours
                .map(|hour| (hour * HOUR_MS, (hour * 10) as f64))
                .collect::<Vec<_>>()
        };
        let whole = ramp(0..=10);
        let input = MetricForecastInput {
            points: &whole,
            window_start_ms: 0,
            window_end_ms: 10 * HOUR_MS,
            horizon_hours: 2.0,
            threshold: 119.0,
            filter_type: "Forecast Above",
            data_point_ms: 5 * MINUTE_MS,
            monitor_newest_data_point_ms: None,
            arrival: None,
        };
        let is_met = |input: MetricForecastInput<'_>| {
            matches!(evaluate_metric_forecast(&input), ForecastOutcome::Met(_))
        };
        assert!(is_met(input));
        assert!(!is_met(MetricForecastInput {
            threshold: 121.0,
            ..input
        }));
        assert!(!is_met(MetricForecastInput {
            horizon_hours: 1.0,
            ..input
        }));
        let below = MetricForecastInput {
            filter_type: "Forecast Below",
            ..input
        };
        assert!(!is_met(below));
        assert!(is_met(MetricForecastInput {
            threshold: 121.0,
            ..below
        }));

        // Less than half of the window, or fewer than three data points, is no trend.
        assert!(is_met(MetricForecastInput {
            points: &whole[5..],
            ..input
        }));
        assert!(!is_met(MetricForecastInput {
            points: &whole[6..],
            ..input
        }));
        let two = [whole[0], whole[10]];
        assert!(!is_met(MetricForecastInput {
            points: &two,
            ..input
        }));

        // Data that stopped more than a twentieth of the window ago is not followed, unless all
        // of the monitor's is as late, or it still arrives.
        let stopped = MetricForecastInput {
            window_end_ms: 10 * HOUR_MS + 32 * MINUTE_MS,
            ..input
        };
        assert!(!is_met(stopped));
        assert!(is_met(MetricForecastInput {
            window_end_ms: 10 * HOUR_MS + 31 * MINUTE_MS,
            ..input
        }));
        assert!(is_met(MetricForecastInput {
            monitor_newest_data_point_ms: Some(10 * HOUR_MS),
            ..stopped
        }));
        let arrived = |since_minutes: f64, every_minutes: f64| MetricForecastInput {
            arrival: Some(MetricSeriesArrival {
                since_newest_arrival_ms: since_minutes * MINUTE_MS as f64,
                lag_ms: 0.0,
                arrival_interval_ms: Some(every_minutes * MINUTE_MS as f64),
            }),
            ..stopped
        };
        assert!(is_met(arrived(30.0, 1.0)));
        assert!(!is_met(arrived(33.0, 1.0)));
        assert!(is_met(arrived(44.0, 30.0)));
        assert!(!is_met(arrived(46.0, 30.0)));
    }
}
