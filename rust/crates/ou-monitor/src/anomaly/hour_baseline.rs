//! What is normal for an hour of a metric (Node's `MetricHourBaseline`): the same hour of the
//! week on the days before the one that is judged, as a mean and a spread.
//!
//! - Only earlier days. With the hour that is judged in its own baseline, a change counts as
//!   normal within minutes and its alert closes by itself.
//! - Two earlier weeks, unless the baseline window is shorter than that. One cannot show how far
//!   a week moves, so until then the hour is still being learned and judges nothing.
//! - The spread holds more than the samples of the earlier weeks measured: how far the level of
//!   the hour moves from one week to the next is not in them.
//! - A metric that held one value has no spread. It is left alone while it holds it, and a data
//!   point off that value is outside its band.

use super::settings::AnomalySettings;
use chrono::{DateTime, Datelike, Days, NaiveDate, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How many earlier weeks of its hour a baseline asks for (`METRIC_BASELINE_MINIMUM_WEEKS`).
const MINIMUM_WEEKS: u32 = 2;

const DAYS_IN_A_WEEK: u32 = 7;

/// A median absolute deviation as the standard deviation of a normal distribution.
const MEDIAN_TO_SIGMA: f64 = 1.4826;

/// A difference this small, as a share of the value, is the rounding of a mean and not a move.
const ROUNDING_SHARE: f64 = 1e-9;

/// The hour a data point is judged in. Its day tells what is earlier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JudgedHour {
    pub(crate) day: NaiveDate,
    /// From 0 at Monday 00:00 UTC to 167.
    pub(crate) hour_of_week: u32,
}

impl JudgedHour {
    pub(crate) fn of(time: DateTime<Utc>) -> Self {
        Self {
            day: time.date_naive(),
            hour_of_week: time.weekday().num_days_from_monday() * 24 + time.hour(),
        }
    }

    /// The hour as the hourly rollup of metrics numbers it: the week of its view starts a day
    /// late, and what falls below 0 is wrapped to 232 and more.
    pub(crate) const fn in_rollup(self) -> u32 {
        stored_hour(self.hour_of_week)
    }

    /// The same hour of every day of the week, as the rollup numbers them.
    pub(crate) fn of_every_day_in_rollup(self) -> [u32; 7] {
        let hour = self.hour_of_week % 24;
        std::array::from_fn(|day| stored_hour(day as u32 * 24 + hour))
    }

    /// When the hour of the day starts on each of the `window_days` days before the one judged.
    pub(crate) fn earlier_starts(self, window_days: u32) -> Vec<DateTime<Utc>> {
        let hour = self.hour_of_week % 24;
        (1..=u64::from(window_days))
            .rev()
            .filter_map(|days| {
                let day = self.day.checked_sub_days(Days::new(days))?;
                Some(day.and_hms_opt(hour, 0, 0)?.and_utc())
            })
            .collect()
    }
}

/// An hour of the week as the rollups number it.
pub(crate) const fn stored_hour(hour_of_week: u32) -> u32 {
    (hour_of_week + 256 - 24) % 256
}

/// The hour of the week a number of the rollup stands for.
pub(crate) const fn from_stored_hour(stored: u32) -> u32 {
    (stored + 24) % 256
}

/// One hour of one day of a metric.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DayRow {
    pub(crate) hour: JudgedHour,
    pub(crate) samples: f64,
    pub(crate) mean: f64,
    pub(crate) lowest: f64,
    pub(crate) highest: f64,
    /// Of the day's data points. The hourly rollup gives the variance of all days at once.
    pub(crate) variance: f64,
    /// How long the data points of that day are kept, when it is known.
    pub(crate) kept_until: Option<DateTime<Utc>>,
}

/// What the earlier weeks of an hour hold together.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct EarlierSamples {
    pub(crate) count: f64,
    pub(crate) mean: f64,
    pub(crate) stddev: f64,
}

/// How many samples a baseline of an hour takes when the condition does not say
/// (`MetricBaselineService.DEFAULT_MIN_SAMPLES`).
const DEFAULT_MIN_SAMPLES: f64 = 5.0;

/// How far back a baseline reads, and how many samples it takes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BaselineWindow {
    pub(crate) days: u32,
    pub(crate) min_samples: f64,
}

impl BaselineWindow {
    /// The one a condition asks for.
    pub(crate) fn of(settings: &AnomalySettings) -> Self {
        Self {
            days: settings.window_days,
            min_samples: settings.min_samples.unwrap_or(DEFAULT_MIN_SAMPLES),
        }
    }

