//! What is normal for a window of a Logs or Traces monitor (Node's `CountWindowBaseline`):
//! windows of its own length around the same time of the earlier weeks, as counts a minute.
//!
//! - Only earlier weeks. With the hour that is judged in its own baseline, a change counts as
//!   normal within minutes.
//! - An empty window counts for how low a window can go, as far as every week has as many: a
//!   scope that is quiet for most of an hour is quiet in each week, and one that stopped once is
//!   not. How high it can go is read from the windows that held something, or a job that logs
//!   once an hour would be an outlier once an hour.
//! - Silence is only evidence once the services were reporting, so a week from before that is
//!   left out, and it takes two weeks to judge.
//! - Two weeks do not show how far a rate moves from one day to the next, so a share of the
//!   center is added to the spread they measured.

use super::count_stats::{asks_for_fewer, asks_for_more, CountStats, Distance};
use super::settings::AnomalySettings;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// How much of each earlier week is read, around the time of the window that is judged: this
/// many windows, and an hour at the least.
const REACH_IN_WINDOWS: i64 = 3;

/// How far a rate moves from one day to the next, as a share of its center
/// (`COUNT_BASELINE_LEVEL_SPREAD`).
const LEVEL_SPREAD: f64 = 0.04;

/// How many earlier weeks a baseline takes, unless its window is shorter.
const MINIMUM_WEEKS: usize = 2;

/// How many windows a baseline takes when the condition does not say.
const DEFAULT_MIN_WINDOWS: f64 = 5.0;

const MINUTE_IN_MS: i64 = 60_000;
const HOUR_IN_MS: i64 = 60 * MINUTE_IN_MS;
const DAY_IN_MS: i64 = 24 * HOUR_IN_MS;
const WEEK_IN_MS: i64 = 7 * DAY_IN_MS;

/// The windows that are read of one earlier week. Windows are numbered from 1970.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Week {
    pub(crate) first: i64,
    pub(crate) windows: i64,
}

/// What is read of the earlier weeks, for one window that is judged.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WindowPlan {
    window_days: u32,
    window_seconds: i64,
    /// The minutes each window that is read is folded from: the judged one's, rounded up.
    pub(crate) window_minutes: i64,
    /// The latest first. None for a window of a week or more, which has no earlier week.
    pub(crate) weeks: Vec<Week>,
    /// How many weeks of history it takes to judge.
    weeks_needed: usize,
}

impl WindowPlan {
    pub(crate) fn new(window_end: DateTime<Utc>, window_seconds: i64, window_days: u32) -> Self {
        let window_seconds = window_seconds.max(1);
        let window_minutes = (window_seconds + 59) / 60;
        let window_ms = window_seconds * 1_000;
        let sample_ms = window_minutes * MINUTE_IN_MS;
        let reach_ms = (REACH_IN_WINDOWS * window_ms).clamp(HOUR_IN_MS, WEEK_IN_MS);
        let middle = window_end.timestamp_millis() - window_ms / 2;
        let weeks = if window_ms < WEEK_IN_MS {
            i64::from(window_days / 7)
        } else {
            0
        };
        let week = |weeks_back: i64| {
            let center = middle - weeks_back * WEEK_IN_MS;
            let first = (center - reach_ms / 2).div_euclid(sample_ms);
            let end = -(-(center + reach_ms / 2)).div_euclid(sample_ms);
            Week {
                first,
                windows: end - first,
            }
        };
        let weeks: Vec<Week> = (1..=weeks).map(week).collect();
        Self {
            window_days,
            window_seconds,
            window_minutes,
            weeks_needed: weeks.len().min(MINIMUM_WEEKS),
            weeks,
        }
    }

