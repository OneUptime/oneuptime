//! When a receiver took what a device sent.

use chrono::{DateTime, Utc};
use parking_lot::Mutex;

/// How far ahead of the clock such a time may be, in milliseconds (`MAX_RECEIVE_TIME_LEAD_MS`).
const MAX_LEAD_MS: i64 = 1_000;

/// Gives each message a millisecond of its own. OneUptime stores a message at the time it came in,
/// in milliseconds, and lists show messages by it. A port that flaps can send its "down" and its
/// "up" in one burst: with one time for both, nothing would say which came last.
#[derive(Debug, Default)]
pub(super) struct ReceiveTimes {
    /// The last time given, in milliseconds.
    last: Mutex<i64>,
}

impl ReceiveTimes {
    /// The time of a message that comes in `now`: later than the last one, and at most a second
    /// ahead of the clock. What comes in beyond that in a long burst shares the last time.
    pub(super) fn next(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        let now_ms = now.timestamp_millis();
        let mut last = self.last.lock();
        *last = (*last + 1).clamp(now_ms, now_ms + MAX_LEAD_MS);
        DateTime::from_timestamp_millis(*last).unwrap_or(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    /// What `count` messages that come in `after` milliseconds are given, in milliseconds.
    fn given(times: &ReceiveTimes, count: usize, after: i64) -> Vec<i64> {
        let start = DateTime::<Utc>::UNIX_EPOCH + TimeDelta::days(20_000);
        let now = start + TimeDelta::milliseconds(after);
        (0..count)
            .map(|_| (times.next(now) - start).num_milliseconds())
            .collect()
    }

    #[test]
    fn a_burst_keeps_its_order_and_the_clock_takes_over_once_it_has_moved_on() {
        let times = ReceiveTimes::default();
        assert_eq!(given(&times, 5, 0), [0, 1, 2, 3, 4]);
        assert_eq!(given(&times, 2, 3), [5, 6]);
        assert_eq!(given(&times, 2, 500), [500, 501]);
    }

    #[test]
    fn a_time_is_at_most_a_second_ahead_of_the_clock() {
        let times = ReceiveTimes::default();
        let expected: Vec<i64> = (0..3_000).map(|count: i64| count.min(1_000)).collect();
        assert_eq!(given(&times, 3_000, 0), expected);
        // The clock was set back by an hour.
        assert_eq!(given(&times, 1, -3_600_000), [-3_599_000]);
        assert_eq!(given(&times, 1, -3_590_000), [-3_590_000]);
    }
}
