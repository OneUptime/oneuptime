//! Attempts that are slowed down once too many were made in a row: the first few cost nothing,
//! then each next one waits, twice as long after each further one, up to a longest wait. While a
//! wait runs nothing is counted, so asking never makes it longer.
//!
//! Counting is one step on the backend ([`crate::AtomicCacheBackend::start_paced_attempt`]): of
//! two attempts made at the same moment one is let through and the other finds its wait.

use std::time::Duration;

/// How the attempts under one key are paced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptPace {
    /// Attempts in a row that cost nothing: the first wait follows the last of them.
    pub before_waiting: u32,
    /// The first wait.
    pub first_wait: Duration,
    /// No wait is longer, however many attempts came before it.
    pub longest_wait: Duration,
    /// How long after the last attempt all of them are forgotten.
    pub forgotten_after: Duration,
}

impl AttemptPace {
    /// The wait that follows `in_a_row` attempts.
    pub fn wait_after(&self, in_a_row: u64) -> Duration {
        let Some(doublings) = in_a_row.checked_sub(u64::from(self.before_waiting)) else {
            return Duration::ZERO;
        };
        let times = 1_u32 << doublings.min(MOST_DOUBLINGS);
        self.first_wait.saturating_mul(times).min(self.longest_wait)
    }
}

/// Past this many doublings every pace is at its longest wait.
const MOST_DOUBLINGS: u64 = 30;

/// Whether an attempt may go on, decided in the step that counted it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacedAttempt {
    /// It may, and is counted.
    Allowed {
        /// The attempts in a row, with this one.
        in_a_row: u64,
        /// How long the next one waits.
        next_wait: Duration,
    },
    /// The wait the attempts before it began is still running.
    Waiting {
        /// The attempts in a row so far.
        in_a_row: u64,
        /// How much of the wait is left.
        left: Duration,
    },
}

/// Node's script (`TwoFactorWrongCodes.START_CHECK_SCRIPT`), on the hash it keeps: the attempts
/// in a row (`wrong`) and the time from which the next may go on (`nextCheckAt`, milliseconds).
///
/// `ARGV`: now, the attempts that cost nothing, the first and the longest wait, all times in
/// milliseconds, and the key's lifetime in seconds. Answers whether the attempt may go on, the
/// attempts in a row and the milliseconds of the wait.
pub(crate) const START_PACED_ATTEMPT_LUA: &str = r"
local now = tonumber(ARGV[1])
local nextCheckAt = tonumber(redis.call('HGET', KEYS[1], 'nextCheckAt') or '0')
if nextCheckAt > now then
  return {0, tonumber(redis.call('HGET', KEYS[1], 'wrong') or '0'), nextCheckAt - now}
end
local wrong = redis.call('HINCRBY', KEYS[1], 'wrong', 1)
local before = tonumber(ARGV[2])
local wait = 0
if wrong >= before then
  local doublings = wrong - before
  if doublings > 30 then doublings = 30 end
  wait = tonumber(ARGV[3]) * (2 ^ doublings)
  if wait > tonumber(ARGV[4]) then wait = tonumber(ARGV[4]) end
end
redis.call('HSET', KEYS[1], 'nextCheckAt', string.format('%.0f', now + wait))
redis.call('EXPIRE', KEYS[1], tonumber(ARGV[5]))
return {1, wrong, wait}";

/// What the in-process backend keeps under a key: the script's two fields.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AttemptsInARow {
    in_a_row: u64,
    next_at_ms: i64,
}

impl AttemptsInARow {
    /// Reads what [`Self::to_value`] wrote; `None` for a value of another kind.
    pub(crate) fn from_value(value: &str) -> Option<Self> {
        let (in_a_row, next_at_ms) = value.split_once(' ')?;
        Some(Self {
            in_a_row: in_a_row.parse().ok()?,
            next_at_ms: next_at_ms.parse().ok()?,
        })
    }

    pub(crate) fn to_value(self) -> String {
        format!("{} {}", self.in_a_row, self.next_at_ms)
    }

    /// One more attempt at `now_ms`, and what is kept after it.
    pub(crate) fn attempt(self, now_ms: i64, pace: &AttemptPace) -> (Self, PacedAttempt) {
        if self.next_at_ms > now_ms {
            let left = self.next_at_ms.saturating_sub(now_ms).unsigned_abs();
            let waiting = PacedAttempt::Waiting {
                in_a_row: self.in_a_row,
                left: Duration::from_millis(left),
            };
            return (self, waiting);
        }
        let in_a_row = self.in_a_row.saturating_add(1);
        let next_wait = pace.wait_after(in_a_row);
        let after = Self {
            in_a_row,
            next_at_ms: now_ms.saturating_add(millis(next_wait)),
        };
        (
            after,
            PacedAttempt::Allowed {
                in_a_row,
                next_wait,
            },
        )
    }
}

/// A duration in whole milliseconds, as the script takes it.
pub(crate) fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// What [`START_PACED_ATTEMPT_LUA`] answered; `None` for anything else.
pub(crate) fn read_answer(answer: &[i64]) -> Option<PacedAttempt> {
    let &[is_allowed, in_a_row, wait_ms] = answer else {
        return None;
    };
    let in_a_row = u64::try_from(in_a_row).ok()?;
    let wait = Duration::from_millis(u64::try_from(wait_ms).ok()?);
    Some(if is_allowed == 1 {
        PacedAttempt::Allowed {
            in_a_row,
            next_wait: wait,
        }
    } else {
        PacedAttempt::Waiting {
            in_a_row,
            left: wait,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACE: AttemptPace = AttemptPace {
        before_waiting: 5,
        first_wait: Duration::from_secs(60),
        longest_wait: Duration::from_secs(3_600),
        forgotten_after: Duration::from_secs(86_400),
    };

    #[test]
    fn waits_begin_after_the_free_attempts_and_double_up_to_the_longest() {
        let waits: Vec<u64> = (0..=13).map(|n| PACE.wait_after(n).as_secs()).collect();
        assert_eq!(
            waits,
            [0, 0, 0, 0, 0, 60, 120, 240, 480, 960, 1_920, 3_600, 3_600, 3_600]
        );
        assert_eq!(PACE.wait_after(u64::MAX), PACE.longest_wait);
    }

    #[test]
    fn a_value_of_another_kind_is_no_count() {
        for value in ["", "5", "5 x", "x 5", "-1 5"] {
            assert!(AttemptsInARow::from_value(value).is_none(), "{value}");
        }
        for answer in [&[][..], &[1, 2], &[1, -1, 0], &[1, 1, -1], &[1, 1, 1, 1]] {
            assert_eq!(read_answer(answer), None, "{answer:?}");
        }
    }
}
