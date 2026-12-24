//! Wire-protocol integration and unit tests for the MySQL and Microsoft SQL Server
//! external `DataSourceExecutor` connectors (#14135):
//! - MySQL (`sqlx::mysql`): `test_connection`, `Table` & `TimeSeries` queries,
//!   `SET SESSION MAX_EXECUTION_TIME` (best-effort for MariaDB), `SET SESSION SQL_SELECT_LIMIT`,
//!   `START TRANSACTION READ ONLY`, `ROLLBACK`, `SqlQueryGuard`, SSRF egress block, error redaction;
//! - Microsoft SQL Server (`tiberius` TDS 7.3): `test_connection`, `Table` & `TimeSeries` queries,
//!   `BEGIN TRANSACTION`, `SET ROWCOUNT`, `IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION`,
//!   T-SQL `SqlQueryGuard`, SSRF egress block, and `ColumnData` decoding.
use crate::common::TestResult;
use chrono::{Duration, Utc};
use ou_domain_platform::live_data_source::{
    mssql_cell_to_json, sanitize_sql_error, LiveDataSourceExecutor,
};
use ou_domain_platform::state::{DataSourceExecutor, DataSourceQueryRequest, DataSourceRecord};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::net::SocketAddr;
use std::sync::Arc;
use tiberius::ColumnData;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use uuid::Uuid;

// ============================================================================
// Minimal Wire-Protocol Fake MySQL Server
// ============================================================================

const MYSQL_OK: &[u8] = &[0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00];
const MYSQL_EOF: &[u8] = &[0xfe, 0x00, 0x00, 0x02, 0x00];
const MYSQL_TYPE_LONG: u8 = 0x03;
const MYSQL_TYPE_DATETIME: u8 = 0x0c;
const MYSQL_TYPE_VAR_STRING: u8 = 0xfd;

#[derive(Clone)]
enum FakeAnswer {
    Done,
    Error(u16, String),
    Rows(Vec<(String, u8)>, Vec<Vec<Option<Vec<u8>>>>),
}

type FakeScript = Arc<dyn Fn(&str) -> FakeAnswer + Send + Sync>;

struct RunningFake {
    addr: SocketAddr,
    statements: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl RunningFake {
    fn recorded(&self) -> Vec<String> {
        self.statements.lock().clone()
    }
}

impl Drop for RunningFake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn mysql_write(
    socket: &mut TcpStream,
    mut seq: u8,
    packets: &[Vec<u8>],
) -> std::io::Result<()> {
    let mut out = Vec::new();
    for payload in packets {
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes()[..3]);
        out.push(seq);
        out.extend_from_slice(payload);
        seq = seq.wrapping_add(1);
    }
    socket.write_all(&out).await
}

async fn mysql_read(socket: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut hdr = [0u8; 4];
    socket.read_exact(&mut hdr).await?;
    let len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], 0]) as usize;
    let mut buf = vec![0u8; len];
    socket.read_exact(&mut buf).await?;
    Ok(buf)
}

fn mysql_lenenc(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![bytes.len() as u8];
    out.extend_from_slice(bytes);
    out
}

fn mysql_err_packet(code: u16, msg: &str) -> Vec<u8> {
    let mut out = vec![0xff];
    out.extend_from_slice(&code.to_le_bytes());
    out.extend_from_slice(b"#HY000");
    out.extend_from_slice(msg.as_bytes());
    out
}

fn mysql_col_packets(cols: &[(String, u8)]) -> Vec<Vec<u8>> {
    let mut pkts = Vec::new();
    for (name, col_type) in cols {
        let mut def = Vec::new();
        for part in ["def", "", "", ""] {
            def.extend(mysql_lenenc(part.as_bytes()));
        }
        def.extend(mysql_lenenc(name.as_bytes()));
        def.extend(mysql_lenenc(name.as_bytes()));
        def.push(0x0c);
        def.extend_from_slice(&0x21u16.to_le_bytes()); // utf8
        def.extend_from_slice(&255u32.to_le_bytes());
        def.push(*col_type);
        def.extend_from_slice(&0u16.to_le_bytes());
        def.extend_from_slice(&[0, 0, 0]);
        pkts.push(def);
    }
    pkts.push(MYSQL_EOF.to_vec());
    pkts
}

