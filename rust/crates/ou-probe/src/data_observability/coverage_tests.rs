//! Behavioral coverage tests for `data_observability` (SQL Server, ClickHouse, Redshift,
//! PostgreSQL, MySQL, work parsing, target extraction, secret scrubbing, and failing-row masking).

use super::clickhouse::{
    collect_clickhouse, is_valid_clickhouse_database, is_valid_clickhouse_host, json_value_to_cell,
    parse_bool_flag, read_clickhouse_connection, read_clickhouse_kind, with_json_format,
};
use super::redshift::{
    collect_redshift, read_redshift_kind, read_redshift_size, redshift_tables_sql,
};
use super::sql_server::{
    collect_sql_server, parse_sql_server_connection_string, read_sql_server_kind,
    rewrite_mssql_params_to_tiberius,
};
use super::*;
use crate::monitors::sql::fakes::{self, script, Answer, FakeColumn};
use crate::monitors::sql::tls_tests::{over_tls, LET_IN};
use crate::test_support::localhost_policy;
use axum::{
    extract::Query,
    http::{HeaderMap, StatusCode},
    routing::post,
    Router,
};
use ou_data_source_reader::sql_server::tiberius_cell;
use ou_tls::testing::{Certificate, Speaks, TestError, Wanted};
use std::borrow::Cow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tiberius::numeric::Numeric;
use tiberius::time::{Date, DateTime2, DateTimeOffset, SmallDateTime, Time};
use tiberius::xml::XmlData;
use tiberius::ColumnData;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TDS_INT: [u8; 2] = [0x26, 4];
const TDS_NVARCHAR: [u8; 8] = [0xe7, 200, 0, 0x09, 0x04, 0xd0, 0x00, 0x34];

fn tds_int_cell(value: i32) -> Option<Vec<u8>> {
    let mut cell = vec![4];
    cell.extend_from_slice(&value.to_le_bytes());
    Some(cell)
}

fn tds_null_int() -> Option<Vec<u8>> {
    Some(vec![0])
}

fn tds_text_cell(text: &str) -> Option<Vec<u8>> {
    let units = text
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let mut cell = (units.len() as u16).to_le_bytes().to_vec();
    cell.extend(units);
    Some(cell)
}

fn pg_text(s: &str) -> Option<Vec<u8>> {
    Some(s.as_bytes().to_vec())
}

fn sample_work(engine: &str) -> DataObservabilityProbeStoreWork {
    let check_ok = Uuid::new_v4().to_string();
    let check_fail = Uuid::new_v4().to_string();
    let check_err = Uuid::new_v4().to_string();
    let mut masked = HashMap::new();
    masked.insert("email".to_string(), "email".to_string());
    DataObservabilityProbeStoreWork {
        data_store_id: "store-cov-1".to_string(),
        engine: Some(engine.to_string()),
        probe_connection_variable: "APP_DB_URL".to_string(),
        max_tables: 50,
        max_columns: 200,
        exclusions: vec!["ignored_schema".to_string()],
        checks: vec![
            PlannedDataCheck {
                check_id: check_ok,
                check_type: "NullCount".to_string(),
                is_segmented: false,
                sql: "SELECT 0 AS value -- CHECK_OK".to_string(),
                params: vec!["p".to_string()],
                limits: None,
                sample: Some(PlannedCheckSample {
                    sql: "SELECT 1 -- SAMPLE_UNUSED".to_string(),
                    params: Vec::new(),
                    masked_columns: HashMap::new(),
                }),
            },
            PlannedDataCheck {
                check_id: check_fail,
                check_type: "NullCount".to_string(),
                is_segmented: false,
                sql: "SELECT 3 AS value -- CHECK_FAIL".to_string(),
                params: vec!["x".to_string()],
                limits: None,
                sample: Some(PlannedCheckSample {
                    sql: "SELECT email, ssn FROM users -- SAMPLE_FAIL".to_string(),
                    params: vec!["y".to_string()],
                    masked_columns: masked,
                }),
            },
            PlannedDataCheck {
                check_id: check_err,
                check_type: "NullCount".to_string(),
                is_segmented: false,
                sql: "SELECT 1 -- CHECK_ERR".to_string(),
                params: Vec::new(),
                limits: None,
                sample: None,
            },
        ],
        freshness_reads: vec![
            PlannedFreshnessRead {
                table_key: "dbo.orders".to_string(),
                sql: Some("SELECT updated_at AS value -- FRESH_OK".to_string()),
                params: vec!["a".to_string()],
                limits: None,
            },
            PlannedFreshnessRead {
                table_key: "dbo.noop".to_string(),
                sql: None,
                params: Vec::new(),
                limits: None,
            },
            PlannedFreshnessRead {
                table_key: "dbo.broken".to_string(),
                sql: Some("SELECT updated_at AS value -- FRESH_ERR".to_string()),
                params: Vec::new(),
                limits: None,
            },
        ],
        wait_when_busy: true,
        query_history_lookback_in_seconds: 3600,
        watched_tables: Vec::new(),
        skipped_tables: None,
    }
}

// ============================================================================
// 1. SQL Server (`sql_server.rs`): parsing, param rewriting, cells, & full TDS collect
// ============================================================================

