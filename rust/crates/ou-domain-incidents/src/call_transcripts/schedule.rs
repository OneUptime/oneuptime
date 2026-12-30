//! When a call's provider is asked for its transcript (Node's
//! `Common/Types/VideoCall/CallTranscriptAutoFetch.ts`): ten minutes after the call started,
//! then less and less often for three days, or until an answer that asking again cannot change.

use chrono::{DateTime, Duration, Utc};

use super::providers::UnavailableReason;

/// `transcriptFetchStatus` of a call whose provider is still asked.
pub const WAITING: &str = "Waiting";

/// `transcriptFetchStatus` of a call whose provider is asked no more.
pub const STOPPED: &str = "Stopped";

/// How long after a call started its provider is asked for the last time.
const FETCH_WINDOW: Duration = Duration::hours(72);

/// When to ask again after `now`'s answer - `reason`, or no answer at all - about a call that
/// started at `started_at` (`getNextCallTranscriptFetch`): `None` to stop asking.
pub fn next_fetch_at(
    started_at: DateTime<Utc>,
    now: DateTime<Utc>,
    reason: Option<UnavailableReason>,
) -> Option<DateTime<Utc>> {
    if reason.is_some_and(UnavailableReason::is_final) {
        return None;
    }
    let age = now - started_at;
    let interval = if age < Duration::hours(2) {
        Duration::minutes(5)
    } else if age < Duration::hours(12) {
        Duration::minutes(15)
    } else {
        Duration::hours(1)
    };
    Some(now + interval).filter(|next| *next - started_at <= FETCH_WINDOW)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// When a call that started at `started_at` is first asked about.
    fn first_fetch_at(started_at: DateTime<Utc>) -> DateTime<Utc> {
        started_at + Duration::minutes(10)
    }

    #[test]
    fn a_call_is_asked_about_less_and_less_often_for_three_days() {
        let started = DateTime::<Utc>::UNIX_EPOCH;
        let wait = |age: Duration| {
            next_fetch_at(started, started + age, None).map(|next| next - started - age)
        };
        assert_eq!(first_fetch_at(started) - started, Duration::minutes(10));
        // A clock a little behind the one that started the call.
        assert_eq!(wait(Duration::seconds(-5)), Some(Duration::minutes(5)));
        assert_eq!(wait(Duration::minutes(119)), Some(Duration::minutes(5)));
        assert_eq!(wait(Duration::hours(2)), Some(Duration::minutes(15)));
        assert_eq!(wait(Duration::hours(12)), Some(Duration::hours(1)));
        assert_eq!(wait(Duration::hours(71)), Some(Duration::hours(1)));
        assert_eq!(wait(Duration::hours(71) + Duration::seconds(1)), None);
    }

    #[test]
    fn an_answer_that_asking_again_cannot_change_is_the_last() {
        let started = DateTime::<Utc>::UNIX_EPOCH;
        let next = |reason| next_fetch_at(started, started + Duration::hours(1), Some(reason));
        for last in [
            UnavailableReason::PermissionMissing,
            UnavailableReason::ConnectionProblem,
            UnavailableReason::Expired,
            UnavailableReason::NotSupported,
        ] {
            assert_eq!(next(last), None, "{last:?}");
        }
        for not_yet in [
            UnavailableReason::NotReady,
            UnavailableReason::NotTranscribed,
            UnavailableReason::NoMeeting,
        ] {
            assert!(next(not_yet).is_some(), "{not_yet:?}");
        }
    }
}
