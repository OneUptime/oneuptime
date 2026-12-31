use super::egress::{AllowedHosts, GuardedHttpClient};
use super::*;
use crate::test_support::{serve, TestCa};
use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use base64::Engine as _;
use http::Method as HttpMethod;
use ou_data_source_reader::engines::mongodb::{read_mongo_cell, read_mongo_check_statement};
use ou_data_source_reader::engines::redshift::{
    read_redshift_kind, read_redshift_size, RedshiftCatalog,
};
use ou_database_agent::check_types::asset_kind;
use ou_http_kit::{Hosts as _, SsrfPolicy};
use ou_security_connectors::transport::{HttpRequest, HttpResponse, TransportError};
use ou_testkit::{or_skip, CancelledOrders, Deliveries, TestMySqlDatabase, TestPgDatabase};
use parking_lot::Mutex;
use rustls::crypto::aws_lc_rs as rustls_aws_lc_rs;
use rustls::ServerConfig;
use rustls_pki_types::CertificateDer;
use sqlx::postgres::PgConnectOptions;
use sqlx::{AssertSqlSafe, ConnectOptions as _, Connection as _, Executor as _, PgConnection};
use std::net::IpAddr;
use std::str::FromStr as _;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const STORE_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const CHECK_ID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

#[derive(Debug)]
struct LocalRewriteTransport {
    client: GuardedHttpClient,
    default_base: String,
    token_url: Option<String>,
    glue_url: Option<String>,
    athena_url: Option<String>,
}

#[async_trait]
impl ConnectorTransport for LocalRewriteTransport {
    async fn send(&self, mut request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let parsed = Url::parse(&request.url).map_err(|e| TransportError::new(e.to_string()))?;
        let host = parsed.host_str().unwrap_or_default();
        if host == "oauth2.googleapis.com" {
            if let Some(ref token_url) = self.token_url {
                request.url = token_url.clone();
                return <GuardedHttpClient as ConnectorTransport>::send(&self.client, request)
                    .await;
            }
        }
        if host.starts_with("glue.") {
            if let Some(ref glue_url) = self.glue_url {
                request.url = glue_url.clone();
                return <GuardedHttpClient as ConnectorTransport>::send(&self.client, request)
                    .await;
            }
        }
        if host.starts_with("athena.") {
            if let Some(ref athena_url) = self.athena_url {
                request.url = athena_url.clone();
                return <GuardedHttpClient as ConnectorTransport>::send(&self.client, request)
                    .await;
            }
        }
        let base = self.default_base.trim_end_matches('/');
        let mut rewritten = format!("{base}{}", parsed.path());
        if let Some(q) = parsed.query() {
            rewritten.push('?');
            rewritten.push_str(q);
        }
        request.url = rewritten;
        <GuardedHttpClient as ConnectorTransport>::send(&self.client, request).await
    }
}

async fn collect_snowflake_with_base_url(
    connection_string: &str,
    base_url: &str,
    work: &DataObservabilityProbeStoreWork,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let ctx = CollectCtx {
        connection_string,
        work,
        secrets: &secrets,
        trusted_cas,
        policy,
    };
    let transport = Arc::new(LocalRewriteTransport {
        client: GuardedHttpClient::new(trusted_cas, policy, SHARED_ENGINE_HTTP_TIMEOUT),
        default_base: base_url.to_string(),
        token_url: None,
        glue_url: None,
        athena_url: None,
    });
    collect_via_shared_engine_with_transport("snowflake", &ctx, transport).await
}

async fn collect_bigquery_with_endpoints(
    connection_string: &str,
    api_base: &str,
    token_url: &str,
    work: &DataObservabilityProbeStoreWork,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let ctx = CollectCtx {
        connection_string,
        work,
        secrets: &secrets,
        trusted_cas,
        policy,
    };
    let transport = Arc::new(LocalRewriteTransport {
        client: GuardedHttpClient::new(trusted_cas, policy, SHARED_ENGINE_HTTP_TIMEOUT),
        default_base: api_base.to_string(),
        token_url: Some(token_url.to_string()),
        glue_url: None,
        athena_url: None,
    });
    collect_via_shared_engine_with_transport("bigquery", &ctx, transport).await
}

async fn collect_databricks_with_base_url(
    connection_string: &str,
    base_url: &str,
    work: &DataObservabilityProbeStoreWork,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let ctx = CollectCtx {
        connection_string,
        work,
        secrets: &secrets,
        trusted_cas,
        policy,
    };
    let transport = Arc::new(LocalRewriteTransport {
        client: GuardedHttpClient::new(trusted_cas, policy, SHARED_ENGINE_HTTP_TIMEOUT),
        default_base: base_url.to_string(),
        token_url: None,
        glue_url: None,
        athena_url: None,
    });
    collect_via_shared_engine_with_transport("databricks", &ctx, transport).await
}

async fn collect_athena_with_endpoints(
    connection_string: &str,
    glue_url: &str,
    athena_url: &str,
    work: &DataObservabilityProbeStoreWork,
    trusted_cas: &TrustedCas,
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let ctx = CollectCtx {
        connection_string,
        work,
        secrets: &secrets,
        trusted_cas,
        policy,
    };
    let transport = Arc::new(LocalRewriteTransport {
        client: GuardedHttpClient::new(trusted_cas, policy, SHARED_ENGINE_HTTP_TIMEOUT),
        default_base: athena_url.to_string(),
        token_url: None,
        glue_url: Some(glue_url.to_string()),
        athena_url: Some(athena_url.to_string()),
    });
    collect_via_shared_engine_with_transport("athena", &ctx, transport).await
}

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
    assert!(!is_valid_probe_connection_variable("ALL_PROXY"));
    assert!(!is_valid_probe_connection_variable("NO_PROXY"));
    assert!(!is_valid_probe_connection_variable("SSL_CERT_FILE"));
    assert!(!is_valid_probe_connection_variable("SSL_CERT_DIR"));
    assert!(!is_valid_probe_connection_variable("RUST_BACKTRACE"));
    assert!(!is_valid_probe_connection_variable("NODE_EXTRA_CA_CERTS"));
    assert!(!is_valid_probe_connection_variable("AWS_SECRET_ACCESS_KEY"));
    assert!(!is_valid_probe_connection_variable("AWS_SESSION_TOKEN"));
    assert!(!is_valid_probe_connection_variable("AZURE_CLIENT_SECRET"));
    assert!(!is_valid_probe_connection_variable("GCP_SERVICE_ACCOUNT"));
    assert!(!is_valid_probe_connection_variable(
        "GOOGLE_APPLICATION_CREDENTIALS"
    ));
    assert!(!is_valid_probe_connection_variable(
        "KUBERNETES_SERVICE_HOST"
    ));
    assert!(!is_valid_probe_connection_variable("LD_LIBRARY_PATH"));
    assert!(!is_valid_probe_connection_variable("PATH"));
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
        rejected_readonly1: Arc<Mutex<bool>>,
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

                    // First requests trigger readonly=1 -> readonly=2 -> no-setting fallback
                    // like a locked-down ClickHouse readonly profile.
                    if query_str.contains("readonly=1") {
                        *s.rejected_readonly1.lock() = true;
                        return (
                            StatusCode::FORBIDDEN,
                            "Code: 164. DB::Exception: Cannot modify 'readonly' setting in readonly mode (READONLY)",
                        )
                            .into_response();
                    }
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

    assert!(*state.rejected_readonly1.lock());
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

/// A person's check counts minutes as the database's own client does with the login that runs it,
/// and the moment a table changed last is the one it was: a minute ago.
async fn counts_minutes_as_its_own_client_does(
    (engine, url, schema): (&str, &str, &str),
    cancelled: &str,
    newest: &str,
) -> TestResult {
    let cancelled = cancelled.trim_end_matches(';');
    let work = json!({
        "dataStoreId": STORE_ID,
        "engine": engine,
        "probeConnectionVariable": "SHOP_DB_URL",
        "checks": [{
            "checkId": CHECK_ID,
            "type": "Custom SQL",
            "isSegmented": false,
            "sql": cancelled,
            "params": [],
            "sample": { "sql": cancelled, "params": [], "maskedColumns": {} }
        }],
        "freshnessReads": [{
            "tableKey": format!("{schema}.orders"),
            "sql": newest,
            "params": []
        }]
    });
    let secrets = |name: &str| (name == "SHOP_DB_URL").then(|| url.to_string());
    let report = collect_store(&work, &secrets, &TrustedCas::default()).await;
    let snapshot = report.and_then(|report| report.snapshot);
    let snapshot = snapshot.ok_or("no snapshot")?;
    let checks = snapshot.check_results.unwrap_or_default();
    assert_eq!(checks[0].error, None);
    assert_eq!(checks[0].values[0].value, 1.0);
    let sample = serde_json::to_value(&checks[0].failing_rows)?;
    assert_eq!(sample, json!([{ "cancelled": "1" }]));
    let orders = snapshot.tables.iter().find(|table| table.name == "orders");
    let age = orders.and_then(|orders| orders.seconds_since_change);
    assert!(age.is_some_and(|age| (60..600).contains(&age)), "{age:?}");
    Ok(())
}

#[tokio::test]
async fn a_persons_check_counts_minutes_in_the_time_zone_of_its_login() -> TestResult {
    let orders = or_skip!(CancelledOrders::create().await?);
    let newest = format!(
        "SELECT MAX(created_at) AT TIME ZONE '{}' AS value FROM orders",
        CancelledOrders::TIME_ZONE
    );
    let database = ("postgresql", orders.url().as_str(), "public");
    counts_minutes_as_its_own_client_does(database, CancelledOrders::QUERY, &newest).await
}