#[test]
fn sql_server_parsers_param_rewriter_and_tiberius_cells_cover_all_variants() -> TestResult {
    assert!(parse_sql_server_connection_string("   ").is_err());
    assert!(parse_sql_server_connection_string("Database=app;User Id=sa").is_err());

    let jdbc = parse_sql_server_connection_string(
        "jdbc:sqlserver://db.internal:1435;databaseName=orders;user=ro;password=pw;encrypt=false;trustServerCertificate=true",
    )?;
    assert_eq!(jdbc.server, "db.internal");
    assert_eq!(jdbc.port, 1435);
    assert_eq!(jdbc.database.as_deref(), Some("orders"));
    assert!(!jdbc.encrypt);
    assert!(jdbc.trust_server_certificate);

    let jdbc_default = parse_sql_server_connection_string("jdbc:mssql://db2.internal;database=d")?;
    assert_eq!(jdbc_default.port, 1433);
    assert!(jdbc_default.encrypt);

    let url_cfg = parse_sql_server_connection_string(
        "mssql://sa:p%40ss@db3.internal:1440/billing?encrypt=false&trustServerCertificate=true",
    )?;
    assert_eq!(url_cfg.user.as_deref(), Some("sa"));
    assert_eq!(url_cfg.password.as_deref(), Some("p@ss"));
    assert_eq!(url_cfg.database.as_deref(), Some("billing"));

    let url_qdb = parse_sql_server_connection_string(
        "sqlserver://sa:pw@db4.internal/?databaseName=analytics",
    )?;
    assert_eq!(url_qdb.database.as_deref(), Some("analytics"));

    let ado_comma = parse_sql_server_connection_string(
        "Server=tcp:sql1.local,1450;Database=crm;User Id=reader;Password='s1';Encrypt=no;Trust Server Certificate=yes",
    )?;
    assert_eq!(ado_comma.server, "sql1.local");
    assert_eq!(ado_comma.port, 1450);
    assert!(!ado_comma.encrypt);
    assert!(ado_comma.trust_server_certificate);

    let ado_colon = parse_sql_server_connection_string(
        "Data Source=TCP:sql2.local:1451;Initial Catalog=ops;UID=u;PWD=\"s2\"",
    )?;
    assert_eq!(ado_colon.port, 1451);
    let ado_plain = parse_sql_server_connection_string("Address=sql3.local;User=u")?;
    assert_eq!(ado_plain.port, 1433);

    // Param rewriting outside single-quoted literals only
    assert_eq!(rewrite_mssql_params_to_tiberius("SELECT 1", 0), "SELECT 1");
    assert_eq!(
        rewrite_mssql_params_to_tiberius(
            "SELECT @p0, @P1, '@p0', @p0_col, @p9 FROM t WHERE a = @p0",
            2
        ),
        "SELECT @P1, @P2, '@p0', @p0_col, @p9 FROM t WHERE a = @P1"
    );

    assert_eq!(
        read_sql_server_kind(&Cell::Text(" U ".to_string())),
        Some(asset_kind::TABLE)
    );
    assert_eq!(
        read_sql_server_kind(&Cell::Text("v".to_string())),
        Some(asset_kind::VIEW)
    );
    assert_eq!(read_sql_server_kind(&Cell::Text("P".to_string())), None);

    // Every `ColumnData` variant in `tiberius_cell`
    let guid = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    let samples = [
        ColumnData::U8(Some(5)),
        ColumnData::U8(None),
        ColumnData::I16(Some(-3)),
        ColumnData::I32(Some(42)),
        ColumnData::I64(Some(999)),
        ColumnData::F32(Some(1.5)),
        ColumnData::F64(Some(2.5)),
        ColumnData::Bit(Some(true)),
        ColumnData::String(Some(Cow::from("hello"))),
        ColumnData::Guid(Some(guid)),
        ColumnData::Binary(Some(Cow::from(vec![1u8, 2]))),
        ColumnData::Numeric(Some(Numeric::new_with_scale(1234, 2))),
        ColumnData::Xml(Some(Cow::Owned(XmlData::new("<a/>")))),
        ColumnData::DateTime(Some(tiberius::time::DateTime::new(45_304, 0))),
        ColumnData::SmallDateTime(Some(SmallDateTime::new(45_304, 60))),
        ColumnData::DateTime2(Some(DateTime2::new(Date::new(738_899), Time::new(0, 7)))),
        ColumnData::Date(Some(Date::new(738_899))),
        ColumnData::Time(Some(Time::new(3600 * 10_000_000, 7))),
        ColumnData::DateTimeOffset(Some(DateTimeOffset::new(
            DateTime2::new(Date::new(738_899), Time::new(0, 7)),
            60,
        ))),
        ColumnData::DateTimeOffset(None),
    ];
    for data in &samples {
        let _ = tiberius_cell(data);
    }
    assert!(matches!(
        tiberius_cell(&ColumnData::U8(Some(5))),
        Cell::Int(5)
    ));
    assert!(matches!(tiberius_cell(&ColumnData::U8(None)), Cell::Null));

    Ok(())
}

