//! `MonitorTemplate:SweepTemplateChanges`: a change of monitors' template that has gone
//! quiet is picked up where it stopped, up to three times, and one that cannot go on fails
//! saying what was kept, as Node's `MonitorTemplateChangeRunner.sweep` does.

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const JOB: &str = "MonitorTemplate:SweepTemplateChanges";

async fn project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Templates', $1) RETURNING _id"#,
    )
    .bind(format!("templates-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// A change of three monitors, `processed` of them dealt with, last written `quiet`
/// minutes ago and asked for `age` minutes ago.
async fn change(
    pool: &PgPool,
    project: Uuid,
    status: &str,
    resume_count: i32,
    processed: usize,
    quiet: i64,
    age: i64,
) -> Result<(Uuid, Vec<String>), sqlx::Error> {
    let monitors: Vec<String> = (0..3).map(|_| Uuid::new_v4().to_string()).collect();
    let lines: Vec<Value> = monitors
        .iter()
        .take(processed)
        .map(|id| json!({ "monitorId": id, "outcome": "changed" }))
        .collect();
    let id = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplateChange"
             (version, "projectId", status, settings, "monitorIds", results, progress,
              "resumeCount", "createdAt", "updatedAt")
           VALUES (1, $1, $2, '{}'::jsonb, $3, $4, $5, $6, $7, $8) RETURNING _id"#,
    )
    .bind(project)
    .bind(status)
    .bind(json!(monitors))
    .bind(json!({ "lines": lines, "processedCount": processed }))
    .bind(json!({ "total": 3, "processed": processed, "changed": processed, "notReached": 0 }))
    .bind(resume_count)
    .bind(Utc::now() - ChronoDuration::minutes(age))
    .bind(Utc::now() - ChronoDuration::minutes(quiet))
    .fetch_one(pool)
    .await?;
    Ok((id, monitors))
}

/// The job queued to run `change` again, if any.
async fn queued_run(pool: &PgPool, change: Uuid) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT payload FROM "ou_jobs"
           WHERE idempotency_key = $1 AND status = 'queued'"#,
    )
    .bind(format!("monitor-template-change:{change}"))
    .fetch_optional(pool)
    .await
}

struct Change {
    status: String,
    error: Option<String>,
    resume_count: i32,
    results: Value,
    progress: Value,
    completed_at: Option<DateTime<Utc>>,
}

async fn read(pool: &PgPool, change: Uuid) -> Result<Change, sqlx::Error> {
    let (status, error, resume_count, results, progress, completed_at) = sqlx::query_as(
        r#"SELECT status, error, "resumeCount", results, progress, "completedAt"
           FROM "MonitorTemplateChange" WHERE _id = $1"#,
    )
    .bind(change)
    .fetch_one(pool)
    .await?;
    Ok(Change {
        status,
        error,
        resume_count,
        results,
        progress,
        completed_at,
    })
}

/// A Running change no worker has written to for five minutes is picked up again where it
/// stopped, its resumes counted; one written to a minute ago is still running, and is left.
/// A Queued change whose job never ran is queued again.
#[tokio::test]
async fn a_change_gone_quiet_is_picked_up_where_it_stopped() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;
    let (stalled, _) = change(&pool, project, "Running", 1, 1, 10, 30).await?;
    let (running, _) = change(&pool, project, "Running", 0, 1, 1, 30).await?;
    let (waiting, _) = change(&pool, project, "Queued", 0, 0, 5, 5).await?;

    let result = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 2, "{}", result.summary);
    let picked = read(&pool, stalled).await?;
    assert_eq!(picked.status, "Running");
    assert_eq!(picked.resume_count, 2);
    let job = queued_run(&pool, stalled)
        .await?
        .ok_or("the stalled change is queued")?;
    assert_eq!(job["jobName"], "MonitorTemplate:RunTemplateChanges");
    assert_eq!(job["data"]["monitorTemplateChangeId"], stalled.to_string());
    assert_eq!(job["data"]["projectId"], project.to_string());
    assert!(queued_run(&pool, waiting).await?.is_some());
    assert!(queued_run(&pool, running).await?.is_none());
    assert_eq!(read(&pool, running).await?.resume_count, 0);
    Ok(())
}

/// A change picked up three times already, or one that waited six hours to start, fails:
/// every monitor it did not reach is listed as not reached, and it says what was kept.
#[tokio::test]
async fn a_change_that_cannot_go_on_fails_saying_what_was_kept() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = project(&pool).await?;
    let (worn, monitors) = change(&pool, project, "Running", 3, 1, 10, 60).await?;
    let (old, _) = change(&pool, project, "Queued", 0, 0, 400, 400).await?;

    let result = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 0, "{}", result.summary);
    let failed = read(&pool, worn).await?;
    assert_eq!(failed.status, "Failed");
    assert_eq!(
        failed.error.as_deref(),
        Some("The change stopped before it finished, more often than it is picked up again. What it changed is kept: retry the monitors it did not reach.")
    );
    assert!(failed.completed_at.is_some());
    assert_eq!(failed.results["processedCount"], 3);
    assert_eq!(
        failed.results["lines"],
        json!([
            { "monitorId": monitors[0], "outcome": "changed" },
            { "monitorId": monitors[1], "outcome": "notReached", "reason": "The change stopped before it finished." },
            { "monitorId": monitors[2], "outcome": "notReached", "reason": "The change stopped before it finished." },
        ])
    );
    assert_eq!(failed.progress["total"], 3);
    assert_eq!(failed.progress["processed"], 3);
    assert_eq!(failed.progress["changed"], 1);
    assert_eq!(failed.progress["notReached"], 2);
    assert!(queued_run(&pool, worn).await?.is_none());

    let waited = read(&pool, old).await?;
    assert_eq!(waited.status, "Failed");
    assert_eq!(
        waited.error.as_deref(),
        Some("The change waited too long to start. Nothing was changed: start it again.")
    );
    assert_eq!(waited.progress["notReached"], 3);
    Ok(())
}
