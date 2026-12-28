//! Brings a database's schema to this release's: the Node release's
//! baseline (`baseline`), then this release's own migrations after it.
//!
//! A run holds the schema migration advisory lock the Node release holds for
//! the same work, so a Node migrate job and a Rust one take turns. This
//! release's own migrations are recorded in `ou_schema_migrations`;
//! `migrations` keeps naming only the TypeORM migrations, as the Node
//! release reads it.

use crate::baseline::{
    apply_baseline, decide, inspect_database, Baseline, BaselineStep, DatabaseState,
    DEFAULT_CHUNK_STATEMENTS,
};
use crate::migration_lock::{acquire_advisory_lock, release_advisory_lock, AdvisoryLockPolicy};
use crate::migration_lock_wait::LockWaits;
use crate::migration_progress::{
    MigrationProgress, MIGRATION_HEARTBEAT_INTERVAL, SCHEMA_MIGRATION,
};
use crate::sql_script::split_statements;
use crate::{baseline::preview, validate_online_ddl, PgError, SCHEMA_MIGRATION_ADVISORY_LOCK_ID};
use serde::{Deserialize, Serialize};
use sqlx::{Connection, Executor, PgConnection, PgPool};
use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

/// A migration of this release, applied after the baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlMigration {
    /// Millisecond timestamp; migrations run in the order given, which must follow it.
    pub timestamp: i64,
    /// Unique name, recorded in `ou_schema_migrations`.
    pub name: String,
    /// The statements to run.
    pub sql: String,
    /// Runs each statement on its own, outside a transaction, as
    /// `CREATE INDEX CONCURRENTLY` must; each statement must then be safe to
    /// run again (`IF NOT EXISTS`), as one that fails part way is run again.
    pub non_transactional: bool,
}

/// How a run applies the baseline and waits for its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrationOptions {
    /// Baseline statements per transaction.
    pub chunk_statements: usize,
    /// How long to wait for another process that holds the lock.
    pub lock_policy: AdvisoryLockPolicy,
    /// How long a migration's statement waits for a table's lock, and how
    /// long a migration that ran out of it is tried again.
    pub statement_lock: StatementLockPolicy,
    /// How often a migration that runs long says that it still runs.
    pub heartbeat: Duration,
}

impl Default for MigrationOptions {
    fn default() -> Self {
        Self {
            chunk_statements: DEFAULT_CHUNK_STATEMENTS,
            lock_policy: AdvisoryLockPolicy::migrations(),
            statement_lock: StatementLockPolicy::default(),
            heartbeat: MIGRATION_HEARTBEAT_INTERVAL,
        }
    }
}

/// How the statements of a migration wait for the locks of the tables they
/// change, as the Node release's `SchemaMigrationRunner` held them (#14400).
///
/// DDL waits in a table's lock queue behind a long transaction, and every
/// query that comes after it waits behind the DDL. With `lock_timeout` set
/// (`DATABASE_MIGRATION_LOCK_TIMEOUT_MS`), each statement of a migration run
/// in a transaction waits that long at most; a migration that runs out, or
/// loses a deadlock, rolls back and is tried again, first after
/// `first_retry` and twice as long each time after, never longer apart than
/// `longest_retry`, for `retry_for` at most
/// (`DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS`); then the run fails. A
/// migration run outside a transaction (`CREATE INDEX CONCURRENTLY`) keeps
/// waiting as long as it takes: one cut short leaves an invalid index that
/// `IF NOT EXISTS` would keep. By default nothing is cut short, as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatementLockPolicy {
    /// The longest a statement waits for a lock; none waits as long as it takes.
    pub lock_timeout: Option<Duration>,
    /// How long one migration keeps being tried again; zero never tries again.
    pub retry_for: Duration,
    /// The wait before the first retry.
    pub first_retry: Duration,
    /// The longest wait between two tries.
    pub longest_retry: Duration,
}

