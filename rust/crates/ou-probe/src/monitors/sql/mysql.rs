//! MySQL for the SQL Query and Database monitors, as the TS probe ran it with mysql2
//! (`SqlMonitor.runMySqlQuery`, `DatabaseMonitor.openMySqlSession`): the text protocol, so
//! every cell arrives as text and is read as mysql2's `typeCast` read it.

use crate::monitors::sql::{
    connect_tcp, js_iso_string, js_number_value, json_cell, socket_error_message,
    tls_error_message, validator::runnable_query, DbError, JsRow, RowsRead, SqlConnectionConfig,
};
use chrono::{NaiveDate, NaiveDateTime};
use futures::TryStreamExt;
use ou_database_agent::session::{connect_mysql, one_mysql_statement};
use ou_http_kit::{behind_a_port, AnswerSize};
use serde_json::Value;
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlRow, MySqlSslMode};
use sqlx::{Column, Connection, Executor, Row, TypeInfo};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

/// How long the TS probe waited for the rollback and the connection's end.
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// An open connection, `None` once it was destroyed (timed out, or read to its limit).
pub(crate) struct MySqlSession {
    connection: Option<MySqlConnection>,
    size: AnswerSize,
    host: String,
    port: u16,
}

/// Builds `MySqlConnectOptions` for `config`, optionally dialing a pinned IP address while
/// preserving the original hostname as TLS SNI / certificate verification server name.
fn connect_options(
    config: &SqlConnectionConfig,
    port: u16,
    pinned_ip: Option<IpAddr>,
) -> MySqlConnectOptions {
    let ssl_mode = match (config.use_ssl, config.reject_unauthorized_ssl) {
        (false, _) => MySqlSslMode::Disabled,
        (true, true) => MySqlSslMode::VerifyIdentity,
        (true, false) => MySqlSslMode::Required,
    };
    let mut options = MySqlConnectOptions::new()
        .port(port)
        .username(&config.username)
        .password(&config.password)
        .ssl_mode(ssl_mode)
        .set_names(false)
        .statement_cache_capacity(0);
    if let Some(ip) = pinned_ip {
        let ip_text = ip.to_string();
        options = options.host(&ip_text);
        let server_name = config.tls_server_name();
        if !server_name.is_empty() {
            options = options.tls_sni_servername(server_name);
        }
    } else {
        options = options.host(&config.host);
    }
    if !config.database_name.is_empty() {
        options = options.database(&config.database_name);
    }
    options
}

