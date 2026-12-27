//! `DatabaseServer:DiscoverContainerDatabases` over Node's tables: what the Kubernetes, Docker and
//! Podman agents report becomes the databases Node's job made of it - by workload identity, with
//! Node's names, sources, endpoints, member keys and feed - and the job's evidence rules hold: a
//! young workload waits, a crash-looping pod is no instance, a workload that is gone is zeroed,
//! and a workload adopts the row application traces made for its Services. Every expected name,
//! identifier, endpoint and entity key below is what Node's code at `9d77202ce4e` computes for
//! the same inventory.

use crate::common::{
    add_by_hand, deps, passed_deadline, run_job, unreachable_pool, AnyError, TestResult,
};
use chrono::{Duration, Utc};
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, took};
use ou_telemetry_jobs::container_databases::{
    parent_rotation_key, DiscoveryParent, DiscoveryPlatform, CURSOR_CACHE_KEY,
    MAX_CONTAINERS_PER_HOST,
};
use ou_telemetry_jobs::liveness_sweeps::DISCOVER_CONTAINER_DATABASES_JOB;
use ou_telemetry_jobs::register_executors;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::fmt;
use std::sync::{Arc, Mutex};
use tracing::field::{Field, Visit};
use tracing::instrument::WithSubscriber;
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};
use uuid::Uuid;

/// The project the expected entity keys were computed for.
const PROJECT: &str = "00000000-0000-4000-8000-000000000001";

async fn seed_project(pool: &PgPool) -> Result<Uuid, Box<dyn std::error::Error>> {
    let project = Uuid::parse_str(PROJECT)?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'Discovery', 'discovery-project')"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    Ok(project)
}

/// A connected parent of `table` (`KubernetesCluster`, `DockerHost`, `PodmanHost`).
async fn seed_parent(
    pool: &PgPool,
    project: Uuid,
    table: &str,
    identifier_column: &str,
    name: &str,
    identifier: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    let sql = format!(
        r#"INSERT INTO "{table}" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "{identifier_column}", "otelCollectorStatus", "lastSeenAt")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'connected', NOW())"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("{name}-{}", &id.simple().to_string()[..8]))
        .bind(identifier)
        .execute(pool)
        .await?;
    Ok(id)
}

/// A Pod row as the Kubernetes agent writes it, and its containers' rows.
#[allow(clippy::too_many_arguments)]
async fn seed_pod(
    pool: &PgPool,
    project: Uuid,
    cluster: Uuid,
    namespace: &str,
    name: &str,
    owner: Value,
    spec: Value,
    status: Value,
    created_minutes_ago: i64,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesResource" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "kubernetesClusterId",
               "kind", "namespaceKey", "name", "phase", "ownerReferences", "spec", "status",
               "lastSeenAt", "resourceCreationTimestamp"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'Pod', $4, $5, 'Running', $6, $7, $8, NOW(), $9)"#,
    )
    .bind(id)
    .bind(project)
    .bind(cluster)
    .bind(namespace)
    .bind(name)
    .bind(owner)
    .bind(&spec)
    .bind(status)
    .bind(Utc::now() - Duration::minutes(created_minutes_ago))
    .execute(pool)
    .await?;
    for container in spec["containers"].as_array().into_iter().flatten() {
        sqlx::query(
            r#"INSERT INTO "KubernetesContainer" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "kubernetesClusterId",
                   "podNamespaceKey", "podName", "name", "image", "lastSeenAt"
               ) VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(cluster)
        .bind(namespace)
        .bind(name)
        .bind(container["name"].as_str())
        .bind(container["image"].as_str())
        .execute(pool)
        .await?;
    }
    Ok(id)
}

/// A container row as the Docker or Podman agent writes it.
#[allow(clippy::too_many_arguments)]
async fn seed_container(
    pool: &PgPool,
    table: &str,
    host_column: &str,
    project: Uuid,
    host: Uuid,
    name: &str,
    container_id: &str,
    image: &str,
    labels: Value,
    created_minutes_ago: i64,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    let sql = format!(
        r#"INSERT INTO "{table}" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "{host_column}",
               "kind", "name", "containerId", "imageName", "state", "labels", "lastSeenAt",
               "resourceCreationTimestamp"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'Container', $4, $5, $6, 'running', $7, NOW(), $8)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(project)
        .bind(host)
        .bind(name)
        .bind(container_id)
        .bind(image)
        .bind(labels)
        .bind(Utc::now() - Duration::minutes(created_minutes_ago))
        .execute(pool)
        .await?;
    Ok(id)
}

async fn run(d: &ExecutorDeps) -> Result<u64, Box<dyn std::error::Error>> {
    let mut registry = DomainExecutorRegistry::ported_only();
    register_executors(&mut registry, d);
    let spec = find_job_spec(DISCOVER_CONTAINER_DATABASES_JOB, false).ok_or("missing job spec")?;
    let executor = registry.resolve(spec);
    let done = run_job(
        executor.as_ref(),
        DISCOVER_CONTAINER_DATABASES_JOB,
        JobDeadline::none(),
    )
    .await??;
    Ok(done.records_processed)
}

/// A database row as discovery wrote it.
#[derive(Debug, PartialEq)]
struct Database {
    name: String,
    workload_identifier: Option<String>,
    database_identifier: String,
    db_system: String,
    db_system_source: Option<String>,
    discovery_source: Option<String>,
    instance_count: Option<i32>,
    db_version: Option<String>,
    workload_kind: Option<String>,
    workload_name: Option<String>,
    kubernetes_namespace: Option<String>,
    server_address: Option<String>,
    server_port: Option<i32>,
    member_keys: Vec<String>,
}

