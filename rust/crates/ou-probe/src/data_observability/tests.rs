use super::sql_server::*;
use super::*;
use crate::test_support::serve;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use parking_lot::Mutex;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const STORE_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const CHECK_ID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

#[test]
fn validates_probe_connection_variables_with_node_rules() {
    assert!(is_valid_probe_connection_variable("ORDERS_DB_URL"));
    assert!(is_valid_probe_connection_variable("_PRIVATE_PG_1"));
    assert!(is_valid_probe_connection_variable(&"A".repeat(64)));
    assert!(!is_valid_probe_connection_variable(&"A".repeat(65)));
    assert!(!is_valid_probe_connection_variable(""));
    assert!(!is_valid_probe_connection_variable("lower_case"));
    assert!(!is_valid_probe_connection_variable("1_STARTS_WITH_DIGIT"));
    assert!(!is_valid_probe_connection_variable("PROBE_KEY"));
    assert!(!is_valid_probe_connection_variable("PROBE_ID"));
    assert!(!is_valid_probe_connection_variable("REGISTER_PROBE_KEY"));
    assert!(!is_valid_probe_connection_variable("ONEUPTIME_SECRET"));
    assert!(!is_valid_probe_connection_variable("ONEUPTIME_URL"));
    assert!(!is_valid_probe_connection_variable("HTTP_PROXY"));
    assert!(!is_valid_probe_connection_variable("HTTPS_PROXY"));
    assert!(!is_valid_probe_connection_variable("NODE_EXTRA_CA_CERTS"));
}

#[test]
fn extracts_and_scrubs_all_connection_secrets() {
    let url_conn = "postgres://reader:hunter2%21secret@db.internal:5432/orders";
    let secrets = connection_secrets(url_conn);
    let scrubbed = sanitize_error_message(
        "could not connect to postgres://reader:hunter2%21secret@db.internal:5432/orders (password hunter2!secret failed)\nsecond line",
        &secrets,
    );
    assert!(!scrubbed.contains("hunter2"));
    assert!(!scrubbed.contains("secret"));
    assert!(!scrubbed.contains('\n'));
    assert!(scrubbed.contains("****"));

    let ado_conn = "Server=sql.internal,1433;Database=sales;User Id=ro;Password='SuperSecretValue99';Encrypt=true";
    let ado_secrets = connection_secrets(ado_conn);
    let ado_scrubbed = sanitize_error_message(
        "Login failed for SuperSecretValue99 on sql.internal",
        &ado_secrets,
    );
    assert!(!ado_scrubbed.contains("SuperSecretValue99"));
    assert!(ado_scrubbed.contains("****"));

    let json_conn = r#"{"host":"ch.internal","port":8443,"user":"ro","password":"chPassword123!"}"#;
    let json_secrets = connection_secrets(json_conn);
    let json_scrubbed = sanitize_error_message("auth failed: chPassword123!", &json_secrets);
    assert!(!json_scrubbed.contains("chPassword123!"));
}

#[test]
fn reads_connection_target_without_credentials() {
    let pg = read_connection_target(
        "postgresql",
        "postgres://reader:supersecret@db.internal:5432/orders?sslmode=require",
    );
    assert_eq!(
        pg,
        Some(TableHealthTarget {
            database_name: Some("orders".to_string()),
            host: Some("db.internal".to_string()),
            port: Some(5432),
        })
    );

    let libpq = read_connection_target(
        "postgresql",
        "host=pg.internal port=5433 dbname='analytics' user=ro password=secret",
    );
    assert_eq!(
        libpq,
        Some(TableHealthTarget {
            database_name: Some("analytics".to_string()),
            host: Some("pg.internal".to_string()),
            port: Some(5433),
        })
    );

    let sqls = read_connection_target(
        "sqlserver",
        "Server=mssql.internal\\SQLEXPRESS,1434;Database=erp;User Id=ro;Password=pw",
    );
    assert_eq!(
        sqls,
        Some(TableHealthTarget {
            database_name: Some("erp".to_string()),
            host: Some("mssql.internal".to_string()),
            port: Some(1434),
        })
    );

    let ch = read_connection_target(
        "clickhouse",
        "clickhouse://reader:pw@ch.internal:8443/events",
    );
    assert_eq!(
        ch,
        Some(TableHealthTarget {
            database_name: Some("events".to_string()),
            host: Some("ch.internal".to_string()),
            port: Some(8443),
        })
    );
}