#[tokio::test]
async fn a_real_mysql_server_s_check_counts_minutes_in_its_own_time_zone() -> TestResult {
    for database in TestMySqlDatabase::on_each_server().await? {
        database.cancel_orders().await?;
        let url = Url::parse(database.url())?;
        let database = ("mysql", url.as_str(), url.path().trim_start_matches('/'));
        let newest = "SELECT MAX(noted_at) AS value FROM orders";
        let cancelled = TestMySqlDatabase::CANCELLED_ORDERS;
        counts_minutes_as_its_own_client_does(database, cancelled, newest).await?;
    }
    Ok(())
}

/// A failing row leaves the probe with its values as PostgreSQL writes them, whatever their type,
/// and a check that is split by an id with the ids.
#[tokio::test]
async fn a_failing_row_has_values_of_any_type_as_postgresql_writes_them() -> TestResult {
    let database = or_skip!(TestPgDatabase::create_empty().await?);
    Deliveries::create_in(&database).await?;
    let work = json!({
        "dataStoreId": STORE_ID,
        "engine": "postgresql",
        "probeConnectionVariable": "SHOP_DB_URL",
        "checks": [{
            "checkId": CHECK_ID,
            "type": "Failing Rows",
            "isSegmented": false,
            "sql": "SELECT COUNT(*) AS value FROM deliveries",
            "params": [],
            "sample": { "sql": "SELECT * FROM deliveries", "params": [], "maskedColumns": {} }
        }, {
            "checkId": STORE_ID,
            "type": "Custom SQL",
            "isSegmented": true,
            "sql": "SELECT id, COUNT(*) FROM deliveries GROUP BY id",
            "params": []
        }],
        "freshnessReads": []
    });
    let secrets = |name: &str| (name == "SHOP_DB_URL").then(|| database.url().to_string());
    let report = collect_store(&work, &secrets, &TrustedCas::default()).await;
    let snapshot = report.and_then(|report| report.snapshot);
    let checks = snapshot
        .ok_or("no snapshot")?
        .check_results
        .unwrap_or_default();
    assert_eq!(checks.len(), 2);
    let written: Map<String, Value> = Deliveries::WRITTEN
        .iter()
        .map(|(column, text)| ((*column).to_string(), json!(text)))
        .collect();
    let id = written["id"].as_str();
    let segments: Vec<Option<&str>> = checks[1]
        .values
        .iter()
        .map(|value| value.segment.as_deref())
        .collect();
    assert_eq!(segments, [id]);
    assert_eq!(checks[0].failing_rows, Some(vec![written]));
    Ok(())
}

#[test]
fn an_id_kept_by_mongodb_as_bytes_reads_as_its_text() {
    let id = ::mongodb::bson::Uuid::new();
    assert_eq!(
        read_mongo_cell(&::mongodb::bson::Bson::from(id)),
        Cell::Text(id.to_string())
    );
}

/// Redshift speaks PostgreSQL's protocol. A check runs in the time zone of its login.
#[tokio::test]
async fn redshift_s_log_is_read_in_utc_and_a_check_in_the_time_zone_of_its_login() -> TestResult {
    let orders = or_skip!(CancelledOrders::create().await?);
    let policy = default_data_observability_ssrf_policy();
    let hosts = AllowedHosts(&policy);
    let mut catalog =
        RedshiftCatalog::open(orders.url().as_str(), &hosts, EngineSecurityMode::Probe)
            .await
            .map_err(EngineError::into_message)?;
    let zone = "SELECT current_setting('TimeZone') AS zone";
    let rows = catalog
        .read_aggregate(zone, &[], None)
        .await
        .map_err(EngineError::into_message)?;
    let expected = CancelledOrders::TIME_ZONE.to_string();
    assert_eq!(rows[0].get("zone"), &Cell::Text(expected));
    let rows = catalog
        .read_aggregate(CancelledOrders::QUERY, &[], None)
        .await
        .map_err(EngineError::into_message)?;
    assert_eq!(rows[0].get("cancelled"), &Cell::Int(1));
    Box::new(catalog).close().await;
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

#[test]
fn redshift_helpers_convert_kinds_sizes_and_sql() {
    assert_eq!(
        read_redshift_kind(&Cell::Text("BASE TABLE".to_string())),
        Some(asset_kind::TABLE)
    );
    assert_eq!(
        read_redshift_kind(&Cell::Text("view".to_string())),
        Some(asset_kind::VIEW)
    );
    assert_eq!(
        read_redshift_kind(&Cell::Text("FOREIGN TABLE".to_string())),
        None
    );
    assert_eq!(read_redshift_kind(&Cell::Null), None);

    // Redshift svv_table_info.size is reported in 1 MiB blocks.
    assert_eq!(read_redshift_size(&Cell::Int(0)), Some(0));
    assert_eq!(read_redshift_size(&Cell::Int(5)), Some(5 * 1024 * 1024));
    assert_eq!(
        read_redshift_size(&Cell::Decimal("12".to_string())),
        Some(12 * 1024 * 1024)
    );
    assert_eq!(read_redshift_size(&Cell::Int(i64::MAX)), Some(u64::MAX));
    assert_eq!(read_redshift_size(&Cell::Null), None);
}

/// Minimal PostgreSQL v3 wire mock that completes startup cleanly and responds to
/// `SET statement_timeout` with a SQL ErrorResponse, counting any subsequent queries.
async fn spawn_pg_statement_timeout_reject_mock(
) -> std::io::Result<(std::net::SocketAddr, Arc<AtomicUsize>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let queries_seen = Arc::new(AtomicUsize::new(0));
    let seen_bg = Arc::clone(&queries_seen);

    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        // Read startup packet (or SSLRequest followed by startup packet).
        loop {
            let mut len_buf = [0u8; 4];
            if stream.read_exact(&mut len_buf).await.is_err() {
                return;
            }
            let total_len = u32::from_be_bytes(len_buf) as usize;
            if !(8..=65_536).contains(&total_len) {
                return;
            }
            let mut payload = vec![0u8; total_len - 4];
            if stream.read_exact(&mut payload).await.is_err() {
                return;
            }
            let code = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            if code == 80_877_103 {
                // SSLRequest -> decline TLS ('N') and wait for plain startup message.
                if stream.write_all(b"N").await.is_err() {
                    return;
                }
                continue;
            }
            break;
        }
        // AuthenticationOk ('R', len=8, status=0) + ReadyForQuery ('Z', len=5, 'I')
        let mut init = Vec::new();
        init.push(b'R');
        init.extend_from_slice(&8u32.to_be_bytes());
        init.extend_from_slice(&0u32.to_be_bytes());
        init.push(b'Z');
        init.extend_from_slice(&5u32.to_be_bytes());
        init.push(b'I');
        if stream.write_all(&init).await.is_err() {
            return;
        }

        // Read frontend messages and fail the first Query with a PG ErrorResponse.
        loop {
            let mut hdr = [0u8; 5];
            if stream.read_exact(&mut hdr).await.is_err() {
                break;
            }
            let tag = hdr[0];
            let body_len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
            if !(4..=65_536).contains(&body_len) {
                break;
            }
            let mut body = vec![0u8; body_len - 4];
            if stream.read_exact(&mut body).await.is_err() {
                break;
            }
            if tag == b'X' {
                break;
            }
            if tag == b'Q' {
                seen_bg.fetch_add(1, Ordering::SeqCst);
                let mut err_fields = Vec::new();
                err_fields.extend_from_slice(b"SERROR\0");
                err_fields.extend_from_slice(b"C42501\0");
                err_fields.extend_from_slice(
                    b"Mpermission denied to set parameter \"statement_timeout\"\0",
                );
                err_fields.push(0);
                let mut resp = Vec::new();
                resp.push(b'E');
                resp.extend_from_slice(&((err_fields.len() + 4) as u32).to_be_bytes());
                resp.extend_from_slice(&err_fields);
                resp.push(b'Z');
                resp.extend_from_slice(&5u32.to_be_bytes());
                resp.push(b'I');
                if stream.write_all(&resp).await.is_err() {
                    break;
                }
            }
        }
    });
    Ok((addr, queries_seen))
}