/// What a prepared statement is answered with: its number, and the columns it gives.
fn mysql_prepared_packets(cols: &[(String, u8)]) -> Vec<Vec<u8>> {
    let mut pkts = vec![vec![0, 1, 0, 0, 0, cols.len() as u8, 0, 0, 0, 0, 0, 0]];
    if !cols.is_empty() {
        pkts.extend(mysql_col_packets(cols));
    }
    pkts
}

fn mysql_rows_packets(cols: &[(String, u8)], rows: &[Vec<Option<Vec<u8>>>]) -> Vec<Vec<u8>> {
    let mut pkts = vec![vec![cols.len() as u8]];
    pkts.extend(mysql_col_packets(cols));
    for row in rows {
        let mut pkt = Vec::new();
        for cell in row {
            match cell {
                Some(b) => pkt.extend(mysql_lenenc(b)),
                None => pkt.push(0xfb),
            }
        }
        pkts.push(pkt);
    }
    pkts.push(MYSQL_EOF.to_vec());
    pkts
}

async fn start_fake_mysql(script: FakeScript) -> std::io::Result<RunningFake> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let statements = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&statements);
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let script = Arc::clone(&script);
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                let mut hs = vec![0x0a];
                hs.extend_from_slice(b"8.0.36-fake\0");
                hs.extend_from_slice(&7u32.to_le_bytes());
                hs.extend_from_slice(b"abcdefgh\0");
                hs.extend_from_slice(&0xf7ffu16.to_le_bytes());
                hs.push(0xff);
                hs.extend_from_slice(&0x0002u16.to_le_bytes());
                hs.extend_from_slice(&0x002au16.to_le_bytes());
                hs.push(21);
                hs.extend_from_slice(&[0; 10]);
                hs.extend_from_slice(b"ijklmnopqrst\0");
                hs.extend_from_slice(b"mysql_native_password\0");
                if mysql_write(&mut socket, 0, &[hs]).await.is_err() {
                    return;
                }
                if mysql_read(&mut socket).await.is_err() {
                    return;
                }
                if mysql_write(&mut socket, 2, &[MYSQL_OK.to_vec()])
                    .await
                    .is_err()
                {
                    return;
                }
                while let Ok(cmd) = mysql_read(&mut socket).await {
                    let sql = String::from_utf8_lossy(&cmd[1..]).into_owned();
                    let is_prepare = match cmd.first() {
                        Some(0x03) => false,
                        Some(0x16) => true,
                        // COM_STMT_CLOSE has no answer.
                        Some(0x19) => continue,
                        _ => break,
                    };
                    log.lock().push(if is_prepare {
                        format!("<prepare> {sql}")
                    } else {
                        sql.clone()
                    });
                    let reply = match script(&sql) {
                        FakeAnswer::Error(code, msg) => vec![mysql_err_packet(code, &msg)],
                        FakeAnswer::Rows(cols, _) if is_prepare => mysql_prepared_packets(&cols),
                        FakeAnswer::Done if is_prepare => mysql_prepared_packets(&[]),
                        FakeAnswer::Done => vec![MYSQL_OK.to_vec()],
                        FakeAnswer::Rows(cols, rows) => mysql_rows_packets(&cols, &rows),
                    };
                    if mysql_write(&mut socket, 1, &reply).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    Ok(RunningFake {
        addr,
        statements,
        task,
    })
}

// ============================================================================
// Minimal Wire-Protocol Fake SQL Server (TDS 7.3)
// ============================================================================

