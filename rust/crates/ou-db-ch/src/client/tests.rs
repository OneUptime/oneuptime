use super::wal_flush::*;
use super::*;
use crate::settings::{ClickHouseInsertSettings, QuerySettings};
use crate::statement::Statement;
use crate::telemetry_writer::TelemetryWriterSettings;
use crate::wal::{LocalDiskWal, WalConfig, WalRecord};
use ou_config::{ClickHouseReadEndpoint, EnvSource};
use ou_runtime::app_metrics::database::{self as db_metrics};
use ou_runtime::own_telemetry::{own_telemetry_collector, OtlpSpanStatus};
use ou_runtime::testing::{others_go_on, OtherWork};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[test]
fn a_batch_is_in_flight_until_it_is_finished_or_dropped() {
    let finished = FlushedBatch::start("oneuptime.LogItemV3", 1, 3);
    let dropped = FlushedBatch::start("oneuptime.LogItemV3", 1, 3);
    assert_eq!(active_wal_inserts(), 2);
    finished.finish(&Ok(RecordDelivery::Flushed));
    assert_eq!(active_wal_inserts(), 1);
    drop(dropped);
    assert_eq!(active_wal_inserts(), 0);
}

#[test]
fn a_statement_reads_by_its_first_word() {
    for read in [
        "SELECT 1",
        "  select 1",
        "WITH 1 AS one SELECT one",
        "-- why\n/* and how */ (SELECT 1) UNION ALL (SELECT 2)",
        "SHOW CREATE TABLE t",
        "DESCRIBE TABLE t",
        "DESC t",
        "EXPLAIN SELECT 1",
        "EXISTS TABLE t",
    ] {
        assert!(is_read_statement(read), "{read}");
    }
    for write in [
        "INSERT INTO t SELECT 1",
        "ALTER TABLE t DELETE WHERE 1",
        "CREATE TABLE t (x UInt8) ENGINE = Memory",
        "DROP TABLE t",
        "OPTIMIZE TABLE t FINAL",
        "SYSTEM FLUSH LOGS",
        "TRUNCATE TABLE t",
        "-- SELECT\nDELETE FROM t WHERE 1",
        "",
    ] {
        assert!(!is_read_statement(write), "{write}");
    }
}

#[test]
fn a_read_of_a_system_table_is_the_servers_own_state() {
    for own in [
        "SELECT * FROM system.disks",
        "SELECT count() FROM clusterAllReplicas('prod', system.parts)",
        "select name from SYSTEM.replicas",
        "SELECT 1 FROM system.mutations WHERE is_done = 0",
    ] {
        assert!(reads_server_state(own), "{own}");
    }
    for telemetry in [
        "SELECT * FROM oneuptime.Log",
        "SELECT body FROM Log WHERE attributes['os.system.name'] = 'x'",
        "SELECT 1 FROM file_system.t",
    ] {
        assert!(!reads_server_state(telemetry), "{telemetry}");
    }
}

/// What a [`RecordingServer`] was sent: the request line, the ClickHouse
/// user and key headers, and the body.
#[derive(Debug, Clone)]
struct Recorded {
    line: String,
    user: String,
    key: String,
    body: String,
}

/// An HTTP server on a local port that answers every request `200 OK`
/// with `1` and keeps what it was sent.
struct RecordingServer {
    url: String,
    seen: Arc<Mutex<Vec<Recorded>>>,
}

impl RecordingServer {
    async fn start() -> std::io::Result<Self> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let seen: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let kept = Arc::clone(&kept);
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0_u8; 4096];
                    let (head, body_start) = loop {
                        let Ok(read) = socket.read(&mut buf).await else {
                            return;
                        };
                        if read == 0 {
                            return;
                        }
                        raw.extend_from_slice(&buf[..read]);
                        if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break (String::from_utf8_lossy(&raw[..at]).into_owned(), at + 4);
                        }
                    };
                    let header = |name: &str| {
                        head.lines()
                            .find_map(|line| {
                                let (key, value) = line.split_once(':')?;
                                key.trim()
                                    .eq_ignore_ascii_case(name)
                                    .then(|| value.trim().to_string())
                            })
                            .unwrap_or_default()
                    };
                    let length: usize = header("content-length").parse().unwrap_or(0);
                    while raw.len() < body_start + length {
                        let Ok(read) = socket.read(&mut buf).await else {
                            return;
                        };
                        if read == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buf[..read]);
                    }
                    let end = (body_start + length).min(raw.len());
                    kept.lock().push(Recorded {
                        line: head.lines().next().unwrap_or_default().to_string(),
                        user: header("x-clickhouse-user"),
                        key: header("x-clickhouse-key"),
                        body: String::from_utf8_lossy(&raw[body_start..end]).into_owned(),
                    });
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n1\n",
                        )
                        .await;
                });
            }
        });
        Ok(Self { url, seen })
    }

    fn seen(&self) -> Vec<Recorded> {
        self.seen.lock().clone()
    }
}

#[tokio::test]
async fn reads_go_to_clickhouse_read_host_and_everything_else_to_the_primary(
) -> Result<(), Box<dyn std::error::Error>> {
    let primary = RecordingServer::start().await?;
    let reads = RecordingServer::start().await?;
    let mut config = ClickHouseConfig::new(primary.url.clone());
    config.username = "writer".to_string();
    config.password = "w-key".to_string();
    config.read_endpoint = Some(ClickHouseReadEndpoint {
        url: reads.url.clone(),
        username: "reader".to_string(),
        password: "r-key".to_string(),
    });
    let client = ClickHouseClient::new(config)?;
    assert!(client.reads_elsewhere());

    client.execute("SELECT 1").await?;
    client
        .query_with_settings("WITH 2 AS two SELECT two", &[])
        .await?;
    client.execute("ALTER TABLE t DELETE WHERE 1").await?;
    client
        .execute("SELECT free_space FROM system.disks")
        .await?;
    client
        .insert_json_each_row_bytes("t", b"{\"x\":1}\n")
        .await?;
    // What acts on what it reads reads the primary.
    let on_primary = client.reading_from_primary();
    assert!(!on_primary.reads_elsewhere());
    on_primary.execute("SELECT 3").await?;
    client.ping().await?;

    let read_bodies: Vec<String> = reads.seen().iter().map(|r| r.body.clone()).collect();
    assert_eq!(read_bodies, ["SELECT 1", "WITH 2 AS two SELECT two", ""]);
    for read in reads.seen() {
        if read.line.starts_with("POST") {
            assert_eq!((read.user.as_str(), read.key.as_str()), ("reader", "r-key"));
            assert!(
                read.line.contains("prefer_localhost_replica=1"),
                "{}",
                read.line
            );
        } else {
            assert!(read.line.starts_with("GET /ping"), "{}", read.line);
        }
    }
    let primary_seen = primary.seen();
    let primary_bodies: Vec<&str> = primary_seen
        .iter()
        .filter(|r| r.line.starts_with("POST"))
        .map(|r| {
            if r.line.contains("INSERT") {
                "insert"
            } else {
                r.body.as_str()
            }
        })
        .collect();
    assert_eq!(
        primary_bodies,
        [
            "ALTER TABLE t DELETE WHERE 1",
            "SELECT free_space FROM system.disks",
            "insert",
            "SELECT 3"
        ]
    );
    assert!(primary_seen
        .iter()
        .filter(|r| r.line.starts_with("POST"))
        .all(|r| r.user == "writer"
            && r.key == "w-key"
            && !r.line.contains("prefer_localhost_replica")));
    assert!(primary_seen.iter().any(|r| r.line.starts_with("GET /ping")));
    Ok(())
}

#[tokio::test]
async fn a_statement_that_reads_keeps_to_the_order_of_its_conditions(
) -> Result<(), Box<dyn std::error::Error>> {
    let server = RecordingServer::start().await?;
    let mut config = ClickHouseConfig::new(server.url.clone());
    config.read_endpoint = Some(ClickHouseReadEndpoint {
        url: server.url.clone(),
        username: "reader".to_string(),
        password: "r-key".to_string(),
    });
    let client = ClickHouseClient::new(config)?;
    let statement = Statement::from_sql("SELECT 2");
    client.execute("SELECT 1").await?;
    client
        .query_statement_json_values(&statement, &QuerySettings::interactive())
        .await?;
    client
        .reading_from_primary()
        .query_with_settings("SELECT 3", &[("max_threads", "1")])
        .await?;
    client.execute("ALTER TABLE t DELETE WHERE 1").await?;
    client
        .insert_json_each_row_bytes("t", b"{\"x\":1}\n")
        .await?;

    let seen = server.seen();
    assert_eq!(seen.len(), 5);
    for (place, sent) in seen.iter().enumerate() {
        for setting in [
            "allow_reorder_prewhere_conditions=0",
            "enable_multiple_prewhere_read_steps=1",
            "allow_hyperscan=0",
        ] {
            assert_eq!(sent.line.contains(setting), place < 3, "{}", sent.line);
        }
    }
    Ok(())
}

#[tokio::test]
async fn without_a_read_endpoint_every_statement_goes_to_the_primary(
) -> Result<(), Box<dyn std::error::Error>> {
    let primary = RecordingServer::start().await?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(primary.url.clone()))?;
    assert!(!client.reads_elsewhere());
    client.execute("SELECT 1").await?;
    client.ping().await?;
    let lines: Vec<String> = primary.seen().iter().map(|r| r.line.clone()).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines
        .iter()
        .all(|line| !line.contains("prefer_localhost_replica")));
    Ok(())
}

