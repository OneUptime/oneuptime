//! Which stretch of time a read asks the cloud for, per datapoint period (Node's
//! `CloudMetricWindows.ts`).
//!
//! Every read picks up where the last one stopped (the connection's cursor for that period),
//! so each datapoint is written once: metrics are appended, and a window read twice would
//! chart every point twice.
//!
//! - The window ends on a whole period, `delay` before now: a cloud publishes a datapoint
//!   minutes after the minute it is about (CloudWatch up to ten), and a once-a-day storage
//!   figure a day and a half after its day.
//! - A first read starts `first_read_back` before that end, so a new connection shows a little
//!   history at once.
//! - A read after a long pause starts no further back than `max_back`.
//! - A period read less often than it is published waits until its window holds
//!   `minimum_window`.

use chrono::{DateTime, Duration, TimeZone, Utc};

const MINUTE_MS: i64 = 60 * 1000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

/// CloudWatch's delay before a minute's metrics can be read (`AWS_METRIC_DELAY_MS`).
pub const AWS_METRIC_DELAY_MS: i64 = 10 * MINUTE_MS;
/// How long Cloud Monitoring takes to have a minute's metrics (`GCP_METRIC_DELAY_MS`).
pub const GCP_METRIC_DELAY_MS: i64 = 4 * MINUTE_MS;

/// How a period is read (`MetricWindowPolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricWindowPolicy {
    /// Seconds per datapoint.
    pub period_seconds: i64,
    /// How long after its end a period can be read.
    pub delay_ms: i64,
    /// How far back a first read starts.
    pub first_read_back_ms: i64,
    /// How far back any read starts at most.
    pub max_back_ms: i64,
    /// A shorter window is not read yet.
    pub minimum_window_ms: Option<i64>,
}

/// The stretch a read asks for (`MetricWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricWindow {
    /// Seconds per datapoint.
    pub period_seconds: i64,
    /// Its start, inclusive.
    pub start: DateTime<Utc>,
    /// Its end, exclusive: the next read's cursor.
    pub end: DateTime<Utc>,
}

fn floor_to(time_ms: i64, step_ms: i64) -> i64 {
    if step_ms <= 0 {
        return time_ms;
    }
    time_ms.div_euclid(step_ms) * step_ms
}

fn at(time_ms: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_millis_opt(time_ms).single()
}

/// The window to read now for a period, or none when there is nothing new yet
/// (`getMetricWindow`).
pub fn metric_window(
    policy: &MetricWindowPolicy,
    cursor: Option<&str>,
    now: DateTime<Utc>,
) -> Option<MetricWindow> {
    let period_ms = policy.period_seconds * 1000;
    let end = floor_to(now.timestamp_millis() - policy.delay_ms, period_ms);
    let cursor_ms = cursor
        .and_then(|cursor| DateTime::parse_from_rfc3339(cursor).ok())
        .map(|cursor| cursor.timestamp_millis());
    let start = cursor_ms.unwrap_or(end - policy.first_read_back_ms);
    let start = floor_to(start.max(end - policy.max_back_ms), period_ms);
    if start >= end || end - start < policy.minimum_window_ms.unwrap_or(0) {
        return None;
    }
    Some(MetricWindow {
        period_seconds: policy.period_seconds,
        start: at(start)?,
        end: at(end)?,
    })
}

/// The policy for a period: minutes, an hour, or a day (`getMetricWindowPolicy`).
pub fn metric_window_policy(
    period_seconds: i64,
    delay_ms: i64,
    read_every_ms: Option<i64>,
) -> MetricWindowPolicy {
    let period_ms = period_seconds * 1000;
    if period_ms >= DAY_MS {
        return MetricWindowPolicy {
            period_seconds,
            delay_ms: 36 * HOUR_MS,
            first_read_back_ms: period_ms,
            max_back_ms: 3 * DAY_MS,
            minimum_window_ms: None,
        };
    }
    if period_ms >= HOUR_MS {
        return MetricWindowPolicy {
            period_seconds,
            delay_ms: delay_ms.max(period_ms),
            first_read_back_ms: 3 * period_ms,
            max_back_ms: 12 * HOUR_MS,
            minimum_window_ms: None,
        };
    }
    MetricWindowPolicy {
        period_seconds,
        delay_ms,
        first_read_back_ms: HOUR_MS,
        max_back_ms: 6 * HOUR_MS,
        minimum_window_ms: read_every_ms.filter(|every| *every > period_ms),
    }
}

/// How long a window is.
pub fn window_length(window: &MetricWindow) -> Duration {
    window.end - window.start
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|time| time.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_first_read_of_five_minutes_reads_the_hour_before_the_delay() {
        let policy = metric_window_policy(300, AWS_METRIC_DELAY_MS, None);
        let window = metric_window(&policy, None, time("2026-12-18T10:07:30Z"));
        assert_eq!(
            window.map(|window| (window.start, window.end)),
            Some((time("2026-12-18T08:55:00Z"), time("2026-12-18T09:55:00Z")))
        );
    }

    #[test]
    fn a_read_carries_on_from_its_cursor_and_waits_for_a_whole_period() {
        let policy = metric_window_policy(300, AWS_METRIC_DELAY_MS, None);
        let window = metric_window(
            &policy,
            Some("2026-12-18T09:45:00.000Z"),
            time("2026-12-18T10:07:30Z"),
        );
        assert_eq!(
            window.map(|window| (window.start, window.end)),
            Some((time("2026-12-18T09:45:00Z"), time("2026-12-18T09:55:00Z")))
        );
        assert_eq!(
            metric_window(
                &policy,
                Some("2026-12-18T09:55:00.000Z"),
                time("2026-12-18T10:07:30Z")
            ),
            None
        );
    }

    #[test]
    fn a_long_pause_reads_six_hours_back_at_most() {
        let policy = metric_window_policy(300, AWS_METRIC_DELAY_MS, None);
        let window = metric_window(
            &policy,
            Some("2026-12-17T00:00:00.000Z"),
            time("2026-12-18T10:07:30Z"),
        );
        assert_eq!(
            window.map(|window| window.start),
            Some(time("2026-12-18T03:55:00Z"))
        );
    }

    #[test]
    fn an_hourly_and_a_daily_period_wait_for_their_own_delay() {
        let hourly = metric_window_policy(3600, AWS_METRIC_DELAY_MS, None);
        assert_eq!(hourly.delay_ms, HOUR_MS);
        assert_eq!(
            metric_window(&hourly, None, time("2026-12-18T10:07:30Z"))
                .map(|window| (window.start, window.end)),
            Some((time("2026-12-18T06:00:00Z"), time("2026-12-18T09:00:00Z")))
        );
        let daily = metric_window_policy(86400, AWS_METRIC_DELAY_MS, None);
        assert_eq!(
            metric_window(&daily, None, time("2026-12-18T10:07:30Z"))
                .map(|window| (window.start, window.end)),
            Some((time("2026-12-15T00:00:00Z"), time("2026-12-16T00:00:00Z")))
        );
        let read_every = metric_window_policy(300, AWS_METRIC_DELAY_MS, Some(15 * MINUTE_MS));
        assert_eq!(read_every.minimum_window_ms, Some(15 * MINUTE_MS));
    }
}
