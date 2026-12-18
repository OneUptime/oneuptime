//! Table usage against a real PostgreSQL and ClickHouse: an hour of a service's database spans
//! becomes the uses of each table it calls - how often, how, from which endpoint and by an AI app -
//! kept up to date, and dropped once not seen for a month.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_domain_platform::data_observability::table_usage::{
    projects_to_discover, TableUsageDiscovery,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{at, database, id, project, run, TestResult};

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const STORE: &str = "22222222-2222-4222-8222-222222222222";
const ORDERS: &str = "33333333-3333-4333-8333-333333333333";
const CUSTOMERS: &str = "44444444-4444-4444-8444-444444444444";
const CHECKOUT: &str = "55555555-5555-4555-8555-555555555555";

/// A span of the checkout service, starting at `start`.
fn span(kind: &str, trace: &str, start: DateTime<Utc>, status: i32, attributes: Value) -> Value {
    let end = start + Duration::milliseconds(5);
    let nanos = |at: DateTime<Utc>| at.timestamp_nanos_opt().unwrap_or_default();
    let keys: Vec<String> = attributes
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, _)| key.clone())
        .collect();
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": PROJECT,
        "primaryEntityId": CHECKOUT,
        "primaryEntityType": "OpenTelemetry",
        "startTime": format_clickhouse_datetime64(start),
        "endTime": format_clickhouse_datetime64(end),
        "startTimeUnixNano": nanos(start),
        "endTimeUnixNano": nanos(end),
        "durationUnixNano": 5_000_000,
        "traceId": trace,
        "spanId": Uuid::new_v4().simple().to_string(),
        "sessionId": "",
        "name": "call",
        "kind": kind,
        "statusCode": status,
        "hasException": false,
        "isRootSpan": kind == "SPAN_KIND_SERVER",
        "isLlmSpan": attributes.get("gen_ai.system").is_some(),
        "attributes": attributes,
        "attributeKeys": keys,
        "retentionDate": format_clickhouse_datetime(Utc::now() + Duration::days(30)),
        "createdAt": format_clickhouse_datetime(start),
    })
}

fn call(table: &str, operation: &str) -> Value {
    json!({
        "db.system.name": "postgresql",
        "db.namespace": "shop",
        "server.address": "db.internal",
        "db.collection.name": table,
        "db.operation.name": operation,
    })
}

async fn insert(clickhouse: &ClickHouseClient, spans: &[Value]) -> TestResult {
    let rows: String = spans.iter().map(|span| format!("{span}\n")).collect();
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3Local", rows.as_bytes())
        .await?;
    Ok(())
}

async fn catalog(pool: &PgPool) -> TestResult {
    project(pool, id(PROJECT)).await?;
    run(
        pool,
        &format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{CHECKOUT}', 1, '{PROJECT}', 'checkout', 'checkout');"#
        ),
    )
    .await?;
    run(
        pool,
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "tableHealthTarget")
               VALUES ('{STORE}', 1, '{PROJECT}', 'Shop', 'shop', 'PostgreSQL',
                       '{{"databaseName": "shop", "host": "db.internal", "port": 5432}}')"#
        ),
    )
    .await?;
    run(
        pool,
        &format!(
            r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "assetKind", "schemaName", "name", "isDropped")
               VALUES ('{ORDERS}', 1, '{PROJECT}', '{STORE}', 'public.orders', 'Table', 'public', 'orders', false),
                      ('{CUSTOMERS}', 1, '{PROJECT}', '{STORE}', 'public.customers', 'Table', 'public', 'customers', false)"#
        ),
    )
    .await?;
    Ok(())
}

