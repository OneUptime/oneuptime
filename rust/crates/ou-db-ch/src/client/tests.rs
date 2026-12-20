use super::wal_flush::*;
use super::*;
use crate::settings::ClickHouseInsertSettings;
use crate::wal::WalRecord;
use ou_config::{ClickHouseReadEndpoint, EnvSource};
use ou_runtime::app_metrics::database::{self as db_metrics};
use parking_lot::Mutex;
use std::sync::Arc;

#[test]
fn a_batch_is_in_flight_until_it_is_finished_or_dropped() {
    let record = WalRecord {
        table: "oneuptime.LogItemV3".to_string(),
        payload: b"{}\n".to_vec(),
    };
    let finished = FlushedBatch::start(&record);
    let dropped = FlushedBatch::start(&record);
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
                    ndjson_rows(&batch.payload),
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
    assert!(is_permanent_clickhouse_insert_error(&ClickHouseError::Http(
        "insert HTTP 404 Not Found: Code: 60. DB::Exception: Table does not exist (UNKNOWN_TABLE)".into()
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
        "insert HTTP 404 Not Found: Code: 60. DB::Exception: Unknown table (UNKNOWN_TABLE)".into()
    )));
    assert!(!is_table_level_clickhouse_error(&ClickHouseError::Http(
        "insert HTTP 400 Bad Request: Code: 27. DB::Exception: Cannot parse (CANNOT_PARSE_INPUT_ASSERTION_FAILED)".into()
    )));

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