#[tokio::test]
async fn redshift_propagates_set_statement_timeout_sql_error_and_scrubs_secrets() -> TestResult {
    let (addr, queries_seen) = spawn_pg_statement_timeout_reject_mock().await?;
    let conn_url = format!(
        "redshift://reader:TopSecretRedshiftPw99@{}/analytics?sslmode=disable",
        addr
    );
    let report = collect_store(
        &json!({
            "dataStoreId": STORE_ID,
            "engine": "redshift",
            "probeConnectionVariable": "REDSHIFT_ERR_URL"
        }),
        &|k| (k == "REDSHIFT_ERR_URL").then(|| conn_url.clone()),
        &TrustedCas::default(),
    )
    .await
    .ok_or("expected report")?;

    let err = report
        .error
        .as_deref()
        .ok_or("expected SET statement_timeout error to be propagated")?;
    assert!(err.contains("statement_timeout"), "unexpected error: {err}");
    assert!(
        err.contains("permission denied"),
        "inner SQL error must be preserved: {err}"
    );
    assert!(
        !err.contains("TopSecretRedshiftPw99"),
        "password leaked in error: {err}"
    );
    assert!(report.snapshot.is_none());
    // Must stop immediately after SET statement_timeout fails (never proceed to svv_tables).
    assert_eq!(queries_seen.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn collects_redshift_catalog_and_falls_back_when_svv_table_info_is_missing() -> TestResult {
    let Some(pg_url) = std::env::var("OU_TEST_PG_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
    else {
        if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
            return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into());
        }
        return Ok(());
    };

    let db_name = format!("ou_probe_rs_{}", Uuid::new_v4().simple());
    let mut admin = PgConnectOptions::from_str(&pg_url)?.connect().await?;
    admin
        .execute(sqlx::raw_sql(AssertSqlSafe(format!(
            "CREATE DATABASE \"{db_name}\""
        ))))
        .await?;

    let mut db_url = reqwest::Url::parse(&pg_url)?;
    db_url.set_path(&format!("/{db_name}"));
    let redshift_url = db_url
        .as_str()
        .replacen("postgres://", "redshift://", 1)
        .replacen("postgresql://", "redshift://", 1);

    let mut db_conn = PgConnectOptions::from_str(db_url.as_str())?
        .connect()
        .await?;
    db_conn
        .execute(sqlx::raw_sql(AssertSqlSafe(
            "CREATE SCHEMA sales;
             CREATE TABLE sales.orders (
                 id integer NOT NULL,
                 customer_email text,
                 amount numeric(10, 2),
                 active boolean,
                 small_v smallint,
                 big_v bigint,
                 flt4 real,
                 flt8 double precision,
                 created_date date,
                 plain_ts timestamp,
                 updated_at timestamptz NOT NULL
             );
             INSERT INTO sales.orders VALUES
                 (1, 'alice@example.com', 19.99, true, 1, 100, 1.5, 2.5, '2026-01-01', '2026-01-01 00:00:00', NOW() - INTERVAL '30 seconds'),
                 (2, 'bob@example.com', -5.00, false, 2, 200, 3.5, 4.5, '2026-01-02', '2026-01-02 00:00:00', NOW() - INTERVAL '10 seconds');
             CREATE VIEW sales.recent_orders AS SELECT id, amount FROM sales.orders;
             CREATE VIEW public.svv_tables AS
                 SELECT current_database()::text AS table_catalog,
                        'sales'::text AS table_schema,
                        'orders'::text AS table_name,
                        'BASE TABLE'::text AS table_type
                 UNION ALL
                 SELECT current_database()::text, 'sales'::text, 'recent_orders'::text, 'VIEW'::text;
             CREATE VIEW public.svv_table_info AS
                 SELECT 'sales'::text AS \"schema\",
                        'orders'::text AS \"table\",
                        42::bigint AS estimated_visible_rows,
                        8::bigint AS size;
             CREATE VIEW public.svv_columns AS
                 SELECT table_catalog::text, table_schema::text, table_name::text,
                        column_name::text, data_type::text, is_nullable::text, ordinal_position::int
                 FROM information_schema.columns
                 WHERE table_schema = 'sales';"
                .to_string(),
        )))
        .await?;

    let work = json!({
        "dataStoreId": STORE_ID,
        "engine": "redshift",
        "probeConnectionVariable": "LIVE_RS_DO_URL",
        "maxTables": 5000,
        "maxColumns": 200000,
        "queryHistoryLookbackInSeconds": 3600,
        "checks": [
            {
                "checkId": CHECK_ID,
                "type": "Custom SQL",
                "isSegmented": false,
                "sql": "SELECT COUNT(*) AS value FROM sales.orders WHERE amount < 0",
                "params": [],
                "sample": {
                    "sql": "SELECT id, customer_email, amount, active, small_v, big_v, flt4, flt8, created_date, plain_ts, updated_at FROM sales.orders WHERE amount < 0",
                    "params": [],
                    "maskedColumns": {}
                }
            },
            {
                "checkId": "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
                "type": "Custom SQL",
                "isSegmented": false,
                "sql": "SELECT COUNT(*) AS value FROM sales.nonexistent_table",
                "params": []
            }
        ],
        "freshnessReads": [
            {
                "tableKey": "sales.orders",
                "sql": "SELECT MAX(updated_at) AS value FROM sales.orders",
                "params": []
            },
            {
                "tableKey": "sales.broken",
                "sql": "SELECT MAX(updated_at) AS value FROM sales.nonexistent_table",
                "params": []
            }
        ]
    });

    // 1. Full path with svv_table_info available.
    let full_report = collect_store(
        &work,
        &|k| (k == "LIVE_RS_DO_URL").then(|| redshift_url.clone()),
        &TrustedCas::default(),
    )
    .await;

    // 2. Fallback path when svv_table_info is unavailable.
    db_conn
        .execute(sqlx::raw_sql("DROP VIEW public.svv_table_info"))
        .await?;
    let fallback_report = collect_store(
        &json!({
            "dataStoreId": STORE_ID,
            "engine": "redshift",
            "probeConnectionVariable": "LIVE_RS_DO_URL",
            "queryHistoryLookbackInSeconds": 0
        }),
        &|k| (k == "LIVE_RS_DO_URL").then(|| redshift_url.clone()),
        &TrustedCas::default(),
    )
    .await;

    // Clean up test database before asserting.
    let _ = db_conn.close().await;
    let _ = admin
        .execute(sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS \"{db_name}\" WITH (FORCE)"
        ))))
        .await;
    let _ = admin.close().await;

    let report = full_report.ok_or("expected full redshift report")?;
    assert!(
        report.error.is_none(),
        "unexpected redshift error: {:?}",
        report.error
    );
    let snap = report.snapshot.as_ref().ok_or("expected snapshot")?;
    assert_eq!(snap.engine, "redshift");
    let orders = snap
        .tables
        .iter()
        .find(|t| t.schema == "sales" && t.name == "orders")
        .ok_or("sales.orders missing")?;
    assert_eq!(orders.kind, "Table");
    assert_eq!(orders.estimated_rows, Some(42));
    assert_eq!(orders.size_in_bytes, Some(8 * 1024 * 1024));
    assert_eq!(orders.is_change_time_from_data, Some(true));
    assert!(orders.seconds_since_change.is_some_and(|age| age <= 60));
    assert!(orders.columns.as_ref().is_some_and(|c| c.len() == 11));

    let view = snap
        .tables
        .iter()
        .find(|t| t.schema == "sales" && t.name == "recent_orders")
        .ok_or("sales.recent_orders view missing")?;
    assert_eq!(view.kind, "View");
    assert_eq!(view.estimated_rows, None);
    assert_eq!(view.size_in_bytes, None);

    // View lineage + query-log warning (stl_insert/stl_scan absent on PG).
    let lineage = snap.lineage.as_ref().ok_or("expected lineage")?;
    assert!(lineage.iter().any(|e| e.source == VIEW_DEFINITION_SOURCE
        && e.upstream_table == "orders"
        && e.downstream_table == "recent_orders"));
    assert!(snap
        .warnings
        .iter()
        .any(|w| w.contains("stl views need SYSLOG ACCESS UNRESTRICTED")));
    assert!(snap
        .warnings
        .iter()
        .any(|w| w.contains("freshness column of sales.broken")));

    // Checks: check 1 succeeded with masked failing row, check 2 captured SQL error cleanly.
    let checks = snap.check_results.as_ref().ok_or("expected checkResults")?;
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0].error, None);
    assert_eq!(checks[0].values[0].value, 1.0);
    assert!(checks[1].error.is_some());
    let serialized = serde_json::to_string(&report)?;
    assert!(!serialized.contains(&redshift_url));
    assert!(!serialized.contains("bob@example.com"));

    // Fallback report succeeds without svv_table_info and emits the exact warning.
    let fb = fallback_report.ok_or("expected fallback redshift report")?;
    assert!(
        fb.error.is_none(),
        "unexpected fallback error: {:?}",
        fb.error
    );
    let fb_snap = fb.snapshot.as_ref().ok_or("expected fallback snapshot")?;
    assert!(fb_snap
        .warnings
        .iter()
        .any(|w| w.contains("svv_table_info needs SYSLOG ACCESS UNRESTRICTED")));
    let fb_orders = fb_snap
        .tables
        .iter()
        .find(|t| t.schema == "sales" && t.name == "orders")
        .ok_or("fallback sales.orders missing")?;
    assert_eq!(fb_orders.estimated_rows, None);
    assert_eq!(fb_orders.size_in_bytes, None);
    Ok(())
}

#[tokio::test]
async fn clickhouse_data_observability_refuses_http_redirects_without_following() -> TestResult {
    let sentinel_hits = Arc::new(AtomicUsize::new(0));
    let sentinel_hits_bg = Arc::clone(&sentinel_hits);
    let sentinel_app = Router::new().fallback(move || {
        let hits = Arc::clone(&sentinel_hits_bg);
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            (StatusCode::OK, r#"{"data":[]}"#)
        }
    });
    let sentinel_addr = serve(sentinel_app).await?;
    let redirect_target = format!("http://{sentinel_addr}/");

    let redirect_app = Router::new().fallback(move || {
        let loc = redirect_target.clone();
        async move { (StatusCode::FOUND, [(axum::http::header::LOCATION, loc)], "") }
    });
    let redirect_addr = serve(redirect_app).await?;

    let ch_url = format!("http://reader:ChSecretPw99@{redirect_addr}/default");
    let report = collect_store(
        &json!({
            "dataStoreId": STORE_ID,
            "engine": "clickhouse",
            "probeConnectionVariable": "CH_REDIRECT_URL"
        }),
        &|k| (k == "CH_REDIRECT_URL").then(|| ch_url.clone()),
        &TrustedCas::default(),
    )
    .await
    .ok_or("expected report")?;

    let err = report
        .error
        .as_deref()
        .ok_or("expected redirect failure from clickhouse collector")?;
    assert!(
        err.contains("302") && err.contains("redirect"),
        "expected redirect refusal message, got: {err}"
    );
    assert!(!err.contains("ChSecretPw99"), "password leaked: {err}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        sentinel_hits.load(Ordering::SeqCst),
        0,
        "redirect target must never be contacted"
    );
    Ok(())
}

fn generate_test_rsa_pkcs8_pem() -> Result<String, Box<dyn std::error::Error>> {
    let key_pair = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa keygen failed")?;
    let pkcs8 = key_pair.as_der().map_err(|_| "pkcs8 encode failed")?;
    let b64 = B64_STANDARD.encode(pkcs8.as_ref());
    Ok(format!(
        "-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n"
    ))
}

