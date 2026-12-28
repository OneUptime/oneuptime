//! One change at a time to who can sign in with single sign-on, among all the servers of an
//! installation (Node's `ProjectSsoProviderChanges.lockSignInChange`).
//!
//! A change is refused when it would leave a project that nobody can sign in to, judged by the
//! rules and the providers there are. Two changes judged at the same moment would each count on
//! what the other takes away. So a change holds back those that could contradict it until it is
//! saved: the changes to its projects, and to the server's own rules. The locks are PostgreSQL's,
//! which every server asks, and they go with a transaction: a change that is refused or fails
//! gives them back, and so does a server that stops.

use ou_db_pg::DbError;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::time::{timeout_at, Instant};
use uuid::Uuid;

/// Exact refusal of a change that waited too long for another one to the same project.
const PROVIDER_CHANGE_IN_PROGRESS_MESSAGE: &str =
    "Another change to this project's SSO providers is being saved. Try again in a moment.";

/// Exact refusal of a change that waited too long for another one to the server's own rules.
const SIGN_IN_CHANGE_IN_PROGRESS_MESSAGE: &str =
    "Another change to who can sign in with SSO is being saved. Try again in a moment.";

/// The same of a project that is being created, in its creator's words.
const PROJECT_CREATE_WAITS_FOR_SIGN_IN_CHANGE_MESSAGE: &str =
    "The server's SSO settings are being changed. Create the project again in a moment.";

/// How long a change waits for others to be saved.
const LONGEST_WAIT: Duration = Duration::from_secs(15);

/// The lock of the server's own rules: whether it requires single sign-on, its providers, and
/// the projects they sign people in to.
pub(crate) const SERVER_RULES: &str = "sso-rules:server";

/// Takes a lock that nobody else then has, until the transaction ends.
const ALONE: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

/// Takes it together with others that share it.
const SHARED: &str = "SELECT pg_advisory_xact_lock_shared(hashtextextended($1, 0))";

/// What a change may alter.
#[derive(Debug, Clone, Copy)]
pub(crate) enum SsoChange<'a> {
    /// The rules and the providers of these projects.
    Projects(&'a HashSet<Uuid>),
    /// The server's own.
    Server,
}

/// What every change to who can sign in with single sign-on takes before it is judged.
#[derive(Debug, Clone)]
pub(crate) struct SsoChangeLock {
    /// This server's own changes go one at a time: those that wait for other servers have one
    /// connection between them.
    here: Arc<Mutex<()>>,
    longest_wait: Duration,
}

impl Default for SsoChangeLock {
    fn default() -> Self {
        Self::waiting(LONGEST_WAIT)
    }
}

/// Holds other changes back until it is dropped.
#[must_use]
pub(crate) struct SsoChangeHeld {
    // Dropped first: this server's next change finds the locks on their way back.
    _transaction: Transaction<'static, Postgres>,
    _here: OwnedMutexGuard<()>,
}

impl SsoChangeLock {
    /// One whose changes wait for others for as long as `longest_wait`.
    fn waiting(longest_wait: Duration) -> Self {
        Self {
            here: Arc::default(),
            longest_wait,
        }
    }

    /// Waits until no other change that `change` could contradict is being saved, and holds such
    /// changes back until what it answers is dropped: once `change` is saved, or has failed.
    pub(crate) async fn hold(
        &self,
        pool: &PgPool,
        change: SsoChange<'_>,
    ) -> Result<SsoChangeHeld, DbError> {
        let give_up = Instant::now() + self.longest_wait;
        let here = timeout_at(give_up, Arc::clone(&self.here).lock_owned())
            .await
            .map_err(|_| DbError::BadData(SIGN_IN_CHANGE_IN_PROGRESS_MESSAGE.to_string()))?;
        let mut transaction = pool.begin().await.map_err(failed)?;
        let mut statement = ALONE;
        if let SsoChange::Projects(projects) = change {
            // In one order, so that no two changes wait for each other in a circle.
            for project in projects.iter().collect::<BTreeSet<_>>() {
                let rules = format!("sso-rules:project:{project}");
                let words = PROVIDER_CHANGE_IN_PROGRESS_MESSAGE;
                take(&mut transaction, ALONE, &rules, give_up, words).await?;
            }
            statement = SHARED;
        }
        let words = SIGN_IN_CHANGE_IN_PROGRESS_MESSAGE;
        take(&mut transaction, statement, SERVER_RULES, give_up, words).await?;
        Ok(SsoChangeHeld {
            _transaction: transaction,
            _here: here,
        })
    }

    /// Waits until no change to the server's own rules is being saved, and holds such changes
    /// back until the transaction `connection` is in ends: the one a new project is written in.
    pub(crate) async fn hold_for_new_project(
        &self,
        connection: &mut PgConnection,
    ) -> Result<(), DbError> {
        let give_up = Instant::now() + self.longest_wait;
        let words = PROJECT_CREATE_WAITS_FOR_SIGN_IN_CHANGE_MESSAGE;
        take(connection, SHARED, SERVER_RULES, give_up, words).await
    }
}

/// Takes the lock of `rules` with `statement`, in the transaction `connection` is in. A change
/// that does not have it by `give_up` is refused in `words`.
async fn take(
    connection: &mut PgConnection,
    statement: &'static str,
    rules: &str,
    give_up: Instant,
    words: &str,
) -> Result<(), DbError> {
    // Told to wait for no time at all, PostgreSQL would wait for ever.
    let left = give_up
        .saturating_duration_since(Instant::now())
        .as_millis()
        .max(1);
    sqlx::query("SELECT set_config('lock_timeout', $1, true)")
        .bind(left.to_string())
        .execute(&mut *connection)
        .await
        .map_err(failed)?;
    match sqlx::query(statement).bind(rules).execute(connection).await {
        Ok(_) => Ok(()),
        Err(error) if has_waited_too_long(&error) => Err(DbError::BadData(words.to_string())),
        Err(error) => Err(failed(error)),
    }
}

/// Whether PostgreSQL ended the wait: at the lock's limit, or at a limit for every statement that
/// an operator set lower.
fn has_waited_too_long(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|code| matches!(code.as_ref(), "55P03" | "57014"))
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("Failed locking the SSO rules: {error}"))
}

#[cfg(test)]
mod tests;