async fn databases(pool: &PgPool) -> Result<Vec<(Uuid, Database)>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT _id, name, "workloadIdentifier", "databaseIdentifier", "dbSystem",
                  "dbSystemSource", "discoverySource", "instanceCount", "dbVersion",
                  "workloadKind", "workloadName", "kubernetesNamespace", "serverAddress",
                  "serverPort", "memberEntityKeys"
           FROM "DatabaseServer" WHERE "deletedAt" IS NULL ORDER BY name"#,
    )
    .fetch_all(pool)
    .await?;
    let mut found = Vec::new();
    for row in rows {
        let keys: Option<Value> = row.try_get("memberEntityKeys")?;
        let mut member_keys: Vec<String> = keys
            .as_ref()
            .and_then(Value::as_object)
            .map(|keys| keys.keys().cloned().collect())
            .unwrap_or_default();
        member_keys.sort();
        found.push((
            row.try_get("_id")?,
            Database {
                name: row.try_get("name")?,
                workload_identifier: row.try_get("workloadIdentifier")?,
                database_identifier: row.try_get("databaseIdentifier")?,
                db_system: row.try_get("dbSystem")?,
                db_system_source: row.try_get("dbSystemSource")?,
                discovery_source: row.try_get("discoverySource")?,
                instance_count: row.try_get("instanceCount")?,
                db_version: row.try_get("dbVersion")?,
                workload_kind: row.try_get("workloadKind")?,
                workload_name: row.try_get("workloadName")?,
                kubernetes_namespace: row.try_get("kubernetesNamespace")?,
                server_address: row.try_get("serverAddress")?,
                server_port: row.try_get("serverPort")?,
                member_keys,
            },
        ));
    }
    Ok(found)
}

/// A database's endpoints: the address, what made it, and whether it is the primary one.
async fn endpoints(
    pool: &PgPool,
    database: Uuid,
) -> Result<Vec<(String, String, bool)>, sqlx::Error> {
    let mut endpoints: Vec<(String, String, bool)> = sqlx::query_as(
        r#"SELECT endpoint, COALESCE(source, ''), "isPrimary" FROM "DatabaseServerEndpoint"
           WHERE "databaseServerId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(database)
    .fetch_all(pool)
    .await?;
    endpoints.sort();
    Ok(endpoints)
}

/// A database's feed lines: their kind, what they say, and what they say beside.
async fn feed(pool: &PgPool, database: Uuid) -> Result<Vec<(String, String, String)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "databaseServerFeedEventType", "feedInfoInMarkdown", COALESCE("moreInformationInMarkdown", '')
           FROM "DatabaseServerFeed" WHERE "databaseServerId" = $1 ORDER BY "createdAt""#,
    )
    .bind(database)
    .fetch_all(pool)
    .await
}

