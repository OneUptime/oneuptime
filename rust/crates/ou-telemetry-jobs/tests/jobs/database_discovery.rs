//! `TelemetryEntity:ComputeServiceDependencies`' database step against a real ClickHouse and
//! PostgreSQL (`discoverDatabaseServersForProject`): database `CLIENT` spans are written as
//! the ingest writes them, the step runs over their window, and the rows it leaves are read
//! back - a database made for a busy endpoint named by host, with its endpoint and its
//! Created feed item; nothing made for a quiet one, an address, a real user monitoring
//! client's calls or past the budget; a database that owns its endpoint seen, and restored
//! when discovery had archived it; a managed cluster's members one database.

use crate::common::{
    add_by_hand, clickhouse_with, deps, unreachable_clickhouse, unreachable_pool, write_unchecked,
    AnyError, TestResult,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, took};
use ou_telemetry_jobs::database_discovery::{
    discover_database_servers, AutoCreateBudget, DatabaseDiscoverySettings, CLIENT_SPANS,
};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const RETENTION_DATE: &str = "2099-01-01 00:00:00";

fn ch_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

async fn insert_spans(ch: &ClickHouseClient, rows: &[Value]) -> Result<(), AnyError> {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes("SpanItemV3", body.as_bytes())
        .await?;
    Ok(())
}

/// `count` client spans named `name`, each with `attributes` (the resource's under
/// `resource.`, as stored rows hold them).
fn calls(
    project: Uuid,
    at: DateTime<Utc>,
    count: usize,
    name: &str,
    attributes: &[(&str, &str)],
) -> Vec<Value> {
    let attributes: Map<String, Value> = attributes
        .iter()
        .map(|(key, value)| ((*key).to_string(), json!(value)))
        .collect();
    (0..count)
        .map(|index| {
            json!({
                "projectId": project.to_string(),
                "primaryEntityId": Uuid::new_v4().to_string(),
                "primaryEntityType": "Service",
                "traceId": format!("trace-{index}"),
                "spanId": format!("{name}-{index}-{}", Uuid::new_v4().simple()),
                "name": name,
                "kind": "SPAN_KIND_CLIENT",
                "startTime": ch_time(at),
                "attributes": attributes,
                "retentionDate": RETENTION_DATE,
            })
        })
        .collect()
}

/// A PostgreSQL call's attributes.
fn postgres(address: &str) -> Vec<(&str, &str)> {
    vec![
        ("db.system.name", "postgresql"),
        ("server.address", address),
    ]
}

/// A MongoDB call's attributes.
fn mongo(address: &str) -> Vec<(&str, &str)> {
    vec![("db.system.name", "mongodb"), ("server.address", address)]
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, AnyError> {
    let project = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
               VALUES ('{project}', NOW(), NOW(), 1, 'Databases', 'databases-{}')"#,
            &project.simple().to_string()[..8]
        ),
    )
    .await?;
    Ok(project)
}

/// A database row of the project's own, with its endpoint.
async fn seed_database(
    pool: &PgPool,
    project: Uuid,
    source: &str,
    endpoint: &str,
    archived_at: &str,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "DatabaseServer" (_id, "createdAt", "updatedAt", version, "projectId", name, slug,
                   "databaseIdentifier", "dbSystem", "discoverySource", "lastSeenAt", {archived})
               VALUES ('{id}', NOW(), NOW(), 1, '{project}', 'Billing', 'billing-{short}',
                   'postgresql|{endpoint}', 'postgresql', '{source}', NOW() - INTERVAL '2 days', {values})"#,
            short = &id.simple().to_string()[..8],
            archived = if archived_at.is_empty() {
                "\"isArchived\""
            } else {
                "\"isArchived\", \"autoArchivedAt\", \"archivedAt\""
            },
            values = if archived_at.is_empty() {
                "false".to_string()
            } else {
                format!("true, {archived_at}, {archived_at}")
            },
        ),
    )
    .await?;
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "DatabaseServerEndpoint" (_id, "createdAt", "updatedAt", version, "projectId",
                   "databaseServerId", endpoint, "isPrimary", source)
               VALUES ('{}', NOW(), NOW(), 1, '{project}', '{id}', '{endpoint}', true, 'user')"#,
            Uuid::new_v4()
        ),
    )
    .await?;
    Ok(id)
}

