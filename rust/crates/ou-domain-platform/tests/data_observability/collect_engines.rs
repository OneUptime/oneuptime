//! End-to-end collection integration tests for all remaining Data Observability database engines
//! (Snowflake, BigQuery, ClickHouse, Databricks, Amazon Athena, Microsoft Dataverse, AWS Redshift,
//! SQL Server, Oracle, MongoDB) and cloud buckets' watched paths (AWS S3, GCS, Azure Blob)
//! through `collect_store` and `claim_and_queue_due_stores` against real PostgreSQL (and real
//! ClickHouse where available).

use crate::support::{database, project, RecordingWriter, TestResult};
use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_crypto::encrypt;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_observability::collection::{
    claim_and_queue_due_stores, collect_store, database_connection_hosts,
    database_connection_refusal, CollectionContext, DatabaseHostGuard, EgressDatabaseHostGuard,
};
use ou_domain_platform::data_observability::table_health::read_connection_target;
use ou_domain_platform::data_observability::table_health_ingest::NoWatchedTableLimit;
use ou_http_kit::AllowlistEntry;
use ou_security_connectors::testing::{answer, json_of, with_header, FakeApi};
use ou_security_connectors::transport::{ConnectorTransport, GuardedTransport, HttpResponse};
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

const SECRET: &str = "data-observability-engines-secret-0123456789";

#[derive(Debug)]
struct ThisMachine;

#[async_trait]
impl DatabaseHostGuard for ThisMachine {
    async fn refusal(&self, _host: &str) -> Option<String> {
        None
    }

    async fn approved_addresses(&self, _host: &str) -> Result<Vec<std::net::IpAddr>, String> {
        Ok(vec![std::net::IpAddr::from([127, 0, 0, 1])])
    }
}

fn pg_service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    )
}

fn generate_test_rsa_pkcs8_pem() -> Result<String, Box<dyn std::error::Error>> {
    let pair = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa key generation failed")?;
    let der = pair.as_der().map_err(|_| "rsa pkcs8 encoding failed")?;
    let b64 = BASE64.encode(der.as_ref());
    Ok(format!(
        "-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n"
    ))
}