impl Default for StatementLockPolicy {
    fn default() -> Self {
        Self {
            lock_timeout: None,
            retry_for: Duration::ZERO,
            first_retry: Duration::from_secs(1),
            longest_retry: Duration::from_secs(30),
        }
    }
}

impl StatementLockPolicy {
    /// The wait before trying a migration again after its `attempts`th try
    /// ran out of its lock wait, `started` ago; none once `retry_for` is up.
    fn next_retry(&self, started: Instant, attempts: u32) -> Option<Duration> {
        let doublings = attempts.saturating_sub(1).min(16);
        let wait = self
            .first_retry
            .saturating_mul(1 << doublings)
            .min(self.longest_retry);
        (!self.retry_for.is_zero() && started.elapsed() + wait <= self.retry_for).then_some(wait)
    }

    /// `error`, which ended the last of `attempts` tries `started` ago, saying
    /// the migration could not get its locks, and who had them (`holder`).
    fn gave_up(
        &self,
        error: PgError,
        attempts: u32,
        started: Instant,
        holder: Option<String>,
    ) -> PgError {
        let PgError::MigrationStatement {
            migration,
            statement,
            reason,
        } = error
        else {
            return error;
        };
        let waited = started.elapsed().as_secs();
        let each = self.lock_timeout.map_or(0, |timeout| {
            u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)
        });
        let held = match holder {
            Some(holder) => format!("A lock it needs was held by {holder}"),
            None => "Another transaction held a lock it needs".to_string(),
        };
        PgError::MigrationStatement {
            migration,
            statement,
            reason: format!(
                "{reason}. {held}: tried {attempts} time(s) over {waited} s, each waiting at most {each} ms for a lock before rolling back (DATABASE_MIGRATION_LOCK_TIMEOUT_MS, DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS)"
            ),
        }
    }
}

/// Why one try of a migration failed, and whether a later try may get past
/// it: a lock wait that ran out (`55P03`) or a lost deadlock (`40P01`), or a
/// concurrent unique-index build collision (`23505`).
#[derive(Debug)]
pub(crate) struct MigrationAttemptError {
    pub(crate) error: PgError,
    pub(crate) is_lock_contention: bool,
    pub(crate) is_unique_violation: bool,
}

impl MigrationAttemptError {
    /// `err`, which a statement of `migration` met.
    pub(crate) fn of_statement(migration: &str, statement: &str, err: sqlx::Error) -> Self {
        let is_lock_contention = is_lock_contention(&err);
        let is_unique_violation = is_unique_violation(&err);
        Self {
            error: PgError::MigrationStatement {
                migration: migration.to_string(),
                statement: preview(statement).to_string(),
                reason: err.to_string(),
            },
            is_lock_contention,
            is_unique_violation,
        }
    }
}

impl From<sqlx::Error> for MigrationAttemptError {
    fn from(err: sqlx::Error) -> Self {
        Self {
            is_lock_contention: is_lock_contention(&err),
            is_unique_violation: is_unique_violation(&err),
            error: PgError::Sqlx(err),
        }
    }
}

/// Whether `err` is one a later try may get past (Node's `LOCK_CONTENTION_ERROR_CODES`).
fn is_lock_contention(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|err| err.code())
        .is_some_and(|code| code == "55P03" || code == "40P01")
}

/// Whether `err` is PostgreSQL SQLSTATE `23505` (`unique_violation`).
fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|err| err.code())
        .is_some_and(|code| code == "23505")
}

/// The tries of one migration, against `policy`: whether a failed one is
/// tried again, after how long, and what the run says when it gives up.
#[derive(Debug)]
pub(crate) struct LockRetries {
    policy: StatementLockPolicy,
    started: Instant,
    attempts: u32,
}

impl LockRetries {
    /// The tries of a migration starting now.
    pub(crate) fn new(policy: StatementLockPolicy) -> Self {
        Self {
            policy,
            started: Instant::now(),
            attempts: 0,
        }
    }