#[test]
fn wal_records_go_to_clickhouse_in_inserts_of_at_most_telemetry_fanin_max_batch_rows() {
    let record = |table: &str, rows: usize| WalRecord {
        table: table.to_string(),
        payload: (0..rows)
            .map(|row| format!("{{\"row\":{row}}}\n"))
            .collect::<String>()
            .into_bytes(),
    };
    let shape = |batches: &[MergedWalBatch]| {
        batches
            .iter()
            .map(|batch| {
                (
                    ndjson_rows(&batch.payload).count(),
                    batch.rows,
                    batch.source_records,
                )
            })
            .collect::<Vec<_>>()
    };
    let records = || {
        vec![
            record("a", 3),
            record("a", 3),
            record("a", 12),
            record("b", 2),
        ]
    };
    // Five rows an insert: merged up to five, a record of twelve split in three.
    let capped = coalesce_segment_records_by_table(records(), usize::MAX, 5);
    assert_eq!(capped[0].0, "a");
    assert_eq!(
        shape(&capped[0].1),
        [(3, 3, 1), (3, 3, 1), (5, 5, 1), (5, 5, 0), (2, 2, 0)]
    );
    assert_eq!(shape(&capped[1].1), [(2, 2, 1)]);
    // Node's 100000: one insert a table, as far as the bytes allow.
    let roomy = coalesce_segment_records_by_table(records(), usize::MAX, 100_000);
    assert_eq!(shape(&roomy[0].1), [(18, 18, 3)]);
    let by_bytes = coalesce_segment_records_by_table(records(), 1, 100_000);
    assert_eq!(by_bytes[0].1.len(), 3);
    // The setting.
    let settings = ClickHouseInsertSettings::from_env(&EnvSource::from_pairs([(
        "TELEMETRY_FANIN_MAX_BATCH_ROWS",
        "5000",
    )]));
    assert_eq!(settings.max_merged_batch_rows, 5000);
    assert_eq!(
        ClickHouseInsertSettings::default().max_merged_batch_rows,
        100_000
    );
}

#[test]
fn an_error_is_read_as_node_s_client_reads_it() {
    // Each answer, and the code and the type @clickhouse/client 1.10's
    // parseError read from it: None where it read no ClickHouse error.
    for (body, node) in [
        ("Code: 62. DB::Exception: Syntax error: failed at position 1 (SELEC): SELEC 1 SETTINGS max_execution_time = 5. Expected one of: Query, Query with output, EXPLAIN. (SYNTAX_ERROR) (version 26.7.38.18 (official build))", Some(("62", "SYNTAX_ERROR"))),
        ("Code: 47. DB::Exception: Unknown expression identifier `nope` in scope SELECT nope FROM system.one SETTINGS max_execution_time = 5, timeout_overflow_mode = 'throw'. (UNKNOWN_IDENTIFIER) (version 26.7.38.18 (official build))", Some(("47", "UNKNOWN_IDENTIFIER"))),
        ("Code: 159. DB::Exception: Timeout exceeded: elapsed 1000.206 ms, maximum: 1000 ms. (TIMEOUT_EXCEEDED) (version 26.7.38.18 (official build))", Some(("159", "TIMEOUT_EXCEEDED"))),
        ("Code: 47. DB::Exception: Unknown expression identifier `nope` in scope SELECT 'TIMEOUT_EXCEEDED Code: 159', nope FROM system.one SETTINGS max_execution_time = 5. (UNKNOWN_IDENTIFIER) (version 26.7.38.18 (official build))", Some(("47", "UNKNOWN_IDENTIFIER"))),
        ("Code: 395. DB::Exception: Code: 159. DB::Exception: x (TIMEOUT_EXCEEDED): while executing 'FUNCTION throwIf(1_UInt8 :: 1, 'Code: 159. DB::Exception: x (TIMEOUT_EXCEEDED)'_String :: 2) -> throwIf(1_UInt8, 'Code: 159. DB::Exception: x (TIMEOUT_EXCEEDED)'_String) UInt8 : 3'. (FUNCTION_THROW_IF_VALUE_IS_NON_ZERO) (version 26.7.38.18 (official build))", Some(("395", "FUNCTION_THROW_IF_VALUE_IS_NON_ZERO"))),
        ("<html><body><h1>504 Gateway Time-out</h1></body></html>", None),
        ("Code: 159. DB::Exception: Timeout exceeded", None),
        ("Error: 160. Exception: too slow (TOO_SLOW)", Some(("160", "TOO_SLOW"))),
        ("code: 159. db::exception: timeout exceeded (timeout_exceeded)", None),
        ("Code: 1. DB::Exception: x (AB)", None),
        ("Code: 1. DB::Exception: a (FOO_BAR) Code: 159. DB::Exception: b (TIMEOUT_EXCEEDED)", Some(("1", "TIMEOUT_EXCEEDED"))),
        ("Code: x. Code: 159. DB::Exception: t (TIMEOUT_EXCEEDED)", Some(("159", "TIMEOUT_EXCEEDED"))),
        ("Code: 1. DB::Exception: x (TIMEOUT_EXCEEDED", None),
        ("Code: 159. DB::Exception: x ()", None),
        ("Code: 159. DB::Exception: (TIMEOUT_EXCEEDED)", None),
        ("(TIMEOUT_EXCEEDED) Code: 1. DB::Exception: x", None),
        ("DB::Exception: x Code: 159 (TIMEOUT_EXCEEDED)", None),
        ("Code: 160. DB::Exception: Estimated query execution time (123 seconds) is too long. Maximum: 5. (TOO_SLOW)", Some(("160", "TOO_SLOW"))),
        ("Code: 1. DB::Exception: x (A1B) y", None),
        ("Code: 1. DB::Exception: x (TOO_SLOW) é", Some(("1", "TOO_SLOW"))),
        ("Code: 1. DB::Exception: x (T_1_ABC)", Some(("1", "T_1_ABC"))),
        ("Code: 0159. DB::Exception: x (OTHER_ERROR)", Some(("0159", "OTHER_ERROR"))),
    ] {
        assert_eq!(clickhouse_error_code_and_type(body), node, "{body}");
    }
}

#[test]
fn config_strips_url_userinfo_into_username_and_password() {
    let cfg = ClickHouseConfig::new("http://default:my%20pass@127.0.0.1:8123/");
    assert_eq!(cfg.url, "http://127.0.0.1:8123");
    assert_eq!(cfg.username, "default");
    assert_eq!(cfg.password, "my pass");

    let plain = ClickHouseConfig::new("http://127.0.0.1:8123/");
    assert_eq!(plain.url, "http://127.0.0.1:8123");
    assert_eq!(plain.username, "default");
    assert_eq!(plain.password, "");
}

#[test]
fn classifies_permanent_vs_transient_insert_errors_and_splits_ndjson() {
    // Permanent 4xx / ClickHouse row & schema errors.
    assert!(is_permanent_clickhouse_insert_error(&ClickHouseError::Http(
        "insert HTTP 400 Bad Request: Code: 27. DB::Exception: Cannot parse input (CANNOT_PARSE_INPUT_ASSERTION_FAILED)".into()
    )));
    assert!(is_permanent_clickhouse_insert_error(
        &ClickHouseError::Http("insert HTTP 422 Unprocessable Entity: invalid row".into())
    ));
    assert!(is_permanent_clickhouse_insert_error(&ClickHouseError::Http(
        "insert HTTP 500 Internal Server Error: Code: 252. DB::Exception: Too many partitions for single insert block (more than 100) (TOO_MANY_PARTS)".into()
    )));
    assert!(is_too_many_partitions_error(&ClickHouseError::Http(
        "insert HTTP 500 Internal Server Error: Code: 252. DB::Exception: Too many partitions for single insert block (TOO_MANY_PARTS)".into()
    )));
    assert!(is_permanent_clickhouse_insert_error(
        &ClickHouseError::BadQuery("bad".into())
    ));
    assert!(is_table_level_clickhouse_error(&ClickHouseError::Http(
        "insert HTTP 400 Bad Request: Code: 16. DB::Exception: No such column foo (NO_SUCH_COLUMN)"
            .into()
    )));
    assert!(!is_table_level_clickhouse_error(&ClickHouseError::Http(
        "insert HTTP 400 Bad Request: Code: 27. DB::Exception: Cannot parse (CANNOT_PARSE_INPUT_ASSERTION_FAILED)".into()
    )));

    // Missing table/database (60, 81, HTTP 404) are retryable so a newly joined shard
    // without tables yet never causes dead-letter data loss (#21749).
    let code_60 = ClickHouseError::Http(
        "insert HTTP 404 Not Found: Code: 60. DB::Exception: Table does not exist (UNKNOWN_TABLE)"
            .into(),
    );
    let code_81 = ClickHouseError::Http(
        "insert HTTP 404 Not Found: Code: 81. DB::Exception: Database does not exist (UNKNOWN_DATABASE)"
            .into(),
    );
    let http_404 = ClickHouseError::Http("insert HTTP 404 Not Found: missing".into());
    assert!(is_missing_table_or_database_error(&code_60));
    assert!(is_missing_table_or_database_error(&code_81));
    assert!(is_missing_table_or_database_error(&http_404));
    assert!(!is_permanent_clickhouse_insert_error(&code_60));
    assert!(!is_permanent_clickhouse_insert_error(&code_81));
    assert!(!is_permanent_clickhouse_insert_error(&http_404));
    assert!(!is_table_level_clickhouse_error(&code_60));
    assert!(!is_table_level_clickhouse_error(&code_81));
    assert!(!is_table_level_clickhouse_error(&http_404));

    // Transient 5xx, overload, timeout, 429, 401/403, and transport errors.
    assert!(!is_permanent_clickhouse_insert_error(
        &ClickHouseError::Http(
            "insert HTTP 500 Internal Server Error: Code: 252. DB::Exception: Too many parts (3001) (TOO_MANY_PARTS)".into()
        )
    ));
    assert!(!is_permanent_clickhouse_insert_error(
        &ClickHouseError::Http("insert HTTP 503 Service Unavailable: overloaded".into())
    ));
    assert!(!is_permanent_clickhouse_insert_error(
        &ClickHouseError::Http("insert HTTP 429 Too Many Requests: slow down".into())
    ));
    assert!(!is_permanent_clickhouse_insert_error(
        &ClickHouseError::Http("insert HTTP 401 Unauthorized: bad credentials".into())
    ));
    assert!(!is_permanent_clickhouse_insert_error(
        &ClickHouseError::Http("insert HTTP 403 Forbidden: access denied".into())
    ));
    assert!(!is_permanent_clickhouse_insert_error(
        &ClickHouseError::Http("error sending request: connection refused".into())
    ));
    assert!(!is_permanent_clickhouse_insert_error(
        &ClickHouseError::Timeout("insert HTTP 408 Request Timeout".into())
    ));

    // NDJSON splitting preserves lines and returns None for <= 1 line.
    assert_eq!(split_ndjson_bytes(b""), None);
    assert_eq!(split_ndjson_bytes(b"{\"a\":1}\n"), None);
    assert_eq!(
        split_ndjson_bytes(b"{\"a\":1}\n{\"b\":2}\n{\"c\":3}\n"),
        Some((b"{\"a\":1}\n".to_vec(), b"{\"b\":2}\n{\"c\":3}\n".to_vec()))
    );
}

