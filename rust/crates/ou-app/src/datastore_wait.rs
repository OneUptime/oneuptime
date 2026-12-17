//! The server waits for its datastores as it starts, and says which one
//! (#14399, Node's `DatastoreWait.ts`).
//!
//! A server that exits because PostgreSQL, Valkey or ClickHouse is not up yet
//! is started again and again, and after a reboot the containers start in any
//! order. So each is waited for: a round every 5, 10, 20 and then 30 seconds,
//! one line each ([`waiting_line`]), until it answers. `npm run doctor` and
//! the Helm chart's diagnose.sh read that line, and say the same cause.
//!
//! What waiting cannot help ends the wait: a failure that cannot be placed,
//! after three more tries, and the time `DATASTORE_BOOT_WAIT_TIMEOUT_MS` gives,
//! where it is set.

use std::future::Future;
use std::time::Duration;

use ou_admin::datastore_failure::{waiting_line, with_hint};
pub use ou_admin::datastore_failure::{Datastore, DatastoreFailure, HintOptions};
use ou_config::EnvSource;
use tokio::time::Instant;

/// The pause after each failed round; the last repeats (`BOOT_RETRY_DELAYS_SECONDS`).
const RETRY_DELAYS: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(30),
];

/// A datastore whose container is still starting is a warning for this many
/// rounds, within this long; after that, and for a setting or a disk to look
/// at, the line is an error (`BOOT_TRANSIENT_WARN_ROUNDS`, `..._WINDOW_MS`).
const TRANSIENT_WARN_ROUNDS: usize = 3;
const TRANSIENT_WARN_WINDOW: Duration = Duration::from_secs(60);

/// A failure waiting cannot help is tried again this many times, this far
/// apart (`BOUNDED_RETRIES`, `BOUNDED_RETRY_DELAY_SECONDS`).
const BOUNDED_RETRIES: usize = 3;
const BOUNDED_RETRY_DELAY: Duration = Duration::from_secs(5);

/// The setting that ends the wait, all datastores told together.
pub const DATASTORE_BOOT_WAIT_TIMEOUT_ENV: &str = "DATASTORE_BOOT_WAIT_TIMEOUT_MS";

/// How long the server waits for its datastores as it starts.
#[derive(Debug, Clone, Copy)]
pub struct DatastoreWait {
    started: Instant,
    timeout: Option<Duration>,
}

/// Why the wait for a datastore ended without it, each with its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitEnded {
    /// Waiting cannot help.
    Failed(String),
    /// `DATASTORE_BOOT_WAIT_TIMEOUT_MS` ran out.
    TimedOut(String),
}

impl WaitEnded {
    /// Its message.
    pub fn into_message(self) -> String {
        match self {
            Self::Failed(message) | Self::TimedOut(message) => message,
        }
    }
}

impl DatastoreWait {
    /// A wait that starts now, for as long as the datastores take unless
    /// `env` sets a time.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            started: Instant::now(),
            timeout: read_timeout(env),
        }
    }

    /// Asks `attempt` until `datastore`, at `target`, answers. `waits` hears
    /// each round's cause, for `/status/ready`; `options` say which settings
    /// the lines name.
    pub async fn until_it_answers<F, Fut>(
        &self,
        datastore: Datastore,
        target: &str,
        options: HintOptions,
        attempt: F,
        waits: impl Fn(&str),
    ) -> Result<(), WaitEnded>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<(), DatastoreFailure>>,
    {
        let name = datastore.name();
        let started = Instant::now();
        // Rounds that failed in a way waiting can help, and rounds that did not.
        let mut waited_rounds = 0;
        let mut bounded_failures = 0;
        loop {
            let failure = match attempt().await {
                Ok(()) => {
                    if waited_rounds + bounded_failures > 0 {
                        tracing::info!(
                            "Connected to {name} at {target} after {}.",
                            describe_duration(started.elapsed())
                        );
                    }
                    return Ok(());
                }
                Err(failure) => failure,
            };
            let cause = failure.describe();
            let hint = with_hint(datastore, &failure, options);
            let retry = if failure.is_worth_waiting_for() {
                if self.is_over() {
                    return Err(WaitEnded::TimedOut(format!(
                        "Gave up waiting for {name} at {target} after {} ({DATASTORE_BOOT_WAIT_TIMEOUT_ENV}): {cause}.{hint}",
                        describe_duration(self.started.elapsed())
                    )));
                }
                let retry = RETRY_DELAYS[waited_rounds.min(RETRY_DELAYS.len() - 1)];
                waited_rounds += 1;
                // No later than the wait may last.
                self.time_left().map_or(retry, |left| retry.min(left))
            } else {
                bounded_failures += 1;
                if bounded_failures > BOUNDED_RETRIES {
                    return Err(WaitEnded::Failed(format!(
                        "Could not connect to {name} at {target}: {cause}.{hint}"
                    )));
                }
                BOUNDED_RETRY_DELAY
            };
            waits(&cause);
            // The line the doctor and diagnose.sh read.
            let line = waiting_line(datastore, target, &failure, retry, options);
            if failure.is_transient_at_startup()
                && waited_rounds <= TRANSIENT_WARN_ROUNDS
                && started.elapsed() < TRANSIENT_WARN_WINDOW
            {
                tracing::warn!("{line}");
            } else {
                tracing::error!("{line}");
            }
            tokio::time::sleep(retry).await;
        }
    }

    fn is_over(&self) -> bool {
        self.time_left().is_some_and(|left| left.is_zero())
    }

    fn time_left(&self) -> Option<Duration> {
        self.timeout
            .map(|timeout| timeout.saturating_sub(self.started.elapsed()))
    }
}