/// `[Database <name>](<its page>)`, as the feed links a database.
fn link(name: &str, database: Uuid) -> String {
    format!("[Database {name}](http://localhost/dashboard/{PROJECT}/databases/{database})")
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

fn postgres_pod_spec() -> Value {
    json!({ "containers": [{
        "name": "postgres",
        "image": "postgres:16.4",
        "ports": [{ "containerPort": 5432, "protocol": "TCP" }],
        "env": [{ "name": "POSTGRES_PASSWORD", "value": "never-read" }],
    }] })
}

fn serving(ready_minutes_ago: i64) -> Value {
    json!({
        "containerStatuses": [{ "name": "postgres", "ready": true, "state": "running" }],
        "conditions": [{
            "type": "Ready",
            "status": "True",
            "lastTransitionTime": (Utc::now() - Duration::minutes(ready_minutes_ago)).to_rfc3339(),
        }],
    })
}

/// A StatefulSet's pods become one database: named and keyed as Node keys it, reached by its
/// Service, its headless Service and each pod's name under it, its pods its members, its
/// project's rules applied and its creation told once. A second run finds it again; a pod that
/// crash-loops is no instance; once its pods are gone, it runs none.
#[tokio::test]
async fn a_statefulsets_pods_become_one_database_reached_by_its_services() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let rules = rules_for_every_new(&pool, PROJECT, "DatabaseServer").await?;
    let cluster = seed_parent(
        &pool,
        project,
        "KubernetesCluster",
        "clusterIdentifier",
        "Production",
        "prod-k8s",
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesResource" ("_id", "createdAt", "updatedAt", "version", "projectId",
               "kubernetesClusterId", "kind", "namespaceKey", "name", "spec", "lastSeenAt")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, 'StatefulSet', 'data', 'pg', $4, NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(cluster)
    .bind(json!({ "replicas": 2, "serviceName": "pg-headless" }))
    .execute(&pool)
    .await?;
    let owner = json!({ "items": [{ "kind": "StatefulSet", "name": "pg" }] });
    let mut pods = Vec::new();
    for name in ["pg-0", "pg-1"] {
        pods.push(
            seed_pod(
                &pool,
                project,
                cluster,
                "data",
                name,
                owner.clone(),
                postgres_pod_spec(),
                serving(60),
                120,
            )
            .await?,
        );
    }
    // An application beside it: inventory, but no database.
    seed_pod(
        &pool,
        project,
        cluster,
        "web",
        "web-7d9f",
        json!({ "items": [{ "kind": "ReplicaSet", "name": "web-7d9" }] }),
        json!({ "containers": [{ "name": "web", "image": "nginx:1.27" }] }),
        json!({}),
        120,
    )
    .await?;
    let d = deps(&pool);

    assert_eq!(run(&d).await?, 1);

    let found = databases(&pool).await?;
    let [(database, row)] = found.as_slice() else {
        return Err(format!("one database, not {found:?}").into());
    };
    let identifier = "postgresql|kubernetes:prod-k8s/data/statefulset/pg";
    assert_eq!(
        row,
        &Database {
            name: "PostgreSQL data/pg".to_string(),
            workload_identifier: Some(identifier.to_string()),
            database_identifier: identifier.to_string(),
            db_system: "postgresql".to_string(),
            db_system_source: None,
            discovery_source: Some("kubernetes".to_string()),
            instance_count: Some(2),
            db_version: Some("16.4".to_string()),
            workload_kind: Some("StatefulSet".to_string()),
            workload_name: Some("pg".to_string()),
            kubernetes_namespace: Some("data".to_string()),
            server_address: Some("pg.data.svc.cluster.local".to_string()),
            server_port: Some(5432),
            member_keys: strings(&["77f76229489f1123", "abfcfa5cbe637094"]),
        }
    );
    // The project's only cluster: its names are also known without it.
    let mut expected: Vec<(String, String, bool)> = [
        "pg.data.svc.cluster.local:5432@prod-k8s",
        "pg.data.svc.cluster.local:5432",
        "pg-headless.data.svc.cluster.local:5432@prod-k8s",
        "pg-headless.data.svc.cluster.local:5432",
        "pg-0.pg-headless.data.svc.cluster.local:5432@prod-k8s",
        "pg-0.pg-headless.data.svc.cluster.local:5432",
        "pg-1.pg-headless.data.svc.cluster.local:5432@prod-k8s",
        "pg-1.pg-headless.data.svc.cluster.local:5432",
    ]
    .iter()
    .enumerate()
    .map(|(index, endpoint)| (endpoint.to_string(), "workload".to_string(), index == 0))
    .collect();
    expected.sort();
    assert_eq!(endpoints(&pool, *database).await?, expected);
    let told = feed(&pool, *database).await?;
    assert_eq!(
        told.first(),
        Some(&(
            "DatabaseServerCreated".to_string(),
            format!(
                "🤖 {} was created automatically: detected from the pods of StatefulSet data/pg on Kubernetes cluster Production.",
                link("PostgreSQL data/pg", *database)
            ),
            format!(
                "**Created by**: No user. OneUptime created this database on its own.\n\n**How it was created**: The Kubernetes agent reports the pods of the cluster. OneUptime found a database engine running in this workload's pods and registered the workload as one database; the Kubernetes Services in front of it became its endpoints.\n\n**Discovered from**: Kubernetes\n\n**Database identifier**: `{identifier}`"
            ),
        ))
    );
    // And then what its project's rules did to it.
    assert_eq!(
        told.iter()
            .map(|(kind, _, _)| kind.as_str())
            .collect::<Vec<_>>(),
        [
            "DatabaseServerCreated",
            "LabelRuleExecuted",
            "OwnerUserAdded",
            "OwnerRuleExecuted"
        ]
    );
    assert_eq!(
        ruled(&pool, "DatabaseServer", &database.to_string()).await?,
        took(&rules)
    );
    let parent = DiscoveryParent {
        platform: DiscoveryPlatform::Kubernetes,
        id: cluster,
        project_id: project,
        identifier: "prod-k8s".to_string(),
        last_seen_at: None,
    };
    assert_eq!(
        d.cache.get(CURSOR_CACHE_KEY).await?,
        Some(parent_rotation_key(&parent))
    );

    // Found again: not made again, nor told again, nor ruled again.
    run(&d).await?;
    assert_eq!(databases(&pool).await?.len(), 1);
    assert_eq!(feed(&pool, *database).await?, told);

    // pg-1 crash-loops: Kubernetes keeps it Running, but its database container waits.
    sqlx::query(r#"UPDATE "KubernetesResource" SET status = $2 WHERE _id = $1"#)
        .bind(pods[1])
        .bind(json!({
            "containerStatuses": [{ "name": "postgres", "ready": false, "state": "waiting" }],
            "conditions": [{ "type": "Ready", "status": "False" }],
        }))
        .execute(&pool)
        .await?;
    run(&d).await?;
    assert_eq!(
        databases(&pool)
            .await?
            .first()
            .map(|(_, row)| row.instance_count),
        Some(Some(1))
    );

    // Its pods are gone; the cluster still reports its other pods.
    sqlx::query(r#"UPDATE "KubernetesResource" SET "deletedAt" = NOW() WHERE _id = ANY($1)"#)
        .bind(&pods)
        .execute(&pool)
        .await?;
    run(&d).await?;
    let after = databases(&pool).await?;
    assert_eq!(
        after.first().map(|(_, row)| row.instance_count),
        Some(Some(0))
    );
    // Only the count: the row is not taken for seen.
    assert_eq!(after.len(), 1);
    Ok(())
}

/// A Compose service's containers are one database, their full ids its members; a container that
/// started a minute ago waits until it has lived ten, then becomes one; a database whose
/// containers stopped runs none.
#[tokio::test]
async fn a_compose_services_containers_are_one_database_and_a_young_container_waits() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let docker = seed_parent(
        &pool,
        project,
        "DockerHost",
        "hostIdentifier",
        "Build box",
        "build-01",
    )
    .await?;
    let podman = seed_parent(
        &pool,
        project,
        "PodmanHost",
        "hostIdentifier",
        "Edge",
        "edge-01",
    )
    .await?;
    let compose = json!({
        "com.docker.compose.project": "shop",
        "com.docker.compose.service": "postgres",
    });
    let mut postgres = Vec::new();
    for (name, id) in [
        ("/shop-postgres-1", format!("{}1", "a".repeat(63))),
        ("/shop-postgres-2", format!("{}2", "a".repeat(63))),
    ] {
        postgres.push(
            seed_container(
                &pool,
                "DockerResource",
                "dockerHostId",
                project,
                docker,
                name,
                &id,
                "postgres:15.6-alpine",
                compose.clone(),
                60,
            )
            .await?,
        );
    }
    seed_container(
        &pool,
        "DockerResource",
        "dockerHostId",
        project,
        docker,
        "/proxy",
        &"c".repeat(64),
        "nginx:1.27",
        json!({}),
        60,
    )
    .await?;
    let cache = seed_container(
        &pool,
        "PodmanResource",
        "podmanHostId",
        project,
        podman,
        "/cache",
        &"b".repeat(64),
        "valkey/valkey:8.0",
        json!({}),
        1,
    )
    .await?;
    let d = deps(&pool);

    assert_eq!(run(&d).await?, 2);

    let found = databases(&pool).await?;
    let [(database, row)] = found.as_slice() else {
        return Err(format!("only the Compose service's database, not {found:?}").into());
    };
    assert_eq!(
        row,
        &Database {
            name: "PostgreSQL shop-postgres".to_string(),
            workload_identifier: Some("postgresql|docker:build-01/shop-postgres".to_string()),
            database_identifier: "postgresql|docker:build-01/shop-postgres".to_string(),
            db_system: "postgresql".to_string(),
            db_system_source: None,
            discovery_source: Some("docker".to_string()),
            instance_count: Some(2),
            db_version: Some("15.6".to_string()),
            workload_kind: Some("Compose service".to_string()),
            workload_name: Some("shop-postgres".to_string()),
            kubernetes_namespace: None,
            server_address: None,
            server_port: None,
            member_keys: strings(&["c6857da43d4bad6e", "f42d5c93e1bd818d"]),
        }
    );
    assert_eq!(endpoints(&pool, *database).await?, Vec::new());
    assert_eq!(
        feed(&pool, *database).await?,
        vec![(
            "DatabaseServerCreated".to_string(),
            format!(
                "🤖 {} was created automatically: detected from Compose service shop-postgres on Docker host Build box.",
                link("PostgreSQL shop-postgres", *database)
            ),
            "**Created by**: No user. OneUptime created this database on its own.\n\n**How it was created**: The Docker agent reports the containers of the host. OneUptime found a database engine running in the containers of this Compose service and registered the service as one database, its containers as members.\n\n**Discovered from**: Docker\n\n**Database identifier**: `postgresql|docker:build-01/shop-postgres`".to_string(),
        )]
    );

    // The Valkey container has run for an hour now.
    sqlx::query(r#"UPDATE "PodmanResource" SET "resourceCreationTimestamp" = NOW() - INTERVAL '1 hour' WHERE _id = $1"#)
        .bind(cache)
        .execute(&pool)
        .await?;
    run(&d).await?;
    let found = databases(&pool).await?;
    let valkey = found
        .iter()
        .find(|(_, row)| row.discovery_source.as_deref() == Some("podman"))
        .ok_or("the Valkey container's database")?;
    assert_eq!(
        (
            valkey.1.name.as_str(),
            valkey.1.workload_identifier.as_deref(),
            valkey.1.db_system.as_str(),
            valkey.1.workload_kind.as_deref(),
            valkey.1.instance_count,
            valkey.1.member_keys.clone(),
        ),
        (
            "Valkey cache",
            Some("redis|podman:edge-01/cache"),
            "valkey",
            Some("Container"),
            Some(1),
            strings(&["cac1037b8b48662d"]),
        )
    );
    let told = feed(&pool, valkey.0).await?;
    assert_eq!(
        told.first().map(|(_, line, _)| line.clone()),
        Some(format!(
            "🤖 {} was created automatically: detected from container cache on Podman host Edge.",
            link("Valkey cache", valkey.0)
        ))
    );

    // The Compose service's containers stopped; the proxy still runs.
    sqlx::query(r#"UPDATE "DockerResource" SET state = 'exited' WHERE _id = ANY($1)"#)
        .bind(&postgres)
        .execute(&pool)
        .await?;
    run(&d).await?;
    let stopped = databases(&pool).await?;
    let compose_row = stopped
        .iter()
        .find(|(id, _)| id == database)
        .ok_or("the Compose service's database")?;
    assert_eq!(compose_row.1.instance_count, Some(0));
    Ok(())
}

/// A MariaDB workload whose Service application traces called first - their row named it MySQL,
/// and discovery archived it while it was quiet - adopts that row rather than making a second
/// one: the row is the workload's now, keeps its endpoints and gains the workload's, is renamed
/// and told corrected by its image, and comes back from the archive. Its pod has run a minute: a
/// row that exists is refreshed from the first sighting.
#[tokio::test]
async fn a_workload_adopts_the_database_traces_found_and_its_image_corrects_the_engine(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let cluster = seed_parent(
        &pool,
        project,
        "KubernetesCluster",
        "clusterIdentifier",
        "Production",
        "prod-k8s",
    )
    .await?;
    let traced = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" ("_id", "createdAt", "updatedAt", "version", "projectId", name, slug,
               "databaseIdentifier", "dbSystem", "serverAddress", "serverPort", "discoverySource",
               "lastSeenAt", "isArchived", "autoArchivedAt", "archivedAt")
           VALUES ($1, NOW() - INTERVAL '20 days', NOW(), 1, $2, 'MySQL shop-db.shop.svc.cluster.local:3306', 'mysql-shop-db',
                   'mysql|shop-db.shop.svc.cluster.local:3306@prod-k8s', 'mysql', 'shop-db.shop.svc.cluster.local',
                   3306, 'client-spans', NOW() - INTERVAL '10 days', true, NOW() - INTERVAL '2 days',
                   NOW() - INTERVAL '2 days')"#,
    )
    .bind(traced)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DatabaseServerEndpoint" ("_id", "createdAt", "updatedAt", "version", "projectId",
               "databaseServerId", endpoint, "isPrimary", source, "lastMatchedAt")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, 'shop-db.shop.svc.cluster.local:3306@prod-k8s', true, 'auto', NOW() - INTERVAL '10 days')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(traced)
    .execute(&pool)
    .await?;
    seed_pod(
        &pool,
        project,
        cluster,
        "shop",
        "shop-db-0",
        json!({ "items": [{ "kind": "StatefulSet", "name": "shop-db" }] }),
        json!({ "containers": [{ "name": "mariadb", "image": "mariadb:11.4", "ports": [{ "containerPort": 3306 }] }] }),
        json!({ "containerStatuses": [{ "name": "mariadb", "ready": true, "state": "running" }] }),
        1,
    )
    .await?;
    let d = deps(&pool);

    run(&d).await?;

    let found = databases(&pool).await?;
    let [(database, row)] = found.as_slice() else {
        return Err(format!("the adopted database alone, not {found:?}").into());
    };
    assert_eq!(*database, traced);
    assert_eq!(
        row,
        &Database {
            name: "MariaDB shop-db.shop.svc.cluster.local:3306".to_string(),
            workload_identifier: Some(
                "mysql|kubernetes:prod-k8s/shop/statefulset/shop-db".to_string()
            ),
            database_identifier: "mysql|shop-db.shop.svc.cluster.local:3306@prod-k8s".to_string(),
            db_system: "mariadb".to_string(),
            db_system_source: Some("container".to_string()),
            discovery_source: Some("client-spans".to_string()),
            instance_count: Some(1),
            db_version: Some("11.4".to_string()),
            workload_kind: Some("StatefulSet".to_string()),
            workload_name: Some("shop-db".to_string()),
            kubernetes_namespace: Some("shop".to_string()),
            server_address: Some("shop-db.shop.svc.cluster.local".to_string()),
            server_port: Some(3306),
            member_keys: row.member_keys.clone(),
        }
    );
    assert_eq!(row.member_keys.len(), 1);
    let archived: (bool, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "isArchived", "autoArchivedAt" FROM "DatabaseServer" WHERE _id = $1"#,
    )
    .bind(traced)
    .fetch_one(&pool)
    .await?;
    assert_eq!(archived, (false, None));
    assert_eq!(
        endpoints(&pool, traced).await?,
        vec![
            (
                "shop-db.shop.svc.cluster.local:3306".to_string(),
                "workload".to_string(),
                false
            ),
            (
                "shop-db.shop.svc.cluster.local:3306@prod-k8s".to_string(),
                "auto".to_string(),
                true
            ),
        ]
    );
    let matched: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "lastMatchedAt" FROM "DatabaseServerEndpoint" WHERE endpoint = 'shop-db.shop.svc.cluster.local:3306@prod-k8s'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(matched.is_some_and(|matched| matched > Utc::now() - Duration::minutes(5)));
    let link = link("MariaDB shop-db.shop.svc.cluster.local:3306", traced);
    assert_eq!(
        feed(&pool, traced)
            .await?
            .into_iter()
            .map(|(kind, line, _)| (kind, line))
            .collect::<Vec<_>>(),
        vec![
            (
                "DatabaseServerUpdated".to_string(),
                format!("🔎 {link} is now identified as **MariaDB** (it was shown as MySQL), from its container image."),
            ),
            (
                "DatabaseServerRestored".to_string(),
                format!("♻️ {link} was restored from the archive automatically - it was seen again after being archived for inactivity."),
            ),
        ]
    );
    Ok(())
}