async fn tds_read(socket: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut hdr = [0u8; 8];
        socket.read_exact(&mut hdr).await?;
        let status = hdr[1];
        let len = usize::from(u16::from_be_bytes([hdr[2], hdr[3]]));
        let mut body = vec![0u8; len.saturating_sub(8)];
        socket.read_exact(&mut body).await?;
        out.extend_from_slice(&body);
        if (status & 0x01) != 0 {
            return Ok(out);
        }
    }
}

async fn tds_write(socket: &mut TcpStream, payload: &[u8]) -> std::io::Result<()> {
    let mut pkt = vec![0x04, 0x01];
    pkt.extend_from_slice(&((payload.len() + 8) as u16).to_be_bytes());
    pkt.extend_from_slice(&[0, 0, 1, 0]);
    pkt.extend_from_slice(payload);
    socket.write_all(&pkt).await?;
    socket.flush().await
}

fn utf16le(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn tds_b_varchar(s: &str) -> Vec<u8> {
    let mut out = vec![s.encode_utf16().count() as u8];
    out.extend(utf16le(s));
    out
}

fn tds_done(status: u16, rows: u64) -> Vec<u8> {
    let mut out = vec![0xfd];
    out.extend_from_slice(&status.to_le_bytes());
    out.extend_from_slice(&0xc1u16.to_le_bytes());
    out.extend_from_slice(&rows.to_le_bytes());
    out
}

fn tds_error_token(code: u32, msg: &str) -> Vec<u8> {
    let mut body = code.to_le_bytes().to_vec();
    body.extend_from_slice(&[1, 16]);
    body.extend_from_slice(&(msg.encode_utf16().count() as u16).to_le_bytes());
    body.extend(utf16le(msg));
    body.extend(tds_b_varchar("fake-mssql"));
    body.extend(tds_b_varchar(""));
    body.extend_from_slice(&1u32.to_le_bytes());
    let mut out = vec![0xaa];
    out.extend_from_slice(&(body.len() as u16).to_le_bytes());
    out.extend(body);
    out.extend(tds_done(0x02, 0));
    out
}

#[derive(Clone)]
struct TdsFakeCol {
    name: String,
    type_info: Vec<u8>,
}

#[derive(Clone)]
enum TdsFakeAnswer {
    Done,
    Error(u32, String),
    Rows(Vec<TdsFakeCol>, Vec<Vec<Vec<u8>>>),
}

type TdsScript = Arc<dyn Fn(&str) -> TdsFakeAnswer + Send + Sync>;

fn tds_result_set(cols: &[TdsFakeCol], rows: &[Vec<Vec<u8>>]) -> Vec<u8> {
    let mut out = vec![0x81];
    out.extend_from_slice(&(cols.len() as u16).to_le_bytes());
    for col in cols {
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0x0001u16.to_le_bytes());
        out.extend_from_slice(&col.type_info);
        out.extend(tds_b_varchar(&col.name));
    }
    for row in rows {
        out.push(0xd1);
        for cell in row {
            out.extend_from_slice(cell);
        }
    }
    out.extend(tds_done(0x10, rows.len() as u64));
    out
}