fn work_with_row_count_check(engine: &str, check_sql: &str) -> DataObservabilityProbeStoreWork {
    DataObservabilityProbeStoreWork {
        data_store_id: STORE_ID.to_string(),
        engine: Some(engine.to_string()),
        probe_connection_variable: "TEST_CONN".to_string(),
        max_tables: 500,
        max_columns: 10_000,
        exclusions: Vec::new(),
        checks: vec![PlannedDataCheck {
            check_id: CHECK_ID.to_string(),
            check_type: "Row Count".to_string(),
            is_segmented: false,
            sql: check_sql.to_string(),
            params: Vec::new(),
            limits: None,
            sample: None,
        }],
        freshness_reads: Vec::new(),
        wait_when_busy: false,
        query_history_lookback_in_seconds: 3600,
        watched_tables: Vec::new(),
        skipped_tables: None,
    }
}

#[tokio::test]
async fn snowflake_collector_runs_jwt_auth_catalog_lineage_and_checks_over_http() -> TestResult {
    let pem = generate_test_rsa_pkcs8_pem()?;
    let conn_json = json!({
        "account": "acme-prod.us-east-1",
        "user": "OU_READER",
        "privateKey": pem,
        "database": "ANALYTICS",
        "warehouse": "COMPUTE_WH",
        "role": "READER_ROLE"
    })
    .to_string();

    let saw_jwt = Arc::new(AtomicUsize::new(0));
    let saw_jwt_post = Arc::clone(&saw_jwt);
    let polled_handle = Arc::new(AtomicUsize::new(0));
    let polled_get = Arc::clone(&polled_handle);

    let app = Router::new()
        .route(
            "/api/v2/statements",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let saw_jwt = Arc::clone(&saw_jwt_post);
                async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    let tok_type = headers
                        .get("x-snowflake-authorization-token-type")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    if auth.starts_with("Bearer ")
                        && auth.matches('.').count() == 2
                        && tok_type == "KEYPAIR_JWT"
                    {
                        saw_jwt.fetch_add(1, Ordering::SeqCst);
                    }
                    let stmt = body
                        .get("statement")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if stmt.starts_with("SHOW TABLES") {
                        return (
                            StatusCode::ACCEPTED,
                            Json(json!({ "statementHandle": "h-tables-1" })),
                        )
                            .into_response();
                    }
                    if stmt.starts_with("SHOW VIEWS") {
                        return Json(json!({
                            "resultSetMetaData": {
                                "rowType": [
                                    { "name": "schema_name" },
                                    { "name": "name" },
                                    { "name": "is_materialized" }
                                ]
                            },
                            "data": [["PUBLIC", "ACTIVE_ORDERS", "false"]]
                        }))
                        .into_response();
                    }
                    if stmt.starts_with("SHOW COLUMNS") {
                        return Json(json!({
                            "resultSetMetaData": {
                                "rowType": [
                                    { "name": "table_name" },
                                    { "name": "column_name" },
                                    { "name": "data_type" }
                                ]
                            },
                            "data": [
                                ["ORDERS", "ID", "{\"type\":\"FIXED\",\"nullable\":false}"],
                                ["ORDERS", "TOTAL", "{\"type\":\"REAL\",\"nullable\":true}"]
                            ]
                        }))
                        .into_response();
                    }
                    if stmt.contains("OBJECT_DEPENDENCIES") {
                        return Json(json!({
                            "resultSetMetaData": {
                                "rowType": [
                                    { "name": "upstream_database" },
                                    { "name": "upstream_schema" },
                                    { "name": "upstream_table" },
                                    { "name": "downstream_schema" },
                                    { "name": "downstream_table" }
                                ]
                            },
                            "data": [["ANALYTICS", "PUBLIC", "ORDERS", "PUBLIC", "ACTIVE_ORDERS"]]
                        }))
                        .into_response();
                    }
                    Json(json!({
                        "resultSetMetaData": { "rowType": [{ "name": "value" }] },
                        "data": [["1250"]]
                    }))
                    .into_response()
                }
            }),
        )
        .route(
            "/api/v2/statements/{handle}",
            get(move |Path(handle): Path<String>| {
                let polled = Arc::clone(&polled_get);
                async move {
                    polled.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(handle, "h-tables-1");
                    Json(json!({
                        "resultSetMetaData": {
                            "rowType": [
                                { "name": "schema_name" },
                                { "name": "name" },
                                { "name": "kind" },
                                { "name": "rows" },
                                { "name": "bytes" }
                            ]
                        },
                        "data": [["PUBLIC", "ORDERS", "TABLE", "1250", "65536"]]
                    }))
                }
            }),
        );

    let addr = serve(app).await?;
    let work =
        work_with_row_count_check("snowflake", "SELECT COUNT(*) AS value FROM PUBLIC.ORDERS");
    let snap = collect_snowflake_with_base_url(
        &conn_json,
        &format!("http://{addr}"),
        &work,
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
    )
    .await?;

    assert!(saw_jwt.load(Ordering::SeqCst) >= 5);
    assert_eq!(polled_handle.load(Ordering::SeqCst), 1);
    assert_eq!(snap.engine, "snowflake");
    assert_eq!(snap.tables.len(), 2);
    let orders = snap
        .tables
        .iter()
        .find(|t| t.name == "ORDERS")
        .ok_or("ORDERS missing")?;
    assert_eq!(orders.estimated_rows, Some(1250));
    assert_eq!(orders.size_in_bytes, Some(65536));
    assert_eq!(orders.columns.as_ref().map(Vec::len), Some(2));
    assert_eq!(snap.lineage.as_ref().map(Vec::len), Some(1));
    let checks = snap.check_results.ok_or("check_results missing")?;
    assert_eq!(checks[0].values[0].value, 1250.0);
    let target = snap.target.ok_or("target missing")?;
    assert_eq!(target.database_name.as_deref(), Some("ANALYTICS"));
    assert_eq!(
        target.host.as_deref(),
        Some("acme-prod.us-east-1.snowflakecomputing.com")
    );
    Ok(())
}

#[tokio::test]
async fn bigquery_collector_exchanges_service_account_jwt_and_reads_tables_columns_and_checks(
) -> TestResult {
    let pem = generate_test_rsa_pkcs8_pem()?;
    let sa_json = json!({
        "client_email": "ou-reader@my-gcp-project.iam.gserviceaccount.com",
        "private_key": pem
    })
    .to_string();
    let conn_json = json!({
        "projectId": "my-gcp-project",
        "dataset": "warehouse",
        "location": "US",
        "serviceAccountJson": sa_json
    })
    .to_string();

    let token_hits = Arc::new(AtomicUsize::new(0));
    let token_hits_bg = Arc::clone(&token_hits);
    let app = Router::new()
        .route(
            "/token",
            post(move |body: String| {
                let hits = Arc::clone(&token_hits_bg);
                async move {
                    assert!(body.contains("jwt-bearer"));
                    assert!(body.contains("assertion="));
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "access_token": "ya29.bq-test-token", "expires_in": 3600 }))
                }
            }),
        )
        .route(
            "/bigquery/v2/projects/{project}/queries",
            post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some("Bearer ya29.bq-test-token")
                    );
                    let q = body
                        .get("query")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if q.contains("__TABLES__") {
                        return Json(json!({
                            "jobComplete": false,
                            "jobReference": { "jobId": "job-tables-1", "location": "US" }
                        }));
                    }
                    if q.contains("INFORMATION_SCHEMA.COLUMNS") {
                        return Json(json!({
                            "jobComplete": true,
                            "schema": {
                                "fields": [
                                    { "name": "table_name" },
                                    { "name": "column_name" },
                                    { "name": "data_type" },
                                    { "name": "is_nullable" },
                                    { "name": "ordinal_position" }
                                ]
                            },
                            "rows": [{
                                "f": [
                                    { "v": "events" },
                                    { "v": "event_id" },
                                    { "v": "STRING" },
                                    { "v": "NO" },
                                    { "v": "1" }
                                ]
                            }]
                        }));
                    }
                    Json(json!({
                        "jobComplete": true,
                        "schema": { "fields": [{ "name": "value" }] },
                        "rows": [{ "f": [{ "v": "777" }] }]
                    }))
                },
            ),
        )
        .route(
            "/bigquery/v2/projects/{project}/queries/{job_id}",
            get(
                move |Path((_, job_id)): Path<(String, String)>| async move {
                    assert_eq!(job_id, "job-tables-1");
                    Json(json!({
                        "jobComplete": true,
                        "schema": {
                            "fields": [
                                { "name": "table_id" },
                                { "name": "type" },
                                { "name": "row_count" },
                                { "name": "size_bytes" },
                                { "name": "seconds_since_change" }
                            ]
                        },
                        "rows": [{
                            "f": [
                                { "v": "events" },
                                { "v": "1" },
                                { "v": "777" },
                                { "v": "4096" },
                                { "v": "120" }
                            ]
                        }]
                    }))
                },
            ),
        );

    let addr = serve(app).await?;
    let work = work_with_row_count_check(
        "bigquery",
        "SELECT COUNT(*) AS value FROM `my-gcp-project.warehouse.events`",
    );
    let snap = collect_bigquery_with_endpoints(
        &conn_json,
        &format!("http://{addr}"),
        &format!("http://{addr}/token"),
        &work,
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
    )
    .await?;

    assert_eq!(
        token_hits.load(Ordering::SeqCst),
        1,
        "token should be cached across calls"
    );
    assert_eq!(snap.engine, "bigquery");
    assert_eq!(snap.tables.len(), 1);
    assert_eq!(snap.tables[0].name, "events");
    assert_eq!(snap.tables[0].estimated_rows, Some(777));
    assert_eq!(snap.tables[0].seconds_since_change, Some(120));
    assert_eq!(snap.tables[0].columns.as_ref().map(Vec::len), Some(1));
    assert_eq!(
        snap.check_results.as_ref().ok_or("checks")?[0].values[0].value,
        777.0
    );
    Ok(())
}

