//! What a cluster's and a resource's own AI settings let OneUptime AI run there, over a real
//! PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): a command is queued for an AI agent only while the setting it
//! needs is on, so turning AI off stops a run at its next command.

use ou_ai::toolbox::{EnqueueKubectlJobRequest, EnqueueResourceCommandJobRequest};
use ou_ai::{enqueue_kubectl_job, enqueue_resource_command_job};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A cluster and a Docker host with their agents connected, in one project.
struct Reached {
    project: Uuid,
    cluster: Uuid,
    host: Uuid,
}

async fn reached(pool: &PgPool) -> TestResult<Reached> {
    let project = Uuid::new_v4();
    let cluster = Uuid::new_v4();
    let host = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug, "enableAi") VALUES ($1, 1, 'Acme', 'acme', TRUE)"#)
        .bind(project)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" (_id, version, "projectId", name, slug, "clusterIdentifier")
           VALUES ($1, 1, $2, 'prod', 'prod', 'prod')"#,
    )
    .bind(cluster)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt")
           VALUES (1, $1, $2, 'connected', now())"#,
    )
    .bind(project)
    .bind(cluster)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DockerHost" (_id, version, "projectId", name, slug, "hostIdentifier")
           VALUES ($1, 1, $2, 'web-1', 'web-1', 'web-1')"#,
    )
    .bind(host)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt")
           VALUES (1, $1, 'DockerHost', $2, 'web-1', 'connected', now())"#,
    )
    .bind(project)
    .bind(host)
    .execute(pool)
    .await?;
    Ok(Reached {
        project,
        cluster,
        host,
    })
}

/// A run of `run_type` in the project.
async fn run(pool: &PgPool, project: Uuid, run_type: &str) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status)
           VALUES (1, $1, $2, 'Running') RETURNING "_id""#,
    )
    .bind(project)
    .bind(run_type)
    .fetch_one(pool)
    .await?)
}

/// Sets both the cluster's and the host's AI settings.
async fn set(pool: &PgPool, at: &Reached, investigation: bool, mode: &str) -> TestResult {
    for (table, id) in [("KubernetesCluster", at.cluster), ("DockerHost", at.host)] {
        let sql = format!(
            r#"UPDATE "{table}" SET "isAiInvestigationEnabled" = $2, "aiRemediationMode" = $3 WHERE _id = $1"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(investigation)
            .bind(mode)
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// Queues a command on the cluster, as `origin` and for the run `ai_run`.
async fn on_cluster(
    pool: &PgPool,
    at: &Reached,
    origin: &str,
    ai_run: Option<Uuid>,
) -> Result<Uuid, String> {
    enqueue_kubectl_job(
        pool,
        EnqueueKubectlJobRequest {
            project_id: at.project,
            cluster_id: at.cluster,
            command: "kubectl get pods".to_string(),
            origin: origin.to_string(),
            tier: "Read".to_string(),
            ai_run_id: ai_run,
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes: origin == "AiRemediation",
        },
    )
    .await
    .map(|job| job.job_id)
}

/// Queues a command on the Docker host, as `origin` and for the run `ai_run`.
async fn on_host(
    pool: &PgPool,
    at: &Reached,
    origin: &str,
    ai_run: Option<Uuid>,
) -> Result<Uuid, String> {
    enqueue_resource_command_job(
        pool,
        EnqueueResourceCommandJobRequest {
            project_id: at.project,
            resource_type: "DockerHost".to_string(),
            resource_id: at.host,
            command: "docker ps".to_string(),
            origin: origin.to_string(),
            tier: "Read".to_string(),
            ai_run_id: ai_run,
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes: origin == "AiRemediation",
        },
    )
    .await
    .map(|job| job.job_id)
}

async fn queued(pool: &PgPool) -> TestResult<i64> {
    Ok(sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunnerJob""#)
        .fetch_one(pool)
        .await?)
}

#[tokio::test]
async fn an_ai_command_is_queued_only_while_the_setting_it_needs_is_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let at = reached(&pool).await?;
    let investigation = Some(run(&pool, at.project, "Investigation").await?);
    let planning = Some(run(&pool, at.project, "RemediationExecution").await?);

    // Investigation off and fixes off: nothing is run, whoever asks for it.
    set(&pool, &at, false, "Disabled").await?;
    for (origin, ai_run, on_the_cluster, on_the_host) in [
        (
            "AiInvestigation",
            investigation,
            "\"Investigate with kubectl\" is turned off for cluster \"prod\", so this investigation command was not enqueued.",
            "AI investigation is turned off for Docker host \"web-1\", so this investigation command was not enqueued.",
        ),
        (
            "AiInvestigation",
            None,
            "\"Investigate with kubectl\" is turned off for cluster \"prod\", so this investigation command was not enqueued.",
            "AI investigation is turned off for Docker host \"web-1\", so this investigation command was not enqueued.",
        ),
        (
            "AiInvestigation",
            planning,
            "AI fixes are turned off for cluster \"prod\", so this kubectl command was not enqueued.",
            "AI fixes are turned off for Docker host \"web-1\", so this command was not enqueued.",
        ),
        (
            "AiRemediation",
            planning,
            "AI fixes are turned off for cluster \"prod\", so this kubectl command was not enqueued.",
            "AI fixes are turned off for Docker host \"web-1\", so this command was not enqueued.",
        ),
    ] {
        assert_eq!(
            on_cluster(&pool, &at, origin, ai_run).await,
            Err(on_the_cluster.to_string())
        );
        assert_eq!(
            on_host(&pool, &at, origin, ai_run).await,
            Err(on_the_host.to_string())
        );
    }
    assert_eq!(queued(&pool).await?, 0);

    // Investigation on, fixes off: it looks, and fixes nothing.
    set(&pool, &at, true, "Disabled").await?;
    on_cluster(&pool, &at, "AiInvestigation", investigation).await?;
    on_host(&pool, &at, "AiInvestigation", investigation).await?;
    assert!(on_cluster(&pool, &at, "AiRemediation", planning)
        .await
        .is_err());
    assert!(on_host(&pool, &at, "AiRemediation", planning)
        .await
        .is_err());
    assert_eq!(queued(&pool).await?, 2);

    // Fixes on, investigation off: a fix is planned and made, and nothing else looks.
    set(&pool, &at, false, "RequireApproval").await?;
    on_cluster(&pool, &at, "AiRemediation", planning).await?;
    on_host(&pool, &at, "AiInvestigation", planning).await?;
    assert!(on_host(&pool, &at, "AiInvestigation", investigation)
        .await
        .is_err());
    assert_eq!(queued(&pool).await?, 4);
    Ok(())
}
