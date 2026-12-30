//! App Platforms: an environment's apps (`CloudApp`), the revisions each ran
//! (`CloudAppRevision`), its instances (`CloudResourceInstance`) with what they use, the
//! cloud resource an app runs as, and the deploys and rollbacks told of.

use crate::harness::{harness, says, text, Harness, TestResult};
use serde_json::{json, Value};
use uuid::Uuid;

const ENVIRONMENT: &str = r#"SELECT "_id", "name", "cloudPlatform", "cloudProvider", "cloudRegion",
      "cloudAccountId", "cloudResourceKind", "otelCollectorStatus"
    FROM "CloudResource" WHERE "projectId" = $1 AND "cloudResourceKind" = 'environment'"#;

const APP: &str = r#"SELECT "_id", "name", "groupName", "cloudPlatform", "serviceName", "image",
      "revisionAttribute", "currentRevision", "previousRevision", "providerResourceId",
      "telemetryAttributes", "platformCloudResourceId",
      "tracesLastReceivedAt" IS NOT NULL AS "traces", "logsLastReceivedAt" IS NOT NULL AS "logs",
      "metricsLastReceivedAt" IS NOT NULL AS "metrics"
    FROM "CloudApp" WHERE "projectId" = $1"#;

const INSTANCES: &str = r#"SELECT i."instanceName", i."revision", a."name" AS "app",
      i."latestCpuPercent"::float8, i."latestMemoryBytes"
    FROM "CloudResourceInstance" i LEFT JOIN "CloudApp" a ON a."_id" = i."cloudAppId"
    WHERE i."projectId" = $1 ORDER BY i."instanceName""#;

/// The lines of the environment's feed an app's revisions write: all but the one that says
/// telemetry added the environment.
const FEED: &str = r#"SELECT "_id", "cloudResourceFeedEventType", "feedInfoInMarkdown", "displayColor"
    FROM "CloudResourceFeed"
    WHERE "projectId" = $1 AND "cloudResourceFeedEventType" <> 'CloudResourceCreated'
    ORDER BY "createdAt""#;

/// The lines that say telemetry added a cloud resource.
const CREATED: &str = r#"SELECT "cloudResourceFeedEventType", "feedInfoInMarkdown"
    FROM "CloudResourceFeed"
    WHERE "projectId" = $1 AND "cloudResourceFeedEventType" = 'CloudResourceCreated'"#;

/// An ECS task's own resource, running `revision` of the checkout task definition.
fn task<'a>(revision: &'a str, arn: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("cloud.provider", "aws"),
        ("cloud.platform", "aws_ecs"),
        ("cloud.account.id", "123456789012"),
        ("cloud.region", "us-east-1"),
        (
            "aws.ecs.cluster.arn",
            "arn:aws:ecs:us-east-1:123456789012:cluster/production",
        ),
        ("aws.ecs.task.family", "checkout"),
        ("aws.ecs.task.revision", revision),
        ("aws.ecs.task.arn", arn),
        ("service.name", "checkout-api"),
        ("service.version", "1.4.2"),
        ("container.image.name", "registry/checkout"),
        ("container.image.tag", "1.4.2"),
    ]
}

const TASK_A: &str = "arn:aws:ecs:us-east-1:123456789012:task/production/aaaa";
const TASK_B: &str = "arn:aws:ecs:us-east-1:123456789012:task/production/bbbb";

