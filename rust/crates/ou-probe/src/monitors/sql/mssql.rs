//! Microsoft SQL Server for the SQL Query and Database monitors, as the TS probe ran it with
//! mssql and tedious (`SqlMonitor.runMicrosoftSqlServerQuery`,
//! `buildMicrosoftSqlServerPoolConfig`, `DatabaseMonitor.openSqlServerSession`). A request
//! that fails keeps every message SQL Server sent, as mssql did. Windows Integrated
//! Authentication (msnodesqlv8) is not supported, and TLS is rustls's, not tedious's.

use crate::monitors::custom_code::js_number_to_string;
use crate::monitors::sql::{
    js_iso_string, js_number_value, socket_error_message, validator::runnable_query, DbError,
    JsRow, SqlConnectionConfig,
};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel, FromSql, Row};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};
use tracing::field::{Field, Visit};
use tracing::instrument::WithSubscriber;
use tracing::level_filters::LevelFilter;
use tracing::{Dispatch, Event, Level, Metadata, Subscriber};
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

/// The name every session gives itself (`appName`), the Database monitor's too.
const APPLICATION_NAME: &str = "OneUptimeProbe-SQLMonitor";

/// How long the TS probe waited for the rollback and for the pool to close.
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a step signing in with Windows Integrated Authentication fails here: the TS probe
/// did it through the msnodesqlv8 ODBC driver, which this probe does not have.
pub(crate) const WINDOWS_AUTHENTICATION_UNAVAILABLE: &str = "Windows Integrated \
    Authentication is not supported by this probe: it signs in to Microsoft SQL Server with \
    a SQL Server login only. Use a SQL Server login (username and password) for this monitor.";

/// Where tiberius logs each error token it reads, at `ERROR`, with its `message` and `code`.
const ERROR_TOKEN_LOG_TARGET: &str = "tiberius::tds::stream::token";

tokio::task_local! {
    /// What SQL Server said to the request being read, in order.
    static SERVER_ERRORS: Arc<Mutex<Vec<DbError>>>;
}

/// What a request is read under: it hears tiberius's log of the error tokens alone, and keeps
/// them. tiberius keeps the first message SQL Server sends as its error, and drops the rest;
/// mssql kept every one, the last as the error and the others before it in
/// `precedingErrors`, and the permission a DMV read lacks is only ever named before the last.
static SERVER_ERROR_LOG: LazyLock<Dispatch> = LazyLock::new(|| {
    let error_tokens = filter_fn(is_error_token).with_max_level_hint(LevelFilter::ERROR);
    Dispatch::new(tracing_subscriber::registry().with(ErrorTokenLog.with_filter(error_tokens)))
});

/// Keeps each error token tiberius logs for the request being read.
struct ErrorTokenLog;

fn is_error_token(metadata: &Metadata<'_>) -> bool {
    metadata.target() == ERROR_TOKEN_LOG_TARGET && *metadata.level() == Level::ERROR
}

impl<S: Subscriber> Layer<S> for ErrorTokenLog {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut error = DbError {
            code: Some("EREQUEST".to_string()),
            ..DbError::default()
        };
        event.record(&mut ErrorToken(&mut error));
        let _ = SERVER_ERRORS.try_with(|errors| errors.lock().push(error));
    }
}

/// Reads an error token's `message` and `code` (its number) from tiberius's log of it.
struct ErrorToken<'a>(&'a mut DbError);

impl Visit for ErrorToken<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0.message = format!("{value:?}");
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "code" {
            self.0.number = i64::try_from(value).ok();
        }
    }
}

/// An open connection.
pub(crate) struct MsSqlSession {
    client: Client<Compat<TcpStream>>,
    /// mssql's `requestTimeout`: the statement timeout, for every request.
    request_timeout: Duration,
    /// The statement timeout as the step gave it, in milliseconds.
    request_timeout_ms: f64,
}