#[tokio::test]
async fn databricks_collector_supports_oauth_m2m_unity_catalog_pagination_and_sql_checks(
) -> TestResult {
    let conn_json = json!({
        "host": "adb-123456.7.azuredatabricks.net",
        "clientId": "sp-client-1",
        "clientSecret": "sp-secret-999",
        "catalog": "prod_cat",
        "warehouseId": "/sql/1.0/warehouses/abc123456789"
    })
    .to_string();

    let app = Router::new()
        .route(
            "/oidc/v1/token",
            post(|headers: HeaderMap, body: String| async move {
                assert!(headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|a| a.starts_with("Basic ")));
                assert!(body.contains("client_credentials"));
                Json(json!({ "access_token": "dbx-oauth-token", "expires_in": 3600 }))
            }),
        )
        .route(
            "/api/2.1/unity-catalog/catalogs/{name}",
            get(|Path(name): Path<String>| async move {
                assert_eq!(name, "prod_cat");
                Json(json!({ "name": name }))
            }),
        )
        .route(
            "/api/2.1/unity-catalog/schemas",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q.get("catalog_name").map(String::as_str), Some("prod_cat"));
                Json(json!({ "schemas": [{ "name": "sales" }, { "name": "information_schema" }] }))
            }),
        )
        .route(
            "/api/2.1/unity-catalog/tables",
            get(|| async {
                Json(json!({
                    "tables": [
                        {
                            "schema_name": "sales",
                            "name": "orders",
                            "table_type": "MANAGED",
                            "properties": {
                                "spark.sql.statistics.numRows": "300",
                                "spark.sql.statistics.totalSize": "12000",
                                "delta.lastUpdateVersion": "9"
                            },
                            "columns": [
                                { "name": "order_id", "type_text": "BIGINT", "nullable": false, "position": 0 }
                            ]
                        },
                        {
                            "schema_name": "sales",
                            "name": "orders_view",
                            "table_type": "VIEW",
                            "view_dependencies": {
                                "dependencies": [
                                    { "table": { "table_full_name": "prod_cat.sales.orders" } }
                                ]
                            },
                            "columns": []
                        }
                    ]
                }))
            }),
        )
        .route(
            "/api/2.0/sql/statements/",
            post(|body: String| async move {
                let id = if body.contains("table_lineage") {
                    "stmt-dbx-lineage"
                } else {
                    "stmt-dbx-1"
                };
                Json(json!({
                    "statement_id": id,
                    "status": { "state": "PENDING" }
                }))
            }),
        )
        .route(
            "/api/2.0/sql/statements/{id}",
            get(|Path(id): Path<String>| async move {
                if id == "stmt-dbx-lineage" {
                    return Json(json!({
                        "statement_id": id,
                        "status": { "state": "SUCCEEDED" },
                        "manifest": { "schema": { "columns": [] } },
                        "result": { "data_array": [] }
                    }));
                }
                assert_eq!(id, "stmt-dbx-1");
                Json(json!({
                    "statement_id": "stmt-dbx-1",
                    "status": { "state": "SUCCEEDED" },
                    "manifest": { "schema": { "columns": [{ "name": "value" }] } },
                    "result": { "data_array": [["300"]] }
                }))
            }),
        );

    let addr = serve(app).await?;
    let work =
        work_with_row_count_check("databricks", "SELECT COUNT(*) AS value FROM sales.orders");
    let snap = collect_databricks_with_base_url(
        &conn_json,
        &format!("http://{addr}"),
        &work,
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
    )
    .await?;

    assert_eq!(snap.engine, "databricks");
    assert_eq!(snap.tables.len(), 2);
    let orders = snap
        .tables
        .iter()
        .find(|t| t.name == "orders")
        .ok_or("orders missing")?;
    assert_eq!(orders.estimated_rows, Some(300));
    assert_eq!(orders.write_count, Some(9));
    assert_eq!(snap.lineage.as_ref().map(Vec::len), Some(1));
    assert_eq!(
        snap.check_results.as_ref().ok_or("checks")?[0].values[0].value,
        300.0
    );
    Ok(())
}

#[tokio::test]
async fn athena_collector_signs_sigv4_for_glue_tables_and_athena_checks() -> TestResult {
    let conn_json = json!({
        "region": "us-east-1",
        "accessKeyId": "AKIAIOSFODNN7EXAMPLE",
        "secretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        "database": "lakehouse",
        "workgroup": "primary",
        "outputLocation": "s3://results-bucket/athena/"
    })
    .to_string();

    let sigv4_hits = Arc::new(AtomicUsize::new(0));
    let sigv4_bg = Arc::clone(&sigv4_hits);
    let app = Router::new().route(
        "/",
        post(move |headers: HeaderMap, body_text: String| {
            let hits = Arc::clone(&sigv4_bg);
            async move {
                let body: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
                assert_eq!(
                    headers.get("content-type").and_then(|v| v.to_str().ok()),
                    Some("application/x-amz-json-1.1")
                );
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                assert!(
                    auth.starts_with("AWS4-HMAC-SHA256 "),
                    "expected SigV4 header, got: {auth}"
                );
                assert!(headers.get("x-amz-date").is_some());
                hits.fetch_add(1, Ordering::SeqCst);

                let target = headers
                    .get("x-amz-target")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                match target {
                    "AWSGlue.GetDatabase" => Json(json!({ "Database": { "Name": "lakehouse" } })),
                    "AWSGlue.GetTables" => {
                        if body.get("NextToken").is_none() {
                            Json(json!({
                                "TableList": [{
                                    "Name": "clicks",
                                    "DatabaseName": "lakehouse",
                                    "TableType": "EXTERNAL_TABLE",
                                    "Parameters": {
                                        "table_type": "ICEBERG",
                                        "numRows": "5000",
                                        "totalSize": "1048576"
                                    },
                                    "StorageDescriptor": {
                                        "Columns": [{ "Name": "click_id", "Type": "string" }]
                                    },
                                    "PartitionKeys": [{ "Name": "dt", "Type": "date" }]
                                }],
                                "NextToken": "page-2"
                            }))
                        } else {
                            Json(json!({
                                "TableList": [{
                                    "Name": "clicks_summary",
                                    "DatabaseName": "lakehouse",
                                    "TableType": "VIRTUAL_VIEW"
                                }]
                            }))
                        }
                    }
                    "AmazonAthena.StartQueryExecution" => {
                        Json(json!({ "QueryExecutionId": "qe-athena-1" }))
                    }
                    "AmazonAthena.GetQueryExecution" => Json(json!({
                        "QueryExecution": { "Status": { "State": "SUCCEEDED" } }
                    })),
                    "AmazonAthena.GetQueryResults" => Json(json!({
                        "ResultSet": {
                            "ResultSetMetadata": {
                                "ColumnInfo": [{ "Name": "value" }]
                            },
                            "Rows": [
                                { "Data": [{ "VarCharValue": "value" }] },
                                { "Data": [{ "VarCharValue": "5000" }] }
                            ]
                        }
                    })),
                    other => Json(json!({ "unexpectedTarget": other })),
                }
            }
        }),
    );

    let addr = serve(app).await?;
    let endpoint = format!("http://{addr}/");
    let work =
        work_with_row_count_check("athena", "SELECT COUNT(*) AS value FROM lakehouse.clicks");
    let snap = collect_athena_with_endpoints(
        &conn_json,
        &endpoint,
        &endpoint,
        &work,
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
    )
    .await?;

    assert!(sigv4_hits.load(Ordering::SeqCst) >= 6);
    assert_eq!(snap.engine, "athena");
    assert_eq!(snap.tables.len(), 2);
    let clicks = snap
        .tables
        .iter()
        .find(|t| t.name == "clicks")
        .ok_or("clicks missing")?;
    assert_eq!(clicks.estimated_rows, Some(5000));
    assert_eq!(clicks.size_in_bytes, Some(1_048_576));
    assert_eq!(clicks.columns.as_ref().map(Vec::len), Some(2));
    assert_eq!(
        snap.check_results.as_ref().ok_or("checks")?[0].values[0].value,
        5000.0
    );
    Ok(())
}

/// The driver keeps each type a server describes inside the one made of it, and lets go of them a
/// step of the stack for each. This many would end the probe.
#[tokio::test]
async fn a_database_that_describes_types_without_end_is_an_error_of_its_store() -> TestResult {
    let port = ou_postgres_relay::testing::serve(100_000, None).await?;
    for engine in ["postgresql", "redshift"] {
        let server = format!("{engine}://reader:secret@127.0.0.1:{port}/shop?sslmode=disable");
        let report = collect_store(
            &json!({
                "dataStoreId": STORE_ID,
                "engine": engine,
                "probeConnectionVariable": "SHOP"
            }),
            &|k| (k == "SHOP").then(|| server.clone()),
            &TrustedCas::default(),
        )
        .await
        .ok_or("expected a report")?;
        assert!(report.error.is_some(), "{engine}");
        assert!(report.snapshot.is_none(), "{engine}");
    }
    Ok(())
}

/// The driver would read it by calling itself for every level, and end the probe.
#[tokio::test]
async fn a_mongodb_server_that_nests_its_answers_without_end_is_an_error_of_its_store() -> TestResult
{
    let hello = ::mongodb::bson::doc! { "isWritablePrimary": true, "maxWireVersion": 21, "ok": 1 };
    let answer = ou_mongodb_relay::testing::nested_answer(&hello, 100_000)?;
    let port = ou_mongodb_relay::testing::serve(answer).await?;
    let report = collect_store(
        &json!({
            "dataStoreId": STORE_ID,
            "engine": "mongodb",
            "probeConnectionVariable": "MONGO"
        }),
        &|k| (k == "MONGO").then(|| format!("mongodb://127.0.0.1:{port}/app")),
        &TrustedCas::default(),
    )
    .await
    .ok_or("expected mongo report")?;
    let error = report.error.unwrap_or_default();
    assert!(error.contains("deeper than 200 levels"), "{error}");
    Ok(())
}