async fn insert_store(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    kind: &str,
    connection_string: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" (_id, version, "projectId", name, "storeKey", kind,
                                    "connectionString", "isTableHealthEnabled")
           VALUES ($1, 1, $2, $3, $4, $5, $6, true)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("manual:{id}"))
    .bind(kind)
    .bind(connection_string.map(|text| encrypt(text, SECRET)))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_cloud_connection(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    config: Value,
    secrets: Value,
    is_enabled: bool,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let encrypted_secrets = encrypt(&secrets.to_string(), SECRET);
    sqlx::query(
        r#"INSERT INTO "CloudConnection" (_id, version, "projectId", name, provider, config, secrets, "isEnabled")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("{provider}-{id}"))
    .bind(provider)
    .bind(config)
    .bind(encrypted_secrets)
    .bind(is_enabled)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_check(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
    asset_id: Uuid,
    check_type: &str,
    column_name: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataCheck" (_id, version, "projectId", "dataAssetId", "dataStoreId", name, "checkType", "columnName")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(asset_id)
    .bind(store_id)
    .bind(format!("check-{id}"))
    .bind(check_type)
    .bind(column_name)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn asset_row(
    pool: &PgPool,
    store_id: Uuid,
    key: &str,
) -> Result<sqlx::postgres::PgRow, sqlx::Error> {
    sqlx::query(
        r#"SELECT _id, "assetKind", "columnCount", "columns", "rowCount", "sizeInBytes",
                  "isDropped", "deletedAt", "lastChangedAt", "lastReadAt", "entitySetName",
                  "writeCredits"::float8 AS "writeCredits", "writeBytesBilled"
           FROM "DataAsset" WHERE "dataStoreId" = $1 AND "assetKey" = $2"#,
    )
    .bind(store_id)
    .bind(key)
    .fetch_one(pool)
    .await
}

fn snowflake_rows(cols: &[&str], rows: Vec<Vec<Value>>) -> Value {
    let row_type: Vec<Value> = cols
        .iter()
        .map(|name| json!({ "name": name, "type": "text" }))
        .collect();
    json!({
        "statementHandle": "stmt-ok",
        "resultSetMetaData": {
            "rowType": row_type,
            "partitionInfo": [{ "rowCount": rows.len() }]
        },
        "data": rows
    })
}

fn bq_rows(cols: &[&str], rows: Vec<Vec<Value>>) -> Value {
    let fields: Vec<Value> = cols
        .iter()
        .map(|name| json!({ "name": name, "type": "STRING" }))
        .collect();
    let json_rows: Vec<Value> = rows
        .into_iter()
        .map(|vals| {
            json!({
                "f": vals.into_iter().map(|v| json!({ "v": v })).collect::<Vec<Value>>()
            })
        })
        .collect();
    json!({
        "jobComplete": true,
        "schema": { "fields": fields },
        "rows": json_rows
    })
}

#[tokio::test]
async fn snowflake_store_collects_tables_views_column_lineage_spend_and_busy_check_restart(
) -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let pem = generate_test_rsa_pkcs8_pem()?;
    let conn = json!({
        "account": "acme-prod",
        "user": "ONEUPTIME_SVC",
        "privateKey": pem,
        "warehouse": "OBS_WH",
        "database": "PROD_DB",
        "role": "OBS_ROLE",
    })
    .to_string();
    let store_id = insert_store(
        &pool,
        project_id,
        "Snowflake Prod",
        "Snowflake",
        Some(&conn),
    )
    .await?;

    let check_attempts = Arc::new(AtomicUsize::new(0));
    let check_attempts_mock = Arc::clone(&check_attempts);
    let mock: Arc<dyn ConnectorTransport> = FakeApi::new(move |req, _before| {
        assert!(
            req.headers.iter().any(|(k, v)| k
                .eq_ignore_ascii_case("x-snowflake-authorization-token-type")
                && v == "KEYPAIR_JWT"),
            "Snowflake SQL API must send KEYPAIR_JWT header"
        );
        let body = json_of(req);
        let stmt = body["statement"].as_str().unwrap_or_default().to_string();
        if stmt.starts_with("SHOW SCHEMAS IN DATABASE") {
            return Ok(answer(
                200,
                &snowflake_rows(&["name"], vec![vec![json!("ANALYTICS")]]),
            ));
        }
        if stmt.starts_with("SHOW TABLES IN DATABASE") {
            return Ok(answer(
                200,
                &snowflake_rows(
                    &["schema_name", "name", "kind", "rows", "bytes"],
                    vec![
                        vec![
                            json!("ANALYTICS"),
                            json!("RAW_ORDERS"),
                            json!("TABLE"),
                            json!("120"),
                            json!("4096"),
                        ],
                        vec![
                            json!("ANALYTICS"),
                            json!("ORDERS_MART"),
                            json!("TABLE"),
                            json!("60"),
                            json!("2048"),
                        ],
                    ],
                ),
            ));
        }
        if stmt.starts_with("SHOW VIEWS IN DATABASE") {
            return Ok(answer(
                200,
                &snowflake_rows(
                    &["schema_name", "name", "is_materialized"],
                    vec![vec![
                        json!("ANALYTICS"),
                        json!("ACTIVE_ORDERS"),
                        json!("false"),
                    ]],
                ),
            ));
        }
        if stmt.starts_with("SHOW COLUMNS IN SCHEMA") {
            return Ok(answer(
                200,
                &snowflake_rows(
                    &["schema_name", "table_name", "column_name", "data_type"],
                    vec![
                        vec![
                            json!("ANALYTICS"),
                            json!("RAW_ORDERS"),
                            json!("ORDER_ID"),
                            json!(r#"{"type":"FIXED","nullable":false}"#),
                        ],
                        vec![
                            json!("ANALYTICS"),
                            json!("ORDERS_MART"),
                            json!("ID"),
                            json!(r#"{"type":"FIXED","nullable":false}"#),
                        ],
                        vec![
                            json!("ANALYTICS"),
                            json!("ACTIVE_ORDERS"),
                            json!("ID"),
                            json!(r#"{"type":"FIXED","nullable":true}"#),
                        ],
                    ],
                ),
            ));
        }
        if stmt.contains("OBJECT_DEPENDENCIES") {
            return Ok(answer(
                200,
                &snowflake_rows(
                    &[
                        "upstream_database",
                        "upstream_schema",
                        "upstream_table",
                        "downstream_schema",
                        "downstream_table",
                    ],
                    vec![vec![
                        json!("PROD_DB"),
                        json!("ANALYTICS"),
                        json!("RAW_ORDERS"),
                        json!("ANALYTICS"),
                        json!("ACTIVE_ORDERS"),
                    ]],
                ),
            ));
        }
        if stmt.contains("ACCESS_HISTORY") && stmt.contains("upstream_column") {
            return Ok(answer(
                200,
                &snowflake_rows(
                    &[
                        "upstream_object",
                        "downstream_object",
                        "upstream_column",
                        "downstream_column",
                    ],
                    vec![vec![
                        json!("PROD_DB.ANALYTICS.RAW_ORDERS"),
                        json!("PROD_DB.ANALYTICS.ORDERS_MART"),
                        json!("ORDER_ID"),
                        json!("ID"),
                    ]],
                ),
            ));
        }
        if stmt.contains("ACCESS_HISTORY") && stmt.contains("upstream_object") {
            return Ok(answer(
                200,
                &snowflake_rows(
                    &[
                        "upstream_object",
                        "downstream_object",
                        "seconds_since_seen",
                        "seen_by",
                    ],
                    vec![vec![
                        json!("PROD_DB.ANALYTICS.RAW_ORDERS"),
                        json!("PROD_DB.ANALYTICS.ORDERS_MART"),
                        json!("300"),
                        json!("DBT_USER"),
                    ]],
                ),
            ));
        }
        if stmt.contains("QUERY_ATTRIBUTION_HISTORY") {
            return Ok(answer(
                200,
                &snowflake_rows(
                    &[
                        "job_key",
                        "query_tag",
                        "user_name",
                        "warehouse_name",
                        "query_type",
                        "runs",
                        "failed_runs",
                        "credits",
                        "seconds_since_last_run",
                    ],
                    vec![vec![
                        json!("hash-orders-mart"),
                        json!(r#"{"team":"finance"}"#),
                        json!("DBT_USER"),
                        json!("OBS_WH"),
                        json!("INSERT"),
                        json!("12"),
                        json!("1"),
                        json!("4.5"),
                        json!("120"),
                    ]],
                ),
            ));
        }
        if stmt.contains("ACCESS_HISTORY") && stmt.contains("object_name") {
            return Ok(answer(
                200,
                &snowflake_rows(
                    &["job_key", "object_name"],
                    vec![vec![
                        json!("hash-orders-mart"),
                        json!("PROD_DB.ANALYTICS.ORDERS_MART"),
                    ]],
                ),
            ));
        }
        // Data check SQL: first try returns transient Snowflake HTTP 503 (busy/unavailable),
        // second try succeeds with row count = 60.
        if stmt.to_uppercase().contains("COUNT(*)") {
            let attempt = check_attempts_mock.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                return Ok(with_header(
                    answer(
                        503,
                        &json!({
                            "code": "390111",
                            "message": "Snowflake is temporarily unavailable while resuming warehouse"
                        }),
                    ),
                    "retry-after",
                    "0",
                ));
            }
            return Ok(answer(
                200,
                &snowflake_rows(&["value"], vec![vec![json!("60")]]),
            ));
        }
        Ok(answer(200, &snowflake_rows(&[], vec![])))
    });

    let service = pg_service(&pool);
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
        transport: Some(mock),
        env: None,
    };

    // First collection discovers tables, views, column lineage, and warehouse spend.
    let first = collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("Snowflake store was not collected")?;
    assert_eq!(first.created, 3);

    let target: Option<Value> =
        sqlx::query_scalar(r#"SELECT "tableHealthTarget" FROM "DataStore" WHERE "_id" = $1"#)
            .bind(store_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        target.as_ref().and_then(|v| v["databaseName"].as_str()),
        Some("PROD_DB")
    );
    assert_eq!(
        target.as_ref().and_then(|v| v["host"].as_str()),
        Some("acme-prod.snowflakecomputing.com")
    );
    assert_eq!(target.as_ref().and_then(|v| v["port"].as_i64()), Some(443));

    let raw_orders = asset_row(&pool, store_id, "ANALYTICS.RAW_ORDERS").await?;
    let orders_mart = asset_row(&pool, store_id, "ANALYTICS.ORDERS_MART").await?;
    let active_orders = asset_row(&pool, store_id, "ANALYTICS.ACTIVE_ORDERS").await?;
    let raw_id: Uuid = raw_orders.try_get("_id")?;
    let mart_id: Uuid = orders_mart.try_get("_id")?;
    let active_id: Uuid = active_orders.try_get("_id")?;

    assert_eq!(raw_orders.try_get::<Option<i64>, _>("rowCount")?, Some(120));
    assert_eq!(active_orders.try_get::<String, _>("assetKind")?, "View");
    let write_credits: Option<f64> = orders_mart.try_get("writeCredits")?;
    assert!(
        write_credits.is_some_and(|c| (c - 4.5).abs() < 1e-6),
        "expected writeCredits=4.5, got {write_credits:?}"
    );

    // Lineage edges: View Definition + Query History with columnMappings!
    let view_edge: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "downstreamDataAssetId" = $1 AND source = 'View Definition' AND "deletedAt" IS NULL"#,
    )
    .bind(active_id)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert_eq!(view_edge, Some(raw_id));

    let qh_row = sqlx::query(
        r#"SELECT "upstreamDataAssetId", "seenBy", "columnMappings" FROM "DataAssetLineage"
           WHERE "downstreamDataAssetId" = $1 AND source = 'Query History' AND "deletedAt" IS NULL"#,
    )
    .bind(mart_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        qh_row.try_get::<Option<Uuid>, _>("upstreamDataAssetId")?,
        Some(raw_id)
    );
    assert_eq!(
        qh_row.try_get::<Option<String>, _>("seenBy")?.as_deref(),
        Some("DBT_USER")
    );
    let mappings: Option<Value> = qh_row.try_get("columnMappings")?;
    let mappings_arr = mappings
        .as_ref()
        .and_then(Value::as_array)
        .ok_or("expected columnMappings array")?;
    assert_eq!(mappings_arr.len(), 1);
    assert_eq!(mappings_arr[0]["upstreamColumn"], "ORDER_ID");
    assert_eq!(mappings_arr[0]["downstreamColumn"], "ID");

    // Warehouse spend persisted in DataWarehouseJob.
    let job_row = sqlx::query(
        r#"SELECT "jobKey", team, credits::float8 AS credits, "runCount", "failedRunCount", "writtenTables"
           FROM "DataWarehouseJob" WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .fetch_one(&pool)
    .await?;
    let job_credits: Option<f64> = job_row.try_get("credits")?;
    assert!(
        job_credits.is_some_and(|c| (c - 4.5).abs() < 1e-6),
        "expected job credits=4.5, got {job_credits:?}"
    );
    assert_eq!(
        job_row.try_get::<Option<String>, _>("jobKey")?.as_deref(),
        Some("hash-orders-mart")
    );
    assert_eq!(
        job_row.try_get::<Option<String>, _>("team")?.as_deref(),
        Some("finance")
    );
    assert_eq!(job_row.try_get::<Option<i32>, _>("runCount")?, Some(12));
    assert_eq!(
        job_row.try_get::<Option<i32>, _>("failedRunCount")?,
        Some(1)
    );
    let written: Value = job_row.try_get("writtenTables")?;
    assert_eq!(written[0]["dataAssetId"], mart_id.to_string());

    // Now add a due check that hits transient 000604 on attempt 1 and succeeds on attempt 2,
    // and move tableHealthCollectedAt back 2 hours so spend UPDATE path also runs against PG.
    sqlx::query(r#"UPDATE "DataStore" SET "tableHealthCollectedAt" = NOW() - INTERVAL '2 hours' WHERE "_id" = $1"#)
        .bind(store_id)
        .execute(&pool)
        .await?;
    let check_id = insert_check(&pool, project_id, store_id, mart_id, "Row Count", None).await?;
    collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("second Snowflake collection failed")?;
    assert_eq!(check_attempts.load(Ordering::SeqCst), 2);
    let (status, val): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "lastRunStatus", "lastValue"::text FROM "DataCheck" WHERE "_id" = $1"#,
    )
    .bind(check_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status.as_deref(), Some("Ran"));
    assert_eq!(val.as_deref(), Some("60"));
    assert!(writer
        .rows()
        .iter()
        .any(|r| r["name"] == "oneuptime.data.check.value" && r["value"] == 60));
    Ok(())
}

#[tokio::test]
async fn bigquery_store_collects_via_cloud_connection_cross_dataset_lineage_and_spend() -> TestResult
{
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;

    let pem = generate_test_rsa_pkcs8_pem()?;
    let sa_json = json!({
        "type": "service_account",
        "project_id": "acme-proj",
        "client_email": "obs@acme-proj.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token"
    })
    .to_string();
    let cloud_conn_id = insert_cloud_connection(
        &pool,
        project_id,
        "gcp",
        json!({ "projectId": "acme-proj" }),
        json!({ "serviceAccountJson": sa_json }),
        true,
    )
    .await?;

    // Store A (upstream dataset raw_ds) with an already-watched table.
    let store_a =
        insert_store(&pool, project_id, "raw_ds", "Google BigQuery Dataset", None).await?;
    sqlx::query(
        r#"UPDATE "DataStore"
           SET "isTableHealthEnabled" = false,
               "tableHealthTarget" = '{"databaseName":"acme-proj"}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(store_a)
    .execute(&pool)
    .await?;
    let raw_events_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataAsset" (_id, version, "projectId", "dataStoreId", "assetKey",
                                    "schemaName", name, "assetKind", "isDropped")
           VALUES ($1, 1, $2, $3, 'raw_ds.raw_events', 'raw_ds', 'raw_events', 'Table', false)"#,
    )
    .bind(raw_events_id)
    .bind(project_id)
    .bind(store_a)
    .execute(&pool)
    .await?;

    // Store B (downstream dataset analytics_ds): connectionString IS NULL, uses CloudConnection!
    let store_b = insert_store(
        &pool,
        project_id,
        "analytics_ds",
        "Google BigQuery Dataset",
        None,
    )
    .await?;
    sqlx::query(
        r#"UPDATE "DataStore"
           SET "cloudConnectionId" = $2,
               "cloudAccountNumber" = 'acme-proj',
               "region" = 'US'
           WHERE "_id" = $1"#,
    )
    .bind(store_b)
    .bind(cloud_conn_id)
    .execute(&pool)
    .await?;

    // claim_and_queue_due_stores MUST claim BigQuery stores with cloudConnectionId and NULL connectionString!
    let queued = claim_and_queue_due_stores(&pool, &|| false).await?;
    assert_eq!(queued, 1);

    let mock: Arc<dyn ConnectorTransport> = FakeApi::new(move |req, _before| {
        if req.url.contains("oauth2.googleapis.com/token") {
            return Ok(answer(
                200,
                &json!({ "access_token": "bq-tok", "expires_in": 3600 }),
            ));
        }
        let body = json_of(req);
        let query = body["query"].as_str().unwrap_or_default().to_string();
        if query.contains(".__TABLES__") {
            return Ok(answer(
                200,
                &bq_rows(
                    &[
                        "table_id",
                        "type",
                        "row_count",
                        "size_bytes",
                        "seconds_since_change",
                    ],
                    vec![
                        vec![
                            json!("daily_metrics"),
                            json!("1"),
                            json!("500"),
                            json!("8192"),
                            json!("120"),
                        ],
                        vec![
                            json!("events_view"),
                            json!("2"),
                            Value::Null,
                            Value::Null,
                            Value::Null,
                        ],
                    ],
                ),
            ));
        }
        if query.contains("INFORMATION_SCHEMA.COLUMNS") {
            return Ok(answer(
                200,
                &bq_rows(
                    &[
                        "table_name",
                        "column_name",
                        "data_type",
                        "is_nullable",
                        "ordinal_position",
                    ],
                    vec![
                        vec![
                            json!("daily_metrics"),
                            json!("day"),
                            json!("DATE"),
                            json!("NO"),
                            json!("1"),
                        ],
                        vec![
                            json!("events_view"),
                            json!("event_id"),
                            json!("STRING"),
                            json!("YES"),
                            json!("1"),
                        ],
                    ],
                ),
            ));
        }
        if query.contains("INFORMATION_SCHEMA.VIEWS") {
            return Ok(answer(
                200,
                &bq_rows(
                    &["table_name", "view_definition"],
                    vec![vec![
                        json!("events_view"),
                        json!("SELECT event_id FROM `acme-proj.raw_ds.raw_events`"),
                    ]],
                ),
            ));
        }
        if query.contains("INFORMATION_SCHEMA.JOBS") && query.contains("bytes_billed") {
            return Ok(answer(
                200,
                &bq_rows(
                    &[
                        "job_key",
                        "written_table",
                        "user_name",
                        "query_type",
                        "runs",
                        "failed_runs",
                        "bytes_billed",
                        "seconds_since_last_run",
                    ],
                    vec![vec![
                        json!("bq-job-daily"),
                        json!("daily_metrics"),
                        json!("etl@acme-proj.iam.gserviceaccount.com"),
                        json!("INSERT"),
                        json!("4"),
                        json!("0"),
                        json!("1048576"),
                        json!("60"),
                    ]],
                ),
            ));
        }
        if query.contains("INFORMATION_SCHEMA.JOBS") {
            return Ok(answer(
                200,
                &bq_rows(
                    &[
                        "upstream_database",
                        "upstream_schema",
                        "upstream_table",
                        "downstream_schema",
                        "downstream_table",
                        "seconds_since_seen",
                        "seen_by",
                    ],
                    vec![vec![
                        json!("acme-proj"),
                        json!("raw_ds"),
                        json!("raw_events"),
                        json!("analytics_ds"),
                        json!("daily_metrics"),
                        json!("90"),
                        json!("etl@acme-proj.iam.gserviceaccount.com"),
                    ]],
                ),
            ));
        }
        Ok(answer(200, &bq_rows(&[], vec![])))
    });

    let service = pg_service(&pool);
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
        transport: Some(mock),
        env: None,
    };

    let res = collect_store(&ctx, project_id, store_b)
        .await?
        .ok_or("BigQuery store was not collected")?;
    assert_eq!(res.created, 2);

    let daily = asset_row(&pool, store_b, "analytics_ds.daily_metrics").await?;
    let daily_id: Uuid = daily.try_get("_id")?;
    let view = asset_row(&pool, store_b, "analytics_ds.events_view").await?;
    let view_id: Uuid = view.try_get("_id")?;
    assert_eq!(
        daily.try_get::<Option<i64>, _>("writeBytesBilled")?,
        Some(1_048_576)
    );

    // Cross-dataset lineage resolved to Store A's `raw_events` for BOTH view and query history!
    let view_up: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "downstreamDataAssetId" = $1 AND source = 'View Definition' AND "deletedAt" IS NULL"#,
    )
    .bind(view_id)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert_eq!(view_up, Some(raw_events_id));

    let query_up: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "downstreamDataAssetId" = $1 AND source = 'Query History' AND "deletedAt" IS NULL"#,
    )
    .bind(daily_id)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert_eq!(query_up, Some(raw_events_id));

    // Turning off the GCP CloudConnection produces the exact Node refusal message.
    sqlx::query(r#"UPDATE "CloudConnection" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(cloud_conn_id)
        .execute(&pool)
        .await?;
    assert!(collect_store(&ctx, project_id, store_b).await?.is_none());
    let (status, msg): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "tableHealthStatus", "tableHealthMessage" FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(store_b)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status.as_deref(), Some("Failed"));
    assert_eq!(
        msg.as_deref(),
        Some("This dataset's Google Cloud connection is off, gone, or holds no service account key. Turn it on, or save a connection on the store.")
    );
    Ok(())
}

#[tokio::test]
async fn clickhouse_collects_with_readonly_fallback_and_against_real_local_clickhouse() -> TestResult
{
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let service = pg_service(&pool);
    let writer = RecordingWriter::default();

    // Part A: mock ClickHouse HTTP server verifying readonly=2 -> readonly=1 fallback + view lineage + check.
    let conn = "https://default:secret-pass@ch.example.com:8443/analytics";
    let mock_store = insert_store(&pool, project_id, "CH Mock", "ClickHouse", Some(conn)).await?;
    let saw_readonly_fallback = Arc::new(AtomicUsize::new(0));
    let saw_fallback_ref = Arc::clone(&saw_readonly_fallback);
    let mock: Arc<dyn ConnectorTransport> = FakeApi::new(move |req, _before| {
        if req.url.contains("readonly=2") {
            saw_fallback_ref.fetch_add(1, Ordering::SeqCst);
            return Ok(HttpResponse::new(
                500,
                "Code: 164. DB::Exception: Cannot modify 'readonly' setting in readonly mode. (READONLY)",
                BTreeMap::new(),
            ));
        }
        let sql = match &req.body {
            Some(ou_security_connectors::transport::HttpBody::Text(t)) => t.clone(),
            _ => String::new(),
        };
        if sql.contains("SELECT 1") {
            return Ok(answer(200, &json!({ "data": [{ "1": 1 }] })));
        }
        if sql.contains("FROM system.tables") && sql.contains("total_rows") {
            return Ok(answer(
                200,
                &json!({
                    "data": [
                        {
                            "table_schema": "analytics",
                            "table_name": "events",
                            "engine": "MergeTree",
                            "total_rows": "250",
                            "total_bytes": "16384"
                        },
                        {
                            "table_schema": "analytics",
                            "table_name": "ok_events",
                            "engine": "View",
                            "total_rows": null,
                            "total_bytes": null
                        }
                    ]
                }),
            ));
        }
        if sql.contains("FROM system.parts") {
            return Ok(answer(
                200,
                &json!({
                    "data": [{
                        "table_schema": "analytics",
                        "table_name": "events",
                        "seconds_since_change": "45"
                    }]
                }),
            ));
        }
        if sql.contains("FROM system.columns") {
            return Ok(answer(
                200,
                &json!({
                    "data": [
                        {
                            "table_schema": "analytics",
                            "table_name": "events",
                            "column_name": "id",
                            "data_type": "UInt64",
                            "is_nullable": "NO",
                            "ordinal_position": 1
                        },
                        {
                            "table_schema": "analytics",
                            "table_name": "ok_events",
                            "column_name": "id",
                            "data_type": "UInt64",
                            "is_nullable": "NO",
                            "ordinal_position": 1
                        }
                    ]
                }),
            ));
        }
        if sql.contains("create_table_query") && sql.contains("engine = 'View'") {
            return Ok(answer(
                200,
                &json!({
                    "data": [{
                        "database": "analytics",
                        "name": "ok_events",
                        "definition": "CREATE VIEW analytics.ok_events AS SELECT id FROM analytics.events"
                    }]
                }),
            ));
        }
        Ok(answer(200, &json!({ "data": [] })))
    });

    let mock_ctx = CollectionContext {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
        guard: &ThisMachine,
        encryption_secret: SECRET,
        previous_encryption_secret: None,
        transport: Some(mock),
        env: None,
    };
    let collected = collect_store(&mock_ctx, project_id, mock_store)
        .await?
        .ok_or("mock ClickHouse was not collected")?;
    assert_eq!(collected.created, 2);
    assert_eq!(
        saw_readonly_fallback.load(Ordering::SeqCst),
        1,
        "readonly=2 should fall back to readonly=1 once and stay on readonly=1"
    );
    let events_id: Uuid = asset_row(&pool, mock_store, "analytics.events")
        .await?
        .try_get("_id")?;
    let view_id: Uuid = asset_row(&pool, mock_store, "analytics.ok_events")
        .await?
        .try_get("_id")?;
    let view_up: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "downstreamDataAssetId" = $1 AND source = 'View Definition' AND "deletedAt" IS NULL"#,
    )
    .bind(view_id)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert_eq!(view_up, Some(events_id));

    // Part B: Real local ClickHouse server (`OU_TEST_CLICKHOUSE_URL`) over real HTTP transport!
    let Some(ch_db_handle) = TestClickHouseDatabase::reserve()? else {
        return Ok(());
    };
    let srv = ch_db_handle.server();
    let ch_db = ch_db_handle.database().to_string();
    let mut cfg = ClickHouseConfig::new(&srv.base_url);
    cfg.database = "default".to_string();
    cfg.username = srv.username.clone();
    cfg.password = srv.password.clone();
    let ch_client = ClickHouseClient::new(cfg)?;
    ch_client
        .execute(&format!("CREATE DATABASE IF NOT EXISTS {ch_db}"))
        .await?;
    let setup_res: Result<(), Box<dyn std::error::Error>> = async {
        ch_client
            .execute(&format!(
                "CREATE TABLE {ch_db}.orders (id UInt64, status String) ENGINE = MergeTree() ORDER BY id"
            ))
            .await?;
        ch_client
            .execute(&format!(
                "INSERT INTO {ch_db}.orders VALUES (1, 'ok'), (2, 'ok'), (3, 'closed')"
            ))
            .await?;
        ch_client
            .execute(&format!(
                "CREATE VIEW {ch_db}.ok_orders AS SELECT id FROM {ch_db}.orders WHERE status = 'ok'"
            ))
            .await?;

        let mut parsed = url::Url::parse(&srv.base_url)?;
        let _ = parsed.set_username(&srv.username);
        let _ = parsed.set_password(Some(&srv.password));
        parsed.set_path(&format!("/{ch_db}"));
        let live_store = insert_store(
            &pool,
            project_id,
            "CH Real Local",
            "ClickHouse",
            Some(parsed.as_str()),
        )
        .await?;
        let allow_loopback = AllowlistEntry::parse("127.0.0.1/32")
            .ok_or("failed to parse loopback allowlist")?;
        let real_transport: Arc<dyn ConnectorTransport> = Arc::new(
            GuardedTransport::new(false, "OneUptime-Test").reaching(vec![allow_loopback]),
        );
        let live_ctx = CollectionContext {
            pool: &pool,
            service: &service,
            cache: &LocalCacheBackend::new(16),
            writer: &writer,
            watched_tables: &NoWatchedTableLimit,
            guard: &ThisMachine,
            encryption_secret: SECRET,
            previous_encryption_secret: None,
            transport: Some(real_transport),
            env: None,
        };
        let live_res = collect_store(&live_ctx, project_id, live_store)
            .await?
            .ok_or("real local ClickHouse store was not collected")?;
        assert_eq!(live_res.created, 2);

        let orders = asset_row(&pool, live_store, &format!("{ch_db}.orders")).await?;
        let orders_id: Uuid = orders.try_get("_id")?;
        assert_eq!(orders.try_get::<Option<i64>, _>("rowCount")?, Some(3));
        assert_eq!(orders.try_get::<Option<i32>, _>("columnCount")?, Some(2));
        let ok_view = asset_row(&pool, live_store, &format!("{ch_db}.ok_orders")).await?;
        let ok_view_id: Uuid = ok_view.try_get("_id")?;
        let live_up: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
               WHERE "downstreamDataAssetId" = $1 AND source = 'View Definition' AND "deletedAt" IS NULL"#,
        )
        .bind(ok_view_id)
        .fetch_optional(&pool)
        .await?
        .flatten();
        assert_eq!(live_up, Some(orders_id));

        // Run a real Row Count check against real local ClickHouse!
        let check_id =
            insert_check(&pool, project_id, live_store, orders_id, "Row Count", None).await?;
        collect_store(&live_ctx, project_id, live_store)
            .await?
            .ok_or("second real ClickHouse collection failed")?;
        let (status, val): (Option<String>, Option<String>) = sqlx::query_as(
            r#"SELECT "lastRunStatus", "lastValue"::text FROM "DataCheck" WHERE "_id" = $1"#,
        )
        .bind(check_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status.as_deref(), Some("Ran"));
        assert_eq!(val.as_deref(), Some("3"));
        Ok(())
    }
    .await;
    let _ = ch_client
        .execute(&format!("DROP DATABASE IF EXISTS {ch_db}"))
        .await;
    setup_res
}

