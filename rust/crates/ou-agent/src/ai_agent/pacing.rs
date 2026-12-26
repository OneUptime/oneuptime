//! When the agent asks OneUptime for work again, and how long it asks OneUptime to hold that
//! request (Node's `getNextPollDelayMs` and `getClaimWaitSeconds`).

use std::time::Duration;
use tokio::time::Instant;

/// The longest wait between two requests that OneUptime does not answer.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// The longest `Retry-After` the agent keeps to.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(300);

/// The longest wait OneUptime may ask for when it has no work (`pollAfterSeconds`).
pub(crate) const MAX_POLL_AFTER: Duration = Duration::from_secs(30);

/// Below this many seconds a request is not worth holding, and one that fails sooner was not
/// cut for being held.
const MIN_CLAIM_WAIT_SECONDS: u64 = 5;

/// How long the agent asks for a shorter wait before it tries the full one again.
const FULL_WAIT_AGAIN_AFTER: Duration = Duration::from_secs(3600);

/// What came of a request for work.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ClaimEnd {
    /// There was none. OneUptime may have said when to ask again.
    Empty { ask_again_after: Option<Duration> },
    /// There was a job, and it is done.
    Worked,
    /// The agent's key was refused.
    Rejected,
    /// OneUptime did not answer, this many times in a row.
    Failed {
        in_a_row: u32,
        retry_after: Option<Duration>,
    },
}

/// How long the agent waits before it asks for work again: never so short that two requests are
/// sent within `every`. `since_sent` is how long ago the last one was sent, and `spread` a random
/// number from 0 to 1, which keeps agents that lost OneUptime together from coming back together.
pub(crate) fn next_claim_delay(
    every: Duration,
    end: ClaimEnd,
    since_sent: Duration,
    spread: f64,
) -> Duration {
    let rest_of_interval = every.saturating_sub(since_sent);
    let spread = spread.clamp(0.0, 1.0);
    let delay = match end {
        ClaimEnd::Worked => Duration::ZERO,
        ClaimEnd::Empty {
            ask_again_after: Some(asked),
        } => asked.min(MAX_POLL_AFTER),
        ClaimEnd::Empty { .. } | ClaimEnd::Rejected => every.mul_f64(0.85 + 0.3 * spread),
        ClaimEnd::Failed {
            in_a_row,
            retry_after,
        } => {
            let doubled = every.saturating_mul(2u32.saturating_pow(in_a_row));
            let backoff = doubled.min(MAX_BACKOFF);
            match retry_after.filter(|asked| !asked.is_zero()) {
                Some(asked) => {
                    let least = asked.min(MAX_RETRY_AFTER).max(backoff);
                    least
                        + least
                            .mul_f64(0.25)
                            .min(Duration::from_secs(5))
                            .mul_f64(spread)
                }
                None => backoff.mul_f64(0.75 + 0.5 * spread),
            }
        }
    };
    delay.max(rest_of_interval)
}

/// How long the agent asks OneUptime to hold a request for work. Something on the way that ends
/// such requests sooner makes the wait shorter, down to none, for an hour.
#[derive(Debug, Clone)]
pub(crate) struct AdaptiveClaimWait {
    configured_secs: u64,
    current_secs: u64,
    cut_at: Option<Instant>,
}

impl AdaptiveClaimWait {
    /// Starts with the wait of the agent's settings.
    pub(crate) fn new(configured_secs: u64) -> Self {
        Self {
            configured_secs,
            current_secs: configured_secs,
            cut_at: None,
        }
    }

    /// The seconds to ask for now.
    pub(crate) fn next_wait_seconds(&mut self, now: Instant) -> u64 {
        let is_over = |cut: Instant| now.saturating_duration_since(cut) >= FULL_WAIT_AGAIN_AFTER;
        if self.cut_at.is_some_and(is_over) {
            self.current_secs = self.configured_secs;
            self.cut_at = None;
        }
        self.current_secs
    }