    /// When the first window of each week starts and its last one ends.
    pub(crate) fn week_ranges(&self) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
        let sample_ms = self.window_minutes * MINUTE_IN_MS;
        let at = |window: i64| DateTime::from_timestamp_millis(window * sample_ms);
        self.weeks
            .iter()
            .filter_map(|week| Some((at(week.first)?, at(week.first + week.windows)?)))
            .collect()
    }

    /// When the first window that is read starts and the last one ends.
    pub(crate) fn reach(&self) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
        let ranges = self.week_ranges();
        Some((ranges.last()?.0, ranges.first()?.1))
    }

    /// Without the weeks whose rows are dropped by now: the rollup, which is kept longer, holds
    /// something of them. Counted in the rows, such a week would look silent.
    pub(crate) fn with_rows_kept(
        mut self,
        in_rollup: &BTreeMap<i64, f64>,
        in_rows: &BTreeMap<i64, f64>,
    ) -> Self {
        let has_any = |counts: &BTreeMap<i64, f64>, week: &Week| {
            let windows = week.first..week.first + week.windows;
            counts.range(windows).next().is_some()
        };
        self.weeks
            .retain(|week| has_any(in_rows, week) || !has_any(in_rollup, week));
        self
    }

    /// The hours of the week the windows are in, from 0 at Monday 00:00 UTC.
    pub(crate) fn hours_of_week(&self) -> BTreeSet<u32> {
        let sample_ms = self.window_minutes * MINUTE_IN_MS;
        let hours_of = |week: &Week| {
            let first = (week.first * sample_ms).div_euclid(HOUR_IN_MS);
            let end = (week.first + week.windows) * sample_ms;
            (first..).take_while(move |hour| hour * HOUR_IN_MS < end)
        };
        self.weeks
            .iter()
            .flat_map(hours_of)
            // 1970 began on a Thursday.
            .map(|hour| (hour + 3 * 24).rem_euclid(7 * 24) as u32)
            .collect()
    }

    /// The counts of each week, zeros included, and whether anything the services sent is in it.
    /// `counts` holds a window for every minute they sent anything, with the 0 of what is not
    /// counted.
    fn weeks_of(&self, counts: &BTreeMap<i64, f64>) -> Vec<WeekCounts> {
        self.weeks
            .iter()
            .map(|week| {
                let windows = week.first..week.first + week.windows;
                WeekCounts {
                    end_ms: windows.end * self.window_minutes * MINUTE_IN_MS,
                    has_any: counts.range(windows.clone()).next().is_some(),
                    counts: windows
                        .map(|window| counts.get(&window).copied().unwrap_or(0.0))
                        .collect(),
                }
            })
            .collect()
    }

    /// Whether the oldest week holds something the services sent, which answers for every week
    /// after it that they were reporting.
    pub(crate) fn reaches_history(&self, counts: &BTreeMap<i64, f64>) -> bool {
        self.weeks_of(counts)
            .last()
            .is_some_and(|week| week.has_any)
    }

    /// What the windows of the weeks since `heard_since` say. `None` without one.
    pub(crate) fn summarize(
        &self,
        counts: &BTreeMap<i64, f64>,
        heard_since: Option<NaiveDate>,
        min_samples: Option<f64>,
    ) -> Option<CountBaseline> {
        let since = heard_since.map(|day| day.and_time(chrono::NaiveTime::MIN).and_utc());
        let weeks: Vec<Vec<f64>> = self
            .weeks_of(counts)
            .into_iter()
            .filter(|week| since.is_none_or(|since| week.end_ms > since.timestamp_millis()))
            .map(|week| week.counts)
            .collect();
        let is_empty = |count: &&f64| **count == 0.0;
        let usually_empty = weeks
            .iter()
            .map(|week| week.iter().filter(is_empty).count())
            .min()?;
        let held_something: Vec<f64> = weeks
            .iter()
            .flatten()
            .copied()
            .filter(|count| *count > 0.0)
            .collect();
        let mut samples = vec![0.0; usually_empty * weeks.len()];
        samples.extend(&held_something);
        let all = CountStats::of(&samples)?;
        // The least number of samples is one of minutes, as it was when a sample was one.
        let windows_needed = min_samples.map_or(DEFAULT_MIN_WINDOWS, |samples| {
            (samples / self.window_minutes as f64).ceil()
        });
        Some(CountBaseline {
            window_seconds: self.window_seconds,
            min_samples,
            is_reliable: weeks.len() >= self.weeks_needed && all.windows >= windows_needed,
            all: self.per_minute(all),
            held_something: CountStats::of(&held_something)
                .filter(|_| usually_empty > 0)
                .map(|stats| self.per_minute(stats)),
            window_days: self.window_days,
        })
    }

    /// The statistics of whole-minute windows as counts a minute of the judged one, which can be
    /// a fraction of them. What a count varies by chance grows with the time it is counted over,
    /// the rest of what it varies by with the square of it.
    fn per_minute(&self, stats: CountStats) -> CountStats {
        let fraction = self.window_seconds as f64 / (self.window_minutes * 60) as f64;
        let per_minute = 60.0 / self.window_seconds as f64;
        let spread_of = |spread: f64, center: f64| {
            let chance = (spread * spread).min(center);
            let rest = spread * spread - chance;
            (fraction * chance + fraction * fraction * rest).sqrt()
        };
        let judged = CountStats {
            windows: stats.windows,
            mean: stats.mean * fraction,
            stddev: spread_of(stats.stddev, stats.mean),
            median: stats.median * fraction,
            median_spread: spread_of(stats.median_spread, stats.median),
        }
        .with_counting_noise();
        CountStats {
            windows: judged.windows,
            mean: judged.mean * per_minute,
            stddev: judged.stddev.hypot(LEVEL_SPREAD * judged.mean) * per_minute,
            median: judged.median * per_minute,
            median_spread: judged.median_spread.hypot(LEVEL_SPREAD * judged.median) * per_minute,
        }
    }
}