#[test]
fn multipart_statement_body_avoids_boundary_collisions_and_preserves_values() {
    let params = vec![
        ("param_p0".to_string(), "alpha+beta%20\\n'quote".to_string()),
        ("param_p1".to_string(), "61".repeat(20_000)),
    ];
    let sql = "SELECT {p0:String}, unhex({p1:String}) FORMAT JSONEachRow";
    let (boundary, body) = build_multipart_statement_body(sql, &params);
    assert!(!sql.contains(&boundary));
    assert!(body.starts_with(&format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"query\"\r\n\r\n{sql}\r\n"
    )));
    assert!(body.contains(
        "Content-Disposition: form-data; name=\"param_p0\"\r\n\r\nalpha+beta%20\\n'quote\r\n"
    ));
    assert!(body.ends_with(&format!("--{boundary}--\r\n")));
    assert!(estimated_encoded_query_len(&params) > MAX_STATEMENT_URL_QUERY_BYTES);
}

#[tokio::test]
async fn live_clickhouse_operations_errors_and_timeouts_record_db_metrics() {
    let Ok(url) = std::env::var("OU_TEST_CLICKHOUSE_URL") else {
        if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
            unreachable!("OU_TEST_CLICKHOUSE_URL must be set when OU_TEST_REQUIRE_SERVICES=1");
        }
        return;
    };
    let mut cfg = ClickHouseConfig::new(url);
    cfg.database = "default".to_string();
    let client = match ClickHouseClient::new(cfg) {
        Ok(client) => client,
        Err(err) => unreachable!("failed to build ClickHouseClient: {err}"),
    };

    // 1. Successful SELECT records db.client.operation.count + duration.
    let select_ok_before = db_metrics::OPERATION_COUNT.sum_of(&[
        ("db.system.name", "clickhouse"),
        ("db.operation.name", "SELECT"),
        ("db.pool.role", "default"),
        ("outcome", "success"),
    ]);
    let rows = match client.query_with_settings("SELECT 1 AS ok", &[]).await {
        Ok(rows) => rows,
        Err(err) => unreachable!("SELECT 1 failed against live ClickHouse: {err}"),
    };
    assert_eq!(rows.trim(), "1");
    assert!(
        db_metrics::OPERATION_COUNT.sum_of(&[
            ("db.system.name", "clickhouse"),
            ("db.operation.name", "SELECT"),
            ("db.pool.role", "default"),
            ("outcome", "success"),
        ]) >= select_ok_before + 1.0
    );
    assert!(
        db_metrics::OPERATION_DURATION.count_of(&[
            ("db.system.name", "clickhouse"),
            ("db.operation.name", "SELECT"),
            ("db.pool.role", "default"),
            ("outcome", "success"),
        ]) >= 1
    );

    // 2. Failing query records db.client.error.count with ClickHouse's symbolic error type.
    let err_before = db_metrics::ERROR_COUNT.sum_of(&[
        ("db.system.name", "clickhouse"),
        ("db.operation.name", "SELECT"),
        ("db.pool.role", "default"),
        ("error.type", "UNKNOWN_TABLE"),
    ]);
    let bad = client
        .query_with_settings("SELECT * FROM __nonexistent_oneuptime_metrics_table__", &[])
        .await;
    assert!(bad.is_err());
    assert!(
        db_metrics::ERROR_COUNT.sum_of(&[
            ("db.system.name", "clickhouse"),
            ("db.operation.name", "SELECT"),
            ("db.pool.role", "default"),
            ("error.type", "UNKNOWN_TABLE"),
        ]) >= err_before + 1.0
    );

    // 3. Query stopped by max_execution_time records db.client.timeout.count.
    let timeout_before = db_metrics::TIMEOUT_COUNT.sum_of(&[
        ("db.system.name", "clickhouse"),
        ("reason", "max_execution_time"),
    ]);
    let timed_out = client
        .query_with_settings("SELECT sleep(3)", &[("max_execution_time", "1")])
        .await;
    assert!(matches!(timed_out, Err(ClickHouseError::Timeout(_))));
    assert!(
        db_metrics::TIMEOUT_COUNT.sum_of(&[
            ("db.system.name", "clickhouse"),
            ("reason", "max_execution_time"),
        ]) >= timeout_before + 1.0
    );
}

pub(super) async fn spawn_custom_ch_server<F>(
    responder: F,
) -> Result<(String, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>>
where
    F: Fn(&str, &str) -> (&'static str, Vec<u8>) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let responder = Arc::new(responder);
    let handle = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let responder = Arc::clone(&responder);
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0_u8; 4096];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..pos]).to_string();
                        let header = |name: &str| {
                            head.lines()
                                .filter_map(|l| l.split_once(':'))
                                .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
                                .map(|(_, v)| v.trim().to_string())
                                .unwrap_or_default()
                        };
                        let len: usize = header("content-length").parse().unwrap_or(0);
                        let body_start = pos + 4;
                        while raw.len() < body_start + len {
                            let Ok(m) = sock.read(&mut buf).await else {
                                break;
                            };
                            if m == 0 {
                                break;
                            }
                            raw.extend_from_slice(&buf[..m]);
                        }
                        let end = (body_start + len).min(raw.len());
                        let mut body_bytes = raw[body_start..end].to_vec();
                        if header("content-encoding") == "gzip" {
                            if let Ok(unpacked) =
                                crate::gzip_decompress_bounded(&body_bytes, 4 * 1024 * 1024)
                            {
                                body_bytes = unpacked;
                            }
                        }
                        let line = head.lines().next().unwrap_or_default();
                        let body_str = String::from_utf8_lossy(&body_bytes);
                        let (status, resp_body) = responder(line, &body_str);
                        let header_bytes = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            resp_body.len()
                        );
                        let _ = sock.write_all(header_bytes.as_bytes()).await;
                        let _ = sock.write_all(&resp_body).await;
                        return;
                    }
                }
            });
        }
    });
    Ok((url, handle))
}

#[test]
fn describe_error_userinfo_decoding_multipart_collision_and_wal_helpers() {
    // Error description covers all enum variants and ClickHouse symbolic codes.
    assert_eq!(
        describe_clickhouse_error(&ClickHouseError::Timeout(
            "Code: 159. DB::Exception: slow (TIMEOUT_EXCEEDED)".into()
        )),
        "TIMEOUT_EXCEEDED"
    );
    assert_eq!(
        describe_clickhouse_error(&ClickHouseError::Timeout("timed out".into())),
        "RequestTimeout"
    );
    assert_eq!(
        describe_clickhouse_error(&ClickHouseError::Http("bad gateway".into())),
        "HttpError"
    );
    assert_eq!(
        describe_clickhouse_error(&ClickHouseError::Backpressure {
            status_code: 503,
            used_bytes: 10,
            incoming_bytes: 5,
            max_bytes: 12,
        }),
        "Backpressure"
    );
    assert_eq!(
        describe_clickhouse_error(&ClickHouseError::BadQuery("nope".into())),
        "BadQuery"
    );
    assert_eq!(
        describe_clickhouse_error(&ClickHouseError::Protocol("eof".into())),
        "ProtocolError"
    );
    assert_eq!(
        describe_clickhouse_error(&ClickHouseError::Schema("drift".into())),
        "SchemaError"
    );
    assert_eq!(
        describe_clickhouse_error(&ClickHouseError::Io(std::io::Error::other("disk"))),
        "IoError"
    );

    // Invalid percent escapes and invalid UTF-8 fall back cleanly.
    assert_eq!(percent_decode_userinfo("a%ZZb%20c"), "a%ZZb c");
    assert_eq!(percent_decode_userinfo("%FF%FE"), "%FF%FE");

    // Force a boundary collision on attempt 0 so the collision retry branch executes.
    let next_seq = MULTIPART_BOUNDARY_COUNTER.load(Ordering::Relaxed);
    let expected_first = format!("----ouChMultipart{next_seq:016x}");
    let sql_with_collision = format!("SELECT '{expected_first}'");
    let (boundary, body) = build_multipart_statement_body(&sql_with_collision, &[]);
    assert!(boundary.ends_with("_1"), "got {boundary}");
    assert!(body.contains(&sql_with_collision));

    // WAL classification & coalescing edge cases.
    assert!(!is_too_many_partitions_error(&ClickHouseError::Protocol(
        "x".into()
    )));
    assert_eq!(extract_http_status_code("HTTP 40"), None);
    assert!(!is_table_level_clickhouse_error(
        &ClickHouseError::Protocol("x".into())
    ));
    assert!(is_table_level_clickhouse_error(&ClickHouseError::Http(
        "insert HTTP 400 Bad Request: NO_SUCH_COLUMN".into()
    )));
    assert!(is_permanent_clickhouse_insert_error(
        &ClickHouseError::Http("error: CANNOT_PARSE row".into())
    ));
    assert!(!is_permanent_clickhouse_insert_error(
        &ClickHouseError::Schema("drift".into())
    ));

    // Coalescing skips empty payloads and inserts missing newline between records.
    let coalesced = coalesce_segment_records_by_table(
        vec![
            WalRecord {
                table: "LogItemV3".into(),
                payload: Vec::new(),
            },
            WalRecord {
                table: "LogItemV3".into(),
                payload: b"{\"a\":1}".to_vec(),
            },
            WalRecord {
                table: "LogItemV3".into(),
                payload: b"{\"a\":2}\n".to_vec(),
            },
        ],
        1024,
        10,
    );
    assert_eq!(coalesced.len(), 1);
    assert_eq!(coalesced[0].1[0].payload, b"{\"a\":1}\n{\"a\":2}\n");
}

#[tokio::test]
async fn others_have_their_turn_while_many_rows_are_read() -> Result<(), Box<dyn std::error::Error>>
{
    let answer: String = (0..20_000).map(|id| format!("{{\"id\":{id}}}\n")).collect();
    let answer = answer.into_bytes();
    let (url, server) = spawn_custom_ch_server(move |_, _| ("200 OK", answer.clone())).await?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(url))?;
    let turns = Arc::new(AtomicUsize::new(0));
    let other = Arc::clone(&turns);
    let other = tokio::spawn(async move {
        loop {
            other.fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
        }
    });

    let stmt = Statement::from_sql("SELECT id FROM t");
    let settings = QuerySettings::interactive();
    let mut rows = client.stream_statement_json_rows(&stmt, &settings).await?;
    let (mut read, mut turn) = (0, 0);
    let (mut since, mut most) = (0, 0);
    while rows.next_row().await?.is_some() {
        read += 1;
        since += 1;
        most = most.max(since);
        let now = turns.load(Ordering::Relaxed);
        if now != turn {
            (turn, since) = (now, 0);
        }
    }
    other.abort();
    server.abort();
    assert_eq!(read, 20_000);
    assert!(
        most <= 200,
        "{most} rows between two turns of the other task"
    );
    Ok(())
}