async fn run(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    project: Uuid,
    now: DateTime<Utc>,
    settings: &DatabaseDiscoverySettings,
) -> u64 {
    let mut budget = AutoCreateBudget::default();
    discover_database_servers(
        deps,
        ch,
        project,
        now - Duration::minutes(15),
        now + Duration::minutes(1),
        settings,
        &mut budget,
    )
    .await
}

const SETTINGS: DatabaseDiscoverySettings = DatabaseDiscoverySettings {
    min_calls: 10,
    auto_create_budget: 500,
};

#[tokio::test]
async fn the_databases_services_call_are_found_made_and_seen_from_their_spans() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(ch.clone());
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    let a_minute_ago = now - Duration::minutes(1);

    let billing =
        seed_database(&pool, project, "manual", "billing-db.example.com:5432", "").await?;
    let archived = seed_database(
        &pool,
        project,
        CLIENT_SPANS,
        "reports-db.example.com:5432",
        "NOW() - INTERVAL '8 days'",
    )
    .await?;

    // A database traces found as MySQL, whose clients now say MariaDB: refined and renamed.
    let shop = Uuid::new_v4();
    write_unchecked(
        &pool,
        &format!(
            r#"INSERT INTO "DatabaseServer" (_id, "createdAt", "updatedAt", version, "projectId", name, slug,
                   "databaseIdentifier", "dbSystem", "serverAddress", "serverPort", "discoverySource", "isArchived")
               VALUES ('{shop}', NOW(), NOW(), 1, '{project}', 'MySQL shop-db.example.com:3306', 'shop-{short}',
                   'mysql|shop-db.example.com:3306', 'mysql', 'shop-db.example.com', 3306, '{CLIENT_SPANS}', false)"#,
            short = &shop.simple().to_string()[..8],
        ),
    )
    .await?;
    write_unchecked(
        &pool,
        &format!(
            r#"INSERT INTO "DatabaseServerEndpoint" (_id, "createdAt", "updatedAt", version, "projectId",
                   "databaseServerId", endpoint, "isPrimary", source)
               VALUES ('{}', NOW(), NOW(), 1, '{project}', '{shop}', 'shop-db.example.com:3306', true, 'auto')"#,
            Uuid::new_v4(),
        ),
    )
    .await?;

    let mut spans = Vec::new();
    spans.extend(calls(
        project,
        a_minute_ago,
        3,
        "SELECT cart",
        &[
            ("db.system.name", "mariadb"),
            ("server.address", "shop-db.example.com"),
        ],
    ));
    // Busy, named by host: made.
    spans.extend(calls(
        project,
        a_minute_ago,
        12,
        "SELECT orders",
        &postgres("Orders-DB.example.com"),
    ));
    // Nine queries and the pool's connects around them: not busy enough.
    spans.extend(calls(
        project,
        a_minute_ago,
        9,
        "SELECT quiet",
        &postgres("quiet.example.com"),
    ));
    spans.extend(calls(
        project,
        a_minute_ago,
        5,
        "pg-pool.connect",
        &postgres("quiet.example.com"),
    ));
    // An address says nothing stable of which server it is.
    spans.extend(calls(
        project,
        a_minute_ago,
        20,
        "SELECT ip",
        &postgres("203.0.113.5"),
    ));
    // A real user monitoring client's calls never add a database.
    let mut from_a_browser = postgres("browser-db.example.com");
    from_a_browser.push(("resource.oneuptime.rum.client.kind", "web"));
    spans.extend(calls(
        project,
        a_minute_ago,
        20,
        "SELECT rum",
        &from_a_browser,
    ));
    // Owned already: seen, not made again; one discovery archived: restored.
    spans.extend(calls(
        project,
        a_minute_ago,
        2,
        "SELECT billing",
        &postgres("billing-db.example.com"),
    ));
    spans.extend(calls(
        project,
        a_minute_ago,
        2,
        "SELECT reports",
        &postgres("reports-db.example.com:5432"),
    ));
    // A service's short name from inside a cluster: its full name there.
    let mut short = vec![
        ("db.system", "postgresql"),
        ("net.peer.name", "inventory"),
        ("net.peer.port", "5432"),
    ];
    short.extend([
        ("resource.k8s.namespace.name", "shop"),
        ("resource.k8s.cluster.name", "prod-eu"),
        ("resource.k8s.pod.name", "api-0"),
    ]);
    spans.extend(calls(project, a_minute_ago, 15, "SELECT stock", &short));
    // A managed cluster's members are one database, named after the cluster.
    spans.extend(calls(
        project,
        a_minute_ago,
        8,
        "find",
        &mongo("orders-shard-00-00.abcde.mongodb.net"),
    ));
    spans.extend(calls(
        project,
        a_minute_ago,
        6,
        "find",
        &mongo("orders-shard-00-01.abcde.mongodb.net"),
    ));
    // Outside the window: not read.
    spans.extend(calls(
        project,
        now - Duration::hours(2),
        50,
        "SELECT old",
        &postgres("old-db.example.com"),
    ));
    insert_spans(&ch, &spans).await?;

    let seen = run(&deps, &ch, project, now, &SETTINGS).await;
    assert_eq!(
        seen, 6,
        "shop, orders, billing, reports, inventory and the mongo cluster"
    );

    let rows = sqlx::query(
        r#"SELECT _id, name, "databaseIdentifier", "dbSystem", "serverAddress", "serverPort",
                  "discoverySource", "lastSeenAt", "isArchived", "autoArchivedAt"
           FROM "DatabaseServer" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "databaseIdentifier""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let identifiers: Vec<String> = rows
        .iter()
        .map(|row| row.try_get::<String, _>("databaseIdentifier"))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        identifiers,
        vec![
            "mongodb|orders-shard-00-00.abcde.mongodb.net:27017",
            "mysql|shop-db.example.com:3306",
            "postgresql|billing-db.example.com:5432",
            "postgresql|inventory.shop.svc.cluster.local:5432@prod-eu",
            "postgresql|orders-db.example.com:5432",
            "postgresql|reports-db.example.com:5432",
        ]
    );
    let row_of = |identifier: &str| {
        rows.iter()
            .find(|row| {
                row.try_get::<String, _>("databaseIdentifier")
                    .ok()
                    .as_deref()
                    == Some(identifier)
            })
            .ok_or_else(|| format!("no row {identifier}"))
    };

    let orders = row_of("postgresql|orders-db.example.com:5432")?;
    let orders_id: Uuid = orders.try_get("_id")?;
    assert_eq!(
        orders.try_get::<String, _>("name")?,
        "PostgreSQL orders-db.example.com:5432"
    );
    assert_eq!(orders.try_get::<String, _>("dbSystem")?, "postgresql");
    assert_eq!(
        orders.try_get::<String, _>("serverAddress")?,
        "orders-db.example.com"
    );
    assert_eq!(orders.try_get::<Option<i32>, _>("serverPort")?, Some(5432));
    assert_eq!(
        orders.try_get::<String, _>("discoverySource")?,
        CLIENT_SPANS
    );
    let orders_seen: Option<DateTime<Utc>> = orders.try_get("lastSeenAt")?;
    assert!(orders_seen.is_some_and(|seen| seen > now - Duration::minutes(1)));

    let endpoints = sqlx::query(
        r#"SELECT endpoint, "isPrimary", source FROM "DatabaseServerEndpoint"
           WHERE "databaseServerId" = $1 ORDER BY endpoint"#,
    )
    .bind(orders_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(endpoints.len(), 1);
    assert_eq!(
        endpoints[0].try_get::<String, _>("endpoint")?,
        "orders-db.example.com:5432"
    );
    assert!(endpoints[0].try_get::<bool, _>("isPrimary")?);
    assert_eq!(
        endpoints[0]
            .try_get::<Option<String>, _>("source")?
            .as_deref(),
        Some("auto")
    );

    let created: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "DatabaseServerFeed"
           WHERE "databaseServerId" = $1 AND "databaseServerFeedEventType" = 'DatabaseServerCreated'"#,
    )
    .bind(orders_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(created.len(), 1, "{created:?}");
    assert!(
        created[0].contains("was created automatically: detected from application traces calling orders-db.example.com:5432"),
        "{}",
        created[0]
    );
    assert!(
        created[0].contains(&format!("/dashboard/{project}/databases/{orders_id}")),
        "{}",
        created[0]
    );

    // The database a person added is seen, and keeps what they gave it.
    let billing_row = row_of("postgresql|billing-db.example.com:5432")?;
    assert_eq!(billing_row.try_get::<Uuid, _>("_id")?, billing);
    assert_eq!(
        billing_row.try_get::<String, _>("discoverySource")?,
        "manual"
    );
    let billing_seen: Option<DateTime<Utc>> = billing_row.try_get("lastSeenAt")?;
    assert!(billing_seen.is_some_and(|seen| seen > now - Duration::minutes(1)));

    // The one discovery archived is back, and its feed says so.
    let reports = row_of("postgresql|reports-db.example.com:5432")?;
    assert_eq!(reports.try_get::<Uuid, _>("_id")?, archived);
    assert!(!reports.try_get::<bool, _>("isArchived")?);
    assert!(reports
        .try_get::<Option<DateTime<Utc>>, _>("autoArchivedAt")?
        .is_none());
    let restored: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DatabaseServerFeed"
           WHERE "databaseServerId" = $1 AND "databaseServerFeedEventType" = 'DatabaseServerRestored'"#,
    )
    .bind(archived)
    .fetch_one(&pool)
    .await?;
    assert_eq!(restored, 1);

    // Traces found it as MySQL; its clients now name MariaDB, a fork of it: refined, renamed,
    // and its feed says so.
    let shop_row = row_of("mysql|shop-db.example.com:3306")?;
    assert_eq!(shop_row.try_get::<Uuid, _>("_id")?, shop);
    assert_eq!(shop_row.try_get::<String, _>("dbSystem")?, "mariadb");
    assert_eq!(
        shop_row.try_get::<String, _>("name")?,
        "MariaDB shop-db.example.com:3306"
    );
    let source: Option<String> =
        sqlx::query_scalar(r#"SELECT "dbSystemSource" FROM "DatabaseServer" WHERE _id = $1"#)
            .bind(shop)
            .fetch_one(&pool)
            .await?;
    assert_eq!(source.as_deref(), Some(CLIENT_SPANS));
    let identified: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "DatabaseServerFeed"
           WHERE "databaseServerId" = $1 AND "databaseServerFeedEventType" = 'DatabaseServerUpdated'"#,
    )
    .bind(shop)
    .fetch_all(&pool)
    .await?;
    assert_eq!(identified.len(), 1, "{identified:?}");
    assert!(
        identified[0].contains(
            "is now identified as **MariaDB** (it was shown as MySQL), from application traces."
        ),
        "{}",
        identified[0]
    );
    // A person's database keeps its engine whatever its clients say.
    assert_eq!(billing_row.try_get::<String, _>("dbSystem")?, "postgresql");

    // The cluster: found under its busiest member, the other its alias, named after the cluster.
    let mongo_row = row_of("mongodb|orders-shard-00-00.abcde.mongodb.net:27017")?;
    let mongo_id: Uuid = mongo_row.try_get("_id")?;
    assert_eq!(
        mongo_row.try_get::<String, _>("name")?,
        "MongoDB orders.abcde.mongodb.net:27017"
    );
    let aliases: Vec<(String, bool)> = sqlx::query_as(
        r#"SELECT endpoint, "isPrimary" FROM "DatabaseServerEndpoint"
           WHERE "databaseServerId" = $1 ORDER BY endpoint"#,
    )
    .bind(mongo_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        aliases,
        vec![
            (
                "orders-shard-00-00.abcde.mongodb.net:27017".to_string(),
                true
            ),
            (
                "orders-shard-00-01.abcde.mongodb.net:27017".to_string(),
                false
            ),
        ]
    );

    // A second run makes nothing more and writes no second Created item.
    let again = run(&deps, &ch, project, now, &SETTINGS).await;
    assert_eq!(again, 6);
    let databases: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DatabaseServer" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(databases, 6);
    let created_items: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DatabaseServerFeed"
           WHERE "projectId" = $1 AND "databaseServerFeedEventType" = 'DatabaseServerCreated'"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(created_items, 3, "orders, inventory and the mongo cluster");
    Ok(())
}

