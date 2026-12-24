//! What a project's watched tables cost it (Node's `WatchedTableLimit` and
//! `WatchedTableMeteredPlan`): where they are charged, a project with no way to pay keeps its
//! free tables and adds no more - a new table is left out and said so on its database, a view is
//! free and a table already watched stays - and the daily count keeps each project's count
//! where no price is named.

use crate::support::{database, project, RecordingWriter, TestResult};
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_observability::check_ingest::IngestStore;
use ou_domain_platform::data_observability::store_scanner::{
    count_watched_tables, WatchedTableCostReport,
};
use ou_domain_platform::data_observability::table_health::{CollectedTable, TableHealthSnapshot};
use ou_domain_platform::data_observability::table_health_ingest::{record_snapshot, IngestContext};
use ou_domain_platform::data_observability::watched_tables::{
    stop_judging_tables_nobody_reads, PaysAsItGoes, WatchedTableBilling, WatchedTableLimit,
    WatchedTablePricing, WatchedTableRoomOf,
};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// A project's way to pay, as the test says it is.
#[derive(Debug)]
struct Pays(Result<bool, String>);

#[async_trait]
impl PaysAsItGoes for Pays {
    async fn can_use_pay_as_you_go(&self, _project_id: Uuid) -> Result<bool, String> {
        self.0.clone()
    }
}

/// What the payment provider is told: each project's count, and the count it last heard.
#[derive(Debug)]
struct Report {
    goes_through: bool,
    told: parking_lot::Mutex<Vec<(Uuid, i64, i64)>>,
}

impl Report {
    fn new(goes_through: bool) -> Self {
        Self {
            goes_through,
            told: parking_lot::Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl WatchedTableCostReport for Report {
    async fn report(&self, project_id: Uuid, count: i64, reported: i64) -> Result<(), String> {
        if !self.goes_through {
            return Err("The payment provider is down.".to_string());
        }
        self.told.lock().push((project_id, count, reported));
        Ok(())
    }
}

/// Watched tables charged, two free, the project's way to pay as `pays` says.
fn charged(pays: Result<bool, String>) -> WatchedTableBilling {
    WatchedTableBilling {
        billing_enabled: true,
        has_price: true,
        pricing: WatchedTablePricing {
            included_tables: 2.0,
            ..WatchedTablePricing::default()
        },
        pays_as_it_goes: Some(Arc::new(Pays(pays))),
    }
}

fn service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    )
}

/// A watched database of `project_id`.
async fn store(pool: &PgPool, project_id: Uuid, is_watched: bool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind,
                                    "isTableHealthEnabled")
           VALUES ($1, 1, $2, 'Shop database', $3, 'PostgreSQL', $4)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("manual:{id}"))
    .bind(is_watched)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A table of `store` already watched.
async fn asset(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
    key: &str,
    kind: &str,
    is_dropped: bool,
) -> TestResult {
    let (schema, name) = key.split_once('.').unwrap_or(("public", key));
    sqlx::query(
        r#"INSERT INTO "DataAsset" (_id, version, "projectId", "dataStoreId", "assetKey", "schemaName",
                                    name, "assetKind", "isDropped")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(store_id)
    .bind(key)
    .bind(schema)
    .bind(name)
    .bind(kind)
    .bind(is_dropped)
    .execute(pool)
    .await?;
    Ok(())
}

fn table(name: &str, kind: &str) -> CollectedTable {
    CollectedTable {
        schema: "public".to_string(),
        name: name.to_string(),
        kind: kind.to_string(),
        estimated_rows: Some(10),
        size_in_bytes: Some(8192),
        write_count: None,
        seconds_since_change: None,
        read_count: None,
        seconds_since_read: None,
        columns: None,
        columns_are_inferred: false,
        is_change_time_from_data: false,
        columns_not_read: false,
        entity_set_name: None,
    }
}

fn snapshot(tables: Vec<CollectedTable>) -> TableHealthSnapshot {
    TableHealthSnapshot {
        engine: "postgres".to_string(),
        collected_at: Utc::now(),
        tables,
        is_complete: true,
        warnings: Vec::new(),
        target: None,
        check_results: None,
        seconds_since_stats_reset: None,
        lineage: None,
        is_view_lineage_complete: false,
        spend: None,
        skipped_tables: None,
        unwatched_tables: None,
    }
}

