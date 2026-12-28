//! Wave 4D live PostgreSQL regression tests for `ou-telemetry-jobs`:
//! - `TelemetryEntity:PruneStaleEntities` (Node lowercase TTL pruning, preserving `inventory` rows)
//! - `DatabaseServer:DiscoverContainerDatabases` (real K8s pod & Docker image discovery,
//!   zeroing `instanceCount` when pods disappear, ignoring disconnected parents)
//! - `DatabaseServer:CleanupStaleResources` (collector disconnect + auto-archive + manual restore grace)
//! - `Cloud:CleanupStaleResources` (15m/60m disconnect + auto-archive + auto-restore + instance prune)
//! - `MessageQueue:CleanupStaleResources` (`traces`/`broker-metrics` auto-archive, preserving `manual`)
//! - `Rum:CleanupStaleResources` (`'disconnected'` without touching `updatedAt` + `ReceivingCoverage` gap skipping)

use crate::common::{deps, run_job, unreachable_pool, write_unchecked, AnyError, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, took};
use ou_telemetry_jobs::entity_jobs::{
    compute_entity_key, compute_service_dependencies, prune_stale_entities,
    COMPUTE_SERVICE_DEPENDENCIES_JOB, PRUNE_STALE_ENTITIES_JOB,
};
use ou_telemetry_jobs::liveness_sweeps::{
    link_apps_to_their_cloud_resources, prune_unseen_apps, CLOUD_CLEANUP_JOB,
    DATABASE_SERVER_CLEANUP_JOB, DISCOVER_CONTAINER_DATABASES_JOB, MESSAGE_QUEUE_CLEANUP_JOB,
    RUM_CLEANUP_JOB, STATUS_CONNECTED, STATUS_DISCONNECTED,
};
use ou_telemetry_jobs::register_executors;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::execution::JobDeadline;
use ou_workers::receiving_coverage::ReceivingCoverage;
use serde_json::json;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

async fn seed_project(pool: &PgPool) -> Result<Uuid, Box<dyn std::error::Error>> {
    let pid = Uuid::new_v4();
    let sql = format!(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ('{pid}', NOW(), NOW(), 1, 'Jobs Test', 'jobs-{}')"#,
        &pid.simple().to_string()[..8]
    );
    write_unchecked(pool, &sql).await?;
    Ok(pid)
}

#[test]
fn entity_key_sha256_matches_node() -> TestResult {
    let pid = "11111111-1111-4000-8000-000000000001";
    let k1 = compute_entity_key(
        pid,
        "service",
        &BTreeMap::from([("service.name".to_string(), "Checkout-API ".to_string())]),
    );
    let k2 = compute_entity_key(
        pid,
        "service",
        &BTreeMap::from([("service.name".to_string(), "checkout-api".to_string())]),
    );
    assert_eq!(k1, k2);
    assert_eq!(k1.len(), 16);
    Ok(())
}

/// The Feed of a cloud resource: what each entry is, says, says beside, and its colour.
async fn cloud_resource_feed(
    pool: &PgPool,
    id: Uuid,
) -> Result<Vec<(String, String, Option<String>, String)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "cloudResourceFeedEventType", "feedInfoInMarkdown",
                  "moreInformationInMarkdown", "displayColor"
           FROM "CloudResourceFeed" WHERE "cloudResourceId" = $1 AND "userId" IS NULL
           ORDER BY "postedAt""#,
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

/// Whoever looks for a cloud resource the sweep archived, or brought back, reads in its Feed when
/// that was, and why (#18004).
async fn their_feeds_say_when_they_went_and_came_back(
    pool: &PgPool,
    reg: &DomainExecutorRegistry,
    pid: Uuid,
    [gone, back]: [Uuid; 2],
) -> TestResult {
    // The next run has nothing to do, and says nothing.
    run_registered(reg, CLOUD_CLEANUP_JOB).await?;
    let link = |name: &str, id: Uuid| {
        format!("[Cloud Resource {name}](http://localhost/dashboard/{pid}/cloud/{id})")
    };
    let gone_line = (
        "CloudResourceArchived".to_string(),
        format!(
            "🗄️ {} was automatically archived - not seen for 7 days.",
            link("old-rds", gone)
        ),
        Some("No metrics and no listing of its cloud account have shown it for 7 days. It keeps its labels, owners and history, and is restored automatically as soon as it is seen again.".to_string()),
        "#ffbf53".to_string(),
    );
    assert_eq!(cloud_resource_feed(pool, gone).await?, [gone_line]);
    let back_line = (
        "CloudResourceRestored".to_string(),
        format!(
            "♻️ {} was restored from the archive automatically - it was seen again.",
            link("back-rds", back)
        ),
        None,
        "#3b82f6".to_string(),
    );
    assert_eq!(cloud_resource_feed(pool, back).await?, [back_line]);
    Ok(())
}

