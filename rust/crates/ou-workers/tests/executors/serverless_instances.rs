//! `Serverless:CleanupStaleResources` and the instances the ingest records again
//! (#14502, Done-when 3): a function that scaled to zero keeps its last instances. Its
//! warm environments stop being sighted when its invocations stop; the prune is
//! anchored to the function's own `lastSeenAt` (Node's rule), a silent function is
//! marked disconnected and keeps its inventory, and while nothing of a connected
//! function is fresh - its row kept alive by telemetry that names no environment -
//! the "never the whole inventory at once" guard keeps them all. A recycled
//! environment of a function that runs still goes.
//!
//! The rows are made as the ingest's writer makes them
//! (`ServerlessFunctionInstanceService.recordInstance`: version 1, created by
//! OneUptime itself).

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_workers::execution::JobDeadline;
use sqlx::PgPool;
use uuid::Uuid;

const JOB: &str = "Serverless:CleanupStaleResources";

async fn create_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Serverless', $1) RETURNING _id"#,
    )
    .bind(format!("proj-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// A connected function last sighted at `last_seen_at`.
async fn create_function(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    last_seen_at: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "ServerlessFunction"
           (version, "projectId", name, slug, "functionIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, $2, $3, $2, 'connected', $4) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("{name}-{}", Uuid::new_v4().simple()))
    .bind(last_seen_at)
    .fetch_one(pool)
    .await
}

/// An instance as the ingest's writer records it, last sighted at `last_seen_at`.
async fn record_instance(
    pool: &PgPool,
    project_id: Uuid,
    function_id: Uuid,
    name: &str,
    last_seen_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "ServerlessFunctionInstance"
           ("projectId", "serverlessFunctionId", "instanceName", "lastSeenAt", version, "createdByActorType")
           VALUES ($1, $2, $3, $4, 1, 'System')"#,
    )
    .bind(project_id)
    .bind(function_id)
    .bind(name)
    .bind(last_seen_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// A function's instances and its status, after the sweep.
async fn after_sweep(
    pool: &PgPool,
    function_id: Uuid,
) -> Result<(Vec<String>, String), sqlx::Error> {
    let names: Vec<String> = sqlx::query_scalar(
        r#"SELECT "instanceName" FROM "ServerlessFunctionInstance"
           WHERE "serverlessFunctionId" = $1 AND "deletedAt" IS NULL ORDER BY "instanceName""#,
    )
    .bind(function_id)
    .fetch_all(pool)
    .await?;
    let status: String = sqlx::query_scalar(
        r#"SELECT "otelCollectorStatus" FROM "ServerlessFunction" WHERE _id = $1"#,
    )
    .bind(function_id)
    .fetch_one(pool)
    .await?;
    Ok((names, status))
}

#[tokio::test]
async fn a_function_that_scaled_to_zero_keeps_its_last_instances() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project_id = create_project(&pool).await?;
    let now = Utc::now();
    let minutes_ago = |minutes: i64| now - ChronoDuration::minutes(minutes);

    // Scaled to zero ten minutes ago, not yet past the disconnect threshold: its
    // environments were last sighted up to a fence window before it.
    let just_idle = create_function(&pool, project_id, "just-idle", minutes_ago(10)).await?;
    record_instance(&pool, project_id, just_idle, "env-a", minutes_ago(12)).await?;
    record_instance(&pool, project_id, just_idle, "env-b", minutes_ago(14)).await?;

    // Scaled to zero two hours ago: silent past the threshold, it is disconnected.
    let long_idle = create_function(&pool, project_id, "long-idle", minutes_ago(120)).await?;
    record_instance(&pool, project_id, long_idle, "env-c", minutes_ago(123)).await?;

    // Scaled to zero, while telemetry that names no environment (the platform's own
    // metrics) keeps the function's row fresh: none of its instances is fresh, and the
    // guard keeps them all.
    let kept_alive = create_function(&pool, project_id, "kept-alive", now).await?;
    record_instance(&pool, project_id, kept_alive, "env-d", minutes_ago(30)).await?;
    record_instance(&pool, project_id, kept_alive, "env-e", minutes_ago(40)).await?;

    // A function that runs: the environment it recycled goes, the warm one stays.
    let running = create_function(&pool, project_id, "running", now).await?;
    record_instance(&pool, project_id, running, "env-recycled", minutes_ago(30)).await?;
    record_instance(&pool, project_id, running, "env-warm", minutes_ago(1)).await?;

    run_job(&deps, JOB, JobDeadline::none()).await?;

    assert_eq!(
        after_sweep(&pool, just_idle).await?,
        (
            vec!["env-a".to_string(), "env-b".to_string()],
            "connected".to_string()
        )
    );
    assert_eq!(
        after_sweep(&pool, long_idle).await?,
        (vec!["env-c".to_string()], "disconnected".to_string())
    );
    assert_eq!(
        after_sweep(&pool, kept_alive).await?,
        (
            vec!["env-d".to_string(), "env-e".to_string()],
            "connected".to_string()
        )
    );
    assert_eq!(
        after_sweep(&pool, running).await?,
        (vec!["env-warm".to_string()], "connected".to_string())
    );

    // A second run, later on the same data, changes nothing more.
    run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(
        after_sweep(&pool, kept_alive).await?,
        (
            vec!["env-d".to_string(), "env-e".to_string()],
            "connected".to_string()
        )
    );
    assert_eq!(
        after_sweep(&pool, long_idle).await?,
        (vec!["env-c".to_string()], "disconnected".to_string())
    );
    Ok(())
}
