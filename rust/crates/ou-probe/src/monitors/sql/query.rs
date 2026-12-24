//! The SQL Query monitor (`SqlMonitor.execute`, and the SQL Query arm of `Monitor.ts`): runs
//! the step's read-only query and reports the row count, the first cell and the first row.

use crate::monitors::answers_memory;
use crate::monitors::check_budget::cap_attempt_timeout;
use crate::monitors::online_check::OnlineCheck;
use crate::monitors::sql::validator::rejection_reason;
use crate::monitors::sql::{
    js_number, js_template_string, js_truthy, mssql, mysql, postgres, DbError, JsRow,
    SqlConnectionConfig, SqlDatabaseType, DEFAULT_STATEMENT_TIMEOUT_MS,
};
use crate::monitors::step_limits::{can_retry, RETRY_PAUSE};
use crate::unreadable;
use crate::wire::{ProbeAttempt, SqlMonitorResponse};
use chrono::Utc;
use serde_json::Value;
use std::time::{Duration, Instant};

/// The rows a step reports when it sets no cap (`DEFAULT_SQL_MAX_ROWS`).
const DEFAULT_MAX_ROWS: f64 = 100.0;
/// The most rows a step may report (`MAX_SQL_MAX_ROWS`).
const MAX_MAX_ROWS: f64 = 1000.0;

/// A SQL Query step's `sqlMonitor` as the TS probe read it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SqlQueryConfig {
    pub(crate) connection: SqlConnectionConfig,
    pub(crate) query: String,
    /// `clampSqlMaxRows`: 100 when unset, 1000 at most, whole.
    pub(crate) max_rows: usize,
}

impl SqlQueryConfig {
    /// Reads a step's `sqlMonitor`. The TS probe got it as written (`MonitorStep.fromJSON`
    /// passes it through, unlike a Database step's): a step naming no engine is refused,
    /// one without a port reaches its engine's own default port, and whether TLS checks the
    /// server's certificate is each driver's reading of `rejectUnauthorizedSsl`. The
    /// timeouts and the row cap are clamped as `SqlMonitor.execute` clamps them.
    pub(crate) fn from_json(config: &Value) -> Self {
        let max_rows = match js_number(config.get("maxRows")) {
            Some(rows) if rows > 0.0 => rows.min(MAX_MAX_ROWS).floor(),
            _ => DEFAULT_MAX_ROWS,
        };
        let mut connection = SqlConnectionConfig::from_json(config, DEFAULT_STATEMENT_TIMEOUT_MS);
        connection.database_type = js_template_string(config.get("databaseType"));
        let engine = connection.engine();
        if !js_truthy(config.get("port")) {
            connection.port = Ok(match engine {
                Some(SqlDatabaseType::MySql) => 3306,
                Some(SqlDatabaseType::MicrosoftSqlServer) => 1433,
                _ => 5432,
            });
        }
        let reject_unauthorized = config.get("rejectUnauthorizedSsl");
        connection.reject_unauthorized_ssl = match engine {
            // mssql: `trustServerCertificate: !rejectUnauthorizedSsl`.
            Some(SqlDatabaseType::MicrosoftSqlServer) => js_truthy(reject_unauthorized),
            // Node's TLS checks the certificate unless told `false`.
            _ => reject_unauthorized != Some(&Value::Bool(false)),
        };
        Self {
            connection,
            query: match config.get("query") {
                Some(Value::String(query)) => query.clone(),
                _ => String::new(),
            },
            max_rows: max_rows as usize,
        }
    }
}

