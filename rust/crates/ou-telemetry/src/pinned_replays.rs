//! Until when ClickHouse keeps the copies that a pin makes of a session replay. ClickHouse
//! deletes a copy on the date it carries, whatever the pin says by then, so that date never comes
//! before the pin's end.

use chrono::{DateTime, Utc};

/// How much longer than its pin a copy is kept, in seconds: a day. The job that looks after the
/// copies runs every hour and deletes them once their pin has ended. This is the time it has to
/// see that the end was moved on, also when it could not run for some hours.
const AFTER_THE_PIN: i64 = 24 * 60 * 60;

/// The date of a copy whose pin has no end, in Unix seconds: 1 January 2100. The copy goes when
/// the pin is removed. ClickHouse's `DateTime` ends in 2106.
const WITHOUT_AN_END: i64 = 4_102_444_800;

/// The date, in Unix seconds, of the copies that a pin with the end `expires_at` makes.
pub fn pinned_copies_kept_until(expires_at: Option<DateTime<Utc>>) -> i64 {
    expires_at.map_or(WITHOUT_AN_END, |end| {
        (end.timestamp() + AFTER_THE_PIN).min(WITHOUT_AN_END)
    })
}

/// When a pinned recording goes whose copies are dated `kept_until`, both in Unix seconds: with
/// its pin; `None` when that has no end.
pub fn pinned_recording_expires_at(kept_until: i64) -> Option<i64> {
    (kept_until < WITHOUT_AN_END).then_some(kept_until - AFTER_THE_PIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_outlives_its_pin_and_says_when_the_pin_ends() {
        let end = DateTime::from_timestamp(1_800_000_000, 0);
        let kept_until = pinned_copies_kept_until(end);
        assert_eq!(kept_until, 1_800_000_000 + 86_400);
        assert_eq!(pinned_recording_expires_at(kept_until), Some(1_800_000_000));
    }

    /// The date fits into ClickHouse's `DateTime`, however late a pin ends.
    #[test]
    fn a_pin_without_an_end_or_with_one_out_of_reach_keeps_its_copies_until_it_is_removed() {
        for end in [None, Some(DateTime::<Utc>::MAX_UTC)] {
            let kept_until = pinned_copies_kept_until(end);
            assert!(kept_until < i64::from(u32::MAX), "{kept_until}");
            assert_eq!(pinned_recording_expires_at(kept_until), None);
        }
    }
}