/// `#17558`: a database on the machine that runs the probe's container has the name that Docker
/// gives this machine, and is looked up like one in the private network.
#[tokio::test]
async fn a_database_on_the_machine_that_runs_the_containers_is_looked_up() {
    let host = "host.docker.internal";
    let own = resolve_and_pin_host(host, 5432, &default_data_observability_ssrf_policy()).await;
    // Whether this machine's DNS knows the name or not.
    assert!(!own.is_err_and(|why| why.starts_with("Refused")));
    assert_eq!(
        resolve_and_pin_host(host, 5432, &SsrfPolicy::egress(true)).await,
        Err(format!(
            "Refused connection to private host {host} (SSRF policy)."
        ))
    );
}

#[tokio::test]
async fn oracle_mongodb_and_all_engines_enforce_ssrf_ip_pinning_forbidden_stages_and_custom_ca(
) -> TestResult {
    // 1. Every host of an Oracle database is held to the probe's policy.
    let policy = default_data_observability_ssrf_policy();
    let here = AllowedHosts(&policy).addresses("localhost", 1521).await?;
    assert!(
        !here.is_empty() && here.iter().all(IpAddr::is_loopback),
        "{here:?}"
    );
    let strict = SsrfPolicy::default();
    for (policy, host) in [(&strict, "127.0.0.1"), (&policy, "169.254.169.254")] {
        let refused = AllowedHosts(policy).addresses(host, 1521).await;
        assert!(refused.is_err(), "{host}: {refused:?}");
    }

    // 2. MongoDB URI parsing, forbidden pipeline stage rejection, and IMDS SSRF refusal.
    let mongo = read_mongo_uri("mongodb+srv://user:pw@cluster0.example.net/shop?retryWrites=true")
        .ok_or("expected mongo uri")?;
    assert!(mongo.is_srv);
    assert_eq!(mongo.database.as_deref(), Some("shop"));
    assert_eq!(mongo.hosts[0].host, "cluster0.example.net");
    assert!(read_mongo_check_statement(
        r#"{"database":"shop","collection":"orders","pipeline":[{"$out":"pwned"}]}"#
    )
    .is_err());
    assert!(read_mongo_check_statement(
        r#"{"database":"shop","collection":"orders","pipeline":[{"$match":{"$where":"1==1"}}]}"#
    )
    .is_err());
    assert!(read_mongo_check_statement(
        r#"{"database":"shop","collection":"orders","pipeline":[{"$count":"value"}]}"#
    )
    .is_ok());

    let mongo_ssrf = collect_store(
        &json!({
            "dataStoreId": STORE_ID,
            "engine": "mongodb",
            "probeConnectionVariable": "MONGO_IMDS"
        }),
        &|k| {
            (k == "MONGO_IMDS")
                .then(|| "mongodb://u:MongoSecret88@169.254.169.254:27017/app".to_string())
        },
        &TrustedCas::default(),
    )
    .await
    .ok_or("expected mongo report")?;
    let mongo_err = mongo_ssrf.error.as_deref().unwrap_or_default();
    assert!(
        mongo_err.contains("SSRF") && !mongo_err.contains("MongoSecret88"),
        "{mongo_err}"
    );

    // 3. Strict SSRF policy blocks loopback ClickHouse/PostgreSQL/SQLServer/Redshift too.
    let ch_strict = collect_store_with_policy(
        &json!({
            "dataStoreId": STORE_ID,
            "engine": "clickhouse",
            "probeConnectionVariable": "CH_LOOP"
        }),
        &|k| (k == "CH_LOOP").then(|| "http://u:ChSecret12@127.0.0.1:8123/default".to_string()),
        &TrustedCas::default(),
        &strict,
    )
    .await
    .ok_or("expected strict ch report")?;
    assert!(
        ch_strict
            .error
            .as_deref()
            .is_some_and(|e| e.contains("SSRF") && !e.contains("ChSecret12")),
        "{:?}",
        ch_strict.error
    );

    // 4. Custom CA root (`TrustedCas`) is honored by `GuardedHttpClient` over HTTPS.
    let ca = TestCa::new().map_err(|e| e.to_string())?;
    let (leaf_der, leaf_key) = ca
        .issue(
            "dataobs-leaf",
            "/CN=127.0.0.1",
            "subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n",
        )
        .map_err(|e| e.to_string())?;
    let server_cfg =
        ServerConfig::builder_with_provider(Arc::new(rustls_aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(leaf_der), ca.cert.clone()],
                leaf_key,
            )?;
    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
    let tls_listener = TcpListener::bind("127.0.0.1:0").await?;
    let tls_port = tls_listener.local_addr()?.port();
    let tls_srv = tokio::spawn(async move {
        for _ in 0..2 {
            if let Ok((tcp, _)) = tls_listener.accept().await {
                let acc = acceptor.clone();
                tokio::spawn(async move {
                    if let Ok(mut tls) = acc.accept(tcp).await {
                        let mut buf = [0u8; 2048];
                        let _ = tls.read(&mut buf).await;
                        let _ = tls
                            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 9\r\nconnection: close\r\n\r\n{\"ok\":1}\n")
                            .await;
                        let _ = tls.shutdown().await;
                    }
                });
            }
        }
    });
    let url = format!("https://127.0.0.1:{tls_port}/health");
    let untrusted = GuardedHttpClient::new(
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
        Duration::from_secs(5),
    );
    assert!(untrusted
        .send_json(HttpMethod::GET, &url, &[], None, None)
        .await
        .is_err());

    let (custom_cas, bad_blocks) = TrustedCas::from_pem(&ca.pem());
    assert_eq!(bad_blocks, 0);
    let trusted = GuardedHttpClient::new(
        &custom_cas,
        &default_data_observability_ssrf_policy(),
        Duration::from_secs(5),
    );
    let ok = trusted
        .send_json(HttpMethod::GET, &url, &[], None, None)
        .await?;
    assert_eq!(ok.status, 200);
    tls_srv.abort();
    Ok(())
}

#[tokio::test]
async fn snowflake_probe_reads_formatted_types_excludes_external_tables_and_collects_lineage_and_spend(
) -> TestResult {
    let pem = generate_test_rsa_pkcs8_pem()?;
    let conn_json = json!({
        "account": "acme-prod.us-east-1",
        "user": "OU_READER",
        "privateKey": pem,
        "database": "ANALYTICS",
        "warehouse": "COMPUTE_WH",
        "role": "READER_ROLE"
    })
    .to_string();

    let app = Router::new().route(
        "/api/v2/statements",
        post(|Json(body): Json<Value>| async move {
            let stmt = body
                .get("statement")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if stmt.starts_with("SHOW TABLES") {
                return Json(json!({
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "schema_name" },
                            { "name": "name" },
                            { "name": "kind" },
                            { "name": "is_external" },
                            { "name": "rows" },
                            { "name": "bytes" }
                        ]
                    },
                    "data": [
                        ["PUBLIC", "ORDERS", "TABLE", "N", "1250", "65536"],
                        ["PUBLIC", "EXT_FEED", "TABLE", "Y", "50", "1024"]
                    ]
                }));
            }
            if stmt.starts_with("SHOW VIEWS") {
                return Json(json!({
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "schema_name" },
                            { "name": "name" },
                            { "name": "is_materialized" }
                        ]
                    },
                    "data": [["PUBLIC", "ACTIVE_ORDERS", "false"]]
                }));
            }
            if stmt.starts_with("SHOW COLUMNS") {
                return Json(json!({
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "table_name" },
                            { "name": "column_name" },
                            { "name": "data_type" }
                        ]
                    },
                    "data": [
                        ["ORDERS", "ID", "{\"type\":\"FIXED\",\"precision\":38,\"scale\":0,\"nullable\":false}"],
                        ["ORDERS", "AMOUNT", "{\"type\":\"FIXED\",\"precision\":10,\"scale\":2,\"nullable\":true}"],
                        ["ORDERS", "EMAIL", "{\"type\":\"TEXT\",\"length\":255,\"nullable\":true}"],
                        ["ORDERS", "SCORE", "{\"type\":\"REAL\",\"nullable\":true}"]
                    ]
                }));
            }
            if stmt.contains("OBJECT_DEPENDENCIES") {
                return Json(json!({
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "upstream_database" },
                            { "name": "upstream_schema" },
                            { "name": "upstream_table" },
                            { "name": "downstream_schema" },
                            { "name": "downstream_table" }
                        ]
                    },
                    "data": [["ANALYTICS", "PUBLIC", "ORDERS", "PUBLIC", "ACTIVE_ORDERS"]]
                }));
            }
            if stmt.contains("ACCESS_HISTORY") && stmt.contains("columnName") {
                return Json(json!({
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "upstream_object" },
                            { "name": "upstream_column" },
                            { "name": "downstream_object" },
                            { "name": "downstream_column" }
                        ]
                    },
                    "data": [["ANALYTICS.RAW.EVENTS", "EVENT_ID", "ANALYTICS.PUBLIC.ORDERS", "ID"]]
                }));
            }
            if stmt.contains("ACCESS_HISTORY") && stmt.contains("QUERY_HISTORY") {
                return Json(json!({
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "job_key" },
                            { "name": "object_name" }
                        ]
                    },
                    "data": [["job-sf-1", "ANALYTICS.PUBLIC.ORDERS"]]
                }));
            }
            if stmt.contains("ACCESS_HISTORY") {
                return Json(json!({
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "upstream_object" },
                            { "name": "downstream_object" },
                            { "name": "seconds_since_seen" },
                            { "name": "seen_by" }
                        ]
                    },
                    "data": [["ANALYTICS.RAW.EVENTS", "ANALYTICS.PUBLIC.ORDERS", "120", "ETL_USER"]]
                }));
            }
            if stmt.contains("QUERY_ATTRIBUTION_HISTORY") {
                return Json(json!({
                    "resultSetMetaData": {
                        "rowType": [
                            { "name": "job_key" },
                            { "name": "query_tag" },
                            { "name": "user_name" },
                            { "name": "warehouse_name" },
                            { "name": "runs" },
                            { "name": "failed_runs" },
                            { "name": "credits" },
                            { "name": "seconds_since_last_run" }
                        ]
                    },
                    "data": [["job-sf-1", "{\"team\":\"analytics\"}", "DBT_BOT", "TRANSFORM_WH", "4", "1", "2.5", "300"]]
                }));
            }
            Json(json!({
                "resultSetMetaData": { "rowType": [{ "name": "value" }] },
                "data": [["1250"]]
            }))
        }),
    );

    let addr = serve(app).await?;
    let work =
        work_with_row_count_check("snowflake", "SELECT COUNT(*) AS value FROM PUBLIC.ORDERS");
    let snap = collect_snowflake_with_base_url(
        &conn_json,
        &format!("http://{addr}"),
        &work,
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
    )
    .await?;

    assert!(
        !snap.tables.iter().any(|t| t.name == "EXT_FEED"),
        "Snowflake external tables must be excluded on the probe too"
    );
    let orders = snap
        .tables
        .iter()
        .find(|t| t.name == "ORDERS")
        .ok_or("ORDERS missing")?;
    let cols = orders.columns.as_ref().ok_or("columns missing")?;
    let col_types: Vec<(&str, &str)> = cols
        .iter()
        .map(|c| (c.name.as_str(), c.data_type.as_str()))
        .collect();
    assert_eq!(
        col_types,
        vec![
            ("ID", "NUMBER(38,0)"),
            ("AMOUNT", "NUMBER(10,2)"),
            ("EMAIL", "VARCHAR(255)"),
            ("SCORE", "FLOAT"),
        ]
    );

    let edges = snap.lineage.as_ref().ok_or("lineage missing")?;
    assert!(edges
        .iter()
        .any(|e| e.source == "View Definition" && e.downstream_table == "ACTIVE_ORDERS"));
    let q_edge = edges
        .iter()
        .find(|e| e.source == "Query History" && e.downstream_table == "ORDERS")
        .ok_or("missing Snowflake query history edge")?;
    assert_eq!(q_edge.upstream_schema, "RAW");
    assert_eq!(q_edge.upstream_table, "EVENTS");
    assert_eq!(q_edge.seen_by.as_deref(), Some("ETL_USER"));
    assert_eq!(q_edge.column_mappings.len(), 1);
    assert_eq!(q_edge.column_mappings[0].upstream_column, "EVENT_ID");
    assert_eq!(q_edge.column_mappings[0].downstream_column, "ID");

    let spend = snap.spend.as_ref().ok_or("spend missing")?;
    assert_eq!(spend.len(), 1);
    assert_eq!(spend[0].job_key, "job-sf-1");
    assert_eq!(spend[0].credits, Some(2.5));
    assert_eq!(spend[0].team.as_deref(), Some("analytics"));
    assert_eq!(spend[0].written_tables.len(), 1);
    assert_eq!(spend[0].written_tables[0].table, "ORDERS");
    Ok(())
}