/// Runs the check: `retries` more attempts a second apart after a failed one, and when the
/// last fails too, nothing reported (`None`) if `online_check` says the probe itself is
/// offline.
pub(crate) async fn execute_sql_query(
    config: &SqlQueryConfig,
    retries: u32,
    online_check: &OnlineCheck,
    monitor_id: &str,
) -> Option<SqlMonitorResponse> {
    if let Some(reason) = refusal(config) {
        return Some(SqlMonitorResponse {
            is_online: false,
            response_time_in_ms: 0.0,
            failure_cause: reason.clone(),
            row_count: None,
            scalar_value: None,
            first_row: None,
            is_rows_capped: None,
            query_error: Some(reason),
            is_timeout: None,
            probe_attempts: None,
            total_attempts: None,
        });
    }
    let mut attempts = Vec::new();
    loop {
        let attempted_at = Utc::now();
        let started = Instant::now();
        let outcome = unreadable::attempt("The database server", run_query(config)).await;
        let is_short = answers_memory::is_short();
        if is_short {
            let timeout = config.connection.statement_timeout();
            let longest = cap_attempt_timeout(timeout, Duration::ZERO) / 2;
            if answers_memory::wait_for_it(longest).await {
                continue;
            }
        }
        let response_time_in_ms = (started.elapsed().as_secs_f64() * 1000.0).ceil();
        let mut attempt = ProbeAttempt {
            attempt_number: attempts.len() as u32 + 1,
            attempted_at,
            response_received_at: Utc::now(),
            response_time_in_ms: Some(response_time_in_ms),
            response_code: None,
            is_online: true,
            failure_cause: None,
        };
        let error = match outcome {
            Ok(rows) => {
                attempts.push(attempt);
                return Some(online_response(
                    rows,
                    config.max_rows,
                    response_time_in_ms,
                    attempts,
                ));
            }
            Err(error) => error,
        };
        let is_timeout = error.is_timeout();
        let error = config.connection.sanitize(&error);
        attempt.is_online = false;
        attempt.failure_cause = Some(error.clone());
        attempts.push(attempt);
        if !is_short && can_retry(attempts.len() as u32, retries) {
            tokio::time::sleep(RETRY_PAUSE).await;
            continue;
        }
        // Distinguish "the probe cannot reach anything" from "this database is down".
        if !online_check.can_probe_website_monitors().await {
            let message = format!(
                "SqlMonitor - Probe is not online. Cannot query {monitor_id} {} - ERROR: {error}",
                config.connection.host
            );
            tracing::error!("{message}");
            return None;
        }
        let total_attempts = Some(attempts.len() as u32);
        return Some(SqlMonitorResponse {
            is_online: false,
            response_time_in_ms,
            failure_cause: error.clone(),
            row_count: None,
            scalar_value: None,
            first_row: None,
            is_rows_capped: None,
            is_timeout: Some(is_timeout),
            query_error: Some(error),
            probe_attempts: Some(attempts),
            total_attempts,
        });
    }
}

/// Why the step is not run at all, before connecting: the engine, Windows authentication on an
/// engine without it, or the query, which is read by the rules of the engine.
fn refusal(config: &SqlQueryConfig) -> Option<String> {
    match config.connection.runnable_engine() {
        Ok(engine) => rejection_reason(&config.query, engine),
        Err(reason) => Some(reason),
    }
}

/// Runs the query on the step's engine.
async fn run_query(config: &SqlQueryConfig) -> Result<Vec<JsRow>, DbError> {
    let (connection, query, max_rows) = (&config.connection, &config.query, config.max_rows);
    match connection.engine() {
        Some(SqlDatabaseType::MySql) => mysql::run_query(connection, query, max_rows).await,
        Some(SqlDatabaseType::MicrosoftSqlServer) => {
            mssql::run_query(connection, query, max_rows).await
        }
        _ => postgres::run_query(connection, query, max_rows).await,
    }
}

