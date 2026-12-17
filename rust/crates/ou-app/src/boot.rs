//! The boot: what must finish before the app's routes open.
//!
//! Node's App listens early (BootStatus), applies the schema migrations as
//! it connects to PostgreSQL, and only then opens its StartupGate; until
//! then every route but the status probes answers 503. A [`BootStep`] that
//! fails is tried again, longer apart each time, as Node's DatastoreWait
//! tries again while the App starts.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::{middleware, Router};
use ou_config::EnvSource;
use ou_runtime::{startup_gate_middleware, GateState, RuntimeState};

/// What a boot step's run finishes with: what it did, or why it failed.
pub type BootFuture = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;

/// One thing the boot must finish, such as applying the schema migrations.
pub struct BootStep {
    name: String,
    run: Box<dyn Fn() -> BootFuture + Send + Sync>,
}

impl BootStep {
    /// A step called `name` (what `/status/ready` says it waits for), run by
    /// `run` until it succeeds.
    pub fn new<F, Fut>(name: impl Into<String>, run: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<String, String>> + Send + 'static,
    {
        Self {
            name: name.into(),
            run: Box::new(move || Box::pin(run())),
        }
    }

    /// What `/status/ready` says the boot waits for while this step runs.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The same step, giving up once `deadline` has passed: a run that
    /// fails after it hands why to `give_up`, which ends the process, as
    /// Node's boot gave up waiting for its datastores after
    /// `DATASTORE_BOOT_WAIT_TIMEOUT_MS`.
    pub fn giving_up_at(self, deadline: BootDeadline, give_up: GiveUp) -> Self {
        let name = self.name.clone();
        let run = self.run;
        Self {
            name: self.name,
            run: Box::new(move || {
                let attempt = run();
                let name = name.clone();
                let give_up = Arc::clone(&give_up);
                Box::pin(async move {
                    let result = attempt.await;
                    if let Err(error) = &result {
                        if let Some(why) = deadline.gave_up_on(&name, error) {
                            tracing::error!("{why}");
                            give_up(why);
                        }
                    }
                    result
                })
            }),
        }
    }
}

/// What ends the process once the boot gave up, with why.
pub type GiveUp = Arc<dyn Fn(String) + Send + Sync>;

/// When the boot stops waiting for what keeps failing
/// (`DATASTORE_BOOT_WAIT_TIMEOUT_MS`, Node's `DatastoreWait`): unset, never.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootDeadline {
    started: tokio::time::Instant,
    timeout: Duration,
}

impl BootDeadline {
    /// The boot's deadline, counted from now: `DATASTORE_BOOT_WAIT_TIMEOUT_MS`,
    /// a whole number of milliseconds above 0, or none when it is unset or
    /// no such number, with Node's warning.
    pub fn from_env(env: &EnvSource) -> Option<Self> {
        let mut warnings = Vec::new();
        let ms = env.parse_int(
            "DATASTORE_BOOT_WAIT_TIMEOUT_MS",
            0,
            Some(1),
            None,
            &mut warnings,
        );
        for warning in &warnings {
            tracing::warn!(
                key = %warning.key,
                "{} The server waits for its datastores for as long as they take.",
                warning.message
            );
        }
        u64::try_from(ms)
            .ok()
            .filter(|ms| *ms > 0)
            .map(|ms| Self::after(Duration::from_millis(ms)))
    }

    /// A deadline `timeout` from now.
    pub fn after(timeout: Duration) -> Self {
        Self {
            started: tokio::time::Instant::now(),
            timeout,
        }
    }

    /// Why the boot gives up on `what`, which failed with `cause`, once the
    /// deadline has passed; `None` while it has not.
    pub fn gave_up_on(&self, what: &str, cause: &str) -> Option<String> {
        let waited = self.started.elapsed();
        (waited >= self.timeout).then(|| {
            format!(
                "Gave up waiting for {what} after {} s (DATASTORE_BOOT_WAIT_TIMEOUT_MS): {cause}",
                waited.as_secs()
            )
        })
    }
}

impl fmt::Debug for BootStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BootStep")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// How a failed boot step is tried again: first after `first_retry`, then
/// twice as long each time, never longer apart than `longest_retry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootPolicy {
    /// The wait before the first retry.
    pub first_retry: Duration,
    /// The longest wait between two tries.
    pub longest_retry: Duration,
}