#[test]
fn parses_clickhouse_connections_and_rejects_native_ports() -> TestResult {
    let url_ch = read_clickhouse_connection("clickhouse://ro:pw@ch.internal:8443/analytics")?;
    assert!(url_ch.secure);
    assert_eq!(url_ch.host, "ch.internal");
    assert_eq!(url_ch.port, 8443);
    assert_eq!(url_ch.user, "ro");
    assert_eq!(url_ch.password, "pw");
    assert_eq!(url_ch.database.as_deref(), Some("analytics"));

    let json_ch = read_clickhouse_connection(
        r#"{"host":"http://ch.internal:8123","user":"reader","password":"p","database":"logs"}"#,
    )?;
    assert!(!json_ch.secure);
    assert_eq!(json_ch.port, 8123);
    assert_eq!(json_ch.user, "reader");
    assert_eq!(json_ch.database.as_deref(), Some("logs"));

    let err = read_clickhouse_connection("clickhouse://ro:pw@ch.internal:9000/default")
        .err()
        .ok_or("expected native port rejection")?;
    assert!(err.contains("native protocol"));
    Ok(())
}

#[test]
fn parses_sql_server_url_jdbc_and_ado_and_rewrites_params() -> TestResult {
    let from_url = parse_sql_server_connection_string(
        "mssql://reader:p%40ss@sql.internal:1433/orders?encrypt=true&trustServerCertificate=true",
    )?;
    assert_eq!(from_url.server, "sql.internal");
    assert_eq!(from_url.port, 1433);
    assert_eq!(from_url.user.as_deref(), Some("reader"));
    assert_eq!(from_url.password.as_deref(), Some("p@ss"));
    assert_eq!(from_url.database.as_deref(), Some("orders"));
    assert!(from_url.encrypt);
    assert!(from_url.trust_server_certificate);

    let from_jdbc = parse_sql_server_connection_string(
        "jdbc:sqlserver://sql2.internal:1435;databaseName=crm;user=ro;password=pw;encrypt=false",
    )?;
    assert_eq!(from_jdbc.server, "sql2.internal");
    assert_eq!(from_jdbc.port, 1435);
    assert_eq!(from_jdbc.database.as_deref(), Some("crm"));
    assert!(!from_jdbc.encrypt);

    let from_ado = parse_sql_server_connection_string(
        "Server=tcp:sql3.internal,1440;Initial Catalog=billing;UID=ro;PWD=pw;TrustServerCertificate=yes",
    )?;
    assert_eq!(from_ado.server, "sql3.internal");
    assert_eq!(from_ado.port, 1440);
    assert_eq!(from_ado.database.as_deref(), Some("billing"));
    assert!(from_ado.trust_server_certificate);

    // Parameter rewrite leaves single-quoted literals untouched.
    let rewritten = rewrite_mssql_params_to_tiberius(
        "SELECT COUNT(*) AS value FROM [dbo].[t] WHERE status NOT IN (@p0, @p1) AND note <> '@p0'",
        2,
    );
    assert_eq!(
        rewritten,
        "SELECT COUNT(*) AS value FROM [dbo].[t] WHERE status NOT IN (@P1, @P2) AND note <> '@p0'"
    );
    Ok(())
}

#[test]
fn reads_work_item_strictly_and_bounds_limits() -> TestResult {
    let raw = json!({
        "dataStoreId": STORE_ID,
        "engine": "postgresql",
        "probeConnectionVariable": "ORDERS_DB_URL",
        "maxTables": 99_999,
        "maxColumns": 500,
        "exclusions": ["audit", "tmp"],
        "waitWhenBusy": true,
        "queryHistoryLookbackInSeconds": 99_999_999,
        "checks": [{
            "checkId": CHECK_ID,
            "type": "Row Count",
            "isSegmented": false,
            "sql": "SELECT COUNT(*) AS value FROM \"public\".\"orders\"",
            "params": [],
            "sample": {
                "sql": "SELECT id, email FROM \"public\".\"orders\" LIMIT 5",
                "params": [],
                "maskedColumns": { "Tax_Id": "us-ssn" }
            }
        }],
        "freshnessReads": [{
            "tableKey": "public.orders",
            "sql": "SELECT MAX(\"updated_at\") AS value FROM \"public\".\"orders\"",
            "params": []
        }]
    });
    let work = read_probe_collect_work(&raw).ok_or("work should parse")?;
    assert_eq!(work.max_tables, MAX_TABLES_PER_COLLECTION);
    assert_eq!(work.max_columns, 500);
    assert_eq!(work.exclusions, vec!["audit", "tmp"]);
    assert!(work.wait_when_busy);
    assert_eq!(
        work.query_history_lookback_in_seconds,
        MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS
    );
    assert_eq!(work.checks.len(), 1);
    assert_eq!(
        work.checks[0]
            .sample
            .as_ref()
            .and_then(|s| s.masked_columns.get("tax_id"))
            .map(String::as_str),
        Some("us-ssn")
    );
    assert_eq!(work.freshness_reads.len(), 1);

    // Derives engine from `kind` when `engine` is omitted (Rust `ou-ingest` shape).
    let from_kind = read_probe_collect_work(&json!({
        "dataStoreId": STORE_ID,
        "kind": "PostgreSQL",
        "probeConnectionVariable": "ORDERS_DB_URL",
    }))
    .ok_or("kind-based work should parse")?;
    assert_eq!(from_kind.engine.as_deref(), Some("postgresql"));
    Ok(())
}