#[tokio::test]
async fn databricks_store_collects_unity_catalog_lineage_and_polled_checks() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let conn = json!({
        "host": "adb-1234.azuredatabricks.net",
        "catalog": "main",
        "warehouseId": "wh123456abcdef",
        "clientId": "dbx-app",
        "clientSecret": "dbx-secret"
    })
    .to_string();
    let store_id = insert_store(
        &pool,
        project_id,
        "Databricks Main",
        "Databricks",
        Some(&conn),
    )
    .await?;

    let poll_calls = Arc::new(AtomicUsize::new(0));
    let poll_calls_mock = Arc::clone(&poll_calls);
    let mock: Arc<dyn ConnectorTransport> = FakeApi::new(move |req, _before| {
        if req.url.contains("/oidc/v1/token") {
            return Ok(answer(
                200,
                &json!({ "access_token": "dbx-tok", "expires_in": 3600 }),
            ));
        }
        if req.url.contains("/api/2.1/unity-catalog/catalogs/main") {
            return Ok(answer(200, &json!({ "name": "main" })));
        }
        if req.url.contains("/api/2.1/unity-catalog/schemas") {
            return Ok(answer(
                200,
                &json!({ "schemas": [{ "name": "silver" }, { "name": "information_schema" }] }),
            ));
        }
        if req.url.contains("/api/2.1/unity-catalog/tables") {
            let commit_ms = (Utc::now() - Duration::minutes(5)).timestamp_millis();
            return Ok(answer(
                200,
                &json!({
                    "tables": [
                        {
                            "schema_name": "silver",
                            "name": "orders",
                            "table_type": "MANAGED",
                            "properties": {
                                "spark.sql.statistics.numRows": "320",
                                "spark.sql.statistics.totalSize": "32768",
                                "delta.lastCommitTimestamp": commit_ms.to_string(),
                                "delta.lastUpdateVersion": "7"
                            },
                            "columns": [
                                { "name": "id", "type_text": "bigint", "nullable": false, "position": 0 }
                            ]
                        },
                        {
                            "schema_name": "silver",
                            "name": "orders_summary",
                            "table_type": "MANAGED",
                            "properties": {
                                "spark.sql.statistics.numRows": "10"
                            },
                            "columns": [
                                { "name": "total", "type_text": "bigint", "nullable": false, "position": 0 }
                            ]
                        },
                        {
                            "schema_name": "silver",
                            "name": "orders_view",
                            "table_type": "VIEW",
                            "view_dependencies": {
                                "dependencies": [{ "table": { "table_full_name": "main.silver.orders" } }]
                            },
                            "columns": [
                                { "name": "id", "type_text": "bigint", "nullable": true, "position": 0 }
                            ]
                        }
                    ]
                }),
            ));
        }
        if req.url.ends_with("/api/2.0/sql/statements/") {
            let body = json_of(req);
            let stmt = body["statement"].as_str().unwrap_or_default().to_string();
            if stmt.contains("system.access.table_lineage") {
                return Ok(answer(
                    200,
                    &json!({
                        "statement_id": "stmt-lin",
                        "status": { "state": "SUCCEEDED" },
                        "manifest": {
                            "schema": {
                                "columns": [
                                    { "name": "source_catalog" },
                                    { "name": "source_schema" },
                                    { "name": "source_table" },
                                    { "name": "target_catalog" },
                                    { "name": "target_schema" },
                                    { "name": "target_table" },
                                    { "name": "seconds_since_seen" },
                                    { "name": "seen_by" }
                                ]
                            }
                        },
                        "result": {
                            "data_array": [[
                                "main", "silver", "orders",
                                "main", "silver", "orders_summary",
                                "60", "spark-job"
                            ]]
                        }
                    }),
                ));
            }
            // Check statement returns PENDING first so polling path is exercised.
            return Ok(answer(
                200,
                &json!({
                    "statement_id": "stmt-check",
                    "status": { "state": "PENDING" }
                }),
            ));
        }
        if req.url.contains("/api/2.0/sql/statements/stmt-check") {
            poll_calls_mock.fetch_add(1, Ordering::SeqCst);
            return Ok(answer(
                200,
                &json!({
                    "statement_id": "stmt-check",
                    "status": { "state": "SUCCEEDED" },
                    "manifest": {
                        "schema": { "columns": [{ "name": "value" }] }
                    },
                    "result": { "data_array": [["320"]] }
                }),
            ));
        }
        Ok(answer(404, &json!({ "message": "not found" })))
    });

    let service = pg_service(&pool);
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
        transport: Some(mock),
        env: None,
    };

    let res = collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("Databricks store was not collected")?;
    assert_eq!(res.created, 3);

    let orders = asset_row(&pool, store_id, "silver.orders").await?;
    let orders_id: Uuid = orders.try_get("_id")?;
    let summary_id: Uuid = asset_row(&pool, store_id, "silver.orders_summary")
        .await?
        .try_get("_id")?;
    let view_id: Uuid = asset_row(&pool, store_id, "silver.orders_view")
        .await?
        .try_get("_id")?;
    assert_eq!(orders.try_get::<Option<i64>, _>("rowCount")?, Some(320));
    assert!(orders
        .try_get::<Option<chrono::DateTime<Utc>>, _>("lastReadAt")?
        .is_some());

    let view_up: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "downstreamDataAssetId" = $1 AND source = 'View Definition' AND "deletedAt" IS NULL"#,
    )
    .bind(view_id)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert_eq!(view_up, Some(orders_id));

    let hist_up: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "downstreamDataAssetId" = $1 AND source = 'Query History' AND "deletedAt" IS NULL"#,
    )
    .bind(summary_id)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert_eq!(hist_up, Some(orders_id));

    let check_id = insert_check(&pool, project_id, store_id, orders_id, "Row Count", None).await?;
    collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("second Databricks collection failed")?;
    assert_eq!(poll_calls.load(Ordering::SeqCst), 1);
    let (status, val): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "lastRunStatus", "lastValue"::text FROM "DataCheck" WHERE "_id" = $1"#,
    )
    .bind(check_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status.as_deref(), Some("Ran"));
    assert_eq!(val.as_deref(), Some("320"));
    Ok(())
}