    /// After a try of `name` failed with `failed`: waits and answers `Ok`
    /// when it is to be tried again, else the error that ends the run. What
    /// `waits` saw says who held the lock.
    pub(crate) async fn after_failure(
        &mut self,
        name: &str,
        failed: MigrationAttemptError,
        waits: &LockWaits,
    ) -> Result<(), PgError> {
        self.attempts = self.attempts.saturating_add(1);
        if !failed.is_lock_contention {
            return Err(failed.error);
        }
        let holder = waits.rolled_back(self.attempts, self.policy.retry_for);
        let Some(wait) = self.policy.next_retry(self.started, self.attempts) else {
            return Err(self
                .policy
                .gave_up(failed.error, self.attempts, self.started, holder));
        };
        let held = match holder {
            Some(holder) => format!("A lock it needs is held by {holder}"),
            None => "Another transaction holds a lock it needs".to_string(),
        };
        let retry_in_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
        tracing::warn!(
            operator_notice = true,
            migration = %name,
            attempt = self.attempts + 1,
            retry_in_ms,
            "Schema migration {name} rolled back: {}. {held}; it is tried again in {retry_in_ms} ms. App queries on the table are not held up meanwhile.",
            failed.error
        );
        tokio::time::sleep(wait).await;
        waits.tried_again();
        Ok(())
    }
}

/// What a run did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaMigrationReport {
    /// This run applied the baseline: to an empty database, or the rest of
    /// it after a run that stopped part way.
    pub baseline_applied: bool,
    /// The statement it started at: 0, or where the earlier run stopped.
    pub baseline_resumed_from_statement: usize,
    /// The database held the baseline already: the Node release, or an
    /// earlier run, migrated it.
    pub existing_database: bool,
    /// TypeORM migrations the database has and this release does not know:
    /// a newer release migrated it.
    pub newer_typeorm_migrations: Vec<String>,
    /// This release's migrations applied by this run.
    pub applied: Vec<String>,
    /// How long it waited for another process to finish (milliseconds).
    pub lock_wait_ms: u64,
}

/// What a run would do, found without changing anything or taking the lock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaMigrationPlan {
    /// What it would do with the baseline.
    pub baseline: BaselineStep,
    /// This release's migrations it would apply.
    pub pending: Vec<String>,
}

/// A future that can move between threads, as `tokio::spawn` asks. The
/// runners hand theirs over boxed and `Send`, so this crate's build checks
/// that they are: a statement run in a way the compiler cannot prove `Send`
/// (as `sqlx::raw_sql` is, awaited in another future) fails here, and not
/// in a caller's `tokio::spawn` far away.
pub type SendFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Brings the database to this release's schema: the embedded baseline,
/// then `migrations`.
#[cfg(any(test, feature = "testkit"))]
pub fn run_schema_migrations<'a>(
    pool: &'a PgPool,
    migrations: &'a [SqlMigration],
) -> SendFuture<'a, Result<SchemaMigrationReport, PgError>> {
    Box::pin(async move {
        run_schema_migrations_with(
            pool,
            Baseline::embedded()?,
            migrations,
            MigrationOptions::default(),
        )
        .await
    })
}

/// Brings the database to `baseline`, then `migrations`.
pub fn run_schema_migrations_with<'a>(
    pool: &'a PgPool,
    baseline: &'a Baseline,
    migrations: &'a [SqlMigration],
    options: MigrationOptions,
) -> SendFuture<'a, Result<SchemaMigrationReport, PgError>> {
    Box::pin(run_locked(pool, baseline, migrations, options, None))
}

/// What a run does in its turn once it found migrations of `migrations`
/// pending, before it applies the first: the Node release's
/// `beforeApplying` (`SchemaMigrationRunner`), which has the backup an
/// upgrade takes first taken (#12908). It is handed the pending
/// migrations' names, in order; what it refuses stops the run with none of
/// them applied ([`PgError::BeforeApplying`]). The run borrows it for `'a`;
/// what it borrows itself, and its futures with it, live for `'f`, so a step
/// made just before the run is dropped after the run's borrow of it ends.
pub type BeforeApplying<'a, 'f> =
    &'a (dyn Fn(Vec<String>) -> SendFuture<'f, Result<(), String>> + Send + Sync + 'f);