/// What a person did to a quiet cloud resource stands: one they restored stays restored until it
/// reports, and one they archived is not brought back when it does. Once a restored one reports,
/// the sweep may archive it again.
async fn a_person_s_restore_and_archive_stand(
    pool: &PgPool,
    reg: &DomainExecutorRegistry,
    pid: Uuid,
) -> TestResult {
    let now = Utc::now();
    let insert = |name: &'static str, seen: i64, is_archived: bool, auto_archived: Option<i64>| async move {
        sqlx::query_scalar::<_, Uuid>(
            r#"INSERT INTO "CloudResource" (
                   "version", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind",
                   "otelCollectorStatus", "lastSeenAt", "isArchived", "autoArchivedAt"
               ) VALUES (1, $1, $2, $2, $2, 'resource', $3, $4, $5, $6) RETURNING "_id""#,
        )
        .bind(pid)
        .bind(name)
        .bind(STATUS_DISCONNECTED)
        .bind(now - Duration::days(seen))
        .bind(is_archived)
        .bind(auto_archived.map(|days| now - Duration::days(days)))
        .fetch_one(pool)
        .await
    };
    // Archived by the sweep three days ago, restored by a person since, and silent still.
    let restored = insert("restored", 10, false, Some(3)).await?;
    // The same, but it reported yesterday.
    let reported = insert("reported", 1, false, Some(3)).await?;
    // Archived by a person: nothing says the sweep did.
    let archived = insert("archived", 0, true, None).await?;
    run_registered(reg, CLOUD_CLEANUP_JOB).await?;
    let state = |id: Uuid| async move {
        sqlx::query_as::<_, (bool, bool)>(
            r#"SELECT "isArchived", "autoArchivedAt" IS NOT NULL FROM "CloudResource" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(pool)
        .await
    };
    assert_eq!(state(restored).await?, (false, true));
    assert_eq!(state(reported).await?, (false, false));
    assert_eq!(state(archived).await?, (true, false));
    // The sweep left them as they were, and tells nothing of them.
    for id in [restored, reported, archived] {
        assert!(cloud_resource_feed(pool, id).await?.is_empty());
    }
    Ok(())
}

/// An app and a revision that sent nothing for a month before their environment's last telemetry
/// go; the revision an app runs stays, and so does everything of an environment that went silent
/// as a whole.
async fn apps_that_sent_nothing_for_a_month_go(pool: &PgPool, pid: Uuid) -> TestResult {
    let now = Utc::now();
    let mut left = Vec::new();
    // One environment reports now; the other went silent with everything in it 40 days ago.
    for (environment, silent_for) in [("live", 0), ("gone-quiet", 40)] {
        let environment_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "CloudResource" (
                   "version", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind", "lastSeenAt"
               ) VALUES (1, $1, $2, $2, $2, 'environment', $3) RETURNING "_id""#,
        )
        .bind(pid)
        .bind(environment)
        .bind(now - Duration::days(silent_for))
        .fetch_one(pool)
        .await?;
        for (app, seen) in [("web", 0), ("retired", 35)] {
            let app_id: Uuid = sqlx::query_scalar(
                r#"INSERT INTO "CloudApp" (
                       "version", "projectId", "cloudResourceId", "name", "appKey", "currentRevision", "lastSeenAt"
                   ) VALUES (1, $1, $2, $3, $3, 'r1', $4) RETURNING "_id""#,
            )
            .bind(pid)
            .bind(environment_id)
            .bind(app)
            .bind(now - Duration::days(silent_for.max(seen)))
            .fetch_one(pool)
            .await?;
            // Nothing redeployed for long: the running revision was last reported a while ago.
            for revision in ["r0", "r1"] {
                sqlx::query(
                    r#"INSERT INTO "CloudAppRevision" (
                           "version", "projectId", "cloudResourceId", "cloudAppId", "revision", "firstSeenAt", "lastSeenAt"
                       ) VALUES (1, $1, $2, $3, $4, $5, $5)"#,
                )
                .bind(pid)
                .bind(environment_id)
                .bind(app_id)
                .bind(revision)
                .bind(now - Duration::days(45))
                .execute(pool)
                .await?;
            }
            left.push(app_id);
        }
    }
    prune_unseen_apps(&deps(pool), &JobDeadline::none()).await?;
    let mut kept: Vec<String> = sqlx::query_scalar(
        r#"SELECT env."name" || '/' || app."name" || '/' || revision."revision"
           FROM "CloudAppRevision" revision
           INNER JOIN "CloudApp" app ON app."_id" = revision."cloudAppId"
           INNER JOIN "CloudResource" env ON env."_id" = app."cloudResourceId"
           WHERE app."_id" = ANY($1)"#,
    )
    .bind(&left)
    .fetch_all(pool)
    .await?;
    kept.sort();
    assert_eq!(
        kept,
        [
            "gone-quiet/retired/r0",
            "gone-quiet/retired/r1",
            "gone-quiet/web/r0",
            "gone-quiet/web/r1",
            "live/web/r1",
        ]
    );
    Ok(())
}

