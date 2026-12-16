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

/// Product migrations shared by the server and fresh integration-test databases.
pub fn product_schema_migrations() -> Vec<SqlMigration> {
    vec![
        SqlMigration {
            timestamp: 1_809_353_779_101,
            name: "AddStatusPageNavigationViews".to_string(),
            sql: include_str!("../migrations/1809353779101-AddStatusPageNavigationViews.sql")
                .to_string(),
            non_transactional: true,
        },
        SqlMigration {
            timestamp: 1_809_353_779_201,
            name: "AddStatusPageIncidentCategories".to_string(),
            sql: include_str!("../migrations/1809353779201-AddStatusPageIncidentCategories.sql")
                .to_string(),
            non_transactional: true,
        },
    ]
}

/// How a run applies the baseline and waits for its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrationOptions {
    /// Baseline statements per transaction.
    pub chunk_statements: usize,
    /// How long to wait for another process that holds the lock.
    pub lock_policy: AdvisoryLockPolicy,
}

impl Default for MigrationOptions {
    fn default() -> Self {
        Self {
            chunk_statements: DEFAULT_CHUNK_STATEMENTS,
            lock_policy: AdvisoryLockPolicy::migrations(),
        }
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

    let result = migrate_locked(&mut conn, baseline, migrations, options, before_applying).await;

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
        let progress = MigrationProgress::start(
            SCHEMA_MIGRATION,
            &migration.name,
            index + 1,
            pending.len(),
            MIGRATION_HEARTBEAT_INTERVAL,
        );
        apply_migration(conn, migration).await?;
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

async fn apply_migration(conn: &mut PgConnection, migration: &SqlMigration) -> Result<(), PgError> {
    let failed = |statement: &str, err: sqlx::Error| PgError::MigrationStatement {
        migration: migration.name.clone(),
        statement: preview(statement).to_string(),
        reason: err.to_string(),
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