#[tokio::test]
async fn athena_store_collects_glue_iceberg_tables_presto_view_lineage_and_checks() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let conn = json!({
        "region": "us-east-1",
        "database": "lakehouse",
        "outputLocation": "s3://acme-athena-results/out/",
        "accessKeyId": "AKIAIOSFODNN7EXAMPLE",
        "secretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
    })
    .to_string();
    let store_id = insert_store(
        &pool,
        project_id,
        "Athena Lake",
        "Amazon Athena",
        Some(&conn),
    )
    .await?;

    let presto_json = json!({
        "originalSql": "SELECT id FROM raw_orders",
        "schema": "lakehouse"
    })
    .to_string();
    let presto_view = format!("/* Presto View: {} */", BASE64.encode(presto_json));
    let exec_polls = Arc::new(AtomicUsize::new(0));
    let exec_polls_mock = Arc::clone(&exec_polls);
    let saw_client_token = Arc::new(AtomicUsize::new(0));
    let saw_token_mock = Arc::clone(&saw_client_token);

    let mock: Arc<dyn ConnectorTransport> = FakeApi::new(move |req, _before| {
        assert!(
            req.headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("authorization")
                    && v.starts_with("AWS4-HMAC-SHA256 ")),
            "Athena/Glue requests must be SigV4 signed"
        );
        let target = req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("x-amz-target"))
            .map(|(_, v)| v.as_str())
            .unwrap_or("");
        match target {
            "AWSGlue.GetDatabase" => {
                Ok(answer(200, &json!({ "Database": { "Name": "lakehouse" } })))
            }
            "AWSGlue.GetTables" => {
                let updated_secs = (Utc::now() - Duration::minutes(10)).timestamp();
                Ok(answer(
                    200,
                    &json!({
                        "TableList": [
                            {
                                "DatabaseName": "lakehouse",
                                "Name": "raw_orders",
                                "TableType": "EXTERNAL_TABLE",
                                "UpdateTime": updated_secs,
                                "Parameters": {
                                    "table_type": "ICEBERG",
                                    "numRows": "88",
                                    "totalSize": "12288"
                                },
                                "StorageDescriptor": {
                                    "Columns": [{ "Name": "id", "Type": "bigint" }]
                                }
                            },
                            {
                                "DatabaseName": "lakehouse",
                                "Name": "orders_view",
                                "TableType": "VIRTUAL_VIEW",
                                "ViewOriginalText": presto_view,
                                "StorageDescriptor": {
                                    "Columns": [{ "Name": "id", "Type": "bigint" }]
                                }
                            }
                        ]
                    }),
                ))
            }
            "AmazonAthena.StartQueryExecution" => {
                let body = json_of(req);
                if body["ClientRequestToken"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
                {
                    saw_token_mock.fetch_add(1, Ordering::SeqCst);
                }
                Ok(answer(200, &json!({ "QueryExecutionId": "qe-1" })))
            }
            "AmazonAthena.GetQueryExecution" => {
                let n = exec_polls_mock.fetch_add(1, Ordering::SeqCst);
                let state = if n == 0 { "RUNNING" } else { "SUCCEEDED" };
                Ok(answer(
                    200,
                    &json!({
                        "QueryExecution": {
                            "Status": { "State": state },
                            "Statistics": { "DataScannedInBytes": 1024 }
                        }
                    }),
                ))
            }
            "AmazonAthena.GetQueryResults" => Ok(answer(
                200,
                &json!({
                    "ResultSet": {
                        "ResultSetMetadata": {
                            "ColumnInfo": [{ "Name": "value", "Type": "bigint" }]
                        },
                        "Rows": [
                            { "Data": [{ "VarCharValue": "value" }] },
                            { "Data": [{ "VarCharValue": "88" }] }
                        ]
                    }
                }),
            )),
            other => Ok(answer(
                400,
                &json!({ "message": format!("unexpected {other}") }),
            )),
        }
    });

    let service = pg_service(&pool);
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
        transport: Some(mock),
        env: None,
    };

    let res = collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("Athena store was not collected")?;
    assert_eq!(res.created, 2);

    let raw = asset_row(&pool, store_id, "lakehouse.raw_orders").await?;
    let raw_id: Uuid = raw.try_get("_id")?;
    let view_id: Uuid = asset_row(&pool, store_id, "lakehouse.orders_view")
        .await?
        .try_get("_id")?;
    assert_eq!(raw.try_get::<Option<i64>, _>("rowCount")?, Some(88));
    assert!(raw
        .try_get::<Option<chrono::DateTime<Utc>>, _>("lastChangedAt")?
        .is_some());

    let view_up: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "downstreamDataAssetId" = $1 AND source = 'View Definition' AND "deletedAt" IS NULL"#,
    )
    .bind(view_id)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert_eq!(view_up, Some(raw_id));

    let check_id = insert_check(&pool, project_id, store_id, raw_id, "Row Count", None).await?;
    collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("second Athena collection failed")?;
    assert_eq!(saw_client_token.load(Ordering::SeqCst), 1);
    assert!(exec_polls.load(Ordering::SeqCst) >= 2);
    let (status, val): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "lastRunStatus", "lastValue"::text FROM "DataCheck" WHERE "_id" = $1"#,
    )
    .bind(check_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status.as_deref(), Some("Ran"));
    assert_eq!(val.as_deref(), Some("88"));
    Ok(())
}