/// The resource an app is tied to.
async fn tied_to(pool: &PgPool, app_id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "platformCloudResourceId" FROM "CloudApp" WHERE "_id" = $1"#)
        .bind(app_id)
        .fetch_one(pool)
        .await
}

/// Every project's App Service apps are tied again to the site each runs as, a second sweep
/// changes nothing, and an app whose site was archived lets it go while the other project's
/// stays tied (`linkAppsToTheirCloudResources`).
#[tokio::test]
async fn every_projects_apps_are_tied_again_to_the_cloud_resources_they_run_as() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut apps: Vec<(Uuid, Uuid)> = Vec::new();
    for _ in 0..2 {
        let pid = seed_project(&pool).await?;
        let site = format!(
            "/subscriptions/{}/resourceGroups/shop/providers/Microsoft.Web/sites/checkout",
            Uuid::new_v4()
        );
        let environment_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "CloudResource" (
                   "version", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind"
               ) VALUES (1, $1, 'shop', $2, 'shop', 'environment') RETURNING "_id""#,
        )
        .bind(pid)
        .bind(format!("shop-{}", pid.simple()))
        .fetch_one(&pool)
        .await?;
        let site_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "CloudResource" (
                   "version", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind",
                   "cloudProvider", "cloudResourceType", "providerResourceId", "lastSeenAt"
               ) VALUES (1, $1, 'checkout', $2, $2, 'resource', 'azure', 'Microsoft.Web/sites', $3, NOW())
               RETURNING "_id""#,
        )
        .bind(pid)
        .bind(format!("checkout-{}", pid.simple()))
        .bind(&site)
        .fetch_one(&pool)
        .await?;
        // Its telemetry names the site by its own ID, lowercased.
        let app_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "CloudApp" (
                   "version", "projectId", "cloudResourceId", "name", "appKey", "cloudPlatform",
                   "providerResourceId", "lastSeenAt"
               ) VALUES (1, $1, $2, 'checkout', 'checkout', 'azure_app_service', $3, NOW())
               RETURNING "_id""#,
        )
        .bind(pid)
        .bind(environment_id)
        .bind(site.to_lowercase())
        .fetch_one(&pool)
        .await?;
        apps.push((app_id, site_id));
    }
    let deadline = JobDeadline::none();
    assert_eq!(
        link_apps_to_their_cloud_resources(&deps(&pool), &deadline).await?,
        2
    );
    for (app_id, site_id) in &apps {
        assert_eq!(tied_to(&pool, *app_id).await?, Some(*site_id));
    }
    assert_eq!(
        link_apps_to_their_cloud_resources(&deps(&pool), &deadline).await?,
        0
    );

    let (gone_app, gone_site) = apps[0];
    sqlx::query(r#"UPDATE "CloudResource" SET "isArchived" = TRUE WHERE "_id" = $1"#)
        .bind(gone_site)
        .execute(&pool)
        .await?;
    assert_eq!(
        link_apps_to_their_cloud_resources(&deps(&pool), &deadline).await?,
        1
    );
    assert_eq!(tied_to(&pool, gone_app).await?, None);
    assert_eq!(tied_to(&pool, apps[1].0).await?, Some(apps[1].1));
    Ok(())
}

/// A database's feed lines: their kind, what they say, and what they say beside.
async fn database_feed(
    pool: &PgPool,
    database_id: Uuid,
) -> Result<Vec<(String, String, String)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "databaseServerFeedEventType", "feedInfoInMarkdown", COALESCE("moreInformationInMarkdown", '') FROM "DatabaseServerFeed" WHERE "databaseServerId" = $1 ORDER BY "createdAt""#,
    )
    .bind(database_id)
    .fetch_all(pool)
    .await
}

async fn run_registered(
    reg: &DomainExecutorRegistry,
    job_name: &str,
) -> Result<ou_workers::catalog::JobExecutionResult, Box<dyn std::error::Error>> {
    let spec = find_job_spec(job_name, false).ok_or("missing job spec")?;
    let exec = reg.resolve(spec);
    Ok(run_job(exec.as_ref(), job_name, JobDeadline::none()).await??)
}

