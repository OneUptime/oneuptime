use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_runtime::job_failures::heard;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn status_of(pool: &PgPool, insight_id: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "status" FROM "AIInsight" WHERE "_id" = $1"#)
        .bind(insight_id)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn noted_insights_ask_when_the_rule_lets_them_and_never_once_somebody_closed_them(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let scanner = InsightScanner::new(pool.clone(), None, ServerProducts::new(db, "", false), None);
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P', 'p')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let now = Utc::now();
    let mut ids = Vec::new();
    for (insight_type, minutes) in [
        (DEPLOY_REGRESSION, 0),
        (TRACE_LATENCY_REGRESSION, 75),
        (TRACE_LATENCY_REGRESSION, 74),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
                   "severity", "fingerprint", "title", "detailMarkdown", "firstSeenAt", "lastSeenAt")
               VALUES ($1, 1, $2, $3, 'Detected', 'High', $4, 'x', 'x', $5, $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(insight_type)
        .bind(id.to_string())
        .bind(now - Duration::minutes(minutes))
        .bind(now)
        .execute(&pool)
        .await?;
        ids.push(id);
    }

    let mut summary = ProjectScanSummary::default();
    let set_apart = SetApart::default();
    scanner
        .have_them_ask(project_id, &set_apart, &mut summary)
        .await;
    assert_eq!((summary.now_asking, summary.fixes), (2, 0));
    assert_eq!(status_of(&pool, ids[0]).await?, "ActionRequired");
    assert_eq!(status_of(&pool, ids[1]).await?, "ActionRequired");
    assert_eq!(status_of(&pool, ids[2]).await?, "Detected");

    // Dismissed after the scan read that it may ask.
    sqlx::query(r#"UPDATE "AIInsight" SET "status" = 'Dismissed' WHERE "_id" = $1"#)
        .bind(ids[2])
        .execute(&pool)
        .await?;
    scanner
        .have_it_ask(project_id, ids[2], (true, true), now, &mut summary)
        .await;
    assert_eq!(status_of(&pool, ids[2]).await?, "Dismissed");
    assert_eq!(summary.now_asking, 2);

    // A database that does not answer changes nothing: the next scan asks again.
    sqlx::query(r#"DROP TABLE "AIInsight" CASCADE"#)
        .execute(&pool)
        .await?;
    scanner
        .have_them_ask(project_id, &set_apart, &mut summary)
        .await;
    scanner
        .have_it_ask(project_id, ids[2], (true, true), now, &mut summary)
        .await;
    assert_eq!((summary.now_asking, summary.fixes), (2, 0));
    Ok(())
}

#[tokio::test]
async fn scan_all_projects_reports_failure_when_database_is_closed() -> TestResult {
    let pool = PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(100))
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
    pool.close().await;
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let scanner = InsightScanner::new(pool, None, ServerProducts::new(db, "", false), None);
    let (summary, failures) = heard(scanner.scan_all_projects(&|| false)).await;
    assert!(summary.stopped_early);
    assert!(
        failures
            .iter()
            .any(|failure| failure.what == "projects to scan"),
        "{failures:?}"
    );
    Ok(())
}