#[tokio::test]
async fn dataverse_store_collects_persists_skipped_tables_and_forgets_unwatched_tables(
) -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let conn = json!({
        "environmentUrl": "https://contoso.crm.dynamics.com",
        "clientId": "11111111-2222-3333-4444-555555555555",
        "clientSecret": "dv-secret-value"
    })
    .to_string();
    let store_id = insert_store(
        &pool,
        project_id,
        "Contoso CRM",
        "Microsoft Dataverse",
        Some(&conn),
    )
    .await?;
    sqlx::query(r#"UPDATE "DataStore" SET "watchedTables" = '["account","contact"]'::jsonb WHERE "_id" = $1"#)
        .bind(store_id)
        .execute(&pool)
        .await?;

    // Previously watched non-core table `aiinsightcard` is still in Dataverse, no longer watched:
    // must be forgotten (soft-deleted, NOT isDropped).
    let unwatched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataAsset" (_id, version, "projectId", "dataStoreId", "assetKey",
                                    "schemaName", name, "assetKind", "isDropped")
           VALUES ($1, 1, $2, $3, 'dbo.aiinsightcard', 'dbo', 'aiinsightcard', 'Table', false)"#,
    )
    .bind(unwatched_id)
    .bind(project_id)
    .bind(store_id)
    .execute(&pool)
    .await?;

    let contact_count_calls = Arc::new(AtomicUsize::new(0));
    let contact_count_ref = Arc::clone(&contact_count_calls);

    let mock: Arc<dyn ConnectorTransport> = FakeApi::new(move |req, _before| {
        if req.url.ends_with("/api/data/v9.2/")
            && !req
                .headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        {
            let resp = with_header(
                answer(401, &json!({})),
                "www-authenticate",
                r#"Bearer authorization_uri="https://login.microsoftonline.com/22222222-3333-4444-5555-666666666666/oauth2/authorize""#,
            );
            return Ok(resp);
        }
        if req.url.contains("/oauth2/v2.0/token") {
            return Ok(answer(
                200,
                &json!({ "access_token": "dv-tok", "expires_in": 3600 }),
            ));
        }
        if req.url.contains("WhoAmI") {
            return Ok(answer(200, &json!({ "UserId": "u-1" })));
        }
        if req.url.contains("EntityDefinitions") && req.url.contains("$expand=Attributes") {
            return Ok(answer(
                200,
                &json!({
                    "value": [
                        {
                            "LogicalName": "account",
                            "Attributes": [
                                { "LogicalName": "accountid", "AttributeType": "Uniqueidentifier", "ColumnNumber": 1 },
                                { "LogicalName": "name", "AttributeType": "String", "ColumnNumber": 2 }
                            ]
                        },
                        {
                            "LogicalName": "contact",
                            "Attributes": [
                                { "LogicalName": "contactid", "AttributeType": "Uniqueidentifier", "ColumnNumber": 1 }
                            ]
                        }
                    ]
                }),
            ));
        }
        if req.url.contains("EntityDefinitions") {
            return Ok(answer(
                200,
                &json!({
                    "value": [
                        { "LogicalName": "account", "EntitySetName": "accounts", "IsCustomEntity": false },
                        { "LogicalName": "contact", "EntitySetName": "contacts", "IsCustomEntity": false },
                        { "LogicalName": "aiinsightcard", "EntitySetName": "aiinsightcards", "IsCustomEntity": false }
                    ]
                }),
            ));
        }
        if req.url.contains("RetrieveTotalRecordCount") {
            if req.url.contains("contact") {
                contact_count_ref.fetch_add(1, Ordering::SeqCst);
                return Ok(answer(
                    403,
                    &json!({ "error": { "code": "0x80040220", "message": "Principal user is missing prvReadContact for entity 'contact'." } }),
                ));
            }
            return Ok(answer(
                200,
                &json!({
                    "EntityRecordCountCollection": {
                        "Keys": ["account"],
                        "Values": [42]
                    }
                }),
            ));
        }
        if req.url.contains("/accounts?") {
            return Ok(answer(
                200,
                &json!({ "value": [{ "modifiedon": "2026-06-01T11:55:00Z" }] }),
            ));
        }
        if req.url.contains("/contacts?") {
            return Ok(answer(200, &json!({ "value": [] })));
        }
        Ok(answer(200, &json!({ "value": [] })))
    });

    let service = pg_service(&pool);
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
        transport: Some(mock),
        env: None,
    };

    let first = collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("Dataverse store was not collected")?;
    assert_eq!(first.created, 2);
    assert_eq!(first.forgotten, 1);

    let unwatched_asset = asset_row(&pool, store_id, "dbo.aiinsightcard").await?;
    assert!(unwatched_asset
        .try_get::<Option<chrono::DateTime<Utc>>, _>("deletedAt")?
        .is_some());
    assert!(!unwatched_asset.try_get::<bool, _>("isDropped")?);

    let account = asset_row(&pool, store_id, "dbo.account").await?;
    assert_eq!(account.try_get::<Option<i64>, _>("rowCount")?, Some(42));
    assert_eq!(
        account
            .try_get::<Option<String>, _>("entitySetName")?
            .as_deref(),
        Some("accounts")
    );
    assert_eq!(account.try_get::<Option<i32>, _>("columnCount")?, Some(2));

    let skipped: Option<Value> = sqlx::query_scalar(
        r#"SELECT "tableHealthSkippedTables" FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(store_id)
    .fetch_one(&pool)
    .await?;
    let skipped_json = skipped.ok_or("expected tableHealthSkippedTables to be persisted")?;
    let skipped_tables = skipped_json["tables"]
        .as_array()
        .ok_or("expected tables array in tableHealthSkippedTables")?;
    assert!(
        skipped_tables
            .iter()
            .any(|entry| entry["table"] == "contact" && entry["read"] == "RowCount"),
        "contact should be persisted under RowCount skipped tables: {skipped_json}"
    );

    // Second immediate run: `contact` is remembered as skipped and NOT requested again in RetrieveTotalRecordCount.
    let calls_before = contact_count_calls.load(Ordering::SeqCst);
    collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("second Dataverse collection failed")?;
    assert_eq!(contact_count_calls.load(Ordering::SeqCst), calls_before);
    Ok(())
}