/// `SqlMonitor.shapeRows`: at most `max_rows` rows counted, the first row's first cell (as
/// JavaScript lists its keys) and the first row; never the whole result.
fn online_response(
    mut rows: Vec<JsRow>,
    max_rows: usize,
    response_time_in_ms: f64,
    attempts: Vec<ProbeAttempt>,
) -> SqlMonitorResponse {
    let is_rows_capped = rows.len() > max_rows;
    rows.truncate(max_rows);
    let row_count = rows.len();
    let first = rows.into_iter().next();
    let scalar_value = first
        .as_ref()
        .and_then(JsRow::first_value)
        .cloned()
        .unwrap_or(Value::Null);
    let total_attempts = Some(attempts.len() as u32);
    SqlMonitorResponse {
        is_online: true,
        response_time_in_ms,
        failure_cause: String::new(),
        row_count: Some(row_count),
        scalar_value: Some(scalar_value),
        first_row: first.map(JsRow::into_map),
        is_rows_capped: Some(is_rows_capped),
        query_error: None,
        is_timeout: None,
        probe_attempts: Some(attempts),
        total_attempts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::sql::fakes::{self, script, Answer, FakeColumn};
    use crate::test_support::capture_logs;
    use ou_http_kit::testing::SilentAddress;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const INT4: u32 = 23;
    const TEXT: u32 = 25;

    fn config(engine: &str, addr: std::net::SocketAddr, query: &str) -> SqlQueryConfig {
        SqlQueryConfig::from_json(&json!({
            "databaseType": engine,
            "host": addr.ip().to_string(),
            "port": addr.port(),
            "databaseName": "app",
            "username": "monitor",
            "password": concat!("hun", "ter2"),
            "query": query,
            "maxRows": 2,
            "statementTimeoutInMs": 1000,
            "connectionTimeoutInMs": 1000,
        }))
    }

    /// A probe that is online (self-hosted: it reports every failed check).
    fn online() -> OnlineCheck {
        OnlineCheck::new(false, true, ou_http_kit::SsrfPolicy::default())
    }

    #[test]
    fn a_step_reads_as_the_ts_probe_reads_it() {
        let default = SqlQueryConfig::from_json(&json!({ "query": 5 }));
        assert_eq!(default.query, "");
        assert_eq!(default.max_rows, 100);
        assert_eq!(default.connection.statement_timeout_ms, 15_000.0);
        assert_eq!(default.connection.database_type, "undefined");
        assert_eq!(default.connection.port, Ok(5432));
        assert!(default.connection.reject_unauthorized_ssl);
        for (max_rows, kept) in [(json!(2.9), 2), (json!(5000), 1000), (json!(-1), 100)] {
            let config = SqlQueryConfig::from_json(&json!({ "maxRows": max_rows }));
            assert_eq!(config.max_rows, kept);
        }
        // Each engine's driver has its own default port, and its own reading of the flag.
        for (engine, port, checks_certificates) in [
            ("PostgreSQL", 5432, true),
            ("MySQL", 3306, true),
            ("Microsoft SQL Server", 1433, false),
        ] {
            let config = SqlQueryConfig::from_json(&json!({
                "databaseType": engine,
                "port": 0,
                "rejectUnauthorizedSsl": 0,
            }));
            assert_eq!(config.connection.port, Ok(port));
            assert_eq!(
                config.connection.reject_unauthorized_ssl,
                checks_certificates
            );
            let named = SqlQueryConfig::from_json(&json!({ "databaseType": engine, "port": "7" }));
            assert_eq!(named.connection.port, Ok(7));
        }
        for (database_type, written) in [
            (json!(null), "null"),
            (json!(""), ""),
            (json!(true), "true"),
            (json!(1.5), "1.5"),
            (json!(["My", null, ["SQL", 2]]), "My,,SQL,2"),
            (json!({ "engine": "x" }), "[object Object]"),
        ] {
            let config = SqlQueryConfig::from_json(&json!({ "databaseType": database_type }));
            assert_eq!(config.connection.database_type, written);
        }
    }

    #[tokio::test]
    async fn a_query_reports_its_count_first_cell_and_first_row() -> TestResult {
        let columns = vec![FakeColumn::pg("count", INT4), FakeColumn::pg("name", TEXT)];
        let row = |n: i32| vec![Some(n.to_be_bytes().to_vec()), Some(b"db".to_vec())];
        let server = fakes::postgres(script(vec![(
            "FETCH",
            Answer::Rows(columns, vec![row(7), row(8), row(9)]),
        )]))
        .await?;
        let config = config("PostgreSQL", server.addr, "SELECT count, name FROM t;");
        let res = execute_sql_query(&config, 0, &online(), "mon-1")
            .await
            .ok_or("no result")?;
        assert!(res.is_online);
        assert_eq!(res.failure_cause, "");
        assert_eq!(res.row_count, Some(2));
        assert_eq!(res.is_rows_capped, Some(true));
        assert_eq!(res.scalar_value, Some(json!(7)));
        assert_eq!(
            res.first_row.map(Value::Object),
            Some(json!({ "count": 7, "name": "db" }))
        );
        assert_eq!(res.query_error, None);
        assert_eq!(res.total_attempts, Some(1));
        let statements = server.statements();
        assert!(statements[0].contains("application_name=OneUptimeProbe-SQLMonitor"));
        assert!(statements[0].contains("default_transaction_read_only=on"));
        assert!(statements[0].contains("statement_timeout=1000"));
        assert_eq!(
            statements[1..],
            [
                "START TRANSACTION READ ONLY",
                "SET LOCAL statement_timeout = 1000",
                "DECLARE oneuptime_sql_monitor_cursor NO SCROLL CURSOR FOR SELECT count, name FROM t",
                "FETCH FORWARD 3 FROM oneuptime_sql_monitor_cursor",
                "ROLLBACK",
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_query_reports_its_first_row_however_large_the_others_are() -> TestResult {
        let row = |note: Vec<u8>| vec![Some(note)];
        let large = (0..40).map(|_| row(vec![b'x'; 1024 * 1024]));
        let rows = std::iter::once(row(b"first".to_vec()))
            .chain(large)
            .collect();
        let columns = vec![FakeColumn::pg("note", TEXT)];
        let server = fakes::postgres(script(vec![("FETCH", Answer::Rows(columns, rows))])).await?;
        let mut config = config("PostgreSQL", server.addr, "SELECT note FROM notes");
        config.max_rows = 100;
        config.connection.statement_timeout_ms = 60_000.0;
        let res = execute_sql_query(&config, 0, &online(), "mon-1")
            .await
            .ok_or("no result")?;
        assert_eq!(res.failure_cause, "");
        assert_eq!(res.row_count, Some(41));
        assert_eq!(res.scalar_value, Some(json!("first")));
        Ok(())
    }

    #[tokio::test]
    async fn a_query_without_rows_reports_no_first_row() -> TestResult {
        let server = fakes::postgres(script(Vec::new())).await?;
        let config = config("PostgreSQL", server.addr, "SELECT 1 WHERE false");
        let res = execute_sql_query(&config, 0, &online(), "mon-1")
            .await
            .ok_or("no result")?;
        assert_eq!(res.row_count, Some(0));
        assert_eq!(res.scalar_value, Some(Value::Null));
        assert_eq!(res.first_row, None);
        assert_eq!(res.is_rows_capped, Some(false));
        Ok(())
    }

    #[tokio::test]
    async fn every_engine_runs_the_query() -> TestResult {
        let mysql = fakes::mysql(script(vec![(
            "select",
            Answer::Rows(
                vec![FakeColumn::mysql("1", 0x03, 0, 0x21)],
                vec![vec![Some(b"1".to_vec())]],
            ),
        )]))
        .await?;
        let res = execute_sql_query(&config("MySQL", mysql.addr, "select 1"), 0, &online(), "m")
            .await
            .ok_or("no result")?;
        assert_eq!(res.scalar_value, Some(json!(1)));
        let mssql = fakes::sql_server(script(vec![(
            "SELECT",
            Answer::Rows(
                vec![FakeColumn::tds("n", &[0x26, 4])],
                vec![vec![Some(vec![4, 5, 0, 0, 0])]],
            ),
        )]))
        .await?;
        let res = execute_sql_query(
            &config("Microsoft SQL Server", mssql.addr, "SELECT 5"),
            0,
            &online(),
            "m",
        )
        .await
        .ok_or("no result")?;
        assert_eq!(res.scalar_value, Some(json!(5)));
        Ok(())
    }

    #[tokio::test]
    async fn a_server_that_refuses_is_named_by_the_address_tried() -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let refused = format!("connect ECONNREFUSED {closed}");
        let behind_tedious = format!("Failed to connect to ***:{} - {refused}", closed.port());
        for (engine, cause) in [
            ("PostgreSQL", &refused),
            ("MySQL", &refused),
            ("Microsoft SQL Server", &behind_tedious),
        ] {
            let mut step = config(engine, closed, "select 1");
            step.connection.host = "db.example.com".to_string();
            step.connection.pinned_ips = Some(vec![closed.ip()]);
            let res = execute_sql_query(&step, 0, &online(), "m")
                .await
                .ok_or("no result")?;
            assert_eq!(&res.failure_cause, cause, "{engine}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn every_engine_is_asked_at_its_next_address_when_one_does_not_answer() -> TestResult {
        let nothing = || script(Vec::new());
        for (engine, server) in [
            ("PostgreSQL", fakes::postgres(nothing()).await?),
            ("MySQL", fakes::mysql(nothing()).await?),
            ("Microsoft SQL Server", fakes::sql_server(nothing()).await?),
        ] {
            let silent = SilentAddress::on(server.addr.port()).await?;
            let mut step = config(engine, server.addr, "select 1");
            step.connection.connection_timeout_ms = 2_000.0;
            step.connection.pinned_ips = Some(vec![silent.address().ip(), server.addr.ip()]);
            let res = execute_sql_query(&step, 0, &online(), "m")
                .await
                .ok_or("no result")?;
            assert!(res.is_online, "{engine}: {}", res.failure_cause);
        }
        Ok(())
    }

    #[tokio::test]
    async fn refused_steps_never_connect() -> TestResult {
        let addr: std::net::SocketAddr = "127.0.0.1:9".parse()?;
        let refused = |reason: &str| SqlMonitorResponse {
            is_online: false,
            response_time_in_ms: 0.0,
            failure_cause: reason.to_string(),
            row_count: None,
            scalar_value: None,
            first_row: None,
            is_rows_capped: None,
            query_error: Some(reason.to_string()),
            is_timeout: None,
            probe_attempts: None,
            total_attempts: None,
        };
        let res = execute_sql_query(
            &config("PostgreSQL", addr, "delete from t"),
            3,
            &online(),
            "m",
        )
        .await;
        assert_eq!(
            res.map(|res| res.failure_cause),
            Some("Only read-only queries are allowed (must start with SELECT, WITH, VALUES, or TABLE).".to_string())
        );
        let res = execute_sql_query(&config("Oracle", addr, "select 1"), 3, &online(), "m").await;
        assert_eq!(
            res,
            Some(refused(
                "Database type \"Oracle\" is not supported yet. Supported: PostgreSQL, MySQL, \
                 Microsoft SQL Server."
            ))
        );
        let mut windows = config("MySQL", addr, "select 1");
        windows.connection.use_windows_integrated_authentication = true;
        assert_eq!(
            execute_sql_query(&windows, 3, &online(), "m").await,
            Some(refused(
                "Windows Integrated Authentication is only supported for Microsoft SQL Server."
            ))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_query_of_a_table_named_after_timeouts_has_not_timed_out() -> TestResult {
        let missing = "relation \"timeouts\" does not exist";
        let answer = Answer::Error("42P01".to_string(), missing.to_string());
        let server = fakes::postgres(script(vec![("DECLARE", answer)])).await?;
        let config = config("PostgreSQL", server.addr, "select * from timeouts");
        let res = execute_sql_query(&config, 0, &online(), "m").await;
        let res = res.ok_or("no result")?;
        assert_eq!(res.failure_cause, missing);
        assert_eq!(res.is_timeout, Some(false));
        Ok(())
    }

    #[tokio::test]
    async fn a_failing_query_is_retried_a_second_apart_then_reported_without_secrets() -> TestResult
    {
        let server = fakes::postgres(script(vec![(
            "DECLARE",
            Answer::Error(
                "57014".to_string(),
                format!(
                    "canceling statement due to statement timeout for {}",
                    concat!("hun", "ter2")
                ),
            ),
        )]))
        .await?;
        let started = Instant::now();
        let res = execute_sql_query(
            &config("PostgreSQL", server.addr, "select pg_sleep(9)"),
            1,
            &online(),
            "m",
        )
        .await
        .ok_or("no result")?;
        assert!(started.elapsed() >= RETRY_PAUSE);
        assert!(!res.is_online);
        assert_eq!(res.is_timeout, Some(true));
        assert_eq!(
            res.failure_cause,
            "canceling statement due to statement timeout for ***"
        );
        assert_eq!(res.query_error.as_deref(), Some(res.failure_cause.as_str()));
        assert_eq!(res.total_attempts, Some(2));
        let attempts = res.probe_attempts.unwrap_or_default();
        assert_eq!(
            attempts
                .iter()
                .map(|attempt| (attempt.attempt_number, attempt.is_online))
                .collect::<Vec<_>>(),
            [(1, false), (2, false)]
        );
        assert_eq!(
            attempts[1].failure_cause.as_deref(),
            Some(res.failure_cause.as_str())
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_is_offline_reports_nothing() -> TestResult {
        // Neither the database nor the one reference site can be reached.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let (logs, _guard) = capture_logs();
        let res = execute_sql_query(
            &config("PostgreSQL", closed, "select 1"),
            0,
            &OnlineCheck::asking(vec![format!("http://{closed}/")]),
            "mon-9",
        )
        .await;
        assert_eq!(res, None);
        assert_eq!(
            logs.count(&format!(
                "SqlMonitor - Probe is not online. Cannot query mon-9 127.0.0.1 - ERROR: connect \
                 ECONNREFUSED ***:{}",
                closed.port()
            )),
            1
        );
        Ok(())
    }
}