/// In the trace of a request each query is a span with its table, and without its values.
#[tokio::test]
async fn a_query_is_a_span_of_the_trace_it_is_asked_in() -> Result<(), Box<dyn std::error::Error>> {
    let queries = AtomicUsize::new(0);
    let (url, server) = spawn_custom_ch_server(move |_, _| {
        if queries.fetch_add(1, Ordering::SeqCst) == 0 {
            return ("200 OK", b"1\n".to_vec());
        }
        let refusal = b"Code: 60. DB::Exception: There is no such table. (UNKNOWN_TABLE)";
        ("404 Not Found", refusal.to_vec())
    })
    .await?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(url))?;
    let collector = own_telemetry_collector();
    collector.configure(false, true, false, 1.0);
    let tee = collector.tee_subscriber(tracing::Dispatch::none());
    let _traces = tracing::subscriber::set_default(tee);
    let ask = async {
        let of_a_name = "SELECT count() FROM LogItemV3 WHERE body = 'a name'";
        let known = client.query_with_settings(of_a_name, &[]).await;
        let unknown = client.query_with_settings("SELECT 1 FROM Gone", &[]).await;
        (known.is_ok(), unknown.is_ok())
    };
    let request = tracing::info_span!("request");
    let answered = tracing::Instrument::instrument(ask, request).await;
    server.abort();
    assert_eq!(answered, (true, false));

    let mut spans = collector.drain_spans(100);
    let request = spans.pop_if(|last| last.name == "request");
    let request = request.map(|request| request.span_id);
    assert!(request.is_some());
    let [known, unknown] = spans.as_slice() else {
        return Err(format!("not the two queries: {spans:?}").into());
    };
    for (query, name) in [(known, "SELECT LogItemV3"), (unknown, "SELECT Gone")] {
        assert_eq!((query.name.as_str(), query.kind), (name, 3));
        assert_eq!(query.parent_span_id, request);
        let database = ("db.system.name".to_string(), "clickhouse".into());
        assert!(query.attributes.contains(&database), "{query:?}");
    }
    assert_eq!(known.status, OtlpSpanStatus::Unset);
    assert!(!format!("{known:?}").contains("a name"), "{known:?}");
    assert!(matches!(unknown.status, OtlpSpanStatus::Error(_)));
    let code = ("db.response.status_code".to_string(), "60".into());
    assert!(unknown.attributes.contains(&code), "{unknown:?}");
    Ok(())
}

#[tokio::test]
async fn streaming_rows_observer_read_endpoint_ping_and_readonly_error_paths(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Streaming happy path (blank lines + trailing row without final newline) and mid-stream errors.
    let mode = Arc::new(AtomicUsize::new(0));
    let mode_srv = Arc::clone(&mode);
    let (url, handle) = spawn_custom_ch_server(move |line, _body| {
        if line.starts_with("GET /ping") {
            return match mode_srv.load(Ordering::SeqCst) {
                10 => ("503 Service Unavailable", b"down".to_vec()),
                _ => ("200 OK", b"Ok.\n".to_vec()),
            };
        }
        match mode_srv.load(Ordering::SeqCst) {
            0 => ("200 OK", b"\n{\"id\":1}\n   \n{\"id\":2}".to_vec()),
            1 => (
                "200 OK",
                b"{\"id\":1}\n{\"exception\":\"Code: 159. DB::Exception: slow (TIMEOUT_EXCEEDED)\"}\n"
                    .to_vec(),
            ),
            2 => (
                "200 OK",
                b"{\"exception\":\"something broke\"}\n".to_vec(),
            ),
            3 => (
                "200 OK",
                b"Code: 159. DB::Exception: stream timed out (TIMEOUT_EXCEEDED)\n".to_vec(),
            ),
            4 => ("200 OK", b"not-json-at-all\n".to_vec()),
            5 => (
                "408 Request Timeout",
                b"Code: 159. DB::Exception: timed out (TIMEOUT_EXCEEDED)".to_vec(),
            ),
            6 => ("500 Internal Server Error", b"server failure".to_vec()),
            _ => ("200 OK", Vec::new()),
        }
    })
    .await?;

    let client = ClickHouseClient::new(ClickHouseConfig::new(url.clone()))?;
    assert!(client.insert_settings().max_merged_batch_rows > 0);
    let _longer = client.with_request_timeout(Duration::from_secs(120))?;

    // One observer hears of every insert, the other of telemetry somebody sent, and only the
    // first one registered does.
    let inserted = Arc::new(Mutex::new(Vec::<(String, usize)>::new()));
    let hears = Arc::clone(&inserted);
    assert!(client.set_insert_observer(Arc::new(move |tbl, bytes| {
        hears.lock().push((tbl.to_string(), bytes.len()));
    })));
    assert!(!client.set_insert_observer(Arc::new(|_, _| {})));
    let received = Arc::new(Mutex::new(Vec::<(String, usize)>::new()));
    let hears = Arc::clone(&received);
    assert!(
        client.set_received_telemetry_observer(Arc::new(move |tbl, bytes| {
            hears.lock().push((tbl.to_string(), bytes.len()));
        }))
    );
    assert!(!client.set_received_telemetry_observer(Arc::new(|_, _| {})));
    mode.store(99, Ordering::SeqCst);
    client
        .insert_json_each_row_bytes("MetricItemV3", b"{\"own\":1}\n")
        .await?;
    client
        .insert_received_telemetry("LogItemV3", b"{\"x\":1}\n")
        .await?;
    let sent = ("LogItemV3".to_string(), 8);
    assert_eq!(*received.lock(), std::slice::from_ref(&sent));
    assert_eq!(*inserted.lock(), [("MetricItemV3".to_string(), 10), sent]);

    let stmt = Statement::from_sql("SELECT id FROM t");
    let settings = QuerySettings::interactive();

    // Stream normal rows including blank lines and trailing row.
    mode.store(0, Ordering::SeqCst);
    let mut stream = client.stream_statement_json_rows(&stmt, &settings).await?;
    assert_eq!(stream.next_row().await?, Some(serde_json::json!({"id": 1})));
    assert_eq!(stream.next_row().await?, Some(serde_json::json!({"id": 2})));
    assert_eq!(stream.next_row().await?, None);

    // Mid-stream {"exception": timeout}.
    mode.store(1, Ordering::SeqCst);
    let mut s1 = client.stream_statement_json_rows(&stmt, &settings).await?;
    assert!(s1.next_row().await?.is_some());
    assert!(matches!(
        s1.next_row().await,
        Err(ClickHouseError::Timeout(_))
    ));

    // Mid-stream {"exception": non-timeout}.
    mode.store(2, Ordering::SeqCst);
    let mut s2 = client.stream_statement_json_rows(&stmt, &settings).await?;
    assert!(matches!(s2.next_row().await, Err(ClickHouseError::Http(_))));

    // Mid-stream non-JSON timeout line & non-JSON broken line.
    mode.store(3, Ordering::SeqCst);
    let mut s3 = client.stream_statement_json_rows(&stmt, &settings).await?;
    assert!(matches!(
        s3.next_row().await,
        Err(ClickHouseError::Timeout(_))
    ));

    mode.store(4, Ordering::SeqCst);
    let mut s4 = client.stream_statement_json_rows(&stmt, &settings).await?;
    assert!(matches!(s4.next_row().await, Err(ClickHouseError::Http(_))));

    // Non-200 stream responses and query_readonly_json_rows error paths.
    mode.store(5, Ordering::SeqCst);
    assert!(matches!(
        client.stream_statement_json_rows(&stmt, &settings).await,
        Err(ClickHouseError::Timeout(_))
    ));
    assert!(matches!(
        client
            .query_readonly_json_rows::<serde_json::Value>("SELECT 1", 5)
            .await,
        Err(ClickHouseError::Timeout(_))
    ));

    mode.store(6, Ordering::SeqCst);
    assert!(matches!(
        client.stream_statement_json_rows(&stmt, &settings).await,
        Err(ClickHouseError::Http(_))
    ));
    assert!(matches!(
        client
            .query_readonly_json_rows::<serde_json::Value>("SELECT 1", 5)
            .await,
        Err(ClickHouseError::Http(_))
    ));

    // Read-endpoint ping failure wraps error with CLICKHOUSE_READ_HOST context.
    let (primary_url, primary_handle) =
        spawn_custom_ch_server(|_, _| ("200 OK", b"Ok.\n".to_vec())).await?;
    let mut cfg = ClickHouseConfig::new(primary_url);
    cfg.read_endpoint = Some(ClickHouseReadEndpoint {
        url: url.clone(),
        username: "default".into(),
        password: String::new(),
    });
    let with_read = ClickHouseClient::new(cfg)?;
    mode.store(10, Ordering::SeqCst);
    assert!(matches!(
        with_read.ping().await,
        Err(ClickHouseError::Http(ref msg)) if msg.contains("CLICKHOUSE_READ_HOST")
    ));

    handle.abort();
    primary_handle.abort();
    Ok(())
}

