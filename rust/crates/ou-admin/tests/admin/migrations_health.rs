//! An upgrade to a newer release that has not finished, and what the latest
//! ClickHouse schema sync could not do (#14998, the Node release's
//! `upgradeFindings` and `clickhouseSchemaFindings`, #12883, #12891): the
//! rows a newer release's migrate Job writes, on a real PostgreSQL, said by
//! OneUptime Health's migrations check.

use ou_admin::health_findings::{
    migration_fix_on, InstallationHealthReport, MigrateJob, PgInstallationHealthFindings,
};
use ou_admin::status_health::InstallationHealthLevel;
use ou_config::setup::InstallKind;
use ou_db_ch::schema::{SchemaIssue, SchemaIssueKind};
use ou_db_ch::ClickHouseSchemaReport;
use ou_setup::clickhouse_sync::record_clickhouse_schema_sync;
use sqlx::PgPool;

use crate::support::TestResult;

/// The release this server runs, in the test.
const CURRENT: &str = "18.8.0";

fn evaluator(pool: &PgPool) -> PgInstallationHealthFindings {
    let job = MigrateJob {
        release: Some("oneuptime".to_string()),
        namespace: Some("monitoring".to_string()),
    };
    PgInstallationHealthFindings::new(pool.clone())
        .with_app_version(CURRENT)
        .with_install_kind(InstallKind::Kubernetes)
        .with_migration_fix_on(migration_fix_on(
            InstallKind::Kubernetes,
            Some(&job),
            CURRENT,
        ))
}

fn ids(report: &InstallationHealthReport) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect()
}

