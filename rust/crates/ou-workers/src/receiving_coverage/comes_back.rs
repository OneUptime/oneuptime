//! How whoever reports to OneUptime by itself comes back after OneUptime was away (#18698).
//!
//! Nobody asks without a pause while OneUptime does not answer. An agent, a collector or a probe
//! waits longer after each failure, up to a longest pause of its own, and a cron job sends when it
//! is time to and nothing twice. So a silence that began with an outage of OneUptime says nothing
//! of whoever is silent before that pause is over. The two minutes that no silence counts
//! ([`RECONNECT_GRACE_MS`]) are enough for nearly all of them. Whoever needs longer is named here.

use super::{ReceivingGap, ReceivingGapReason, RECONNECT_GRACE_MS};
use chrono::{DateTime, Duration, Utc};
use ou_admin::version_util;
use std::cmp::Ordering;

/// The first release whose agents and probes ask again within [`RECONNECT_GRACE_MS`].
const ASKS_AGAIN_SOON_SINCE: &str = "18.8.0";

/// What those of the releases before it need at most: their pause grows to five minutes, and the
/// report of a server waits for its agent's next turn, up to half a minute more.
const LONGEST_PAUSE_BEFORE: Duration = Duration::minutes(6);

/// How long the next report of whoever reports at times of its own is waited for at most. A job
/// that runs once a day and has stopped must not be found hours later for a short outage.
const LONGEST_WAIT_FOR_THE_NEXT: Duration = Duration::hours(1);

/// When the next report comes at the latest, once OneUptime is back from an outage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComesBack {
    /// It asks again until it is answered: after this long at most.
    Within(Duration),
    /// It reports at times of its own and sends nothing twice, as a cron job does. What came in the
    /// outage is lost, and the next one comes after as long again as nothing had come by then.
    AtItsOwnTimes,
}

impl ComesBack {
    /// Within the time that no silence counts anyway.
    pub const SOON: Self = Self::Within(Duration::milliseconds(RECONNECT_GRACE_MS));

    /// As the infrastructure agent or the probe of `release` does. One that does not say its
    /// release may be an old one.
    pub fn of_release(release: Option<&str>) -> Self {
        let order =
            release.and_then(|release| version_util::compare(release, ASKS_AGAIN_SOON_SINCE));
        match order {
            Some(Ordering::Equal | Ordering::Greater) => Self::SOON,
            Some(Ordering::Less) | None => Self::Within(LONGEST_PAUSE_BEFORE),
        }
    }

    /// How long that is, of somebody who had not been heard for `unheard_for` when OneUptime was
    /// back, and who is silent once nothing came for `window`.
    fn at_most(self, unheard_for: Duration, window: Duration) -> Duration {
        match self {
            Self::Within(longest_pause) => longest_pause,
            Self::AtItsOwnTimes => {
                let next = unheard_for.min(window).min(LONGEST_WAIT_FOR_THE_NEXT);
                next + Duration::milliseconds(RECONNECT_GRACE_MS)
            }
        }
    }

    /// Since when the next report of whoever was last heard of at `last_heard_at` is waited for:
    /// OneUptime was back from an outage then, and that report may still come. `None` once it had
    /// the time.
    pub(super) fn waited_for_since(
        self,
        gaps: &[ReceivingGap],
        last_heard_at: DateTime<Utc>,
        now: DateTime<Utc>,
        window: Duration,
    ) -> Option<DateTime<Utc>> {
        // A report that waits in the queue behind others came in time: until when is it known that
        // none did? Gaps are kept to the millisecond.
        let is_behind = |gap: &&ReceivingGap| {
            gap.reason == ReceivingGapReason::CatchingUp
                && gap.ends_at.timestamp_millis() >= now.timestamp_millis()
        };
        let mut known_until = gaps
            .last()
            .filter(is_behind)
            .map_or(now, |gap| gap.starts_at);
        let mut waited_since = None;
        for (place, gap) in gaps.iter().enumerate().rev() {
            if gap.reason != ReceivingGapReason::Reconnecting {
                continue;
            }
            let back_at = gap.starts_at;
            let at_most = self.at_most(back_at - last_heard_at, window);
            if back_at <= last_heard_at || known_until >= back_at + at_most {
                break;
            }
            waited_since = Some(back_at);
            // When that outage began, the time after the one before it may not have been over
            // either: OneUptime may be started several times in a row.
            let outage = gaps[..place]
                .last()
                .filter(|gap| gap.reason == ReceivingGapReason::NotReceiving);
            known_until = outage.map_or(back_at, |gap| gap.starts_at);
        }
        waited_since
    }
}