#[tokio::test]
async fn cloud_buckets_watched_paths_collect_s3_gcs_azure_and_refuse_disabled_connection(
) -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let service = pg_service(&pool);
    let writer = RecordingWriter::default();

    // 1) AWS S3 Bucket
    let aws_conn = insert_cloud_connection(
        &pool,
        project_id,
        "aws",
        json!({}),
        json!({
            "accessKeyId": "AKIAIOSFODNN7EXAMPLE",
            "secretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
        }),
        true,
    )
    .await?;
    let s3_store = insert_store(&pool, project_id, "acme-lake", "AWS S3 Bucket", None).await?;
    sqlx::query(
        r#"UPDATE "DataStore"
           SET "cloudConnectionId" = $2, region = 'us-east-1', "watchedPaths" = 'exports/'
           WHERE "_id" = $1"#,
    )
    .bind(s3_store)
    .bind(aws_conn)
    .execute(&pool)
    .await?;

    // 2) Google Cloud Storage Bucket
    let gcp_pem = generate_test_rsa_pkcs8_pem()?;
    let gcp_sa = json!({
        "type": "service_account",
        "project_id": "acme-gcp",
        "client_email": "storage@acme-gcp.iam.gserviceaccount.com",
        "private_key": gcp_pem,
        "token_uri": "https://oauth2.googleapis.com/token"
    })
    .to_string();
    let gcp_conn = insert_cloud_connection(
        &pool,
        project_id,
        "gcp",
        json!({}),
        json!({ "serviceAccountJson": gcp_sa }),
        true,
    )
    .await?;
    let gcs_store = insert_store(
        &pool,
        project_id,
        "acme-gcs-bucket",
        "Google Cloud Storage Bucket",
        None,
    )
    .await?;
    sqlx::query(
        r#"UPDATE "DataStore" SET "cloudConnectionId" = $2, "watchedPaths" = 'raw/' WHERE "_id" = $1"#,
    )
    .bind(gcs_store)
    .bind(gcp_conn)
    .execute(&pool)
    .await?;

    // 3) Azure Storage Account
    let az_conn = insert_cloud_connection(
        &pool,
        project_id,
        "azure",
        json!({
            "tenantId": "contoso.onmicrosoft.com",
            "clientId": "11111111-2222-3333-4444-555555555555"
        }),
        json!({ "clientSecret": "az-secret" }),
        true,
    )
    .await?;
    let az_store =
        insert_store(&pool, project_id, "acmelake", "Azure Storage Account", None).await?;
    sqlx::query(
        r#"UPDATE "DataStore" SET "cloudConnectionId" = $2, "watchedPaths" = 'landing/daily/' WHERE "_id" = $1"#,
    )
    .bind(az_store)
    .bind(az_conn)
    .execute(&pool)
    .await?;

    // claim_and_queue_due_stores claims all 3 buckets!
    let claimed = claim_and_queue_due_stores(&pool, &|| false).await?;
    assert_eq!(claimed, 3);

    let s3_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult>
  <IsTruncated>false</IsTruncated>
  <Contents>
    <Key>exports/orders.parquet</Key>
    <LastModified>2026-06-01T11:50:00.000Z</LastModified>
    <ETag>"etag-1"</ETag>
    <Size>4096</Size>
    <StorageClass>STANDARD</StorageClass>
  </Contents>
  <Contents>
    <Key>exports/cold.parquet</Key>
    <LastModified>2026-06-01T11:59:00.000Z</LastModified>
    <ETag>"etag-2"</ETag>
    <Size>9999</Size>
    <StorageClass>GLACIER</StorageClass>
  </Contents>