/// The database of a Deployment `pg` that went away three hours ago, in the project's cluster
/// `prod-k8s`, where a StatefulSet of the same name runs now: its id.
async fn seed_gone_workload(pool: &PgPool, project: Uuid) -> Result<Uuid, AnyError> {
    let cluster = seed_parent(
        pool,
        project,
        "KubernetesCluster",
        "clusterIdentifier",
        "Production",
        "prod-k8s",
    )
    .await?;
    let gone = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" ("_id", "createdAt", "updatedAt", "version", "projectId", name, slug,
               "databaseIdentifier", "workloadIdentifier", "dbSystem", "discoverySource",
               "workloadKind", "workloadName", "kubernetesNamespace", "kubernetesClusterId",
               "instanceCount", "lastSeenAt", "workloadLastSeenAt", "isArchived")
           VALUES ($1, NOW() - INTERVAL '30 days', NOW(), 1, $2, 'PostgreSQL data/pg', 'postgresql-data-pg-old',
                   'postgresql|kubernetes:prod-k8s/data/deployment/pg',
                   'postgresql|kubernetes:prod-k8s/data/deployment/pg', 'postgresql', 'kubernetes',
                   'Deployment', 'pg', 'data', $3, 1, NOW() - INTERVAL '3 hours',
                   NOW() - INTERVAL '3 hours', false)"#,
    )
    .bind(gone)
    .bind(project)
    .bind(cluster)
    .execute(pool)
    .await?;
    seed_pod(
        pool,
        project,
        cluster,
        "data",
        "pg-0",
        json!({ "items": [{ "kind": "StatefulSet", "name": "pg" }] }),
        postgres_pod_spec(),
        serving(60),
        120,
    )
    .await?;
    Ok(gone)
}