/// Telemetry's items go once it no longer shows them; the copy of a record stays however long ago
/// it was made.
#[tokio::test]
async fn prune_takes_away_what_telemetry_no_longer_shows() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pid = seed_project(&pool).await?;
    let d = deps(&pool);
    let mut reg = DomainExecutorRegistry::ported_only();
    register_executors(&mut reg, &d);

    let fresh_pod_key = "5555666677778888";
    let copy_key = "9999000099990000";
    let now = Utc::now();
    let old = now - Duration::hours(36);
    for (key, source, seen_at) in [
        ("1111222233334444", "discovered", old),
        (fresh_pod_key, "discovered", now),
        (copy_key, "inventory", old),
    ] {
        sqlx::query(
            r#"INSERT INTO "InventoryItem" (
                   "version", "projectId", "entityType", "entityKey", "displayName", "source",
                   "firstSeenAt", "lastSeenAt", "coarseLastSeenAt"
               ) VALUES (1, $1, 'k8s.pod', $2, 'pod', $3, $4, $4, $4)"#,
        )
        .bind(pid)
        .bind(key)
        .bind(source)
        .bind(seen_at)
        .execute(&pool)
        .await?;
    }

    let prune_res = run_registered(&reg, PRUNE_STALE_ENTITIES_JOB).await?;
    assert_eq!(prune_res.records_processed, 1);

    let remaining_pods: Vec<String> = sqlx::query_scalar(
        r#"SELECT "entityKey" FROM "InventoryItem"
           WHERE "projectId" = $1 AND "entityType" = 'k8s.pod' ORDER BY "entityKey""#,
    )
    .bind(pid)
    .fetch_all(&pool)
    .await?;
    assert_eq!(remaining_pods, [fresh_pod_key, copy_key]);

    // Verify ComputeServiceDependencies executor is registered as well.
    assert!(reg
        .job_overrides()
        .contains(&COMPUTE_SERVICE_DEPENDENCIES_JOB));
    Ok(())
}

/// An item that somebody wrote on is archived when its telemetry stops, never deleted, with all it
/// holds: also one that was archived already. One a person takes back stays in the list.
#[tokio::test]
async fn prune_archives_the_items_people_wrote_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pid = seed_project(&pool).await?;
    let d = deps(&pool);
    // Its key, its kind, its custom fields, its description, and whether it is archived.
    for (key, kind, fields, description, is_archived) in [
        ("empty", "host", json!({ "Asset tag": "" }), None, false),
        ("empty-archived", "host", json!({}), None, true),
        (
            "described",
            "k8s.cluster",
            json!({}),
            Some("The till's"),
            false,
        ),
        ("linked", "service", json!({}), None, false),
        ("tagged", "host", json!({ "Asset tag": "A-1" }), None, false),
        (
            "tagged-archived",
            "host",
            json!({ "Asset tag": "A-2" }),
            None,
            true,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "InventoryItem" (
                   "version", "projectId", "entityType", "entityKey", "displayName", "source",
                   "customFields", "description", "isArchived", "archivedAt",
                   "firstSeenAt", "lastSeenAt", "coarseLastSeenAt"
               ) VALUES (1, $1, $3, $2, $2, 'discovered', $4, $5, $6,
                         CASE WHEN $6 THEN NOW() - INTERVAL '2 days' END,
                         NOW() - INTERVAL '90 days', NOW() - INTERVAL '31 days',
                         NOW() - INTERVAL '31 days')"#,
        )
        .bind(pid)
        .bind(key)
        .bind(kind)
        .bind(fields)
        .bind(description)
        .bind(is_archived)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "InventoryItemRelationship"
             ("version", "projectId", "fromEntityKey", "toEntityKey", "relationshipType", "source")
           VALUES (1, $1, 'appliance', 'linked', 'depends-on', 'manual')"#,
    )
    .bind(pid)
    .execute(&pool)
    .await?;
    let items = async || -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT concat_ws(', ', "entityKey",
                 CASE WHEN "isArchived" THEN 'archived' ELSE 'listed' END,
                 "customFields" ->> 'Asset tag', "description")
               FROM "InventoryItem" ORDER BY "entityKey""#,
        )
        .fetch_all(&pool)
        .await
    };

    assert_eq!(prune_stale_entities(&d, &JobDeadline::none()).await?, 5);
    let kept = [
        "described, archived, The till's",
        "linked, archived",
        "tagged, archived, A-1",
        "tagged-archived, archived, A-2",
    ];
    assert_eq!(items().await?, kept);

    sqlx::query(
        r#"UPDATE "InventoryItem" SET "isArchived" = FALSE, "archivedAt" = NULL
           WHERE "entityKey" = 'tagged'"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(prune_stale_entities(&d, &JobDeadline::none()).await?, 0);
    let taken_back = [kept[0], kept[1], "tagged, listed, A-1", kept[3]];
    assert_eq!(items().await?, taken_back);
    Ok(())
}

