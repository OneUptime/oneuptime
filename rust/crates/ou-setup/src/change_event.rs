//! The instance's change log entry for the schema migrations a run applied
//! (`InstanceChangeEvent`, kind `migrations-ran`), written as the Node
//! release's `recordSchemaMigrationsRan` writes it
//! (`Server/Infrastructure/Postgres/SchemaMigrationsRanChange.ts`,
//! `Server/Utils/InstanceHealth/InstanceChangeEventWrites.ts`). OneUptime
//! Health shows it beside what went wrong after an upgrade.

use chrono::Utc;
use ou_config::js;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// The most names an entry keeps (`INSTANCE_CHANGE_MAX_NAMES`).
pub const INSTANCE_CHANGE_MAX_NAMES: usize = 100;

/// `ColumnLength.ShortText`.
const SHORT_TEXT: usize = 100;

/// `ColumnLength.LongText`.
const LONG_TEXT: usize = 500;

/// `names` trimmed, without blanks or repeats, and at most
/// [`INSTANCE_CHANGE_MAX_NAMES`] (`getInstanceChangeNames`).
pub fn instance_change_names(names: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for name in names {
        let trimmed = js::trim(name);
        if trimmed.is_empty() || kept.iter().any(|kept| kept == trimmed) {
            continue;
        }
        kept.push(trimmed.to_string());
        if kept.len() >= INSTANCE_CHANGE_MAX_NAMES {
            break;
        }
    }
    kept
}

/// The entry's sentence (`getInstanceChangeSummary` for `migrations-ran`).
pub fn migrations_ran_summary(migrations: &[String], migration_count: usize) -> String {
    let count = migration_count.max(migrations.len());
    let plural = if count == 1 { "" } else { "s" };
    let named = if migrations.is_empty() {
        String::new()
    } else {
        let first: Vec<&str> = migrations.iter().take(5).map(String::as_str).collect();
        let more = if count > 5 { ", and more" } else { "" };
        format!(": {}{more}", first.join(", "))
    };
    format!("{count} schema migration{plural} ran{named}.")
}

/// Writes that the schema migrations `applied` ran, if any did; a failure
/// is logged, never returned. Whether it was written.
pub async fn record_schema_migrations_ran(
    pool: &PgPool,
    applied: &[String],
    app_version: &str,
) -> bool {
    if applied.is_empty() {
        return false;
    }
    let migrations = instance_change_names(applied);
    let summary = migrations_ran_summary(&migrations, applied.len());
    let metadata = json!({
        "migrations": migrations,
        "migrationCount": applied.len(),
    });
    let written = sqlx::query(
        "INSERT INTO \"InstanceChangeEvent\" (\"_id\", \"kind\", \"occurredAt\", \
            \"appVersion\", \"actorUserId\", \"summary\", \"metadata\", \"dedupeKey\", \
            \"version\") \
          VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8, 1) \
          ON CONFLICT (\"dedupeKey\") WHERE \"dedupeKey\" IS NOT NULL \
            DO NOTHING \
          RETURNING \"_id\"",
    )
    .bind(Uuid::now_v7())
    .bind("migrations-ran")
    .bind(Utc::now())
    .bind(js::substring(app_version, SHORT_TEXT))
    .bind(None::<Uuid>)
    .bind(js::substring(&summary, LONG_TEXT))
    .bind(metadata.to_string())
    .bind(None::<String>)
    .fetch_optional(pool)
    .await;
    match written {
        Ok(row) => row.is_some(),
        Err(err) => {
            tracing::warn!(
                "OneUptime Health could not record the schema migrations that ran: {err}"
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{migrated, node_fixture, TestResult};
    use serde_json::Value;

    #[test]
    fn the_change_log_says_what_the_node_release_says_of_the_baseline() -> TestResult {
        let fixture = node_fixture()?;
        let event = &fixture["runs"][0]["rows"]["instanceChangeEvents"][0];
        let applied: Vec<String> = ou_db_pg::Baseline::embedded()?
            .typeorm_migrations()
            .iter()
            .map(|migration| migration.name.clone())
            .collect();
        let migrations = instance_change_names(&applied);
        assert_eq!(event["kind"], "migrations-ran");
        assert_eq!(
            event["summary"],
            migrations_ran_summary(&migrations, applied.len())
        );
        assert_eq!(event["metadata"]["migrationCount"], applied.len());
        assert_eq!(event["metadata"]["migrations"], json!(migrations));
        Ok(())
    }

    #[tokio::test]
    async fn the_migrations_that_ran_are_written_to_the_change_log() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        assert!(!record_schema_migrations_ran(&pool, &[], "18.8.0").await);
        assert!(record_schema_migrations_ran(&pool, &names(&["A1", "B2"]), "18.8.0").await);
        let row: Value = sqlx::query_scalar(
            "SELECT row_to_json(e) FROM \"InstanceChangeEvent\" e WHERE \"kind\" = 'migrations-ran'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(row["summary"], "2 schema migrations ran: A1, B2.");
        assert_eq!(
            row["metadata"],
            json!({"migrations": ["A1", "B2"], "migrationCount": 2})
        );
        assert_eq!(row["appVersion"], "18.8.0");
        assert_eq!(row["actorUserId"], Value::Null);
        assert_eq!(row["dedupeKey"], Value::Null);
        assert_eq!(row["version"], 1);

        sqlx::query("DROP TABLE \"InstanceChangeEvent\"")
            .execute(&pool)
            .await?;
        assert!(!record_schema_migrations_ran(&pool, &names(&["C3"]), "18.8.0").await);
        pool.close().await;
        Ok(())
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn names_are_kept_once_trimmed_and_at_most_a_hundred() {
        assert_eq!(
            instance_change_names(&names(&[" A1 ", "", "B2", "A1", "  "])),
            names(&["A1", "B2"])
        );
        let many: Vec<String> = (0..150).map(|n| format!("M{n}")).collect();
        let kept = instance_change_names(&many);
        assert_eq!(kept.len(), 100);
        assert_eq!(kept.last().map(String::as_str), Some("M99"));
    }

    #[test]
    fn the_sentence_names_the_first_five() {
        assert_eq!(migrations_ran_summary(&[], 0), "0 schema migrations ran.");
        assert_eq!(
            migrations_ran_summary(&names(&["A1"]), 1),
            "1 schema migration ran: A1."
        );
        assert_eq!(
            migrations_ran_summary(&names(&["A", "B", "C", "D", "E", "F"]), 6),
            "6 schema migrations ran: A, B, C, D, E, and more."
        );
        assert_eq!(
            migrations_ran_summary(&names(&["A", "B"]), 7),
            "7 schema migrations ran: A, B, and more."
        );
        assert_eq!(migrations_ran_summary(&[], 3), "3 schema migrations ran.");
    }
}