#[tokio::test]
async fn reports_exact_errors_for_missing_and_reserved_variables() -> TestResult {
    let cas = TrustedCas::default();

    let missing = collect_store(
        &json!({
            "dataStoreId": STORE_ID,
            "engine": "postgresql",
            "probeConnectionVariable": "ORDERS_DB_URL",
        }),
        &|_| None,
        &cas,
    )
    .await
    .ok_or("expected report")?;
    assert!(missing.snapshot.is_none());
    assert_eq!(
        missing.error.as_deref(),
        Some("The probe has no environment variable ORDERS_DB_URL.")
    );

    let reserved = collect_store(
        &json!({
            "dataStoreId": STORE_ID,
            "engine": "postgresql",
            "probeConnectionVariable": "PROBE_KEY",
        }),
        &|k| (k == "PROBE_KEY").then(|| "secret-probe-key".to_string()),
        &cas,
    )
    .await
    .ok_or("expected report")?;
    assert!(reserved.snapshot.is_none());
    let err = reserved.error.as_deref().unwrap_or_default();
    assert!(err.contains("does not read the environment variable \"PROBE_KEY\""));
    assert!(!err.contains("secret-probe-key"));

    // Connection failure error never leaks password.
    let conn_err = collect_store(
        &json!({
            "dataStoreId": STORE_ID,
            "engine": "postgresql",
            "probeConnectionVariable": "BAD_PG_URL",
        }),
        &|k| {
            (k == "BAD_PG_URL")
                .then(|| "postgres://reader:hunter2supersecret@127.0.0.1:1/nope".to_string())
        },
        &cas,
    )
    .await
    .ok_or("expected report")?;
    assert!(conn_err.snapshot.is_none());
    let msg = conn_err.error.as_deref().unwrap_or_default();
    assert!(!msg.is_empty());
    assert!(!msg.contains("hunter2supersecret"));
    Ok(())
}