/// A database the discovery of containers makes takes its project's label and owner rules, as
/// `DatabaseServerService.runCreatedSideEffects` applied them (#14664).
#[tokio::test]
async fn a_database_container_discovery_adds_takes_its_projects_rules() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pid = seed_project(&pool).await?;
    let rules = rules_for_every_new(&pool, &pid.to_string(), "DatabaseServer").await?;
    let d = deps(&pool);
    let mut reg = DomainExecutorRegistry::ported_only();
    register_executors(&mut reg, &d);
    let docker_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DockerHost" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES ($1, NOW(), NOW(), 1, $2, 'docker-db-host', 'docker-db-host', 'docker-db-host', $3, NOW())"#,
    )
    .bind(docker_id)
    .bind(pid)
    .bind(STATUS_CONNECTED)
    .execute(&pool)
    .await?;
    // Running for an hour: discovery makes a row only of a container that has lived ten minutes.
    sqlx::query(
        r#"INSERT INTO "DockerResource" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "dockerHostId",
               "kind", "name", "containerId", "imageName", "state", "lastSeenAt",
               "resourceCreationTimestamp"
           ) VALUES (
               $1, NOW(), NOW(), 1, $2, $3,
               'Container', '/cache-redis', 'cid-redis-1', 'redis:7-alpine', 'running', NOW(),
               NOW() - INTERVAL '1 hour'
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(pid)
    .bind(docker_id)
    .execute(&pool)
    .await?;

    run_registered(&reg, DISCOVER_CONTAINER_DATABASES_JOB).await?;

    let database: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DatabaseServer" WHERE "projectId" = $1 AND "dockerHostId" = $2"#,
    )
    .bind(pid)
    .bind(docker_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ruled(&pool, "DatabaseServer", &database.to_string()).await?,
        took(&rules)
    );
    // Found again by the next run: not ruled again, nor made again.
    run_registered(&reg, DISCOVER_CONTAINER_DATABASES_JOB).await?;
    let databases: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DatabaseServer" WHERE "projectId" = $1"#)
            .bind(pid)
            .fetch_one(&pool)
            .await?;
    assert_eq!(databases, 1);
    Ok(())
}