async fn asset_keys(pool: &PgPool, store_id: Uuid) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "assetKey" FROM "DataAsset" WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL
           ORDER BY "assetKey""#,
    )
    .bind(store_id)
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn a_project_with_no_way_to_pay_keeps_its_free_tables_and_adds_no_more() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let store_id = store(&pool, project_id, true).await?;
    // One table watched already, and a dropped one that costs nothing.
    asset(&pool, project_id, store_id, "public.orders", "Table", false).await?;
    asset(&pool, project_id, store_id, "public.legacy", "Table", true).await?;
    let service = service(&pool);
    let writer = RecordingWriter::default();
    let ingest_store = IngestStore {
        id: store_id,
        project_id,
        name: "Shop database".to_string(),
        kind: "PostgreSQL".to_string(),
    };
    let collect = |pays: Result<bool, String>| {
        let billing = charged(pays);
        WatchedTableRoomOf {
            pool: pool.clone(),
            billing,
        }
    };
    let room = collect(Ok(false));
    let ctx = IngestContext {
        pool: &pool,
        service: &service,
        writer: &writer,
        watched_tables: &room,
    };
    let mut found = snapshot(vec![
        table("orders", "Table"),
        table("invoices", "Table"),
        table("refunds", "Table"),
        table("revenue", "View"),
    ]);
    let result = record_snapshot(&ctx, &ingest_store, &mut found).await?;
    // Room for one more: the first new table is added, the second left out; a view is free.
    assert_eq!(result.created, 2, "{result:?}");
    assert_eq!(
        asset_keys(&pool, store_id).await?,
        vec![
            "public.invoices".to_string(),
            "public.legacy".to_string(),
            "public.orders".to_string(),
            "public.revenue".to_string(),
        ]
    );
    assert!(
        found.warnings.contains(&"1 more tables were left out: this project has used its free tables. Add a payment method under Project Settings > Billing and Invoices > Billing to watch them.".to_string()),
        "{:?}",
        found.warnings
    );
    // Once the project has a way to pay, the table left out is added.
    let room = collect(Ok(true));
    let ctx = IngestContext {
        watched_tables: &room,
        ..ctx
    };
    let mut again = snapshot(vec![
        table("orders", "Table"),
        table("invoices", "Table"),
        table("refunds", "Table"),
        table("revenue", "View"),
    ]);
    record_snapshot(&ctx, &ingest_store, &mut again).await?;
    assert!(asset_keys(&pool, store_id)
        .await?
        .contains(&"public.refunds".to_string()));
    assert!(again.warnings.is_empty(), "{:?}", again.warnings);
    Ok(())
}