/// Opens a session as mssql's `ConnectionPool.connect` did.
pub(crate) async fn connect(config: &SqlConnectionConfig) -> Result<MsSqlSession, DbError> {
    if config.use_windows_integrated_authentication {
        return Err(DbError::new(WINDOWS_AUTHENTICATION_UNAVAILABLE));
    }
    let port = config.port()?;
    let mut tds = Config::new();
    tds.host(&config.host);
    tds.port(port);
    if !config.database_name.is_empty() {
        tds.database(&config.database_name);
    }
    tds.application_name(APPLICATION_NAME);
    tds.authentication(AuthMethod::sql_server(&config.username, &config.password));
    // `encrypt: useSsl`, and `trustServerCertificate` unless the step checks the certificate.
    if config.use_ssl {
        tds.encryption(EncryptionLevel::Required);
        if !config.reject_unauthorized_ssl {
            tds.trust_cert();
        }
    } else {
        tds.encryption(EncryptionLevel::NotSupported);
        tds.trust_cert();
    }
    let host = config.host.as_str();
    let open = async {
        let tcp = TcpStream::connect((host, port)).await.map_err(|error| {
            DbError::coded(
                format!(
                    "Failed to connect to {host}:{port} - {}",
                    socket_error_message(&error, host, port)
                ),
                "ESOCKET",
            )
        })?;
        Client::connect(tds, tcp.compat_write())
            .await
            .map_err(mssql_error)
    };
    let client = tokio::time::timeout(config.connection_timeout(), open)
        .await
        .map_err(|_| {
            DbError::coded(
                format!(
                    "Failed to connect to {host}:{port} in {}ms",
                    js_number_to_string(config.connection_timeout_ms)
                ),
                "ETIMEOUT",
            )
        })??;
    Ok(MsSqlSession {
        client,
        request_timeout: config.statement_timeout(),
        request_timeout_ms: config.statement_timeout_ms,
    })
}

impl MsSqlSession {
    /// Runs a batch whose rows are not read.
    pub(crate) async fn execute(&mut self, sql: &str) -> Result<(), DbError> {
        self.fetch(sql).await.map(drop)
    }

    /// Runs a batch and reads its first result set (`result.recordset`).
    pub(crate) async fn fetch(&mut self, sql: &str) -> Result<Vec<JsRow>, DbError> {
        let run = async {
            self.client
                .simple_query(sql)
                .await?
                .into_first_result()
                .await
        };
        let said = Arc::new(Mutex::new(Vec::new()));
        let run = SERVER_ERRORS.scope(
            Arc::clone(&said),
            run.with_subscriber(SERVER_ERROR_LOG.clone()),
        );
        match tokio::time::timeout(self.request_timeout, run).await {
            Ok(Ok(rows)) => Ok(rows.iter().map(mssql_row).collect()),
            Ok(Err(error)) => Err(request_error(mssql_error(error), said.lock().split_off(0))),
            Err(_) => Err(DbError::coded(
                format!(
                    "Timeout: Request failed to complete in {}ms",
                    js_number_to_string(self.request_timeout_ms)
                ),
                "ETIMEOUT",
            )),
        }
    }

    /// Ends the session, or drops a connection that does not end in time.
    pub(crate) async fn close(self) {
        let _ = tokio::time::timeout(TEARDOWN_TIMEOUT, self.client.close()).await;
    }
}

/// Runs a SQL Query check's query (`SqlMonitor.runMicrosoftSqlServerQuery`): in a
/// transaction that is always rolled back, at most `max_rows + 1` rows (`SET ROWCOUNT`).
pub(crate) async fn run_query(
    config: &SqlConnectionConfig,
    query: &str,
    max_rows: usize,
) -> Result<Vec<JsRow>, DbError> {
    let mut session = connect(config).await?;
    let rows = match session.execute("BEGIN TRANSACTION").await {
        Err(error) => Err(error),
        Ok(()) => {
            // The request timeout bounds the query itself, as tedious's did.
            let rows = match session
                .execute(&format!("SET ROWCOUNT {}", max_rows + 1))
                .await
            {
                Err(error) => Err(error),
                Ok(()) => session.fetch(runnable_query(query)).await,
            };
            let rollback = tokio::time::timeout(
                TEARDOWN_TIMEOUT,
                session.execute("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION"),
            )
            .await;
            if let Ok(Err(error)) = rollback {
                tracing::debug!("SQL Server monitor rollback failed: {}", error.message);
            }
            rows
        }
    };
    session.close().await;
    rows
}