</ListBucketResult>"#;
    let azure_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<EnumerationResults>
  <Blobs>
    <Blob>
      <Name>daily</Name>
      <Properties><ResourceType>directory</ResourceType><Content-Length>0</Content-Length></Properties>
    </Blob>
    <Blob>
      <Name>daily/part-0.csv</Name>
      <Properties>
        <Last-Modified>Mon, 01 Jun 2026 11:55:00 GMT</Last-Modified>
        <Content-Length>2048</Content-Length>
        <Etag>0x8D</Etag>
      </Properties>
    </Blob>
  </Blobs>
  <NextMarker />
</EnumerationResults>"#;

    let mock: Arc<dyn ConnectorTransport> = FakeApi::new(move |req, _before| {
        if req.url.contains("s3.us-east-1.amazonaws.com") {
            return Ok(HttpResponse::new(200, s3_xml, BTreeMap::new()));
        }
        if req.url.contains("oauth2.googleapis.com/token") {
            return Ok(answer(
                200,
                &json!({ "access_token": "gcs-tok", "expires_in": 3600 }),
            ));
        }
        if req
            .url
            .contains("storage.googleapis.com/storage/v1/b/acme-gcs-bucket/o")
        {
            return Ok(answer(
                200,
                &json!({
                    "items": [
                        {
                            "name": "raw/events.json",
                            "size": "1536",
                            "updated": "2026-06-01T11:45:00.000Z",
                            "etag": "gcs-etag-1"
                        }
                    ]
                }),
            ));
        }
        if req.url.contains("login.microsoftonline.com") {
            return Ok(answer(
                200,
                &json!({ "access_token": "az-tok", "expires_in": 3600 }),
            ));
        }
        if req.url.contains("acmelake.blob.core.windows.net/landing") {
            return Ok(HttpResponse::new(200, azure_xml, BTreeMap::new()));
        }
        Ok(answer(404, &json!({ "error": req.url })))
    });

    let ctx = CollectionContext {
        pool: &pool,
        service: &service,
        cache: &LocalCacheBackend::new(16),
        writer: &writer,
        watched_tables: &NoWatchedTableLimit,
        guard: &ThisMachine,
        encryption_secret: SECRET,
        previous_encryption_secret: None,
        transport: Some(mock),
        env: None,
    };

    // S3 bucket
    let s3_res = collect_store(&ctx, project_id, s3_store)
        .await?
        .ok_or("S3 bucket was not collected")?;
    assert_eq!(s3_res.created, 1);
    let s3_asset = asset_row(&pool, s3_store, "acme-lake.exports/").await?;
    assert_eq!(s3_asset.try_get::<String, _>("assetKind")?, "Storage Path");
    assert_eq!(s3_asset.try_get::<Option<i64>, _>("rowCount")?, Some(1));
    assert_eq!(
        s3_asset.try_get::<Option<i64>, _>("sizeInBytes")?,
        Some(4096)
    );

    // GCS bucket
    let gcs_res = collect_store(&ctx, project_id, gcs_store)
        .await?
        .ok_or("GCS bucket was not collected")?;
    assert_eq!(gcs_res.created, 1);
    let gcs_asset = asset_row(&pool, gcs_store, "acme-gcs-bucket.raw/").await?;
    assert_eq!(gcs_asset.try_get::<String, _>("assetKind")?, "Storage Path");
    assert_eq!(
        gcs_asset.try_get::<Option<i64>, _>("sizeInBytes")?,
        Some(1536)
    );

    // Azure Blob bucket
    let az_res = collect_store(&ctx, project_id, az_store)
        .await?
        .ok_or("Azure bucket was not collected")?;
    assert_eq!(az_res.created, 1);
    let az_asset = asset_row(&pool, az_store, "landing.daily/").await?;
    assert_eq!(az_asset.try_get::<String, _>("assetKind")?, "Storage Path");
    assert_eq!(
        az_asset.try_get::<Option<i64>, _>("sizeInBytes")?,
        Some(2048)
    );

    // Storage collections never write lineage rows and always write metric rows.
    let lineage_count: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "DataAssetLineage" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(lineage_count, 0);
    assert!(!writer.rows().is_empty());

    // Disabled CloudConnection refuses collection with the exact Node message.
    sqlx::query(r#"UPDATE "CloudConnection" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(aws_conn)
        .execute(&pool)
        .await?;
    assert!(collect_store(&ctx, project_id, s3_store).await?.is_none());
    let (status, msg): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "tableHealthStatus", "tableHealthMessage" FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(s3_store)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status.as_deref(), Some("Failed"));
    assert_eq!(
        msg.as_deref(),
        Some("This bucket's cloud connection is off or gone.")
    );
    Ok(())
}