async fn usages(pool: &PgPool) -> TestResult<Vec<Value>> {
    Ok(sqlx::query_scalar(
        r#"SELECT jsonb_build_object('table', asset."name", 'service', usage."serviceName",
               'access', usage."accessKind", 'operations', usage."operations", 'calls', usage."callCount",
               'errors', usage."errorCount", 'endpoints', usage."endpoints", 'isAiApp', usage."isAiApp")
           FROM "DataAssetUsage" usage JOIN "DataAsset" asset ON asset."_id" = usage."dataAssetId"
           ORDER BY asset."name", usage."accessKind""#,
    )
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn a_services_calls_become_the_uses_of_each_table() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let Some((_spans, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    catalog(&pool).await?;
    assert_eq!(projects_to_discover(&pool).await?, vec![id(PROJECT)]);
    let now = at("2026-12-17T10:08:00Z");
    let client = |minute: i64, status: i32, attributes: Value| {
        let start = at("2026-12-17T09:00:00Z") + Duration::minutes(minute);
        span("SPAN_KIND_CLIENT", "trace-1", start, status, attributes)
    };
    insert(
        &clickhouse,
        &[
            span(
                "SPAN_KIND_SERVER",
                "trace-1",
                at("2026-12-17T09:01:00Z"),
                0,
                json!({ "http.route": "/checkout" }),
            ),
            client(2, 0, call("orders", "SELECT")),
            client(20, 2, call("public.orders", "select")),
            client(40, 0, call("orders", "INSERT")),
            client(41, 0, call("customers", "SELECT")),
            client(42, 0, json!({ "gen_ai.system": "openai" })),
            // Not a table of any store read here, nor a call to a database; and one out of the hour.
            client(43, 0, call("invoices", "SELECT")),
            client(44, 0, json!({ "http.url": "x" })),
            client(61, 0, call("orders", "SELECT")),
        ],
    )
    .await?;
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(100));
    let discovery = TableUsageDiscovery {
        pool: pool.clone(),
        clickhouse: clickhouse.clone(),
        cache: Some(cache),
    };
    assert_eq!(discovery.discover_project(id(PROJECT), now).await?, 3);
    let first = usages(&pool).await?;
    assert_eq!(
        first,
        vec![
            json!({ "table": "customers", "service": "checkout", "access": "Read", "operations": ["SELECT"],
                    "calls": 1, "errors": 0, "endpoints": ["/checkout"], "isAiApp": true }),
            json!({ "table": "orders", "service": "checkout", "access": "Read", "operations": ["SELECT"],
                    "calls": 2, "errors": 1, "endpoints": ["/checkout"], "isAiApp": true }),
            json!({ "table": "orders", "service": "checkout", "access": "Write", "operations": ["INSERT"],
                    "calls": 1, "errors": 0, "endpoints": ["/checkout"], "isAiApp": true }),
        ]
    );
    let last_read: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "lastReadAt" FROM "DataAsset" WHERE "_id" = $1"#)
            .bind(id(ORDERS))
            .fetch_one(&pool)
            .await?;
    assert_eq!(last_read, Some(at("2026-12-17T09:20:00Z")));

    // Each quarter is read once: spans that come late into one read already are not counted, and
    // the same hour again writes nothing.
    insert(&clickhouse, &[client(3, 0, call("orders", "DELETE"))]).await?;
    let written: Vec<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "updatedAt" FROM "DataAssetUsage" ORDER BY "_id""#)
            .fetch_all(&pool)
            .await?;
    discovery
        .discover_project(id(PROJECT), now + Duration::minutes(5))
        .await?;
    assert_eq!(usages(&pool).await?, first);
    let again: Vec<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "updatedAt" FROM "DataAssetUsage" ORDER BY "_id""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(again, written);

    // A quarter hour on, the hour has moved: the call at 10:01 counts, and the one at 09:02 does
    // not. Endpoints are read once an hour, and kept between.
    discovery
        .discover_project(id(PROJECT), now + Duration::minutes(15))
        .await?;
    let moved = usages(&pool).await?;
    assert_eq!(moved[1]["calls"], 2);
    assert_eq!(moved[1]["endpoints"], json!(["/checkout"]));

    // Not seen for a month: dropped.
    discovery
        .discover_project(id(PROJECT), now + Duration::days(31))
        .await?;
    assert!(usages(&pool).await?.is_empty());
    Ok(())
}