async fn start_fake_mssql(script: TdsScript) -> std::io::Result<RunningFake> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let statements = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&statements);
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let script = Arc::clone(&script);
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                // PRELOGIN
                if tds_read(&mut socket).await.is_err() {
                    return;
                }
                let mut prelogin = Vec::new();
                for (tok, off, len) in [(0u8, 16u16, 6u16), (1, 22, 1), (2, 23, 1)] {
                    prelogin.push(tok);
                    prelogin.extend_from_slice(&off.to_be_bytes());
                    prelogin.extend_from_slice(&len.to_be_bytes());
                }
                prelogin.push(0xff);
                // ENCRYPTION = 0x02 (NotSupported)
                prelogin.extend_from_slice(&[15, 0, 0x07, 0xd0, 0, 0, 0x02, 0x00]);
                if tds_write(&mut socket, &prelogin).await.is_err() {
                    return;
                }
                // LOGIN7
                if tds_read(&mut socket).await.is_err() {
                    return;
                }
                let mut ack = vec![1];
                ack.extend_from_slice(&0x7400_0004u32.to_be_bytes());
                ack.extend(tds_b_varchar("Microsoft SQL Server"));
                ack.extend_from_slice(&0x0f00_07d0u32.to_le_bytes());
                let mut login_resp = vec![0xad];
                login_resp.extend_from_slice(&(ack.len() as u16).to_le_bytes());
                login_resp.extend(ack);
                login_resp.extend(tds_done(0, 0));
                if tds_write(&mut socket, &login_resp).await.is_err() {
                    return;
                }
                // SQL_BATCH loop
                while let Ok(payload) = tds_read(&mut socket).await {
                    if payload.len() < 4 {
                        break;
                    }
                    let hdr_len =
                        u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                            as usize;
                    let text_bytes = payload.get(hdr_len..).unwrap_or_default();
                    let u16s: Vec<u16> = text_bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .collect();
                    let sql = String::from_utf16_lossy(&u16s);
                    log.lock().push(sql.clone());
                    let reply = match script(&sql) {
                        TdsFakeAnswer::Done => tds_done(0, 0),
                        TdsFakeAnswer::Error(code, msg) => tds_error_token(code, &msg),
                        TdsFakeAnswer::Rows(cols, rows) => tds_result_set(&cols, &rows),
                    };
                    if tds_write(&mut socket, &reply).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    Ok(RunningFake {
        addr,
        statements,
        task,
    })
}

// ============================================================================
// Tests
// ============================================================================

