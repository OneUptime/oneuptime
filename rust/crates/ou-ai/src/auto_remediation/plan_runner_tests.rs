use uuid::Uuid;

use super::*;
use crate::investigation::Attempt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn plan_runner_retry_and_read_fix_cover_success_missing_and_db_error_paths() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let sug_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'PlanRunnerProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("pr-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "attemptCount", "title")
           VALUES ($1, 1, $2, 'RemediationPlan', 'Running', 1, 'Plan Run')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "status", "executionMode", "suggestionType"
           ) VALUES ($1, 1, $2, 'Planning', 'Suggest', 'Runbook')"#,
    )
    .bind(sug_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // read_fix: missing -> None, existing -> Some
    assert!(read_fix(&pool, Uuid::new_v4()).await?.is_none());
    let loaded = read_fix(&pool, sug_id).await?;
    assert!(loaded.is_some());

    // retry: hands run back to queue & returns error text
    let attempt = Attempt::load(&pool, run_id).await?;
    let msg = retry(&pool, run_id, attempt, "transient error").await;
    assert_eq!(msg, "transient error");

    // Dropped AIRun table exercises fail_or_requeue error logging branch in retry
    sqlx::query(r#"DROP TABLE "AIRun" CASCADE"#)
        .execute(&pool)
        .await?;
    let msg2 = retry(&pool, run_id, attempt, "db gone").await;
    assert_eq!(msg2, "db gone");

    Ok(())
}

#[tokio::test]
async fn end_as_error_clips_overlong_error_message_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'EndAsErrorProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("eae-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "attemptCount", "title")
           VALUES ($1, 1, $2, 'RemediationPlan', 'Running', 1, 'Plan Run')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let long_why = "e".repeat(700);
    let returned = end_as_error(&pool, run_id, &long_why).await;
    assert_eq!(returned, long_why);
    let (status, stored): (String, Option<String>) =
        sqlx::query_as(r#"SELECT "status", "errorMessage" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status, "Error");
    assert_eq!(stored.as_deref(), Some("e".repeat(500).as_str()));
    Ok(())
}
