//! What OneUptime Health's fixes need from the rest of the server
//! (`App/API/AdminHealthActions.ts`): the check that the master admin's own
//! session confirmed it's theirs before a fix runs
//! (`MasterAdminAuthorization.assertSessionConfirmed`), the server's test
//! email (`ServerTestSendService.sendEmail`), and the pending migrations, run
//! as a start of this server runs them. The app hands each in
//! ([`crate::AdminState::with_session_confirmation`],
//! [`crate::AdminState::with_test_email`],
//! [`crate::AdminState::with_migrations_runner`]): a fix whose part the app
//! did not hand in is refused, saying why, and never said done.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ou_wire::ExceptionCode;
use serde_json::{Map, Value};

/// Why a fix waits for the master admin to confirm it's them, as the refusal
/// is answered: the exception's code and sentence, and the fields beside it
/// (`refusalCode`, `reauthenticationPurpose`) the Admin Dashboard reads to
/// ask them and send the request again.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRefusal {
    /// The exception the refusal is answered as.
    pub code: ExceptionCode,
    /// What the master admin is told.
    pub message: String,
    /// The fields sent beside the message.
    pub details: Map<String, Value>,
}

/// Whether the session a master admin's request comes from confirmed it's
/// theirs in the last minutes (`MasterAdminAuthorization.
/// assertSessionConfirmed`): whoever held their session - a laptop left
/// unlocked, a stolen cookie - could otherwise turn settings on, run
/// migrations or adopt the server's key.
#[async_trait]
pub trait SessionConfirmation: Send + Sync {
    /// `Ok` when the session `session_id` of the user `user_id` confirmed
    /// it's theirs lately; the refusal otherwise, and when the request has no
    /// session (the master API key), or whether it did cannot be read.
    async fn assert_confirmed(
        &self,
        user_id: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<(), SessionRefusal>;
}

/// The refusal when this server cannot ask whether the session confirmed
/// it's theirs: never a fix run unasked.
pub const SESSION_CONFIRMATION_UNAVAILABLE: &str =
    "We could not confirm it's you right now. Try again in a minute.";

/// The server's test email (`ServerTestSendService.sendEmail`), as Settings >
/// Emails sends it.
#[async_trait]
pub trait ServerTestEmail: Send + Sync {
    /// Sends the test email to `to` through the server's email settings, and
    /// says how it went: `ServerTestSendAnswer` (`channel`, `result` -
    /// `accepted`, `refused` or `not-set-up` - `to`, `sentThrough` and
    /// `message`). Else says why it could not be tried.
    async fn send_test_email(&self, to: &str) -> Result<Value, String>;
}

/// What a run of the pending migrations says once it ends: its report, or
/// why it stopped.
pub type MigrationsRunFuture = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;

/// Runs the pending migrations as a start of this server runs them (`oneuptime
/// migrate`, under the locks every server takes for them): handed in by the
/// app only where it applies the migrations as it starts
/// (`RUN_DATABASE_MIGRATIONS_ON_BOOT`).
#[derive(Clone)]
pub struct MigrationsRunner(Arc<dyn Fn() -> MigrationsRunFuture + Send + Sync>);

impl MigrationsRunner {
    /// The runner `run` starts a run with.
    pub fn new(run: impl Fn() -> MigrationsRunFuture + Send + Sync + 'static) -> Self {
        Self(Arc::new(run))
    }

    /// A run of the pending migrations, started once awaited.
    pub fn run(&self) -> MigrationsRunFuture {
        (self.0)()
    }
}

impl std::fmt::Debug for MigrationsRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MigrationsRunner")
    }
}

/// The run of the pending migrations a press started on this server, while
/// it runs (`migrationRun`): one at a time.
#[derive(Debug, Clone, Default)]
pub struct MigrationRun {
    is_running: Arc<AtomicBool>,
}

impl MigrationRun {
    /// Whether a run a press started still runs here.
    pub fn is_running(&self) -> bool {
        self.is_running.load(Ordering::SeqCst)
    }

    /// Starts `runner` in the background, unless a run already runs: `false`
    /// then, and nothing is started. A run that stops is said in the
    /// server's log; the Migrations page says which migration, and why.
    pub fn start(&self, runner: &MigrationsRunner) -> bool {
        if self
            .is_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        let run = runner.run();
        let is_running = Arc::clone(&self.is_running);
        ou_runtime::requests::spawn(async move {
            match run.await {
                Ok(_) => tracing::info!(
                    "The pending migrations a master admin ran from OneUptime Health finished."
                ),
                Err(err) => {
                    tracing::error!(
                        "The pending migrations a master admin ran from OneUptime Health stopped: the Migrations page says which, and why."
                    );
                    tracing::error!("{err}");
                }
            }
            is_running.store(false, Ordering::SeqCst);
        });
        true
    }
}