/// An address a person gave a database stays with it, whatever workload serves it now.
#[tokio::test]
async fn a_workload_leaves_the_address_a_person_gave_the_workload_that_went_away() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let gone = seed_gone_workload(&pool, project).await?;
    let typed = json!({
        "projectId": project, "databaseServerId": gone,
        "endpoint": "PG.data.svc.cluster.local", "source": "auto",
    });
    add_by_hand(&pool, "DatabaseServerEndpoint", typed).await?;

    run(&deps(&pool)).await?;

    let kept = (
        "pg.data.svc.cluster.local:5432@prod-k8s".to_string(),
        "user".to_string(),
        false,
    );
    assert_eq!(endpoints(&pool, gone).await?, [kept]);
    assert_eq!(databases(&pool).await?.len(), 2);
    Ok(())
}

/// A Deployment moved to a StatefulSet: the old workload's row, unseen for three hours, is a
/// workload that is gone, so the endpoint it held moves to the new workload's row - its primary
/// one, as the new row could not claim it itself - while the old row keeps its history.
#[tokio::test]
async fn a_workload_takes_over_the_endpoints_of_the_workload_that_went_away() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let gone = seed_gone_workload(&pool, project).await?;
    sqlx::query(
        r#"INSERT INTO "DatabaseServerEndpoint" ("_id", "createdAt", "updatedAt", "version", "projectId",
               "databaseServerId", endpoint, "isPrimary", source, "lastMatchedAt")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, 'pg.data.svc.cluster.local:5432@prod-k8s', true, 'workload', NOW() - INTERVAL '3 hours')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(gone)
    .execute(&pool)
    .await?;
    let d = deps(&pool);

    run(&d).await?;

    let found = databases(&pool).await?;
    let new = found
        .iter()
        .find(|(id, _)| *id != gone)
        .ok_or("the StatefulSet's database")?;
    assert_eq!(
        new.1.workload_identifier.as_deref(),
        Some("postgresql|kubernetes:prod-k8s/data/statefulset/pg")
    );
    assert_eq!(
        endpoints(&pool, new.0).await?,
        vec![
            (
                "pg.data.svc.cluster.local:5432".to_string(),
                "workload".to_string(),
                false
            ),
            (
                "pg.data.svc.cluster.local:5432@prod-k8s".to_string(),
                "workload".to_string(),
                true
            ),
        ]
    );
    assert_eq!(endpoints(&pool, gone).await?, Vec::new());
    // The old row is left as it was: the sweep retires it once nothing sees it.
    let old = found
        .iter()
        .find(|(id, _)| *id == gone)
        .ok_or("the Deployment's database")?;
    assert_eq!(old.1.instance_count, Some(0));
    Ok(())
}

/// Captures formatted `tracing` messages emitted on the test's thread without pulling in
/// `tracing_subscriber`.
#[derive(Clone, Default)]
struct CapturedLogs {
    lines: Arc<Mutex<Vec<String>>>,
}

struct MessageVisitor(String);

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0 = value.to_string();
        }
    }
}