#[tokio::test]
async fn mysql_connector_runs_read_only_queries_test_connection_and_guards() -> TestResult {
    let fake = start_fake_mysql(Arc::new(|sql: &str| {
        // Simulate MariaDB where MAX_EXECUTION_TIME is unknown -> connector must ignore gracefully!
        if sql.starts_with("SET SESSION MAX_EXECUTION_TIME") {
            return FakeAnswer::Error(1193, "Unknown system variable 'MAX_EXECUTION_TIME'".into());
        }
        if sql.starts_with("SET SESSION SQL_SELECT_LIMIT")
            || sql == "START TRANSACTION READ ONLY"
            || sql == "ROLLBACK"
        {
            return FakeAnswer::Done;
        }
        if sql == "SELECT 1" {
            return FakeAnswer::Rows(
                vec![("1".to_string(), MYSQL_TYPE_LONG)],
                vec![vec![Some(b"1".to_vec())]],
            );
        }
        if sql.contains("error_secret_leak") {
            return FakeAnswer::Error(
                1045,
                "Access denied for user 'readonly_user'@'127.0.0.1' password=super-secret-pass"
                    .into(),
            );
        }
        if sql.contains("FROM metrics") {
            return FakeAnswer::Rows(
                vec![
                    ("timestamp".to_string(), MYSQL_TYPE_DATETIME),
                    ("value".to_string(), MYSQL_TYPE_LONG),
                    ("host".to_string(), MYSQL_TYPE_VAR_STRING),
                ],
                vec![
                    vec![
                        Some(b"2026-01-15 10:00:00".to_vec()),
                        Some(b"42".to_vec()),
                        Some(b"web-01".to_vec()),
                    ],
                    vec![
                        Some(b"2026-01-15 10:05:00".to_vec()),
                        Some(b"84".to_vec()),
                        Some(b"web-01".to_vec()),
                    ],
                ],
            );
        }
        FakeAnswer::Done
    }))
    .await?;

    let ds = DataSourceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "Prod MySQL".to_string(),
        data_source_type: "MySQL".to_string(),
        database_host: Some("127.0.0.1".to_string()),
        database_port: Some(fake.addr.port()),
        database_name: Some("analytics".to_string()),
        username: Some("readonly_user".to_string()),
        password: Some("super-secret-pass".to_string()),
        ..DataSourceRecord::default()
    };

    // 1. Default SSRF policy (private networks blocked) rejects 127.0.0.1 BEFORE dialing.
    let strict_exec = LiveDataSourceExecutor::new(None, SsrfPolicy::default());
    let blocked = strict_exec.test_connection(&ds).await;
    assert!(blocked.is_err());
    assert!(fake.recorded().is_empty(), "must not dial blocked host");

    // 2. Allowed private networks -> test_connection runs SELECT 1.
    let exec = LiveDataSourceExecutor::new(
        None,
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        },
    );
    exec.test_connection(&ds).await?;
    assert!(fake.recorded().iter().any(|s| s == "SELECT 1"));

    let now = Utc::now();
    let start = now - Duration::hours(1);

    // 3. SqlQueryGuard rejects write / stacked / MySQL conditional comment BEFORE dialing.
    let before_count = fake.recorded().len();
    for bad in [
        "DELETE FROM metrics",
        "SELECT 1; DROP TABLE metrics",
        "SELECT /*!50000 DROP TABLE x */ 1",
    ] {
        let err = exec
            .execute_query(DataSourceQueryRequest {
                project_id: &ds.project_id,
                source: Some(&ds),
                query: bad,
                result_kind: "Table",
                start_date: start,
                end_date: now,
                step_in_seconds: None,
                service_ids: None,
                excluded_service_ids: None,
                series_labels: None,
            })
            .await;
        assert!(err.is_err(), "expected guard error for: {bad}");
    }
    assert_eq!(
        fake.recorded().len(),
        before_count,
        "SqlQueryGuard must reject before dialing MySQL"
    );

    // 4. Table query runs session setup + START TRANSACTION READ ONLY + SELECT + ROLLBACK.
    let tbl = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &ds.project_id,
            source: Some(&ds),
            query: "SELECT timestamp, value, host FROM metrics WHERE created_at >= $__startTime;",
            result_kind: "Table",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await?;
    assert_eq!(tbl.result_kind, "Table");
    assert_eq!(tbl.result["rows"].as_array().map(Vec::len), Some(2));
    assert_eq!(tbl.result["rows"][0]["value"], json!(42.0));
    assert_eq!(tbl.result["rows"][0]["host"], json!("web-01"));

    let stmts = fake.recorded();
    assert!(stmts
        .iter()
        .any(|s| s.starts_with("SET SESSION MAX_EXECUTION_TIME =")));
    assert!(stmts
        .iter()
        .any(|s| s == "SET SESSION SQL_SELECT_LIMIT = 1001"));
    // MySQL reads the text as one statement to prepare, and then runs the same text.
    let [.., begin, prepared, run, end] = stmts.as_slice() else {
        return Err("expected the statements of a transaction".into());
    };
    assert_eq!(begin, "START TRANSACTION READ ONLY");
    assert!(run.starts_with("SELECT timestamp, value, host FROM metrics"));
    assert_eq!(prepared, &format!("<prepare> {run}"));
    assert_eq!(end, "ROLLBACK");

    // 5. TimeSeries query shapes timestamp + value into aggregated series.
    let ts = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &ds.project_id,
            source: Some(&ds),
            query: "SELECT timestamp, value, host FROM metrics",
            result_kind: "TimeSeries",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await?;
    assert_eq!(ts.result_kind, "TimeSeries");
    let ts_pts = ts.result["data"]
        .as_array()
        .ok_or("expected array of TimeSeries points")?;
    assert_eq!(ts_pts.len(), 2);
    assert_eq!(ts_pts[0]["value"], json!(42.0));
    assert_eq!(ts_pts[1]["value"], json!(84.0));

    // 6. Driver error redacts password, username, and host.
    let err = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &ds.project_id,
            source: Some(&ds),
            query: "SELECT error_secret_leak FROM dual",
            result_kind: "Table",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await
        .err()
        .ok_or("expected MySQL error")?;
    assert!(!err.contains("super-secret-pass"), "password leaked: {err}");
    assert!(!err.contains("readonly_user"), "username leaked: {err}");
    assert!(!err.contains("127.0.0.1"), "host leaked: {err}");

    Ok(())
}