#[tokio::test]
async fn bigquery_probe_collects_view_lineage_query_lineage_and_spend() -> TestResult {
    let pem = generate_test_rsa_pkcs8_pem()?;
    let sa_json = json!({
        "client_email": "ou-reader@my-gcp-project.iam.gserviceaccount.com",
        "private_key": pem
    })
    .to_string();
    let conn_json = json!({
        "projectId": "my-gcp-project",
        "dataset": "warehouse",
        "location": "US",
        "serviceAccountJson": sa_json
    })
    .to_string();

    let app = Router::new()
        .route(
            "/token",
            post(|| async { Json(json!({ "access_token": "tok", "expires_in": 3600 })) }),
        )
        .route(
            "/bigquery/v2/projects/{project}/queries",
            post(|Json(body): Json<Value>| async move {
                let q = body
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if q.contains("__TABLES__") {
                    return Json(json!({
                        "jobComplete": true,
                        "schema": {
                            "fields": [
                                { "name": "table_id" },
                                { "name": "type" },
                                { "name": "row_count" },
                                { "name": "size_bytes" },
                                { "name": "seconds_since_change" }
                            ]
                        },
                        "rows": [
                            { "f": [{ "v": "orders" }, { "v": "1" }, { "v": "100" }, { "v": "2048" }, { "v": "60" }] },
                            { "f": [{ "v": "orders_view" }, { "v": "2" }, { "v": null }, { "v": null }, { "v": null }] }
                        ]
                    }));
                }
                if q.contains("INFORMATION_SCHEMA.COLUMNS") {
                    return Json(json!({
                        "jobComplete": true,
                        "schema": {
                            "fields": [
                                { "name": "table_name" },
                                { "name": "column_name" },
                                { "name": "data_type" },
                                { "name": "is_nullable" },
                                { "name": "ordinal_position" }
                            ]
                        },
                        "rows": [{ "f": [{ "v": "orders" }, { "v": "id" }, { "v": "INT64" }, { "v": "NO" }, { "v": "1" }] }]
                    }));
                }
                if q.contains("INFORMATION_SCHEMA.VIEWS") {
                    return Json(json!({
                        "jobComplete": true,
                        "schema": {
                            "fields": [
                                { "name": "table_name" },
                                { "name": "view_definition" }
                            ]
                        },
                        "rows": [{
                            "f": [
                                { "v": "orders_view" },
                                { "v": "SELECT * FROM lab-main-1.warehouse.orders # ignore fake.ghost" }
                            ]
                        }]
                    }));
                }
                if q.contains("INFORMATION_SCHEMA.JOBS") && q.contains("total_bytes_billed") {
                    return Json(json!({
                        "jobComplete": true,
                        "schema": {
                            "fields": [
                                { "name": "job_key" },
                                { "name": "user_name" },
                                { "name": "team" },
                                { "name": "runs" },
                                { "name": "failed_runs" },
                                { "name": "bytes_billed" },
                                { "name": "written_table" },
                                { "name": "seconds_since_last_run" }
                            ]
                        },
                        "rows": [{
                            "f": [
                                { "v": "bq-job-1" },
                                { "v": "etl@gcp.iam" },
                                { "v": "growth" },
                                { "v": "3" },
                                { "v": "0" },
                                { "v": "104857600" },
                                { "v": "orders" },
                                { "v": "180" }
                            ]
                        }]
                    }));
                }
                if q.contains("INFORMATION_SCHEMA.JOBS") && q.contains("referenced_tables") {
                    return Json(json!({
                        "jobComplete": true,
                        "schema": {
                            "fields": [
                                { "name": "upstream_database" },
                                { "name": "upstream_schema" },
                                { "name": "upstream_table" },
                                { "name": "downstream_schema" },
                                { "name": "downstream_table" },
                                { "name": "seconds_since_seen" },
                                { "name": "seen_by" }
                            ]
                        },
                        "rows": [{
                            "f": [
                                { "v": "my-gcp-project" },
                                { "v": "raw" },
                                { "v": "raw_events" },
                                { "v": "warehouse" },
                                { "v": "orders" },
                                { "v": "90" },
                                { "v": "etl@gcp.iam" }
                            ]
                        }]
                    }));
                }
                Json(json!({
                    "jobComplete": true,
                    "schema": { "fields": [{ "name": "value" }] },
                    "rows": [{ "f": [{ "v": "100" }] }]
                }))
            }),
        );

    let addr = serve(app).await?;
    let work = work_with_row_count_check(
        "bigquery",
        "SELECT COUNT(*) AS value FROM `my-gcp-project.warehouse.orders`",
    );
    let snap = collect_bigquery_with_endpoints(
        &conn_json,
        &format!("http://{addr}"),
        &format!("http://{addr}/token"),
        &work,
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
    )
    .await?;

    let edges = snap.lineage.as_ref().ok_or("lineage missing")?;
    assert!(edges.iter().any(|e| {
        e.source == "View Definition"
            && e.upstream_database.as_deref() == Some("lab-main-1")
            && e.upstream_table == "orders"
            && e.downstream_table == "orders_view"
    }));
    assert!(
        !edges.iter().any(|e| e.upstream_table == "ghost"),
        "BigQuery comment table must not appear in lineage"
    );
    assert!(edges.iter().any(|e| {
        e.source == "Query History"
            && e.upstream_schema == "raw"
            && e.upstream_table == "raw_events"
            && e.downstream_table == "orders"
    }));

    let spend = snap.spend.as_ref().ok_or("spend missing")?;
    assert_eq!(spend.len(), 1);
    assert_eq!(spend[0].job_key, "bq-job-1");
    assert_eq!(spend[0].bytes_billed, Some(104_857_600));
    assert_eq!(spend[0].written_tables.len(), 1);
    assert_eq!(spend[0].written_tables[0].table, "orders");
    Ok(())
}