#[tokio::test]
async fn live_liveness_sweeps_container_db_discovery_and_receiving_coverage() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pid = seed_project(&pool).await?;
    let d = deps(&pool);
    let mut reg = DomainExecutorRegistry::ported_only();
    register_executors(&mut reg, &d);

    let now = Utc::now();

    // 1. ReceivingCoverage gap skipping: if OneUptime was not receiving for 20 minutes
    //    between 25m ago and 5m ago, a 15-minute silence cutoff must walk past the gap to > 35m ago!
    sqlx::query(
        r#"INSERT INTO "InstanceReceivingPeriod" ("_id", "createdAt", "updatedAt", "version", "startedAt", "lastReceivingAt")
           VALUES
               ($1, NOW(), NOW(), 1, $2, $3),
               ($4, NOW(), NOW(), 1, $5, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(now - Duration::hours(2))
    .bind(now - Duration::minutes(25))
    .bind(Uuid::new_v4())
    .bind(now - Duration::minutes(5))
    .bind(now)
    .execute(&pool)
    .await?;
    let coverage = ReceivingCoverage::new(pool.clone());
    let cutoff = coverage.get_silence_cutoff(15, now).await?;
    assert!(
        cutoff < now - Duration::minutes(30),
        "cutoff {cutoff} must skip the 20m downtime gap"
    );

    // Clear ledger so remaining tests use clean wall-clock cutoffs.
    sqlx::query(r#"DELETE FROM "InstanceReceivingPeriod""#)
        .execute(&pool)
        .await?;

    // 2. Rum:CleanupStaleResources flips quiet RumApplication -> 'disconnected' WITHOUT updating `updatedAt`!
    let rum_id = Uuid::new_v4();
    let old_updated = now - Duration::hours(3);
    sqlx::query(
        r#"INSERT INTO "RumApplication" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "name", "slug", "appIdentifier", "otelCollectorStatus", "lastSeenAt"
           ) VALUES ($1, $3, $3, 1, $2, 'web-shop', 'web-shop', 'web-shop', $4, $5)"#,
    )
    .bind(rum_id)
    .bind(pid)
    .bind(old_updated)
    .bind(STATUS_CONNECTED)
    .bind(now - Duration::minutes(25))
    .execute(&pool)
    .await?;
    let rum_res = run_registered(&reg, RUM_CLEANUP_JOB).await?;
    assert_eq!(rum_res.records_processed, 1);
    let rum_row = sqlx::query(
        r#"SELECT "otelCollectorStatus", "updatedAt" FROM "RumApplication" WHERE "_id" = $1"#,
    )
    .bind(rum_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        rum_row.try_get::<Option<String>, _>("otelCollectorStatus")?,
        Some(STATUS_DISCONNECTED.to_string())
    );
    let updated_after: DateTime<Utc> = rum_row.try_get("updatedAt")?;
    assert_eq!(
        updated_after.timestamp(),
        old_updated.timestamp(),
        "Rum cleanup must NOT touch updatedAt"
    );

    // 3. Cloud:CleanupStaleResources: disconnect + auto-archive + auto-restore!
    let cloud_archive_id = Uuid::new_v4();
    let cloud_restore_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "name", "slug", "resourceIdentifier", "cloudResourceKind",
               "otelCollectorStatus", "lastSeenAt", "isArchived", "autoArchivedAt"
           ) VALUES
               ($1, NOW(), NOW(), 1, $3, 'old-rds', 'old-rds', 'arn:rds:old', 'resource', $4, $5, FALSE, NULL),
               ($2, NOW(), NOW(), 1, $3, 'back-rds', 'back-rds', 'arn:rds:back', 'resource', $6, $7, TRUE, $8)"#,
    )
    .bind(cloud_archive_id)
    .bind(cloud_restore_id)
    .bind(pid)
    .bind(STATUS_CONNECTED)
    .bind(now - Duration::days(10))
    .bind(STATUS_DISCONNECTED)
    .bind(now - Duration::minutes(2))
    .bind(now - Duration::days(2))
    .execute(&pool)
    .await?;
    let _ = run_registered(&reg, CLOUD_CLEANUP_JOB).await?;
    let archived_flag: bool =
        sqlx::query_scalar(r#"SELECT "isArchived" FROM "CloudResource" WHERE "_id" = $1"#)
            .bind(cloud_archive_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        archived_flag,
        "10-day silent cloud resource must be auto-archived"
    );
    let restored_row = sqlx::query(
        r#"SELECT "isArchived", "otelCollectorStatus" FROM "CloudResource" WHERE "_id" = $1"#,
    )
    .bind(cloud_restore_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        !restored_row.try_get::<bool, _>("isArchived")?,
        "reporting resource must auto-restore"
    );
    assert_eq!(
        restored_row.try_get::<Option<String>, _>("otelCollectorStatus")?,
        Some(STATUS_CONNECTED.to_string())
    );
    their_feeds_say_when_they_went_and_came_back(
        &pool,
        &reg,
        pid,
        [cloud_archive_id, cloud_restore_id],
    )
    .await?;
    a_person_s_restore_and_archive_stand(&pool, &reg, pid).await?;
    apps_that_sent_nothing_for_a_month_go(&pool, pid).await?;

    // 4. MessageQueue:CleanupStaleResources: auto-archives `'traces'` unseen > 7d and still named
    //    as discovery named it, preserves `'manual'`!
    let mq_trace_id = Uuid::new_v4();
    let mq_manual_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MessageQueue" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "name", "slug", "queueIdentifier", "messagingSystem", "destinationName",
               "discoverySource", "lastSeenAt", "isArchived"
           ) VALUES
               ($1, NOW(), NOW(), 1, $3, 'orders', 'orders', 'kafka:orders', 'kafka', 'orders', 'traces', $4, FALSE),
               ($2, NOW(), NOW(), 1, $3, 'manual-topic', 'manual-topic', 'kafka:manual', 'kafka', 'manual', 'manual', $4, FALSE)"#,
    )
    .bind(mq_trace_id)
    .bind(mq_manual_id)
    .bind(pid)
    .bind(now - Duration::days(10))
    .execute(&pool)
    .await?;
    let mq_res = run_registered(&reg, MESSAGE_QUEUE_CLEANUP_JOB).await?;
    assert_eq!(mq_res.records_processed, 1);
    let mq_trace_arch: bool =
        sqlx::query_scalar(r#"SELECT "isArchived" FROM "MessageQueue" WHERE "_id" = $1"#)
            .bind(mq_trace_id)
            .fetch_one(&pool)
            .await?;
    let mq_manual_arch: bool =
        sqlx::query_scalar(r#"SELECT "isArchived" FROM "MessageQueue" WHERE "_id" = $1"#)
            .bind(mq_manual_id)
            .fetch_one(&pool)
            .await?;
    assert!(mq_trace_arch);
    assert!(!mq_manual_arch);

    // 5. DatabaseServer:DiscoverContainerDatabases + DatabaseServer:CleanupStaleResources!
    let k8s_id = Uuid::new_v4();
    let docker_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "clusterIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES ($1, NOW(), NOW(), 1, $2, 'prod-k8s', 'prod-k8s', 'prod-k8s', $3, NOW())"#,
    )
    .bind(k8s_id)
    .bind(pid)
    .bind(STATUS_CONNECTED)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DockerHost" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES ($1, NOW(), NOW(), 1, $2, 'docker-db-host', 'docker-db-host', 'docker-db-host', $3, NOW())"#,
    )
    .bind(docker_id)
    .bind(pid)
    .bind(STATUS_CONNECTED)
    .execute(&pool)
    .await?;
    // Running for an hour: discovery makes a row only of a container that has lived ten minutes.
    sqlx::query(
        r#"INSERT INTO "DockerResource" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "dockerHostId",
               "kind", "name", "containerId", "imageName", "state", "lastSeenAt",
               "resourceCreationTimestamp"
           ) VALUES (
               $1, NOW(), NOW(), 1, $2, $3,
               'Container', '/cache-redis', 'cid-redis-1', 'redis:7-alpine', 'running', NOW(),
               NOW() - INTERVAL '1 hour'
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(pid)
    .bind(docker_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesResource" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "kubernetesClusterId",
               "kind", "namespaceKey", "name", "phase", "isReady", "ownerReferences", "spec", "lastSeenAt",
               "resourceCreationTimestamp"
           ) VALUES (
               $1, NOW(), NOW(), 1, $2, $3,
               'Pod', 'data', 'pg-primary-0', 'Running', TRUE,
               '[{"kind":"StatefulSet","name":"pg-primary"}]'::jsonb,
               '{"containers":[{"name":"postgres","image":"postgres:16-alpine"}]}'::jsonb,
               NOW(), NOW() - INTERVAL '1 hour'
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(pid)
    .bind(k8s_id)
    .execute(&pool)
    .await?;
    // The pod's container, as the agent reports it: what tells discovery the pod may be a database.
    sqlx::query(
        r#"INSERT INTO "KubernetesContainer" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "kubernetesClusterId",
               "podNamespaceKey", "podName", "name", "image", "lastSeenAt"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'data', 'pg-primary-0', 'postgres', 'postgres:16-alpine', NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(pid)
    .bind(k8s_id)
    .execute(&pool)
    .await?;

    let disc_res = run_registered(&reg, DISCOVER_CONTAINER_DATABASES_JOB).await?;
    assert_eq!(disc_res.records_processed, 2);

    let db_row = sqlx::query(
        r#"SELECT "_id", "dbSystem", "instanceCount", "discoverySource"
           FROM "DatabaseServer"
           WHERE "projectId" = $1 AND "kubernetesClusterId" = $2"#,
    )
    .bind(pid)
    .bind(k8s_id)
    .fetch_one(&pool)
    .await?;
    let db_id: Uuid = db_row.try_get("_id")?;
    assert_eq!(db_row.try_get::<String, _>("dbSystem")?, "postgresql");
    assert_eq!(db_row.try_get::<Option<i32>, _>("instanceCount")?, Some(1));
    // Filed under Kubernetes, in Node's words (`DatabaseServerDiscoverySource`, #15136).
    assert_eq!(
        db_row.try_get::<Option<String>, _>("discoverySource")?,
        Some("kubernetes".to_string())
    );
    // Its feed says it was found, once, and where, as Node's `DatabaseServerService` wrote it.
    let told = database_feed(&pool, db_id).await?;
    let first = told
        .first()
        .map(|(kind, line, more)| (kind.as_str(), line.as_str(), more.as_str()));
    assert!(
        told.len() == 1
            && first.is_some_and(|(kind, line, more)| kind == "DatabaseServerCreated"
                && line.starts_with("🤖 [Database ")
                && line.contains(&format!("/databases/{db_id}) was created automatically: detected from the pods of StatefulSet data/pg-primary on Kubernetes cluster prod-k8s"))
                && more.contains("**Discovered from**: Kubernetes")),
        "{told:?}"
    );
    // The container a Docker host runs is filed under Docker, and its line names the host.
    let (docker_db, docker_source): (Uuid, Option<String>) = sqlx::query_as(
        r#"SELECT "_id", "discoverySource" FROM "DatabaseServer" WHERE "projectId" = $1 AND "dockerHostId" = $2"#,
    )
    .bind(pid)
    .bind(docker_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(docker_source.as_deref(), Some("docker"));
    let told = database_feed(&pool, docker_db).await?;
    assert!(
        told.len() == 1
            && told.first().is_some_and(|(_, line, more)| line
                .contains("was created automatically: detected from container cache-redis on Docker host docker-db-host")
                && more.contains("**Discovered from**: Docker")),
        "{told:?}"
    );

    // Age collectorLastSeenAt + lastSeenAt past 10 days -> CleanupStaleResources disconnects AND auto-archives!
    sqlx::query(
        r#"UPDATE "DatabaseServer"
           SET "otelCollectorStatus" = $2,
               "collectorLastSeenAt" = $3,
               "lastSeenAt" = $3,
               "workloadLastSeenAt" = $3
           WHERE "_id" = $1"#,
    )
    .bind(db_id)
    .bind(STATUS_CONNECTED)
    .bind(now - Duration::days(10))
    .execute(&pool)
    .await?;

    let _ = run_registered(&reg, DATABASE_SERVER_CLEANUP_JOB).await?;
    let db_after = sqlx::query(
        r#"SELECT "otelCollectorStatus", "isArchived" FROM "DatabaseServer" WHERE "_id" = $1"#,
    )
    .bind(db_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        db_after.try_get::<Option<String>, _>("otelCollectorStatus")?,
        Some(STATUS_DISCONNECTED.to_string())
    );
    assert!(db_after.try_get::<bool, _>("isArchived")?);

    Ok(())
}

/// The migration that files the databases earlier releases found in a pod or a container under
/// Node's values again (#15136): `kubernetes-inventory`, `docker-inventory` and
/// `podman-inventory` become `kubernetes`, `docker` and `podman`, and no other row changes.
#[tokio::test]
async fn the_migration_files_found_databases_under_nodes_sources() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pid = seed_project(&pool).await?;
    let rows = [
        ("kubernetes-inventory", Some("kubernetes")),
        ("docker-inventory", Some("docker")),
        ("podman-inventory", Some("podman")),
        ("collector", Some("collector")),
        ("manual", Some("manual")),
    ];
    let mut ids = Vec::new();
    for (index, (source, _)) in rows.iter().enumerate() {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DatabaseServer" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "databaseIdentifier", "dbSystem", "discoverySource")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $3, $3, 'postgresql', $4)"#,
        )
        .bind(id)
        .bind(pid)
        .bind(format!("db-{index}"))
        .bind(*source)
        .execute(&pool)
        .await?;
        ids.push(id);
    }
    let unsourced = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "databaseIdentifier", "dbSystem")
           VALUES ($1, NOW(), NOW(), 1, $2, 'db-none', 'db-none', 'db-none', 'postgresql')"#,
    )
    .bind(unsourced)
    .bind(pid)
    .execute(&pool)
    .await?;

    let migration = include_str!(
        "../../../ou-db-pg/migrations/1809354500000-DatabaseServerDiscoverySourceAsNode.sql"
    );
    sqlx::raw_sql(migration).execute(&pool).await?;
    // Run twice, as an interrupted upgrade may: nothing more changes.
    sqlx::raw_sql(migration).execute(&pool).await?;

    let source_of = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT "discoverySource" FROM "DatabaseServer" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    for (id, (before, after)) in ids.iter().zip(rows) {
        assert_eq!(
            source_of(*id).await?.as_deref(),
            after,
            "a database first filed as {before}"
        );
    }
    assert_eq!(source_of(unsourced).await?, None);
    Ok(())
}

