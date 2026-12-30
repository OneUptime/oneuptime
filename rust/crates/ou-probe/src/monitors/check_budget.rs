//! A scheduled check's time budget (`MonitorCheckBudget`, #12298): its attempts, retries and
//! traceroute fit in 90% of its monitor's interval, and in the probe's check deadline, so the
//! next check of the monitor does not start while this one still runs. A retry is made only
//! when the time left after its pause holds another attempt as long as the last one, and an
//! attempt waits no longer than the time left. The test of a monitor has a budget too: whoever
//! asked for it waits at a page. Outside of both nothing is capped.

use crate::monitors::cadence::cadence;
use crate::monitors::step_limits::RETRY_PAUSE;
use chrono::{DateTime, Utc};
use std::cell::Cell;
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

/// The share of its monitor's interval a check may take (`MONITOR_CHECK_BUDGET_SHARE_OF_INTERVAL`).
const SHARE_OF_INTERVAL: f64 = 0.9;
/// The least time an attempt is given, and a budget is (`MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS`).
const MIN_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(1);
/// What a traceroute after a failed network check takes at most (`MONITOR_PATH_TRACE_TIMEOUT_IN_MS`).
const PATH_TRACE_TIMEOUT: Duration = Duration::from_secs(20);
/// The least time worth starting a traceroute with (`MIN_MONITOR_PATH_TRACE_TIMEOUT_IN_MS`).
const MIN_PATH_TRACE_TIMEOUT: Duration = Duration::from_secs(2);
/// The most of a step's time kept for its traceroute (`MONITOR_PATH_TRACE_SHARE_OF_BUDGET`).
const PATH_TRACE_SHARE_OF_STEP: f64 = 0.25;

/// Where a check is in its budget (`MonitorCheckBudgetState`).
#[derive(Debug, Clone, Copy)]
struct State {
    budget: Duration,
    /// When the check must have ended.
    deadline: Instant,
    /// When the step now running must have ended.
    step_deadline: Instant,
    /// When its attempts must have ended: before the time kept for a traceroute.
    attempts_deadline: Instant,
    /// When the attempt now running started.
    attempt_started_at: Instant,
}

tokio::task_local! {
    static BUDGET: Cell<State>;
}

/// How long after its limit a check is given up from outside: one that keeps to the limit itself
/// has said by then what it found out.
const GIVEN_UP_AFTER: Duration = Duration::from_secs(1);

/// The time a probe gives a whole check (`PROBE_MONITOR_CHECK_TIMEOUT_IN_MS`). A check that takes
/// longer has failed: were it only dropped, a monitor whose target hangs would look healthy.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CheckLimit {
    length: Duration,
    ends_at: Instant,
    is_test: bool,
}

impl CheckLimit {
    /// The limit of a check that starts now.
    pub(crate) fn starting_now(length: Duration) -> Self {
        Self {
            length,
            ends_at: Instant::now() + length,
            is_test: false,
        }
    }

    /// The limit of a monitor's test, which somebody waits for, that starts now.
    pub(crate) fn of_a_test(length: Duration) -> Self {
        Self {
            is_test: true,
            ..Self::starting_now(length)
        }
    }

    /// Whether somebody waits for the result: it is a monitor's test.
    pub(crate) const fn is_of_a_test(&self) -> bool {
        self.is_test
    }

    /// The time that is left.
    pub(crate) fn left(&self) -> Duration {
        self.ends_at.saturating_duration_since(Instant::now())
    }

    /// Waits for a part of the check. `None` when it has not ended by the limit.
    pub(crate) async fn wait_for<T>(&self, part: impl Future<Output = T>) -> Option<T> {
        tokio::time::timeout_at(self.ends_at, part).await.ok()
    }

    /// Waits for a step, which may keep to the limit itself. `None` when it has not.
    pub(crate) async fn wait_for_step<T>(&self, step: impl Future<Output = T>) -> Option<T> {
        let given_up_at = self.ends_at + GIVEN_UP_AFTER;
        tokio::time::timeout_at(given_up_at, step).await.ok()
    }

    /// What people are told of a check that took longer.
    pub(crate) fn exceeded(&self) -> String {
        let seconds = self.length.as_secs().max(1);
        let (count, unit) = if seconds >= 60 && seconds.is_multiple_of(60) {
            (seconds / 60, "minute")
        } else {
            (seconds, "second")
        };
        let plural = if count == 1 { "" } else { "s" };
        let what = if self.is_test { "test" } else { "check" };
        format!("The {what} did not end within {count} {unit}{plural}, the time that the probe gives it.")
    }
}