#[tokio::test]
async fn databricks_probe_collects_query_lineage_last_reads_and_marks_partial_schema_errors(
) -> TestResult {
    let conn_json = json!({
        "host": "adb-123456.7.azuredatabricks.net",
        "token": "dapi-test-token",
        "catalog": "prod_cat",
        "warehouseId": "abc123456789"
    })
    .to_string();

    let app = Router::new()
        .route(
            "/api/2.1/unity-catalog/catalogs/{catalog}",
            get(|| async { Json(json!({ "name": "prod_cat" })) }),
        )
        .route(
            "/api/2.1/unity-catalog/schemas",
            get(|| async {
                Json(json!({ "schemas": [{ "name": "sales" }, { "name": "restricted" }] }))
            }),
        )
        .route(
            "/api/2.1/unity-catalog/tables",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                if q.get("schema_name").map(String::as_str) == Some("restricted") {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "message": "Permission denied on restricted" })),
                    )
                        .into_response();
                }
                Json(json!({
                    "tables": [
                        {
                            "schema_name": "sales",
                            "name": "orders",
                            "table_type": "MANAGED",
                            "properties": { "spark.sql.statistics.numRows": "300" },
                            "columns": [{ "name": "id", "type_text": "BIGINT", "nullable": false, "position": 0 }]
                        },
                        {
                            "schema_name": "sales",
                            "name": "orders_view",
                            "table_type": "VIEW",
                            "view_dependencies": {
                                "dependencies": [{ "table": { "table_full_name": "prod_cat.sales.orders" } }]
                            },
                            "columns": []
                        }
                    ]
                }))
                .into_response()
            }),
        )
        .route(
            "/api/2.0/sql/statements/",
            post(|Json(body): Json<Value>| async move {
                let sql = body
                    .get("statement")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if sql.contains("system.access.table_lineage") {
                    return Json(json!({
                        "statement_id": "stmt-lineage",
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
                            "data_array": [
                                [
                                    "prod_cat",
                                    "raw",
                                    "raw_orders",
                                    "prod_cat",
                                    "sales",
                                    "orders",
                                    "45",
                                    "spark_job"
                                ],
                                [
                                    "prod_cat",
                                    "sales",
                                    "orders",
                                    "prod_cat",
                                    "mart",
                                    "orders_daily",
                                    "30",
                                    "bi_job"
                                ]
                            ]
                        }
                    }));
                }
                Json(json!({
                    "statement_id": "stmt-check",
                    "status": { "state": "SUCCEEDED" },
                    "manifest": { "schema": { "columns": [{ "name": "value" }] } },
                    "result": { "data_array": [["300"]] }
                }))
            }),
        );

    let addr = serve(app).await?;
    let work =
        work_with_row_count_check("databricks", "SELECT COUNT(*) AS value FROM sales.orders");
    let snap = collect_databricks_with_base_url(
        &conn_json,
        &format!("http://{addr}"),
        &work,
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
    )
    .await?;

    assert!(
        !snap.is_complete,
        "schema 403 error must mark Databricks snapshot partial"
    );
    assert!(snap.warnings.iter().any(|w| w.contains("restricted")));
    let orders = snap
        .tables
        .iter()
        .find(|t| t.name == "orders")
        .ok_or("orders missing")?;
    assert_eq!(orders.seconds_since_read, Some(30));
    assert_eq!(orders.seconds_since_change, Some(45));
    let edges = snap.lineage.as_ref().ok_or("lineage missing")?;
    assert!(edges
        .iter()
        .any(|e| e.source == "View Definition" && e.downstream_table == "orders_view"));
    assert!(edges.iter().any(|e| {
        e.source == "Query History"
            && e.upstream_schema == "raw"
            && e.upstream_table == "raw_orders"
            && e.downstream_table == "orders"
            && e.seen_by.as_deref() == Some("spark_job")
    }));
    Ok(())
}

#[tokio::test]
async fn athena_probe_collects_glue_view_lineage() -> TestResult {
    let conn_json = json!({
        "region": "us-east-1",
        "accessKeyId": "AKIAIOSFODNN7EXAMPLE",
        "secretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        "database": "lakehouse",
        "workgroup": "primary",
        "outputLocation": "s3://results-bucket/athena/"
    })
    .to_string();

    let presto_payload = B64_STANDARD.encode(
        json!({
            "originalSql": "SELECT c.id FROM clicks c JOIN other_db.customers u ON c.uid = u.id"
        })
        .to_string(),
    );
    let view_original_text = format!("/* Presto View: {presto_payload} */");

    let app = Router::new().route(
        "/",
        post(move |headers: HeaderMap| {
            let view_text = view_original_text.clone();
            async move {
                let target = headers
                    .get("x-amz-target")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                match target {
                    "AWSGlue.GetDatabase" => Json(json!({ "Database": { "Name": "lakehouse" } })),
                    "AWSGlue.GetTables" => Json(json!({
                        "TableList": [
                            {
                                "Name": "clicks",
                                "DatabaseName": "lakehouse",
                                "TableType": "EXTERNAL_TABLE",
                                "StorageDescriptor": { "Columns": [{ "Name": "id", "Type": "string" }] }
                            },
                            {
                                "Name": "clicks_summary",
                                "DatabaseName": "lakehouse",
                                "TableType": "VIRTUAL_VIEW",
                                "ViewOriginalText": view_text
                            }
                        ]
                    })),
                    "AmazonAthena.StartQueryExecution" => {
                        Json(json!({ "QueryExecutionId": "qe-1" }))
                    }
                    "AmazonAthena.GetQueryExecution" => Json(json!({
                        "QueryExecution": { "Status": { "State": "SUCCEEDED" } }
                    })),
                    "AmazonAthena.GetQueryResults" => Json(json!({
                        "ResultSet": {
                            "ResultSetMetadata": { "ColumnInfo": [{ "Name": "value" }] },
                            "Rows": [
                                { "Data": [{ "VarCharValue": "value" }] },
                                { "Data": [{ "VarCharValue": "10" }] }
                            ]
                        }
                    })),
                    _ => Json(json!({})),
                }
            }
        }),
    );

    let addr = serve(app).await?;
    let endpoint = format!("http://{addr}/");
    let work =
        work_with_row_count_check("athena", "SELECT COUNT(*) AS value FROM lakehouse.clicks");
    let snap = collect_athena_with_endpoints(
        &conn_json,
        &endpoint,
        &endpoint,
        &work,
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
    )
    .await?;

    let edges = snap.lineage.as_ref().ok_or("lineage missing")?;
    assert!(edges.iter().any(|e| {
        e.source == "View Definition"
            && e.upstream_schema == "lakehouse"
            && e.upstream_table == "clicks"
            && e.downstream_table == "clicks_summary"
    }));
    assert!(edges.iter().any(|e| {
        e.source == "View Definition"
            && e.upstream_database.as_deref() == Some("other_db")
            && e.upstream_schema == "other_db"
            && e.upstream_table == "customers"
            && e.downstream_table == "clicks_summary"
    }));
    Ok(())
}

#[tokio::test]
async fn clickhouse_probe_collects_regular_view_mv_target_and_query_log_lineage() -> TestResult {
    let app = Router::new().route(
        "/",
        post(|body: String| async move {
            if body.contains("SELECT 1 AS reachable") {
                return Json(json!({ "data": [{ "reachable": 1 }] }));
            }
            if body.contains("FROM system.tables AS t") {
                return Json(json!({
                    "data": [
                        { "table_schema": "analytics", "table_name": "orders", "engine": "MergeTree", "total_rows": "50", "total_bytes": "2048", "parts_table": "orders", "write_count": "2" },
                        { "table_schema": "analytics", "table_name": "orders_mv", "engine": "MaterializedView", "total_rows": null, "total_bytes": null },
                        { "table_schema": "analytics", "table_name": "mv_dest", "engine": "MergeTree", "total_rows": "50", "total_bytes": "1024", "parts_table": "mv_dest", "write_count": "2" },
                        { "table_schema": "analytics", "table_name": "orders_summary", "engine": "View", "total_rows": null, "total_bytes": null }
                    ]
                }));
            }
            if body.contains("FROM system.part_log") || body.contains("FROM system.columns") {
                return Json(json!({ "data": [] }));
            }
            if body.contains("dependencies_table") {
                return Json(json!({ "data": [] }));
            }
            if body.contains("engine = 'MaterializedView'") {
                return Json(json!({
                    "data": [{
                        "database": "analytics",
                        "name": "orders_mv",
                        "definition": "CREATE MATERIALIZED VIEW analytics.orders_mv TO analytics.mv_dest AS SELECT * FROM analytics.orders"
                    }]
                }));
            }
            if body.contains("as_select") {
                return Json(json!({
                    "data": [{
                        "database": "analytics",
                        "name": "orders_summary",
                        "definition": "SELECT '-- not a comment', * FROM analytics.orders",
                        "is_truncated": 0
                    }]
                }));
            }
            if body.contains("FROM system.query_log") && body.contains("query_tables") {
                return Json(json!({
                    "data": [{
                        "query_text": "INSERT INTO analytics.orders SELECT * FROM analytics.raw_events",
                        "current_database": "analytics",
                        "query_tables": ["analytics.raw_events", "analytics.orders"],
                        "seconds_since_seen": 75,
                        "seen_by": "ingest_bot"
                    }]
                }));
            }
            Json(json!({ "data": [] }))
        }),
    );

    let addr = serve(app).await?;
    let conn_url = format!("http://reader:chpass@{addr}/analytics");
    let mut work = work_with_row_count_check("clickhouse", "SELECT 1 AS value");
    work.checks.clear();
    let snap = collect_table_health(
        "clickhouse",
        &conn_url,
        &work,
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
    )
    .await?;

    let edges = snap.lineage.as_ref().ok_or("lineage missing")?;
    assert!(edges.iter().any(|e| {
        e.source == "View Definition"
            && e.upstream_table == "orders"
            && e.downstream_table == "orders_summary"
    }));
    assert!(edges.iter().any(|e| {
        e.source == "View Definition"
            && e.upstream_table == "orders_mv"
            && e.downstream_table == "mv_dest"
    }));
    assert!(edges.iter().any(|e| {
        e.source == "Query History"
            && e.upstream_table == "raw_events"
            && e.downstream_table == "orders"
            && e.seen_by.as_deref() == Some("ingest_bot")
    }));
    Ok(())
}
