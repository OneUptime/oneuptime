//! When a table was last collected, as its page, the lists and the API say it. Each collection that
//! reads a table counts, also one that finds nothing changed in it and so writes nothing. A table
//! that a collection does not read keeps the time of the last one that did.

use crate::support::{at, data_store, database, project, run, RecordingWriter, TestResult};
use chrono::{DateTime, Timelike, Utc};
use ou_db_pg::{
    find_table, FindBy, InteractionProps, PgService, PgServiceConfig, PlanType, SortDirection,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::data_observability::check_ingest::IngestStore;
use ou_domain_platform::data_observability::skipped_tables::{
    SkippedTable, SkippedTableRead, SkippedTables,
};
use ou_domain_platform::data_observability::table_health::{CollectedTable, TableHealthSnapshot};
use ou_domain_platform::data_observability::table_health_ingest::{
    record_snapshot, IngestContext, NoWatchedTableLimit,
};
use ou_domain_platform::data_observability::watched_tables::stop_judging_tables_nobody_reads;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const BOTH: &[&str] = &["orders", "refunds"];

/// A project with a database that is watched.
pub(crate) struct Shop {
    pub(crate) pool: PgPool,
    pub(crate) service: PgService,
    writer: RecordingWriter,
    pub(crate) project: Uuid,
    pub(crate) store: Uuid,
    _postgres: ou_testkit::TestPgDatabase,
}

pub(crate) async fn shop() -> TestResult<Option<Shop>> {
    let Some((postgres, pool)) = database().await? else {
        return Ok(None);
    };
    let [project_id, store] = [(); 2].map(|()| Uuid::new_v4());
    project(&pool, project_id).await?;
    data_store(&pool, project_id, store).await?;
    let shop = Shop {
        service: PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ),
        writer: RecordingWriter::default(),
        project: project_id,
        store,
        pool,
        _postgres: postgres,
    };
    shop.set_watched(true).await?;
    Ok(Some(shop))
}

