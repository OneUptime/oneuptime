//! `DatabaseServer:CleanupStaleResources` and `MessageQueue:CleanupStaleResources` on a real
//! PostgreSQL, run as the worker runs them: a database whose collector went quiet is
//! disconnected; one application traces made for a client's socket is deleted; a discovered
//! database or queue nobody saw or looked after is archived (the database's feed says so),
//! while one a person added, labelled, renamed, described or restored, or one whose cluster
//! went quiet before it, is left as it is.

use crate::common::{
    add_by_hand, deps, run_job, unreachable_pool, write_unchecked, AnyError, TestResult,
};
use chrono::{DateTime, Duration, Utc};
use ou_telemetry_jobs::register_executors;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn seed_project(pool: &PgPool) -> Result<Uuid, AnyError> {
    let project = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
               VALUES ('{project}', NOW(), NOW(), 1, 'Cleanup', 'cleanup-{}')"#,
            &project.simple().to_string()[..8]
        ),
    )
    .await?;
    Ok(project)
}

fn at(time: DateTime<Utc>) -> String {
    format!("'{}'::timestamptz", time.to_rfc3339())
}

/// A database row, `columns` holding the rest (`"name" = '…'`-free: a list of extra columns and
/// their values).
#[allow(clippy::too_many_arguments)]
async fn seed_database(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    source: &str,
    server: (&str, i32),
    last_seen: DateTime<Utc>,
    extra_columns: &str,
    extra_values: &str,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "DatabaseServer" (_id, "createdAt", "updatedAt", version, "projectId", name, slug,
                   "databaseIdentifier", "dbSystem", "serverAddress", "serverPort", "discoverySource",
                   "lastSeenAt", "isArchived"{extra_columns})
               VALUES ('{id}', {created}, NOW(), 1, '{project}', '{name}', 'db-{short}',
                   'postgresql|{id}', 'postgresql', '{address}', {port}, '{source}', {seen}, false{extra_values})"#,
            created = at(last_seen),
            short = &id.simple().to_string()[..8],
            address = server.0,
            port = server.1,
            seen = at(last_seen),
        ),
    )
    .await?;
    Ok(id)
}

pub async fn run(deps: &ExecutorDeps, job: &str) -> Result<u64, AnyError> {
    let mut registry = DomainExecutorRegistry::ported_only();
    register_executors(&mut registry, deps);
    let spec = find_job_spec(job, false).ok_or("the catalog has the job")?;
    let result = run_job(registry.resolve(spec).as_ref(), job, JobDeadline::none()).await??;
    Ok(result.records_processed)
}

