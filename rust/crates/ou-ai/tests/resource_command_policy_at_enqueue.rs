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

/// An AWS account with its Cloud AI agent connected, AI investigation and fixes on.
async fn aws_account(pool: &PgPool) -> TestResult<(Uuid, Uuid)> {
    let project = Uuid::new_v4();
    let account = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug, "enableAi") VALUES ($1, 1, 'Acme', 'acme', TRUE)"#)
        .bind(project)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "CloudAccount" (_id, version, "projectId", name, "accountId", provider, "isAiInvestigationEnabled", "aiRemediationMode")
           VALUES ($1, 1, $2, 'prod', '123456789012', 'aws', TRUE, 'RequireApproval')"#,
    )
    .bind(account)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt")
           VALUES (1, $1, 'AwsAccount', $2, '123456789012', 'connected', now())"#,
    )
    .bind(project)
    .bind(account)
    .execute(pool)
    .await?;
    Ok((project, account))
}

async fn queue_on(
    pool: &PgPool,
    (project, resource): (Uuid, Uuid),
    resource_type: &str,
    command: &str,
    allow_writes: bool,
) -> Result<Uuid, String> {
    enqueue_resource_command_job(
        pool,
        EnqueueResourceCommandJobRequest {
            project_id: project,
            resource_type: resource_type.to_string(),
            resource_id: resource,
            command: command.to_string(),
            origin: if allow_writes {
                "AiRemediation"
            } else {
                "AiInvestigation"
            }
            .to_string(),
            tier: "Read".to_string(),
            ai_run_id: None,
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes,
        },
    )
    .await
    .map(|job| job.job_id)
}

async fn queued_payload(pool: &PgPool, job: Uuid) -> TestResult<Value> {
    Ok(
        sqlx::query_scalar(r#"SELECT payload FROM "RunnerJob" WHERE _id = $1"#)
            .bind(job)
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn a_cloud_command_is_one_operation_of_the_catalog_and_is_queued_as_the_policy_reads_it(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let at = aws_account(&pool).await?;
    let service = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";

    // A cloud CLI's words that delete or export something are no operation of the catalog.
    for (command, why) in [
        (
            "cloud logs delete-log-group --log-group-name prod",
            "cloud read-logs takes --filter, --minutes and --limit, not --log-group-name",
        ),
        (
            "cloud logs create-export-task --log-group-name prod --destination other-bucket",
            "not --log-group-name",
        ),
        (
            "cloud delete arn:aws:ecs:us-east-1:123456789012:service/prod/web",
            "deleting, terminating or purging anything is never available",
        ),
        (
            "cloud aws s3 ls",
            "cloud is not the aws CLI and never runs one",
        ),
    ] {
        let refused = queue_on(&pool, at, "AwsAccount", command, true).await;
        assert!(
            refused.as_ref().is_err_and(|error| error
                .starts_with("Refused by the AWS account command policy: ")
                && error.contains(why)),
            "{command}: {refused:?}"
        );
    }
    // A change is never queued for an investigation.
    let change = queue_on(
        &pool,
        at,
        "AwsAccount",
        &format!("cloud scale-out {service} --count 4"),
        false,
    )
    .await;
    assert!(
        change.as_ref().is_err_and(|error| error.contains("(SafeWrite) and this is a read-only investigation")),
        "{change:?}"
    );
    assert_eq!(queued(&pool).await?, 0);

    // What is queued is the command as the catalog writes it: the operation's own name, the
    // flags as --flag value.
    let read = queue_on(
        &pool,
        at,
        "AwsAccount",
        &format!("cloud events {service} --limit=5"),
        false,
    )
    .await?;
    let payload = queued_payload(&pool, read).await?;
    assert_eq!(payload["program"], "cloud");
    assert_eq!(
        payload["args"],
        serde_json::json!(["recent-events", service, "--limit", "5"])
    );
    assert_eq!(
        payload["command"],
        format!("cloud recent-events {service} --limit 5")
    );
    assert_eq!(payload["tier"], "Read");
    let fix = queue_on(
        &pool,
        at,
        "AwsAccount",
        "cloud stop-instance arn:aws:ec2:us-east-1:123456789012:instance/i-0123456789abcdef0",
        true,
    )
    .await?;
    assert_eq!(queued_payload(&pool, fix).await?["tier"], "RiskyWrite");
    Ok(())
}
