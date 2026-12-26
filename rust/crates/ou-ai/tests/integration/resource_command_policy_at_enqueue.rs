//! A command for an AI agent is judged before it is queued, as Node's chokepoints judged it
//! (`KubectlInvestigationToolkit`, `InfrastructureInvestigationToolkit`, `RunnerJobService`), over
//! a real PostgreSQL (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`):
//! what the agent's own policy denies is never queued, an investigation queues no change, and the
//! job carries the command and the tier as the policy reads them.

use ou_ai::toolbox::{EnqueueKubectlJobRequest, EnqueueResourceCommandJobRequest};
use ou_ai::{enqueue_kubectl_job, enqueue_resource_command_job};
use serde_json::{json, Value};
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

    // What the agent's policy denies is never queued.
    for command in [
        "docker inspect --type container --format '{{json .Config.Env}}' web",
        "docker exec web cat /run/secrets/db",
        "docker -H tcp://203.0.113.9:2375 ps",
    ] {
        let refused = queue(&pool, at, command, false).await;
        assert!(
            refused.as_ref().is_err_and(|error| error
                .starts_with("Refused by the Docker host command policy: ")
                && error.ends_with(". Nothing was run.")),
            "{command}: {refused:?}"
        );
    }

    // An investigation reads: a change is not queued for it.
    let change = queue(&pool, at, "docker restart web", false).await;
    assert_eq!(
        change,
        Err("\"docker restart web\" would change this Docker host (SafeWrite) and this is a read-only investigation, so it was NOT run. If a change is the fix, put it in your Suggested next steps for a human.".to_string())
    );
    assert_eq!(queued(&pool).await?, 0);

    // A read is queued as one, and a fix's change with the tier the policy gives it.
    let read = queue(&pool, at, "docker ps", false).await?;
    assert_eq!(queued_tier(&pool, read).await?.as_deref(), Some("Read"));
    let fix = queue(&pool, at, "docker restart web", true).await?;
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
        json!(["recent-events", service, "--limit", "5"])
    );
    assert_eq!(
        payload["displayCommand"],
        format!("cloud recent-events {service} --limit 5")
    );
    assert_eq!(payload["tier"], "Read");
    let instance = "arn:aws:ec2:us-east-1:123456789012:instance/i-0123456789abcdef0";
    list_in_inventory(&pool, at.1, instance).await?;
    let fix = queue_on(
        &pool,
        at,
        "AwsAccount",
        &format!("cloud stop-instance {instance}"),
        true,
    )
    .await?;
    assert_eq!(queued_payload(&pool, fix).await?["tier"], "RiskyWrite");
    Ok(())
}

/// Lists the resource `id` in the inventory of the account `account`.
async fn list_in_inventory(pool: &PgPool, account: Uuid, id: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier",
               "cloudResourceKind", "cloudProvider", "cloudAccountId", "providerResourceId",
               "cloudTags")
           SELECT 1, a."projectId", 'web', md5($2), md5($2), 'resource', a.provider,
                  a."accountId", $2, '{}'
             FROM "CloudAccount" a WHERE a."_id" = $1"#,
    )
    .bind(account)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn an_investigation_dry_runs_only_a_change_of_what_the_inventory_lists() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let at = aws_account(&pool).await?;
    let service = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";
    let dry_run = format!("cloud dry-run scale-out {service} --count 4");
    let refused = queue_on(&pool, at, "AwsAccount", &dry_run, false).await;
    assert_eq!(
        refused,
        Err(format!("The resource {service} is not in this AWS account's inventory, so OneUptime AI may not change it. One created since the last listing is listed within 30 minutes. Name the resource by its id exactly as query_cloud_resource lists it. Nothing was run."))
    );
    assert_eq!(queued(&pool).await?, 0);

    list_in_inventory(&pool, at.1, service).await?;
    let job = queue_on(&pool, at, "AwsAccount", &dry_run, false).await?;
    assert_eq!(
        queued_payload(&pool, job).await?["args"],
        json!(["dry-run", "scale-out", service, "--count", "4"])
    );
    Ok(())
}

