//! How often OneUptime tries again what it could not do for something that is sent to it once: a
//! request, an email or an SNMP trap that it could not judge, and an incident or alert that it
//! could not write (#17754). What a probe checks it checks again by itself.

use std::time::Duration;

/// How often it is tried while the reason may pass: for a quarter of an hour. A database that is
/// started again, or whose standby takes over, is back in minutes.
const TRIES_WHILE_IT_MAY_PASS: u64 = 13;

/// How often it is tried when the reason does not pass: the next try most likely ends as this one.
const OTHER_TRIES: u64 = 3;

const FIRST_WAIT: Duration = Duration::from_secs(5);

const LONGEST_WAIT: Duration = Duration::from_secs(2 * 60);

/// How long to wait before the next try of something that failed `failures` times, the last time
/// for a reason that may pass or not. None when it is given up.
pub(crate) fn wait_for_next_try(failures: u64, may_pass: bool) -> Option<Duration> {
    let tries = if may_pass {
        TRIES_WHILE_IT_MAY_PASS
    } else {
        OTHER_TRIES
    };
    if failures >= tries {
        return None;
    }
    let doublings = u32::try_from(failures.saturating_sub(1)).unwrap_or(u32::MAX);
    let wait = 2_u32
        .checked_pow(doublings)
        .and_then(|times| FIRST_WAIT.checked_mul(times));
    Some(wait.unwrap_or(LONGEST_WAIT).min(LONGEST_WAIT))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waits(may_pass: bool) -> Vec<u64> {
        (1..)
            .map_while(|failures| wait_for_next_try(failures, may_pass))
            .map(|wait| wait.as_secs())
            .collect()
    }

    /// Minutes and not seconds: a managed PostgreSQL takes one to two for a standby to take over,
    /// and longer for a new version.
    #[test]
    fn a_failure_that_may_pass_is_tried_again_for_a_quarter_of_an_hour() {
        let waits = waits(true);
        assert_eq!(waits[..6], [5, 10, 20, 40, 80, 120]);
        assert!(waits[6..].iter().all(|wait| *wait == 120), "{waits:?}");
        let all: u64 = waits.iter().sum();
        assert!((900..1_200).contains(&all), "{all} seconds");
    }

    #[test]
    fn a_failure_that_does_not_pass_is_given_up_soon() {
        assert_eq!(waits(false), [5, 10]);
        // Also one that failed for other reasons before.
        assert_eq!(wait_for_next_try(7, false), None);
    }
}