/// While ClickHouse is away its rows are tried again every few seconds.
#[tokio::test]
async fn a_flush_that_delivers_nothing_writes_nothing() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let syncs = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&syncs);
    let sync = Box::new(move |_: &std::fs::File| {
        counted.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let wal = LocalDiskWal::open_with_sync(WalConfig::new(dir.path()), sync)?;
    for table in ["LogItemV3", "SpanItemV3"] {
        wal.append_sync(&WalRecord {
            table: table.into(),
            payload: b"{\"n\":1}\n{\"n\":2}\n".to_vec(),
        })?;
    }
    let held = wal.read_all_sync()?;
    assert_eq!(syncs.swap(0, Ordering::SeqCst), 2);

    let (url, server) =
        spawn_custom_ch_server(|_, _| ("503 Service Unavailable", b"overloaded".to_vec())).await?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(url))?;
    for _ in 0..3 {
        assert!(client.flush_wal_detailed(&wal).await.is_err());
    }
    assert_eq!(syncs.load(Ordering::SeqCst), 0);
    assert_eq!(wal.read_all_sync()?, held);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn wal_flush_covers_empty_segments_dlq_partial_splits_and_transient_rewrites(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Empty records & empty sealed segments are compacted cleanly.
    let dir = tempfile::tempdir()?;
    let wal = LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?;
    wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: Vec::new(),
    })?;
    wal.seal_active_segment();
    // Append to segment 2, seal it so active_segment_id becomes 3, then truncate segment 2 to 0 bytes
    // so segment 2 is a sealed segment with zero records (exercises empty-segment compaction).
    wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"tmp\":1}\n".to_vec(),
    })?;
    wal.seal_active_segment();
    std::fs::write(dir.path().join("wal").join("wal-00000002.segz"), b"")?;
    wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"ok\":1}\n".to_vec(),
    })?;

    let (ok_url, ok_handle) = spawn_custom_ch_server(|_, _| ("200 OK", Vec::new())).await?;
    let ok_client = ClickHouseClient::new(ClickHouseConfig::new(ok_url))?;
    let received = Arc::new(Mutex::new(Vec::<(String, Vec<u8>)>::new()));
    let hears = Arc::clone(&received);
    ok_client.set_received_telemetry_observer(Arc::new(move |table, rows| {
        hears.lock().push((table.to_string(), rows.to_vec()));
    }));
    let report = ok_client.flush_wal_detailed(&wal).await?;
    assert_eq!(report.compacted_segments, 3);
    assert_eq!(report.flushed_records, 1);
    assert_eq!(
        *received.lock(),
        [("LogItemV3".to_string(), b"{\"ok\":1}\n".to_vec())]
    );
    ok_handle.abort();

    // 1b. Mid-split transient failure rejoins unsent chunks back into the sealed segment.
    let dir_split = tempfile::tempdir()?;
    let wal_split = LocalDiskWal::open(WalConfig::new(dir_split.path().join("wal")))?;
    wal_split.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"a\":1}\n{\"b\":2}\n{\"c\":3}\n".to_vec(),
    })?;
    let split_calls = Arc::new(AtomicUsize::new(0));
    let split_calls_srv = Arc::clone(&split_calls);
    let (sp_url, sp_handle) = spawn_custom_ch_server(move |_, _| {
        let c = split_calls_srv.fetch_add(1, Ordering::SeqCst);
        if c == 0 {
            // Permanent row error on full 3-row chunk forces halving into [a] and [b, c].
            (
                "400 Bad Request",
                b"Code: 27. DB::Exception: bad row (CANNOT_PARSE_INPUT_ASSERTION_FAILED)".to_vec(),
            )
        } else {
            // Transient error on first half while second half is still queued in pending_chunks.
            ("503 Service Unavailable", b"busy".to_vec())
        }
    })
    .await?;
    let sp_client = ClickHouseClient::new(ClickHouseConfig::new(sp_url))?;
    assert!(sp_client.flush_wal_detailed(&wal_split).await.is_err());
    let kept = wal_split.read_all_sync()?;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].1.payload, b"{\"a\":1}\n{\"b\":2}\n{\"c\":3}\n");
    sp_handle.abort();

    // 2. Permanent row error splits & dead-letters poison row, setting dead_lettered_since;
    //    when dead-letter path is a directory, dead-letter write error is logged and drain continues.
    let dir2 = tempfile::tempdir()?;
    let wal2 = LocalDiskWal::open(WalConfig::new(dir2.path().join("wal")))?;
    wal2.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"good\":1}\n{\"bad\":2}\n".to_vec(),
    })?;
    let (dlq_url, dlq_handle) = spawn_custom_ch_server(|_, body| {
        if body.contains("bad") {
            (
                "400 Bad Request",
                b"Code: 27. DB::Exception: bad row (CANNOT_PARSE_INPUT_ASSERTION_FAILED)".to_vec(),
            )
        } else {
            ("200 OK", Vec::new())
        }
    })
    .await?;
    let dlq_client = ClickHouseClient::new(ClickHouseConfig::new(dlq_url.clone()))?;
    let r2 = dlq_client.flush_wal_detailed(&wal2).await?;
    assert_eq!(r2.dead_lettered_records, 1);
    assert!(r2.dead_lettered_since.is_some());
    assert_eq!(r2.flushed_records, 1);

    // Block dead-letter file by replacing it with a directory to exercise DLQ write failure branch.
    let dlq_path = wal2.dead_letter_path();
    let _ = std::fs::remove_file(&dlq_path);
    std::fs::create_dir_all(&dlq_path)?;
    wal2.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"bad\":9}\n".to_vec(),
    })?;
    let r2_err = dlq_client.flush_wal_detailed(&wal2).await?;
    assert_eq!(r2_err.dead_lettered_records, 1);
    dlq_handle.abort();

    // 3. Transient error mid-batch preserves remaining batches in the rewritten sealed segment.
    let dir3 = tempfile::tempdir()?;
    let wal3 = LocalDiskWal::open(WalConfig::new(dir3.path().join("wal")))?;
    wal3.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"n\":1}\n{\"n\":2}\n{\"n\":3}\n".to_vec(),
    })?;
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_srv = Arc::clone(&calls);
    let (tr_url, tr_handle) = spawn_custom_ch_server(move |_, _| {
        let c = calls_srv.fetch_add(1, Ordering::SeqCst);
        if c == 0 {
            ("200 OK", Vec::new())
        } else {
            ("503 Service Unavailable", b"overloaded".to_vec())
        }
    })
    .await?;
    let mut cfg3 = ClickHouseConfig::new(tr_url);
    cfg3.insert_settings.max_merged_batch_rows = 1;
    let client3 = ClickHouseClient::new(cfg3)?;
    assert!(client3.flush_wal_detailed(&wal3).await.is_err());
    // 2 remaining single-row batches were rewritten back into the sealed segment.
    assert_eq!(wal3.read_all_sync()?.len(), 2);
    tr_handle.abort();

    Ok(())
}

#[tokio::test]
async fn an_answer_is_read_up_to_a_size_and_no_further() -> Result<(), Box<dyn std::error::Error>> {
    let row = format!("{{\"text\":\"{}\"}}\n", "x".repeat(1024 * 1024));
    let (url, server) = spawn_custom_ch_server(move |_, sql| {
        let rows = if sql.contains("every") { 128 } else { 3 };
        ("200 OK", row.repeat(rows).into_bytes())
    })
    .await?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(url))?;
    let few: Vec<Value> = client.query_json_rows("SELECT few").await?;
    assert_eq!(few.len(), 3);
    let few: Vec<Value> = client.query_readonly_json_rows("SELECT few", 10).await?;
    assert_eq!(few.len(), 3);

    let refused = [
        client.query_json_rows::<Value>("SELECT every").await.err(),
        client
            .query_readonly_json_rows::<Value>("SELECT every", 10)
            .await
            .err(),
    ];
    let why = "This query's answer is larger than one query may return. Ask for fewer rows, or try a shorter time range or more specific filters.";
    for refused in refused {
        let refused = refused.ok_or("every row was read")?;
        assert_eq!(refused.to_string(), why);
    }
    server.abort();
    Ok(())
}

/// The history that one project sends is written after what others send now, and a day of it makes
/// one part, however many records it came in.
#[test]
fn the_rows_of_a_history_are_taken_out_of_a_segment_and_put_together_by_the_day() {
    let now = chrono::Utc::now();
    // A row of each of the `days`, which are so many days ago, sent by `of`.
    let record = |table: &str, of: &str, days: std::ops::Range<i64>| {
        let row = |day| {
            let time = (now - chrono::Duration::days(day)).format("%Y-%m-%d %H:%M:%S");
            format!("{{\"projectId\":\"{of}\",\"time\":\"{time}\"}}\n")
        };
        WalRecord {
            table: table.to_string(),
            payload: days.map(row).collect::<String>().into_bytes(),
        }
    };
    let segment = || {
        vec![
            record("LogItemV3", "bank", 0..2),
            record("LogItemV3", "shop", 0..160),
            // Of no more days than some devices may have been out of reach for.
            record("SpanItemV3", "shop", 0..38),
            record("LogItemV3", "shop", 60..160),
            record("LogItemV3", "bank", 10..11),
            // Not kept by the day.
            record("AuditLogV2", "shop", 0..160),
        ]
    };
    let mut records = segment();
    let no_holds = HashMap::new();
    let histories = take_histories(&mut records, now, usize::MAX, usize::MAX, &no_holds);
    assert!(histories.iter().all(|batch| batch.table == "LogItemV3"));
    assert!(histories.iter().all(|batch| batch.isolated_by_partition));
    // A hundred days first, which have a row of two records each, and then the other 52.
    let shape = |batch: &MergedWalBatch| (batch.rows, batch.source_records);
    let shapes: Vec<_> = histories.iter().map(shape).collect();
    assert_eq!(shapes, [(200, 2), (53, 0)]);
    let day_of = |row: &[u8]| {
        let time = ou_wire::text_of_row(row, "time")?;
        time.get(..10).map(String::from)
    };
    let rows = histories.iter();
    let rows = rows.flat_map(|batch| ndjson_rows(&batch.payload));
    let mut days: Vec<String> = rows.filter_map(day_of).collect();
    assert_eq!(days.len(), 253);
    days.dedup();
    assert_eq!(days.len(), 152, "{days:?}");

    // The others stay where they are, each in its record.
    let left = [
        record("LogItemV3", "bank", 0..2),
        record("LogItemV3", "shop", 0..8),
        record("SpanItemV3", "shop", 0..38),
        record("LogItemV3", "shop", 0..0),
        record("LogItemV3", "bank", 0..0),
        record("AuditLogV2", "shop", 0..160),
    ];
    assert_eq!(records, left);

    // As far as the limits of an insert allow.
    let one_by_one = take_histories(&mut segment(), now, usize::MAX, 1, &no_holds);
    assert_eq!(one_by_one.len(), 253);
    let small = take_histories(&mut segment(), now, 1_000, usize::MAX, &no_holds);
    assert!(small.iter().all(|batch| batch.payload.len() <= 1_000));
    assert_eq!(small.iter().map(|batch| batch.rows).sum::<usize>(), 253);
}