/// The revision `revision` was last heard of `minutes` ago.
async fn age_revision(h: &Harness, revision: &str, minutes: i32) -> TestResult {
    sqlx::query(
        r#"UPDATE "CloudAppRevision" SET "lastSeenAt" = now() - make_interval(mins => $2)
           WHERE "projectId" = $1::uuid AND "revision" = $3"#,
    )
    .bind(&h.project_id)
    .bind(minutes)
    .bind(revision)
    .execute(&h.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn an_app_its_revisions_and_its_instances_are_kept_from_its_telemetry() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    h.span(&task("42", TASK_A)).await?;
    let environment = h.row(ENVIRONMENT).await?;
    says(
        &environment,
        &json!({
            "name": "AWS ECS · us-east-1 · 123456789012", "cloudPlatform": "aws_ecs",
            "cloudProvider": "aws", "cloudRegion": "us-east-1",
            "cloudAccountId": "123456789012", "otelCollectorStatus": "connected",
        }),
    );
    // The service keeps its telemetry: the app is what it runs as.
    assert_eq!(h.count("Service").await?, 1);
    says(
        &h.row(APP).await?,
        &json!({
            "name": "checkout", "groupName": "production", "cloudPlatform": "aws_ecs",
            "serviceName": "checkout-api", "image": "registry/checkout:1.4.2",
            "revisionAttribute": "aws.ecs.task.revision", "currentRevision": "42",
            "previousRevision": null, "traces": true, "logs": false, "metrics": false,
            "telemetryAttributes": {
                "aws.ecs.cluster.arn": "arn:aws:ecs:us-east-1:123456789012:cluster/production",
                "aws.ecs.task.family": "checkout",
            },
        }),
    );

    // The task's own metrics, read beside its containers'.
    h.scrape(
        &task("42", TASK_A),
        &[
            ("ecs.task.cpu.utilized", 12.5, &[]),
            ("container.cpu.utilized", 90.0, &[]),
            ("ecs.task.memory.utilized", 64.0, &[]),
        ],
    )
    .await?;
    says(
        &h.row(APP).await?,
        &json!({"traces": true, "logs": false, "metrics": true}),
    );
    assert_eq!(
        h.rows(INSTANCES).await?,
        [json!({
            "instanceName": "aaaa", "revision": "42", "app": "checkout",
            "latestCpuPercent": 12.5, "latestMemoryBytes": 67_108_864,
        })]
    );
    // The first revision an app is heard running is no deploy of it; the environment's feed
    // says only that telemetry added it.
    assert_eq!(h.rows(FEED).await?, Vec::<Value>::new());
    let created = h.rows(CREATED).await?;
    assert_eq!(created.len(), 1);
    assert!(
        text(&created[0], "feedInfoInMarkdown").starts_with("🤖 [Cloud Environment AWS ECS"),
        "{created:?}"
    );

    // A new revision beside the old one: a deploy.
    h.span(&task("43", TASK_B)).await?;
    says(
        &h.row(APP).await?,
        &json!({"currentRevision": "43", "previousRevision": "42"}),
    );
    let feed = h.rows(FEED).await?;
    assert_eq!(feed.len(), 1);
    assert_eq!(Uuid::parse_str(text(&feed[0], "_id"))?.get_version_num(), 7);
    says(
        &feed[0],
        &json!({"cloudResourceFeedEventType": "AppDeployed", "displayColor": "#6366f1"}),
    );
    let line = text(&feed[0], "feedInfoInMarkdown");
    assert!(
        line.starts_with("🚀 Deployed [production/checkout](")
            && line.ends_with("): revision **43** replaced **42**."),
        "{line}"
    );
    let changes = h.stored("ChangeEventV1").await?;
    assert_eq!(changes.len(), 1);
    says(
        &changes[0],
        &json!({
            "projectId": h.project_id, "eventType": "deployment",
            "title": "Deployed production/checkout revision 43",
            "description": "production/checkout on AWS ECS / Fargate (us-east-1, account 123456789012) started running revision 43; it ran 42 before. OneUptime recorded this from the app's telemetry.",
        }),
    );
    let attributes = changes[0].get("attributes").ok_or("no attributes")?;
    says(
        attributes,
        &json!({
            "oneuptime.change.source": "app-platform",
            "oneuptime.app_platform.revision": "43",
            "oneuptime.change.previous_revision": "42",
            "oneuptime.resource.type": "CloudResource",
            "oneuptime.resource.id": text(&environment, "_id"),
            "service.version": "1.4.2",
        }),
    );

    // While both revisions report, the rollout is under way: the old one is no rollback.
    h.restart()?;
    h.span(&task("42", TASK_A)).await?;
    says(&h.row(APP).await?, &json!({"currentRevision": "43"}));

    // The new one has been silent for 20 minutes and the old one still runs.
    age_revision(&h, "43", 20).await?;
    h.restart()?;
    h.span(&task("42", TASK_A)).await?;
    says(
        &h.row(APP).await?,
        &json!({"currentRevision": "42", "previousRevision": "43"}),
    );
    let feed = h.rows(FEED).await?;
    assert_eq!(feed.len(), 2);
    assert!(
        text(&feed[1], "feedInfoInMarkdown")
            .ends_with(") to revision **42**: revision **43** stopped reporting."),
        "{feed:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_app_is_tied_to_the_resource_its_cloud_lists_it_as() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // What an AWS connection listed: the service that runs the task definition.
    let service_id: String = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource"
             ("projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind",
              "cloudProvider", "cloudResourceType", "providerResourceId", "cloudAccountId",
              "cloudRegion", "cloudProperties", "lastSeenAt", "version")
           VALUES ($1::uuid, 'web', $1, 'aws:web', 'resource', 'aws', 'AWS::ECS::Service',
              'arn:aws:ecs:us-east-1:123456789012:service/production/web', '123456789012',
              'us-east-1',
              '{"TaskDefinition": "arn:aws:ecs:us-east-1:123456789012:task-definition/checkout:42"}',
              now(), 1)
           RETURNING "_id"::text"#,
    )
    .bind(&h.project_id)
    .fetch_one(&h.pool)
    .await?;
    h.log(&task("42", TASK_A), "ready").await?;
    says(
        &h.row(APP).await?,
        &json!({"platformCloudResourceId": service_id, "logs": true}),
    );
    Ok(())
}

#[tokio::test]
async fn what_a_cloud_connection_delivers_names_no_app_and_no_instance() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let mut resource = task("42", TASK_A);
    resource.push(("oneuptime.cloud.connection.id", "connection-1"));
    h.log(&resource, "ready").await?;
    h.row(ENVIRONMENT).await?;
    for table in ["CloudApp", "CloudAppRevision", "CloudResourceInstance"] {
        assert_eq!(h.count(table).await?, 0, "{table}");
    }
    Ok(())
}