#[tokio::test]
async fn sql_server_connector_runs_rolled_back_tds_queries_test_connection_and_guards() -> TestResult
{
    // INTNTYPE (0x26, max_len 4) and NVARCHAR (0xe7, max_len 200, collation 5 bytes)
    let int_col = TdsFakeCol {
        name: "answer".to_string(),
        type_info: vec![0x26, 0x04],
    };
    let str_col = TdsFakeCol {
        name: "service".to_string(),
        type_info: vec![0xe7, 0xc8, 0x00, 0x09, 0x04, 0xd0, 0x00, 0x34],
    };
    let ts_col = TdsFakeCol {
        name: "timestamp".to_string(),
        type_info: vec![0xe7, 0xc8, 0x00, 0x09, 0x04, 0xd0, 0x00, 0x34],
    };
    let val_col = TdsFakeCol {
        name: "value".to_string(),
        type_info: vec![0x26, 0x04],
    };

    let fake = start_fake_mssql(Arc::new(move |sql: &str| {
        if sql == "BEGIN TRANSACTION"
            || sql.starts_with("SET ROWCOUNT ")
            || sql == "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION"
        {
            return TdsFakeAnswer::Done;
        }
        if sql == "SELECT 1" {
            let mut cell = vec![4u8];
            cell.extend_from_slice(&1i32.to_le_bytes());
            return TdsFakeAnswer::Rows(vec![int_col.clone()], vec![vec![cell]]);
        }
        if sql.contains("boom_secret") {
            return TdsFakeAnswer::Error(
                50000,
                "Login failed for sa with mssql-secret-pw on 127.0.0.1".into(),
            );
        }
        if sql.contains("FROM dbo.orders") {
            let mut int_cell = vec![4u8];
            int_cell.extend_from_slice(&99i32.to_le_bytes());
            let svc_utf16 = utf16le("checkout");
            let mut str_cell = (svc_utf16.len() as u16).to_le_bytes().to_vec();
            str_cell.extend(svc_utf16);
            return TdsFakeAnswer::Rows(
                vec![int_col.clone(), str_col.clone()],
                vec![vec![int_cell, str_cell]],
            );
        }
        if sql.contains("FROM dbo.series") {
            let ts_u16 = utf16le("2026-01-15T12:00:00Z");
            let mut ts_cell = (ts_u16.len() as u16).to_le_bytes().to_vec();
            ts_cell.extend(ts_u16);
            let mut v_cell = vec![4u8];
            v_cell.extend_from_slice(&123i32.to_le_bytes());
            return TdsFakeAnswer::Rows(
                vec![ts_col.clone(), val_col.clone()],
                vec![vec![ts_cell, v_cell]],
            );
        }
        TdsFakeAnswer::Done
    }))
    .await?;

    let ds = DataSourceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "Prod SQL Server".to_string(),
        data_source_type: "Microsoft SQL Server".to_string(),
        database_host: Some("127.0.0.1".to_string()),
        database_port: Some(fake.addr.port()),
        database_name: Some("reporting".to_string()),
        username: Some("sa".to_string()),
        password: Some("mssql-secret-pw".to_string()),
        ..DataSourceRecord::default()
    };

    // 1. Default SSRF policy blocks 127.0.0.1 before dialing.
    let strict_exec = LiveDataSourceExecutor::new(None, SsrfPolicy::default());
    assert!(strict_exec.test_connection(&ds).await.is_err());
    assert!(fake.recorded().is_empty());

    // 2. Allowed private networks -> test_connection runs BEGIN + SET ROWCOUNT 1 + SELECT 1 + ROLLBACK.
    let exec = LiveDataSourceExecutor::new(
        None,
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        },
    );
    exec.test_connection(&ds).await?;
    let stmts_after_test = fake.recorded();
    assert!(stmts_after_test.iter().any(|s| s == "BEGIN TRANSACTION"));
    assert!(stmts_after_test.iter().any(|s| s == "SET ROWCOUNT 1"));
    assert!(stmts_after_test.iter().any(|s| s == "SELECT 1"));
    assert!(stmts_after_test
        .iter()
        .any(|s| s == "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION"));

    let now = Utc::now();
    let start = now - Duration::hours(1);

    // 3. T-SQL SqlQueryGuard blocks semicolon-less stacked batches, sp_*/xp_*, WAITFOR, OPENROWSET.
    let before = fake.recorded().len();
    for bad in [
        "SELECT 1 DROP TABLE dbo.orders",
        "EXEC sp_executesql N'SELECT 1'",
        "SELECT 1 WAITFOR DELAY '00:00:05'",
        "SELECT * FROM OPENROWSET('SQLNCLI', 'x', 'SELECT 1')",
    ] {
        let err = exec
            .execute_query(DataSourceQueryRequest {
                project_id: &ds.project_id,
                source: Some(&ds),
                query: bad,
                result_kind: "Table",
                start_date: start,
                end_date: now,
                step_in_seconds: None,
                service_ids: None,
                excluded_service_ids: None,
                series_labels: None,
            })
            .await;
        assert!(err.is_err(), "expected T-SQL guard error for: {bad}");
    }
    assert_eq!(fake.recorded().len(), before);

    // 4. Table query executes inside rolled-back txn with SET ROWCOUNT 1001.
    let tbl = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &ds.project_id,
            source: Some(&ds),
            query: "SELECT answer, [service] FROM dbo.orders WHERE created_at >= $__startTime",
            result_kind: "Table",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await?;
    assert_eq!(tbl.result_kind, "Table");
    assert_eq!(tbl.result["rows"][0]["answer"], json!(99));
    assert_eq!(tbl.result["rows"][0]["service"], json!("checkout"));
    assert!(fake.recorded().iter().any(|s| s == "SET ROWCOUNT 1001"));

    // 5. TimeSeries query shapes timestamp + value.
    let ts = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &ds.project_id,
            source: Some(&ds),
            query: "SELECT timestamp, value FROM dbo.series",
            result_kind: "TimeSeries",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await?;
    assert_eq!(ts.result_kind, "TimeSeries");
    let ts_pts = ts.result["data"]
        .as_array()
        .ok_or("expected array of TimeSeries points")?;
    assert_eq!(ts_pts.len(), 1);
    assert_eq!(ts_pts[0]["value"], json!(123.0));

    // 6. Server error redacts password/host/username.
    let err = exec
        .execute_query(DataSourceQueryRequest {
            project_id: &ds.project_id,
            source: Some(&ds),
            query: "SELECT boom_secret",
            result_kind: "Table",
            start_date: start,
            end_date: now,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await
        .err()
        .ok_or("expected SQL Server error")?;
    assert!(!err.contains("mssql-secret-pw"), "password leaked: {err}");
    assert!(!err.contains("127.0.0.1"), "host leaked: {err}");

    // 7. Unit coverage for mssql_cell_to_json & sanitize_sql_error.
    assert_eq!(mssql_cell_to_json(&ColumnData::U8(Some(7))), json!(7));
    assert_eq!(
        mssql_cell_to_json(&ColumnData::Bit(Some(true))),
        json!(true)
    );
    assert_eq!(
        mssql_cell_to_json(&ColumnData::String(Some(Cow::Borrowed("ok")))),
        json!("ok")
    );
    assert_eq!(
        mssql_cell_to_json(&ColumnData::Binary(Some(Cow::Borrowed(&[1, 2])))),
        json!("[binary]")
    );
    assert_eq!(mssql_cell_to_json(&ColumnData::I32(None)), Value::Null);
    let redacted = sanitize_sql_error(
        "failed connecting to 127.0.0.1 as sa (mssql-secret-pw)",
        &ds,
    );
    assert!(!redacted.contains("mssql-secret-pw"));
    assert!(!redacted.contains("127.0.0.1"));

    Ok(())
}
