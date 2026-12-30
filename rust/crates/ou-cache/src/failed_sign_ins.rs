//! An account's failed sign-ins, counted so that a flood of them cannot fill the audit log
//! (Node's `FailedSignInAuditLog.COUNT_ATTEMPT_SCRIPT`, issue #6788): the first attempts of a
//! window are recorded one by one, and the rest are counted for the account's next entry, which
//! says how many attempts it stands for and when the first of them was.
//!
//! Counting is one step on the backend ([`crate::AtomicCacheBackend::count_failed_sign_in`]), so
//! two attempts at once are counted in turn, and a Node server sharing the Valkey counts on the
//! same hash.

use crate::paced_attempts::millis;
use std::time::Duration;

/// How an account's failed sign-ins are bounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedSignInBound {
    /// The window the attempts recorded one by one are counted in, from the first of them.
    pub window: Duration,
    /// The attempts recorded one by one in each window.
    pub recorded_per_window: u64,
    /// How long after the last attempt the count is forgotten.
    pub kept_for: Duration,
}

/// What the count of an account's failed attempts says of the one just made
/// (`FailedSignInCount`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedSignInCount {
    /// Whether this attempt is recorded now.
    pub is_recorded: bool,
    /// How many attempts an entry recorded now stands for - this one and the ones counted since
    /// the account's last entry - or, when this one is not recorded, how many wait for the next
    /// entry, this one included.
    pub attempts: u64,
    /// When the first of those attempts was made, in milliseconds since the epoch.
    pub first_attempt_at_ms: i64,
}

/// Node's script, on the hash it keeps: the window's start (`windowStart`, milliseconds), the
/// attempts recorded in it (`recorded`), the attempts counted but not recorded since the
/// account's last entry (`pending`) and when the first of those was made (`pendingSince`,
/// milliseconds).
///
/// `ARGV`: now in milliseconds, the window in milliseconds, the attempts recorded one by one in
/// a window, and the key's lifetime in seconds. A window starts at the first attempt after the
/// last one ended. Answers `{1, attempts the entry stands for, when the first of them was}` when
/// the attempt is recorded - the pending ones are then handed to it - and `{0, attempts pending
/// with this one, when the first of them was}` when it is only counted.
pub(crate) const COUNT_FAILED_SIGN_IN_LUA: &str = r"
local now = tonumber(ARGV[1])
local windowMs = tonumber(ARGV[2])
local perWindow = tonumber(ARGV[3])
local windowStart = tonumber(redis.call('HGET', KEYS[1], 'windowStart') or '-1')
local recorded = tonumber(redis.call('HGET', KEYS[1], 'recorded') or '0')
if windowStart < 0 or now - windowStart >= windowMs then
  windowStart = now
  recorded = 0
end
local pending = tonumber(redis.call('HGET', KEYS[1], 'pending') or '0') + 1
local pendingSince = now
if pending > 1 then
  pendingSince = tonumber(redis.call('HGET', KEYS[1], 'pendingSince') or ARGV[1])
end
local isRecorded = 0
if recorded < perWindow then
  isRecorded = 1
  recorded = recorded + 1
  redis.call('HSET', KEYS[1], 'windowStart', string.format('%.0f', windowStart), 'recorded', recorded, 'pending', 0, 'pendingSince', '0')
else
  redis.call('HSET', KEYS[1], 'windowStart', string.format('%.0f', windowStart), 'recorded', recorded, 'pending', pending, 'pendingSince', string.format('%.0f', pendingSince))
end
redis.call('EXPIRE', KEYS[1], tonumber(ARGV[4]))
return {isRecorded, pending, pendingSince}";

/// What the in-process backend keeps under a key: the script's four fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FailedSignInsCounted {
    window_start_ms: i64,
    recorded: u64,
    pending: u64,
    pending_since_ms: i64,
}

impl Default for FailedSignInsCounted {
    /// Nothing counted yet: no window has started.
    fn default() -> Self {
        Self {
            window_start_ms: -1,
            recorded: 0,
            pending: 0,
            pending_since_ms: 0,
        }
    }
}

impl FailedSignInsCounted {
    /// Reads what [`Self::to_value`] wrote; `None` for a value of another kind.
    pub(crate) fn from_value(value: &str) -> Option<Self> {
        let mut fields = value.split(' ');
        let counted = Self {
            window_start_ms: fields.next()?.parse().ok()?,
            recorded: fields.next()?.parse().ok()?,
            pending: fields.next()?.parse().ok()?,
            pending_since_ms: fields.next()?.parse().ok()?,
        };
        fields.next().is_none().then_some(counted)
    }

