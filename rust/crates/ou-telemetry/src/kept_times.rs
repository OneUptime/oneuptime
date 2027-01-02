//! Which times of a sender its telemetry is stored under.
//!
//! ClickHouse keeps the rows of each day of a table in parts of their own, and takes no more rows
//! from anyone once a table has too many parts. So a sender must not date its records as it likes.
//! One whose time is not within the last year or so is stored as of its arrival, and says which
//! time it was sent with: mostly the clock that gave it was off. A metric cannot say it, and
//! monitors would take it for a value of now, so one of an older history is left out. How long a
//! project keeps its telemetry is another matter, and may be longer.

use crate::validation::TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_config::{ConfigWarning, EnvSource};
use ou_db_ch::change_events::change_event_attr::ORIGINAL_TIME;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};

/// For how many days back telemetry is stored under its own time, where nothing else is set: a
/// year and a month, to compare with the year before.
const DEFAULT_MAX_AGE_DAYS: i64 = 400;
/// The setting for it, for the operator of a server who imports an older history.
const MAX_AGE_DAYS_ENV: &str = "TELEMETRY_MAX_AGE_DAYS";
/// The same for what a probe heard. It holds that in memory only while it cannot send it, so what
/// it says is older is of a clock that is off, as it is with the times of its syslog.
const MAX_AGE_DAYS_OF_PROBE: i64 = 7;
/// How many days a sender's clock may be ahead. One that says its local time and calls it UTC is
/// up to 14 hours ahead.
const MAX_DAYS_AHEAD: i64 = 1;

static MAX_AGE_DAYS: AtomicI64 = AtomicI64::new(DEFAULT_MAX_AGE_DAYS);

/// For how many days back this server stores telemetry under its own time.
pub fn max_age_days() -> i64 {
    MAX_AGE_DAYS.load(Ordering::Relaxed)
}

/// Takes `TELEMETRY_MAX_AGE_DAYS` from `env`, once as the server starts.
pub fn apply_env_settings(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) {
    let days = env.parse_int(
        MAX_AGE_DAYS_ENV,
        DEFAULT_MAX_AGE_DAYS,
        Some(1),
        Some(TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS),
        warnings,
    );
    MAX_AGE_DAYS.store(days, Ordering::Relaxed);
}

/// Stores telemetry of the last ten years under its own time in this process: for a test whose
/// records have fixed times.
#[cfg(any(test, feature = "testkit"))]
pub fn keep_fixed_times() {
    MAX_AGE_DAYS.store(TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS, Ordering::Relaxed);
}

/// Whether a row is stored under `time`, or as of its arrival, which is `now`.
pub fn is_time_kept(time: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    is_within(time, now, max_age_days())
}

/// [`is_time_kept`] for what a probe heard at `time`.
pub fn is_time_of_probe_kept(time: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    is_within(time, now, MAX_AGE_DAYS_OF_PROBE)
}

/// Whether nothing is stored of a metric taken at `time`, as it is older than what is stored under
/// its own time. A clock that was never set says a time of more than ten years ago: what was taken
/// by it is of when it arrived.
pub fn is_metric_left_out(time: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    !is_time_kept(time, now) && is_within(time, now, TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS)
}

/// [`is_metric_left_out`] for a data point that says it was taken at `unix_nano`.
pub(crate) fn is_point_left_out(unix_nano: u64, now: DateTime<Utc>) -> bool {
    time_of(unix_nano).is_some_and(|time| is_metric_left_out(time, now))
}

/// Says in the log how many of the `what` that `project_id` sent were left out for their time.
/// Nothing else says it: their sender is told that they came in.
pub fn say_left_out(project_id: &str, what: &str, left_out: usize) {
    if left_out > 0 {
        let days = max_age_days();
        tracing::warn!(
            project_id,
            left_out,
            "{what} that are not of the last {days} days (TELEMETRY_MAX_AGE_DAYS) were left out"
        );
    }
}

fn is_within(time: DateTime<Utc>, now: DateTime<Utc>, max_age_days: i64) -> bool {
    let earliest = now - Duration::days(max_age_days);
    let latest = now + Duration::days(MAX_DAYS_AHEAD);
    (earliest..=latest).contains(&time)
}

/// The time `unix_nano` says, when rows are stored under it.
pub fn kept_unix_nano(unix_nano: u64, now: DateTime<Utc>) -> Option<u64> {
    is_time_kept(time_of(unix_nano)?, now).then_some(unix_nano)
}

/// Says in the `attributes` of a row which time it was sent with, when it is not stored under it.
pub(crate) fn say_original_time(
    attributes: &mut BTreeMap<String, String>,
    unix_nano: u64,
    now: DateTime<Utc>,
) {
    if unix_nano == 0 || kept_unix_nano(unix_nano, now).is_some() {
        return;
    }
    if let Some(time) = time_of(unix_nano) {
        let time = time.to_rfc3339_opts(SecondsFormat::AutoSi, true);
        attributes.insert(ORIGINAL_TIME.to_string(), time);
    }
}

fn time_of(unix_nano: u64) -> Option<DateTime<Utc>> {
    let seconds = i64::try_from(unix_nano / 1_000_000_000).ok()?;
    DateTime::from_timestamp(seconds, u32::try_from(unix_nano % 1_000_000_000).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_of_the_last_year_is_kept_and_one_that_a_clock_got_wrong_is_not() {
        let now = Utc::now();
        for (days, is_kept_here, is_kept_of_probe) in [
            (-401, false, false),
            (-399, true, false),
            (-8, true, false),
            (-6, true, true),
            (0, true, true),
            (1, true, true),
            (2, false, false),
        ] {
            let time = now + Duration::days(days);
            let is_kept = is_within(time, now, DEFAULT_MAX_AGE_DAYS);
            assert_eq!(is_kept, is_kept_here, "{days}");
            assert_eq!(is_time_of_probe_kept(time, now), is_kept_of_probe, "{days}");
        }
    }

    /// What was taken by a clock that was never set, or is ahead, is of now.
    #[test]
    fn a_metric_of_an_older_history_is_left_out() {
        let now = Utc::now();
        let is_left_out = |days: i64| is_metric_left_out(now + Duration::days(days), now);
        let days = [2, 0, -399, -401, -3_649, -3_651, -20_000];
        let expected = [false, false, false, true, true, false, false];
        assert_eq!(days.map(is_left_out), expected);
        keep_fixed_times();
        assert_eq!(days.map(is_left_out), [false; 7]);
    }

    /// Up to as long as telemetry can be kept. What is no such number changes nothing.
    #[test]
    fn who_runs_the_server_can_let_an_older_history_in() {
        let four_years_ago = Utc::now() - Duration::days(4 * 365);
        for (set, days, is_kept) in [
            (Some("3650"), 3_650, true),
            (Some("30"), 30, false),
            (Some("3651"), 400, false),
            (Some("0"), 400, false),
            (Some("ten years"), 400, false),
            (None, 400, false),
        ] {
            let env = EnvSource::from_pairs(set.map(|days| (MAX_AGE_DAYS_ENV, days)));
            let mut warnings = Vec::new();
            apply_env_settings(&env, &mut warnings);
            assert_eq!(max_age_days(), days, "{set:?}");
            assert_eq!(is_time_kept(four_years_ago, Utc::now()), is_kept, "{set:?}");
            let is_no_such_number = set.is_some() && days == DEFAULT_MAX_AGE_DAYS;
            assert_eq!(warnings.len(), usize::from(is_no_such_number), "{set:?}");
        }
    }
}
