//! This release's own PostgreSQL schema migrations, and what brings a database any release this
//! one upgrades from left to them: `oneuptime migrate`, and a restored backup.

use crate::baseline::{
    apply_bridge_migrations, inspect_database, pending_bridge_migrations, Baseline,
};
use crate::migration_lock::{acquire_advisory_lock, release_advisory_lock};
use crate::schema_migrations::{
    run_schema_migrations_with, BeforeApplying, MigrationOptions, SendFuture, SqlMigration,
};
use crate::{PgError, SCHEMA_MIGRATION_ADVISORY_LOCK_ID};
use sqlx::{Connection, PgConnection, PgPool};
use std::collections::BTreeSet;

/// Ordered registry of PostgreSQL schema migrations owned by the Rust server
/// and applied after the frozen baseline (`baseline/`).
///
/// Each migration is recorded in `ou_schema_migrations`, checked against
/// [`crate::validate_online_ddl`], and applied under the PostgreSQL schema
/// migration advisory lock. Append new migrations here in ascending
/// millisecond-timestamp order; see `Docs/migrations/README.md`.
pub fn rust_schema_migrations() -> Vec<SqlMigration> {
    vec![
        SqlMigration {
            timestamp: 1_809_354_000_000,
            name: "AddGlobalConfigBlockedEmailDomains".to_string(),
            sql: include_str!("../migrations/1809354000000-AddGlobalConfigBlockedEmailDomains.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_354_500_000,
            name: "DatabaseServerDiscoverySourceAsNode".to_string(),
            sql: include_str!(
                "../migrations/1809354500000-DatabaseServerDiscoverySourceAsNode.sql"
            )
            .to_string(),
            non_transactional: false,
        },
    ]
}

/// The names of this release's own migrations the database has.
pub async fn applied_rust_migrations(conn: &mut PgConnection) -> Result<BTreeSet<String>, PgError> {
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

/// Applies the post-18.7.0 TypeORM migrations a database lacks, under the schema migration lock,
/// once `before_applying` has run: the names applied, and whether it ran.
pub async fn apply_pending_bridge_migrations(
    pool: &PgPool,
    baseline: &Baseline,
    schema_migrations: &[SqlMigration],
    options: MigrationOptions,
    before_applying: BeforeApplying<'_, '_>,
) -> Result<(Vec<String>, bool), PgError> {
    let lock_policy = options.lock_policy;
    {
        let mut conn = pool.acquire().await?;
        let state = inspect_database(&mut conn).await?;
        if pending_bridge_migrations(&state, baseline).is_empty() {
            return Ok((Vec::new(), false));
        }
    }

    let mut lock_conn = pool.acquire().await?.detach();
    acquire_advisory_lock(
        &mut lock_conn,
        SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
        lock_policy,
    )
    .await?;

    let result = async {
        let state = inspect_database(&mut lock_conn).await?;
        let pending_bridge = pending_bridge_migrations(&state, baseline);
        if pending_bridge.is_empty() {
            return Ok((Vec::new(), false));
        }
        let applied_rust = applied_rust_migrations(&mut lock_conn).await?;
        let all_pending: Vec<String> = pending_bridge
            .iter()
            .map(|bridge| bridge.name.to_string())
            .chain(
                schema_migrations
                    .iter()
                    .filter(|migration| !applied_rust.contains(&migration.name))
                    .map(|migration| migration.name.clone()),
            )
            .collect();
        before_applying(all_pending)
            .await
            .map_err(PgError::BeforeApplying)?;
        let applied =
            apply_bridge_migrations(&mut lock_conn, baseline, options.statement_lock).await?;
        Ok((applied, true))
    }
    .await;

    release_advisory_lock(&mut lock_conn, SCHEMA_MIGRATION_ADVISORY_LOCK_ID).await;
    let _ = lock_conn.close().await;
    result
}

/// Brings a database an earlier release left - a restored backup's - to this release's schema,
/// as `oneuptime migrate` does: the post-18.7.0 TypeORM migrations it lacks, the baseline, then
/// [`rust_schema_migrations`]. Answers the migrations it applied.
pub fn run_release_migrations(pool: &PgPool) -> SendFuture<'_, Result<Vec<String>, PgError>> {
    Box::pin(async move {
        let baseline = Baseline::embedded()?;
        let migrations = rust_schema_migrations();
        let options = MigrationOptions::default();
        let nothing_first = |_: Vec<String>| -> SendFuture<'static, Result<(), String>> {
            Box::pin(std::future::ready(Ok(())))
        };
        let (mut applied, _) =
            apply_pending_bridge_migrations(pool, baseline, &migrations, options, &nothing_first)
                .await?;
        let report = run_schema_migrations_with(pool, baseline, &migrations, options).await?;
        applied.extend(report.applied);
        Ok(applied)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_schema_migrations_are_ordered_unique_and_online_ddl_safe() {
        let migrations = rust_schema_migrations();
        let mut seen = BTreeSet::new();
        let mut last_ts = i64::MIN;
        for migration in &migrations {
            assert!(
                !migration.name.trim().is_empty(),
                "migration name must not be empty"
            );
            assert!(
                seen.insert(migration.name.as_str()),
                "duplicate Rust schema migration name: {}",
                migration.name
            );
            assert!(
                migration.timestamp >= last_ts,
                "Rust schema migration {} ({}) is out of timestamp order (previous {last_ts})",
                migration.name,
                migration.timestamp
            );
            last_ts = migration.timestamp;
            let violations = crate::validate_online_ddl(&migration.sql);
            assert!(
                violations.is_empty(),
                "Rust schema migration {} violates OnlineDdl rules: {violations:?}",
                migration.name
            );
        }
    }
}
