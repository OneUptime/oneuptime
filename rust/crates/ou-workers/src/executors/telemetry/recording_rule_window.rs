//! Which minutes a recording rule computes in a run: log, metric and trace rules alike (Node's
//! `LogRecordingRuleWindow.ts`).

use chrono::{DateTime, Duration as ChronoDuration, DurationRound, Utc};

/// How long after a minute has ended it is computed. Agents and SDKs send what they measured
/// every 10 to 30 seconds, so the last points of a minute arrive after it.
const EVALUATION_LAG_SECONDS: i64 = 30;
/// The oldest minute that is still computed after the rules did not run for a while.
const MAX_CATCH_UP_MINUTES: i64 = 60;
/// The most minutes of a rule that one run computes: a long catch-up takes a few runs, not one
/// query that may time out.
const MAX_MINUTES_PER_RUN: i64 = 10;

/// The minutes a run computes: from `start` up to `end`, both at the start of a minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RecordingRuleWindow {
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
    /// Minutes before `start` that are too old to be computed.
    pub(super) skipped_minutes: i64,
}

fn minute_of(at: DateTime<Utc>) -> DateTime<Utc> {
    at.duration_trunc(ChronoDuration::minutes(1)).unwrap_or(at)
}

/// The end of the newest minute that is computed at `now`: 10:04 at 10:05:20, 10:05 at 10:05:40.
pub(super) fn newest_minute_end(now: DateTime<Utc>) -> DateTime<Utc> {
    minute_of(now - ChronoDuration::seconds(EVALUATION_LAG_SECONDS))
}

impl RecordingRuleWindow {
    /// The minutes to compute at `now` of a rule that was computed until `computed_until`; `None`
    /// when no minute is due yet.
    pub(super) fn at(now: DateTime<Utc>, computed_until: Option<DateTime<Utc>>) -> Option<Self> {
        let newest_end = newest_minute_end(now);
        let (start, skipped_minutes) = match computed_until {
            None => (newest_end - ChronoDuration::minutes(1), 0),
            Some(until) => {
                let minute = minute_of(until);
                // A minute that was begun may have been written: the next one is computed.
                let next = if minute == until {
                    minute
                } else {
                    minute + ChronoDuration::minutes(1)
                };
                let oldest = newest_end - ChronoDuration::minutes(MAX_CATCH_UP_MINUTES);
                (next.max(oldest), (oldest - next).num_minutes().max(0))
            }
        };
        if start >= newest_end {
            return None;
        }
        Some(Self {
            start,
            end: newest_end.min(start + ChronoDuration::minutes(MAX_MINUTES_PER_RUN)),
            skipped_minutes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: i64, second: i64) -> DateTime<Utc> {
        DateTime::<Utc>::UNIX_EPOCH
            + ChronoDuration::days(20_000)
            + ChronoDuration::minutes(minute)
            + ChronoDuration::seconds(second)
    }

    #[test]
    fn a_minute_is_due_half_a_minute_after_it_ended() {
        let until = Some(at(4, 0));
        assert_eq!(RecordingRuleWindow::at(at(5, 29), until), None);
        let window = RecordingRuleWindow {
            start: at(4, 0),
            end: at(5, 0),
            skipped_minutes: 0,
        };
        assert_eq!(RecordingRuleWindow::at(at(5, 30), until), Some(window));
        // A rule that never ran begins with that minute.
        assert_eq!(RecordingRuleWindow::at(at(5, 30), None), Some(window));
        // One that is ahead of it, as the version before left it, waits.
        assert_eq!(RecordingRuleWindow::at(at(5, 30), Some(at(5, 0))), None);
        // A mark within a minute does not open that minute again.
        assert_eq!(RecordingRuleWindow::at(at(5, 30), Some(at(4, 1))), None);
    }

    #[test]
    fn a_long_catch_up_takes_a_few_runs_and_leaves_out_what_is_too_old() {
        let now = at(200, 30);
        let minutes = |window: RecordingRuleWindow| {
            (
                (window.start - at(0, 0)).num_minutes(),
                (window.end - at(0, 0)).num_minutes(),
                window.skipped_minutes,
            )
        };
        let window_from = |until: i64| RecordingRuleWindow::at(now, Some(at(until, 0)));
        assert_eq!(window_from(100).map(minutes), Some((140, 150, 40)));
        assert_eq!(window_from(150).map(minutes), Some((150, 160, 0)));
        assert_eq!(window_from(195).map(minutes), Some((195, 200, 0)));
        assert_eq!(window_from(200), None);
    }
}