    fn weeks_needed(self) -> usize {
        (self.days / DAYS_IN_A_WEEK).clamp(1, MINIMUM_WEEKS) as usize
    }
}

/// What is normal for an hour (`BaselineSummary`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HourBaseline {
    pub sample_count: f64,
    pub mean: f64,
    pub stddev: f64,
    /// Whether there are weeks and samples enough. Without, the hour judges nothing.
    pub is_reliable: bool,
    /// Every earlier sample held one value, and what is judged can have left it.
    pub left_flat_history: bool,
}

impl HourBaseline {
    /// Of the raw samples in a cell of the hourly rollup. `days` are the same hour of the day
    /// from the start of the baseline window on, the day that is judged included.
    pub(crate) fn of_samples(
        earlier: EarlierSamples,
        days: &[DayRow],
        judged: JudgedHour,
        window: BaselineWindow,
    ) -> Self {
        let own: Vec<&DayRow> = days
            .iter()
            .filter(|row| {
                row.hour.day >= judged.day && row.hour.hour_of_week == judged.hour_of_week
            })
            .collect();
        read(earlier, days, judged, |hours, flat_value| {
            (
                hours.len() >= window.weeks_needed()
                    && samples_of(hours) + samples_of(&own) >= window.min_samples,
                flat_value.is_some_and(|value| {
                    own.iter()
                        .any(|row| row.lowest != value || row.highest != value)
                }),
            )
        })
    }

    /// Of a query's own data points on the days before the one judged, each of them
    /// `minutes_per_point` long. `None` when there is none in this hour of the week.
    ///
    /// What the judged day would add is the data point that is judged: it counts as a sample,
    /// and if it is off the value of a flat history, that has been left.
    pub(crate) fn of_data_points(
        days: &[DayRow],
        judged: JudgedHour,
        window: BaselineWindow,
        minutes_per_point: f64,
    ) -> Option<Self> {
        let earlier = fold(days, judged)?;
        // The least number of samples is one of minutes: a data point of five counts as five.
        let min_points = (window.min_samples / minutes_per_point).ceil();
        Some(read(earlier, days, judged, |hours, flat_value| {
            (
                hours.len() >= window.weeks_needed() && samples_of(hours) + 1.0 >= min_points,
                flat_value.is_some(),
            )
        }))
    }

    /// The range values are normal in, or `None` when nothing can be judged by it: the metric
    /// has not moved, and any value would be outside.
    pub(crate) fn band(&self, sigmas: f64) -> Option<(f64, f64)> {
        let reach = if self.stddev > 0.0 && self.stddev.is_finite() {
            sigmas * self.stddev
        } else if self.stddev == 0.0 && self.left_flat_history {
            self.mean.abs() * ROUNDING_SHARE
        } else {
            return None;
        };
        Some((self.mean - reach, self.mean + reach))
    }

    /// The same in another unit. Units differ by a factor only.
    pub(crate) fn in_unit(self, convert: impl Fn(f64) -> f64) -> Self {
        Self {
            mean: convert(self.mean),
            stddev: convert(self.stddev),
            ..self
        }
    }
}

/// Whether a series' rows are kept long enough to hold the weeks a baseline asks for. One that
/// is only young learns, and one whose history leaves before it can be learned from never will.
pub(crate) fn keeps_weeks_needed(days: &[DayRow], window: BaselineWindow) -> bool {
    let known = days
        .iter()
        .filter_map(|row| Some((row.hour.day, row.kept_until?)));
    let Some((day, until)) = known.max_by_key(|(day, _)| *day) else {
        return true;
    };
    let kept_for = until.naive_utc() - day.and_time(chrono::NaiveTime::MIN);
    kept_for >= chrono::Duration::weeks(window.weeks_needed() as i64)
}

fn samples_of(rows: &[&DayRow]) -> f64 {
    rows.iter().map(|row| row.samples).sum()
}

fn weighted(rows: &[&DayRow], value: impl Fn(&DayRow) -> f64) -> f64 {
    let sum: f64 = rows.iter().map(|row| row.samples * value(row)).sum();
    sum / samples_of(rows)
}

/// The rows of the judged hour of the week on earlier days, and those of the same hour of any
/// earlier day.
fn earlier_rows(days: &[DayRow], judged: JudgedHour) -> (Vec<&DayRow>, Vec<&DayRow>) {
    let earlier: Vec<&DayRow> = days
        .iter()
        .filter(|row| row.hour.day < judged.day && row.samples > 0.0)
        .collect();
    let hours = earlier.iter().copied();
    let hours = hours.filter(|row| row.hour.hour_of_week == judged.hour_of_week);
    (hours.collect(), earlier)
}