#[tokio::test]
async fn clickhouse_http_collector_handles_readonly_fallback_and_assembles_snapshot() -> TestResult
{
    #[derive(Clone, Default)]
    struct MockCh {
        seen_queries: Arc<Mutex<Vec<(String, String)>>>,
        rejected_readonly2: Arc<Mutex<bool>>,
    }
    let state = MockCh::default();
    let app = Router::new()
        .route(
            "/",
            post(
                |State(s): State<MockCh>,
                 headers: HeaderMap,
                 axum::extract::RawQuery(raw_q): axum::extract::RawQuery,
                 body: String| async move {
                    assert!(headers.contains_key(axum::http::header::AUTHORIZATION));
                    let query_str = raw_q.unwrap_or_default();
                    s.seen_queries
                        .lock()
                        .push((query_str.clone(), body.clone()));

                    // First request triggers readonly=1 fallback like a locked-down profile.
                    if query_str.contains("readonly=2") {
                        *s.rejected_readonly2.lock() = true;
                        return (
                            StatusCode::FORBIDDEN,
                            "Code: 164. DB::Exception: Cannot modify 'readonly' setting in readonly mode (READONLY)",
                        )
                            .into_response();
                    }

                    if body.contains("SELECT 1 AS reachable") {
                        return Json(json!({ "data": [{ "reachable": 1 }] })).into_response();
                    }
                    if body.contains("FROM system.tables AS t") {
                        return Json(json!({
                            "data": [{
                                "table_schema": "analytics",
                                "table_name": "events",
                                "engine": "MergeTree",
                                "total_rows": "42",
                                "total_bytes": "1024",
                                "parts_table": "events",
                                "write_count": "7"
                            }]
                        }))
                        .into_response();
                    }
                    if body.contains("FROM system.part_log") {
                        return Json(json!({
                            "data": [{
                                "table_schema": "analytics",
                                "table_name": "events",
                                "seconds_since_change": 15
                            }]
                        }))
                        .into_response();
                    }
                    if body.contains("FROM system.columns") {
                        return Json(json!({
                            "data": [
                                {
                                    "table_schema": "analytics",
                                    "table_name": "events",
                                    "column_name": "id",
                                    "data_type": "UInt64",
                                    "ordinal_position": 1,
                                    "is_nullable": "NO"
                                },
                                {
                                    "table_schema": "analytics",
                                    "table_name": "events",
                                    "column_name": "payload",
                                    "data_type": "Nullable(String)",
                                    "ordinal_position": 2,
                                    "is_nullable": "YES"
                                }
                            ]
                        }))
                        .into_response();
                    }
                    if body.contains("dependencies_table") {
                        return Json(json!({ "data": [] })).into_response();
                    }
                    if body.contains("COUNT(*) AS value") {
                        return Json(json!({ "data": [{ "value": 42 }] })).into_response();
                    }
                    Json(json!({ "data": [] })).into_response()
                },
            ),
        )
        .with_state(state.clone());

    let addr = serve(app).await?;
    let conn_url = format!("http://reader:chSecret999@{addr}/analytics");
    let report = collect_store(
        &json!({
            "dataStoreId": STORE_ID,
            "engine": "clickhouse",
            "probeConnectionVariable": "CH_URL",
            "checks": [{
                "checkId": CHECK_ID,
                "type": "Row Count",
                "isSegmented": false,
                "sql": "SELECT COUNT(*) AS value FROM `analytics`.`events`",
                "params": []
            }]
        }),
        &|k| (k == "CH_URL").then(|| conn_url.clone()),
        &TrustedCas::default(),
    )
    .await
    .ok_or("expected report")?;

    assert!(*state.rejected_readonly2.lock());
    assert!(
        report.error.is_none(),
        "unexpected error: {:?}",
        report.error
    );
    let snap = report.snapshot.as_ref().ok_or("expected snapshot")?;
    assert_eq!(snap.engine, "clickhouse");
    assert!(snap.is_complete);
    assert_eq!(snap.tables.len(), 1);
    let tbl = &snap.tables[0];
    assert_eq!(tbl.schema, "analytics");
    assert_eq!(tbl.name, "events");
    assert_eq!(tbl.kind, "Table");
    assert_eq!(tbl.estimated_rows, Some(42));
    assert_eq!(tbl.size_in_bytes, Some(1024));
    assert_eq!(tbl.write_count, Some(7));
    assert_eq!(tbl.seconds_since_change, Some(15));
    let cols = tbl.columns.as_ref().ok_or("expected columns")?;
    assert_eq!(cols.len(), 2);
    assert_eq!(cols[0].name, "id");
    assert!(!cols[0].is_nullable);
    assert_eq!(cols[1].name, "payload");
    assert!(cols[1].is_nullable);
    let checks = snap.check_results.as_ref().ok_or("expected checkResults")?;
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].values[0].value, 42.0);
    // Never leak the connection string or password in the report JSON.
    let serialized = serde_json::to_string(&report)?;
    assert!(!serialized.contains("chSecret999"));
    Ok(())
}

