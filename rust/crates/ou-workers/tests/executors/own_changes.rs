//! A run of a runbook that a job here ends, because its server stopped or its job was lost, is
//! recorded as a change OneUptime made, as every run is.

use crate::fixtures::{deps, run_job, TestResult};
use ou_workers::execution::JobDeadline;
use serde_json::Value;
use std::time::{Duration, Instant};

#[tokio::test]
async fn a_run_that_a_job_ends_is_recorded_as_a_change() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_clickhouse(clickhouse.clone());
    sqlx::query(
        r#"WITH project AS (
               INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', 'acme')
               RETURNING _id
           ), runbook AS (
               INSERT INTO "Runbook" (version, "projectId", name, slug)
               SELECT 1, _id, 'Restart', 'restart' FROM project RETURNING _id, "projectId"
           )
           INSERT INTO "RunbookExecution"
               (version, "projectId", "runbookId", "runbookNameSnapshot", status, "createdAt",
                "updatedAt", "startedAt", "stuckAfter")
           SELECT 1, "projectId", _id, run.name, run.status, now() - interval '2 days',
                  now() - interval '2 days', run.began, run.stuck
           FROM runbook, (VALUES
               ('Restart', 'Running', now() - interval '1 hour', now() - interval '20 minutes'),
               ('Nightly', 'Scheduled', NULL, NULL),
               ('Still at it', 'Running', now(), now() + interval '20 minutes')
           ) AS run (name, status, began, stuck)"#,
    )
    .execute(&pool)
    .await?;

    for job in [
        "Runbook:TimeoutStuckExecutions",
        "Runbook:RequeueLostScheduledRuns",
    ] {
        run_job(&deps, job, JobDeadline::none()).await?;
    }

    let given_up = Instant::now() + Duration::from_secs(20);
    let changes = loop {
        let changes: Vec<Value> = clickhouse
            .query_json_rows("SELECT title FROM ChangeEventV1 ORDER BY title")
            .await?;
        if changes.len() >= 2 || Instant::now() > given_up {
            break changes;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let titles: Vec<&str> = changes
        .iter()
        .filter_map(|change| change["title"].as_str())
        .collect();
    assert_eq!(
        titles,
        [r#"Runbook "Nightly" failed"#, r#"Runbook "Restart" failed"#,]
    );
    Ok(())
}