/// The budget of a check of a monitor checked at `monitoring_interval`
/// (`MonitorCheckBudget.getBudgetInMs`): 90% of the time between its runs, at most `max` and
/// at least a second. `None` for a monitor that is not on a schedule.
pub(crate) fn budget_for(
    monitoring_interval: Option<&str>,
    max: Duration,
    now: DateTime<Utc>,
) -> Option<Duration> {
    let cadence = cadence(monitoring_interval?, now)?;
    let share = Duration::from_millis((cadence.as_secs_f64() * 1000.0 * SHARE_OF_INTERVAL) as u64);
    Some(share.min(max).max(MIN_ATTEMPT_TIMEOUT))
}

/// Runs `check` within `budget` (`MonitorCheckBudget.run`); with none, as it is.
pub(crate) async fn run<F: Future>(budget: Option<Duration>, check: F) -> F::Output {
    let Some(budget) = budget else {
        return check.await;
    };
    let now = Instant::now();
    let deadline = now + budget;
    let state = State {
        budget,
        deadline,
        step_deadline: deadline,
        attempts_deadline: deadline,
        attempt_started_at: now,
    };
    BUDGET.scope(Cell::new(state), check).await
}

/// `f` with the budget of the check running, if one is.
fn with_state<R>(f: impl FnOnce(&Cell<State>) -> R) -> Option<R> {
    BUDGET.try_with(f).ok()
}