/// A request's error as mssql gave it: the last message SQL Server `said`, the others before
/// it. Without any, as tiberius gave it.
fn request_error(error: DbError, mut said: Vec<DbError>) -> DbError {
    match said.pop() {
        Some(last) if error.code.as_deref() == Some("EREQUEST") => DbError {
            preceding: said,
            ..last
        },
        _ => error,
    }
}

/// A driver error as mssql worded it: the server's message and number, or the socket's.
fn mssql_error(error: tiberius::error::Error) -> DbError {
    match error {
        tiberius::error::Error::Server(token) => DbError {
            message: token.message().to_string(),
            code: Some("EREQUEST".to_string()),
            number: Some(i64::from(token.code())),
            ..DbError::default()
        },
        tiberius::error::Error::Io { message, .. } => {
            DbError::coded(format!("Connection lost - {message}"), "ESOCKET")
        }
        other => DbError::new(other.to_string()),
    }
}

/// A row as mssql built it.
fn mssql_row(row: &Row) -> JsRow {
    let mut out = JsRow::default();
    for (column, data) in row.cells() {
        out.insert(column.name(), mssql_cell(data));
    }
    out
}

/// A cell as tedious read it and `coerceCell` reported it: BIGINT as text, DECIMAL and
/// MONEY as numbers, dates as UTC ISO strings (mssql's `useUTC`), GUIDs in upper case,
/// binary as a placeholder.
fn mssql_cell(data: &ColumnData<'static>) -> Value {
    let iso = |date: Option<NaiveDateTime>| {
        date.map_or(Value::Null, |date| {
            Value::String(js_iso_string(date.and_utc()))
        })
    };
    match data {
        ColumnData::U8(value) => value.map_or(Value::Null, Value::from),
        ColumnData::I16(value) => value.map_or(Value::Null, Value::from),
        ColumnData::I32(value) => value.map_or(Value::Null, Value::from),
        ColumnData::I64(value) => value.map_or(Value::Null, |n| Value::String(n.to_string())),
        ColumnData::F32(value) => value.map_or(Value::Null, |n| js_number_value(f64::from(n))),
        ColumnData::F64(value) => value.map_or(Value::Null, js_number_value),
        ColumnData::Bit(value) => value.map_or(Value::Null, Value::Bool),
        ColumnData::String(value) => value
            .as_ref()
            .map_or(Value::Null, |text| Value::String(text.to_string())),
        ColumnData::Guid(value) => value.map_or(Value::Null, |guid| {
            Value::String(guid.to_string().to_uppercase())
        }),
        ColumnData::Binary(value) => value
            .as_ref()
            .map_or(Value::Null, |_| Value::String("[binary]".to_string())),
        ColumnData::Numeric(value) => value.map_or(Value::Null, |n| js_number_value(n.into())),
        ColumnData::Xml(value) => value
            .as_ref()
            .map_or(Value::Null, |xml| Value::String(xml.to_string())),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            iso(NaiveDateTime::from_sql(data).ok().flatten())
        }
        ColumnData::Date(_) => iso(NaiveDate::from_sql(data)
            .ok()
            .flatten()
            .and_then(|date| date.and_hms_opt(0, 0, 0))),
        // A time of day was a Date on 1970-01-01.
        ColumnData::Time(_) => iso(NaiveTime::from_sql(data)
            .ok()
            .flatten()
            .map(|time| NaiveDateTime::new(NaiveDate::default(), time))),
        // The date and time are stored in UTC; tedious left the offset out.
        ColumnData::DateTimeOffset(_) => DateTime::<FixedOffset>::from_sql(data)
            .ok()
            .flatten()
            .map_or(Value::Null, |date| {
                Value::String(js_iso_string(date.with_timezone(&Utc)))
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::sql::fakes::{self, script, Answer, FakeColumn};
    use serde_json::json;
    use std::borrow::Cow;
    use tiberius::numeric::Numeric;
    use tiberius::time::{Date, DateTime2, DateTimeOffset, SmallDateTime, Time};
    use tiberius::xml::XmlData;
    use tiberius::Uuid;
    use tracing::{error, info};

    const INT: [u8; 2] = [0x26, 4];
    const NVARCHAR: [u8; 8] = [0xe7, 200, 0, 0x09, 0x04, 0xd0, 0x00, 0x34];

    fn int_cell(value: i32) -> Option<Vec<u8>> {
        let mut cell = vec![4];
        cell.extend_from_slice(&value.to_le_bytes());
        Some(cell)
    }

    fn text_cell(text: &str) -> Option<Vec<u8>> {
        let units = text
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let mut cell = (units.len() as u16).to_le_bytes().to_vec();
        cell.extend(units);
        Some(cell)
    }

    fn config_for(addr: std::net::SocketAddr) -> SqlConnectionConfig {
        SqlConnectionConfig::from_json(
            &json!({
                "databaseType": "Microsoft SQL Server",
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
    fn cells_read_as_tedious_read_them() {
        let guid = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        for (data, value) in [
            (ColumnData::U8(Some(7)), json!(7)),
            (ColumnData::I16(Some(-7)), json!(-7)),
            (ColumnData::I32(None), Value::Null),
            (
                ColumnData::I64(Some(9_007_199_254_740_993)),
                json!("9007199254740993"),
            ),
            (ColumnData::F32(Some(0.5)), json!(0.5)),
            (ColumnData::F64(Some(2.0)), json!(2)),
            (ColumnData::Bit(Some(true)), json!(true)),
            (ColumnData::String(Some(Cow::from("db"))), json!("db")),
            (
                ColumnData::Guid(Some(guid)),
                json!("01234567-89AB-CDEF-0123-456789ABCDEF"),
            ),
            (
                ColumnData::Binary(Some(Cow::from(vec![1u8]))),
                json!("[binary]"),
            ),
            (ColumnData::Binary(None), Value::Null),
            (
                ColumnData::Numeric(Some(Numeric::new_with_scale(12_345, 2))),
                json!(123.45),
            ),
            (
                ColumnData::Xml(Some(Cow::Owned(XmlData::new("<a/>")))),
                json!("<a/>"),
            ),
            (
                // 2024-01-15 and half a day, in 1/300 s.
                ColumnData::DateTime(Some(tiberius::time::DateTime::new(45_304, 12_960_000))),
                json!("2024-01-15T12:00:00.000Z"),
            ),
            (
                ColumnData::SmallDateTime(Some(SmallDateTime::new(45_304, 90))),
                json!("2024-01-15T01:30:00.000Z"),
            ),
            (
                ColumnData::Date(Some(Date::new(738_899))),
                json!("2024-01-15T00:00:00.000Z"),
            ),
            (
                ColumnData::Time(Some(Time::new(36_000_000, 3))),
                json!("1970-01-01T10:00:00.000Z"),
            ),
            (
                ColumnData::DateTime2(Some(DateTime2::new(Date::new(738_899), Time::new(0, 7)))),
                json!("2024-01-15T00:00:00.000Z"),
            ),
            (
                ColumnData::DateTimeOffset(Some(DateTimeOffset::new(
                    DateTime2::new(Date::new(738_899), Time::new(0, 7)),
                    60,
                ))),
                json!("2024-01-15T00:00:00.000Z"),
            ),
            (ColumnData::DateTime2(None), Value::Null),
            (ColumnData::Date(None), Value::Null),
            (ColumnData::Time(None), Value::Null),
            (ColumnData::DateTimeOffset(None), Value::Null),
        ] {
            assert_eq!(mssql_cell(&data), value, "{data:?}");
        }
    }

    #[tokio::test]
    async fn a_query_runs_capped_in_a_transaction_that_is_rolled_back(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let columns = vec![
            FakeColumn::tds("n", &INT),
            FakeColumn::tds("name", &NVARCHAR),
        ];
        let server = fakes::sql_server(script(vec![(
            "SELECT n",
            Answer::Rows(
                columns,
                vec![
                    vec![int_cell(1), text_cell("db-1")],
                    vec![int_cell(2), text_cell("db-2")],
                ],
            ),
        )]))
        .await?;
        let rows = run_query(&config_for(server.addr), "SELECT n, name FROM t;", 1).await;
        assert_eq!(rows.as_ref().err(), None);
        let rows = rows.unwrap_or_default();
        assert_eq!(rows.len(), 2);
        let mut first = JsRow::default();
        first.insert("n", json!(1));
        first.insert("name", json!("db-1"));
        assert_eq!(rows[0], first);
        assert_eq!(
            server.statements()[1..],
            [
                "BEGIN TRANSACTION",
                "SET ROWCOUNT 2",
                "SELECT n, name FROM t",
                "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION",
            ]
        );
        Ok(())
    }

    /// The error token tiberius logs as it reads one, with fields it does not log today, and
    /// what it might log at another level or elsewhere.
    fn log_as_tiberius_might() {
        const TOKEN: &str = ERROR_TOKEN_LOG_TARGET;
        const MISSING: &str = "Invalid object name 'missing'.";
        error!(target: TOKEN, message = %MISSING, code = 208_u32, state = 1_u64, class = ?16);
        info!(target: TOKEN, message = %"Changed database context to 'master'.", code = 5701_u32);
        error!(target: "tiberius::tds::stream", message = %"Not a token.");
    }

    #[test]
    fn only_tiberius_s_log_of_an_error_token_is_kept() {
        let said = Arc::new(Mutex::new(Vec::new()));
        SERVER_ERRORS.sync_scope(Arc::clone(&said), || {
            tracing::dispatcher::with_default(&SERVER_ERROR_LOG, log_as_tiberius_might);
        });
        assert_eq!(
            *said.lock(),
            [DbError {
                message: "Invalid object name 'missing'.".to_string(),
                code: Some("EREQUEST".to_string()),
                number: Some(208),
                ..DbError::default()
            }]
        );
    }

    #[tokio::test]
    async fn failures_say_what_mssql_said() -> Result<(), Box<dyn std::error::Error>> {
        let server = fakes::sql_server(script(vec![
            (
                "SELECT",
                Answer::Error(
                    "208".to_string(),
                    "Invalid object name 'missing'.".to_string(),
                ),
            ),
            (
                "ROLLBACK",
                Answer::Error("3903".to_string(), "No transaction.".to_string()),
            ),
        ]))
        .await?;
        let error = run_query(&config_for(server.addr), "SELECT * FROM missing", 10)
            .await
            .err();
        assert_eq!(
            error,
            Some(DbError {
                message: "Invalid object name 'missing'.".to_string(),
                code: Some("EREQUEST".to_string()),
                number: Some(208),
                ..DbError::default()
            })
        );
        // SQL Server's every message is kept: the last as the error, the others before it.
        let server = fakes::sql_server(script(vec![(
            "sys.dm_os_sys_info",
            Answer::Error(
                "300,297".to_string(),
                "VIEW SERVER STATE permission was denied on object 'server', database 'master'.\n\
                 The user does not have permission to perform this action."
                    .to_string(),
            ),
        )]))
        .await?;
        let error = run_query(
            &config_for(server.addr),
            "SELECT 1 FROM sys.dm_os_sys_info",
            10,
        )
        .await
        .err();
        let denied = DbError {
            message: "VIEW SERVER STATE permission was denied on object 'server', database \
                      'master'."
                .to_string(),
            code: Some("EREQUEST".to_string()),
            number: Some(300),
            ..DbError::default()
        };
        assert_eq!(
            error,
            Some(DbError {
                message: "The user does not have permission to perform this action.".to_string(),
                code: Some("EREQUEST".to_string()),
                number: Some(297),
                preceding: vec![denied],
            })
        );
        // Without what SQL Server said, an error is as tiberius gave it.
        let lost = DbError::coded("Connection lost - reset", "ESOCKET");
        let said = vec![DbError::new("said")];
        assert_eq!(request_error(lost.clone(), said), lost);
        let refused = DbError::coded("Invalid object name 'missing'.", "EREQUEST");
        assert_eq!(request_error(refused.clone(), Vec::new()), refused);
        // A transaction that cannot begin is not rolled back; one with no row cap is.
        let server = fakes::sql_server(script(vec![(
            "BEGIN",
            Answer::Error("3902".to_string(), "No.".to_string()),
        )]))
        .await?;
        assert!(run_query(&config_for(server.addr), "SELECT 1", 10)
            .await
            .is_err());
        assert_eq!(server.statements().len(), 2);
        let server = fakes::sql_server(script(vec![(
            "ROWCOUNT",
            Answer::Error("102".to_string(), "Incorrect syntax.".to_string()),
        )]))
        .await?;
        assert!(run_query(&config_for(server.addr), "SELECT 1", 10)
            .await
            .is_err());
        assert_eq!(
            server.statements().last().map(String::as_str),
            Some("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION")
        );
        Ok(())
    }

    #[tokio::test]
    async fn requests_and_connections_that_do_not_answer_time_out(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let server = fakes::sql_server(script(vec![("SELECT", Answer::Hang)])).await?;
        let error = run_query(&config_for(server.addr), "SELECT 1", 10)
            .await
            .err();
        assert_eq!(
            error,
            Some(DbError::coded(
                "Timeout: Request failed to complete in 1000ms",
                "ETIMEOUT"
            ))
        );
        let silent = fakes::sql_server(script(vec![("<connect>", Answer::Hang)])).await?;
        assert_eq!(
            connect(&config_for(silent.addr)).await.err(),
            Some(DbError::coded(
                format!(
                    "Failed to connect to 127.0.0.1:{} in 1000ms",
                    silent.addr.port()
                ),
                "ETIMEOUT"
            ))
        );
        Ok(())
    }

    #[tokio::test]
    async fn connections_that_fail_say_why() -> Result<(), Box<dyn std::error::Error>> {
        let server = fakes::sql_server(script(vec![(
            "<connect>",
            Answer::Error(
                "18456".to_string(),
                "Login failed for user 'monitor'.".to_string(),
            ),
        )]))
        .await?;
        assert_eq!(
            connect(&config_for(server.addr))
                .await
                .err()
                .map(|error| error.number),
            Some(Some(18456))
        );
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            listener.local_addr()?
        };
        let port = closed_port.port();
        assert_eq!(
            connect(&config_for(closed_port)).await.err(),
            Some(DbError::coded(
                format!(
                    "Failed to connect to 127.0.0.1:{port} - connect ECONNREFUSED 127.0.0.1:{port}"
                ),
                "ESOCKET"
            ))
        );
        let mut config = config_for(server.addr);
        config.use_windows_integrated_authentication = true;
        assert_eq!(
            connect(&config).await.err(),
            Some(DbError::new(WINDOWS_AUTHENTICATION_UNAVAILABLE))
        );
        config.use_windows_integrated_authentication = false;
        config.port = Err(-1.0);
        assert!(connect(&config).await.is_err());
        // A step naming no database signs in to the login's default one.
        let plain = fakes::sql_server(script(Vec::new())).await?;
        config = config_for(plain.addr);
        config.database_name = String::new();
        assert!(connect(&config).await.is_ok());
        // The fake offers no encryption: one the step requires fails, checked or not.
        config = config_for(server.addr);
        config.use_ssl = true;
        assert!(connect(&config).await.is_err());
        config.reject_unauthorized_ssl = false;
        assert!(connect(&config).await.is_err());
        assert_eq!(
            mssql_error(tiberius::error::Error::Io {
                kind: std::io::ErrorKind::ConnectionReset,
                message: "reset".to_string()
            }),
            DbError::coded("Connection lost - reset", "ESOCKET")
        );
        assert_eq!(
            mssql_error(tiberius::error::Error::Utf8).message,
            "UTF-8 error"
        );
        Ok(())
    }
}