#[tokio::test]
async fn sql_server_collect_runs_full_primary_and_busy_replica_fallback_paths() -> TestResult {
    // 1. Primary SQL Server: tables + views + stats + sys_info + columns + view lineage + checks + sample + freshness!
    let now_str = Utc::now().to_rfc3339();
    let srv1 = fakes::sql_server(script(vec![
        (
            "sql_expression_dependencies",
            Answer::Rows(
                vec![
                    FakeColumn::tds("downstream_schema", &TDS_NVARCHAR),
                    FakeColumn::tds("downstream_table", &TDS_NVARCHAR),
                    FakeColumn::tds("upstream_schema", &TDS_NVARCHAR),
                    FakeColumn::tds("upstream_table", &TDS_NVARCHAR),
                ],
                vec![vec![
                    tds_text_cell("dbo"),
                    tds_text_cell("orders_v"),
                    tds_text_cell("dbo"),
                    tds_text_cell("orders"),
                ]],
            ),
        ),
        (
            "o.type IN ('U', 'V')",
            Answer::Rows(
                vec![
                    FakeColumn::tds("table_schema", &TDS_NVARCHAR),
                    FakeColumn::tds("table_name", &TDS_NVARCHAR),
                    FakeColumn::tds("object_type", &TDS_NVARCHAR),
                    FakeColumn::tds("estimated_rows", &TDS_INT),
                ],
                vec![
                    vec![
                        tds_text_cell("dbo"),
                        tds_text_cell("orders"),
                        tds_text_cell("U"),
                        tds_int_cell(120),
                    ],
                    vec![
                        tds_text_cell("dbo"),
                        tds_text_cell("orders_v"),
                        tds_text_cell("V"),
                        tds_null_int(),
                    ],
                    vec![
                        tds_text_cell("dbo"),
                        tds_text_cell("skip_proc"),
                        tds_text_cell("P"),
                        tds_null_int(),
                    ],
                ],
            ),
        ),
        (
            "DATABASEPROPERTYEX",
            Answer::Rows(
                vec![FakeColumn::tds("updateability", &TDS_NVARCHAR)],
                vec![vec![tds_text_cell("READ_WRITE")]],
            ),
        ),
        (
            "dm_db_partition_stats",
            Answer::Rows(
                vec![
                    FakeColumn::tds("table_schema", &TDS_NVARCHAR),
                    FakeColumn::tds("table_name", &TDS_NVARCHAR),
                    FakeColumn::tds("size_bytes", &TDS_INT),
                    FakeColumn::tds("seconds_since_change", &TDS_INT),
                    FakeColumn::tds("write_count", &TDS_INT),
                    FakeColumn::tds("read_count", &TDS_INT),
                    FakeColumn::tds("seconds_since_read", &TDS_INT),
                ],
                vec![vec![
                    tds_text_cell("dbo"),
                    tds_text_cell("orders"),
                    tds_int_cell(16384),
                    tds_int_cell(30),
                    tds_int_cell(7),
                    tds_int_cell(19),
                    tds_int_cell(10),
                ]],
            ),
        ),
        (
            "dm_os_sys_info",
            Answer::Rows(
                vec![FakeColumn::tds("seconds", &TDS_INT)],
                vec![vec![tds_int_cell(86400)]],
            ),
        ),
        (
            "INFORMATION_SCHEMA.COLUMNS",
            Answer::Rows(
                vec![
                    FakeColumn::tds("table_schema", &TDS_NVARCHAR),
                    FakeColumn::tds("table_name", &TDS_NVARCHAR),
                    FakeColumn::tds("column_name", &TDS_NVARCHAR),
                    FakeColumn::tds("data_type", &TDS_NVARCHAR),
                    FakeColumn::tds("is_nullable", &TDS_NVARCHAR),
                    FakeColumn::tds("ordinal_position", &TDS_INT),
                ],
                vec![vec![
                    tds_text_cell("dbo"),
                    tds_text_cell("orders"),
                    tds_text_cell("email"),
                    tds_text_cell("nvarchar(255)"),
                    tds_text_cell("NO"),
                    tds_int_cell(1),
                ]],
            ),
        ),
        (
            "dm_os_schedulers",
            Answer::Rows(
                vec![
                    FakeColumn::tds("waiting", &TDS_INT),
                    FakeColumn::tds("schedulers", &TDS_INT),
                ],
                vec![vec![tds_int_cell(1), tds_int_cell(4)]],
            ),
        ),
        (
            "CHECK_OK",
            Answer::Rows(
                vec![FakeColumn::tds("value", &TDS_INT)],
                vec![vec![tds_int_cell(0)]],
            ),
        ),
        (
            "CHECK_FAIL",
            Answer::Rows(
                vec![FakeColumn::tds("value", &TDS_INT)],
                vec![vec![tds_int_cell(3)]],
            ),
        ),
        (
            "SAMPLE_FAIL",
            Answer::Rows(
                vec![
                    FakeColumn::tds("email", &TDS_NVARCHAR),
                    FakeColumn::tds("ssn", &TDS_NVARCHAR),
                ],
                vec![vec![
                    tds_text_cell("alice@example.com"),
                    tds_text_cell("123-45-6789"),
                ]],
            ),
        ),
        (
            "CHECK_ERR",
            Answer::Error("50000".to_string(), "check syntax boom".to_string()),
        ),
        (
            "FRESH_OK",
            Answer::Rows(
                vec![FakeColumn::tds("value", &TDS_NVARCHAR)],
                vec![vec![tds_text_cell(&now_str)]],
            ),
        ),
        (
            "FRESH_ERR",
            Answer::Error("50001".to_string(), "freshness denied".to_string()),
        ),
    ]))
    .await?;

    let conn_str = format!(
        "mssql://sa:supersecretpw@127.0.0.1:{}/app?encrypt=false",
        srv1.addr.port()
    );
    let work = sample_work("sqlserver");
    let secrets = connection_secrets(&conn_str);
    let policy = default_data_observability_ssrf_policy();
    let snap = collect_sql_server(&conn_str, &work, &secrets, &policy).await?;
    assert_eq!(snap.engine, "sqlserver");
    assert_eq!(snap.tables.len(), 2);
    assert_eq!(snap.seconds_since_stats_reset, Some(86400));
    assert_eq!(snap.lineage.as_ref().map(Vec::len), Some(1));
    let checks = snap
        .check_results
        .as_ref()
        .ok_or("expected check results")?;
    assert_eq!(checks.len(), 3);
    assert_eq!(checks[0].failing_rows.as_ref().map(Vec::len), Some(0));
    assert_eq!(
        checks[1].failing_rows.as_ref().map(Vec::len),
        Some(1),
        "checks[1]={:?}, stmts={:?}",
        checks[1],
        srv1.statements()
    );
    assert!(checks[2].error.is_some());
    assert!(snap.warnings.iter().any(|w| w.contains("freshness column")));

    // 2. READ_ONLY replica + stats permission failure + lineage error + busy schedulers skipping checks!
    let srv2 = fakes::sql_server(script(vec![
        (
            "sql_expression_dependencies",
            Answer::Error("297".to_string(), "lineage denied".to_string()),
        ),
        (
            "o.type IN ('U', 'V')",
            Answer::Rows(
                vec![
                    FakeColumn::tds("table_schema", &TDS_NVARCHAR),
                    FakeColumn::tds("table_name", &TDS_NVARCHAR),
                    FakeColumn::tds("object_type", &TDS_NVARCHAR),
                    FakeColumn::tds("estimated_rows", &TDS_INT),
                ],
                vec![vec![
                    tds_text_cell("dbo"),
                    tds_text_cell("orders"),
                    tds_text_cell("U"),
                    tds_int_cell(10),
                ]],
            ),
        ),
        (
            "DATABASEPROPERTYEX",
            Answer::Rows(
                vec![FakeColumn::tds("updateability", &TDS_NVARCHAR)],
                vec![vec![tds_text_cell("READ_ONLY")]],
            ),
        ),
        (
            "dm_db_partition_stats",
            Answer::Error("297".to_string(), "VIEW DATABASE STATE denied".to_string()),
        ),
        ("INFORMATION_SCHEMA.COLUMNS", Answer::Rows(vec![], vec![])),
        (
            "dm_os_schedulers",
            Answer::Rows(
                vec![
                    FakeColumn::tds("waiting", &TDS_INT),
                    FakeColumn::tds("schedulers", &TDS_INT),
                ],
                vec![vec![tds_int_cell(12), tds_int_cell(4)]],
            ),
        ),
    ]))
    .await?;
    let conn_str2 = format!(
        "mssql://sa:pw@127.0.0.1:{}/app?encrypt=false",
        srv2.addr.port()
    );
    let snap2 = collect_sql_server(&conn_str2, &work, &[], &policy).await?;
    assert!(snap2.check_results.is_none());
    assert!(snap2.warnings.iter().any(|w| w.contains("read replica")));
    assert!(snap2
        .warnings
        .iter()
        .any(|w| w.contains("VIEW DATABASE STATE")));
    assert!(snap2.warnings.iter().any(|w| w.contains("looked busy")));

    Ok(())
}