/// A database the step makes for a busy endpoint takes its project's label and owner rules, as
/// `runCreatedSideEffects` applied them to the row that won its endpoint (#14664).
#[tokio::test]
async fn a_database_its_clients_spans_add_takes_its_projects_rules() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(ch.clone());
    let project = seed_project(&pool).await?;
    let rules = rules_for_every_new(&pool, &project.to_string(), "DatabaseServer").await?;
    let now = Utc::now();
    let spans = calls(
        project,
        now - Duration::minutes(1),
        12,
        "SELECT orders",
        &postgres("orders-db.example.com"),
    );
    insert_spans(&ch, &spans).await?;

    run(&deps, &ch, project, now, &SETTINGS).await;

    let made: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT _id FROM "DatabaseServer" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_all(&pool)
            .await?;
    let [database] = made.as_slice() else {
        return Err(format!("one database, not {made:?}").into());
    };
    assert_eq!(
        ruled(&pool, "DatabaseServer", &database.to_string()).await?,
        took(&rules)
    );
    Ok(())
}

/// The calls to an address a person typed are its database's, however it was typed: no second
/// database is added for them, and none of the budget is used.
#[tokio::test]
async fn a_database_a_person_added_is_the_one_its_clients_call() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(ch.clone());
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    let typed = json!({
        "projectId": project, "dbSystem": "postgresql", "serverAddress": "Orders-DB.example.com",
    });
    let orders = add_by_hand(&pool, "DatabaseServer", typed).await?;
    let replica = json!({
        "projectId": project, "databaseServerId": orders,
        "endpoint": "Orders-Replica.example.com", "source": "auto",
    });
    add_by_hand(&pool, "DatabaseServerEndpoint", replica).await?;

    let mut spans = Vec::new();
    for address in ["ORDERS-DB.example.com", "orders-replica.example.com:5432"] {
        let called = postgres(address);
        let at = now - Duration::minutes(1);
        spans.extend(calls(project, at, 12, "SELECT orders", &called));
    }
    insert_spans(&ch, &spans).await?;
    let one_more = DatabaseDiscoverySettings {
        min_calls: 10,
        auto_create_budget: 1,
    };
    run(&deps, &ch, project, now, &one_more).await;

    let databases: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT _id, "lastSeenAt" IS NOT NULL FROM "DatabaseServer" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(databases, [(orders, true)]);

    let spans = calls(
        project,
        now - Duration::minutes(1),
        12,
        "SELECT stock",
        &postgres("stock-db.example.com"),
    );
    insert_spans(&ch, &spans).await?;
    run(&deps, &ch, project, now, &one_more).await;
    let names: Vec<String> = sqlx::query_scalar(
        r#"SELECT name FROM "DatabaseServer" WHERE "projectId" = $1 ORDER BY name"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let expected = [
        "PostgreSQL orders-db.example.com:5432",
        "PostgreSQL stock-db.example.com:5432",
    ];
    assert_eq!(names, expected);
    Ok(())
}