impl Default for BootPolicy {
    fn default() -> Self {
        Self {
            first_retry: Duration::from_secs(2),
            longest_retry: Duration::from_secs(30),
        }
    }
}

/// The boot's progress: a gate that opens once every step has finished.
#[derive(Debug, Clone)]
pub struct Boot {
    state: RuntimeState,
}

impl Boot {
    /// What the boot still waits for, or `None` once it has finished.
    pub fn waiting_for(&self) -> Option<String> {
        match self.state.gate().state() {
            GateState::Starting { waiting_for } => Some(waiting_for),
            GateState::Open | GateState::ShuttingDown => None,
        }
    }

    /// `router` behind the boot: until it finishes its routes answer 503
    /// with `Retry-After`, as the runtime's own startup gate does.
    pub fn guard(&self, router: Router) -> Router {
        router.layer(middleware::from_fn_with_state(
            self.state.clone(),
            startup_gate_middleware,
        ))
    }
}

/// Starts running `steps` in order, each until it succeeds; the returned
/// [`Boot`] opens once they all have. With no steps it is open at once.
pub fn start(steps: Vec<BootStep>, policy: BootPolicy, product_name: String) -> Boot {
    let state = RuntimeState::new("boot", product_name, "", "");
    let boot = Boot { state };
    let Some(first) = steps.first() else {
        boot.state.gate().open();
        return boot;
    };
    // What `/status/ready` says it waits for from the start, not once the
    // task below has started.
    boot.state.gate().set_waiting_for(first.name.clone());
    tokio::spawn(run(steps, policy, boot.clone()));
    boot
}

async fn run(steps: Vec<BootStep>, policy: BootPolicy, boot: Boot) {
    let gate = boot.state.gate();
    for step in steps {
        gate.set_waiting_for(step.name.clone());
        let mut wait = policy.first_retry;
        loop {
            match (step.run)().await {
                Ok(report) => {
                    tracing::info!(step = %step.name, %report, "boot step finished");
                    break;
                }
                Err(error) => {
                    failed(&step.name, &error, wait);
                    tokio::time::sleep(wait).await;
                    wait = wait.saturating_mul(2).min(policy.longest_retry);
                }
            }
        }
    }
    gate.open();
    tracing::info!("boot finished: the app's routes are open");
}

/// Says a step failed, and how soon it is tried again.
fn failed(step: &str, error: &str, retry: Duration) {
    let retry_in_ms = u64::try_from(retry.as_millis()).unwrap_or(u64::MAX);
    tracing::error!(step = %step, %error, retry_in_ms, "boot step failed; it is tried again");
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    use parking_lot::Mutex;

    #[tokio::test]
    async fn a_step_that_still_fails_after_the_deadline_gives_the_boot_up() {
        let given_up: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let told = Arc::clone(&given_up);
        let give_up: GiveUp = Arc::new(move |why| told.lock().push(why));
        let failing = || {
            BootStep::new("PostgreSQL", || async {
                Err("connection refused".to_string())
            })
        };

        // Before the deadline a failure is only tried again.
        let patient = failing().giving_up_at(
            BootDeadline::after(Duration::from_secs(60)),
            Arc::clone(&give_up),
        );
        assert_eq!((patient.run)().await, Err("connection refused".to_string()));
        assert!(given_up.lock().is_empty());

        // After it, the boot gives up, saying on what and why.
        let impatient = failing().giving_up_at(BootDeadline::after(Duration::ZERO), give_up);
        assert_eq!(impatient.name(), "PostgreSQL");
        assert!((impatient.run)().await.is_err());
        let said = given_up.lock().clone();
        assert_eq!(said.len(), 1);
        assert!(said[0].starts_with("Gave up waiting for PostgreSQL after 0 s (DATASTORE_BOOT_WAIT_TIMEOUT_MS): connection refused"), "{said:?}");
    }

    #[test]
    fn datastore_boot_wait_timeout_ms_sets_the_deadline() {
        let read = |raw: &str| {
            BootDeadline::from_env(&EnvSource::from_pairs([(
                "DATASTORE_BOOT_WAIT_TIMEOUT_MS",
                raw,
            )]))
        };
        assert_eq!(BootDeadline::from_env(&EnvSource::new()), None);
        assert!(read("120000").is_some_and(|d| d.timeout == Duration::from_secs(120)));
        // 0 or no number: no deadline, as Node waited as long as it took.
        assert_eq!(read("0"), None);
        assert_eq!(read("2m"), None);
    }
}