/// What is asked without a word of how long it may take ends on the server when this client stops
/// waiting, and is read row by row where the answer may be large.
#[tokio::test]
async fn a_read_ends_on_the_server_when_this_client_stops_waiting(
) -> Result<(), Box<dyn std::error::Error>> {
    let (asked, paths) = mpsc::channel();
    let (url, server) = spawn_custom_ch_server(move |path, sql| {
        let _ = asked.send(path.to_string());
        let rows = "{\"n\":1}\n{\"n\":2}\n";
        let broke_off = "Code: 159. DB::Exception: Timeout exceeded: elapsed 2000.1 ms, maximum: \
                         2000 ms. (TIMEOUT_EXCEEDED) (version 26.8.80.15)";
        let answer = match sql.contains("breaks_off") {
            true => format!(
                "{rows}\r\n__exception__\r\nabc\r\n{broke_off}\n120 abc\r\n__exception__\r\n"
            ),
            false => rows.to_string(),
        };
        ("200 OK", answer.into_bytes())
    })
    .await?;
    let mut config = ClickHouseConfig::new(url);
    config.request_timeout = Duration::from_millis(1_500);
    let client = ClickHouseClient::new(config)?;

    let whole: Vec<Value> = client.query_json_rows("SELECT n").await?;
    let mut by_row = client.stream_json_rows("SELECT n").await?;
    let mut read = Vec::new();
    while let Some(row) = by_row.next_row().await? {
        read.push(row);
    }
    assert_eq!(read, whole);
    assert_eq!(read.len(), 2);
    for path in paths.try_iter() {
        assert!(path.contains("max_execution_time=2"), "{path}");
        assert!(path.contains("timeout_overflow_mode=throw"), "{path}");
    }

    // An answer that the limit cut off is none, also when its first rows were sent.
    let cut = client.query_json_rows::<Value>("SELECT breaks_off").await;
    assert!(matches!(cut, Err(ClickHouseError::Timeout(_))), "{cut:?}");
    let mut by_row = client.stream_json_rows("SELECT breaks_off").await?;
    let cut = loop {
        match by_row.next_row().await {
            Ok(Some(_)) => {}
            end => break end,
        }
    };
    assert!(matches!(cut, Err(ClickHouseError::Timeout(_))), "{cut:?}");
    server.abort();
    Ok(())
}

#[tokio::test]
async fn wide_span_backfill_is_isolated_and_sliced_across_direct_and_wal_inserts(
) -> Result<(), Box<dyn std::error::Error>> {
    let make_log_row = |day_offset: i64, id: usize| -> String {
        let base = chrono::NaiveDate::from_ymd_opt(2020, 1, 1).unwrap_or(chrono::NaiveDate::MIN);
        let date = base + chrono::Duration::days(day_offset);
        format!(
            "{{\"_id\":\"id-{id}\",\"time\":\"{} 10:00:00.000000000\",\"body\":\"msg\"}}\n",
            date.format("%Y-%m-%d")
        )
    };

    // 1. Direct `insert_received_telemetry` (backing /telemetry-writer/insert & compatible ingest):
    //    - 150-day batch -> 1 synchronous insert (`async_insert=0`)
    //    - 1,250-day unsorted batch -> 2 synchronous inserts (`async_insert=0`, 1,000 + 250 days)
    //    - Normal 1-day batch -> `async_insert=1`, retrying synchronously if ClickHouse returns
    //      Code 252 `Too many partitions for single insert block`.
    let recorded: Arc<parking_lot::Mutex<Vec<(String, usize)>>> =
        Arc::new(parking_lot::Mutex::new(Vec::new()));
    let recorded_srv = Arc::clone(&recorded);
    let fail_first_async = Arc::new(AtomicUsize::new(0));
    let fail_first_async_srv = Arc::clone(&fail_first_async);
    let (url, handle) = spawn_custom_ch_server(move |request_line, body| {
        let rows = body.lines().filter(|l| !l.trim().is_empty()).count();
        recorded_srv.lock().push((request_line.to_string(), rows));
        if request_line.contains("async_insert=1")
            && fail_first_async_srv.fetch_add(1, Ordering::SeqCst) == 0
        {
            return (
                "400 Bad Request",
                b"Code: 252. DB::Exception: Too many partitions for single insert block (more than 100). (TOO_MANY_PARTITIONS_PER_INSERT_BLOCK)".to_vec(),
            );
        }
        ("200 OK", Vec::new())
    })
    .await?;

    let mut cfg = ClickHouseConfig::new(url.clone());
    cfg.insert_settings.async_insert = true;
    cfg.insert_settings.max_partitions_per_insert_block = 1_000;
    let client = ClickHouseClient::new(cfg)?;

    let mut medium = String::new();
    for day in 0..150 {
        medium.push_str(&make_log_row(day, day as usize));
    }
    client
        .insert_received_telemetry("LogItemV3", medium.as_bytes())
        .await?;

    let mut wide = String::new();
    for day in (0..1_250).rev() {
        wide.push_str(&make_log_row(day, 10_000 + day as usize));
    }
    client
        .insert_received_telemetry("LogItemV3", wide.as_bytes())
        .await?;

    let normal = make_log_row(2_000, 99_001);
    client
        .insert_received_telemetry("LogItemV3", normal.as_bytes())
        .await?;

    let calls = recorded.lock().clone();
    assert_eq!(calls.len(), 5, "expected 1 + 2 + 2 requests, got {calls:?}");
    // 150-day batch: single sync insert.
    assert!(calls[0].0.contains("async_insert=0"), "{}", calls[0].0);
    assert!(
        calls[0].0.contains("max_partitions_per_insert_block=1000"),
        "{}",
        calls[0].0
    );
    assert_eq!(calls[0].1, 150);
    // 1,250-day batch: 2 sync slices (1,000 + 250).
    assert!(calls[1].0.contains("async_insert=0"), "{}", calls[1].0);
    assert_eq!(calls[1].1, 1_000);
    assert!(calls[2].0.contains("async_insert=0"), "{}", calls[2].0);
    assert_eq!(calls[2].1, 250);
    // Normal 1-day batch: tried async first, retried sync on Code 252.
    assert!(calls[3].0.contains("async_insert=1"), "{}", calls[3].0);
    assert_eq!(calls[3].1, 1);
    assert!(calls[4].0.contains("async_insert=0"), "{}", calls[4].0);
    assert_eq!(calls[4].1, 1);
    // One that is said to be of a history goes by itself at once.
    recorded.lock().clear();
    client
        .insert_received_history("LogItemV3", normal.as_bytes())
        .await?;
    let calls = recorded.lock().clone();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].0.contains("async_insert=0"), "{}", calls[0].0);

    // 2. WAL coalescing & flush: a 1,250-day backfill WAL record placed between two normal
    //    today records is NEVER merged with them. They are inserted first, and it follows in
    //    isolated synchronous inserts of at most 100 days.
    recorded.lock().clear();
    let dir = tempfile::tempdir()?;
    let wal = LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?;
    let today = format!(
        "{{\"_id\":\"today\",\"time\":\"{} 10:00:00.000000000\",\"body\":\"msg\"}}\n",
        chrono::Utc::now().format("%Y-%m-%d")
    );
    for payload in [today.clone(), wide, today] {
        wal.append_sync(&WalRecord {
            table: "LogItemV3".into(),
            payload: payload.into_bytes(),
        })?;
    }

    let report = client.flush_wal_detailed(&wal).await?;
    assert_eq!(report.dead_lettered_records, 0);
    assert_eq!(report.flushed_records, 3);
    let wal_calls = recorded.lock().clone();
    let (today, backfill) = wal_calls.split_first().ok_or("nothing was inserted")?;
    assert!(today.0.contains("async_insert=1"), "{}", today.0);
    assert_eq!(today.1, 2);
    assert!(backfill
        .iter()
        .all(|(line, _)| line.contains("async_insert=0")));
    let mut rows: Vec<usize> = backfill.iter().map(|(_, rows)| *rows).collect();
    rows.sort_unstable();
    assert_eq!(rows, [&[50], &[100; 12][..]].concat());

    handle.abort();
    Ok(())
}