/// `elapsed` in whole milliseconds, rounded down, as the TS budget counts.
fn whole_ms(elapsed: Duration) -> Duration {
    Duration::from_millis(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
}

/// Starts a step of a check of `step_count` steps (`MonitorCheckBudget.startStep`): it has
/// what is left of the check's budget, and at least its share of it, some kept for the
/// traceroute a failed network check is followed by when `keep_time_for_path_trace`.
pub(crate) fn start_step(step_count: usize, keep_time_for_path_trace: bool) {
    with_state(|cell| {
        let mut state = cell.get();
        let now = Instant::now();
        let share = state.budget.div_f64(step_count.max(1) as f64);
        let step_deadline = if step_count > 1 {
            state.deadline.max(now + share)
        } else {
            state.deadline
        };
        let kept = if keep_time_for_path_trace {
            PATH_TRACE_TIMEOUT.min(whole_ms(share.mul_f64(PATH_TRACE_SHARE_OF_STEP)))
        } else {
            Duration::ZERO
        };
        state.step_deadline = step_deadline;
        state.attempts_deadline = step_deadline.checked_sub(kept).unwrap_or(step_deadline);
        state.attempt_started_at = now;
        cell.set(state);
    });
}

/// The time an attempt starting now may take (`MonitorCheckBudget.capAttemptTimeoutInMs`):
/// `timeout`, or what is left for the step's attempts, less `reserve`, when that is less, but
/// never under a second.
pub(crate) fn cap_attempt_timeout(timeout: Duration, reserve: Duration) -> Duration {
    with_state(|cell| {
        let mut state = cell.get();
        let now = Instant::now();
        state.attempt_started_at = now;
        cell.set(state);
        let left = whole_ms(
            state
                .attempts_deadline
                .saturating_duration_since(now)
                .saturating_sub(reserve),
        );
        timeout.min(left.max(MIN_ATTEMPT_TIMEOUT))
    })
    .unwrap_or(timeout)
}

/// What is left of the step's time for its attempts, as it is (`MonitorCheckBudget.timeLeftInMs`):
/// `Some(Duration::ZERO)` once it is up, never raised to [`MIN_ATTEMPT_TIMEOUT`] as
/// [`cap_to_time_left`] raises it for a wait the attempt needs. A wait that may be skipped
/// decides on this - an SSL check's post-quantum probe, which is not started with less than it
/// needs (#13482) - and is bounded by it. `None` outside a check, where there is no limit.
/// Like [`cap_to_time_left`], it starts no attempt.
pub(crate) fn time_left() -> Option<Duration> {
    with_state(|cell| {
        whole_ms(
            cell.get()
                .attempts_deadline
                .saturating_duration_since(Instant::now()),
        )
    })
}

/// A wait within an attempt that has started (`MonitorCheckBudget.capToTimeLeftInMs`), such as
/// an SSL check's second handshake or its revocation lookup: `timeout`, or what is left for the
/// step's attempts when that is less, but never under a second. Unlike [`cap_attempt_timeout`]
/// it starts no attempt: a retry still weighs the whole attempt.
pub(crate) fn cap_to_time_left(timeout: Duration) -> Duration {
    time_left()
        .map(|left| timeout.min(left.max(MIN_ATTEMPT_TIMEOUT)))
        .unwrap_or(timeout)
}

/// Whether there is time for a retry (`MonitorCheckBudget.hasTimeForRetry`): what is left after
/// the pause holds another attempt as long as the last one, and at least a second.
pub(crate) fn has_time_for_retry() -> bool {
    with_state(|cell| {
        let mut state = cell.get();
        let now = Instant::now();
        let last_attempt = now.saturating_duration_since(state.attempt_started_at);
        let has_time = state
            .attempts_deadline
            .checked_duration_since(now + RETRY_PAUSE)
            .is_some_and(|left| left >= last_attempt.max(MIN_ATTEMPT_TIMEOUT));
        if has_time {
            state.attempt_started_at = now + RETRY_PAUSE;
            cell.set(state);
        }
        has_time
    })
    .unwrap_or(true)
}

/// The time a traceroute after the step's failed check may take
/// (`MonitorCheckBudget.getPathTraceTimeoutInMs`): its usual 20 seconds, or what is left of
/// the step's time; `None` when too little is left to start one.
pub(crate) fn path_trace_timeout() -> Option<Duration> {
    with_state(|cell| {
        let left = whole_ms(
            cell.get()
                .step_deadline
                .saturating_duration_since(Instant::now()),
        );
        (left >= MIN_PATH_TRACE_TIMEOUT).then(|| left.min(PATH_TRACE_TIMEOUT))
    })
    .unwrap_or(Some(PATH_TRACE_TIMEOUT))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SECOND: Duration = Duration::from_secs(1);

    #[tokio::test(start_paused = true)]
    async fn a_check_that_takes_too_long_says_how_long_it_had() {
        let limit = CheckLimit::starting_now(Duration::from_secs(900));
        assert_eq!(limit.wait_for(async { 7 }).await, Some(7));
        assert_eq!(limit.left(), Duration::from_secs(900));
        // A step that says so itself, just at the limit, is heard.
        let step = async { limit.wait_for(std::future::pending::<u8>()).await };
        assert_eq!(limit.wait_for_step(step).await, Some(None));
        assert_eq!(limit.left(), Duration::ZERO);
        assert_eq!(
            limit.wait_for_step(std::future::pending::<u8>()).await,
            None
        );
        for (seconds, had) in [
            (900, "15 minutes"),
            (60, "1 minute"),
            (90, "90 seconds"),
            (1, "1 second"),
        ] {
            assert_eq!(
                CheckLimit::starting_now(Duration::from_secs(seconds)).exceeded(),
                format!("The check did not end within {had}, the time that the probe gives it."),
            );
        }
        assert_eq!(
            CheckLimit::of_a_test(Duration::from_secs(120)).exceeded(),
            "The test did not end within 2 minutes, the time that the probe gives it."
        );
    }

    #[test]
    fn a_check_has_90_percent_of_its_interval() -> TestResult {
        let now = DateTime::parse_from_rfc3339("2026-01-15T10:07:30Z")?.with_timezone(&Utc);
        let max = Duration::from_secs(900);
        let budget = |interval: Option<&str>, max: Duration| budget_for(interval, max, now);
        assert_eq!(
            budget(Some("* * * * *"), max),
            Some(Duration::from_secs(54))
        );
        assert_eq!(
            budget(Some("*/5 * * * *"), max),
            Some(Duration::from_secs(270))
        );
        // At most the probe's check deadline, at least a second.
        assert_eq!(budget(Some("0 * * * *"), max), Some(max));
        assert_eq!(
            budget(Some("* * * * *"), Duration::from_millis(10)),
            Some(SECOND)
        );
        assert_eq!(budget(Some("* * * * * *"), max), Some(SECOND));
        // A monitor that is not on a schedule has none.
        assert_eq!(budget(None, max), None);
        assert_eq!(budget(Some("whenever"), max), None);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn outside_a_check_nothing_is_capped() {
        assert_eq!(
            cap_attempt_timeout(Duration::from_secs(60), SECOND),
            Duration::from_secs(60)
        );
        assert!(has_time_for_retry());
        assert_eq!(path_trace_timeout(), Some(PATH_TRACE_TIMEOUT));
        start_step(3, true);
        assert!(run(None, async { has_time_for_retry() }).await);
    }

    #[tokio::test(start_paused = true)]
    async fn attempts_wait_no_longer_than_the_time_left() {
        run(Some(Duration::from_millis(5_500)), async {
            assert_eq!(
                cap_attempt_timeout(Duration::from_secs(2), Duration::ZERO),
                Duration::from_secs(2)
            );
            assert_eq!(
                cap_attempt_timeout(Duration::from_secs(60), Duration::from_millis(800)),
                Duration::from_millis(4_700)
            );
            tokio::time::sleep(Duration::from_millis(5_000)).await;
            // Never under a second, even when the time is up.
            assert_eq!(
                cap_attempt_timeout(Duration::from_secs(60), Duration::ZERO),
                SECOND
            );
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_retry_needs_time_for_its_pause_and_an_attempt_as_long_as_the_last() {
        run(Some(Duration::from_secs(10)), async {
            // A 3-second attempt leaves 7 seconds: a pause and another 3-second attempt fit.
            cap_attempt_timeout(Duration::from_secs(60), Duration::ZERO);
            tokio::time::sleep(Duration::from_secs(3)).await;
            assert!(has_time_for_retry());
            // The next attempt starts after the pause; 3 more seconds leave 3.
            tokio::time::sleep(Duration::from_secs(4)).await;
            assert!(!has_time_for_retry());
        })
        .await;
        run(Some(Duration::from_millis(2_500)), async {
            // An instant failure still needs a second after the pause.
            assert!(has_time_for_retry());
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(!has_time_for_retry());
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn steps_share_the_budget_and_keep_time_for_a_traceroute() {
        run(Some(Duration::from_secs(40)), async {
            // The first of two steps has what is left of the check's budget, a quarter of its
            // 20-second share kept for a traceroute.
            start_step(2, true);
            assert_eq!(
                cap_attempt_timeout(Duration::from_secs(60), Duration::ZERO),
                Duration::from_secs(35)
            );
            assert_eq!(path_trace_timeout(), Some(Duration::from_secs(20)));
            tokio::time::sleep(Duration::from_secs(39)).await;
            assert_eq!(path_trace_timeout(), None);
            // A step that starts past the check's deadline still has its share.
            tokio::time::sleep(Duration::from_secs(10)).await;
            start_step(2, false);
            assert_eq!(
                cap_attempt_timeout(Duration::from_secs(60), Duration::ZERO),
                Duration::from_secs(20)
            );
            // A single step ends with the check.
            start_step(1, true);
            assert_eq!(path_trace_timeout(), None);
        })
        .await;
        run(Some(Duration::from_secs(400)), async {
            start_step(1, true);
            assert_eq!(
                cap_attempt_timeout(Duration::from_secs(600), Duration::ZERO),
                Duration::from_secs(380)
            );
            assert_eq!(path_trace_timeout(), Some(PATH_TRACE_TIMEOUT));
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn time_left_reports_remaining_attempt_budget_without_the_one_second_floor() {
        // Outside a check, and in a check with no budget, there is no limit.
        assert_eq!(time_left(), None);
        assert_eq!(
            cap_to_time_left(Duration::from_secs(2)),
            Duration::from_secs(2)
        );
        run(None, async {
            assert_eq!(time_left(), None);
        })
        .await;

        // Inside a check, time_left falls below 1 s and reaches 0 past the deadline, while
        // cap_to_time_left still enforces the 1 s floor for required attempt waits.
        run(Some(Duration::from_secs(54)), async {
            assert_eq!(time_left(), Some(Duration::from_secs(54)));

            tokio::time::sleep(Duration::from_secs(20)).await;
            assert_eq!(time_left(), Some(Duration::from_secs(34)));
            assert_eq!(
                cap_to_time_left(Duration::from_secs(60)),
                Duration::from_secs(34)
            );

            tokio::time::sleep(Duration::from_millis(33_850)).await;
            assert_eq!(time_left(), Some(Duration::from_millis(150)));
            assert_eq!(cap_to_time_left(Duration::from_secs(60)), SECOND);

            // Past the deadline: 0, never negative, while cap_to_time_left keeps its 1 s floor.
            tokio::time::sleep(Duration::from_secs(5)).await;
            assert_eq!(time_left(), Some(Duration::ZERO));
            assert_eq!(cap_to_time_left(Duration::from_secs(60)), SECOND);
        })
        .await;

        // Stops before time reserved for a path trace, and honors a step share past deadline.
        run(Some(Duration::from_secs(40)), async {
            start_step(2, true);
            assert_eq!(time_left(), Some(Duration::from_secs(35)));
            tokio::time::sleep(Duration::from_secs(35)).await;
            assert_eq!(time_left(), Some(Duration::ZERO));

            tokio::time::sleep(Duration::from_secs(10)).await;
            start_step(2, false);
            assert_eq!(time_left(), Some(Duration::from_secs(20)));
        })
        .await;
    }
}