    /// Takes down that a request which asked for `wait_secs` failed after `elapsed`. The wait it
    /// has from now on, when that was long enough to have been cut for being held.
    pub(crate) fn note_failed(
        &mut self,
        wait_secs: u64,
        elapsed: Duration,
        now: Instant,
    ) -> Option<u64> {
        if wait_secs == 0 || elapsed < Duration::from_secs(MIN_CLAIM_WAIT_SECONDS) {
            return None;
        }
        let half = wait_secs / 2;
        self.current_secs = if half >= MIN_CLAIM_WAIT_SECONDS {
            half
        } else {
            0
        };
        self.cut_at = Some(now);
        Some(self.current_secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY: Duration = Duration::from_secs(3);

    fn secs(seconds: f64) -> Duration {
        Duration::from_secs_f64(seconds)
    }

    fn failed(in_a_row: u32, retry_after: Option<Duration>) -> ClaimEnd {
        ClaimEnd::Failed {
            in_a_row,
            retry_after,
        }
    }

    /// Whatever came of a request, and however soon: the next one is not sent within the
    /// interval, and never owed for a time that has passed.
    #[test]
    fn two_requests_for_work_are_never_sent_within_the_poll_interval() {
        let ends = [
            ClaimEnd::Worked,
            ClaimEnd::Rejected,
            ClaimEnd::Empty {
                ask_again_after: None,
            },
            ClaimEnd::Empty {
                ask_again_after: Some(Duration::ZERO),
            },
            failed(1, None),
            failed(1, Some(Duration::ZERO)),
            failed(1, Some(secs(1.0))),
            failed(40, None),
        ];
        for end in ends {
            for since_sent in [0.0, 0.4, 2.9, 25.0, 86_400.0].map(secs) {
                for spread in [0.0, 0.5, 1.0] {
                    let delay = next_claim_delay(EVERY, end, since_sent, spread);
                    assert!(since_sent + delay >= EVERY, "{end:?} {since_sent:?}");
                }
            }
        }
        // A job that took longer than the interval: the next one is asked for at once.
        assert_eq!(
            next_claim_delay(EVERY, ClaimEnd::Worked, secs(9.0), 1.0),
            Duration::ZERO
        );
    }

    #[test]
    fn the_wait_doubles_up_to_a_minute_with_some_spread() {
        let wait = |in_a_row, spread| {
            next_claim_delay(EVERY, failed(in_a_row, None), Duration::ZERO, spread)
        };
        let middle: Vec<Duration> = (1..=6).map(|failures| wait(failures, 0.5)).collect();
        assert_eq!(
            middle,
            [6.0, 12.0, 24.0, 48.0, 60.0, 60.0].map(secs),
            "6, 12, 24 and 48 seconds, then a minute"
        );
        assert_eq!((wait(5, 0.0), wait(5, 1.0)), (secs(45.0), secs(75.0)));
        assert_eq!(wait(u32::MAX, 0.5), secs(60.0));
    }

    #[test]
    fn what_oneuptime_asks_for_is_kept_to_within_bounds() {
        let after = |asked, spread| {
            next_claim_delay(EVERY, failed(1, Some(secs(asked))), Duration::ZERO, spread)
        };
        // At least as long as asked, and at least as long as without being asked.
        assert_eq!(
            (after(120.0, 0.0), after(120.0, 1.0)),
            (secs(120.0), secs(125.0))
        );
        assert_eq!(after(1.5, 0.0), secs(6.0));
        assert_eq!(after(86_400.0, 0.0), secs(300.0));
        let empty = |asked| {
            let end = ClaimEnd::Empty {
                ask_again_after: Some(secs(asked)),
            };
            next_claim_delay(EVERY, end, secs(1.0), 0.0)
        };
        assert_eq!(empty(12.0), secs(12.0));
        assert_eq!(empty(3600.0), secs(30.0));
        assert_eq!(empty(0.0), secs(2.0));
    }

    #[test]
    fn a_request_that_is_cut_is_held_for_less_and_in_full_again_after_an_hour() {
        let mut wait = AdaptiveClaimWait::new(25);
        let start = Instant::now();
        assert_eq!(wait.next_wait_seconds(start), 25);
        // One that failed at once was not cut for being held.
        assert_eq!(wait.note_failed(25, secs(4.9), start), None);
        assert_eq!(wait.next_wait_seconds(start), 25);
        for (asked, then) in [(25, 12), (12, 6), (6, 0)] {
            assert_eq!(wait.next_wait_seconds(start), asked);
            assert_eq!(wait.note_failed(asked, secs(5.0), start), Some(then));
        }
        assert_eq!(wait.next_wait_seconds(start), 0);
        assert_eq!(wait.note_failed(0, secs(30.0), start), None);
        assert_eq!(wait.next_wait_seconds(start + secs(3599.0)), 0);
        assert_eq!(wait.next_wait_seconds(start + secs(3600.0)), 25);
    }
}