/// `#21747`: while ClickHouse refuses inserts into one table (e.g. Code 252 TOO_MANY_PARTS),
/// rows of other tables in later WAL segments still drain and compact without waiting, and the
/// held table retries on its own backoff and drains once healed.
#[tokio::test]
async fn wal_flush_drains_healthy_tables_in_later_segments_while_one_table_returns_252(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let wal = LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?;

    // Segment 1: LogItemV3 (will be refused with Code 252).
    wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"log\":1}\n".to_vec(),
    })?;
    wal.seal_active_segment();

    // Segment 2: LogItemV3 (must be skipped once held in seg 1) + SpanItemV3 + MetricItemV3.
    wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"log\":2}\n".to_vec(),
    })?;
    wal.append_sync(&WalRecord {
        table: "SpanItemV3".into(),
        payload: b"{\"span\":1}\n".to_vec(),
    })?;
    wal.append_sync(&WalRecord {
        table: "MetricItemV3".into(),
        payload: b"{\"metric\":1}\n".to_vec(),
    })?;
    wal.seal_active_segment();

    // Segment 3: SpanItemV3 only (must drain AND compact completely).
    wal.append_sync(&WalRecord {
        table: "SpanItemV3".into(),
        payload: b"{\"span\":2}\n".to_vec(),
    })?;

    let refuse_logs = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let log_attempts = Arc::new(AtomicUsize::new(0));
    let delivered = Arc::new(Mutex::new(Vec::<String>::new()));

    let refuse_srv = Arc::clone(&refuse_logs);
    let log_attempts_srv = Arc::clone(&log_attempts);
    let delivered_srv = Arc::clone(&delivered);
    let (url, server) = spawn_custom_ch_server(move |path_query, _| {
        if path_query.contains("LogItemV3") {
            log_attempts_srv.fetch_add(1, Ordering::SeqCst);
            if refuse_srv.load(Ordering::SeqCst) {
                return (
                    "500 Internal Server Error",
                    b"Code: 252. DB::Exception: Too many parts (3001). (TOO_MANY_PARTS)".to_vec(),
                );
            }
            delivered_srv.lock().push("LogItemV3".to_string());
        } else if path_query.contains("SpanItemV3") {
            delivered_srv.lock().push("SpanItemV3".to_string());
        } else if path_query.contains("MetricItemV3") {
            delivered_srv.lock().push("MetricItemV3".to_string());
        }
        ("200 OK", Vec::new())
    })
    .await?;

    let client = ClickHouseClient::new(ClickHouseConfig::new(url))?;
    let mut holds = HashMap::new();
    let outcome = client
        .flush_wal_with_holds(
            &wal,
            &mut holds,
            Duration::from_secs(60),
            Duration::from_secs(60),
            &|_, _| {},
        )
        .await?;

    assert!(outcome.first_held_error.is_some());
    assert_eq!(outcome.held_tables, vec!["LogItemV3".to_string()]);
    assert_eq!(outcome.report.flushed_records, 3);
    assert_eq!(outcome.report.compacted_segments, 1);
    assert_eq!(
        log_attempts.load(Ordering::SeqCst),
        1,
        "LogItemV3 must not be retried in segment 2 after failing in segment 1"
    );
    assert!(holds.contains_key(&WalRows::of_now("LogItemV3")));

    // Both SpanItemV3 records and MetricItemV3 were delivered; only LogItemV3 remains in WAL.
    let remaining: Vec<String> = wal
        .read_all_sync()?
        .into_iter()
        .map(|(_, r)| r.table)
        .collect();
    assert_eq!(remaining, vec!["LogItemV3", "LogItemV3"]);

    // New SpanItemV3 batch arrives while LogItemV3 is still in its per-table backoff window:
    // SpanItemV3 flushes immediately and LogItemV3 makes ZERO ClickHouse requests.
    wal.append_sync(&WalRecord {
        table: "SpanItemV3".into(),
        payload: b"{\"span\":3}\n".to_vec(),
    })?;
    let outcome2 = client
        .flush_wal_with_holds(
            &wal,
            &mut holds,
            Duration::from_secs(60),
            Duration::from_secs(60),
            &|_, _| {},
        )
        .await?;
    assert_eq!(outcome2.report.flushed_records, 1);
    assert!(outcome2.first_held_error.is_none());
    assert_eq!(outcome2.held_tables, vec!["LogItemV3".to_string()]);
    assert_eq!(
        log_attempts.load(Ordering::SeqCst),
        1,
        "LogItemV3 must stay skipped while its hold backoff has not elapsed"
    );

    // Heal LogItemV3 and expire its hold: both LogItemV3 segments flush and compact.
    refuse_logs.store(false, Ordering::SeqCst);
    if let Some(hold) = holds.get_mut(&WalRows::of_now("LogItemV3")) {
        hold.retry_after = Instant::now();
    }
    let outcome3 = client
        .flush_wal_with_holds(
            &wal,
            &mut holds,
            Duration::from_secs(60),
            Duration::from_secs(60),
            &|_, _| {},
        )
        .await?;
    assert!(outcome3.first_held_error.is_none());
    assert!(outcome3.held_tables.is_empty());
    assert_eq!(outcome3.report.flushed_records, 2);
    assert!(holds.is_empty());
    assert!(wal.read_all_sync()?.is_empty());

    server.abort();
    Ok(())
}

/// A history is much work for ClickHouse, which may not get through it. What others send of now is
/// stored all the same meanwhile, and the history is tried again with fewer days at once.
#[tokio::test]
async fn a_history_that_clickhouse_does_not_take_holds_up_nothing_else(
) -> Result<(), Box<dyn std::error::Error>> {
    async fn flush(
        client: &ClickHouseClient,
        wal: &LocalDiskWal,
        holds: &mut HashMap<WalRows, WalTableHold>,
    ) -> Result<Vec<String>, ClickHouseError> {
        for hold in holds.values_mut() {
            hold.retry_after = Instant::now();
        }
        let minute = Duration::from_secs(60);
        let flushed = client.flush_wal_with_holds(wal, holds, minute, minute, &|_, _| {});
        Ok(flushed.await?.held_tables)
    }
    // A log of each of the `days`, which are so many days ago.
    let logs = |of: &str, days: std::ops::Range<i64>| {
        let now = chrono::Utc::now();
        let row = |day| {
            let time = (now - chrono::Duration::days(day)).format("%Y-%m-%d %H:%M:%S");
            format!("{{\"projectId\":\"{of}\",\"time\":\"{time}\"}}\n")
        };
        WalRecord {
            table: "LogItemV3".to_string(),
            payload: days.map(row).collect::<String>().into_bytes(),
        }
    };

    // Of the rows that ClickHouse is given by themselves it takes this many inserts.
    let takes = Arc::new(AtomicUsize::new(0));
    // The inserts it was given: whether by themselves, and of how many rows, which is of how many
    // days here.
    let given: Arc<Mutex<Vec<(bool, usize)>>> = Arc::default();
    let (takes_there, given_there) = (Arc::clone(&takes), Arc::clone(&given));
    let (url, server) = spawn_custom_ch_server(move |line, body| {
        let is_alone = line.contains("async_insert=0");
        given_there.lock().push((is_alone, body.lines().count()));
        let one_less = |left: usize| left.checked_sub(1);
        let sure = Ordering::SeqCst;
        if is_alone && takes_there.try_update(sure, sure, one_less).is_err() {
            let said = b"Code: 241. DB::Exception: Memory limit exceeded. (MEMORY_LIMIT_EXCEEDED)";
            return ("500 Internal Server Error", said.to_vec());
        }
        ("200 OK", Vec::new())
    })
    .await?;
    let given = || std::mem::take(&mut *given.lock());
    let client_of = |url: String| {
        let mut config = ClickHouseConfig::new(url);
        config.insert_settings.async_insert = true;
        config.insert_settings.max_concurrent_inserts = 1;
        ClickHouseClient::new(config)
    };
    let client = client_of(url)?;

    let dir = tempfile::tempdir()?;
    let wal = LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?;
    wal.append_sync(&logs("shop", 0..365))?;
    wal.seal_active_segment();
    wal.append_sync(&logs("bank", 0..1))?;

    // The logs of now, those of a later segment too, are stored in the first pass.
    let mut holds = HashMap::new();
    let history = [WalRows::of_a_history("LogItemV3").to_string()];
    assert_eq!(flush(&client, &wal, &mut holds).await?, history);
    assert_eq!(given(), [(false, 8), (true, 100), (false, 1)]);

    // That it could not be reached says nothing of how much it gets through.
    let away = client_of("http://127.0.0.1:1".to_string())?;
    for _ in 0..3 {
        assert_eq!(flush(&away, &wal, &mut holds).await?, history);
    }
    for days in [100, 50, 50, 25, 25, 12, 12, 6, 6, 3, 3, 1, 1, 1] {
        assert_eq!(flush(&client, &wal, &mut holds).await?, history);
        assert_eq!(given(), [(true, days)]);
    }

    // What is left of the history is written by itself, however few its days are by then.
    takes.store(340, Ordering::SeqCst);
    assert_eq!(flush(&client, &wal, &mut holds).await?, history);
    assert_eq!(given().len(), 341);
    wal.append_sync(&logs("bank", 0..1))?;
    assert_eq!(flush(&client, &wal, &mut holds).await?, history);
    assert_eq!(given(), [(true, 1), (false, 1)]);

    takes.store(usize::MAX, Ordering::SeqCst);
    assert!(flush(&client, &wal, &mut holds).await?.is_empty());
    assert_eq!(given(), [(true, 1); 17]);
    assert!(holds.is_empty());
    assert!(wal.read_all_sync()?.is_empty());
    server.abort();
    Ok(())
}

/// `#21749`: ClickHouse Code 60 (`UNKNOWN_TABLE`) and Code 81 (`UNKNOWN_DATABASE`) keep the
/// batch in the WAL (zero dead-lettering) and retry over a fresh TCP connection so a
/// load-balanced ClickHouse cluster can route to a host that already has the tables.
#[tokio::test]
async fn wal_flush_retries_code_60_and_81_on_fresh_connection_without_dead_lettering(
) -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let seen_ports = Arc::new(Mutex::new(Vec::<u16>::new()));
    let seen_conn_headers = Arc::new(Mutex::new(Vec::<bool>::new()));
    let attempt = Arc::new(AtomicUsize::new(0));

    let seen_ports_srv = Arc::clone(&seen_ports);
    let seen_conn_srv = Arc::clone(&seen_conn_headers);
    let attempt_srv = Arc::clone(&attempt);
    let server = tokio::spawn(async move {
        while let Ok((mut socket, peer)) = listener.accept().await {
            let seen_ports_conn = Arc::clone(&seen_ports_srv);
            let seen_conn_conn = Arc::clone(&seen_conn_srv);
            let attempt_conn = Arc::clone(&attempt_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                while let Ok(n) = socket.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let head = String::from_utf8_lossy(&buf[..n]);
                    let has_close = head.to_ascii_lowercase().contains("connection: close");
                    seen_ports_conn.lock().push(peer.port());
                    seen_conn_conn.lock().push(has_close);
                    let idx = attempt_conn.fetch_add(1, Ordering::SeqCst);
                    let (status, body) = match idx {
                        0 => (
                            "404 Not Found",
                            "Code: 60. DB::Exception: Table default.LogItemV3 does not exist. (UNKNOWN_TABLE)",
                        ),
                        1 => (
                            "404 Not Found",
                            "Code: 81. DB::Exception: Database default does not exist. (UNKNOWN_DATABASE)",
                        ),
                        _ => ("200 OK", ""),
                    };
                    // Keep connection alive on response 0 so we prove the client explicitly
                    // opens a fresh TCP connection on retry rather than reusing socket 0.
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                        body.len()
                    );
                    if socket.write_all(resp.as_bytes()).await.is_err() {
                        break;
                    }
                    if has_close {
                        break;
                    }
                }
            });
        }
    });

    let dir = tempfile::tempdir()?;
    let wal = LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?;
    wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"body\":\"saved\"}\n".to_vec(),
    })?;

    let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
    // Attempt 0: Code 60 UNKNOWN_TABLE -> transient error, NOT dead-lettered.
    assert!(client.flush_wal_detailed(&wal).await.is_err());
    assert_eq!(wal.dead_letter_count(), 0);
    assert_eq!(wal.read_all_sync()?.len(), 1);

    // Attempt 1: Code 81 UNKNOWN_DATABASE -> retried on fresh TCP connection, NOT dead-lettered.
    assert!(client.flush_wal_detailed(&wal).await.is_err());
    assert_eq!(wal.dead_letter_count(), 0);
    assert_eq!(wal.read_all_sync()?.len(), 1);

    // Attempt 2: Host has tables -> retried on fresh TCP connection, flushed and compacted.
    let report = client.flush_wal_detailed(&wal).await?;
    assert_eq!(report.flushed_records, 1);
    assert_eq!(report.dead_lettered_records, 0);
    assert_eq!(wal.dead_letter_count(), 0);
    assert!(wal.read_all_sync()?.is_empty());

    let ports = seen_ports.lock().clone();
    let conn_headers = seen_conn_headers.lock().clone();
    assert_eq!(ports.len(), 3);
    assert_ne!(
        ports[0], ports[1],
        "retry after Code 60 must use a fresh TCP connection"
    );
    assert_ne!(
        ports[1], ports[2],
        "retry after Code 81 must use a fresh TCP connection"
    );
    assert_eq!(conn_headers, vec![false, true, true]);

    server.abort();
    Ok(())
}