impl Subscriber for CapturedLogs {
    fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _span: &Id, _values: &Record<'_>) {}

    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut visitor = MessageVisitor(String::new());
        event.record(&mut visitor);
        if !visitor.0.is_empty() {
            if let Ok(mut lines) = self.lines.lock() {
                lines.push(visitor.0);
            }
        }
    }

    fn enter(&self, _span: &Id) {}

    fn exit(&self, _span: &Id) {}
}

impl CapturedLogs {
    fn snapshot(&self) -> Vec<String> {
        self.lines
            .lock()
            .map(|lines| lines.clone())
            .unwrap_or_default()
    }
}

fn valkey_pod_spec() -> Value {
    json!({
        "containers": [{
            "name": "valkey",
            "image": "valkey/valkey:8.0",
            "ports": [{ "containerPort": 6379 }]
        }]
    })
}

/// #15825: `adopt_same_workload_of_engine_family` logs the re-key message only when its guarded
/// `UPDATE` actually changed a row (`rows_affected() > 0`), never when another run won the row.
#[tokio::test]
async fn rekeying_an_engine_family_workload_logs_only_when_the_guarded_write_changed_a_row(
) -> TestResult {
    // 1. Uncontested re-key: the guarded UPDATE changes the row and logs once.
    {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = seed_project(&pool).await?;
        let cluster = seed_parent(
            &pool,
            project,
            "KubernetesCluster",
            "clusterIdentifier",
            "Production",
            "prod-k8s",
        )
        .await?;
        let server_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DatabaseServer" ("_id", "createdAt", "updatedAt", "version", "projectId", name, slug,
                   "databaseIdentifier", "workloadIdentifier", "dbSystem", "discoverySource",
                   "workloadKind", "workloadName", "kubernetesNamespace", "kubernetesClusterId",
                   "instanceCount", "lastSeenAt", "workloadLastSeenAt", "isArchived")
               VALUES ($1, NOW() - INTERVAL '30 days', NOW(), 1, $2, 'Valkey cache/sessions', 'valkey-cache-sessions',
                       'valkey|kubernetes:prod-k8s/cache/statefulset/sessions',
                       'valkey|kubernetes:prod-k8s/cache/statefulset/sessions', 'valkey', 'kubernetes',
                       'StatefulSet', 'sessions', 'cache', $3, 1, NOW() - INTERVAL '2 hours',
                       NOW() - INTERVAL '2 hours', false)"#,
        )
        .bind(server_id)
        .bind(project)
        .bind(cluster)
        .execute(&pool)
        .await?;
        seed_pod(
            &pool,
            project,
            cluster,
            "cache",
            "sessions-0",
            json!({ "items": [{ "kind": "StatefulSet", "name": "sessions" }] }),
            valkey_pod_spec(),
            serving(60),
            120,
        )
        .await?;
        let logs = CapturedLogs::default();
        let d = deps(&pool);

        run(&d).with_subscriber(logs.clone()).await?;

        let rekey_lines: Vec<String> = logs
            .snapshot()
            .into_iter()
            .filter(|line| line.contains("the same workload under an engine of the same family"))
            .collect();
        assert_eq!(
            rekey_lines.len(),
            1,
            "expected 1 re-key log: {rekey_lines:?}"
        );
        assert!(rekey_lines[0].contains("redis|kubernetes:prod-k8s/cache/statefulset/sessions"));
        let updated_id: Option<String> = sqlx::query_scalar(
            r#"SELECT "workloadIdentifier" FROM "DatabaseServer" WHERE _id = $1"#,
        )
        .bind(server_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            updated_id.as_deref(),
            Some("redis|kubernetes:prod-k8s/cache/statefulset/sessions")
        );
    }

    // 2. Contended re-key (guarded UPDATE affects 0 rows): must NOT log the re-key message.
    {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = seed_project(&pool).await?;
        let cluster = seed_parent(
            &pool,
            project,
            "KubernetesCluster",
            "clusterIdentifier",
            "Production",
            "prod-k8s",
        )
        .await?;
        let server_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DatabaseServer" ("_id", "createdAt", "updatedAt", "version", "projectId", name, slug,
                   "databaseIdentifier", "workloadIdentifier", "dbSystem", "discoverySource",
                   "workloadKind", "workloadName", "kubernetesNamespace", "kubernetesClusterId",
                   "instanceCount", "lastSeenAt", "workloadLastSeenAt", "isArchived")
               VALUES ($1, NOW() - INTERVAL '30 days', NOW(), 1, $2, 'Valkey cache/sessions', 'valkey-cache-sessions',
                       'valkey|kubernetes:prod-k8s/cache/statefulset/sessions',
                       'valkey|kubernetes:prod-k8s/cache/statefulset/sessions', 'valkey', 'kubernetes',
                       'StatefulSet', 'sessions', 'cache', $3, 1, NOW() - INTERVAL '2 hours',
                       NOW() - INTERVAL '2 hours', false)"#,
        )
        .bind(server_id)
        .bind(project)
        .bind(cluster)
        .execute(&pool)
        .await?;
        // Simulate another concurrent run winning the re-key between SELECT and UPDATE so the
        // guarded UPDATE returns Ok with rows_affected() == 0.
        sqlx::query(
            r#"CREATE FUNCTION skip_rekey_update() RETURNS trigger AS $$
               BEGIN
                   IF OLD."workloadIdentifier" = 'valkey|kubernetes:prod-k8s/cache/statefulset/sessions'
                      AND NEW."workloadIdentifier" = 'redis|kubernetes:prod-k8s/cache/statefulset/sessions' THEN
                       RETURN NULL;
                   END IF;
                   RETURN NEW;
               END;
               $$ LANGUAGE plpgsql"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"CREATE TRIGGER skip_rekey_update_trigger
               BEFORE UPDATE ON "DatabaseServer"
               FOR EACH ROW EXECUTE FUNCTION skip_rekey_update()"#,
        )
        .execute(&pool)
        .await?;
        seed_pod(
            &pool,
            project,
            cluster,
            "cache",
            "sessions-0",
            json!({ "items": [{ "kind": "StatefulSet", "name": "sessions" }] }),
            valkey_pod_spec(),
            serving(60),
            120,
        )
        .await?;
        let logs = CapturedLogs::default();
        let d = deps(&pool);

        run(&d).with_subscriber(logs.clone()).await?;

        let rekey_lines: Vec<String> = logs
            .snapshot()
            .into_iter()
            .filter(|line| line.contains("the same workload under an engine of the same family"))
            .collect();
        assert!(
            rekey_lines.is_empty(),
            "must not log re-key when guarded UPDATE matched 0 rows: {rekey_lines:?}"
        );
    }

    Ok(())
}