#[tokio::test]
async fn collects_real_postgres_catalog_views_checks_failing_rows_and_freshness() -> TestResult {
    let Some(pg_url) = std::env::var("OU_TEST_PG_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
    else {
        if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
            return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into());
        }
        return Ok(());
    };

    let schema_name = format!("ou_probe_do_{}", Uuid::new_v4().simple());
    let mut admin = PgConnection::connect(&pg_url).await?;
    admin
        .execute(sqlx::raw_sql(AssertSqlSafe(format!(
            "CREATE SCHEMA \"{schema_name}\";
             CREATE TABLE \"{schema_name}\".\"orders\" (
                 id integer NOT NULL,
                 customer_email text,
                 amount numeric(10, 2) NOT NULL,
                 updated_at timestamptz NOT NULL
             );
             CREATE TABLE \"{schema_name}\".\"excluded_audit\" (id integer NOT NULL);
             INSERT INTO \"{schema_name}\".\"orders\" VALUES
                 (1, 'alice@example.com', 19.99, NOW() - INTERVAL '120 seconds'),
                 (2, 'bob@example.com', -5.00, NOW() - INTERVAL '30 seconds');
             CREATE VIEW \"{schema_name}\".\"recent_orders\" AS
                 SELECT id, amount FROM \"{schema_name}\".\"orders\";"
        ))))
        .await?;
    // Run ANALYZE in its own committed transaction so pg_class.reltuples & pg_stat_user_tables reflect the inserted rows.
    admin
        .execute(sqlx::raw_sql(AssertSqlSafe(format!(
            "ANALYZE \"{schema_name}\".\"orders\""
        ))))
        .await?;

    let work = json!({
        "dataStoreId": STORE_ID,
        "engine": "postgresql",
        "probeConnectionVariable": "LIVE_PG_DO_URL",
        "maxTables": 5000,
        "maxColumns": 200000,
        "exclusions": [format!("{schema_name}.excluded_audit")],
        "queryHistoryLookbackInSeconds": 3600,
        "checks": [{
            "checkId": CHECK_ID,
            "type": "Custom SQL",
            "isSegmented": false,
            "sql": format!("SELECT COUNT(*) AS value FROM \"{schema_name}\".\"orders\" WHERE amount < 0"),
            "params": [],
            "sample": {
                "sql": format!("SELECT id, customer_email, amount FROM \"{schema_name}\".\"orders\" WHERE amount < 0"),
                "params": [],
                "maskedColumns": {}
            }
        }],
        "freshnessReads": [{
            "tableKey": format!("{schema_name}.orders"),
            "sql": format!("SELECT MAX(\"updated_at\") AS value FROM \"{schema_name}\".\"orders\""),
            "params": []
        }]
    });

    let report_opt = collect_store(
        &work,
        &|k| (k == "LIVE_PG_DO_URL").then(|| pg_url.clone()),
        &TrustedCas::default(),
    )
    .await;

    // Always drop the test schema before asserting.
    let _ = admin
        .execute(sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS \"{schema_name}\" CASCADE"
        ))))
        .await;
    let _ = admin.close().await;

    let report = report_opt.ok_or("expected report")?;
    assert!(
        report.error.is_none(),
        "unexpected error: {:?}",
        report.error
    );
    let snap = report.snapshot.as_ref().ok_or("expected snapshot")?;
    assert_eq!(snap.engine, "postgresql");
    assert!(snap.is_complete);
    assert!(snap.target.is_some());

    // Excluded table must not be present.
    assert!(!snap
        .tables
        .iter()
        .any(|t| t.schema == schema_name && t.name == "excluded_audit"));

    // `orders` table must have exact columns, row count, size, and freshness age from data.
    let orders = snap
        .tables
        .iter()
        .find(|t| t.schema == schema_name && t.name == "orders")
        .ok_or("orders table missing from snapshot")?;
    assert_eq!(orders.kind, "Table");
    assert_eq!(orders.estimated_rows, Some(2));
    assert!(orders.size_in_bytes.unwrap_or(0) > 0);
    assert_eq!(orders.is_change_time_from_data, Some(true));
    let age = orders
        .seconds_since_change
        .ok_or("freshness seconds_since_change missing")?;
    assert!(age <= 60, "expected freshness age <= 60s, got {age}");
    let cols = orders.columns.as_ref().ok_or("orders columns missing")?;
    let col_names: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        col_names,
        vec!["id", "customer_email", "amount", "updated_at"]
    );
    assert!(!cols[0].is_nullable);
    assert!(cols[1].is_nullable);

    // `recent_orders` view must be present along with its view lineage edge.
    let view = snap
        .tables
        .iter()
        .find(|t| t.schema == schema_name && t.name == "recent_orders")
        .ok_or("recent_orders view missing from snapshot")?;
    assert_eq!(view.kind, "View");
    let lineage = snap.lineage.as_ref().ok_or("expected view lineage")?;
    assert!(
        lineage.iter().any(|e| {
            e.source == VIEW_DEFINITION_SOURCE
                && e.upstream_schema == schema_name
                && e.upstream_table == "orders"
                && e.downstream_schema == schema_name
                && e.downstream_table == "recent_orders"
        }),
        "expected view lineage edge orders -> recent_orders in {lineage:?}"
    );

    // Check result must report 1 failing row AND mask `customer_email`.
    let check_results = snap.check_results.as_ref().ok_or("expected checkResults")?;
    assert_eq!(check_results.len(), 1);
    assert_eq!(check_results[0].error, None);
    assert_eq!(check_results[0].values.len(), 1);
    assert_eq!(check_results[0].values[0].value, 1.0);
    let failing_rows = check_results[0]
        .failing_rows
        .as_ref()
        .ok_or("expected failingRows")?;
    assert_eq!(failing_rows.len(), 1);
    let masked_email = failing_rows[0]
        .get("customer_email")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert_ne!(masked_email, "bob@example.com");
    assert!(!masked_email.is_empty());

    // Report JSON must never contain the raw connection URL.
    let serialized = serde_json::to_string(&report)?;
    assert!(!serialized.contains(&pg_url));
    assert!(!serialized.contains("bob@example.com"));
    Ok(())
}