/// Connects to the server, and has the driver use that connection.
async fn open(
    config: &SqlConnectionConfig,
    port: u16,
    size: &AnswerSize,
) -> Result<MySqlConnection, DbError> {
    let host = config.tls_server_name();
    let failed = |error| mysql_error(error, host, port);
    let server = connect_tcp(config, port).await.map_err(DbError::new)?;
    let _ = server.set_nodelay(true);
    let behind = behind_a_port(server, size.clone())
        .await
        .map_err(|error| failed(error.into()))?;
    let here = Some(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let options = connect_options(config, behind, here);
    connect_mysql(&options).await.map_err(failed)
}

/// Opens a session as mysql2's `createConnection` did.
pub(crate) async fn connect(config: &SqlConnectionConfig) -> Result<MySqlSession, DbError> {
    let port = config.port()?;
    let size = AnswerSize::of_a_row();
    let connection = tokio::time::timeout(config.connection_timeout(), open(config, port, &size))
        .await
        .map_err(|_| DbError::coded("connect ETIMEDOUT", "ETIMEDOUT"))??;
    Ok(MySqlSession {
        connection: Some(connection),
        size,
        host: config.host.clone(),
        port,
    })
}

/// mysql2's error for a statement on a connection already destroyed.
fn closed() -> DbError {
    DbError::new("Can't add new command when connection is in closed state")
}

/// Who wrote a statement: a person's runs once the server has taken it for one alone.
enum Text<'a> {
    Ours(&'a str),
    OfAPerson(&'a str),
}

impl MySqlSession {
    /// Runs a statement (`runMySqlStatement`). A connection that does not answer within
    /// `timeout` is destroyed.
    pub(crate) async fn execute(&mut self, sql: &str, timeout: Duration) -> Result<(), DbError> {
        let connection = self.connection.as_mut().ok_or_else(closed)?;
        // The connection's own (boxed) futures, as in `postgres.rs`.
        match tokio::time::timeout(
            timeout,
            connection.execute(sqlx::raw_sql(sqlx::AssertSqlSafe(sql))),
        )
        .await
        {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(mysql_error(error, &self.host, self.port)),
            Err(_) => {
                self.connection = None;
                Err(DbError::new("SQL query timed out."))
            }
        }
    }

    /// Reads a query's rows (`streamMySqlRows`). Reaching `limit` rows, or `timeout`,
    /// destroys the connection.
    pub(crate) async fn fetch(
        &mut self,
        sql: &str,
        limit: usize,
        timeout: Duration,
    ) -> Result<Vec<JsRow>, DbError> {
        self.fetch_into(Text::Ours(sql), limit, timeout, RowsRead::kept())
            .await
    }

    async fn fetch_into(
        &mut self,
        text: Text<'_>,
        limit: usize,
        timeout: Duration,
        mut rows: RowsRead,
    ) -> Result<Vec<JsRow>, DbError> {
        let connection = self.connection.as_mut().ok_or_else(closed)?;
        let size = &self.size;
        let read = async {
            let statement = match text {
                Text::Ours(sql) => sqlx::raw_sql(sqlx::AssertSqlSafe(sql)),
                Text::OfAPerson(sql) => one_mysql_statement(connection, sql).await?,
            };
            let mut stream = connection.fetch(statement);
            while let Some(row) = stream.try_next().await? {
                size.row_is_read();
                match rows.push(row.len(), || mysql_row(&row)) {
                    Ok(read) if read < limit => {}
                    stopped => return Ok::<_, sqlx::Error>(Some(stopped)),
                }
            }
            Ok(None)
        };
        match tokio::time::timeout(timeout, read).await {
            Ok(Ok(None)) => Ok(rows.into_rows()),
            // The rest of the answer is not read.
            Ok(Ok(Some(stopped))) => {
                self.connection = None;
                stopped.map(|_| rows.into_rows())
            }
            Ok(Err(error)) => Err(match size.refusal() {
                Some(refusal) => DbError::new(refusal),
                None => mysql_error(error, &self.host, self.port),
            }),
            Err(_) => {
                self.connection = None;
                Err(DbError::new("SQL query timed out."))
            }
        }
    }

    /// Ends the session, or drops a connection that does not end in time.
    pub(crate) async fn close(self) {
        if let Some(connection) = self.connection {
            let _ = tokio::time::timeout(TEARDOWN_TIMEOUT, connection.close()).await;
        }
    }
}

/// Runs a SQL Query check's query (`SqlMonitor.runMySqlQuery`): the statement timeout set
/// on the session (where the server knows it), at most `max_rows + 1` rows selected, in a
/// read-only transaction that is always rolled back.
pub(crate) async fn run_query(
    config: &SqlConnectionConfig,
    query: &str,
    max_rows: usize,
) -> Result<Vec<JsRow>, DbError> {
    let mut session = connect(config).await?;
    let setup_timeout = config.connection_timeout();
    let rows = async {
        // Best effort: MariaDB and older servers have no MAX_EXECUTION_TIME.
        if let Err(error) = session
            .execute(
                &format!(
                    "SET SESSION MAX_EXECUTION_TIME = {}",
                    config.statement_timeout_whole_ms()
                ),
                setup_timeout,
            )
            .await
        {
            tracing::debug!("MySQL MAX_EXECUTION_TIME not set: {}", error.message);
        }
        session
            .execute(
                &format!("SET SESSION SQL_SELECT_LIMIT = {}", max_rows + 1),
                setup_timeout,
            )
            .await?;
        session
            .execute("START TRANSACTION READ ONLY", setup_timeout)
            .await?;
        session
            .fetch_into(
                Text::OfAPerson(runnable_query(query)),
                max_rows + 1,
                config.hard_statement_timeout(),
                RowsRead::counted(),
            )
            .await
    }
    .await;
    if let Err(error) = session.execute("ROLLBACK", TEARDOWN_TIMEOUT).await {
        tracing::debug!("MySQL monitor rollback failed: {}", error.message);
    }
    session.close().await;
    rows
}

/// A driver error as mysql2 worded it: the server's message, or the socket's.
fn mysql_error(error: sqlx::Error, host: &str, port: u16) -> DbError {
    match error {
        sqlx::Error::Database(error) => {
            let number = error
                .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
                .map(|error| i64::from(error.number()));
            DbError {
                message: error.message().to_string(),
                number,
                ..DbError::default()
            }
        }
        sqlx::Error::Io(error) => DbError::new(socket_error_message(&error, host, port)),
        sqlx::Error::Tls(error) if error.to_string() == "server does not support TLS" => {
            DbError::coded(
                "Server does not support secure connection",
                "HANDSHAKE_NO_SSL_SUPPORT",
            )
        }
        sqlx::Error::Tls(error) => DbError::coded(
            tls_error_message(error.as_ref(), host, port),
            "HANDSHAKE_SSL_ERROR",
        ),
        other => DbError::new(other.to_string()),
    }
}

/// A row as mysql2 built it.
fn mysql_row(row: &MySqlRow) -> JsRow {
    let mut out = JsRow::default();
    for (idx, column) in row.columns().iter().enumerate() {
        let text = row
            .try_get_unchecked::<Option<Vec<u8>>, _>(idx)
            .ok()
            .flatten();
        out.insert(
            column.name(),
            mysql_cell(column.type_info().name(), text.as_deref()),
        );
    }
    out
}

/// A text-protocol cell as mysql2's `typeCast` read it and `coerceCell` reported it.
fn mysql_cell(type_name: &str, text: Option<&[u8]>) -> Value {
    let Some(bytes) = text else {
        return Value::Null;
    };
    let text = String::from_utf8_lossy(bytes);
    // The type without its `UNSIGNED`.
    match type_name.split(' ').next().unwrap_or_default() {
        // Numbers, BIGINT too (mysql2 does not keep big numbers as text by default).
        "BOOLEAN" | "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" | "YEAR" | "FLOAT"
        | "DOUBLE" => text
            .trim()
            .parse::<f64>()
            .map_or(Value::Null, js_number_value),
        // Dates became JavaScript Dates in the probe's time zone (UTC in its container).
        "DATE" => NaiveDate::parse_from_str(&text, "%Y-%m-%d")
            .ok()
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .map_or_else(|| Value::String(text.into_owned()), mysql_date),
        "DATETIME" | "TIMESTAMP" => NaiveDateTime::parse_from_str(&text, "%Y-%m-%d %H:%M:%S%.f")
            .map_or_else(|_| Value::String(text.into_owned()), mysql_date),
        "JSON" => json_cell(bytes).unwrap_or(Value::Null),
        "BIT" | "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB"
        | "GEOMETRY" => Value::String("[binary]".to_string()),
        // DECIMAL stays text; so do TIME, strings, ENUM and SET.
        _ => Value::String(text.into_owned()),
    }
}

fn mysql_date(date: NaiveDateTime) -> Value {
    Value::String(js_iso_string(date.and_utc()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::sql::fakes::{self, script, Answer, FakeColumn};
    use ou_testkit::TestMySqlDatabase;
    use serde_json::json;

    /// MySQL column types (`MYSQL_TYPE_…`) and flags.
    const LONG: u8 = 0x03;
    const DATETIME: u8 = 0x0c;
    const VAR_STRING: u8 = 0xfd;
    const BINARY_FLAG: u16 = 0x80;
    const UTF8: u16 = 0x21;
    const BINARY_CHARSET: u16 = 63;

    fn config_for(addr: std::net::SocketAddr) -> SqlConnectionConfig {
        SqlConnectionConfig::from_json(
            &json!({
                "databaseType": "MySQL",
                "host": addr.ip().to_string(),
                "port": addr.port(),
                "databaseName": "app",
                "username": "monitor",
                "password": concat!("hun", "ter2"),
                "statementTimeoutInMs": 1000,
                "connectionTimeoutInMs": 1000,
            }),
            15_000.0,
        )
    }

    #[test]
    fn cells_read_as_mysql2_read_them() {
        for (type_name, text, value) in [
            ("INT", Some("42"), json!(42)),
            (
                "BIGINT UNSIGNED",
                Some("9007199254740993"),
                js_number_value(9_007_199_254_740_992.0),
            ),
            ("DOUBLE", Some("0.5"), json!(0.5)),
            ("BOOLEAN", Some("1"), json!(1)),
            ("INT", Some("x"), Value::Null),
            ("DECIMAL", Some("12.50"), json!("12.50")),
            (
                "DATE",
                Some("2024-01-15"),
                json!("2024-01-15T00:00:00.000Z"),
            ),
            ("DATE", Some("0000-00-00"), json!("0000-00-00")),
            (
                "DATETIME",
                Some("2024-01-15 10:30:00.123456"),
                json!("2024-01-15T10:30:00.123Z"),
            ),
            (
                "TIMESTAMP",
                Some("2024-01-15 10:30:00"),
                json!("2024-01-15T10:30:00.000Z"),
            ),
            ("DATETIME", Some("bad"), json!("bad")),
            ("TIME", Some("10:30:00"), json!("10:30:00")),
            ("JSON", Some(r#"{"a": 1}"#), json!(r#"{"a":1}"#)),
            ("JSON", Some("not json"), Value::Null),
            ("BLOB", Some("\u{1}"), json!("[binary]")),
            ("VARCHAR", Some("text"), json!("text")),
            ("VARCHAR", None, Value::Null),
        ] {
            assert_eq!(
                mysql_cell(type_name, text.map(str::as_bytes)),
                value,
                "{type_name} {text:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_query_runs_capped_in_a_read_only_transaction(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let columns = vec![
            FakeColumn::mysql("1", LONG, 0, UTF8),
            FakeColumn::mysql("name", VAR_STRING, 0, UTF8),
            FakeColumn::mysql("raw", VAR_STRING, BINARY_FLAG, BINARY_CHARSET),
            FakeColumn::mysql("at", DATETIME, 0, UTF8),
        ];
        let row = |n: &str| {
            vec![
                Some(n.as_bytes().to_vec()),
                Some(b"db-1".to_vec()),
                Some(vec![0, 1]),
                None,
            ]
        };
        let server = fakes::mysql(script(vec![(
            "select 1",
            Answer::Rows(columns, vec![row("1"), row("2"), row("3")]),
        )]))
        .await?;
        let rows = run_query(&config_for(server.addr), "select 1, name;", 2).await;
        assert_eq!(rows.as_ref().err(), None);
        let rows = rows.unwrap_or_default();
        assert_eq!(rows.len(), 3);
        let mut first = JsRow::default();
        first.insert("1", json!(1));
        first.insert("name", json!("db-1"));
        first.insert("raw", json!("[binary]"));
        first.insert("at", Value::Null);
        assert_eq!(rows[0], first);
        // The third row reached the limit: the connection was destroyed, not rolled back.
        assert_eq!(
            server.statements(),
            [
                "<connect> user=monitor",
                "SET SESSION MAX_EXECUTION_TIME = 1000",
                "SET SESSION SQL_SELECT_LIMIT = 3",
                "START TRANSACTION READ ONLY",
                "<prepare> select 1, name",
                "select 1, name",
            ]
        );
        Ok(())
    }

    fn config_of(database: &TestMySqlDatabase) -> Result<SqlConnectionConfig, url::ParseError> {
        let url = url::Url::parse(database.url())?;
        let connection = json!({
            "databaseType": "MySQL",
            "host": url.host_str(),
            "port": url.port(),
            "databaseName": url.path().trim_start_matches('/'),
            "username": url.username(),
            "password": url.password(),
        });
        Ok(SqlConnectionConfig::from_json(&connection, 15_000.0))
    }

    /// The documentation's query counts minutes as MySQL's own client does with the login, and
    /// `||` is "or" as long as the server's SQL mode does not say that it joins texts.
    #[tokio::test]
    async fn a_real_server_counts_minutes_in_its_own_time_zone(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for database in TestMySqlDatabase::on_each_server().await? {
            database.cancel_orders().await?;
            let config = config_of(&database)?;
            for query in [
                TestMySqlDatabase::CANCELLED_ORDERS,
                "SELECT 1 || 0 AS cancelled",
            ] {
                let mut one = JsRow::default();
                one.insert("cancelled", json!(1));
                assert_eq!(run_query(&config, query, 10).await, Ok(vec![one]));
            }
        }
        Ok(())
    }

    /// The login may write.
    #[tokio::test]
    async fn a_real_server_runs_one_statement_and_writes_nothing(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for database in TestMySqlDatabase::on_each_server().await? {
            database
                .execute("CREATE TABLE orders (id INT, note VARCHAR(20), weight FLOAT)")
                .await?;
            database
                .execute("INSERT INTO orders VALUES (1, 'a;b -- c', 7.12345)")
                .await?;
            let config = config_of(&database)?;
            let mut order = JsRow::default();
            order.insert("id", json!(1));
            order.insert("note", json!("a;b -- c"));
            order.insert("weight", json!(7.12345));
            for sql in [
                "select * from orders where note = 'a;b -- c' -- the first",
                "/* Orders; all of them */ select * from `orders`;",
                "# Orders\nselect * from orders where id = 1--0",
            ] {
                assert_eq!(run_query(&config, sql, 10).await, Ok(vec![order.clone()]));
            }
            // The server itself takes one statement alone.
            for sql in [
                "select 1; select 2",
                "select 1; insert into orders (id) values (2)",
            ] {
                let error = run_query(&config, sql, 10).await.err();
                assert_eq!(error.and_then(|error| error.number), Some(1064), "{sql}");
            }
            assert_eq!(database.number("SELECT COUNT(*) FROM orders").await?, 1);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_query_is_rolled_back_and_a_missing_execution_limit_is_no_failure(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let server = fakes::mysql(script(vec![
            (
                "MAX_EXECUTION_TIME",
                Answer::Error("1193".to_string(), "Unknown system variable".to_string()),
            ),
            (
                "select",
                Answer::Error(
                    "1146".to_string(),
                    "Table 'app.missing' doesn't exist".to_string(),
                ),
            ),
            (
                "ROLLBACK",
                Answer::Error("2013".to_string(), "Lost".to_string()),
            ),
        ]))
        .await?;
        let error = run_query(&config_for(server.addr), "select * from missing", 10)
            .await
            .err();
        assert_eq!(
            error,
            Some(DbError {
                message: "Table 'app.missing' doesn't exist".to_string(),
                number: Some(1146),
                ..DbError::default()
            })
        );
        assert_eq!(
            server.statements().last().map(String::as_str),
            Some("ROLLBACK")
        );
        Ok(())
    }

    #[tokio::test]
    async fn statements_that_do_not_answer_destroy_the_connection(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let server = fakes::mysql(script(vec![("select", Answer::Hang)])).await?;
        let error = run_query(&config_for(server.addr), "select sleep(60)", 10)
            .await
            .err();
        assert_eq!(error, Some(DbError::new("SQL query timed out.")));
        // Nothing more was sent on the destroyed connection.
        assert_eq!(
            server.statements().last().map(String::as_str),
            Some("select sleep(60)")
        );
        let server = fakes::mysql(script(vec![("SQL_SELECT_LIMIT", Answer::Hang)])).await?;
        let session = connect(&config_for(server.addr)).await;
        assert_eq!(session.as_ref().err(), None);
        let mut session = session.ok().ok_or("no session")?;
        let error = session
            .execute(
                "SET SESSION SQL_SELECT_LIMIT = 2",
                Duration::from_millis(100),
            )
            .await;
        assert_eq!(error, Err(DbError::new("SQL query timed out.")));
        assert_eq!(
            session.execute("SELECT 1", Duration::from_secs(1)).await,
            Err(closed())
        );
        assert_eq!(
            session.fetch("SELECT 1", 1, Duration::from_secs(1)).await,
            Err(closed())
        );
        session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn connections_that_fail_say_why() -> Result<(), Box<dyn std::error::Error>> {
        let server = fakes::mysql(script(vec![(
            "<connect>",
            Answer::Error(
                "1045".to_string(),
                "Access denied for user 'monitor'@'probe' (using password: YES)".to_string(),
            ),
        )]))
        .await?;
        let error = connect(&config_for(server.addr)).await.err();
        assert_eq!(
            error.map(|error| (error.message, error.number)),
            Some((
                "Access denied for user 'monitor'@'probe' (using password: YES)".to_string(),
                Some(1045)
            ))
        );
        let silent = fakes::mysql(script(vec![("<connect>", Answer::Hang)])).await?;
        assert_eq!(
            connect(&config_for(silent.addr)).await.err(),
            Some(DbError::coded("connect ETIMEDOUT", "ETIMEDOUT"))
        );
        // A closed port, and a port that is no port.
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            listener.local_addr()?
        };
        assert_eq!(
            connect(&config_for(closed_port))
                .await
                .err()
                .map(|error| error.message),
            Some(format!(
                "connect ECONNREFUSED 127.0.0.1:{}",
                closed_port.port()
            ))
        );
        let mut config = config_for(closed_port);
        config.port = Err(1e6);
        assert!(connect(&config).await.is_err());
        // A server without TLS, when the step asks for it, checked or not.
        let no_tls = Some(DbError::coded(
            "Server does not support secure connection",
            "HANDSHAKE_NO_SSL_SUPPORT",
        ));
        config = config_for(server.addr);
        config.use_ssl = true;
        assert_eq!(connect(&config).await.err(), no_tls);
        config.reject_unauthorized_ssl = false;
        assert_eq!(connect(&config).await.err(), no_tls);
        // One that answers the login with nonsense.
        let garbled = fakes::mysql(script(vec![(
            "<connect>",
            Answer::Rows(Vec::new(), Vec::new()),
        )]))
        .await?;
        assert!(connect(&config_for(garbled.addr)).await.is_err());
        // A step naming no database signs in without one.
        let plain = fakes::mysql(script(Vec::new())).await?;
        config = config_for(plain.addr);
        config.database_name = String::new();
        assert!(connect(&config).await.is_ok());

        // Pinned IP dials the approved address directly without OS DNS while preserving
        // the original hostname as TLS SNI / VerifyIdentity server name.
        let mut pinned_cfg = config_for(plain.addr);
        pinned_cfg.host = "db.nonexistent.invalid".to_string();
        pinned_cfg.use_ssl = true;
        pinned_cfg.reject_unauthorized_ssl = true;
        let opts = connect_options(&pinned_cfg, plain.addr.port(), Some(plain.addr.ip()));
        assert_eq!(opts.get_host(), plain.addr.ip().to_string());
        assert!(format!("{opts:?}").contains("db.nonexistent.invalid"));

        pinned_cfg.use_ssl = false;
        pinned_cfg.pinned_ips = Some(vec![plain.addr.ip()]);
        assert!(connect(&pinned_cfg).await.is_ok());
        Ok(())
    }
}