/// [`run_schema_migrations_with`], running `before_applying` in the run's
/// turn, under the lock, once it found migrations pending and before it
/// applies the first: after the baseline, which a new database gets first.
/// With none pending it is not run.
pub fn run_schema_migrations_then<'a, 'f: 'a>(
    pool: &'a PgPool,
    baseline: &'a Baseline,
    migrations: &'a [SqlMigration],
    options: MigrationOptions,
    before_applying: BeforeApplying<'a, 'f>,
) -> SendFuture<'a, Result<SchemaMigrationReport, PgError>> {
    Box::pin(run_locked(
        pool,
        baseline,
        migrations,
        options,
        Some(before_applying),
    ))
}

async fn run_locked(
    pool: &PgPool,
    baseline: &Baseline,
    migrations: &[SqlMigration],
    options: MigrationOptions,
    before_applying: Option<BeforeApplying<'_, '_>>,
) -> Result<SchemaMigrationReport, PgError> {
    check_migrations(migrations)?;

    // A connection of its own, closed afterwards: its session holds the lock.
    let mut conn = pool.acquire().await?.detach();
    let waited = acquire_advisory_lock(
        &mut conn,
        SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
        options.lock_policy,
    )
    .await?;

    let result = migrate_locked(
        &mut conn,
        pool,
        baseline,
        migrations,
        options,
        before_applying,
    )
    .await;

    release_advisory_lock(&mut conn, SCHEMA_MIGRATION_ADVISORY_LOCK_ID).await;
    let _ = conn.close().await;

    result.map(|mut report| {
        report.lock_wait_ms = u64::try_from(waited.as_millis()).unwrap_or(u64::MAX);
        report
    })
}

/// What `run_schema_migrations_with` would do, without changing anything.
pub fn plan_schema_migrations<'a>(
    pool: &'a PgPool,
    baseline: &'a Baseline,
    migrations: &'a [SqlMigration],
) -> SendFuture<'a, Result<SchemaMigrationPlan, PgError>> {
    Box::pin(plan(pool, baseline, migrations))
}

async fn plan(
    pool: &PgPool,
    baseline: &Baseline,
    migrations: &[SqlMigration],
) -> Result<SchemaMigrationPlan, PgError> {
    check_migrations(migrations)?;
    let mut conn = pool.acquire().await?;
    let state = inspect_database(&mut conn).await?;
    let step = decide(&state, baseline)?;
    let applied = match state {
        DatabaseState::Migrated { .. } => applied_migrations(&mut conn).await?,
        _ => BTreeSet::new(),
    };
    Ok(SchemaMigrationPlan {
        baseline: step,
        pending: migrations
            .iter()
            .filter(|m| !applied.contains(&m.name))
            .map(|m| m.name.clone())
            .collect(),
    })
}

/// Refuses a list of migrations that breaks the `OnlineDdl` rules, names one
/// twice or is out of order, before anything is changed.
fn check_migrations(migrations: &[SqlMigration]) -> Result<(), PgError> {
    let mut names = BTreeSet::new();
    let mut last = i64::MIN;
    for migration in migrations {
        if !names.insert(migration.name.as_str()) || migration.timestamp < last {
            return Err(PgError::InvalidMigrationList(format!(
                "{} is named twice or out of timestamp order",
                migration.name
            )));
        }
        last = migration.timestamp;
        let violations = validate_online_ddl(&migration.sql);
        if !violations.is_empty() {
            return Err(PgError::OnlineDdlViolation {
                migration: migration.name.clone(),
                violations,
            });
        }
    }
    Ok(())
}