#[cfg(test)]
mod tests {
    use super::super::{gaps_from_periods, get_receiving_ms, MeasuredSilence, ReceivingPeriod};
    use super::*;

    const MINUTE: i64 = 60;

    /// `seconds` after OneUptime was back.
    fn at(seconds: i64) -> DateTime<Utc> {
        let back_at = DateTime::from_timestamp(1_775_000_000, 0).unwrap_or_default();
        back_at + Duration::seconds(seconds)
    }

    /// OneUptime was away for `minutes` until `at(0)`, as it looks at `now`.
    fn away_for(minutes: i64, now: DateTime<Utc>) -> Vec<ReceivingGap> {
        let periods = [
            ReceivingPeriod {
                started_at: at(-3_000 * MINUTE),
                last_receiving_at: at(-minutes * MINUTE),
            },
            ReceivingPeriod {
                started_at: at(0),
                last_receiving_at: now,
            },
        ];
        gaps_from_periods(&periods, Some(now), at(-3_000 * MINUTE), now)
    }

    /// From how many seconds after OneUptime was back `comes_back` is waited for no longer, when it
    /// was last heard of `unheard` seconds before that, in an outage of `outage` minutes.
    fn waited_for(comes_back: ComesBack, unheard: i64, outage: i64, window: i64) -> i64 {
        let window = Duration::minutes(window);
        (1..)
            .find(|seconds| {
                let (heard_at, now) = (at(-unheard), at(*seconds));
                let gaps = away_for(outage, now);
                let since = comes_back.waited_for_since(&gaps, heard_at, now, window);
                assert!(since.is_none_or(|since| since == at(0)));
                since.is_none()
            })
            .unwrap_or_default()
    }

    #[test]
    fn what_has_a_long_pause_is_waited_for_until_it_is_over() {
        for (release, seconds) in [
            (Some("18.7.6"), 360),
            (Some("18.1.0"), 360),
            (Some("18.8.0-rc.1"), 360),
            (Some("a build of my own"), 360),
            (Some(""), 360),
            (None, 360),
            (Some("18.8.0"), 120),
            (Some("v18.10.2"), 120),
            (Some("19.0.0"), 120),
        ] {
            let comes_back = ComesBack::of_release(release);
            // However long the outage was.
            for outage in [2, 10, 600] {
                let waited = waited_for(comes_back, outage * MINUTE + 20, outage, 3);
                assert_eq!(waited, seconds, "{release:?} after {outage} minutes");
            }
        }
    }

    /// The request that was due in the outage is lost, and the one after it comes after as long
    /// again as nothing had come.
    #[test]
    fn a_cron_job_is_waited_for_as_long_again_as_it_was_silent() {
        let comes_back = ComesBack::AtItsOwnTimes;
        // Every ten minutes: heard nine minutes before an outage of three.
        assert_eq!(waited_for(comes_back, 12 * MINUTE, 3, 15), 14 * MINUTE);
        // Every hour.
        assert_eq!(waited_for(comes_back, 58 * MINUTE, 3, 65), 60 * MINUTE);
        // OneUptime was away for hours: nobody who is not silent waits for longer than the window.
        assert_eq!(waited_for(comes_back, 300 * MINUTE, 299, 10), 12 * MINUTE);
        // Once a day: an hour at most.
        assert_eq!(waited_for(comes_back, 900 * MINUTE, 3, 1_500), 62 * MINUTE);
    }