/// The data points of the earlier hours together (`MetricHourBaseline.fold`).
fn fold(days: &[DayRow], judged: JudgedHour) -> Option<EarlierSamples> {
    let (hours, _) = earlier_rows(days, judged);
    if hours.is_empty() {
        return None;
    }
    let mean = weighted(&hours, |row| row.mean);
    let variance = weighted(&hours, |row| row.variance + (row.mean - mean).powi(2));
    Some(EarlierSamples {
        count: samples_of(&hours),
        mean,
        stddev: variance.sqrt(),
    })
}

/// `MetricHourBaseline.read`. `judge` is given the earlier hours, and the one value they held if
/// they did, and says whether they are enough and whether what is judged has left that value.
fn read(
    earlier: EarlierSamples,
    days: &[DayRow],
    judged: JudgedHour,
    judge: impl Fn(&[&DayRow], Option<f64>) -> (bool, bool),
) -> HourBaseline {
    let (hours, earlier_days) = earlier_rows(days, judged);
    let flat_value = hours.first().map(|row| row.lowest).filter(|value| {
        let holds = |row: &&DayRow| row.lowest == *value && row.highest == *value;
        hours.iter().all(holds)
    });
    // The spread measured in a flat history is the rounding of its sum of squares.
    let measured = match flat_value {
        Some(_) => 0.0,
        None => earlier.stddev,
    };
    let stddev = (measured * measured + level_variance(&earlier_days, &hours)).sqrt();
    let (is_reliable, has_left) = judge(&hours, flat_value);
    HourBaseline {
        sample_count: earlier.count,
        mean: earlier.mean,
        stddev,
        is_reliable,
        left_flat_history: has_left && stddev == 0.0,
    }
}

/// How much to add to the variance of the earlier hours for how far the level of this one can
/// land from theirs (`MetricHourBaseline.getLevelVariance`).
///
/// With levels that move by `m` from one week to the next, the next lands `m² (1 + 1 / W)` from
/// the mean of `W` earlier ones, and `m² (W - 1) / W` of that is in their own spread: `2 m² / W`
/// is missing. The days around them show how far a level moves. A move of this hour alone, and a
/// climb, are only in the spread of the weeks, `(W + 1) / (W - 1)` of which the next lands away.
/// The larger of the two shows how far this hour moves.
fn level_variance(days: &[&DayRow], hours: &[&DayRow]) -> f64 {
    if hours.is_empty() {
        return 0.0;
    }
    let weeks = hours.len() as f64;
    let mean = weighted(hours, |row| row.mean);
    let spread_of_weeks = weighted(hours, |row| (row.mean - mean).powi(2));
    let of_days = 2.0 / weeks * level_move(days).powi(2);
    let of_weeks = match hours.len() {
        1 => 0.0,
        _ => 2.0 / (weeks - 1.0) * spread_of_weeks,
    };
    let variance = of_days.max(of_weeks);
    if variance.sqrt() > mean.abs() * ROUNDING_SHARE {
        variance
    } else {
        0.0
    }
}

/// How far the level of an hour moves from one week to the next, as a standard deviation: how
/// much its step from one day to the next differs from the same step a week before. A weekly
/// cycle and a climb cancel in that, and it differs twice as far as one level does. The median,
/// so that an incident on one of the days is left out (`MetricHourBaseline.getLevelMove`).
fn level_move(days: &[&DayRow]) -> f64 {
    let means: BTreeMap<NaiveDate, f64> = days.iter().map(|row| (row.hour.day, row.mean)).collect();
    let before = |day: &NaiveDate, days: u64| {
        let day = day.checked_sub_days(Days::new(days))?;
        means.get(&day).copied()
    };
    let mut differences: Vec<f64> = means
        .iter()
        .filter_map(|(day, mean)| {
            let step = mean - before(day, 1)?;
            let step_a_week_ago = before(day, 7)? - before(day, 8)?;
            Some((step - step_a_week_ago).abs())
        })
        .collect();
    differences.sort_by(f64::total_cmp);
    let middle = differences.len() / 2;
    let median = match (differences.len() % 2, differences.get(middle)) {
        (_, None) => 0.0,
        (1, Some(value)) => *value,
        (_, Some(value)) => (differences[middle - 1] + value) / 2.0,
    };
    median * MEDIAN_TO_SIGMA / 2.0
}

#[cfg(test)]
#[path = "hour_baseline_tests.rs"]
mod tests;
