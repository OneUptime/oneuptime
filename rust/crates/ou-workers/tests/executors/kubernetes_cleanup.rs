//! `Kubernetes:CleanupStaleResources` marks a cluster's inventory changed when it
//! prunes the cluster's objects, as Node's `deleteStaleForCluster` did, so the
//! cluster's compliance is scored again, and the cluster's own row says how many are
//! left; a cluster it prunes nothing of is left as it was.

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_workers::execution::JobDeadline;
use sqlx::PgPool;
use uuid::Uuid;

async fn create_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Clusters', $1) RETURNING _id"#,
    )
    .bind(format!("proj-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

async fn create_cluster(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    now: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster"
             (version, "projectId", name, slug, "clusterIdentifier", "otelCollectorStatus",
              "lastSeenAt", "complianceSummaryRefreshedAt", "complianceSummaryDueAt")
           VALUES (1, $1, $2, $3, $2, 'connected', $4, $5, $6) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("{name}-{}", Uuid::new_v4().simple()))
    .bind(now)
    .bind(now - ChronoDuration::hours(1))
    .bind(now + ChronoDuration::hours(6))
    .fetch_one(pool)
    .await
}

async fn create_object(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    name: &str,
    last_seen_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "KubernetesResource"
             (version, "projectId", "kubernetesClusterId", kind, "namespaceKey", name, "lastSeenAt")
           VALUES (1, $1, $2, 'Pod', 'shop', $3, $4)"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(name)
    .bind(last_seen_at)
    .execute(pool)
    .await?;
    Ok(())
}

type Marks = (Option<DateTime<Utc>>, Option<DateTime<Utc>>, Option<i32>);

/// When the cluster's inventory changed, when its compliance is due, and how many pods its row
/// says it holds.
async fn marks(pool: &PgPool, cluster_id: Uuid) -> Result<Marks, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "inventoryChangedAt", "complianceSummaryDueAt", "podCount"
             FROM "KubernetesCluster"
            WHERE _id = $1"#,
    )
    .bind(cluster_id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn pruning_a_clusters_objects_marks_its_inventory_changed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project_id = create_project(&pool).await?;
    let now = Utc::now();

    let pruned = create_cluster(&pool, project_id, "pruned", now).await?;
    create_object(
        &pool,
        project_id,
        pruned,
        "web-0",
        now - ChronoDuration::minutes(1),
    )
    .await?;
    create_object(
        &pool,
        project_id,
        pruned,
        "gone-0",
        now - ChronoDuration::hours(2),
    )
    .await?;

    let untouched = create_cluster(&pool, project_id, "untouched", now).await?;
    create_object(
        &pool,
        project_id,
        untouched,
        "api-0",
        now - ChronoDuration::minutes(1),
    )
    .await?;
    let untouched_before = marks(&pool, untouched).await?;

    let started = Utc::now();
    run_job(
        &deps,
        "Kubernetes:CleanupStaleResources",
        JobDeadline::none(),
    )
    .await?;

    let gone: bool = sqlx::query_scalar(
        r#"SELECT NOT EXISTS(SELECT 1 FROM "KubernetesResource" WHERE name = 'gone-0')"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(gone, "the stale object is pruned");

    let (changed_at, due_at, pods) = marks(&pool, pruned).await?;
    assert_eq!(pods, Some(1), "web-0 is left");
    let changed_at = changed_at.ok_or("the pruned cluster's inventory is not marked changed")?;
    assert!(changed_at >= started - ChronoDuration::seconds(5));
    // Scored an hour ago: due again now, not at the six hours it was due.
    let due_at = due_at.ok_or("no due time")?;
    assert!(
        due_at <= Utc::now() + ChronoDuration::seconds(5),
        "compliance is due again now: {due_at}"
    );

    assert_eq!(
        marks(&pool, untouched).await?,
        untouched_before,
        "a cluster nothing was pruned of is left as it was"
    );
    Ok(())
}
