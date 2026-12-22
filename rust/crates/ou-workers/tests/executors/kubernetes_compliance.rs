//! `Kubernetes:RefreshComplianceSummaries` (#14503): each cluster that is due is scored
//! against its hardening frameworks from its inventory and its summary kept on its
//! record, the one due longest first; a cluster that is not due, or archived, is left as
//! it is, and a change made while a cluster is scored keeps it due.

use crate::fixtures::{deps, run_job, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_kubernetes::compliance::cluster_compliance::KubernetesComplianceCluster;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::kubernetes_compliance::{read_change_mark, read_compliance, store_summary};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const JOB: &str = "Kubernetes:RefreshComplianceSummaries";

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
    due_at: DateTime<Utc>,
    is_archived: bool,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster"
             (version, "projectId", name, slug, "clusterIdentifier", "otelCollectorStatus",
              "lastSeenAt", "complianceSummaryDueAt", "isArchived")
           VALUES (1, $1, $2, $3, $2, 'connected', NOW(), $4, $5) RETURNING _id"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("{name}-{}", Uuid::new_v4().simple()))
    .bind(due_at)
    .bind(is_archived)
    .fetch_one(pool)
    .await
}

/// A pod that shares its node's network, stored as the ingest stores it.
async fn create_host_network_pod(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
) -> Result<(), sqlx::Error> {
    let security = ou_kubernetes::pod_security::read_pod_security(
        &ou_kubernetes::plain::Plain::from_json(&json!({
            "hostNetwork": true,
            "containers": [{ "name": "agent" }],
        })),
        &serde_json::Map::new(),
    );
    sqlx::query(
        r#"INSERT INTO "KubernetesResource"
             (version, "projectId", "kubernetesClusterId", kind, "namespaceKey", name, spec,
              "ownerReferences", "lastSeenAt")
           VALUES (1, $1, $2, 'Pod', 'ops', 'node-agent-x2k9z', $3, $4, NOW())"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(json!({
        "serviceAccountName": "agent",
        "containers": [{ "name": "agent", "image": "registry.example.com/agent:2" }],
        "security": security,
    }))
    .bind(json!({ "items": [{ "kind": "DaemonSet", "name": "node-agent", "uid": "ds-1" }] }))
    .execute(pool)
    .await?;
    Ok(())
}

type SummaryRow = (Option<Value>, Option<DateTime<Utc>>, DateTime<Utc>);

async fn summary_of(pool: &PgPool, cluster_id: Uuid) -> Result<SummaryRow, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "complianceSummary", "complianceSummaryRefreshedAt", "complianceSummaryDueAt"
           FROM "KubernetesCluster" WHERE "_id" = $1"#,
    )
    .bind(cluster_id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn a_due_cluster_is_scored_and_its_summary_kept_and_no_other_is_touched() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project_id = create_project(&pool).await?;
    let now = Utc::now();
    let due = create_cluster(
        &pool,
        project_id,
        "due",
        now - ChronoDuration::hours(1),
        false,
    )
    .await?;
    create_host_network_pod(&pool, project_id, due).await?;
    let empty = create_cluster(
        &pool,
        project_id,
        "empty",
        now - ChronoDuration::minutes(1),
        false,
    )
    .await?;
    let later = create_cluster(
        &pool,
        project_id,
        "later",
        now + ChronoDuration::hours(2),
        false,
    )
    .await?;
    let archived = create_cluster(
        &pool,
        project_id,
        "archived",
        now - ChronoDuration::hours(3),
        true,
    )
    .await?;
    let untouched = [
        summary_of(&pool, later).await?,
        summary_of(&pool, archived).await?,
    ];

    let ran = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(ran.records_processed, 2, "{}", ran.summary);

    let (summary, refreshed_at, due_at) = summary_of(&pool, due).await?;
    let summary = summary.ok_or("the due cluster has no summary")?;
    assert!(refreshed_at.is_some_and(|at| at >= now - ChronoDuration::seconds(5)));
    // Nothing changed while it was scored: due again by its max age, spread over an hour.
    assert!(due_at > now + ChronoDuration::hours(4), "{due_at}");
    assert!(due_at < now + ChronoDuration::hours(7), "{due_at}");
    assert_eq!(summary["podCount"], 1);
    let baseline = summary["frameworks"]
        .as_array()
        .and_then(|frameworks| {
            frameworks
                .iter()
                .find(|framework| framework["framework"] == "PSS Baseline")
        })
        .ok_or("no Baseline in the summary")?;
    // The host network is what Baseline's host namespaces control refuses.
    assert_eq!(
        baseline["failingControls"].as_array().map(Vec::len),
        Some(1),
        "{baseline}"
    );
    assert_eq!(baseline["failingControls"][0]["failingCount"], 1);
    assert_eq!(baseline["workloadsEvaluated"], 1);
    assert_eq!(baseline["workloadsPassing"], 0);

    let (summary, refreshed_at, _) = summary_of(&pool, empty).await?;
    assert!(refreshed_at.is_some());
    assert_eq!(summary.ok_or("no summary")?["podCount"], 0);

    assert_eq!(summary_of(&pool, later).await?, untouched[0]);
    assert_eq!(summary_of(&pool, archived).await?, untouched[1]);

    // Nothing is due any more.
    let ran = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(ran.records_processed, 0, "{}", ran.summary);
    Ok(())
}

#[tokio::test]
async fn a_run_past_its_deadline_leaves_what_is_due_for_the_next_one() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project_id = create_project(&pool).await?;
    let due_at = Utc::now() - ChronoDuration::hours(1);
    let cluster = create_cluster(&pool, project_id, "due", due_at, false).await?;
    let before = summary_of(&pool, cluster).await?;

    let deadline = JobDeadline::none();
    deadline.end(DeadlineReason::Timeout("time is up".to_string()));
    let ran = run_job(&deps, JOB, deadline).await?;
    assert_eq!(ran.records_processed, 0);
    assert!(
        ran.summary.contains("1 left for the next run"),
        "{}",
        ran.summary
    );
    assert_eq!(summary_of(&pool, cluster).await?, before);
    Ok(())
}

#[tokio::test]
async fn a_change_made_while_a_cluster_is_scored_keeps_it_due() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = create_project(&pool).await?;
    let now = Utc::now();
    let cluster = create_cluster(
        &pool,
        project_id,
        "busy",
        now - ChronoDuration::hours(1),
        false,
    )
    .await?;

    let mark = read_change_mark(&pool, cluster).await?;
    let compliance = read_compliance(
        &pool,
        project_id,
        cluster,
        KubernetesComplianceCluster {
            id: cluster.to_string(),
            name: "busy".to_string(),
            provider: None,
        },
        now,
    )
    .await?;
    // The agent sends a new object before the summary is written.
    sqlx::query(r#"UPDATE "KubernetesCluster" SET "inventoryChangedAt" = NOW() WHERE "_id" = $1"#)
        .bind(cluster)
        .execute(&pool)
        .await?;
    store_summary(&pool, cluster, &compliance, now, mark.as_deref()).await?;

    let (summary, refreshed_at, due_at) = summary_of(&pool, cluster).await?;
    assert!(summary.is_some());
    assert!(refreshed_at.is_some());
    // Still due: the change is scored by the next run.
    assert!(due_at <= now + ChronoDuration::minutes(15), "{due_at}");
    Ok(())
}