async fn spawn_mock_clickhouse<F>(
    responder: F,
) -> Result<(ClickHouseClient, tokio::task::JoinHandle<()>), AnyError>
where
    F: Fn(&str) -> (u16, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let responder = Arc::new(responder);
    let handle = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let responder = Arc::clone(&responder);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                if let Ok(n) = sock.read(&mut buf).await {
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let (status, body) = responder(&req);
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            });
        }
    });
    let mut cfg = ClickHouseConfig::new(format!("http://{addr}"));
    cfg.request_timeout = std::time::Duration::from_secs(2);
    Ok((ClickHouseClient::new(cfg)?, handle))
}

#[tokio::test]
async fn executors_reject_unexpected_specs_and_service_dependencies_handles_pg_failure(
) -> TestResult {
    let bad_pool = unreachable_pool()?;
    let base = deps(&bad_pool);
    let mut reg = DomainExecutorRegistry::ported_only();
    register_executors(&mut reg, &base);

    // Routing an unexpected job spec to either executor fails cleanly.
    let entity_spec = find_job_spec(PRUNE_STALE_ENTITIES_JOB, false).ok_or("entity spec")?;
    let cloud_spec = find_job_spec(CLOUD_CLEANUP_JOB, false).ok_or("cloud spec")?;
    let entity_exec = reg.resolve(entity_spec);
    let liveness_exec = reg.resolve(cloud_spec);
    assert!(
        run_job(entity_exec.as_ref(), CLOUD_CLEANUP_JOB, JobDeadline::none())
            .await?
            .is_err()
    );
    assert!(run_job(
        liveness_exec.as_ref(),
        PRUNE_STALE_ENTITIES_JOB,
        JobDeadline::none()
    )
    .await?
    .is_err());

    // Mock ClickHouse returns one recent project so `compute_service_dependencies` walks its
    // per-project loop (spans + metrics + database/queue discovery + write_dependency_graph error).
    let proj_id = Uuid::new_v4();
    let (mock_ch, server) = spawn_mock_clickhouse(move |query| {
        if query.contains("SELECT DISTINCT toString(projectId)") {
            (200, format!(r#"{{"data":[{{"projectId":"{proj_id}"}}]}}"#))
        } else {
            (200, r#"{"data":[]}"#.to_string())
        }
    })
    .await?;
    let written =
        compute_service_dependencies(&base.with_clickhouse(mock_ch), &JobDeadline::none()).await?;
    server.abort();
    assert_eq!(written, 0);
    Ok(())
}