// ============================================================================
// 2. Redshift (`redshift.rs`), PostgreSQL & MySQL (`data_observability.rs`)
// ============================================================================

#[tokio::test]
async fn redshift_postgres_and_mysql_collectors_cover_fallbacks_checks_and_freshness() -> TestResult
{
    assert_eq!(
        read_redshift_kind(&Cell::Text("BASE TABLE".to_string())),
        Some(asset_kind::TABLE)
    );
    assert_eq!(
        read_redshift_kind(&Cell::Text("VIEW".to_string())),
        Some(asset_kind::VIEW)
    );
    assert_eq!(read_redshift_kind(&Cell::Text("OTHER".to_string())), None);
    assert_eq!(read_redshift_size(&Cell::Int(4)), Some(4 * 1024 * 1024));
    assert!(redshift_tables_sql(true).contains("svv_table_info"));
    assert!(!redshift_tables_sql(false).contains("svv_table_info"));

    // Fake PG wire server answering Redshift queries (including svv_table_info fallback, stl failure, checks, freshness, lineage)
    let now_str = Utc::now().to_rfc3339();
    let rs_srv = fakes::postgres(script(vec![
        (
            "svv_table_info",
            Answer::Error(
                "42501".to_string(),
                "permission denied for svv_table_info".to_string(),
            ),
        ),
        (
            "FROM svv_tables",
            Answer::Rows(
                vec![
                    FakeColumn::pg("table_schema", 25),
                    FakeColumn::pg("table_name", 25),
                    FakeColumn::pg("table_type", 25),
                    FakeColumn::pg("estimated_rows", 20),
                    FakeColumn::pg("size_blocks", 20),
                ],
                vec![
                    vec![
                        pg_text("dbo"),
                        pg_text("orders"),
                        pg_text("BASE TABLE"),
                        pg_text("50"),
                        pg_text("2"),
                    ],
                    vec![
                        pg_text("dbo"),
                        pg_text("orders_v"),
                        pg_text("VIEW"),
                        None,
                        None,
                    ],
                ],
            ),
        ),
        (
            "stl_insert UNION ALL",
            Answer::Error("42501".to_string(), "syslog restricted".to_string()),
        ),
        (
            "FROM stl_scan s",
            Answer::Rows(
                vec![
                    FakeColumn::pg("table_schema", 25),
                    FakeColumn::pg("table_name", 25),
                    FakeColumn::pg("seconds", 20),
                ],
                vec![vec![pg_text("dbo"), pg_text("orders"), pg_text("15")]],
            ),
        ),
        (
            "FROM svv_columns",
            Answer::Rows(
                vec![
                    FakeColumn::pg("table_schema", 25),
                    FakeColumn::pg("table_name", 25),
                    FakeColumn::pg("column_name", 25),
                    FakeColumn::pg("data_type", 25),
                    FakeColumn::pg("is_nullable", 25),
                    FakeColumn::pg("ordinal_position", 23),
                ],
                vec![vec![
                    pg_text("dbo"),
                    pg_text("orders"),
                    pg_text("id"),
                    pg_text("integer"),
                    pg_text("NO"),
                    pg_text("1"),
                ]],
            ),
        ),
        (
            "pg_depend",
            Answer::Rows(
                vec![
                    FakeColumn::pg("downstream_schema", 25),
                    FakeColumn::pg("downstream_table", 25),
                    FakeColumn::pg("upstream_schema", 25),
                    FakeColumn::pg("upstream_table", 25),
                ],
                vec![vec![
                    pg_text("dbo"),
                    pg_text("orders_v"),
                    pg_text("dbo"),
                    pg_text("orders"),
                ]],
            ),
        ),
        (
            "DATEADD(second",
            Answer::Rows(
                vec![
                    FakeColumn::pg("upstream_schema", 25),
                    FakeColumn::pg("upstream_table", 25),
                    FakeColumn::pg("downstream_schema", 25),
                    FakeColumn::pg("downstream_table", 25),
                    FakeColumn::pg("seconds_since_seen", 20),
                    FakeColumn::pg("seen_by", 25),
                ],
                vec![vec![
                    pg_text("dbo"),
                    pg_text("raw_events"),
                    pg_text("dbo"),
                    pg_text("orders"),
                    pg_text("60"),
                    pg_text("etl_user"),
                ]],
            ),
        ),
        (
            "CHECK_OK",
            Answer::Rows(vec![FakeColumn::pg("value", 20)], vec![vec![pg_text("0")]]),
        ),
        (
            "CHECK_FAIL",
            Answer::Rows(vec![FakeColumn::pg("value", 20)], vec![vec![pg_text("2")]]),
        ),
        (
            "SAMPLE_FAIL",
            Answer::Rows(
                vec![FakeColumn::pg("email", 25)],
                vec![vec![pg_text("bob@example.com")]],
            ),
        ),
        (
            "CHECK_ERR",
            Answer::Error("42601".to_string(), "bad sql".to_string()),
        ),
        (
            "FRESH_OK",
            Answer::Rows(
                vec![FakeColumn::pg("value", 25)],
                vec![vec![pg_text(&now_str)]],
            ),
        ),
        (
            "FRESH_ERR",
            Answer::Error("42501".to_string(), "freshness error".to_string()),
        ),
    ]))
    .await?;

    let rs_url = format!(
        "redshift://user:rs_pass@127.0.0.1:{}/analytics",
        rs_srv.addr.port()
    );
    let rs_work = sample_work("redshift");
    let policy = default_data_observability_ssrf_policy();
    let rs_snap =
        collect_redshift(&rs_url, &rs_work, &connection_secrets(&rs_url), &policy).await?;
    assert_eq!(rs_snap.engine, "redshift");
    assert_eq!(rs_snap.tables.len(), 2);
    assert!(rs_snap
        .warnings
        .iter()
        .any(|w| w.contains("svv_table_info")));
    assert!(rs_snap.warnings.iter().any(|w| w.contains("stl views")));
    assert!(rs_snap.lineage.as_ref().is_some_and(|l| l.len() == 2));

    // Also test `collect_store` error paths: invalid var, missing var, unknown engine, unsupported engine
    let cas = TrustedCas::default();
    let bad_var = collect_store(
        &json!({ "dataStoreId": "s1", "engine": "postgresql", "probeConnectionVariable": "PROBE_SECRET" }),
        &|_| Some("postgres://u:p@127.0.0.1:5432/db".to_string()),
        &cas,
    )
    .await
    .ok_or("expected bad var report")?;
    assert!(bad_var
        .error
        .as_deref()
        .is_some_and(|e| e.contains("does not read")));

    let missing_var = collect_store(
        &json!({ "storeId": "s2", "kind": "PostgreSQL", "connectionEnvVar": "MY_DB_URL" }),
        &|_| None,
        &cas,
    )
    .await
    .ok_or("expected missing var report")?;
    assert!(missing_var
        .error
        .as_deref()
        .is_some_and(|e| e.contains("no environment variable")));

    let unknown_engine = collect_store(
        &json!({ "id": "s3", "probeConnectionVariable": "MY_DB_URL" }),
        &|_| Some("opaque-connection-string".to_string()),
        &cas,
    )
    .await
    .ok_or("expected unknown engine report")?;
    assert!(unknown_engine
        .error
        .as_deref()
        .is_some_and(|e| e.contains("determine the database engine")));

    // Oracle is now wired (all 12 engines supported), so a cloud-IMDS target is refused by SSRF
    // (never "not yet supported") and its password is scrubbed.
    let oracle_ssrf = collect_store(
        &json!({ "dataStoreId": "s4", "engine": "oracle", "probeConnectionVariable": "MY_DB_URL" }),
        &|_| Some("oracle://u:SecretOraclePw99@169.254.169.254:1521/ORCL".to_string()),
        &cas,
    )
    .await
    .ok_or("expected oracle ssrf report")?;
    let oracle_err = oracle_ssrf.error.as_deref().unwrap_or_default();
    assert!(
        oracle_err.contains("SSRF") && !oracle_err.contains("SecretOraclePw99"),
        "expected SSRF refusal with scrubbed password, got: {oracle_err}"
    );

    // Target parsing, secrets, lineage rows, work parsing edge cases
    assert!(read_connection_target("postgresql", "").is_none());
    let libpq_target = read_connection_target(
        "postgresql",
        "host='pg.internal' port=5432 dbname=prod user=ro password=secret",
    )
    .ok_or("expected libpq target")?;
    assert_eq!(libpq_target.host.as_deref(), Some("pg.internal"));
    assert_eq!(libpq_target.database_name.as_deref(), Some("prod"));
    assert_eq!(libpq_target.port, Some(5432));
    assert!(read_connection_target("clickhouse", "http://u:p@ch.local:8123/analytics").is_some());
    assert!(
        read_connection_target("sqlserver", "Server=sql.local\\SQLEXPRESS,1433;Database=db")
            .is_some()
    );

    let json_secrets =
        connection_secrets(r#"{"password":"top\"secret","nested":[{"apiToken":"tok12345"}]}"#);
    assert!(json_secrets.iter().any(|s| s == "tok12345"));
    assert_eq!(
        infer_engine_from_connection_string("mariadb://u:p@h/db"),
        Some("mysql")
    );
    assert_eq!(
        infer_engine_from_connection_string("redshift://u:p@h/db"),
        Some("redshift")
    );
    assert_eq!(
        infer_engine_from_connection_string("Server=h;Database=d"),
        Some("sqlserver")
    );
    assert_eq!(
        infer_engine_from_connection_string("host=h dbname=d"),
        Some("postgresql")
    );
    assert_eq!(
        infer_engine_from_connection_string("clickhouse://h:8123/db"),
        Some("clickhouse")
    );
    assert!(collector_engine_of_kind(Some("Oracle")).is_some());
    assert!(collector_engine_of_kind(Some("Databricks")).is_some());
    assert!(collector_engine_of_kind(Some("Unknown")).is_none());

    let self_and_cross = read_lineage_rows(
        &[
            Row {
                cells: vec![
                    ("upstream_schema".to_string(), Cell::Text("s".to_string())),
                    ("upstream_table".to_string(), Cell::Text("t".to_string())),
                    ("downstream_schema".to_string(), Cell::Text("s".to_string())),
                    ("downstream_table".to_string(), Cell::Text("t".to_string())),
                ],
            },
            Row {
                cells: vec![
                    (
                        "upstream_database".to_string(),
                        Cell::Text("other_db".to_string()),
                    ),
                    ("upstream_schema".to_string(), Cell::Text("s".to_string())),
                    ("upstream_table".to_string(), Cell::Text("t".to_string())),
                    ("downstream_schema".to_string(), Cell::Text("s".to_string())),
                    ("downstream_table".to_string(), Cell::Text("t".to_string())),
                    ("seconds_since_seen".to_string(), Cell::Int(12)),
                    ("seen_by".to_string(), Cell::Text("analyst".to_string())),
                ],
            },
        ],
        QUERY_HISTORY_SOURCE,
    );
    assert_eq!(self_and_cross.len(), 1);
    assert_eq!(self_and_cross[0].seen_by.as_deref(), Some("analyst"));

    // Fake MySQL via collect_postgres_or_mysql (mariadb:// scheme)
    let mysql_srv = fakes::mysql(script(vec![
        (
            "information_schema.tables",
            Answer::Rows(
                vec![
                    FakeColumn::mysql("table_schema", 0xfd, 0, 0x21),
                    FakeColumn::mysql("table_name", 0xfd, 0, 0x21),
                    FakeColumn::mysql("table_type", 0xfd, 0, 0x21),
                    FakeColumn::mysql("estimated_rows", 0x08, 0, 0x21),
                ],
                vec![vec![
                    pg_text("app"),
                    pg_text("events"),
                    pg_text("BASE TABLE"),
                    pg_text("10"),
                ]],
            ),
        ),
        (
            "CHECK_OK",
            Answer::Rows(
                vec![FakeColumn::mysql("value", 0x08, 0, 0x21)],
                vec![vec![pg_text("0")]],
            ),
        ),
        (
            "CHECK_FAIL",
            Answer::Rows(
                vec![FakeColumn::mysql("value", 0x08, 0, 0x21)],
                vec![vec![pg_text("1")]],
            ),
        ),
        (
            "SAMPLE_FAIL",
            Answer::Rows(
                vec![FakeColumn::mysql("email", 0xfd, 0, 0x21)],
                vec![vec![pg_text("x@y.com")]],
            ),
        ),
        (
            "CHECK_ERR",
            Answer::Error("1064".to_string(), "syntax err".to_string()),
        ),
    ]))
    .await?;
    let my_url = format!("mariadb://root:pw@127.0.0.1:{}/app", mysql_srv.addr.port());
    let mut my_work = sample_work("mysql");
    for c in &mut my_work.checks {
        c.params.clear();
        if let Some(s) = c.sample.as_mut() {
            s.params.clear();
        }
    }
    for f in &mut my_work.freshness_reads {
        f.params.clear();
    }
    my_work.wait_when_busy = false;
    my_work.query_history_lookback_in_seconds = 0;
    let _ = collect_postgres_or_mysql(false, &my_url, &my_work, &[], &policy).await;

    Ok(())
}

/// The probe connects to the address it approved, and the certificate is for the name.
#[tokio::test]
async fn a_mysql_store_s_certificate_is_checked_for_its_name() -> Result<(), TestError> {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(Wanted {
        names: &["localhost"],
        ..Wanted::default()
    })?;
    let context = Speaks::Tls13.server(&certificate, None)?;
    let database = over_tls("MySQL", context).await?;
    let dir = tempfile::tempdir()?;
    let trusted = dir.path().join("root.pem");
    std::fs::write(&trusted, root.pem()?)?;
    let url = format!(
        "mysql://monitor@localhost:{}/app?ssl-mode=VERIFY_IDENTITY&ssl-ca={}",
        database.address.port(),
        trusted.display()
    );
    let (work, policy) = (sample_work("mysql"), localhost_policy());
    let read = collect_postgres_or_mysql(false, &url, &work, &[], &policy).await;
    let error = read.err().unwrap_or_default();
    assert!(error.contains(LET_IN), "{error}");
    Ok(())
}

// ============================================================================
// 3. ClickHouse (`clickhouse.rs`): connection parsing + HTTP client retries/fallbacks
// ============================================================================

#[tokio::test]
async fn an_answer_of_clickhouse_is_read_up_to_a_limit() -> TestResult {
    let app = Router::new().route(
        "/",
        post(|| async { format!("{}{}", " ".repeat(64 * 1024 * 1024), r#"{"data":[]}"#) }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://reader:chpass@{}/dbo", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let refused = collect_clickhouse(
        &url,
        &sample_work("clickhouse"),
        &connection_secrets(&url),
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
    )
    .await
    .err();
    assert_eq!(
        refused.as_deref(),
        Some("ClickHouse's answer while checking the connection was larger than 64\u{a0}MB, so it was not read.")
    );
    Ok(())
}

#[tokio::test]
async fn clickhouse_connection_parsing_and_http_collection_cover_fallbacks_and_errors() -> TestResult
{
    assert!(is_valid_clickhouse_host("[::1]"));
    assert!(!is_valid_clickhouse_host(""));
    assert!(!is_valid_clickhouse_host("bad host"));
    assert!(is_valid_clickhouse_database("analytics"));
    assert!(!is_valid_clickhouse_database("bad/db"));
    assert_eq!(parse_bool_flag(Some(&json!("yes"))), Some(true));
    assert_eq!(parse_bool_flag(Some(&json!("off"))), Some(false));
    assert_eq!(parse_bool_flag(Some(&json!(1))), Some(true));
    assert_eq!(parse_bool_flag(Some(&json!(0))), Some(false));
    assert_eq!(parse_bool_flag(Some(&json!("weird"))), None);
    assert!(with_json_format("SELECT 1; ").ends_with("FORMAT JSON"));

    assert!(read_clickhouse_connection("clickhouse://h:9000/db").is_err());
    assert!(read_clickhouse_connection("clickhouse://h:9440/db").is_err());
    assert!(read_clickhouse_connection("clickhouse://h:8123/bad%2Fdb").is_err());
    assert!(read_clickhouse_connection("not-a-url").is_err());
    let ch_json = read_clickhouse_connection(
        r#"{"host":"https://reader:pw@ch.internal:8443/logs","username":"override_u","secure":true}"#,
    )?;
    assert!(ch_json.secure);
    assert_eq!(ch_json.port, 8443);
    assert_eq!(ch_json.user, "reader");
    assert_eq!(ch_json.database.as_deref(), Some("logs"));
    let ch_plain = read_clickhouse_connection(
        r#"{"host":"ch.internal","port":8443,"username":"override_u","password":"pw","database":"logs","secure":true}"#,
    )?;
    assert_eq!(ch_plain.user, "override_u");
    assert_eq!(ch_plain.password, "pw");

    assert!(matches!(json_value_to_cell(&json!(null)), Cell::Null));
    assert!(matches!(json_value_to_cell(&json!(true)), Cell::Bool(true)));
    assert!(matches!(json_value_to_cell(&json!(-5)), Cell::Int(-5)));
    assert!(matches!(json_value_to_cell(&json!(1.5)), Cell::Float(_)));
    assert!(matches!(json_value_to_cell(&json!([1, 2])), Cell::Text(_)));

    assert_eq!(
        read_clickhouse_kind(
            &Cell::Text("Dictionary".to_string()),
            &Cell::Text("d".to_string())
        ),
        None
    );
    assert_eq!(
        read_clickhouse_kind(
            &Cell::Text("MergeTree".to_string()),
            &Cell::Text(".inner.mv".to_string())
        ),
        None
    );
    assert_eq!(
        read_clickhouse_kind(
            &Cell::Text("LiveView".to_string()),
            &Cell::Text("v".to_string())
        ),
        Some(asset_kind::VIEW)
    );
    assert_eq!(
        read_clickhouse_kind(
            &Cell::Text("MaterializedView".to_string()),
            &Cell::Text("mv".to_string())
        ),
        Some(asset_kind::MATERIALIZED_VIEW)
    );
    assert_eq!(
        read_clickhouse_kind(
            &Cell::Text("Kafka".to_string()),
            &Cell::Text("k".to_string())
        ),
        Some(asset_kind::FOREIGN_TABLE)
    );
    assert_eq!(
        read_clickhouse_kind(
            &Cell::Text("MergeTree".to_string()),
            &Cell::Text("t".to_string())
        ),
        Some(asset_kind::TABLE)
    );

    // Mock ClickHouse HTTP server:
    // - First query sees `readonly=2` and returns 403 "(READONLY)" -> client strips readonly & retries!
    // - `system.parts` fails 500 -> falls back to `system.tables` without parts + records warning!
    // - `system.part_log` succeeds, `system.query_log` fails (warning), `system.columns` succeeds, lineage succeeds, checks + freshness run!
    let now_str = Utc::now().to_rfc3339();
    let ping_calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/",
        post({
            let ping_calls = Arc::clone(&ping_calls);
            let now_str = now_str.clone();
            move |Query(params): Query<HashMap<String, String>>, body: String| {
                let ping_calls = Arc::clone(&ping_calls);
                let now_str = now_str.clone();
                async move {
                    if body.contains("SELECT 1 AS reachable") {
                        let n = ping_calls.fetch_add(1, Ordering::Relaxed);
                        if n == 0 && params.contains_key("readonly") {
                            return (
                                StatusCode::FORBIDDEN,
                                HeaderMap::new(),
                                "Code: 164. DB::Exception: Cannot modify 'readonly' setting in readonly mode (READONLY)".to_string(),
                            );
                        }
                        return (
                            StatusCode::OK,
                            HeaderMap::new(),
                            json!({ "data": [{ "reachable": 1 }] }).to_string(),
                        );
                    }
                    if body.contains("system.parts") {
                        return (
                            StatusCode::FORBIDDEN,
                            HeaderMap::new(),
                            "permission denied for system.parts".to_string(),
                        );
                    }
                    if body.contains("FROM system.tables") && body.contains("total_rows") {
                        return (
                            StatusCode::OK,
                            HeaderMap::new(),
                            json!({
                                "data": [
                                    { "table_schema": "dbo", "table_name": "orders", "engine": "MergeTree", "total_rows": "42", "total_bytes": "2048" },
                                    { "table_schema": "dbo", "table_name": "orders_mv", "engine": "MaterializedView", "total_rows": "10", "total_bytes": "512" },
                                    { "table_schema": "dbo", "table_name": "ext_s3", "engine": "S3", "total_rows": null, "total_bytes": null },
                                    { "table_schema": "dbo", "table_name": ".inner.mv", "engine": "MergeTree", "total_rows": "0", "total_bytes": "0" }
                                ]
                            })
                            .to_string(),
                        );
                    }
                    if body.contains("system.part_log") {
                        return (
                            StatusCode::OK,
                            HeaderMap::new(),
                            json!({ "data": [{ "table_schema": "dbo", "table_name": "orders", "seconds_since_change": 25 }] }).to_string(),
                        );
                    }
                    if body.contains("system.query_log") {
                        return (
                            StatusCode::FORBIDDEN,
                            HeaderMap::new(),
                            "query_log disabled".to_string(),
                        );
                    }
                    if body.contains("system.columns") {
                        return (
                            StatusCode::OK,
                            HeaderMap::new(),
                            json!({
                                "data": [{
                                    "table_schema": "dbo",
                                    "table_name": "orders",
                                    "column_name": "id",
                                    "data_type": "UInt64",
                                    "ordinal_position": 1,
                                    "is_nullable": "NO"
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if body.contains("dependencies_table") {
                        return (
                            StatusCode::OK,
                            HeaderMap::new(),
                            json!({
                                "data": [{
                                    "database": "dbo",
                                    "name": "orders",
                                    "dependencies_database": "[\"dbo\"]",
                                    "dependencies_table": "[\"orders_mv\"]"
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if body.contains("CHECK_OK") {
                        return (StatusCode::OK, HeaderMap::new(), json!({ "data": [{ "value": 0 }] }).to_string());
                    }
                    if body.contains("CHECK_FAIL") {
                        return (StatusCode::OK, HeaderMap::new(), json!({ "data": [{ "value": 2 }] }).to_string());
                    }
                    if body.contains("SAMPLE_FAIL") {
                        return (StatusCode::OK, HeaderMap::new(), json!({ "data": [{ "email": "ch@example.com" }] }).to_string());
                    }
                    if body.contains("CHECK_ERR") {
                        return (StatusCode::BAD_REQUEST, HeaderMap::new(), "check failed".to_string());
                    }
                    if body.contains("FRESH_OK") {
                        return (StatusCode::OK, HeaderMap::new(), json!({ "data": [{ "value": now_str }] }).to_string());
                    }
                    if body.contains("FRESH_ERR") {
                        return (StatusCode::BAD_REQUEST, HeaderMap::new(), "fresh failed".to_string());
                    }
                    (StatusCode::OK, HeaderMap::new(), json!({ "data": [] }).to_string())
                }
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let ch_url = format!("http://reader:chpass@127.0.0.1:{port}/dbo");
    let ch_work = sample_work("clickhouse");
    let cas = TrustedCas::default();
    let policy = default_data_observability_ssrf_policy();
    let snap = collect_clickhouse(
        &ch_url,
        &ch_work,
        &connection_secrets(&ch_url),
        &cas,
        &policy,
    )
    .await?;
    assert_eq!(snap.engine, "clickhouse");
    assert_eq!(snap.tables.len(), 3);
    assert!(snap.warnings.iter().any(|w| w.contains("system.parts")));
    assert!(snap.warnings.iter().any(|w| w.contains("system.query_log")));
    assert!(snap.check_results.as_ref().is_some_and(|c| c.len() == 3));

    // Also test ClickHouse 302 redirect refusal & invalid JSON error!
    let err_mode = Arc::new(AtomicUsize::new(0));
    let err_app = Router::new().route(
        "/",
        post({
            let mode = Arc::clone(&err_mode);
            move || {
                let mode = Arc::clone(&mode);
                async move {
                    match mode.fetch_add(1, Ordering::Relaxed) {
                        0 => (StatusCode::FOUND, "redirect".to_string()),
                        1 => (StatusCode::OK, "not-json".to_string()),
                        _ => (StatusCode::OK, json!({ "meta": [] }).to_string()),
                    }
                }
            }
        }),
    );
    let el = TcpListener::bind("127.0.0.1:0").await?;
    let eport = el.local_addr()?.port();
    tokio::spawn(async move {
        let _ = axum::serve(el, err_app).await;
    });
    let eurl = format!("http://default:@127.0.0.1:{eport}/dbo");
    assert!(collect_clickhouse(&eurl, &ch_work, &[], &cas, &policy)
        .await
        .is_err());
    assert!(collect_clickhouse(&eurl, &ch_work, &[], &cas, &policy)
        .await
        .is_err());
    assert!(collect_clickhouse(&eurl, &ch_work, &[], &cas, &policy)
        .await
        .is_err());

    Ok(())
}

#[test]
fn data_observability_d2_covers_all_engine_mappers_and_secret_extractors() {
    for (k, exp) in [
        (Some("PostgreSQL"), Some("postgresql")),
        (Some("MySQL"), Some("mysql")),
        (Some("SQL Server"), Some("sqlserver")),
        (Some("AWS Redshift Cluster"), Some("redshift")),
        (Some("Snowflake"), Some("snowflake")),
        (Some("Google BigQuery Dataset"), Some("bigquery")),
        (Some("ClickHouse"), Some("clickhouse")),
        (Some("Databricks"), Some("databricks")),
        (Some("Amazon Athena"), Some("athena")),
        (Some("Oracle"), Some("oracle")),
        (Some("MongoDB"), Some("mongodb")),
        (Some("Microsoft Dataverse"), Some("dataverse")),
        (Some("postgres"), Some("postgresql")),
        (Some("mariadb"), Some("mysql")),
        (Some("mssql"), Some("sqlserver")),
        (Some("redshift"), Some("redshift")),
        (Some("clickhouse"), Some("clickhouse")),
        (Some("snowflake"), Some("snowflake")),
        (Some("bigquery"), Some("bigquery")),
        (Some("databricks"), Some("databricks")),
        (Some("athena"), Some("athena")),
        (Some("oracledb"), Some("oracle")),
        (Some("mongodb"), Some("mongodb")),
        (Some("dataverse"), Some("dataverse")),
        (Some("other"), None),
        (None, None),
    ] {
        assert_eq!(collector_engine_of_kind(k), exp);
    }

    for (cs, exp) in [
        ("postgresql://u:p@h/d", Some("postgresql")),
        ("mariadb://u:p@h/d", Some("mysql")),
        ("redshift://u:p@h/d", Some("redshift")),
        ("jdbc:mssql://h:1433", Some("sqlserver")),
        ("Server=h;Database=d", Some("sqlserver")),
        ("clickhouses://h:8443", Some("clickhouse")),
        ("host=h dbname=d", Some("postgresql")),
        ("opaque", None),
    ] {
        assert_eq!(infer_engine_from_connection_string(cs), exp);
    }
    assert!(is_collector_engine("postgresql"));
    assert!(!is_collector_engine("unknown"));

    let raw = "mssql+v1://u:p%21w@bad host;Pwd='semipw';ClientSecret=\"cs-val\"";
    let secs = connection_secrets(raw);
    assert!(secs.iter().any(|s| s == "p!w"));
    assert!(secs.iter().any(|s| s == "semipw"));
    assert!(secs.iter().any(|s| s == "cs-val"));

    let json_raw = serde_json::json!({
        "password": "top\"pw",
        "arr": [{"secretToken": "arr-tok", "nested": {"credential": "nested-cred", "d4": {"pass": "skip"}}}]
    })
    .to_string();
    let jsecs = connection_secrets(&json_raw);
    assert!(jsecs.iter().any(|s| s == "arr-tok"));
    assert!(jsecs.iter().any(|s| s == "nested-cred"));
    let cleaned = sanitize_error_message("failed with arr-tok\nsecond line", &jsecs);
    assert_eq!(cleaned, "failed with ****");

    // read_json_count, sensitivity_rank, find_data_type_of_column_name, read_planned_sample, mask_failing_rows!
    assert_eq!(read_json_count(Some(&serde_json::json!(42.9))), Some(42));
    assert_eq!(read_json_count(Some(&serde_json::json!(-1))), None);
    assert_eq!(
        read_json_count(Some(&serde_json::json!(1e30))),
        Some(u64::MAX)
    );
    assert_eq!(read_json_count(None), None);

    assert_eq!(sensitivity_rank("Internal"), 0);
    assert_eq!(sensitivity_rank("Confidential"), 1);
    assert_eq!(sensitivity_rank("Restricted"), 2);
    assert_eq!(sensitivity_rank("Other"), -1);
    assert!(find_data_type_of_column_name("ssn").is_some());
    assert!(find_data_type_of_column_name("email").is_some());
    assert!(find_data_type_of_column_name("zxq_non_pii_999").is_none());

    assert!(read_planned_sample(Some(&serde_json::json!({"sql": "", "params": []}))).is_none());
    assert!(
        read_planned_sample(Some(&serde_json::json!({"sql": "SELECT 1", "params": []}))).is_some()
    );

    let mut mask_map = HashMap::new();
    mask_map.insert("email".to_string(), "email".to_string());
    let row = Row {
        cells: vec![
            (
                "email".to_string(),
                Cell::Text("alice@example.com".to_string()),
            ),
            ("ssn".to_string(), Cell::Text("123-45-6789".to_string())),
            ("note".to_string(), Cell::Text("plain".to_string())),
        ],
    };
    let masked = mask_failing_rows(&[row], &mask_map);
    assert_eq!(masked.len(), 1);
    assert_ne!(
        masked[0].get("email"),
        Some(&serde_json::json!("alice@example.com"))
    );
}