async fn migrate_locked(
    conn: &mut PgConnection,
    pool: &PgPool,
    baseline: &Baseline,
    migrations: &[SqlMigration],
    options: MigrationOptions,
    before_applying: Option<BeforeApplying<'_, '_>>,
) -> Result<SchemaMigrationReport, PgError> {
    // Looked at under the lock: another process may have just finished.
    let state = inspect_database(conn).await?;
    let mut report = SchemaMigrationReport {
        baseline_applied: false,
        baseline_resumed_from_statement: 0,
        existing_database: false,
        newer_typeorm_migrations: Vec::new(),
        applied: Vec::new(),
        lock_wait_ms: 0,
    };
    match decide(&state, baseline)? {
        BaselineStep::Apply { from_statement, .. } => {
            tracing::info!(
                operator_notice = true,
                from_statement,
                statements = baseline.statements().len(),
                "applying the database baseline"
            );
            apply_baseline(conn, baseline, from_statement, options.chunk_statements).await?;
            report.baseline_applied = true;
            report.baseline_resumed_from_statement = from_statement;
        }
        BaselineStep::AlreadyApplied {
            newer_typeorm_migrations,
        } => {
            if !newer_typeorm_migrations.is_empty() {
                tracing::warn!(
                    count = newer_typeorm_migrations.len(),
                    first = newer_typeorm_migrations.first().map(String::as_str),
                    "a newer OneUptime release migrated this database; this release does not know some of its migrations"
                );
            }
            report.existing_database = true;
            report.newer_typeorm_migrations = newer_typeorm_migrations;
        }
    }

    (&mut *conn)
        .execute(
            "CREATE TABLE IF NOT EXISTS public.ou_schema_migrations (\
            name character varying PRIMARY KEY, \
            \"timestamp\" bigint NOT NULL, \
            \"appliedAt\" timestamp with time zone NOT NULL DEFAULT now())",
        )
        .await?;
    let applied = applied_migrations(conn).await?;

    if let Some(before_applying) = before_applying {
        let pending: Vec<String> = migrations
            .iter()
            .filter(|migration| !applied.contains(&migration.name))
            .map(|migration| migration.name.clone())
            .collect();
        if !pending.is_empty() {
            before_applying(pending)
                .await
                .map_err(PgError::BeforeApplying)?;
        }
    }

    // Each says when it starts and when it is done, as the doctor reads it.
    let pending: Vec<&SqlMigration> = migrations
        .iter()
        .filter(|migration| !applied.contains(&migration.name))
        .collect();
    for (index, migration) in pending.iter().enumerate() {
        let lock_timeout = options.statement_lock.lock_timeout;
        let waits = LockWaits::of_session(conn, pool, lock_timeout).await;
        let progress = MigrationProgress::start(
            SCHEMA_MIGRATION,
            &migration.name,
            index + 1,
            pending.len(),
            &waits,
            options.heartbeat,
        );
        let mut retries = LockRetries::new(options.statement_lock);
        loop {
            match apply_migration(conn, migration, lock_timeout).await {
                Ok(()) => break,
                Err(failed) => {
                    retries
                        .after_failure(&migration.name, failed, &waits)
                        .await?;
                }
            }
        }
        progress.finished();
        report.applied.push(migration.name.clone());
    }
    Ok(report)
}

async fn applied_migrations(conn: &mut PgConnection) -> Result<BTreeSet<String>, PgError> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.ou_schema_migrations') IS NOT NULL")
            .fetch_one(&mut *conn)
            .await?;
    if !exists {
        return Ok(BTreeSet::new());
    }
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name::text FROM public.ou_schema_migrations")
            .fetch_all(&mut *conn)
            .await?;
    Ok(names.into_iter().collect())
}

/// `SET LOCAL lock_timeout` of a transaction waiting at most `lock_timeout`.
pub(crate) fn set_local_lock_timeout(lock_timeout: Duration) -> String {
    format!(
        "SET LOCAL lock_timeout = '{}ms'",
        lock_timeout.as_millis().max(1)
    )
}