/// #15825: `zero_unseen_workloads` counts a workload as scaled to zero only when its guarded
/// `UPDATE` actually changed a row (`rows_affected() > 0`), never when a concurrent run won.
#[tokio::test]
async fn zeroing_an_unseen_workload_counts_scaled_to_zero_only_when_the_guarded_write_changed_a_row(
) -> TestResult {
    // 1. Uncontested zeroing: instanceCount becomes 0 and summary logs "1 scaled to zero".
    {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = seed_project(&pool).await?;
        let cluster = seed_parent(
            &pool,
            project,
            "KubernetesCluster",
            "clusterIdentifier",
            "Production",
            "prod-k8s",
        )
        .await?;
        let gone = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DatabaseServer" ("_id", "createdAt", "updatedAt", "version", "projectId", name, slug,
                   "databaseIdentifier", "workloadIdentifier", "dbSystem", "discoverySource",
                   "workloadKind", "workloadName", "kubernetesNamespace", "kubernetesClusterId",
                   "instanceCount", "lastSeenAt", "workloadLastSeenAt", "isArchived")
               VALUES ($1, NOW() - INTERVAL '30 days', NOW(), 1, $2, 'PostgreSQL data/pg', 'postgresql-data-pg',
                       'postgresql|kubernetes:prod-k8s/data/statefulset/pg',
                       'postgresql|kubernetes:prod-k8s/data/statefulset/pg', 'postgresql', 'kubernetes',
                       'StatefulSet', 'pg', 'data', $3, 2, NOW() - INTERVAL '1 hour',
                       NOW() - INTERVAL '1 hour', false)"#,
        )
        .bind(gone)
        .bind(project)
        .bind(cluster)
        .execute(&pool)
        .await?;
        // A live unrelated pod proves the cluster's agent is still reporting inventory.
        seed_pod(
            &pool,
            project,
            cluster,
            "web",
            "proxy-0",
            json!({ "items": [{ "kind": "ReplicaSet", "name": "proxy-abc" }] }),
            json!({ "containers": [{ "name": "proxy", "image": "nginx:1.27" }] }),
            serving(60),
            120,
        )
        .await?;

        let logs = CapturedLogs::default();
        let d = deps(&pool);

        run(&d).with_subscriber(logs.clone()).await?;

        let count: Option<i32> =
            sqlx::query_scalar(r#"SELECT "instanceCount" FROM "DatabaseServer" WHERE _id = $1"#)
                .bind(gone)
                .fetch_one(&pool)
                .await?;
        assert_eq!(count, Some(0));
        let summary_lines: Vec<String> = logs
            .snapshot()
            .into_iter()
            .filter(|line| line.contains("1 scaled to zero"))
            .collect();
        assert_eq!(
            summary_lines.len(),
            1,
            "expected '1 scaled to zero' summary when guarded UPDATE succeeded: {:?}",
            logs.snapshot()
        );
    }

    // 2. Contended zeroing (guarded UPDATE affects 0 rows): instanceCount untouched, not counted.
    {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = seed_project(&pool).await?;
        let cluster = seed_parent(
            &pool,
            project,
            "KubernetesCluster",
            "clusterIdentifier",
            "Production",
            "prod-k8s",
        )
        .await?;
        let gone = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DatabaseServer" ("_id", "createdAt", "updatedAt", "version", "projectId", name, slug,
                   "databaseIdentifier", "workloadIdentifier", "dbSystem", "discoverySource",
                   "workloadKind", "workloadName", "kubernetesNamespace", "kubernetesClusterId",
                   "instanceCount", "lastSeenAt", "workloadLastSeenAt", "isArchived")
               VALUES ($1, NOW() - INTERVAL '30 days', NOW(), 1, $2, 'PostgreSQL data/pg', 'postgresql-data-pg',
                       'postgresql|kubernetes:prod-k8s/data/statefulset/pg',
                       'postgresql|kubernetes:prod-k8s/data/statefulset/pg', 'postgresql', 'kubernetes',
                       'StatefulSet', 'pg', 'data', $3, 2, NOW() - INTERVAL '1 hour',
                       NOW() - INTERVAL '1 hour', false)"#,
        )
        .bind(gone)
        .bind(project)
        .bind(cluster)
        .execute(&pool)
        .await?;
        // Simulate another run updating instanceCount between SELECT and UPDATE so the guarded
        // UPDATE returns Ok with rows_affected() == 0.
        sqlx::query(
            r#"CREATE FUNCTION skip_zero_update() RETURNS trigger AS $$
               BEGIN
                   IF NEW."instanceCount" = 0 AND OLD."instanceCount" = 2 THEN
                       RETURN NULL;
                   END IF;
                   RETURN NEW;
               END;
               $$ LANGUAGE plpgsql"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"CREATE TRIGGER skip_zero_update_trigger
               BEFORE UPDATE ON "DatabaseServer"
               FOR EACH ROW EXECUTE FUNCTION skip_zero_update()"#,
        )
        .execute(&pool)
        .await?;
        seed_pod(
            &pool,
            project,
            cluster,
            "web",
            "proxy-0",
            json!({ "items": [{ "kind": "ReplicaSet", "name": "proxy-abc" }] }),
            json!({ "containers": [{ "name": "proxy", "image": "nginx:1.27" }] }),
            serving(60),
            120,
        )
        .await?;

        let logs = CapturedLogs::default();
        let d = deps(&pool);

        run(&d).with_subscriber(logs.clone()).await?;

        let count: Option<i32> =
            sqlx::query_scalar(r#"SELECT "instanceCount" FROM "DatabaseServer" WHERE _id = $1"#)
                .bind(gone)
                .fetch_one(&pool)
                .await?;
        assert_eq!(count, Some(2));
        let summary_lines: Vec<String> = logs
            .snapshot()
            .into_iter()
            .filter(|line| line.contains("scaled to zero"))
            .collect();
        assert!(
            summary_lines.is_empty(),
            "must not count or log scaled to zero when guarded UPDATE matched 0 rows: {summary_lines:?}"
        );
    }

    Ok(())
}

