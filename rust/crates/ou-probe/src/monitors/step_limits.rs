//! How long a step's check waits and how often it retries, worked out per step as the TS
//! probe's `MonitorUtil.resolveTimeoutInMs` and `resolveRetryCount` do (`Monitor.ts`), from
//! the clamps of `MonitorStep.ts`.

use crate::config::MONITOR_CHECK_TIMEOUT_BASELINE_MS;
use crate::monitors::check_budget::has_time_for_retry;
use serde_json::Value;
use std::time::Duration;

/// The longest a step's `requestTimeoutInMs` may ask for (`MAX_MONITOR_REQUEST_TIMEOUT_IN_MS`).
pub(crate) const MAX_REQUEST_TIMEOUT_MS: u64 = 60_000;
/// A check's request timeout when nothing sets one (`DEFAULT_MONITOR_REQUEST_TIMEOUT_IN_MS`).
pub(crate) const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 60_000;
/// A Ping or DNS check's request timeout when nothing sets one
/// (`DEFAULT_PING_REQUEST_TIMEOUT_IN_MS`, and the DNS step's literal 5000).
pub(crate) const SHORT_REQUEST_TIMEOUT_MS: u64 = 5_000;
/// A Domain, DNSSEC or External Status Page check's request timeout when nothing sets one.
pub(crate) const LOOKUP_REQUEST_TIMEOUT_MS: u64 = 10_000;
/// The most retries a step's `retryCount` may ask for (`MAX_MONITOR_RETRY_COUNT`), and what
/// one that is not a usable count means (`DEFAULT_MONITOR_RETRY_COUNT`).
pub(crate) const MAX_RETRY_COUNT: u32 = 3;
/// The longest a monitor type's own timeout may ask for: as long as a whole check may take.
pub(crate) const MAX_TYPE_TIMEOUT_MS: u64 = MONITOR_CHECK_TIMEOUT_BASELINE_MS;
/// The most retries a monitor type's own setting may ask for, which is also the most that
/// `PROBE_MONITOR_RETRY_LIMIT` may say.
pub(crate) const MAX_TYPE_RETRIES: u32 = 20;
/// The pause before every retry (`MONITOR_RETRY_PAUSE_IN_MS`).
pub(crate) const RETRY_PAUSE: Duration = Duration::from_secs(1);

/// Whether a check whose attempt `attempt_number` (counted from 1) failed may try again with
/// `retries` retries (`MonitorRetry.canRetry`): one is left, and its check's time budget has
/// time for it.
pub(crate) fn can_retry(attempt_number: u32, retries: u32) -> bool {
    attempt_number <= retries && has_time_for_retry()
}

/// The TS probe's words for a check whose attempts timed out, `tried` of them
/// (`writeProbeTimeoutFailureCause`): the plural sentence whatever the count, as it writes it.
pub(crate) fn probe_timeout_failure_cause(tried: u32) -> String {
    format!("Request was tried {tried} times and it timed out.")
}

/// The retries after a check's first attempt: the step's `retryCount` (clamped to 0..=3),
/// else the monitor type's own setting (`config_retries`, 20 at most, a negative one meaning the
/// type's `default_when_unset`), else the probe's `PROBE_MONITOR_RETRY_LIMIT`.
pub(crate) fn resolve_retry_count(
    step: &Value,
    config_retries: Option<&Value>,
    probe_retry_limit: u32,
    default_when_unset: u32,
) -> u32 {
    match step.get("retryCount").filter(|value| !value.is_null()) {
        // clampMonitorRetryCount: NaN, negative or not a number is the default; more is 3.
        Some(value) => value
            .as_f64()
            .filter(|count| *count >= 0.0)
            .map_or(MAX_RETRY_COUNT, |count| {
                count.min(f64::from(MAX_RETRY_COUNT)) as u32
            }),
        None => match config_retries.filter(|value| !value.is_null()) {
            // MonitorRetry.resolveRetries: a negative or non-finite count is the type's
            // default, any other is floored.
            Some(value) => value
                .as_f64()
                .filter(|count| count.is_finite() && *count >= 0.0)
                .map_or(default_when_unset, |count| {
                    count.min(f64::from(MAX_TYPE_RETRIES)) as u32
                }),
            None => probe_retry_limit,
        },
    }
}