    pub(crate) fn to_value(self) -> String {
        format!(
            "{} {} {} {}",
            self.window_start_ms, self.recorded, self.pending, self.pending_since_ms
        )
    }

    /// One more failed attempt at `now_ms`, and what is kept after it.
    pub(crate) fn attempt(
        self,
        now_ms: i64,
        bound: &FailedSignInBound,
    ) -> (Self, FailedSignInCount) {
        let window_ms = millis(bound.window);
        let (window_start_ms, recorded) = if self.window_start_ms < 0
            || now_ms.saturating_sub(self.window_start_ms) >= window_ms
        {
            (now_ms, 0)
        } else {
            (self.window_start_ms, self.recorded)
        };
        let pending = self.pending.saturating_add(1);
        let pending_since_ms = if pending > 1 {
            self.pending_since_ms
        } else {
            now_ms
        };
        if recorded < bound.recorded_per_window {
            let after = Self {
                window_start_ms,
                recorded: recorded + 1,
                pending: 0,
                pending_since_ms: 0,
            };
            let count = FailedSignInCount {
                is_recorded: true,
                attempts: pending,
                first_attempt_at_ms: pending_since_ms,
            };
            return (after, count);
        }
        let after = Self {
            window_start_ms,
            recorded,
            pending,
            pending_since_ms,
        };
        let count = FailedSignInCount {
            is_recorded: false,
            attempts: pending,
            first_attempt_at_ms: pending_since_ms,
        };
        (after, count)
    }
}

/// `readCount`: what [`COUNT_FAILED_SIGN_IN_LUA`] answered; `None` for an answer it cannot
/// have given.
pub(crate) fn read_answer(answer: &[i64]) -> Option<FailedSignInCount> {
    let &[is_recorded, attempts, first_attempt_at_ms] = answer else {
        return None;
    };
    // `Number.isSafeInteger`.
    const MAX_SAFE: i64 = 9_007_199_254_740_991;
    if [is_recorded, attempts, first_attempt_at_ms]
        .iter()
        .any(|value| value.abs() > MAX_SAFE)
    {
        return None;
    }
    if attempts < 1 || first_attempt_at_ms <= 0 {
        return None;
    }
    Some(FailedSignInCount {
        is_recorded: is_recorded == 1,
        attempts: u64::try_from(attempts).ok()?,
        first_attempt_at_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOUND: FailedSignInBound = FailedSignInBound {
        window: Duration::from_secs(3_600),
        recorded_per_window: 3,
        kept_for: Duration::from_secs(30 * 86_400),
    };

    #[test]
    fn the_first_attempts_of_a_window_are_recorded_and_the_rest_wait_for_the_next_entry() {
        let mut counted = FailedSignInsCounted::default();
        let mut answers = Vec::new();
        for (at, minute) in [(1, 0), (2, 1), (3, 2), (4, 3), (5, 4), (6, 61)] {
            let (after, count) = counted.attempt(1_000 + minute * 60_000, &BOUND);
            counted = after;
            answers.push((
                at,
                count.is_recorded,
                count.attempts,
                count.first_attempt_at_ms,
            ));
        }
        assert_eq!(
            answers,
            vec![
                (1, true, 1, 1_000),
                (2, true, 1, 61_000),
                (3, true, 1, 121_000),
                // Past the bound: counted, from the first of them.
                (4, false, 1, 181_000),
                (5, false, 2, 181_000),
                // A new window: the next entry stands for the two before it and itself.
                (6, true, 3, 181_000),
            ]
        );
        assert_eq!(
            FailedSignInsCounted::from_value(&counted.to_value()),
            Some(counted)
        );
    }

    #[test]
    fn a_value_or_an_answer_of_another_kind_is_no_count() {
        for value in ["", "1 2 3", "1 2 3 x", "1 2 3 4 5", "1 -2 3 4"] {
            assert!(FailedSignInsCounted::from_value(value).is_none(), "{value}");
        }
        for answer in [
            &[][..],
            &[1, 1],
            &[1, 0, 5],
            &[1, 1, 0],
            &[1, 1, 9_007_199_254_740_992],
            &[1, 1, 1, 1],
        ] {
            assert_eq!(read_answer(answer), None, "{answer:?}");
        }
        assert_eq!(
            read_answer(&[0, 4, 5]),
            Some(FailedSignInCount {
                is_recorded: false,
                attempts: 4,
                first_attempt_at_ms: 5
            })
        );
    }
}
