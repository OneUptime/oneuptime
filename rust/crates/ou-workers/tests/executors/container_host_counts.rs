//! `Docker:CleanupStaleResources` and `Podman:CleanupStaleResources` refresh each
//! connected host's container counts after they prune its inventory, as Node's
//! `refreshContainerCountsForHosts` did: the hosts list reads `containersRunning`,
//! `containersStopped` and `containersPaused`, which nothing else writes.

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_workers::execution::JobDeadline;
use sqlx::PgPool;
use uuid::Uuid;

async fn create_project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, $1, $2) RETURNING _id"#,
    )
    .bind(name)
    .bind(format!("proj-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// A connected host of `table` that the list says runs `running` containers.
async fn create_host(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    name: &str,
    running: i32,
    last_seen_at: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    let sql = format!(
        r#"INSERT INTO "{table}"
           (version, "projectId", name, slug, "hostIdentifier", "otelCollectorStatus",
            "lastSeenAt", "containersRunning")
           VALUES (1, $1, $2, $3, $2, 'connected', $4, $5) RETURNING _id"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{}", Uuid::new_v4().simple()))
        .bind(last_seen_at)
        .bind(running)
        .fetch_one(pool)
        .await
}

struct Row<'a> {
    project_id: Uuid,
    kind: &'a str,
    name: &'a str,
    state: Option<&'a str>,
    last_seen_at: DateTime<Utc>,
    deleted: bool,
}

async fn create_resource(
    pool: &PgPool,
    table: &str,
    host_column: &str,
    host_id: Uuid,
    row: Row<'_>,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"INSERT INTO "{table}"
           (version, "projectId", "{host_column}", kind, name, state, "lastSeenAt", "deletedAt")
           VALUES (1, $1, $2, $3, $4, $5, $6, CASE WHEN $7 THEN now() ELSE NULL END)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(row.project_id)
        .bind(host_id)
        .bind(row.kind)
        .bind(row.name)
        .bind(row.state)
        .bind(row.last_seen_at)
        .bind(row.deleted)
        .execute(pool)
        .await?;
    Ok(())
}

async fn counts(pool: &PgPool, table: &str, host_id: Uuid) -> Result<(i32, i32, i32), sqlx::Error> {
    let sql = format!(
        r#"SELECT "containersRunning", "containersStopped", "containersPaused"
           FROM "{table}" WHERE _id = $1"#
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(host_id)
        .fetch_one(pool)
        .await
}

/// Each runtime's host, with containers in every state, a stale one the prune
/// takes, rows that are no container of the host's project, and a host whose
/// containers all went.
async fn the_hosts_count_their_live_containers_by_state(
    pool: &PgPool,
    job: &str,
    host_table: &str,
    resource_table: &str,
    host_column: &str,
) -> TestResult {
    let (deps, _cache) = deps(pool, Vec::new());
    let project_id = create_project(pool, "Container counts").await?;
    let other_project = create_project(pool, "Another project").await?;
    let now = Utc::now();
    let fresh = now - ChronoDuration::minutes(1);

    let host = create_host(pool, host_table, project_id, "busy-host", 0, now).await?;
    for (name, state) in [
        ("web", "running"),
        ("api", "Running"),
        ("migrate", "exited"),
        ("crashed", "dead"),
        ("queued", "created"),
        ("held", "paused"),
        ("restarting", "restarting"),
    ] {
        create_resource(
            pool,
            resource_table,
            host_column,
            host,
            Row {
                project_id,
                kind: "Container",
                name,
                state: Some(state),
                last_seen_at: fresh,
                deleted: false,
            },
        )
        .await?;
    }
    // Pruned before the count: last seen long before the host's last report.
    create_resource(
        pool,
        resource_table,
        host_column,
        host,
        Row {
            project_id,
            kind: "Container",
            name: "gone",
            state: Some("running"),
            last_seen_at: now - ChronoDuration::hours(2),
            deleted: false,
        },
    )
    .await?;
    // Not counted: an image, an archived container, another project's row.
    for (row_project, kind, name, deleted) in [
        (project_id, "Image", "postgres:16", false),
        (project_id, "Container", "archived", true),
        (other_project, "Container", "foreign", false),
    ] {
        create_resource(
            pool,
            resource_table,
            host_column,
            host,
            Row {
                project_id: row_project,
                kind,
                name,
                state: Some("running"),
                last_seen_at: fresh,
                deleted,
            },
        )
        .await?;
    }

    // A host whose list still says it runs five, with nothing left.
    let emptied = create_host(pool, host_table, project_id, "emptied-host", 5, now).await?;

    run_job(&deps, job, JobDeadline::none()).await?;

    assert_eq!(
        counts(pool, host_table, host).await?,
        (2, 3, 1),
        "running is running in any case; exited, dead and created are stopped; paused is \
         paused; restarting is none of them"
    );
    assert_eq!(counts(pool, host_table, emptied).await?, (0, 0, 0));

    let pruned: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT NOT EXISTS(SELECT 1 FROM "{resource_table}" WHERE name = 'gone')"#
    )))
    .fetch_one(pool)
    .await?;
    assert!(
        pruned,
        "the stale container is pruned before the hosts are counted"
    );

    // Counts that did not change are not written again.
    let version_before: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT version FROM "{host_table}" WHERE _id = $1"#
    )))
    .bind(host)
    .fetch_one(pool)
    .await?;
    run_job(&deps, job, JobDeadline::none()).await?;
    let version_after: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT version FROM "{host_table}" WHERE _id = $1"#
    )))
    .bind(host)
    .fetch_one(pool)
    .await?;
    assert_eq!(version_after, version_before);
    Ok(())
}

#[tokio::test]
async fn docker_cleanup_refreshes_each_hosts_container_counts() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    the_hosts_count_their_live_containers_by_state(
        &pool,
        "Docker:CleanupStaleResources",
        "DockerHost",
        "DockerResource",
        "dockerHostId",
    )
    .await
}

#[tokio::test]
async fn podman_cleanup_refreshes_each_hosts_container_counts() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    the_hosts_count_their_live_containers_by_state(
        &pool,
        "Podman:CleanupStaleResources",
        "PodmanHost",
        "PodmanResource",
        "podmanHostId",
    )
    .await
}
