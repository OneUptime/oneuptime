//! The boot: what must finish before the app's routes open.
//!
//! Node's App listens early (BootStatus), applies the schema migrations as
//! it connects to PostgreSQL, and only then opens its StartupGate; until
//! then every route but the status probes answers 503. A [`BootStep`] that
//! fails is tried again, longer apart each time, as Node's DatastoreWait
//! tries again while the App starts.

use ou_runtime::faults::essential;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use axum::{middleware, Router};
use ou_runtime::{startup_gate_middleware, GateState, RuntimeState};

/// What a boot step's run finishes with: what it did, or why it failed.
pub type BootFuture = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;

/// What a running boot step says it waits for, which `/status/ready` answers.
#[derive(Debug, Clone)]
pub struct BootProgress(RuntimeState);

impl BootProgress {
    /// The step waits for `what` now.
    pub fn waits_for(&self, what: impl Into<String>) {
        self.0.gate().set_waiting_for(what);
    }
}

/// One thing the boot must finish, such as applying the schema migrations.
pub struct BootStep {
    name: String,
    run: Box<dyn Fn(BootProgress) -> BootFuture + Send + Sync>,
}

impl BootStep {
    /// A step called `name` (what `/status/ready` says it waits for), run by
    /// `run` until it succeeds.
    pub fn new<F, Fut>(name: impl Into<String>, run: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<String, String>> + Send + 'static,
    {
        Self::saying(name, move |_| run())
    }

    /// [`Self::new`], for a step that says what it waits for as it runs.
    pub fn saying<F, Fut>(name: impl Into<String>, run: F) -> Self
    where
        F: Fn(BootProgress) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<String, String>> + Send + 'static,
    {
        Self {
            name: name.into(),
            run: Box::new(move |progress| Box::pin(run(progress))),
        }
    }

    /// What `/status/ready` says the boot waits for while this step runs.
    pub fn name(&self) -> &str {
        &self.name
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
    tokio::spawn(essential(
        "The server's start",
        run(steps, policy, boot.clone()),
    ));
    boot
}

async fn run(steps: Vec<BootStep>, policy: BootPolicy, boot: Boot) {
    let gate = boot.state.gate();
    for step in steps {
        gate.set_waiting_for(step.name.clone());
        let mut wait = policy.first_retry;
        loop {
            match (step.run)(BootProgress(boot.state.clone())).await {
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