/// A run of the migrations of `version`, `status`, on `migration`, its
/// heartbeat `heartbeat_ago` ago.
async fn run(
    pool: &PgPool,
    version: &str,
    status: &str,
    migration: &str,
    heartbeat_ago: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "MigrationRun" ("_id", "createdAt", "updatedAt", "version", "appVersion", "runner", "hostName",
               "status", "phase", "migrationName", "migrationIndex", "migrationTotal", "errorMessage",
               "startedAt", "heartbeatAt", "migrationStartedAt", "finishedAt")
           VALUES (gen_random_uuid(), NOW(), NOW(), 1, $1, 'MigrateJob', 'oneuptime-migrate-7c9d',
               $2, 'DataMigration', $3, 3, 7,
               CASE WHEN $2 = 'Failed' THEN 'relation "Thing" does not exist' END,
               NOW() - INTERVAL '30 minutes', NOW() - $4::interval, NOW() - INTERVAL '9 minutes',
               CASE WHEN $2 = 'Failed' THEN NOW() - $4::interval END)"#,
    )
    .bind(version)
    .bind(status)
    .bind(migration)
    .bind(heartbeat_ago)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_newer_releases_upgrade_and_its_schema_sync_are_said() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // The update check saw the release the upgrade goes to.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "latestReleaseVersion" = '19.0.0'"#)
        .execute(&pool)
        .await?;
    let before = evaluator(&pool).evaluate_detailed().await;
    assert!(
        before.checked.iter().any(|check| check == "migrations"),
        "{:?}",
        before.unchecked
    );
    assert!(ids(&before).contains(&"update-available"));
    assert!(!ids(&before)
        .iter()
        .any(|id| id.starts_with("upgrade-") || *id == "clickhouse-schema-drift"));

    // 19.0.0's migrate Job applies its third migration of seven, and says so.
    run(
        &pool,
        "19.0.0",
        "Running",
        "BackfillSomethingNewer",
        "5 seconds",
    )
    .await?;
    let running = evaluator(&pool).evaluate_detailed().await;
    let found = running
        .findings
        .iter()
        .find(|finding| finding.id == "upgrade-in-progress")
        .ok_or_else(|| format!("the upgrade being applied: {:?}", ids(&running)))?;
    assert_eq!(found.level, InstallationHealthLevel::Warn);
    assert_eq!(
        found.sentence,
        "Upgrading to 19.0.0: migration 3 of 7 (BackfillSomethingNewer) has run for 9 minutes. OneUptime keeps serving on 18.8.0 until it finishes."
    );
    assert_eq!(
        found.admin_path.as_deref(),
        Some("/admin/health/migrations")
    );
    // A newer release is out, and the upgrade to it says what to do.
    assert!(
        !ids(&running).contains(&"update-available"),
        "{:?}",
        ids(&running)
    );

    // Its migration failed ten minutes ago: the upgrade stopped, to fix.
    sqlx::query(r#"DELETE FROM "MigrationRun""#)
        .execute(&pool)
        .await?;
    run(
        &pool,
        "19.0.0",
        "Failed",
        "BackfillSomethingNewer",
        "10 minutes",
    )
    .await?;
    let failed = evaluator(&pool).evaluate_detailed().await;
    let stuck = failed
        .findings
        .iter()
        .find(|finding| finding.id == "upgrade-stuck")
        .ok_or_else(|| format!("the upgrade that stopped: {:?}", ids(&failed)))?;
    assert_eq!(stuck.level, InstallationHealthLevel::Fix);
    assert!(
        stuck.sentence.starts_with(
            "The upgrade to 19.0.0 stopped: its database migration BackfillSomethingNewer failed on "
        ),
        "{}",
        stuck.sentence
    );
    assert!(stuck
        .sentence
        .ends_with("so OneUptime still runs 18.8.0. The error: relation \"Thing\" does not exist"));
    assert_eq!(
        stuck.fix_sentence.as_deref(),
        Some("Fix what the error names, then run the migrate Job again (restarting pods does not): kubectl delete job -n monitoring -l app=oneuptime-migrate, then helm upgrade oneuptime oneuptime/oneuptime -n monitoring --version 19.0.0 --reset-then-reuse-values. Under Argo CD, delete the Job and sync. Its log: kubectl logs -n monitoring -l app=oneuptime-migrate --prefix --tail=-1.")
    );
    assert!(stuck
        .times
        .as_ref()
        .is_some_and(|times| times.contains_key("time")));

    // The sync of 19.0.0 left a column of another type, and nothing is left
    // that would change it.
    let synced = ClickHouseSchemaReport {
        issues: vec![SchemaIssue {
            kind: SchemaIssueKind::ColumnType,
            table: "LogItemV2".to_string(),
            column: Some("body".to_string()),
            view: None,
            expected_type: Some("String".to_string()),
            actual_type: Some("LowCardinality(String)".to_string()),
            is_aggregate: false,
            reason: None,
        }],
        ..Default::default()
    };
    assert!(record_clickhouse_schema_sync(&pool, "19.0.0", Ok(&synced)).await);
    sqlx::query(r#"UPDATE "ClickhouseSchemaSync" SET "syncedAt" = NOW() - INTERVAL '15 minutes'"#)
        .execute(&pool)
        .await?;
    let drifted = evaluator(&pool).evaluate_detailed().await;
    let drift = drifted
        .findings
        .iter()
        .find(|finding| finding.id == "clickhouse-schema-drift")
        .ok_or_else(|| format!("the schema drift: {:?}", ids(&drifted)))?;
    assert_eq!(drift.level, InstallationHealthLevel::Warn);
    assert_eq!(
        drift.sentence,
        "ClickHouse's LogItemV2.body is LowCardinality(String), where the model of 19.0.0 has String. The ClickHouse schema sync adds what is missing but never changes a column's type, so it stays so until a data migration changes it."
    );
    assert!(drift
        .fix_sentence
        .as_deref()
        .is_some_and(|fix| fix.starts_with("No data migration of 19.0.0 is left to change it.")));

    // Done, it is no upgrade to tell: a newer release is out again.
    sqlx::query(r#"UPDATE "MigrationRun" SET "status" = 'Done'"#)
        .execute(&pool)
        .await?;
    let done = evaluator(&pool).evaluate_detailed().await;
    assert!(!ids(&done).iter().any(|id| id.starts_with("upgrade-")));
    assert!(ids(&done).contains(&"update-available"), "{:?}", ids(&done));
    Ok(())
}