/// A cluster and a host with their agents connected, AI investigation on.
async fn cluster_and_host(pool: &PgPool) -> TestResult<(Uuid, Uuid, Uuid)> {
    let (project, cluster, host) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug, "enableAi") VALUES ($1, 1, 'Acme', 'acme', TRUE)"#)
        .bind(project)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" (_id, version, "projectId", name, slug, "clusterIdentifier", "isAiInvestigationEnabled")
           VALUES ($1, 1, $2, 'prod', 'prod', 'prod', TRUE)"#,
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
        r#"INSERT INTO "Host" (_id, version, "projectId", name, slug, "hostIdentifier", "isAiInvestigationEnabled")
           VALUES ($1, 1, $2, 'web-1', 'web-1', 'web-1', TRUE)"#,
    )
    .bind(host)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt")
           VALUES (1, $1, 'Host', $2, 'web-1', 'connected', now())"#,
    )
    .bind(project)
    .bind(host)
    .execute(pool)
    .await?;
    Ok((project, cluster, host))
}

/// Queues what an investigation reads with kubectl.
async fn look_with_kubectl(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    command: &str,
) -> Result<Uuid, String> {
    enqueue_kubectl_job(
        pool,
        EnqueueKubectlJobRequest {
            project_id,
            cluster_id,
            command: command.to_string(),
            origin: "AiInvestigation".to_string(),
            ai_run_id: None,
            suggestion_id: None,
            timeout_in_ms: None,
            allow_writes: false,
        },
    )
    .await
    .map(|job| job.job_id)
}

#[tokio::test]
async fn a_read_with_a_quoted_argument_reaches_its_agent_in_whole_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, cluster, host) = cluster_and_host(&pool).await?;

    for (command, args) in [
        (
            "kubectl get events -n shop --sort-by='.lastTimestamp'",
            vec!["get", "events", "-n", "shop", "--sort-by=.lastTimestamp"],
        ),
        (
            "kubectl get pods -n shop -l 'app in (cart, checkout)'",
            vec!["get", "pods", "-n", "shop", "-l", "app in (cart, checkout)"],
        ),
        (
            r#"get pods -o jsonpath='{range .items[?(@.status.restarts>3)]}{.metadata.name}{"\n"}{end}'"#,
            vec![
                "get",
                "pods",
                "-o",
                r#"jsonpath={range .items[?(@.status.restarts>3)]}{.metadata.name}{"\n"}{end}"#,
            ],
        ),
        // A word like any other, where it names no Secret.
        (
            "kubectl logs deployment/secret-santa -n shop --tail=50",
            vec!["logs", "deployment/secret-santa", "-n", "shop", "--tail=50"],
        ),
    ] {
        let job = look_with_kubectl(&pool, project, cluster, command)
            .await
            .map_err(|error| format!("{command}: {error}"))?;
        let payload = queued_payload(&pool, job).await?;
        assert_eq!(payload["args"], json!(args), "{command}");
        assert_eq!(payload["tier"], "Read", "{command}");
        assert_eq!(payload["clusterIdentifier"], "prod");
        assert!(payload["displayCommand"]
            .as_str()
            .is_some_and(|shown| shown.starts_with("kubectl ")));
    }
    let journal = queue_on(
        &pool,
        (project, host),
        "Host",
        "journalctl -u nginx -g 'timeout|refused' -n 100",
        false,
    )
    .await?;
    let payload = queued_payload(&pool, journal).await?;
    assert_eq!(payload["program"], "journalctl");
    assert_eq!(
        payload["args"],
        json!(["-u", "nginx", "-g", "timeout|refused", "-n", "100"])
    );
    assert_eq!(
        payload["displayCommand"],
        "journalctl -u nginx -g 'timeout|refused' -n 100"
    );
    let so_far = queued(&pool).await?;

    // A shell's own characters are no part of a command, and the run is told what to do instead.
    for (command, why) in [
        (
            "kubectl get pods -n shop | grep cart",
            "Refused by the kubectl policy: The command contains a pipe (|): pipes and redirects are not supported; run one command.",
        ),
        (
            "kubectl get secrets -n shop",
            "Refused by the kubectl policy: ",
        ),
        (
            "kubectl delete pod cart-1 -n shop",
            "\"kubectl delete pod cart-1 -n shop\" would change the cluster (SafeWrite) and this is a read-only investigation, so it was NOT run.",
        ),
    ] {
        let refused = look_with_kubectl(&pool, project, cluster, command).await;
        assert!(
            refused.as_ref().is_err_and(|error| error.starts_with(why)),
            "{command}: {refused:?}"
        );
    }
    assert_eq!(queued(&pool).await?, so_far);
    Ok(())
}