#[tokio::test]
async fn past_its_budget_a_project_gets_no_new_database_but_its_own_are_seen() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(ch.clone());
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    let a_minute_ago = now - Duration::minutes(1);
    let owned = seed_database(
        &pool,
        project,
        CLIENT_SPANS,
        "billing-db.example.com:5432",
        "",
    )
    .await?;

    let mut spans = calls(
        project,
        a_minute_ago,
        12,
        "SELECT orders",
        &postgres("orders-db.example.com"),
    );
    spans.extend(calls(
        project,
        a_minute_ago,
        12,
        "SELECT billing",
        &postgres("billing-db.example.com"),
    ));
    insert_spans(&ch, &spans).await?;

    // One discovered database already fills a budget of one; a budget of nothing makes none.
    for budget in [1, 0] {
        let settings = DatabaseDiscoverySettings {
            min_calls: 10,
            auto_create_budget: budget,
        };
        assert_eq!(run(&deps, &ch, project, now, &settings).await, 1);
        let ids: Vec<Uuid> =
            sqlx::query_scalar(r#"SELECT _id FROM "DatabaseServer" WHERE "projectId" = $1"#)
                .bind(project)
                .fetch_all(&pool)
                .await?;
        assert_eq!(ids, vec![owned]);
    }

    // With room, the busy one is made.
    let settings = DatabaseDiscoverySettings {
        min_calls: 10,
        auto_create_budget: 2,
    };
    assert_eq!(run(&deps, &ch, project, now, &settings).await, 2);
    // And a higher bar leaves a database of twelve calls alone.
    let project_two = seed_project(&pool).await?;
    insert_spans(
        &ch,
        &calls(
            project_two,
            a_minute_ago,
            12,
            "SELECT orders",
            &postgres("orders-db.example.com"),
        ),
    )
    .await?;
    let strict = DatabaseDiscoverySettings {
        min_calls: 13,
        auto_create_budget: 500,
    };
    assert_eq!(run(&deps, &ch, project_two, now, &strict).await, 0);
    Ok(())
}