struct WeekCounts {
    end_ms: i64,
    has_any: bool,
    counts: Vec<f64>,
}

/// What is normal for the count of a window, as counts a minute (`CountBaselineSummary`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CountBaseline {
    /// How long the window is that is judged by it.
    pub(crate) window_seconds: i64,
    /// How many samples the condition asks for that it was read for.
    pub(crate) min_samples: Option<f64>,
    pub(crate) all: CountStats,
    /// Of the windows that held something, when there are empty ones.
    pub(crate) held_something: Option<CountStats>,
    pub(crate) is_reliable: bool,
    pub(crate) window_days: u32,
}

/// How a window is out of its range, and how many windows say so.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CountBreach {
    pub(crate) distance: Distance,
    pub(crate) windows: f64,
}

impl CountBaseline {
    /// A count of the window as one a minute.
    pub(crate) fn per_minute(&self, count: f64) -> f64 {
        count * 60.0 / self.window_seconds.max(1) as f64
    }

    /// Whether `count` is out of its range the way the condition asks
    /// (`CountAnomaly.findBreach`). Too many takes the least count too: a scope that logs almost
    /// nothing has almost no range.
    pub(crate) fn find_breach(
        &self,
        count: f64,
        settings: &AnomalySettings,
        filter_type: &str,
    ) -> Option<CountBreach> {
        if !self.is_reliable {
            return None;
        }
        let per_minute = self.per_minute(count);
        let sigmas = settings.sensitivity.sigmas();
        let compare = |stats: &CountStats| {
            let distance = stats.distance(per_minute, settings.method, sigmas)?;
            Some(CountBreach {
                distance,
                windows: stats.windows,
            })
        };
        let too_many = (asks_for_more(filter_type) && count >= settings.minimum_count)
            .then(|| compare(self.held_something.as_ref().unwrap_or(&self.all)))
            .flatten()
            .filter(|breach| per_minute > breach.distance.highest);
        too_many.or_else(|| {
            compare(&self.all)
                .filter(|breach| asks_for_fewer(filter_type) && per_minute < breach.distance.lowest)
        })
    }
}

/// The first day the rollups are sure to hold an hour from now: they drop a day 90 days after it.
pub(crate) fn kept_since(now: DateTime<Utc>) -> NaiveDate {
    (now - Duration::days(88)).date_naive()
}

#[cfg(test)]
#[path = "count_window_tests.rs"]
mod tests;
