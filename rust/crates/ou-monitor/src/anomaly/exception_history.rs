//! What is normal for an Exceptions monitor, learned from the counts of its own query (Node's
//! `ExceptionLearnedBaseline`): how many exceptions windows of its length held in the same clock
//! hours of the earlier weeks, those that held none included. An hour without an exception is
//! the usual case, so this is a count of windows and not a rate of the minutes that held one.
//!
//! Silence is only evidence where the services existed and their exceptions are still kept, so a
//! new service is learned first, and two weeks are needed to judge.

use super::count_stats::{asks_for_fewer, asks_for_more, CountStats, Distance};
use super::settings::AnomalySettings;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// How many of the monitor's windows are read of each earlier week at the least, so that a long
/// one has some around it to compare with.
const MINIMUM_WINDOWS: i64 = 3;

/// How many weeks of history it takes to judge.
const MINIMUM_WEEKS: usize = 2;

const HOUR_IN_MS: i64 = 3_600_000;
const WEEK_IN_MS: i64 = 7 * 24 * HOUR_IN_MS;

/// How many days back the counts are read for a condition, two weeks at the least.
pub(crate) fn days_of_exceptions(settings: &AnomalySettings) -> u32 {
    settings.window_days.max(MINIMUM_WEEKS as u32 * 7)
}

/// The windows of one earlier week, from `start_ms` on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HistoryWeek {
    pub(crate) start_ms: i64,
    pub(crate) windows: i64,
}

impl HistoryWeek {
    pub(crate) const fn end_ms(self, window_seconds: i64) -> i64 {
        self.start_ms + self.windows * window_seconds * 1_000
    }
}

/// The earlier weeks a baseline reads: the clock hours the window that is judged touches, in
/// whole windows, as far as the history reaches. None for a window of a week or more.
pub(crate) fn earlier_weeks(
    window_end: DateTime<Utc>,
    window_seconds: i64,
    window_days: u32,
    history_start: DateTime<Utc>,
) -> Vec<HistoryWeek> {
    let window_ms = window_seconds.max(1) * 1_000;
    if window_ms >= WEEK_IN_MS {
        return Vec::new();
    }
    let end = window_end.timestamp_millis();
    let mut from = floor_to(end - window_ms, HOUR_IN_MS);
    let mut to = ceil_to(end, HOUR_IN_MS);
    let short_by = (MINIMUM_WINDOWS * window_ms).min(WEEK_IN_MS) - (to - from);
    if short_by > 0 {
        from -= (short_by + 1) / 2;
        to += (short_by + 1) / 2;
    }
    let first_kept = ceil_to(history_start.timestamp_millis(), window_ms);
    (1..=i64::from(window_days / 7))
        .filter_map(|weeks_back| {
            let start = floor_to(from - weeks_back * WEEK_IN_MS, window_ms).max(first_kept);
            let end = ceil_to(to - weeks_back * WEEK_IN_MS, window_ms);
            let windows = (end - start) / window_ms;
            (windows > 0).then_some(HistoryWeek {
                start_ms: start,
                windows,
            })
        })
        .collect()
}

fn floor_to(time_ms: i64, step_ms: i64) -> i64 {
    time_ms.div_euclid(step_ms) * step_ms
}

fn ceil_to(time_ms: i64, step_ms: i64) -> i64 {
    -floor_to(-time_ms, step_ms)
}

/// What the windows of the earlier weeks say (`ExceptionLearnedBaseline`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExceptionBaseline {
    pub(crate) window_days: u32,
    /// How long the window is that is judged by it.
    pub(crate) window_seconds: i64,
    pub(crate) weeks: usize,
    /// `None` without any window.
    pub(crate) counts: Option<CountStats>,
}

impl ExceptionBaseline {
    /// Of the counts of each week's windows, the empty ones included.
    pub(crate) fn of(weeks: &[Vec<f64>], window_days: u32, window_seconds: i64) -> Self {
        Self {
            window_days,
            window_seconds,
            weeks: weeks.len(),
            counts: CountStats::of(&weeks.concat()).map(CountStats::with_counting_noise),
        }
    }

