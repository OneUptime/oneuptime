//! `DataObservability:CollectDueStores` and `DataObservability:CollectStore`: a real
//! PostgreSQL database, saved on a store as Node's dashboard saves it, claimed, queued and
//! collected - its tables written as assets with their timeline and metrics, its view's lineage
//! kept, its due checks run in the same session and their values recorded, and what changed
//! between two collections said - as Node's `DataObservabilityRunner`, `TableHealthIngest` and
//! `DataCheckIngest` did.

use crate::support::{database, project, RecordingWriter, TestResult};
use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_crypto::encrypt;
use ou_data_classifier::masking::mask_value;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_observability::collection::{
    claim_and_queue_due_stores, collect_store, CollectionContext, DatabaseHostGuard,
    EgressDatabaseHostGuard, COLLECT_STORE_JOB, NO_CONNECTION_STRING,
};
use ou_domain_platform::data_observability::table_health_ingest::NoWatchedTableLimit;
use ou_testkit::{or_skip, Deliveries, TestPgDatabase};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

const SECRET: &str = "data-observability-collection-secret-0123456789";

/// The test's customer database is on the loopback the egress guard keeps every worker off:
/// the guard of a test lets it through, as a probe's network would.
#[derive(Debug)]
struct ThisMachine;

#[async_trait]
impl DatabaseHostGuard for ThisMachine {
    async fn refusal(&self, _host: &str) -> Option<String> {
        None
    }
}

fn service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    )
}

async fn store(
    pool: &PgPool,
    project_id: Uuid,
    kind: &str,
    connection_string: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind,
                                    "connectionString", "isTableHealthEnabled")
           VALUES ($1, 1, $2, 'Shop database', $3, $4, $5, true)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("manual:{id}"))
    .bind(kind)
    .bind(connection_string.map(|text| encrypt(text, SECRET)))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn run_on(pool: &PgPool, statements: &[&str]) -> Result<(), sqlx::Error> {
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(*statement))
            .execute(pool)
            .await?;
    }
    Ok(())
}

async fn store_state(pool: &PgPool, store_id: Uuid) -> Result<sqlx::postgres::PgRow, sqlx::Error> {
    sqlx::query(
        r#"SELECT "tableHealthStatus", "tableHealthMessage", "tableHealthAssetCount",
                  "tableHealthTarget", "nextTableHealthCollectionAt", "tableHealthCollectedAt",
                  "newPersonalDataColumns"
           FROM "DataStore" WHERE _id = $1"#,
    )
    .bind(store_id)
    .fetch_one(pool)
    .await
}

async fn feed_of(pool: &PgPool, asset_id: Uuid) -> Result<Vec<(String, String)>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "dataAssetFeedEventType", "feedInfoInMarkdown" FROM "DataAssetFeed"
           WHERE "dataAssetId" = $1 ORDER BY "createdAt", "feedInfoInMarkdown""#,
    )
    .bind(asset_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("dataAssetFeedEventType")?,
                row.try_get("feedInfoInMarkdown")?,
            ))
        })
        .collect()
}

async fn asset(
    pool: &PgPool,
    store_id: Uuid,
    key: &str,
) -> Result<sqlx::postgres::PgRow, sqlx::Error> {
    sqlx::query(
        r#"SELECT _id, "assetKind", "columnCount", "columns", "rowCount", "isDropped",
                  "lastChangedAt", "dataStoreName", "dataStoreKind", "schemaName", name
           FROM "DataAsset" WHERE "dataStoreId" = $1 AND "assetKey" = $2"#,
    )
    .bind(store_id)
    .bind(key)
    .fetch_one(pool)
    .await
}

fn metric_names_of(writer: &RecordingWriter, table_key: &str) -> Vec<String> {
    let mut names: Vec<String> = writer
        .rows()
        .iter()
        .filter(|row| row["attributes"]["oneuptime.data.table.key"] == table_key)
        .filter_map(|row| row["name"].as_str().map(str::to_string))
        .collect();
    names.sort();
    names.dedup();
    names
}

