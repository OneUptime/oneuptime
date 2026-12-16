//! Imports of discovered hosts run as jobs, and their backstop
//! (`NetworkDeviceDiscovery:RunDiscoveryImports`, `NetworkDeviceDiscovery:SweepDiscoveryImports`),
//! as Node's `DiscoveryImportRunner.sweep` pins it: an import whose worker died is picked up
//! again where it stopped, making nothing twice, up to three times; then, and for one that
//! never started, it is failed saying what was kept.

use crate::support::{deps, keyless, run_job, TestResult};
use ou_domain_core::infra_jobs::discovery_imports::{
    run_project_imports, IMPORT_STOPPED_TOO_OFTEN_MESSAGE, IMPORT_WAITED_TOO_LONG_MESSAGE,
    SWEEP_DISCOVERY_IMPORTS,
};
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

async fn project(conn: &mut PgConnection) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version") VALUES ('Network', 'network-' || gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(conn)
    .await
}

/// An import of `project`, `status`, picked up `resumes` times, created and written minutes ago.
async fn insert_import(
    conn: &mut PgConnection,
    project: Uuid,
    status: &str,
    resumes: i32,
    created_minutes_ago: i32,
    updated_minutes_ago: i32,
    settings: serde_json::Value,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkDeviceDiscoveryImport" ("projectId", "status", "settings", "hosts",
             "results", "progress", "resumeCount", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3,
             '[{"ipAddress": "10.0.0.1", "sysName": "core-1"}, {"ipAddress": "10.0.0.2"}]'::jsonb,
             '{}'::jsonb, '{"total": 2, "processed": 0}'::jsonb, $4, 1,
             now() - make_interval(mins => $5::int), now() - make_interval(mins => $6::int))
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(status)
    .bind(settings)
    .bind(resumes)
    .bind(created_minutes_ago)
    .bind(updated_minutes_ago)
    .fetch_one(conn)
    .await
}

async fn import_row(
    pool: &PgPool,
    import: Uuid,
) -> Result<(String, i32, Option<String>), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "status", "resumeCount", "error" FROM "NetworkDeviceDiscoveryImport" WHERE "_id" = $1"#,
    )
    .bind(import)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn a_stalled_import_is_picked_up_again_a_few_times_then_failed() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let mut conn = keyless(&db).await?;
    let project = project(&mut conn).await?;
    let settings = json!({"source": "discoveredDevices", "alerting": "None"});
    // Its worker died ten minutes ago.
    let stalled = insert_import(&mut conn, project, "Running", 0, 15, 10, settings.clone()).await?;
    // Still writing: a live import is left alone.
    let live = insert_import(&mut conn, project, "Running", 0, 15, 1, settings.clone()).await?;
    // Picked up three times already, and stalled again.
    let doomed = insert_import(&mut conn, project, "Running", 3, 60, 10, settings.clone()).await?;
    // Never started, for seven hours.
    let forgotten = insert_import(
        &mut conn,
        project,
        "Queued",
        0,
        7 * 60,
        7 * 60,
        settings.clone(),
    )
    .await?;
    // Never started, for ten minutes: its job is queued again.
    let waiting = insert_import(&mut conn, project, "Queued", 0, 10, 10, settings).await?;
    run_job(&deps(&pool), SWEEP_DISCOVERY_IMPORTS).await??;
    assert_eq!(
        import_row(&pool, stalled).await?,
        ("Queued".to_string(), 1, None)
    );
    assert_eq!(
        import_row(&pool, live).await?,
        ("Running".to_string(), 0, None)
    );
    assert_eq!(
        import_row(&pool, doomed).await?,
        (
            "Failed".to_string(),
            3,
            Some(IMPORT_STOPPED_TOO_OFTEN_MESSAGE.to_string())
        )
    );
    assert_eq!(
        import_row(&pool, forgotten).await?,
        (
            "Failed".to_string(),
            0,
            Some(IMPORT_WAITED_TOO_LONG_MESSAGE.to_string())
        )
    );
    assert_eq!(import_row(&pool, waiting).await?.0, "Queued");
    let queued: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "ou_jobs" WHERE "payload" ->> 'jobName' = 'NetworkDeviceDiscovery:RunDiscoveryImports'
             AND "payload" -> 'data' ->> 'projectId' = $1"#,
    )
    .bind(project.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(queued, 1, "one job for the project");

    // The project's job runs its imports, the one picked up again included: what it made
    // before its worker died is found, not made twice.
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname", "version")
           VALUES ($1, 'core-1', 'core-1-' || gen_random_uuid(), '10.0.0.1', 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let ran = run_project_imports(&pool, Some(project)).await?;
    assert_eq!(ran, 2, "the stalled import and the waiting one");
    assert_eq!(import_row(&pool, stalled).await?.0, "Completed");
    let hosts: Vec<String> = sqlx::query_scalar(
        r#"SELECT "hostname" FROM "NetworkDevice" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "hostname""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(hosts, vec!["10.0.0.1", "10.0.0.2"], "each address once");
    Ok(())
}