/// `DATASTORE_BOOT_WAIT_TIMEOUT_MS`, a whole number of milliseconds above 0;
/// `None` waits for as long as they take (`readBootTimeoutMs`).
fn read_timeout(env: &EnvSource) -> Option<Duration> {
    let mut warnings = Vec::new();
    let ms = env.parse_int(
        DATASTORE_BOOT_WAIT_TIMEOUT_ENV,
        0,
        Some(1),
        None,
        &mut warnings,
    );
    if !warnings.is_empty() {
        let raw = env
            .get_non_empty(DATASTORE_BOOT_WAIT_TIMEOUT_ENV)
            .unwrap_or_default();
        tracing::warn!(
            "{DATASTORE_BOOT_WAIT_TIMEOUT_ENV}=\"{}\" is not a number of milliseconds above 0: waiting for the datastores for as long as they take.",
            raw.trim()
        );
        return None;
    }
    u64::try_from(ms)
        .ok()
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
}

/// "45 s", "3 min 20 s".
fn describe_duration(duration: Duration) -> String {
    let seconds = (duration.as_secs_f64().round()) as u64;
    match (seconds / 60, seconds % 60) {
        (0, seconds) => format!("{seconds} s"),
        (minutes, 0) => format!("{minutes} min"),
        (minutes, seconds) => format!("{minutes} min {seconds} s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// The server's, with `DATASTORE_BOOT_WAIT_TIMEOUT_MS` set to `timeout`.
    fn wait(timeout: &str) -> DatastoreWait {
        DatastoreWait::from_env(&EnvSource::from_pairs([(
            DATASTORE_BOOT_WAIT_TIMEOUT_ENV,
            timeout,
        )]))
    }

    /// A datastore that answers once `failures` were said, in turn.
    async fn after(
        wait: &DatastoreWait,
        failures: &[&str],
    ) -> (Result<(), WaitEnded>, Vec<String>, Duration) {
        let asked = AtomicUsize::new(0);
        let causes = Mutex::new(Vec::new());
        let started = Instant::now();
        let ended = wait
            .until_it_answers(
                Datastore::Valkey,
                "valkey:6379",
                HintOptions::default(),
                || {
                    let failure = failures
                        .get(asked.fetch_add(1, Ordering::SeqCst))
                        .map(|said| DatastoreFailure::of_message(Datastore::Valkey, said));
                    async move { failure.map_or(Ok(()), Err) }
                },
                |cause| {
                    if let Ok(mut causes) = causes.lock() {
                        causes.push(cause.to_string());
                    }
                },
            )
            .await;
        let causes = causes.into_inner().unwrap_or_default();
        (ended, causes, started.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_datastore_is_waited_for_until_it_answers() {
        let refused = "Connection refused (os error 111)";
        let (ended, causes, took) = after(
            &wait(""),
            &[refused, refused, "WRONGPASS no", refused, refused],
        )
        .await;
        assert_eq!(ended, Ok(()));
        assert_eq!(causes.len(), 5);
        assert_eq!(causes[0], "connection refused (ECONNREFUSED)");
        assert_eq!(causes[2], "authentication failed (WRONGPASS)");
        // 5, 10, 20, 30 and 30 seconds.
        assert_eq!(took.as_secs(), 95);
    }

    #[tokio::test(start_paused = true)]
    async fn what_waiting_cannot_help_is_given_up_on_after_three_more_tries() {
        let (ended, causes, took) = after(&wait(""), &["the plan broke"; 4]).await;
        assert_eq!(
            ended.map_err(WaitEnded::into_message),
            Err(
                "Could not connect to Valkey at valkey:6379: unexpected error: the plan broke."
                    .to_string()
            )
        );
        assert_eq!(causes.len(), 3);
        assert_eq!(took.as_secs(), 15);
    }

    #[tokio::test(start_paused = true)]
    async fn the_wait_ends_at_the_time_its_setting_gives() {
        let refused = ["Connection refused (os error 111)"; 9];
        let (ended, _, took) = after(&wait("12000"), &refused).await;
        assert_eq!(
            ended,
            Err(WaitEnded::TimedOut(
                "Gave up waiting for Valkey at valkey:6379 after 12 s (DATASTORE_BOOT_WAIT_TIMEOUT_MS): connection refused (ECONNREFUSED). Check that Valkey is running, and VALKEY_HOST and VALKEY_PORT in config.env (Helm: externalValkey.host and externalValkey.port)."
                    .to_string()
            ))
        );
        assert_eq!(took.as_secs(), 12);
        // A setting that is no time waits for as long as it takes.
        for no_time in ["soon", "0", "-5", "1.5", ""] {
            assert!(wait(no_time).timeout.is_none(), "{no_time}");
        }
        assert_eq!(wait(" 250 ").timeout, Some(Duration::from_millis(250)));
    }

    #[test]
    fn a_duration_reads_as_people_say_it() {
        for (seconds, said) in [(45, "45 s"), (180, "3 min"), (200, "3 min 20 s")] {
            assert_eq!(describe_duration(Duration::from_secs(seconds)), said);
        }
    }
}