/// The time a check's attempt may take: the step's `requestTimeoutInMs` (60 s at most, a
/// non-positive one meaning 60 s), else the monitor type's own setting (`config_timeout`,
/// 15 minutes at most, when set and not zero), else `default_ms`.
pub(crate) fn resolve_timeout(
    step: &Value,
    config_timeout: Option<&Value>,
    default_ms: u64,
) -> Duration {
    // MonitorStep.fromJSON reads `requestTimeoutInMs || undefined`: 0 is unset.
    let step_ms = step
        .get("requestTimeoutInMs")
        .and_then(Value::as_f64)
        .filter(|ms| *ms != 0.0);
    let ms = match step_ms {
        Some(ms) if ms < 0.0 => DEFAULT_REQUEST_TIMEOUT_MS as f64,
        Some(ms) => ms.min(MAX_REQUEST_TIMEOUT_MS as f64),
        None => config_timeout
            .and_then(Value::as_f64)
            .filter(|ms| *ms > 0.0)
            .map_or(default_ms as f64, |ms| ms.min(MAX_TYPE_TIMEOUT_MS as f64)),
    };
    Duration::from_secs_f64(ms / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_timed_out_check_says_how_often_it_was_tried() {
        assert_eq!(
            probe_timeout_failure_cause(1),
            "Request was tried 1 times and it timed out."
        );
        assert_eq!(
            probe_timeout_failure_cause(4),
            "Request was tried 4 times and it timed out."
        );
    }

    #[test]
    fn a_failed_attempt_is_retried_while_retries_remain() {
        assert!(can_retry(1, 1));
        assert!(!can_retry(2, 1));
        assert!(!can_retry(1, 0));
    }

    #[test]
    fn a_step_retry_count_wins_and_is_clamped() {
        let config = json!(5);
        for (step, retries) in [
            (json!({ "retryCount": 2 }), 2),
            (json!({ "retryCount": 0 }), 0),
            (json!({ "retryCount": 2.7 }), 2),
            (json!({ "retryCount": 9 }), 3),
            (json!({ "retryCount": -1 }), 3),
            (json!({ "retryCount": "two" }), 3),
        ] {
            assert_eq!(resolve_retry_count(&step, Some(&config), 1, 2), retries);
        }
    }

    #[test]
    fn without_a_step_retry_count_the_type_setting_then_the_probe_limit_apply() {
        let step = json!({ "retryCount": null });
        assert_eq!(resolve_retry_count(&step, Some(&json!(7)), 1, 2), 7);
        assert_eq!(resolve_retry_count(&step, Some(&json!(1.9)), 1, 2), 1);
        assert_eq!(resolve_retry_count(&step, Some(&json!(-1)), 1, 2), 2);
        assert_eq!(resolve_retry_count(&step, Some(&Value::Null), 1, 2), 1);
        assert_eq!(resolve_retry_count(&json!({}), None, 4, 2), 4);
    }

    /// What a step says of its type's own settings reaches a probe as somebody wrote it. So many
    /// milliseconds are more than a clock counts, and so many attempts more than memory holds.
    #[test]
    fn the_settings_of_a_type_ask_for_a_quarter_of_an_hour_and_twenty_retries_at_most() {
        let step = json!({});
        for ms in [900_001.0, 1e19, 1e22, 1e30, f64::MAX] {
            let timeout = resolve_timeout(&step, Some(&json!(ms)), 5_000);
            assert_eq!(timeout, Duration::from_secs(15 * 60), "{ms}");
        }
        for retries in [json!(21), json!(u32::MAX), json!(u64::MAX), json!(1e300)] {
            assert_eq!(
                resolve_retry_count(&step, Some(&retries), 1, 2),
                20,
                "{retries}"
            );
        }
    }

    #[test]
    fn a_step_timeout_wins_and_is_capped_at_a_minute() {
        let config = json!(120_000);
        for (step, ms) in [
            (json!({ "requestTimeoutInMs": 2500 }), 2500),
            (json!({ "requestTimeoutInMs": 90_000 }), 60_000),
            (json!({ "requestTimeoutInMs": -5 }), 60_000),
            (json!({ "requestTimeoutInMs": 0 }), 120_000),
            (json!({ "requestTimeoutInMs": null }), 120_000),
            (json!({}), 120_000),
        ] {
            assert_eq!(
                resolve_timeout(&step, Some(&config), 5_000),
                Duration::from_millis(ms)
            );
        }
        assert_eq!(
            resolve_timeout(&json!({}), Some(&json!(0)), 5_000),
            Duration::from_secs(5)
        );
        assert_eq!(
            resolve_timeout(&json!({}), None, DEFAULT_REQUEST_TIMEOUT_MS),
            Duration::from_secs(60)
        );
    }
}
