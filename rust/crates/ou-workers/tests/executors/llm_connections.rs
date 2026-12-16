//! `LlmObservability:PullDueConnections` and `LlmObservability:PullConnection` on a server
//! that runs none of Node's AI provider connectors: a due connection is given the failed read
//! this server could not make - never marked read (#14466 finding 3).

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_workers::catalog::find_job_spec;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::telemetry::llm_connection_not_read_message;
use ou_workers::{register_executors, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

struct Connection {
    last_pulled_at: Option<DateTime<Utc>>,
    last_successful_pull_at: Option<DateTime<Utc>>,
    next_pull_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    last_pull_result: Option<Value>,
}

async fn read_connection(pool: &PgPool, id: Uuid) -> Result<Connection, sqlx::Error> {
    let (last_pulled_at, last_successful_pull_at, next_pull_at, last_error, last_pull_result) =
        sqlx::query_as(
            r#"SELECT "lastPulledAt", "lastSuccessfulPullAt", "nextPullAt", "lastError", "lastPullResult"
               FROM "LlmObservabilityConnection" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(Connection {
        last_pulled_at,
        last_successful_pull_at,
        next_pull_at,
        last_error,
        last_pull_result,
    })
}

#[allow(clippy::too_many_arguments)]
async fn seed_connection(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    provider: &str,
    is_enabled: bool,
    next_pull_at: Option<DateTime<Utc>>,
    last_successful_pull_at: Option<DateTime<Utc>>,
    last_pull_result: Option<Value>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "LlmObservabilityConnection"
           (version, "projectId", name, provider, secrets, "isEnabled", "nextPullAt",
            "lastSuccessfulPullAt", "lastPulledAt", "lastPullResult")
           VALUES (1, $1, $2, $3, '{}', $4, $5, $6, $6, $7)
           RETURNING _id"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(provider)
    .bind(is_enabled)
    .bind(next_pull_at)
    .bind(last_successful_pull_at)
    .bind(last_pull_result)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn due_connections_record_the_read_this_server_could_not_make() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'LLM', $1) RETURNING _id"#,
    )
    .bind(format!("llm-{}", Uuid::new_v4()))
    .fetch_one(&pool)
    .await?;
    let now = Utc::now();
    let earlier = now - ChronoDuration::days(3);

    let never_read = seed_connection(
        &pool, project_id, "OpenAI", "openai", true, None, None, None,
    )
    .await?;
    let read_by_node = seed_connection(
        &pool,
        project_id,
        "Anthropic",
        "anthropic",
        true,
        Some(now - ChronoDuration::minutes(5)),
        Some(earlier),
        Some(json!({"status": "success", "kind": "usage", "newestDayRead": "2026-12-12"})),
    )
    .await?;
    let not_due = seed_connection(
        &pool,
        project_id,
        "Cursor",
        "cursor",
        true,
        Some(now + ChronoDuration::hours(1)),
        None,
        None,
    )
    .await?;
    let turned_off = seed_connection(
        &pool,
        project_id,
        "Bedrock",
        "aws-bedrock",
        false,
        None,
        None,
        None,
    )
    .await?;

    let before = Utc::now();
    let run = run_job(
        &deps,
        "LlmObservability:PullDueConnections",
        JobDeadline::none(),
    )
    .await?;
    assert_eq!(run.records_processed, 2, "{}", run.summary);

    // A connection never read is "Not working", with why, and nothing claims it was read.
    let row = read_connection(&pool, never_read).await?;
    assert!(row.last_pulled_at.is_some_and(|at| at >= before));
    assert_eq!(row.last_successful_pull_at, None);
    assert_eq!(
        row.last_error.as_deref(),
        Some("Reading OpenAI connections is not available on this server yet, so nothing was imported.")
    );
    let result = row.last_pull_result.ok_or("lastPullResult")?;
    assert_eq!(result["status"], json!("failed"));
    assert_eq!(result["failureKind"], json!("other"));
    let next = row.next_pull_at.ok_or("nextPullAt")?;
    assert!(next >= before + ChronoDuration::hours(23));

    // A connection Node read before keeps its last successful read and what it covered, and
    // its last attempt is now later than that read: the table says "Not working".
    let row = read_connection(&pool, read_by_node).await?;
    let last_success = row.last_successful_pull_at.ok_or("lastSuccessfulPullAt")?;
    assert!((last_success - earlier).num_milliseconds().abs() < 1000);
    assert!(row.last_pulled_at.is_some_and(|at| at > last_success));
    assert_eq!(
        row.last_error,
        Some(llm_connection_not_read_message("anthropic"))
    );
    let result = row.last_pull_result.ok_or("lastPullResult")?;
    assert_eq!(result["status"], json!("failed"));
    assert_eq!(result["newestDayRead"], json!("2026-12-12"));

    // A connection not due yet, and one turned off, are left alone.
    for id in [not_due, turned_off] {
        let row = read_connection(&pool, id).await?;
        assert_eq!(row.last_error, None);
        assert_eq!(row.last_pulled_at, None);
    }

    // The next run finds nothing due: the failed reads wait a day.
    let again = run_job(
        &deps,
        "LlmObservability:PullDueConnections",
        JobDeadline::none(),
    )
    .await?;
    assert_eq!(again.records_processed, 0);

    // A read asked for now records the same failure; one of a connection turned off does not.
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, &deps);
    let spec = find_job_spec("LlmObservability:PullConnection", false).ok_or("catalog")?;
    for (id, expected) in [(not_due, 1), (turned_off, 0)] {
        let ctx = WorkerJobContext::new(
            spec.name,
            spec.queue,
            json!({"data": {"connectionId": id.to_string()}}),
            JobDeadline::none(),
        );
        let result = registry.resolve(spec).execute(spec, &ctx).await?;
        assert_eq!(result.records_processed, expected);
    }
    assert_eq!(stub.execution_count(spec.name), 0);
    let row = read_connection(&pool, not_due).await?;
    assert_eq!(
        row.last_error.as_deref(),
        Some("Reading Cursor connections is not available on this server yet, so nothing was imported.")
    );
    assert_eq!(row.last_successful_pull_at, None);
    let row = read_connection(&pool, turned_off).await?;
    assert_eq!(row.last_error, None);

    Ok(())
}