#[tokio::test]
async fn a_postgresql_store_is_claimed_collected_and_checked_as_node_did() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let Some(customer) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    let customer_pool = customer.connect().await?;
    run_on(
        &customer_pool,
        &[
            "CREATE TABLE customers (id INT PRIMARY KEY, name TEXT)",
            "CREATE TABLE orders (id SERIAL PRIMARY KEY, customer_id INT, status TEXT, updated_at TIMESTAMPTZ)",
            "CREATE VIEW open_orders AS SELECT o.id, c.name FROM orders o JOIN customers c ON c.id = o.customer_id WHERE o.status = 'open'",
            "CREATE TABLE audit_log (id INT)",
            "INSERT INTO customers VALUES (1, 'Ada')",
            "INSERT INTO orders (customer_id, status, updated_at) VALUES
               (1, 'open', '2026-01-01T00:00:00Z'), (1, 'paid', '2026-01-02T00:00:00Z'),
               (1, NULL, '2026-01-03T00:00:00Z'), (1, 'paid', '2026-01-04T00:00:00Z')",
        ],
    )
    .await?;

    // The worker queue, as the server makes it at start-up.
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let store_id = store(&pool, project_id, "PostgreSQL", Some(customer.url())).await?;
    sqlx::query(r#"UPDATE "DataStore" SET "scanExclusions" = '["audit_log"]' WHERE _id = $1"#)
        .bind(store_id)
        .execute(&pool)
        .await?;
    // A store a probe reads, and one of a kind this server does not read, are never claimed
    // for this server's collection but by their own collector, or recorded as not collected.
    let probe_store = store(&pool, project_id, "PostgreSQL", Some(customer.url())).await?;
    sqlx::query(
        r#"INSERT INTO "Probe" (_id, version, "projectId", name, slug, key, "probeVersion", "isGlobalProbe",
                                "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'p', $3, 'k', '1.0.0', false, 'System', NOW(), NOW())"#,
    )
    .bind(probe_store)
    .bind(project_id)
    .bind(format!("p-{probe_store}"))
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "DataStore" SET "scanProbeId" = $1 WHERE _id = $1"#)
        .bind(probe_store)
        .execute(&pool)
        .await?;
    let snowflake = store(&pool, project_id, "Snowflake", Some("{\"account\":\"x\"}")).await?;

    // The schedule claims the due stores and queues one collection each, deduplicated by store.
    let queued = claim_and_queue_due_stores(&pool, &|| false).await?;
    assert_eq!(queued, 2);
    let jobs: Vec<(Value, Option<String>)> = sqlx::query_as(
        r#"SELECT payload, waiting_dedup_key FROM ou_jobs WHERE queue = 'Worker' ORDER BY waiting_dedup_key"#,
    )
    .fetch_all(&pool)
    .await?;
    let mut keys: Vec<String> = jobs.iter().filter_map(|(_, key)| key.clone()).collect();
    keys.sort();
    let mut expected = vec![
        format!("data-observability-collect-{store_id}"),
        format!("data-observability-collect-{snowflake}"),
    ];
    expected.sort();
    assert_eq!(keys, expected);
    assert!(jobs
        .iter()
        .all(|(payload, _)| payload["jobName"] == COLLECT_STORE_JOB));
    let held: Option<chrono::DateTime<Utc>> = store_state(&pool, store_id)
        .await?
        .try_get("nextTableHealthCollectionAt")?;
    assert!(held.is_some_and(|at| at > Utc::now() + Duration::minutes(14)));
    // Held: the next run claims nothing.
    assert_eq!(claim_and_queue_due_stores(&pool, &|| false).await?, 0);

    let service = service(&pool);
    let writer = RecordingWriter::default();
    let ctx = CollectionContext {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
        guard: &ThisMachine,
        encryption_secret: SECRET,
        previous_encryption_secret: None,
        transport: None,
        clouds: None,
    };

    // The first collection: every table and the view found, the excluded table left out.
    let first = collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("the store was not collected")?;
    assert_eq!((first.created, first.dropped), (3, 0));
    let state = store_state(&pool, store_id).await?;
    assert_eq!(
        state
            .try_get::<Option<String>, _>("tableHealthStatus")?
            .as_deref(),
        Some("Collected")
    );
    assert_eq!(
        state.try_get::<Option<i32>, _>("tableHealthAssetCount")?,
        Some(3)
    );
    let target: Option<Value> = state.try_get("tableHealthTarget")?;
    assert_eq!(
        target.as_ref().and_then(|t| t["databaseName"].as_str()),
        Some(customer.name())
    );
    assert_eq!(
        target.as_ref().and_then(|t| t["host"].as_str()),
        Some("127.0.0.1")
    );
    let next: Option<chrono::DateTime<Utc>> = state.try_get("nextTableHealthCollectionAt")?;
    assert!(next.is_some_and(|at| at < Utc::now() + Duration::minutes(5)));

    let orders = asset(&pool, store_id, "public.orders").await?;
    let orders_id: Uuid = orders.try_get("_id")?;
    assert_eq!(orders.try_get::<String, _>("assetKind")?, "Table");
    assert_eq!(orders.try_get::<Option<i32>, _>("columnCount")?, Some(4));
    assert_eq!(
        orders
            .try_get::<Option<String>, _>("dataStoreName")?
            .as_deref(),
        Some("Shop database")
    );
    let columns: Value = orders.try_get("columns")?;
    assert_eq!(columns[2]["name"], "status");
    assert_eq!(columns[2]["dataType"], "text");
    assert_eq!(columns[0]["isNullable"], false);
    let view = asset(&pool, store_id, "public.open_orders").await?;
    assert_eq!(view.try_get::<String, _>("assetKind")?, "View");
    assert_eq!(
        feed_of(&pool, orders_id).await?,
        vec![(
            "AssetDiscovered".to_string(),
            "Found table **public.orders** in Shop database, with 4 columns.".to_string()
        )]
    );
    assert!(sqlx::query(
        r#"SELECT 1 FROM "DataAsset" WHERE "dataStoreId" = $1 AND name = 'audit_log'"#
    )
    .bind(store_id)
    .fetch_optional(&pool)
    .await?
    .is_none());
    // The metrics of a table: what is known, never a zero for what is not.
    let names = metric_names_of(&writer, "public.orders");
    assert!(
        names.contains(&"oneuptime.data.table.row_count".to_string()),
        "{names:?}"
    );
    assert!(names.contains(&"oneuptime.data.table.schema_changes".to_string()));
    assert!(!names.contains(&"oneuptime.data.table.seconds_since_change".to_string()));
    assert!(writer
        .rows()
        .iter()
        .all(|row| row["primaryEntityType"] == "DataStore"
            && row["primaryEntityId"] == store_id.to_string()));
    // The view's lineage: it reads both tables.
    let lineage: Vec<(Option<Uuid>, String)> = sqlx::query_as(
        r#"SELECT "upstreamDataAssetId", source FROM "DataAssetLineage"
           WHERE "downstreamDataAssetId" = $1 AND "deletedAt" IS NULL ORDER BY "edgeKey""#,
    )
    .bind(view.try_get::<Uuid, _>("_id")?)
    .fetch_all(&pool)
    .await?;
    assert_eq!(lineage.len(), 2);
    assert!(lineage
        .iter()
        .all(|(_, source)| source == "View Definition"));
    assert!(lineage
        .iter()
        .any(|(upstream, _)| *upstream == Some(orders_id)));

    // A check due on the table, one on a column gone, and the table's freshness column.
    let null_check = Uuid::new_v4();
    let broken_check = Uuid::new_v4();
    for (id, column) in [(null_check, "status"), (broken_check, "nope")] {
        sqlx::query(
            r#"INSERT INTO "DataCheck" (_id, version, "projectId", "dataAssetId", "dataStoreId", name, "checkType", "columnName")
               VALUES ($1, 1, $2, $3, $4, $5, 'Null Percent', $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(orders_id)
        .bind(store_id)
        .bind(format!("status {id}"))
        .bind(column)
        .execute(&pool)
        .await?;
    }
    sqlx::query(r#"UPDATE "DataAsset" SET "freshnessColumn" = 'updated_at' WHERE _id = $1"#)
        .bind(orders_id)
        .execute(&pool)
        .await?;
    // And the database changes: a column holding personal data is added, the view no longer
    // reads the customers, and their table is dropped.
    run_on(
        &customer_pool,
        &[
            "ALTER TABLE orders ADD COLUMN email TEXT",
            "DROP VIEW open_orders",
            "CREATE VIEW open_orders AS SELECT id FROM orders WHERE status = 'open'",
            "DROP TABLE customers",
        ],
    )
    .await?;
    // An hour later: lineage is read at each hour's first collection.
    sqlx::query(r#"UPDATE "DataStore" SET "tableHealthCollectedAt" = NOW() - INTERVAL '2 hours' WHERE _id = $1"#)
        .bind(store_id)
        .execute(&pool)
        .await?;

    let second = collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("the store was not collected again")?;
    assert_eq!(second.dropped, 1);
    // A column added to the table, one gone from the view.
    assert_eq!(second.schema_changes, 2);

    let ran: (Option<String>, Option<String>, Option<i32>, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "lastRunStatus", "lastValue"::text, "lastSegmentCount", "nextRunAt" FROM "DataCheck" WHERE _id = $1"#,
    )
    .bind(null_check)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ran.0.as_deref(), Some("Ran"));
    assert_eq!(ran.1.as_deref(), Some("25"));
    assert_eq!(ran.2, Some(1));
    // Hourly by default, a minute's slack keeping it on the five-minute tick.
    assert!(ran
        .3
        .is_some_and(|at| at > Utc::now() + Duration::minutes(55)));
    let broken: (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "lastRunStatus", "lastRunMessage" FROM "DataCheck" WHERE _id = $1"#,
    )
    .bind(broken_check)
    .fetch_one(&pool)
    .await?;
    assert_eq!(broken.0.as_deref(), Some("Failed"));
    assert_eq!(broken.1.as_deref(), Some("column \"nope\" does not exist"));
    let check_rows: Vec<Value> = writer
        .rows()
        .into_iter()
        .filter(|row| row["name"] == "oneuptime.data.check.value")
        .collect();
    assert_eq!(check_rows.len(), 1);
    assert_eq!(check_rows[0]["value"], 25);
    assert_eq!(
        check_rows[0]["attributes"]["oneuptime.data.check.id"],
        null_check.to_string()
    );
    assert_eq!(
        check_rows[0]["attributes"]["oneuptime.data.table.key"],
        "public.orders"
    );

    // The freshness column says when the table's data last changed, to the second.
    let orders = asset(&pool, store_id, "public.orders").await?;
    let changed: Option<chrono::DateTime<Utc>> = orders.try_get("lastChangedAt")?;
    let newest = crate::support::at("2026-01-04T00:00:00Z");
    assert!(
        changed.is_some_and(|at| at >= newest && at < newest + Duration::seconds(1)),
        "{changed:?}"
    );
    let feed = feed_of(&pool, orders_id).await?;
    assert!(
        feed.contains(&(
            "ColumnAdded".to_string(),
            "Column **email** (`text`) was added.".to_string()
        )),
        "{feed:?}"
    );
    let customers = asset(&pool, store_id, "public.customers").await?;
    assert!(customers.try_get::<bool, _>("isDropped")?);
    assert!(feed_of(&pool, customers.try_get("_id")?).await?.contains(&(
        "AssetDropped".to_string(),
        "**public.customers** is gone from Shop database.".to_string()
    )));
    // The view no longer reads the customers: that edge went, the whole view lineage having
    // been read; the one from the orders stays.
    let edges: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(edges, vec![Some(orders_id)]);
    // The new column's name says it holds personal data: Data Security is told on the store.
    let personal: Option<Value> = store_state(&pool, store_id)
        .await?
        .try_get("newPersonalDataColumns")?;
    assert_eq!(
        personal.as_ref().and_then(|p| p[0]["column"].as_str()),
        Some("public.orders.email")
    );

    // A Snowflake store with an incomplete connection string fails with Snowflake's own error.
    assert!(collect_store(&ctx, project_id, snowflake).await?.is_none());
    let state = store_state(&pool, snowflake).await?;
    assert_eq!(
        state
            .try_get::<Option<String>, _>("tableHealthStatus")?
            .as_deref(),
        Some("Failed")
    );
    assert!(
        state
            .try_get::<Option<String>, _>("tableHealthMessage")?
            .as_deref()
            .is_some_and(|m| m.contains("Snowflake connection")),
        "{:?}",
        state.try_get::<Option<String>, _>("tableHealthMessage")?
    );
    // A probe's store is its probe's.
    assert!(collect_store(&ctx, project_id, probe_store)
        .await?
        .is_none());
    assert_eq!(
        store_state(&pool, probe_store)
            .await?
            .try_get::<Option<String>, _>("tableHealthStatus")?,
        None
    );
    // A store with no connection string says so.
    let empty = store(&pool, project_id, "PostgreSQL", None).await?;
    assert!(collect_store(&ctx, project_id, empty).await?.is_none());
    assert_eq!(
        store_state(&pool, empty)
            .await?
            .try_get::<Option<String>, _>("tableHealthMessage")?
            .as_deref(),
        Some(NO_CONNECTION_STRING)
    );
    Ok(())
}

/// A guard that approves one name, at the addresses it was given: a name no DNS answers for.
#[derive(Debug)]
struct ApprovedAt {
    name: &'static str,
    addresses: Vec<std::net::IpAddr>,
}

#[async_trait]
impl DatabaseHostGuard for ApprovedAt {
    async fn refusal(&self, host: &str) -> Option<String> {
        (host != self.name).then(|| format!("{host} is not approved"))
    }

    async fn approved_addresses(&self, host: &str) -> Result<Vec<std::net::IpAddr>, String> {
        match self.refusal(host).await {
            Some(refusal) => Err(refusal),
            None => Ok(self.addresses.clone()),
        }
    }
}

/// The collection dials the address the egress guard approved, never the store's host name
/// again (#14974): a store named by a host no DNS answers for is collected at the addresses its
/// guard approved for that name, the test database's.
#[tokio::test]
async fn a_store_is_collected_at_the_address_its_guard_approved_never_by_its_name_again(
) -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let Some(customer) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    let customer_pool = customer.connect().await?;
    run_on(
        &customer_pool,
        &["CREATE TABLE orders (id INT PRIMARY KEY)"],
    )
    .await?;
    let mut url = url::Url::parse(customer.url())?;
    // `postgres://` is no special scheme, so the URL keeps an IPv4 address (`127.0.0.1`, as CI
    // names the test database) as the text it is, like a name: a name's addresses are DNS's.
    let addresses: Vec<std::net::IpAddr> = match url.host() {
        Some(url::Host::Ipv4(ip)) => vec![ip.into()],
        Some(url::Host::Ipv6(ip)) => vec![ip.into()],
        Some(url::Host::Domain(host)) => match host.parse::<std::net::IpAddr>() {
            Ok(ip) => vec![ip],
            Err(_) => tokio::net::lookup_host((host, 0))
                .await?
                .map(|found| found.ip())
                .collect(),
        },
        None => return Err("the test database's URL names no host".into()),
    };
    url.set_host(Some("warehouse.invalid"))?;

    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let store_id = store(&pool, project_id, "PostgreSQL", Some(url.as_str())).await?;
    let service = service(&pool);
    let writer = RecordingWriter::default();
    let guard = ApprovedAt {
        name: "warehouse.invalid",
        addresses,
    };
    let ctx = CollectionContext {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
        guard: &guard,
        encryption_secret: SECRET,
        previous_encryption_secret: None,
        transport: None,
        clouds: None,
    };
    let collected = collect_store(&ctx, project_id, store_id).await?;
    let state = store_state(&pool, store_id).await?;
    assert!(
        collected.is_some(),
        "{:?}",
        state.try_get::<Option<String>, _>("tableHealthMessage")?
    );
    let assets: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "DataAsset" WHERE "dataStoreId" = $1 AND name = 'orders'"#,
    )
    .bind(store_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(assets, 1);
    Ok(())
}

/// A store whose connection string asks for the sign-in of the machine that connects is not
/// connected to at all, though its host may be reached, and says why.
#[tokio::test]
async fn a_store_that_signs_in_as_the_machine_that_connects_is_refused_unasked() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let database = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let named = format!(
        "mongodb://127.0.0.1:{}/shop?authMechanism=MONGODB-OIDC&authMechanismProperties=ENVIRONMENT:k8s",
        database.local_addr()?.port()
    );
    let store_id = store(&pool, project_id, "MongoDB", Some(&named)).await?;
    let service = service(&pool);
    let writer = RecordingWriter::default();
    let ctx = CollectionContext {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
        guard: &ThisMachine,
        encryption_secret: SECRET,
        previous_encryption_secret: None,
        transport: None,
        clouds: None,
    };
    assert!(collect_store(&ctx, project_id, store_id).await?.is_none());
    let state = store_state(&pool, store_id).await?;
    assert_eq!(
        state
            .try_get::<Option<String>, _>("tableHealthMessage")?
            .as_deref(),
        Some("OneUptime's servers sign in to MongoDB only with a user name and password: SCRAM-SHA-256, SCRAM-SHA-1 or PLAIN. Connect it through a probe to sign in another way.")
    );
    let moment = std::time::Duration::from_millis(50);
    let connected = tokio::time::timeout(moment, database.accept()).await;
    assert!(connected.is_err(), "it was connected to");
    Ok(())
}

#[tokio::test]
async fn a_store_on_the_loopback_is_refused_and_its_password_never_said() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let store_id = store(
        &pool,
        project_id,
        "PostgreSQL",
        Some("postgres://reader:hunter2-secret@127.0.0.1:5432/shop"),
    )
    .await?;
    let service = service(&pool);
    let writer = RecordingWriter::default();
    let guard = EgressDatabaseHostGuard {
        block_private_addresses: false,
    };
    let ctx = CollectionContext {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
        guard: &guard,
        encryption_secret: SECRET,
        previous_encryption_secret: None,
        transport: None,
        clouds: None,
    };
    assert!(collect_store(&ctx, project_id, store_id).await?.is_none());
    let state = store_state(&pool, store_id).await?;
    assert_eq!(
        state
            .try_get::<Option<String>, _>("tableHealthStatus")?
            .as_deref(),
        Some("Failed")
    );
    assert_eq!(
        state
            .try_get::<Option<String>, _>("tableHealthMessage")?
            .as_deref(),
        Some("Database host 127.0.0.1 is not allowed: loopback address.")
    );
    assert!(writer.rows().is_empty());

    // A database that cannot be reached fails with the driver's words, its password out.
    let unreachable = store(
        &pool,
        project_id,
        "PostgreSQL",
        Some("postgres://reader:hunter2-secret@127.0.0.1:1/shop"),
    )
    .await?;
    let open = CollectionContext {
        guard: &ThisMachine,
        ..ctx
    };
    assert!(collect_store(&open, project_id, unreachable)
        .await?
        .is_none());
    let message: Option<String> = store_state(&pool, unreachable)
        .await?
        .try_get("tableHealthMessage")?;
    assert!(
        message
            .as_deref()
            .is_some_and(|m| !m.is_empty() && !m.contains("hunter2")),
        "{message:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_check_keeps_a_masked_sample_of_its_failing_rows_where_the_project_keeps_them(
) -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let Some(customer) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    let customer_pool = customer.connect().await?;
    run_on(
        &customer_pool,
        &[
            "CREATE TABLE customers (id INT PRIMARY KEY, email TEXT, tax_ref TEXT, status TEXT)",
            "INSERT INTO customers VALUES
               (1, 'jane@example.com', '123-45-6789', 'closed'),
               (2, 'sam@example.com', '987-65-4320', 'open'),
               (3, 'ann@example.com', '111-22-3330', 'open')",
        ],
    )
    .await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    // The project keeps a sample of the rows its checks find failing.
    sqlx::query(
        r#"INSERT INTO "DataObservabilitySetting" (_id, version, "projectId", "keepFailingRows")
           VALUES ($1, 1, $2, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    let store_id = store(&pool, project_id, "PostgreSQL", Some(customer.url())).await?;
    let service = service(&pool);
    let writer = RecordingWriter::default();
    let ctx = CollectionContext {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
        guard: &ThisMachine,
        encryption_secret: SECRET,
        previous_encryption_secret: None,
        transport: None,
        clouds: None,
    };
    collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("the store was not collected")?;
    let customers: Uuid = asset(&pool, store_id, "public.customers")
        .await?
        .try_get("_id")?;
    // Data Security's scans found tax numbers in one column; another's name says it holds
    // email addresses.
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" (_id, version, "projectId", "dataStoreId", "findingKey", "location",
                                           "dataTypeId", "dataTypeName", "matchCount", "sensitivity")
           VALUES ($1, 1, $2, $3, 'f1', 'public.customers.tax_ref', 'us-ssn', 'US Social Security number', 3,
                   'Restricted')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(store_id)
    .execute(&pool)
    .await?;
    // A check of the open customers, which finds two; one that finds none.
    let (open, gone) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, sql) in [
        (open, "SELECT * FROM customers WHERE status = 'open'"),
        (gone, "SELECT * FROM customers WHERE status = 'gone'"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataCheck" (_id, version, "projectId", "dataAssetId", "dataStoreId", name, "checkType", "customSql")
               VALUES ($1, 1, $2, $3, $4, $5, 'Failing Rows', $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(customers)
        .bind(store_id)
        .bind(format!("customers {id}"))
        .bind(sql)
        .execute(&pool)
        .await?;
    }
    collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("the store was not collected again")?;

    let kept = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Option<String>, Option<Value>)>(
                r#"SELECT "lastValue"::text, "failingRowsSample" FROM "DataCheck" WHERE _id = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    let (value, sample) = kept(open).await?;
    assert_eq!(value.as_deref(), Some("2"));
    let mut rows: Vec<Value> = sample
        .and_then(|sample| sample.as_array().cloned())
        .unwrap_or_default();
    rows.sort_by_key(|row| row["id"].as_str().unwrap_or_default().to_string());
    assert_eq!(rows.len(), 2, "{rows:?}");
    // Read and kept as text; every value of a column that holds sensitive data masked, by what the
    // scans found in it or by its name - and masked again where the server keeps it.
    let twice = |data_type: &str, value: &str| mask_value(data_type, &mask_value(data_type, value));
    for (row, (id, email, tax_ref)) in rows.iter().zip([
        ("2", "sam@example.com", "987-65-4320"),
        ("3", "ann@example.com", "111-22-3330"),
    ]) {
        assert_eq!(row["id"], id);
        assert_eq!(row["status"], "open");
        assert_eq!(row["email"], twice("email-address", email), "{row}");
        assert_ne!(row["email"], email);
        assert!(
            row["tax_ref"]
                .as_str()
                .is_some_and(|masked| !masked.is_empty() && masked != tax_ref),
            "{row}"
        );
    }
    // A check that found nothing failing keeps no rows of it.
    let (value, sample) = kept(gone).await?;
    assert_eq!(value.as_deref(), Some("0"));
    assert_eq!(sample, Some(serde_json::json!([])));

    // A project that stops keeping them keeps none, from its next run on.
    sqlx::query(
        r#"UPDATE "DataObservabilitySetting" SET "keepFailingRows" = false WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "DataCheck" SET "nextRunAt" = NULL WHERE "dataStoreId" = $1"#)
        .bind(store_id)
        .execute(&pool)
        .await?;
    collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("the store was not collected a third time")?;
    assert_eq!(kept(open).await?, (Some("2".to_string()), None));
    Ok(())
}

/// A check keeps what PostgreSQL writes of each value it found, whatever its type, and its run is
/// recorded. One that is split by an id names its segments after the ids.
#[tokio::test]
async fn a_check_shows_values_of_any_type_as_postgresql_writes_them() -> TestResult {
    let (_db, pool) = or_skip!(database().await?);
    let customer = or_skip!(TestPgDatabase::create_empty().await?);
    Deliveries::create_in(&customer).await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    sqlx::query(
        r#"INSERT INTO "DataObservabilitySetting" (version, "projectId", "keepFailingRows")
           VALUES (1, $1, true)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let store_id = store(&pool, project_id, "PostgreSQL", Some(customer.url())).await?;
    let service = service(&pool);
    let writer = RecordingWriter::default();
    let ctx = CollectionContext {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
        guard: &ThisMachine,
        encryption_secret: SECRET,
        previous_encryption_secret: None,
        transport: None,
        clouds: None,
    };
    collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("the store was not collected")?;
    let deliveries: Uuid = asset(&pool, store_id, "public.deliveries")
        .await?
        .try_get("_id")?;
    for (check_type, column, accepted, segment, sql) in [
        (
            "Failing Rows",
            None,
            None,
            None,
            Some("SELECT * FROM deliveries"),
        ),
        (
            "Custom SQL",
            None,
            None,
            Some("id"),
            Some("SELECT id, COUNT(*) FROM deliveries GROUP BY id"),
        ),
        (
            "Invalid Percent",
            Some("id"),
            Some(json!(["none"])),
            None,
            None,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataCheck" (version, "projectId", "dataStoreId", "dataAssetId", name, "checkType",
                                        "columnName", "acceptedValues", "segmentColumn", "customSql")
               VALUES (1, $1, $2, $3, $4, $4, $5, $6, $7, $8)"#,
        )
        .bind(project_id)
        .bind(store_id)
        .bind(deliveries)
        .bind(check_type)
        .bind(column)
        .bind(accepted)
        .bind(segment)
        .bind(sql)
        .execute(&pool)
        .await?;
    }
    collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("the store was not collected again")?;

    let runs: Value = sqlx::query_scalar(
        r#"SELECT jsonb_object_agg(name, jsonb_build_array("lastRunStatus", "lastRunMessage",
                                                           "lastValue"::text, "failingRowsSample"))
           FROM "DataCheck" WHERE "dataStoreId" = $1"#,
    )
    .bind(store_id)
    .fetch_one(&pool)
    .await?;
    let written: Map<String, Value> = Deliveries::WRITTEN
        .iter()
        .map(|(column, text)| ((*column).to_string(), json!(text)))
        .collect();
    let id = written["id"].clone();
    assert_eq!(
        runs,
        json!({
            "Failing Rows": ["Ran", null, "1", [written]],
            "Custom SQL": ["Ran", null, "1", null],
            "Invalid Percent": ["Ran", null, "100", [{ "id": id }]],
        })
    );
    let segments: Vec<Value> = writer
        .rows()
        .iter()
        .map(|row| row["attributes"]["oneuptime.data.check.segment"].clone())
        .filter(|segment| !segment.is_null())
        .collect();
    assert_eq!(segments, [id]);

    // When the deadline has already passed, claim_and_queue_due_stores stops immediately without
    // claiming due stores.
    let late_store = store(&pool, project_id, "Snowflake", Some("{\"account\":\"y\"}")).await?;
    assert_eq!(claim_and_queue_due_stores(&pool, &|| true).await?, 0);
    let late_next: Option<chrono::DateTime<Utc>> = store_state(&pool, late_store)
        .await?
        .try_get("nextTableHealthCollectionAt")?;
    assert!(late_next.is_none());
    Ok(())
}
