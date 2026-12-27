//! The failures of migrations, where OneUptime Health lists them
//! (`MigrationFailure`), and what an error says before it is written
//! anywhere (`Server/Utils/Database/MigrationFailureLog.ts`).

use chrono::Utc;
use ou_config::js;
use ou_log_redaction::scrub_secrets_from_message;
use sqlx::PgPool;

/// The longest error message a failure keeps.
const MAX_ERROR_MESSAGE_LENGTH: usize = crate::MAX_ERROR_MESSAGE_LENGTH;

/// What kind of migration failed (`MigrationFailureType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationFailureType {
    /// A TypeORM migration.
    PostgresSchema,
    /// A data migration.
    DataMigration,
    /// A startup migration.
    StartupMigration,
}

impl MigrationFailureType {
    /// As the column holds it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PostgresSchema => "PostgresSchema",
            Self::DataMigration => "DataMigration",
            Self::StartupMigration => "StartupMigration",
        }
    }
}

/// What an error says in a record: without the credentials it may hold, and cut to `max`
/// characters.
pub fn describe_error(message: &str, max: usize) -> String {
    js::substring(&scrub_secrets_from_message(message), max)
}

/// Records that the migration `name` failed with `message`, as
/// `recordMigrationFailure` does; a failure to record is logged, never
/// returned. Whether it was recorded.
pub async fn record_migration_failure(
    pool: &PgPool,
    name: &str,
    kind: MigrationFailureType,
    message: &str,
    app_version: &str,
) -> bool {
    let written = sqlx::query(
        "INSERT INTO \"MigrationFailure\" \
           (\"migrationName\", \"migrationType\", \"errorMessage\", \"errorStack\", \"attemptedAt\", \"hostName\", \"appVersion\", \"version\", \"createdAt\", \"updatedAt\") \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 1, now(), now())",
    )
    .bind(name)
    .bind(kind.as_str())
    .bind(describe_error(message, MAX_ERROR_MESSAGE_LENGTH))
    .bind(None::<String>)
    .bind(Utc::now())
    .bind(crate::host_name())
    .bind(app_version)
    .execute(pool)
    .await;
    match written {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(
                "Could not record migration failure for \"{name}\" ({}); continuing. {err}",
                kind.as_str()
            );
            false
        }
    }
}

/// Forgets the recorded failures of the migration `name`, which has now run
/// (`clearMigrationFailures`); a failure is logged, never returned.
pub async fn clear_migration_failures(pool: &PgPool, name: &str, kind: MigrationFailureType) {
    let cleared = sqlx::query(
        "DELETE FROM \"MigrationFailure\" WHERE \"migrationType\" = $1 AND \"migrationName\" = $2",
    )
    .bind(kind.as_str())
    .bind(name)
    .execute(pool)
    .await;
    if let Err(err) = cleared {
        tracing::debug!(
            "Could not clear the recorded failures of \"{name}\" ({}); continuing. {err}",
            kind.as_str()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{migrated, TestResult};
    use serde_json::Value;

    #[tokio::test]
    async fn failures_are_recorded_and_forgotten() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        assert!(
            record_migration_failure(
                &pool,
                "SeedBundledGlobalRunner",
                MigrationFailureType::StartupMigration,
                "it broke: password=hunter2",
                "18.8.0",
            )
            .await
        );
        let row: Value = sqlx::query_scalar(
            "SELECT row_to_json(f) FROM \"MigrationFailure\" f WHERE \"migrationName\" = 'SeedBundledGlobalRunner'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(row["migrationType"], "StartupMigration");
        assert_eq!(row["errorMessage"], "it broke: password = [REDACTED]");
        assert_eq!(row["errorStack"], Value::Null);
        assert_eq!(row["appVersion"], "18.8.0");
        assert_eq!(row["hostName"], crate::host_name());
        assert_eq!(row["version"], 1);

        // Another kind of failure of the same name stays.
        clear_migration_failures(
            &pool,
            "SeedBundledGlobalRunner",
            MigrationFailureType::DataMigration,
        )
        .await;
        clear_migration_failures(
            &pool,
            "SeedBundledGlobalRunner",
            MigrationFailureType::StartupMigration,
        )
        .await;
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM \"MigrationFailure\"")
            .fetch_one(&pool)
            .await?;
        assert_eq!(left, 0);

        // Without the table, said and gone on with.
        sqlx::query("DROP TABLE \"MigrationFailure\"")
            .execute(&pool)
            .await?;
        assert!(
            !record_migration_failure(
                &pool,
                "X",
                MigrationFailureType::DataMigration,
                "e",
                "18.8.0"
            )
            .await
        );
        clear_migration_failures(&pool, "X", MigrationFailureType::DataMigration).await;
        pool.close().await;
        Ok(())
    }

    #[test]
    fn a_record_says_why_a_migration_failed_and_holds_no_credential() {
        let error = "connect to postgres://oneuptime:hunter2@db:5432/x failed: password=x is wrong";
        let told = "connect to postgres://oneuptime:[REDACTED]@db:5432/x failed: password = [REDACTED] is wrong";
        assert_eq!(describe_error(error, 200), told);
        assert_eq!(describe_error(error, 7), "connect");
        assert_eq!(describe_error("", 200), "");
        assert_eq!(
            MigrationFailureType::PostgresSchema.as_str(),
            "PostgresSchema"
        );
        assert_eq!(
            MigrationFailureType::DataMigration.as_str(),
            "DataMigration"
        );
    }
}