    /// The counts, once there are weeks and windows enough of them for the condition.
    fn reliable_counts(&self, settings: &AnomalySettings) -> Option<CountStats> {
        self.counts.filter(|counts| {
            self.weeks >= MINIMUM_WEEKS && counts.windows >= settings.min_samples.unwrap_or(1.0)
        })
    }

    pub(crate) fn is_reliable(&self, settings: &AnomalySettings) -> bool {
        self.reliable_counts(settings).is_some()
    }

    /// How far `count` is from what is normal, once there is enough history to say.
    fn distance(&self, count: f64, settings: &AnomalySettings) -> Option<Distance> {
        let counts = self.reliable_counts(settings)?;
        counts.distance(count, settings.method, settings.sigmas_of_exceptions())
    }

    /// What `count` is out of its range by, the way the condition asks. An unusually high count
    /// takes the least count too: the first few of a quiet service are not a spike.
    pub(crate) fn find_breach(
        &self,
        count: f64,
        settings: &AnomalySettings,
        filter_type: &str,
    ) -> Option<Distance> {
        let distance = self.distance(count, settings)?;
        let is_out = (asks_for_more(filter_type)
            && count > distance.highest
            && count >= settings.minimum_count)
            || (asks_for_fewer(filter_type) && count < distance.lowest);
        is_out.then_some(distance)
    }

    /// The range a breach left and how far, for the incident
    /// (`ExceptionLearnedBaseline.describeBreach`).
    pub(crate) fn describe_breach(
        &self,
        count: f64,
        distance: &Distance,
        settings: &AnomalySettings,
    ) -> String {
        let (lowest, highest) = whole_range(distance);
        let (side, by) = if count > highest {
            ("above", count - highest)
        } else {
            ("below", lowest - count)
        };
        let center = if settings.method.is_median() {
            "median"
        } else {
            "average"
        };
        let windows = self.counts.map_or(0.0, |counts| counts.windows);
        let sigmas = settings.sigmas_of_exceptions();
        let threshold = if sigmas == settings.sensitivity.sigmas() {
            format!("sensitivity {}", settings.sensitivity.name())
        } else {
            format!("threshold {sigmas}σ")
        };
        format!(
            "Exception count {count} over the last {} is {side} the {lowest} to {highest} expected \
             for this hour of the week, by {by}: {:.2}σ from the {center} of {:.2} ({windows} \
             windows over {} weeks, {threshold}).",
            describe_length(self.window_seconds),
            distance.sigmas.abs(),
            distance.center,
            self.weeks,
        )
    }
}

/// The range as whole exceptions: a count in it is normal.
fn whole_range(distance: &Distance) -> (f64, f64) {
    let highest = distance.highest.floor();
    (distance.lowest.ceil().max(0.0).min(highest), highest)
}

/// How many exceptions there were beside what is normal, for a check that is no breach
/// (`ExceptionLearnedBaseline.describeObservation`).
pub(crate) fn describe_count(
    baseline: Option<&ExceptionBaseline>,
    count: f64,
    settings: &AnomalySettings,
) -> String {
    let distance = baseline.and_then(|baseline| baseline.distance(count, settings));
    let Some(distance) = distance else {
        let weeks = baseline.map_or(0, |baseline| baseline.weeks);
        return format!(
            "Exception count was {count}. Still learning what is normal for this hour of the week: \
             {weeks} of the {MINIMUM_WEEKS} weeks of history it needs."
        );
    };
    let (lowest, highest) = whole_range(&distance);
    let place = if count > highest {
        "above"
    } else if count < lowest {
        "below"
    } else {
        "within"
    };
    let least = settings.minimum_count;
    let but = if count > highest && count < least {
        format!(", but under the {least} it takes to alert")
    } else {
        String::new()
    };
    format!(
        "Exception count was {count}, {place} the {lowest} to {highest} expected for this hour of \
         the week{but}."
    )
}

/// `15 minutes`, `1 hour`: a window in the largest unit that is whole.
fn describe_length(seconds: i64) -> String {
    let units = [("day", 86_400), ("hour", 3_600), ("minute", 60)];
    let (unit, length) = units
        .into_iter()
        .find(|(_, length)| seconds % length == 0)
        .unwrap_or(("second", 1));
    let count = seconds / length;
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

#[cfg(test)]
#[path = "exception_history_tests.rs"]
mod tests;