async fn database(pool: &PgPool, id: Uuid) -> Result<sqlx::postgres::PgRow, AnyError> {
    Ok(sqlx::query(
        r#"SELECT "otelCollectorStatus", "isArchived", "autoArchivedAt", "deletedAt"
           FROM "DatabaseServer" WHERE _id = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn a_quiet_collector_is_disconnected_a_client_s_socket_deleted_and_an_unseen_database_archived(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool);
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    let fresh = now - Duration::minutes(5);
    let long_ago = now - Duration::days(10);

    // 1. Collectors: quiet for 30 minutes, or never heard of, against one heard 5 minutes ago.
    let quiet = seed_database(
        &pool,
        project,
        "Quiet",
        "collector",
        ("quiet.example.com", 5432),
        fresh,
        r#", "otelCollectorStatus", "collectorLastSeenAt""#,
        &format!(", 'connected', {}", at(now - Duration::minutes(30))),
    )
    .await?;
    let never = seed_database(
        &pool,
        project,
        "Never",
        "collector",
        ("never.example.com", 5432),
        fresh,
        r#", "otelCollectorStatus""#,
        ", 'connected'",
    )
    .await?;
    let reporting = seed_database(
        &pool,
        project,
        "Reporting",
        "collector",
        ("reporting.example.com", 5432),
        fresh,
        r#", "otelCollectorStatus", "collectorLastSeenAt""#,
        &format!(", 'connected', {}", at(fresh)),
    )
    .await?;

    // 2. Traces' rows for a client's end of a connection, and two somebody looked after.
    let socket = seed_database(
        &pool,
        project,
        "PostgreSQL 10.0.0.5:40123",
        "client-spans",
        ("10.0.0.5", 40123),
        fresh,
        "",
        "",
    )
    .await?;
    let renamed_socket = seed_database(
        &pool,
        project,
        "Payments replica",
        "client-spans",
        ("10.0.0.6", 40124),
        fresh,
        "",
        "",
    )
    .await?;
    let described_socket = seed_database(
        &pool,
        project,
        "PostgreSQL 10.0.0.7:40125",
        "client-spans",
        ("10.0.0.7", 40125),
        fresh,
        ", description",
        ", 'The reporting copy'",
    )
    .await?;
    for (id, endpoint) in [
        (socket, "10.0.0.5:40123"),
        (renamed_socket, "10.0.0.6:40124"),
        (described_socket, "10.0.0.7:40125"),
    ] {
        write_unchecked(
            &pool,
            &format!(
                r#"INSERT INTO "DatabaseServerEndpoint" (_id, "createdAt", "updatedAt", version, "projectId",
                       "databaseServerId", endpoint, "isPrimary", source)
                   VALUES ('{}', NOW(), NOW(), 1, '{project}', '{id}', '{endpoint}', true, 'auto')"#,
                Uuid::new_v4()
            ),
        )
        .await?;
    }

    // 3. Unseen for ten days: archived, unless a person added it, labelled it, or its
    //    cluster went quiet before it; a label a rule attached does not count.
    let unseen = seed_database(
        &pool,
        project,
        "PostgreSQL orders.example.com:5432",
        "client-spans",
        ("orders.example.com", 5432),
        long_ago,
        "",
        "",
    )
    .await?;
    let manual = seed_database(
        &pool,
        project,
        "Billing",
        "manual",
        ("billing.example.com", 5432),
        long_ago,
        "",
        "",
    )
    .await?;
    let labelled = seed_database(
        &pool,
        project,
        "PostgreSQL labelled.example.com:5432",
        "client-spans",
        ("labelled.example.com", 5432),
        long_ago,
        "",
        "",
    )
    .await?;
    let ruled = seed_database(
        &pool,
        project,
        "PostgreSQL ruled.example.com:5432",
        "client-spans",
        ("ruled.example.com", 5432),
        long_ago,
        "",
        "",
    )
    .await?;
    let (person_label, rule_label) = (Uuid::new_v4(), Uuid::new_v4());
    for label in [person_label, rule_label] {
        write_unchecked(
            &pool,
            &format!(
                r#"INSERT INTO "Label" (_id, "createdAt", "updatedAt", version, "projectId", name, slug, color)
                   VALUES ('{label}', NOW(), NOW(), 1, '{project}', 'L {short}', 'l-{short}', '#000000')"#,
                short = &label.simple().to_string()[..8]
            ),
        )
        .await?;
    }
    for (id, label) in [(labelled, person_label), (ruled, rule_label)] {
        write_unchecked(
            &pool,
            &format!(
                r#"INSERT INTO "DatabaseServerLabel" ("databaseServerId", "labelId") VALUES ('{id}', '{label}')"#
            ),
        )
        .await?;
    }
    write_unchecked(
        &pool,
        &format!(
            r#"UPDATE "DatabaseServer" SET "automaticAssignments" = '{{"labelIds": ["{rule_label}"]}}'::jsonb
               WHERE _id = '{ruled}'"#
        ),
    )
    .await?;
    let cluster = Uuid::new_v4();
    write_unchecked(
        &pool,
        &format!(
            r#"INSERT INTO "KubernetesCluster" (_id, "createdAt", "updatedAt", version, "projectId", name, slug,
                   "clusterIdentifier", "lastSeenAt")
               VALUES ('{cluster}', NOW(), NOW(), 1, '{project}', 'Prod', 'prod-{short}', 'prod', {seen})"#,
            short = &cluster.simple().to_string()[..8],
            seen = at(long_ago + Duration::minutes(30)),
        ),
    )
    .await?;
    let in_a_quiet_cluster = seed_database(
        &pool,
        project,
        "PostgreSQL shop/pg",
        "kubernetes",
        ("pg.shop.svc.cluster.local", 5432),
        long_ago,
        r#", "kubernetesClusterId""#,
        &format!(", '{cluster}'"),
    )
    .await?;

    run(&deps, "DatabaseServer:CleanupStaleResources").await?;

    for (id, status) in [
        (quiet, "disconnected"),
        (never, "disconnected"),
        (reporting, "connected"),
    ] {
        assert_eq!(
            database(&pool, id)
                .await?
                .try_get::<Option<String>, _>("otelCollectorStatus")?
                .as_deref(),
            Some(status),
            "{id}"
        );
    }

    // Deleted for good, as Node's deleteOneById deletes.
    let left: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT _id FROM "DatabaseServer" WHERE _id = $1"#)
            .bind(socket)
            .fetch_optional(&pool)
            .await?;
    assert_eq!(left, None);
    for kept in [renamed_socket, described_socket] {
        assert!(database(&pool, kept)
            .await?
            .try_get::<Option<DateTime<Utc>>, _>("deletedAt")?
            .is_none());
    }

    for (id, archived) in [
        (unseen, true),
        (ruled, true),
        (manual, false),
        (labelled, false),
        (in_a_quiet_cluster, false),
        (reporting, false),
    ] {
        let row = database(&pool, id).await?;
        assert_eq!(row.try_get::<bool, _>("isArchived")?, archived, "{id}");
        assert_eq!(
            row.try_get::<Option<DateTime<Utc>>, _>("autoArchivedAt")?
                .is_some(),
            archived,
            "{id}"
        );
    }
    let feed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "DatabaseServerFeed"
           WHERE "databaseServerId" = $1 AND "databaseServerFeedEventType" = 'DatabaseServerArchived'"#,
    )
    .bind(unseen)
    .fetch_all(&pool)
    .await?;
    assert_eq!(feed.len(), 1, "{feed:?}");
    assert!(
        feed[0].contains("was automatically archived - not seen for 7 days."),
        "{}",
        feed[0]
    );
    Ok(())
}