    /// Whatever the time between two calls of a job, whenever OneUptime was away and for how long:
    /// while the job runs, it is never called silent before its next call.
    #[test]
    fn a_cron_job_that_runs_is_never_called_silent() {
        for every in [1, 5, 9, 10, 15, 30, 60] {
            for window in [every, every + 1, every * 2] {
                for outage in [2, 7, 90] {
                    for heard_before in 0..every {
                        let unheard = outage + heard_before;
                        // Its calls in the outage are lost.
                        let next_call = (1..)
                            .map(|call| call * every - unheard)
                            .find(|minute| *minute >= 0)
                            .unwrap_or_default();
                        for minute in 0..next_call {
                            let now = at(minute * MINUTE);
                            let silence = MeasuredSilence::beside(
                                &away_for(outage, now),
                                at(-unheard * MINUTE),
                                now,
                                Duration::minutes(window),
                                ComesBack::AtItsOwnTimes,
                            );
                            let is_silent = silence.is_silent(|minutes| minutes > window);
                            assert_ne!(
                                is_silent,
                                Some(true),
                                "every {every}, window {window}, away for {outage}, last heard \
                                 {heard_before} before that, {minute} after"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn whoever_reported_since_is_not_waited_for() {
        let now = at(3 * MINUTE);
        let gaps = away_for(10, now);
        let old = ComesBack::of_release(None);
        let window = Duration::minutes(3);
        for heard_at in [at(0), at(5), at(150)] {
            let since = old.waited_for_since(&gaps, heard_at, now, window);
            assert_eq!(since, None, "{heard_at}");
        }
        // Without an outage there is nothing to wait for.
        assert_eq!(old.waited_for_since(&[], at(-600), now, window), None);
    }

    /// OneUptime was away for ten minutes, back for five and away again for two. The agent that
    /// asked again after five and a half found nobody: it is not known to be silent for these five.
    #[test]
    fn an_outage_that_follows_soon_begins_the_wait_anew() {
        let period = |from: i64, to: i64| ReceivingPeriod {
            started_at: at(from * MINUTE),
            last_receiving_at: at(to * MINUTE),
        };
        let silence = |second_outage: i64, minute: i64| {
            let now = at(minute * MINUTE);
            let periods = [
                period(-600, -10),
                period(0, second_outage),
                period(second_outage + 2, minute),
            ];
            let gaps = gaps_from_periods(&periods, Some(now), at(-600 * MINUTE), now);
            let window = Duration::minutes(3);
            let old = ComesBack::of_release(None);
            MeasuredSilence::beside(&gaps, at(-10 * MINUTE - 20), now, window, old)
                .is_silent(|minutes| minutes >= 3)
        };
        for minute in 8..13 {
            assert_eq!(silence(5, minute), None, "{minute}");
        }
        assert_eq!(silence(5, 13), Some(true));
        // It had its six minutes before the second outage.
        assert_eq!(silence(6, 9), Some(true));
    }

    /// The report came in time and waits behind others: it is not known yet that none did.
    #[test]
    fn a_report_that_is_still_in_the_queue_came_in_time() {
        let now = at(8 * MINUTE) + Duration::microseconds(7);
        let heard_at = at(-10 * MINUTE - 20);
        let old = ComesBack::of_release(None);
        let window = Duration::minutes(3);
        let mut gaps = away_for(10, now);
        assert_eq!(old.waited_for_since(&gaps, heard_at, now, window), None);
        gaps.push(ReceivingGap {
            starts_at: at(5 * MINUTE),
            ends_at: at(8 * MINUTE),
            reason: ReceivingGapReason::CatchingUp,
        });
        let since = old.waited_for_since(&gaps, heard_at, now, window);
        assert_eq!(since, Some(at(0)));
        assert_eq!(get_receiving_ms(&gaps, heard_at, at(0)), 20_000);
    }
}