#[tokio::test]
async fn wal_flush_classifies_row_data_vs_storage_refusal_and_isolates_records_across_projects(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Classification separates sender row-data refusals from ClickHouse storage/table refusals.
    for row_data_err in [
        ClickHouseError::Http(
            "insert HTTP 400: Code: 407. DB::Exception: Decimal value is too big (DECIMAL_OVERFLOW)"
                .into(),
        ),
        ClickHouseError::Http(
            "insert HTTP 400: Code: 41. DB::Exception: Cannot parse DateTime (CANNOT_PARSE_DATETIME)"
                .into(),
        ),
        ClickHouseError::Http(
            "insert HTTP 400: Code: 27. DB::Exception: bad json (CANNOT_PARSE_INPUT_ASSERTION_FAILED)"
                .into(),
        ),
        ClickHouseError::Http(
            "telemetry writer HTTP 400: {\"message\":\"bad row\",\"rowsRefused\":true}".into(),
        ),
    ] {
        assert!(is_row_data_clickhouse_error(&row_data_err), "{row_data_err}");
    }
    for storage_err in [
        ClickHouseError::Http(
            "insert HTTP 400: Code: 16. DB::Exception: No such column in table (NO_SUCH_COLUMN_IN_TABLE)"
                .into(),
        ),
        ClickHouseError::Http(
            "insert HTTP 500: Code: 252. DB::Exception: Too many partitions for single insert block"
                .into(),
        ),
        ClickHouseError::Http(
            "insert HTTP 507: Code: 243. DB::Exception: not enough space (NOT_ENOUGH_SPACE)".into(),
        ),
        ClickHouseError::TooLarge {
            limit: ReadLimit::Answer,
            message: "over limit".into(),
        },
    ] {
        assert!(
            !is_row_data_clickhouse_error(&storage_err),
            "{storage_err}"
        );
    }

    // 2. Project A sends 100 bad rows (Code 407, exhausting its own 64-split budget) in one WAL
    //    record; Project B sends 20 WAL records of 20 good rows each (400 rows) in the same
    //    segment. All 400 of Project B's rows must be flushed without counting as storage loss.
    let stored_rows: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stored_srv = Arc::clone(&stored_rows);
    let (ch_url, ch_handle) = spawn_custom_ch_server(move |_, body| {
        if body.contains("\"bad\":true") {
            (
                "400 Bad Request",
                b"Code: 407. DB::Exception: Decimal value overflow (DECIMAL_OVERFLOW)".to_vec(),
            )
        } else if body.contains("\"schema_refused\":true") {
            (
                "400 Bad Request",
                b"Code: 16. DB::Exception: No such column in table (NO_SUCH_COLUMN_IN_TABLE)"
                    .to_vec(),
            )
        } else {
            let mut guard = stored_srv.lock();
            for line in body.lines().filter(|l| !l.trim().is_empty()) {
                guard.push(line.to_string());
            }
            ("200 OK", Vec::new())
        }
    })
    .await?;

    let dir = tempfile::tempdir()?;
    let wal = LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?;

    // One WAL record for Project A: 100 bad rows interleaved with 20 good rows (> 64 splits).
    let mut proj_a_payload = String::new();
    for i in 0..100 {
        proj_a_payload.push_str(&format!(
            "{{\"projectId\":\"proj-a\",\"seq\":{i},\"bad\":true}}\n"
        ));
    }
    for i in 0..20 {
        proj_a_payload.push_str(&format!(
            "{{\"projectId\":\"proj-a\",\"seq\":{i},\"bad\":false}}\n"
        ));
    }
    wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: proj_a_payload.into_bytes(),
    })?;

    // 20 separate WAL records for Project B (400 good rows total) coalesced with Project A.
    for batch_idx in 0..20 {
        let mut proj_b_payload = String::new();
        for row_idx in 0..20 {
            proj_b_payload.push_str(&format!(
                "{{\"projectId\":\"proj-b\",\"batch\":{batch_idx},\"row\":{row_idx}}}\n"
            ));
        }
        wal.append_sync(&WalRecord {
            table: "LogItemV3".into(),
            payload: proj_b_payload.into_bytes(),
        })?;
    }

    let client = ClickHouseClient::new(ClickHouseConfig::new(ch_url.clone()))?;
    let report = client.flush_wal_detailed(&wal).await?;
    let proj_b_stored = stored_rows
        .lock()
        .iter()
        .filter(|line| line.contains("\"projectId\":\"proj-b\""))
        .count();
    assert_eq!(proj_b_stored, 400, "all 400 rows of Project B must survive");
    assert!(report.row_data_rejected_records > 0);
    assert_eq!(report.storage_refused_records, 0);
    assert_eq!(report.storage_refused_since, None);
    assert_eq!(
        report.dead_lettered_records,
        report.row_data_rejected_records
    );

    // 3. Even inside a single mixed-project WAL record, Project B's rows are isolated by
    //    projectId and survive Project A's 100 bad rows.
    stored_rows.lock().clear();
    let mut mixed_payload = String::new();
    for i in 0..100 {
        mixed_payload.push_str(&format!(
            "{{\"projectId\":\"proj-a\",\"seq\":{i},\"bad\":true}}\n"
        ));
    }
    for i in 0..50 {
        mixed_payload.push_str(&format!("{{\"projectId\":\"proj-b\",\"seq\":{i}}}\n"));
    }
    wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: mixed_payload.into_bytes(),
    })?;
    let mixed_report = client.flush_wal_detailed(&wal).await?;
    let proj_b_mixed = stored_rows
        .lock()
        .iter()
        .filter(|line| line.contains("\"projectId\":\"proj-b\""))
        .count();
    assert_eq!(proj_b_mixed, 50);
    assert!(mixed_report.row_data_rejected_records > 0);
    assert_eq!(mixed_report.storage_refused_records, 0);
    assert_eq!(mixed_report.storage_refused_since, None);

    // 4. Genuine table/storage refusal records storage_refused_records & storage_refused_since.
    wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"projectId\":\"proj-c\",\"schema_refused\":true}\n".to_vec(),
    })?;
    let storage_report = client.flush_wal_detailed(&wal).await?;
    assert_eq!(storage_report.storage_refused_records, 1);
    assert_eq!(storage_report.row_data_rejected_records, 0);
    assert!(storage_report.storage_refused_since.is_some());

    ch_handle.abort();
    Ok(())
}

/// So many bytes of rows, whole ones.
fn rows_of(bytes: usize) -> Vec<u8> {
    let row = concat!(
        r#"{"projectId":"shop","time":"2026-01-01 00:00:00","body":"GET /"}"#,
        "\n"
    );
    row.repeat(bytes / row.len()).into_bytes()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn others_go_on_while_a_large_insert_is_packed(
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let client = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let packs = async move {
        let others = OtherWork::begin();
        for (rows, goes_on) in [(rows_of(10_000), false), (rows_of(4_000_000), true)] {
            let packed = client.insert_body(&rows).await?;
            assert!(packed.len() < rows.len() / 2, "{}", packed.len());
            let went_on = others.goes_on_during(|| client.insert_body(&rows)).await;
            assert_eq!(went_on, goes_on, "{} bytes", rows.len());
        }
        Ok(())
    };
    tokio::spawn(packs).await?
}

/// Whoever hears of an insert reads its rows, which takes longer than to pack them.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn others_go_on_while_a_large_insert_is_told_of() -> Result<(), Box<dyn std::error::Error>> {
    let (url, server) = spawn_custom_ch_server(|_, _| ("200 OK", Vec::new())).await?;
    let inserting = || ClickHouseClient::new(ClickHouseConfig::new(url.clone()));
    let env = EnvSource::from_pairs([("TELEMETRY_WRITER_URL", url.as_str())]);
    let settings = TelemetryWriterSettings::from_env(&env, &mut Vec::new()).ok_or("no writer")?;
    let writer = TelemetryWriterClient::new(settings, "key")?;
    for (client, how) in [
        (inserting()?, "into ClickHouse"),
        (inserting()?.delivering_through(writer), "by a writer"),
    ] {
        let went_on = Arc::new(Mutex::new(Vec::new()));
        let hearer = |name| -> ClickHouseInsertObserver {
            let went_on = Arc::clone(&went_on);
            Arc::new(move |_, _| went_on.lock().push((name, others_go_on())))
        };
        assert!(client.set_insert_observer(hearer("stored")));
        assert!(client.set_received_telemetry_observer(hearer("received")));
        let dir = tempfile::tempdir()?;
        let wal = LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?;
        wal.append_sync(&WalRecord {
            table: "LogItemV3".into(),
            payload: rows_of(1_000_000),
        })?;
        let flushes = async move { client.flush_wal_detailed(&wal).await };
        let report = tokio::spawn(flushes).await??;
        assert_eq!(report.flushed_records, 1, "{how}");
        let told = [("stored", true), ("received", true)];
        assert_eq!(*went_on.lock(), told, "{how}");
    }

    let client = inserting()?;
    let (tells, told) = mpsc::channel();
    assert!(
        client.set_received_telemetry_observer(Arc::new(move |_, _| {
            let _ = tells.send(others_go_on());
        }))
    );
    let rows = rows_of(1_000_000);
    let inserts = async move { client.insert_received_telemetry("LogItemV3", &rows).await };
    tokio::spawn(inserts).await??;
    assert_eq!(told.recv(), Ok(true));
    server.abort();
    Ok(())
}