#[tokio::test]
async fn discovery_handles_empty_cluster_container_image_fallback_over_budget_and_multi_cluster(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;

    // Empty cluster (0 pods -> early Ok(None)) + second cluster (tests >1 clusters + memo hit).
    let empty_cluster = seed_parent(
        &pool,
        project,
        "KubernetesCluster",
        "clusterIdentifier",
        "Empty",
        "empty-k8s",
    )
    .await?;
    let active_cluster = seed_parent(
        &pool,
        project,
        "KubernetesCluster",
        "clusterIdentifier",
        "Active",
        "active-k8s",
    )
    .await?;
    let _ = empty_cluster;

    // Seed a pod with NO images in spec so discovery falls back to KubernetesContainer table!
    seed_pod(
        &pool,
        project,
        active_cluster,
        "data",
        "pg-fallback-0",
        json!({ "items": [{ "kind": "StatefulSet", "name": "pg-fallback" }] }),
        json!({ "containers": [{ "name": "postgres" }] }),
        serving(60),
        120,
    )
    .await?;
    sqlx::query(
        r#"UPDATE "KubernetesContainer"
           SET image = 'postgres:16.2'
           WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
             AND "podNamespaceKey" = 'data' AND "podName" = 'pg-fallback-0' AND name = 'postgres'"#,
    )
    .bind(project)
    .bind(active_cluster)
    .execute(&pool)
    .await?;

    // 1. Over-budget run (budget=0) records over_budget and creates 0 rows.
    let mut env_zero = ou_config::EnvSource::new();
    env_zero.set("DATABASE_SERVER_AUTO_CREATE_BUDGET", "0");
    let d_zero = deps(&pool).with_env(env_zero);
    run(&d_zero).await?;
    let count_zero: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DatabaseServer" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(count_zero, 0);

    // 2. Normal run creates the database from the KubernetesContainer image fallback!
    let d = deps(&pool);
    run(&d).await?;
    let count_created: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DatabaseServer" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(count_created, 1);

    // 3. Running with a fresh Docker host with 0 containers exercises the empty-containers path,
    // a blank-identifier parent is skipped by list_connected_parents, a duplicate cluster
    // identifier exercises skipped-duplicate logging, and a passed deadline stops cleanly before
    // visiting remaining parents.
    let _empty_docker = seed_parent(
        &pool,
        project,
        "DockerHost",
        "hostIdentifier",
        "EmptyDocker",
        "empty-docker",
    )
    .await?;
    let _blank_docker = seed_parent(
        &pool,
        project,
        "DockerHost",
        "hostIdentifier",
        "BlankDocker",
        "   ",
    )
    .await?;
    let _dup_cluster = seed_parent(
        &pool,
        project,
        "KubernetesCluster",
        "clusterIdentifier",
        "ActiveDup",
        " active-k8s ",
    )
    .await?;
    run(&d).await?;

    // 4. More than MAX_CONTAINERS_PER_HOST running containers on a Docker host truncates at the
    // cap and leaves an existing DatabaseServer un-zeroed rather than treating unseen rows as gone.
    let crowded_docker = seed_parent(
        &pool,
        project,
        "DockerHost",
        "hostIdentifier",
        "CrowdedDocker",
        "crowded-docker",
    )
    .await?;
    let existing_db = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" (
               "_id", "createdAt", "updatedAt", "version", "projectId", name, slug,
               "databaseIdentifier", "workloadIdentifier", "dbSystem", "discoverySource",
               "workloadKind", "workloadName", "dockerHostId", "instanceCount",
               "lastSeenAt", "workloadLastSeenAt", "isArchived"
           ) VALUES (
               $1, NOW() - INTERVAL '1 hour', NOW(), 1, $2, 'Postgres kept', 'postgres-kept',
               'postgresql|docker:crowded-docker/kept', 'postgresql|docker:crowded-docker/kept',
               'postgresql', 'docker', 'Container', 'kept', $3, 1,
               NOW() - INTERVAL '1 hour', NOW() - INTERVAL '1 hour', false
           )"#,
    )
    .bind(existing_db)
    .bind(project)
    .bind(crowded_docker)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DockerResource" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "dockerHostId",
               "kind", "name", "containerId", "imageName", "state", "labels", "lastSeenAt",
               "resourceCreationTimestamp"
           )
           SELECT gen_random_uuid(), NOW(), NOW(), 1, $1, $2,
                  'Container', 'web-' || lpad(g::text, 5, '0'), 'cid-' || g::text,
                  'nginx:1.27', 'running', '{}'::jsonb, NOW(), NOW() - INTERVAL '1 hour'
           FROM generate_series(1, $3) AS g"#,
    )
    .bind(project)
    .bind(crowded_docker)
    .bind(i64::try_from(MAX_CONTAINERS_PER_HOST + 1)?)
    .execute(&pool)
    .await?;
    run(&d).await?;
    let kept_instances: i32 =
        sqlx::query_scalar(r#"SELECT "instanceCount" FROM "DatabaseServer" WHERE "_id" = $1"#)
            .bind(existing_db)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        kept_instances, 1,
        "truncated container listing must not zero existing database workloads"
    );

    // Passed deadline exercises stopped_at_deadline branch.
    let mut reg = DomainExecutorRegistry::ported_only();
    register_executors(&mut reg, &d);
    let spec = find_job_spec(DISCOVER_CONTAINER_DATABASES_JOB, false).ok_or("missing job spec")?;
    let exec = reg.resolve(spec);
    let res = run_job(
        exec.as_ref(),
        DISCOVER_CONTAINER_DATABASES_JOB,
        passed_deadline(),
    )
    .await??;
    assert_eq!(res.records_processed, 0);

    // Unreachable PG pool exercises list_connected_parents error reporting (records report failure & returns 0).
    let bad_pool = unreachable_pool()?;
    let bad_d = deps(&bad_pool);
    assert_eq!(run(&bad_d).await?, 0);
    Ok(())
}