async fn apply_migration(
    conn: &mut PgConnection,
    migration: &SqlMigration,
    lock_timeout: Option<Duration>,
) -> Result<(), MigrationAttemptError> {
    let failed = |statement: &str, err: sqlx::Error| {
        MigrationAttemptError::of_statement(&migration.name, statement, err)
    };
    const RECORD: &str =
        "INSERT INTO public.ou_schema_migrations (name, \"timestamp\") VALUES ($1, $2)";

    if migration.non_transactional {
        for statement in split_statements(&migration.sql) {
            // Migration SQL ships inside the binary.
            (&mut *conn)
                .execute(sqlx::AssertSqlSafe(statement.as_str()))
                .await
                .map_err(|err| failed(&statement, err))?;
        }
        sqlx::query(RECORD)
            .bind(&migration.name)
            .bind(migration.timestamp)
            .execute(&mut *conn)
            .await?;
        return Ok(());
    }

    let mut tx = conn.begin().await?;
    if let Some(lock_timeout) = lock_timeout {
        // A number of milliseconds, never text from outside.
        (&mut *tx)
            .execute(sqlx::AssertSqlSafe(set_local_lock_timeout(lock_timeout)))
            .await?;
    }
    for statement in split_statements(&migration.sql) {
        // Migration SQL ships inside the binary.
        (&mut *tx)
            .execute(sqlx::AssertSqlSafe(statement.as_str()))
            .await
            .map_err(|err| failed(&statement, err))?;
    }
    sqlx::query(RECORD)
        .bind(&migration.name)
        .bind(migration.timestamp)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn migration(timestamp: i64, name: &str, sql: &str) -> SqlMigration {
        SqlMigration {
            timestamp,
            name: name.to_string(),
            sql: sql.to_string(),
            non_transactional: false,
        }
    }

    #[test]
    fn migration_lists_are_checked_before_anything_runs() {
        assert!(check_migrations(&[]).is_ok());
        assert!(check_migrations(&[
            migration(1, "A1", "SELECT 1"),
            migration(1, "B1", "SELECT 1"),
            migration(2, "C2", "SELECT 1"),
        ])
        .is_ok());
        assert!(matches!(
            check_migrations(&[migration(1, "A1", "SELECT 1"), migration(2, "A1", "SELECT 1")]),
            Err(PgError::InvalidMigrationList(reason)) if reason.starts_with("A1 ")
        ));
        assert!(matches!(
            check_migrations(&[migration(2, "B2", "SELECT 1"), migration(1, "A1", "SELECT 1")]),
            Err(PgError::InvalidMigrationList(reason)) if reason.starts_with("A1 ")
        ));
        assert!(matches!(
            check_migrations(&[migration(1, "Blocking1", "CREATE INDEX i ON t (c)")]),
            Err(PgError::OnlineDdlViolation { migration, .. }) if migration == "Blocking1"
        ));
    }

    #[test]
    fn defaults_and_reports() -> Result<(), serde_json::Error> {
        let options = MigrationOptions::default();
        assert_eq!(options.chunk_statements, DEFAULT_CHUNK_STATEMENTS);
        assert_eq!(options.lock_policy, AdvisoryLockPolicy::migrations());

        let report = SchemaMigrationReport {
            baseline_applied: true,
            baseline_resumed_from_statement: 7,
            existing_database: false,
            newer_typeorm_migrations: Vec::new(),
            applied: vec!["A1".to_string()],
            lock_wait_ms: 3,
        };
        let value = serde_json::to_value(&report)?;
        assert_eq!(value["baselineResumedFromStatement"], 7);
        assert_eq!(
            serde_json::from_value::<SchemaMigrationReport>(value)?,
            report
        );

        let plan = SchemaMigrationPlan {
            baseline: BaselineStep::AlreadyApplied {
                newer_typeorm_migrations: Vec::new(),
            },
            pending: vec!["A1".to_string()],
        };
        let value = serde_json::to_value(&plan)?;
        assert_eq!(value["baseline"]["kind"], "alreadyApplied");
        assert_eq!(serde_json::from_value::<SchemaMigrationPlan>(value)?, plan);
        Ok(())
    }
}