/// When the only table of `store_id` was read last and is late, whether each is known.
async fn is_judged(pool: &PgPool, store_id: Uuid) -> TestResult<(bool, bool)> {
    Ok(sqlx::query_as(
        r#"SELECT "lastCollectedAt" IS NOT NULL, "lateAt" IS NOT NULL
           FROM "DataAsset" WHERE "dataStoreId" = $1"#,
    )
    .bind(store_id)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn a_table_is_judged_by_what_its_database_read_since_it_is_watched() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let mut stores = Vec::new();
    for is_watched in [true, false, true] {
        let store_id = store(&pool, project_id, is_watched).await?;
        asset(&pool, project_id, store_id, "public.orders", "Table", false).await?;
        stores.push(store_id);
    }
    let [watched, stopped, archived] = stores[..] else {
        return Err("three stores".into());
    };
    sqlx::query(
        r#"UPDATE "DataAsset" SET "lastCollectedAt" = now(), "lastChangedAt" = now() - interval '1 day',
                                  "updateIntervalInSeconds" = 3600, "lateAt" = now() - interval '22 hours'"#,
    )
    .execute(&pool)
    .await?;
    let archive = |is_archived: bool| {
        sqlx::query(r#"UPDATE "DataStore" SET "isArchived" = $2 WHERE "_id" = $1"#)
            .bind(archived)
            .bind(is_archived)
            .execute(&pool)
    };
    archive(true).await?;

    assert_eq!(stop_judging_tables_nobody_reads(&pool).await?, 2);
    assert_eq!(is_judged(&pool, watched).await?, (true, true));
    assert_eq!(is_judged(&pool, stopped).await?, (false, false));
    assert_eq!(is_judged(&pool, archived).await?, (false, false));
    assert_eq!(stop_judging_tables_nobody_reads(&pool).await?, 0);

    // A collection that ends after its database was archived does not judge its table; the first
    // one of the database watched again does.
    let service = service(&pool);
    let writer = RecordingWriter::default();
    let room = WatchedTableRoomOf {
        pool: pool.clone(),
        billing: charged(Ok(true)),
    };
    let ctx = IngestContext {
        pool: &pool,
        service: &service,
        writer: &writer,
        watched_tables: &room,
    };
    let read_from = IngestStore {
        id: archived,
        project_id,
        name: "Shop database".to_string(),
        kind: "PostgreSQL".to_string(),
    };
    record_snapshot(
        &ctx,
        &read_from,
        &mut snapshot(vec![table("orders", "Table")]),
    )
    .await?;
    assert_eq!(is_judged(&pool, archived).await?, (false, false));
    archive(false).await?;
    assert_eq!(is_judged(&pool, archived).await?, (false, false));
    record_snapshot(
        &ctx,
        &read_from,
        &mut snapshot(vec![table("orders", "Table")]),
    )
    .await?;
    assert_eq!(is_judged(&pool, archived).await?, (true, true));
    Ok(())
}

#[tokio::test]
async fn the_watched_tables_page_says_what_they_cost_and_whether_more_may_be_added() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let watched = store(&pool, project_id, true).await?;
    let stopped = store(&pool, project_id, false).await?;
    for key in ["public.a", "public.b", "public.c"] {
        asset(&pool, project_id, watched, key, "Table", false).await?;
    }
    asset(&pool, project_id, watched, "public.v", "View", false).await?;
    asset(&pool, project_id, watched, "public.gone", "Table", true).await?;
    // A database nobody watches any more costs nothing.
    asset(&pool, project_id, stopped, "public.z", "Table", false).await?;
    let read = |billing: WatchedTableBilling| {
        let pool = pool.clone();
        async move {
            WatchedTableLimit {
                pool: &pool,
                billing: &billing,
            }
            .read(project_id)
            .await
        }
    };
    // A self-hosted install bills nothing: the count, and what it would cost.
    assert_eq!(
        read(WatchedTableBilling::default()).await?,
        json!({
            "isBilled": false,
            "isCharging": false,
            "tableCount": 3,
            "monthlyCostInUSD": 0,
            "pricing": {
                "includedTables": 100,
                "pricePerTableInUSD": 1,
                "volumeThresholdInTables": 1000,
                "volumePricePerTableInUSD": 0.25,
            },
            "canAddTables": true,
        })
    );
    // Charged, two free, and no way to pay: one table past them, and no room for another.
    let answer = read(charged(Ok(false))).await?;
    assert_eq!(answer["isCharging"], true);
    assert_eq!(answer["monthlyCostInUSD"], 1);
    assert_eq!(answer["canAddTables"], false);
    // A way to pay, or a payment setup that could not be read, never costs a table.
    assert_eq!(read(charged(Ok(true))).await?["canAddTables"], true);
    assert_eq!(
        read(charged(Err("Stripe is down".to_string()))).await?["canAddTables"],
        true
    );
    // Billing on, and no price named yet: nothing is charged, only what it would cost.
    let named_no_price = WatchedTableBilling {
        has_price: false,
        ..charged(Ok(false))
    };
    let answer = read(named_no_price).await?;
    assert_eq!(
        (
            &answer["isBilled"],
            &answer["isCharging"],
            &answer["canAddTables"]
        ),
        (&json!(true), &json!(false), &json!(true))
    );
    Ok(())
}

#[tokio::test]
async fn the_daily_count_keeps_each_project_s_count_where_no_price_is_named() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let (counted, emptied, idle) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for project_id in [counted, emptied, idle] {
        project(&pool, project_id).await?;
    }
    let watched = store(&pool, counted, true).await?;
    asset(&pool, counted, watched, "public.a", "Table", false).await?;
    asset(&pool, counted, watched, "public.b", "Table", false).await?;
    // A project whose last count had tables, and has none now: it is told it has none.
    sqlx::query(r#"UPDATE "Project" SET "currentWatchedTablesCount" = 7 WHERE _id = $1"#)
        .bind(emptied)
        .execute(&pool)
        .await?;
    let kept = |project_id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<i32>>(
                r#"SELECT "currentWatchedTablesCount" FROM "Project" WHERE _id = $1"#,
            )
            .bind(project_id)
            .fetch_one(&pool)
            .await
        }
    };
    let never = || false;
    // Billing off: nothing is counted for the bill.
    let off = count_watched_tables(&pool, &WatchedTableBilling::default(), None, &never).await?;
    assert_eq!(off.projects, 0);
    assert_eq!(kept(counted).await?, None);
    // Billing on, no price named: each count is kept; the idle project is not visited.
    let unpriced = WatchedTableBilling {
        billing_enabled: true,
        ..WatchedTableBilling::default()
    };
    let done = count_watched_tables(&pool, &unpriced, None, &never).await?;
    assert_eq!((done.projects, done.written, done.not_reported), (2, 2, 0));
    assert_eq!(kept(counted).await?, Some(2));
    assert_eq!(kept(emptied).await?, Some(0));
    assert_eq!(kept(idle).await?, None);
    // A price named: the cost is the payment provider's to hear, which this server cannot tell,
    // so the count is left as the last report that went through left it.
    asset(&pool, counted, watched, "public.c", "Table", false).await?;
    let done = count_watched_tables(&pool, &charged(Ok(true)), None, &never).await?;
    assert_eq!((done.written, done.not_reported), (0, 1));
    assert_eq!(kept(counted).await?, Some(2));
    // Where the server's billing tells the provider, the count is kept once the report went
    // through, and left as it was when it failed.
    let refusing = Report::new(false);
    let done = count_watched_tables(&pool, &charged(Ok(true)), Some(&refusing), &never).await?;
    assert_eq!(done.written, 0);
    assert_eq!(kept(counted).await?, Some(2));
    let telling = Report::new(true);
    let done = count_watched_tables(&pool, &charged(Ok(true)), Some(&telling), &never).await?;
    assert_eq!(done.written, 1);
    assert_eq!(kept(counted).await?, Some(3));
    // A project told it has none, with none since, is not visited again.
    assert_eq!(*telling.told.lock(), vec![(counted, 3, 2)]);
    // Out of time: the projects not reached yet are left for the next count.
    let done = count_watched_tables(&pool, &unpriced, None, &|| true).await?;
    assert_eq!(done.projects, 0);
    Ok(())
}
