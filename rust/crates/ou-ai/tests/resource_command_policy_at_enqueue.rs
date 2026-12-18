//! A command for a resource AI agent is judged before it is queued, as Node's chokepoint judged it
//! (`InfrastructureInvestigationToolkit`, `ResourceCommandJobRunner`), over a real PostgreSQL
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): what the agent's
//! own policy denies is never queued, an investigation queues no change, and the job carries the
//! policy's tier, never the one it was asked with.

use ou_ai::enqueue_resource_command_job;
use ou_ai::toolbox::EnqueueResourceCommandJobRequest;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A Docker host with its agent connected, AI investigation and fixes on.
async fn docker_host(pool: &PgPool) -> TestResult<(Uuid, Uuid)> {
    let project = Uuid::new_v4();
    let host = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug, "enableAi") VALUES ($1, 1, 'Acme', 'acme', TRUE)"#)
        .bind(project)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "DockerHost" (_id, version, "projectId", name, slug, "hostIdentifier", "isAiInvestigationEnabled", "aiRemediationMode")
           VALUES ($1, 1, $2, 'web-1', 'web-1', 'web-1', TRUE, 'RequireApproval')"#,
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
    Ok((project, host))
}

/// Queues `command` on the host: an investigation's read, or (`allow_writes`) a fix's change.
async fn queue(
    pool: &PgPool,
    (project, host): (Uuid, Uuid),
    command: &str,
    tier: &str,
    allow_writes: bool,
) -> Result<Uuid, String> {
    enqueue_resource_command_job(
        pool,
        EnqueueResourceCommandJobRequest {
            project_id: project,
            resource_type: "DockerHost".to_string(),
            resource_id: host,
            command: command.to_string(),
            origin: if allow_writes {
                "AiRemediation"
            } else {
                "AiInvestigation"
            }
            .to_string(),
            tier: tier.to_string(),
            ai_run_id: None,
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes,
        },
    )
    .await
    .map(|job| job.job_id)
}

async fn queued_tier(pool: &PgPool, job: Uuid) -> TestResult<Option<String>> {
    let payload: Value = sqlx::query_scalar(r#"SELECT payload FROM "RunnerJob" WHERE _id = $1"#)
        .bind(job)
        .fetch_one(pool)
        .await?;
    Ok(payload["tier"].as_str().map(str::to_string))
}

async fn queued(pool: &PgPool) -> TestResult<i64> {
    Ok(sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunnerJob""#)
        .fetch_one(pool)
        .await?)
}

#[tokio::test]
async fn a_resource_command_is_judged_by_its_agents_policy_before_it_is_queued() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let at = docker_host(&pool).await?;

    // What the agent's policy denies is never queued, whatever tier it was asked with.
    for command in [
        "docker inspect --type container --format '{{json .Config.Env}}' web",
        "docker exec web cat /run/secrets/db",
        "docker -H tcp://203.0.113.9:2375 ps",
    ] {
        let refused = queue(&pool, at, command, "Read", false).await;
        assert!(
            refused.as_ref().is_err_and(|error| error
                .starts_with("Refused by the Docker host command policy: ")
                && error.ends_with(". Nothing was run.")),
            "{command}: {refused:?}"
        );
    }

    // An investigation reads: a change is not queued for it, even asked as a read.
    let change = queue(&pool, at, "docker restart web", "Read", false).await;
    assert_eq!(
        change,
        Err("\"docker restart web\" would change this Docker host (SafeWrite) and this is a read-only investigation, so it was NOT run. If a change is the fix, put it in your Suggested next steps for a human.".to_string())
    );
    assert_eq!(queued(&pool).await?, 0);

    // A read is queued as one; a fix's change carries the policy's tier, not the caller's.
    let read = queue(&pool, at, "docker ps", "Read", false).await?;
    assert_eq!(queued_tier(&pool, read).await?.as_deref(), Some("Read"));
    let fix = queue(&pool, at, "docker restart web", "Read", true).await?;
    assert_eq!(queued_tier(&pool, fix).await?.as_deref(), Some("SafeWrite"));
    assert_eq!(queued(&pool).await?, 2);
    Ok(())
}