/// An hour of the day on which the tests collect.
pub(crate) fn hour(hour: u32) -> DateTime<Utc> {
    at(&format!("2026-12-20T{hour:02}:00:00Z"))
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// What a collection reads of `tables` at `time`, the same each time.
pub(crate) fn snapshot(time: u32, tables: &[&str], is_complete: bool) -> TableHealthSnapshot {
    let table = |name: &str| CollectedTable {
        schema: "public".to_string(),
        name: name.to_string(),
        kind: "Table".to_string(),
        estimated_rows: Some(10),
        size_in_bytes: Some(8192),
        write_count: Some(5),
        seconds_since_change: None,
        read_count: None,
        seconds_since_read: None,
        columns: None,
        columns_are_inferred: false,
        is_change_time_from_data: false,
        columns_not_read: false,
        entity_set_name: None,
    };
    TableHealthSnapshot {
        engine: "postgres".to_string(),
        collected_at: hour(time),
        tables: tables.iter().copied().map(table).collect(),
        is_complete,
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

impl Shop {
    async fn set_watched(&self, is_watched: bool) -> TestResult {
        let change = format!(r#"UPDATE "DataStore" SET "isTableHealthEnabled" = {is_watched}"#);
        Ok(run(&self.pool, &change).await?)
    }

    pub(crate) async fn collect(&self, mut snapshot: TableHealthSnapshot) -> TestResult {
        let ctx = IngestContext {
            pool: &self.pool,
            service: &self.service,
            writer: &self.writer,
            watched_tables: &NoWatchedTableLimit,
        };
        let store = IngestStore {
            id: self.store,
            project_id: self.project,
            name: "warehouse".to_string(),
            kind: "PostgreSQL".to_string(),
        };
        record_snapshot(&ctx, &store, &mut snapshot).await?;
        Ok(())
    }

    /// The tables that `query` finds, the last collected first, each with the hour of its last
    /// collection: as somebody reads them who may read the project's tables and not its databases.
    async fn collected(&self, query: Value) -> TestResult<String> {
        let project = self.project.to_string();
        let mut reader = InteractionProps::for_user(Uuid::new_v4(), Some(&project));
        reader.current_plan = Some(PlanType::Enterprise);
        reader.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![project.clone()],
            global_permissions: Vec::new(),
        });
        reader.user_tenant_access_permission.insert(
            project,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ReadDataAsset")],
                is_sso_sign_in_awaited: false,
            },
        );
        let mut find = FindBy::new(object(query), reader).in_order_of(&[
            ("lastCollectedAt", SortDirection::Desc),
            ("name", SortDirection::Asc),
        ]);
        find.select = Some(object(json!({ "name": true, "lastCollectedAt": true })));
        find.limit = 10;
        let found = self
            .service
            .find_with(find_table("DataAsset").ok_or("no tables")?, find)
            .await?;
        let tables: Vec<String> = found
            .rows
            .iter()
            .map(|table| {
                let time = table["lastCollectedAt"]
                    .as_str()
                    .map_or("never".to_string(), |time| at(time).hour().to_string());
                format!("{} {time}", table["name"].as_str().unwrap_or_default())
            })
            .collect();
        Ok(tables.join(", "))
    }

    /// What wrote each table's row last.
    async fn written(&self) -> TestResult<Vec<(String, String)>> {
        Ok(
            sqlx::query_as(r#"SELECT "name", xmin::text FROM "DataAsset" ORDER BY "name""#)
                .fetch_all(&self.pool)
                .await?,
        )
    }
}

#[tokio::test]
async fn a_table_in_which_nothing_changes_was_last_collected_with_its_database() -> TestResult {
    let Some(shop) = shop().await? else {
        return Ok(());
    };
    shop.collect(snapshot(10, &["orders"], true)).await?;
    let written = shop.written().await?;
    assert_eq!(shop.collected(json!({})).await?, "orders 10");
    shop.collect(snapshot(11, &["orders"], true)).await?;
    assert_eq!(shop.collected(json!({})).await?, "orders 11");
    assert_eq!(shop.written().await?, written);
    Ok(())
}

#[tokio::test]
async fn a_table_that_a_collection_leaves_out_keeps_the_time_it_was_last_read() -> TestResult {
    let Some(shop) = shop().await? else {
        return Ok(());
    };
    shop.collect(snapshot(10, BOTH, true)).await?;
    shop.collect(snapshot(11, BOTH, true)).await?;
    // A list that was cut at its limit says nothing of the tables past it.
    shop.collect(snapshot(12, &["orders"], false)).await?;
    assert_eq!(shop.collected(json!({})).await?, "orders 12, refunds 11");
    let written = shop.written().await?;
    shop.collect(snapshot(13, &["orders"], false)).await?;
    assert_eq!(shop.collected(json!({})).await?, "orders 13, refunds 11");
    assert_eq!(shop.written().await?, written);
    let since_noon = json!({ "_type": "GreaterThanOrEqual", "value": "2026-12-20T12:00:00.000Z" });
    assert_eq!(
        shop.collected(json!({ "lastCollectedAt": since_noon }))
            .await?,
        "orders 13"
    );

    shop.collect(snapshot(14, &["refunds"], false)).await?;
    assert_eq!(shop.collected(json!({})).await?, "refunds 14, orders 13");
    // `refunds` is gone, and is there again.
    shop.collect(snapshot(15, &["orders"], true)).await?;
    shop.collect(snapshot(16, &["orders"], true)).await?;
    assert_eq!(shop.collected(json!({})).await?, "orders 16, refunds 14");
    shop.collect(snapshot(17, &["refunds"], false)).await?;
    assert_eq!(shop.collected(json!({})).await?, "refunds 17, orders 16");
    Ok(())
}

/// A Dataverse table that the app may not read is named by each collection all the same.
#[tokio::test]
async fn a_table_of_which_its_database_says_nothing_was_not_collected() -> TestResult {
    let Some(shop) = shop().await? else {
        return Ok(());
    };
    let refused = |time: u32, read: SkippedTableRead, rows: Option<u64>| {
        let mut snapshot = snapshot(time, BOTH, true);
        for table in snapshot.tables.iter_mut().filter(|t| t.name == "refunds") {
            table.estimated_rows = rows;
            table.size_in_bytes = None;
            table.write_count = None;
        }
        snapshot.skipped_tables = Some(Some(SkippedTables {
            fingerprint: "the app's rights".to_string(),
            tables: vec![SkippedTable {
                table: "refunds".to_string(),
                read,
                reason: "The app may not read it.".to_string(),
                since: "2026-12-20T09:00:00.000Z".to_string(),
                refusals: 1,
                next_try_at: "2026-12-20T18:00:00.000Z".to_string(),
            }],
        }));
        snapshot
    };
    shop.collect(snapshot(10, BOTH, true)).await?;
    shop.collect(snapshot(11, BOTH, true)).await?;
    let last_change = SkippedTableRead::LastChange;
    shop.collect(refused(12, last_change, None)).await?;
    assert_eq!(shop.collected(json!({})).await?, "orders 12, refunds 11");
    let written = shop.written().await?;
    shop.collect(refused(13, last_change, None)).await?;
    assert_eq!(shop.collected(json!({})).await?, "orders 13, refunds 11");
    assert_eq!(shop.written().await?, written);

    // One of which it tells the rows, or no more than the rows are refused, was read.
    shop.collect(refused(14, last_change, Some(10))).await?;
    assert_eq!(shop.collected(json!({})).await?, "orders 14, refunds 14");
    shop.collect(refused(15, SkippedTableRead::RowCount, None))
        .await?;
    assert_eq!(shop.collected(json!({})).await?, "orders 15, refunds 15");
    Ok(())
}

#[tokio::test]
async fn the_tables_of_a_database_that_is_not_watched_any_more_have_no_such_time() -> TestResult {
    let Some(shop) = shop().await? else {
        return Ok(());
    };
    shop.collect(snapshot(10, &["orders"], true)).await?;
    shop.collect(snapshot(11, &["orders"], true)).await?;
    shop.set_watched(false).await?;
    stop_judging_tables_nobody_reads(&shop.pool).await?;
    assert_eq!(shop.collected(json!({})).await?, "orders never");
    // Watched again, its tables are only known once it has read them.
    shop.set_watched(true).await?;
    assert_eq!(shop.collected(json!({})).await?, "orders never");
    shop.collect(snapshot(12, &["orders"], true)).await?;
    assert_eq!(shop.collected(json!({})).await?, "orders 12");
    Ok(())
}