#[tokio::test]
async fn database_discovery_handles_unreachable_stores_and_write_errors() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3"]).await?);
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    let bad_ch = unreachable_clickhouse()?;
    let bad_pool = unreachable_pool()?;

    // 1. Unreachable ClickHouse returns 0 cleanly.
    let d_live = deps(&pool).with_clickhouse(bad_ch.clone());
    assert_eq!(run(&d_live, &bad_ch, project, now, &SETTINGS).await, 0);

    // 2. Real ClickHouse spans + unreachable PG fails `endpoint_owners` cleanly and returns 0.
    insert_spans(
        &ch,
        &calls(
            project,
            now - Duration::minutes(1),
            12,
            "SELECT orders",
            &postgres("err-db.example.com"),
        ),
    )
    .await?;
    let d_bad_pg = deps(&bad_pool).with_clickhouse(ch.clone());
    assert_eq!(run(&d_bad_pg, &ch, project, now, &SETTINGS).await, 0);

    // 3. BEFORE INSERT trigger on DatabaseServer forces `match_database` error -> logs and returns 0.
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION fail_dbs_insert() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced dbserver insert error'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trig_fail_dbs_insert
           BEFORE INSERT ON "DatabaseServer"
           FOR EACH ROW EXECUTE FUNCTION fail_dbs_insert()"#,
    )
    .execute(&pool)
    .await?;
    let d_ok = deps(&pool).with_clickhouse(ch.clone());
    assert_eq!(run(&d_ok, &ch, project, now, &SETTINGS).await, 0);
    sqlx::query(r#"DROP TRIGGER trig_fail_dbs_insert ON "DatabaseServer""#)
        .execute(&pool)
        .await?;
    Ok(())
}