#[tokio::test]
async fn collects_real_clickhouse_catalog_end_to_end() -> TestResult {
    let Some(ch_url) = std::env::var("OU_TEST_CLICKHOUSE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
    else {
        if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
            return Err(
                "OU_TEST_CLICKHOUSE_URL is required when OU_TEST_REQUIRE_SERVICES=1".into(),
            );
        }
        return Ok(());
    };

    let db_name = format!("ou_probe_do_{}", Uuid::new_v4().simple());
    let http = Client::new();
    let ch_conn = read_clickhouse_connection(&ch_url)?;
    let auth = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD
            .encode(format!("{}:{}", ch_conn.user, ch_conn.password))
    );
    let base_url = format!("http://{}:{}/", ch_conn.host, ch_conn.port);
    for ddl in [
        format!("CREATE DATABASE IF NOT EXISTS {db_name}"),
        format!(
            "CREATE TABLE {db_name}.metrics_sample (id UInt64, label Nullable(String)) ENGINE = MergeTree ORDER BY id"
        ),
        format!("INSERT INTO {db_name}.metrics_sample VALUES (1, 'a'), (2, NULL)"),
    ] {
        let resp = http
            .post(&base_url)
            .header(reqwest::header::AUTHORIZATION, &auth)
            .body(ddl)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(format!("ClickHouse DDL failed: {}", resp.text().await?).into());
        }
    }

    let target_url = format!(
        "http://{}:{}@{}:{}/{db_name}",
        ch_conn.user, ch_conn.password, ch_conn.host, ch_conn.port
    );
    let report_opt = collect_store(
        &json!({
            "dataStoreId": STORE_ID,
            "engine": "clickhouse",
            "probeConnectionVariable": "LIVE_CH_DO_URL",
            "checks": [{
                "checkId": CHECK_ID,
                "type": "Row Count",
                "isSegmented": false,
                "sql": format!("SELECT count() AS value FROM `{db_name}`.`metrics_sample`"),
                "params": []
            }]
        }),
        &|k| (k == "LIVE_CH_DO_URL").then(|| target_url.clone()),
        &TrustedCas::default(),
    )
    .await;

    let _ = http
        .post(&base_url)
        .header(reqwest::header::AUTHORIZATION, &auth)
        .body(format!("DROP DATABASE IF EXISTS {db_name}"))
        .send()
        .await;

    let report = report_opt.ok_or("expected report")?;
    assert!(
        report.error.is_none(),
        "unexpected error: {:?}",
        report.error
    );
    let snap = report.snapshot.as_ref().ok_or("expected snapshot")?;
    assert_eq!(snap.engine, "clickhouse");
    let tbl = snap
        .tables
        .iter()
        .find(|t| t.schema == db_name && t.name == "metrics_sample")
        .ok_or("metrics_sample table missing")?;
    assert_eq!(tbl.kind, "Table");
    assert_eq!(tbl.estimated_rows, Some(2));
    let cols = tbl.columns.as_ref().ok_or("expected columns")?;
    assert_eq!(cols.len(), 2);
    assert_eq!(cols[0].name, "id");
    assert!(!cols[0].is_nullable);
    assert_eq!(cols[1].name, "label");
    assert!(cols[1].is_nullable);
    let checks = snap.check_results.as_ref().ok_or("expected checkResults")?;
    assert_eq!(checks[0].values[0].value, 2.0);
    let serialized = serde_json::to_string(&report)?;
    if ch_conn.password.len() >= 3 {
        assert!(!serialized.contains(&ch_conn.password));
    }
    Ok(())
}
