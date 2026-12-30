//! The jobs that the release before an update had queued in Valkey, which this server has not
//! read (#16933).

use chrono::{DateTime, Duration, Utc};
use ou_admin::health_catalogue::HealthFinding;
use ou_admin::health_findings::PgInstallationHealthFindings;
use ou_admin::status_health::InstallationHealthLevel;
use ou_config::setup::InstallKind;
use ou_db_pg::node_takeover::NODE_QUEUES_READ;
use ou_jobs::PgJobQueue;
use sqlx::PgPool;

use crate::support::TestResult;

async fn said(pool: &PgPool) -> Option<HealthFinding> {
    PgInstallationHealthFindings::new(pool.clone())
        .with_install_kind(InstallKind::DockerComposeQuickstart)
        .evaluate_detailed()
        .await
        .findings
        .into_iter()
        .find(|finding| finding.id == "earlier-release-jobs-not-read")
}

/// Makes this server's first start on the database one of `at`.
async fn updated(pool: &PgPool, at: DateTime<Utc>) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "ou_schema_migrations" ("name", "timestamp", "appliedAt")
           VALUES ('First1', 1, $1)
           ON CONFLICT ("name") DO UPDATE SET "appliedAt" = EXCLUDED."appliedAt""#,
    )
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn jobs_queued_before_the_update_are_said_for_three_days_unless_they_were_read() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    // This server made the database.
    assert_eq!(said(&pool).await, None);

    // The release before had made it a year ago.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "createdAt" = NOW() - INTERVAL '1 year'"#)
        .execute(&pool)
        .await?;
    updated(&pool, Utc::now() - Duration::hours(1)).await?;
    let found = said(&pool).await.ok_or("the jobs that were not read")?;
    assert_eq!(found.level, InstallationHealthLevel::Warn);
    assert_eq!(found.title, "Jobs queued before the update");
    assert!(
        found.sentence.contains("this release has not read them"),
        "{}",
        found.sentence
    );
    assert!(!found.sentence.contains("{{"), "{}", found.sentence);
    let fix = found.fix_sentence.unwrap_or_default();
    assert!(fix.contains("Set VALKEY_HOST=valkey in .env"), "{fix}");
    assert_eq!(
        found.guide_path.as_deref(),
        Some("/docs/installation/upgrading")
    );

    updated(&pool, Utc::now() - Duration::days(4)).await?;
    assert_eq!(said(&pool).await, None);

    updated(&pool, Utc::now()).await?;
    assert!(said(&pool).await.is_some());
    sqlx::query(
        r#"INSERT INTO "DataMigrations"
               ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt")
           VALUES (gen_random_uuid(), NOW(), NOW(), 1, $1, TRUE, NOW())"#,
    )
    .bind(NODE_QUEUES_READ)
    .execute(&pool)
    .await?;
    assert_eq!(said(&pool).await, None);
    Ok(())
}