#[tokio::test]
async fn redshift_store_collects_over_wire_protocol_with_view_lineage_and_checks() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let Some(rs_db) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    let rs_pool = rs_db.connect().await?;
    for stmt in [
        "CREATE SCHEMA analytics",
        "CREATE TABLE analytics.orders (id INT PRIMARY KEY, status TEXT)",
        "INSERT INTO analytics.orders VALUES (1, 'open'), (2, 'paid')",
        "CREATE VIEW analytics.open_orders AS SELECT id FROM analytics.orders WHERE status = 'open'",
        // Redshift system catalog views shadowed in `public` over real PG metadata.
        "CREATE VIEW public.svv_tables AS
           SELECT table_catalog::text, table_schema::text, table_name::text, table_type::text
           FROM information_schema.tables
           WHERE table_schema = 'analytics'",
        "CREATE TABLE public.svv_table_info (\"schema\" TEXT, \"table\" TEXT, estimated_visible_rows BIGINT, size BIGINT)",
        "INSERT INTO public.svv_table_info VALUES ('analytics', 'orders', 2, 1)",
        "CREATE VIEW public.svv_columns AS
           SELECT table_catalog::text, table_schema::text, table_name::text, column_name::text,
                  data_type::text, is_nullable::text, ordinal_position::int
           FROM information_schema.columns
           WHERE table_schema = 'analytics'",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(stmt))
            .execute(&rs_pool)
            .await?;
    }

    let project_id = Uuid::new_v4();
    project(&pool, project_id).await?;
    let redshift_url = rs_db.url().replacen("postgres://", "redshift://", 1);
    let store_id = insert_store(
        &pool,
        project_id,
        "Redshift Prod",
        "AWS Redshift Cluster",
        Some(&redshift_url),
    )
    .await?;

    let service = pg_service(&pool);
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
        env: None,
    };

    let res = collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("Redshift store was not collected")?;
    assert_eq!(res.created, 2);

    let orders = asset_row(&pool, store_id, "analytics.orders").await?;
    let orders_id: Uuid = orders.try_get("_id")?;
    assert_eq!(orders.try_get::<Option<i64>, _>("rowCount")?, Some(2));
    // 1 Redshift 1MB block = 1,048,576 bytes.
    assert_eq!(
        orders.try_get::<Option<i64>, _>("sizeInBytes")?,
        Some(1_048_576)
    );
    assert_eq!(orders.try_get::<Option<i32>, _>("columnCount")?, Some(2));

    let view_id: Uuid = asset_row(&pool, store_id, "analytics.open_orders")
        .await?
        .try_get("_id")?;
    let view_up: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "downstreamDataAssetId" = $1 AND source = 'View Definition' AND "deletedAt" IS NULL"#,
    )
    .bind(view_id)
    .fetch_optional(&pool)
    .await?
    .flatten();
    assert_eq!(view_up, Some(orders_id));

    let check_id = insert_check(&pool, project_id, store_id, orders_id, "Row Count", None).await?;
    collect_store(&ctx, project_id, store_id)
        .await?
        .ok_or("second Redshift collection failed")?;
    let (status, val): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "lastRunStatus", "lastValue"::text FROM "DataCheck" WHERE "_id" = $1"#,
    )
    .bind(check_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status.as_deref(), Some("Ran"));
    assert_eq!(val.as_deref(), Some("2"));
    Ok(())
}

#[tokio::test]
async fn sql_server_oracle_mongodb_and_dataverse_guards_and_targets_block_unsafe_hosts(
) -> TestResult {
    // Host extraction across all driver-socket engines.
    assert_eq!(
        database_connection_hosts(
            "sqlserver",
            "Server=sql.example.com,1433;Database=shop;User Id=u;Password=p;"
        ),
        Ok(vec!["sql.example.com".to_string()])
    );
    assert_eq!(
        database_connection_hosts(
            "oracle",
            r#"{"user":"u","password":"p","connectString":"(DESCRIPTION=(ADDRESS=(HOST=ora1.example.com)(PORT=1521))(ADDRESS=(HOST=ora2.example.com)(PORT=1521)))"}"#
        ),
        Ok(vec![
            "ora1.example.com".to_string(),
            "ora2.example.com".to_string()
        ])
    );
    assert_eq!(
        database_connection_hosts(
            "mongodb",
            "mongodb://u:p@m1.example.com:27017,m2.example.com:27018/shop"
        ),
        Ok(vec![
            "m1.example.com".to_string(),
            "m2.example.com".to_string()
        ])
    );
    assert_eq!(
        database_connection_hosts(
            "dataverse",
            r#"{"environmentUrl":"https://contoso.crm.dynamics.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"s"}"#
        ),
        Ok(vec!["contoso.crm.dynamics.com".to_string()])
    );

    // Local certificate file query params refused for MongoDB before dialing.
    for param in [
        "tlsCAFile=/etc/ca.pem",
        "tlsCertificateKeyFile=/etc/k.pem",
        "sslCA=/etc/ca.pem",
        "sslPEMKeyFile=/etc/k.pem",
    ] {
        let err = database_connection_hosts(
            "mongodb",
            &format!("mongodb://u:p@db.example.com/shop?{param}"),
        )
        .err()
        .unwrap_or_default();
        assert!(err.contains("name files on the machine"), "{param}: {err}");
    }

    // Egress guard refuses loopback addresses across SQL Server, Oracle, MongoDB, and Redshift.
    let guard = EgressDatabaseHostGuard {
        block_private_addresses: false,
    };
    for (engine, conn) in [
        ("sqlserver", "mssql://u:secret@127.0.0.1:1433/shop"),
        ("oracle", "oracle://u:secret@127.0.0.1:1521/ORCL"),
        ("mongodb", "mongodb://u:secret@127.0.0.1:27017/shop"),
        ("redshift", "redshift://u:secret@127.0.0.1:5439/dev"),
    ] {
        let refusal = database_connection_refusal(&guard, engine, conn)
            .await
            .unwrap_or_default();
        assert!(
            refusal.contains("loopback"),
            "{engine}: expected loopback refusal, got {refusal}"
        );
        assert!(!refusal.contains("secret"));
    }

    // read_connection_target covers all remaining engines without leaking credentials.
    let sqls = read_connection_target(
        "sqlserver",
        "Server=sql.example.com,1433;Database=shop;User Id=sa;Password=topsecret;",
    )
    .ok_or("sqlserver target")?;
    assert_eq!(sqls.database_name.as_deref(), Some("shop"));
    assert_eq!(sqls.host.as_deref(), Some("sql.example.com"));
    assert_eq!(sqls.port, Some(1433));

    let ora = read_connection_target(
        "oracle",
        "oracle://system:topsecret@ora.example.com:1521/ORCLPDB1",
    )
    .ok_or("oracle target")?;
    assert_eq!(ora.database_name.as_deref(), Some("ORCLPDB1"));
    assert_eq!(ora.host.as_deref(), Some("ora.example.com"));
    assert_eq!(ora.port, Some(1521));

    let mongo = read_connection_target(
        "mongodb",
        "mongodb://u:topsecret@mongo.example.com:27018/appdb",
    )
    .ok_or("mongo target")?;
    assert_eq!(mongo.database_name.as_deref(), Some("appdb"));
    assert_eq!(mongo.host.as_deref(), Some("mongo.example.com"));
    assert_eq!(mongo.port, Some(27018));

    let dv = read_connection_target(
        "dataverse",
        r#"{"environmentUrl":"https://contoso.crm.dynamics.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"topsecret"}"#,
    )
    .ok_or("dataverse target")?;
    assert_eq!(dv.database_name.as_deref(), Some("contoso"));
    assert_eq!(dv.host.as_deref(), Some("contoso.crm.dynamics.com"));
    assert_eq!(dv.port, Some(443));

    let ath = read_connection_target(
        "athena",
        r#"{"region":"eu-west-1","database":"analytics","outputLocation":"s3://b/p/","accessKeyId":"AKIA","secretAccessKey":"topsecret"}"#,
    )
    .ok_or("athena target")?;
    assert_eq!(ath.database_name.as_deref(), Some("analytics"));
    assert_eq!(ath.host.as_deref(), Some("athena.eu-west-1.amazonaws.com"));
    assert_eq!(ath.port, Some(443));

    Ok(())
}