/// Whatever is sent beside the address, it is a person's.
#[tokio::test]
async fn an_unseen_database_a_person_gave_an_address_is_not_archived() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let long_ago = Utc::now() - Duration::days(10);
    let mut databases = Vec::new();
    for address in ["orders.example.com", "billing.example.com"] {
        let (name, server) = (format!("PostgreSQL {address}:5432"), (address, 5432));
        let database = seed_database(
            &pool,
            project,
            &name,
            "client-spans",
            server,
            long_ago,
            "",
            "",
        );
        databases.push(database.await?);
    }
    let address = json!({
        "projectId": project, "databaseServerId": databases[0],
        "endpoint": "10.0.0.7", "source": "auto",
    });
    add_by_hand(&pool, "DatabaseServerEndpoint", address).await?;

    run(&deps(&pool), "DatabaseServer:CleanupStaleResources").await?;

    let archived: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT _id FROM "DatabaseServer" WHERE "isArchived""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(archived, [databases[1]]);
    Ok(())
}

#[tokio::test]
async fn an_unseen_discovered_queue_is_archived_unless_a_person_looked_after_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool);
    let project = seed_project(&pool).await?;
    let long_ago = Utc::now() - Duration::days(10);
    let mut queues = Vec::new();
    for (name, destination, source, description, restored) in [
        ("orders.events", "orders.events", "traces", "NULL", "NULL"),
        ("Orders feed", "orders.feed", "traces", "NULL", "NULL"),
        (
            "orders.audit",
            "orders.audit",
            "traces",
            "'Kept for audits'",
            "NULL",
        ),
        ("orders.manual", "orders.manual", "manual", "NULL", "NULL"),
        (
            "orders.restored",
            "orders.restored",
            "broker-metrics",
            "NULL",
            "NOW() - INTERVAL '2 days'",
        ),
    ] {
        let id = Uuid::new_v4();
        write_unchecked(
            &pool,
            &format!(
                r#"INSERT INTO "MessageQueue" (_id, "createdAt", "updatedAt", version, "projectId", name, slug,
                       "queueIdentifier", "messagingSystem", "destinationName", "discoverySource",
                       description, "manuallyRestoredAt", "lastSeenAt", "isArchived")
                   VALUES ('{id}', {seen}, NOW(), 1, '{project}', '{name}', 'q-{short}', 'kafka|{destination}',
                       'kafka', '{destination}', '{source}', {description}, {restored}, {seen}, false)"#,
                seen = at(long_ago),
                short = &id.simple().to_string()[..8],
            ),
        )
        .await?;
        queues.push(id);
    }

    assert_eq!(run(&deps, "MessageQueue:CleanupStaleResources").await?, 1);
    let archived: Vec<bool> = {
        let mut archived = Vec::new();
        for id in &queues {
            archived.push(
                sqlx::query(r#"SELECT "isArchived" FROM "MessageQueue" WHERE _id = $1"#)
                    .bind(id)
                    .fetch_one(&pool)
                    .await?
                    .try_get::<bool, _>("isArchived")?,
            );
        }
        archived
    };
    assert_eq!(archived, vec![true, false, false, false, false]);
    Ok(())
}

#[tokio::test]
async fn cleanup_jobs_surface_database_errors_and_archive_workload_databases() -> TestResult {
    // 1. Unreachable PG fails both cleanup jobs cleanly without panicking.
    let bad_pool = unreachable_pool()?;
    let bad_deps = deps(&bad_pool);
    assert!(run(&bad_deps, "DatabaseServer:CleanupStaleResources")
        .await
        .is_err());
    assert!(run(&bad_deps, "MessageQueue:CleanupStaleResources")
        .await
        .is_err());

    // 2. Archiving a workload database with days=1 uses singular "day" & workload restore wording.
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut env = ou_config::EnvSource::new();
    env.set("DATABASE_SERVER_AUTO_ARCHIVE_DAYS", "1");
    let custom_deps = deps(&pool).with_env(env);
    let project = seed_project(&pool).await?;
    let stale_at = Utc::now() - Duration::days(3);
    let workload_id = seed_database(
        &pool,
        project,
        "PostgreSQL shop/orders",
        "kubernetes",
        ("orders.shop.svc.cluster.local", 5432),
        stale_at,
        r#", "workloadIdentifier""#,
        ", 'postgresql|kubernetes:prod/shop/statefulset/orders'",
    )
    .await?;
    let changed = run(&custom_deps, "DatabaseServer:CleanupStaleResources").await?;
    assert_eq!(changed, 1);
    let more: String = sqlx::query_scalar(
        r#"SELECT "moreInformationInMarkdown" FROM "DatabaseServerFeed"
           WHERE "databaseServerId" = $1 AND "databaseServerFeedEventType" = 'DatabaseServerArchived'"#,
    )
    .bind(workload_id)
    .fetch_one(&pool)
    .await?;
    assert!(more.contains("1 day"), "{more}");
    assert!(
        more.contains("application traces alone do not restore it"),
        "{more}"
    );
    Ok(())
}
