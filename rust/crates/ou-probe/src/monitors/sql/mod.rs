//! What the SQL Query and Database monitors share: the connection a step names
//! (`SqlConnectionConfig.ts`), rows as the TS probe's drivers built them, and how a
//! driver's error is cleaned of the connection's secrets before it is reported
//! (`SqlMonitor.sanitizeError`, `DatabaseErrorRedaction.ts`).

#[cfg(test)]
pub(crate) mod fakes;
pub(crate) mod mssql;
pub(crate) mod mysql;
pub(crate) mod postgres;
pub(crate) mod query;
#[cfg(test)]
mod real_servers;
#[cfg(test)]
pub(crate) mod tls_tests;
pub(crate) mod validator;

use crate::monitors::answers_memory;
use crate::monitors::custom_code::js_number_to_string;
use crate::unreadable::Unreadable;
use chrono::{DateTime, Datelike, Utc};
use indexmap::IndexMap;
use ou_config::{js_json, TextRoom, TextTooLong};
use ou_data_source_reader::sql_server::server_and_instance;
use ou_http_kit::{connect_in_turn, most_telling, Hosts};
use serde_json::{Map, Value};
use std::error::Error;
use std::mem;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{lookup_host, TcpStream};

/// A SQL Query check's statement timeout when its step sets none
/// (`DEFAULT_SQL_STATEMENT_TIMEOUT_IN_MS`).
pub(crate) const DEFAULT_STATEMENT_TIMEOUT_MS: f64 = 15_000.0;
/// The longest statement timeout a step may ask for (`MAX_SQL_STATEMENT_TIMEOUT_IN_MS`).
const MAX_STATEMENT_TIMEOUT_MS: f64 = 60_000.0;
/// A check's connection timeout when its step sets none (`DEFAULT_SQL_CONNECTION_TIMEOUT_IN_MS`).
pub(crate) const DEFAULT_CONNECTION_TIMEOUT_MS: f64 = 10_000.0;
/// The longest connection timeout a step may ask for (`MAX_SQL_CONNECTION_TIMEOUT_IN_MS`).
const MAX_CONNECTION_TIMEOUT_MS: f64 = 30_000.0;
/// What the rows that are kept of one answer may take in memory, in MB.
const MAX_ROWS_MB: usize = 32;
/// How many columns an answer may have. MySQL and Microsoft SQL Server answer with up to 4,096,
/// PostgreSQL with up to 1,664.
const MAX_COLUMNS: usize = 4_096;
/// The port a step without one names (`fromJSON`'s `|| 5432`, whatever the engine).
const DEFAULT_PORT: u16 = 5432;

/// The engines a step may name (`SqlDatabaseType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SqlDatabaseType {
    /// `"PostgreSQL"`.
    PostgreSql,
    /// `"MySQL"`.
    MySql,
    /// `"Microsoft SQL Server"`.
    MicrosoftSqlServer,
}

impl SqlDatabaseType {
    /// The engine a step's `databaseType` names, if the probe runs it.
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "PostgreSQL" => Some(Self::PostgreSql),
            "MySQL" => Some(Self::MySql),
            "Microsoft SQL Server" => Some(Self::MicrosoftSqlServer),
            _ => None,
        }
    }
}

/// The engines the probe runs, as a refusal of another lists them.
pub(crate) const SUPPORTED_DATABASE_TYPES: &str = "PostgreSQL, MySQL, Microsoft SQL Server";

/// Who says where a host is that a server sends its client on to. With nobody to ask, a check
/// goes no further than to the host its step names.
#[derive(Clone, Default)]
pub(crate) struct Onward(pub(crate) Option<Arc<dyn Hosts>>);

impl std::fmt::Debug for Onward {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Onward").field(&self.0.is_some()).finish()
    }
}

impl PartialEq for Onward {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// The database a step connects to, read as `MonitorStepSqlMonitorUtil.fromJSON` and
/// `MonitorStepDatabaseMonitorUtil.fromJSON` read it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SqlConnectionConfig {
    /// The engine as the step names it (`"PostgreSQL"` when it names none).
    pub(crate) database_type: String,
    pub(crate) host: String,
    /// SSRF-validated IP addresses pinned for TCP dialing across retries (preserving `host`
    /// for TLS SNI and certificate hostname verification).
    pub(crate) pinned_ips: Option<Vec<IpAddr>>,
    pub(crate) onward: Onward,
    /// The port, or the number the step gave that is no port.
    pub(crate) port: Result<u16, f64>,
    pub(crate) database_name: String,
    pub(crate) username: String,
    pub(crate) password: String,
    pub(crate) use_windows_integrated_authentication: bool,
    pub(crate) use_ssl: bool,
    /// Whether a TLS connection checks the server's certificate (`rejectUnauthorizedSsl`).
    pub(crate) reject_unauthorized_ssl: bool,
    /// The time a connection may take to open, in milliseconds.
    pub(crate) connection_timeout_ms: f64,
    /// The time a statement may run, in milliseconds.
    pub(crate) statement_timeout_ms: f64,
}

impl SqlConnectionConfig {
    /// Reads the connection fields of a step's `sqlMonitor` or `databaseMonitor`. A statement
    /// timeout the step leaves unset is `default_statement_timeout_ms`; one it sets is
    /// clamped as `clampSqlStatementTimeoutInMs` clamps it, so a negative one is 15 seconds.
    pub(crate) fn from_json(config: &Value, default_statement_timeout_ms: f64) -> Self {
        let database_type = match config.get("databaseType") {
            Some(value) if js_truthy(Some(value)) => js_template_string(Some(value)),
            _ => "PostgreSQL".to_string(),
        };
        let statement_timeout = config.get("statementTimeoutInMs");
        let port = match js_number(config.get("port")) {
            Some(port) if port != 0.0 && !port.is_nan() => {
                if port.fract() == 0.0 && (1.0..=65_535.0).contains(&port) {
                    Ok(port as u16)
                } else {
                    Err(port)
                }
            }
            _ => Ok(DEFAULT_PORT),
        };
        // `rejectUnauthorizedSsl` is on unless the step turns it off.
        let reject_unauthorized_ssl = match config.get("rejectUnauthorizedSsl") {
            None | Some(Value::Null) => true,
            value => js_truthy(value),
        };
        Self {
            database_type,
            host: js_string(config.get("host")),
            pinned_ips: None,
            onward: Onward::default(),
            port,
            database_name: js_string(config.get("databaseName")),
            username: js_string(config.get("username")),
            password: js_string(config.get("password")),
            use_windows_integrated_authentication: js_truthy(
                config.get("useWindowsIntegratedAuthentication"),
            ),
            use_ssl: js_truthy(config.get("useSsl")),
            reject_unauthorized_ssl,
            connection_timeout_ms: clamp_ms(
                js_number(config.get("connectionTimeoutInMs")),
                DEFAULT_CONNECTION_TIMEOUT_MS,
                MAX_CONNECTION_TIMEOUT_MS,
            ),
            statement_timeout_ms: if js_truthy(statement_timeout) {
                clamp_ms(
                    js_number(statement_timeout),
                    DEFAULT_STATEMENT_TIMEOUT_MS,
                    MAX_STATEMENT_TIMEOUT_MS,
                )
            } else {
                default_statement_timeout_ms
            },
        }
    }

    /// The server that the host names and, on Microsoft SQL Server, the instance of it that a host
    /// written as `server\instance` names, whose port the server says.
    pub(crate) fn server_and_instance(&self) -> (&str, Option<&str>) {
        match self.engine() {
            Some(SqlDatabaseType::MicrosoftSqlServer) => server_and_instance(&self.host),
            _ => (&self.host, None),
        }
    }

    /// The server's name without surrounding IPv6 brackets, used for TLS SNI and certificate
    /// hostname verification when dialing a pinned IP address.
    pub(crate) fn tls_server_name(&self) -> &str {
        let (server, _) = self.server_and_instance();
        server.trim().trim_start_matches('[').trim_end_matches(']')
    }

    /// The engine, if the probe runs the one the step names.
    pub(crate) fn engine(&self) -> Option<SqlDatabaseType> {
        SqlDatabaseType::parse(&self.database_type)
    }

    /// The engine to run the step on, or why the TS probe refused to before connecting: an
    /// engine it does not run, or Windows Integrated Authentication on one without it.
    pub(crate) fn runnable_engine(&self) -> Result<SqlDatabaseType, String> {
        let engine = self.engine().ok_or_else(|| {
            format!(
                "Database type \"{}\" is not supported yet. Supported: {SUPPORTED_DATABASE_TYPES}.",
                self.database_type
            )
        })?;
        if self.use_windows_integrated_authentication
            && engine != SqlDatabaseType::MicrosoftSqlServer
        {
            return Err(
                "Windows Integrated Authentication is only supported for Microsoft SQL Server."
                    .to_string(),
            );
        }
        Ok(engine)
    }

    /// The port as the TS probe's logs wrote it.
    pub(crate) fn port_text(&self) -> String {
        self.port
            .map_or_else(js_number_to_string, |port| port.to_string())
    }

    /// The port to connect to, or the error Node's sockets give for a number that is none.
    pub(crate) fn port(&self) -> Result<u16, DbError> {
        self.port.map_err(|port| {
            DbError::new(format!(
                "Port should be >= 0 and < 65536. Received type number ({}).",
                js_number_to_string(port)
            ))
        })
    }

    /// The time a connection may take to open.
    pub(crate) fn connection_timeout(&self) -> Duration {
        Duration::from_secs_f64(self.connection_timeout_ms / 1000.0)
    }

    /// The time a statement may run.
    pub(crate) fn statement_timeout(&self) -> Duration {
        Duration::from_secs_f64(self.statement_timeout_ms / 1000.0)
    }

    /// The statement timeout as the engines' `SET` statements write it (whole milliseconds).
    pub(crate) fn statement_timeout_whole_ms(&self) -> u64 {
        self.statement_timeout_ms.floor() as u64
    }

    /// The time the TS probe gave a statement before giving up on the server: its timeout
    /// and two seconds more.
    pub(crate) fn hard_statement_timeout(&self) -> Duration {
        Duration::from_secs_f64((self.statement_timeout_ms + 2000.0) / 1000.0)
    }

    /// A driver error's message without the connection's secrets.
    pub(crate) fn sanitize(&self, error: &DbError) -> String {
        let (server, _) = self.server_and_instance();
        sanitize_error(
            &error.message,
            &self.password,
            &[&self.host, server, &self.username, &self.database_name],
        )
    }
}

/// `clampSql…TimeoutInMs`: no, a non-positive or a non-number value is `default`, one over
/// `max` is `max`.
fn clamp_ms(value: Option<f64>, default: f64, max: f64) -> f64 {
    match value {
        Some(ms) if ms > 0.0 => ms.min(max),
        _ => default,
    }
}

/// JavaScript's truthiness of a JSON value.
pub(crate) fn js_truthy(value: Option<&Value>) -> bool {
    value.is_some_and(ou_config::js::truthy)
}

/// A JSON value as the TS probe's arithmetic read it: a number, or a string holding a finite one.
pub(crate) fn js_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64().filter(|n| n.is_finite()),
        Value::String(text) => {
            let trimmed = ou_config::js::trim(text);
            if trimmed.is_empty() {
                None
            } else {
                let parsed = ou_config::js::number(trimmed);
                parsed.is_finite().then_some(parsed)
            }
        }
        _ => None,
    }
}

/// A value as a JavaScript template literal writes it (`${value}`).
pub(crate) fn js_template_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => js_number_to_string(number.as_f64().unwrap_or_default()),
        // `Array.prototype.toString`: the items joined, null and undefined as nothing.
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                item => js_template_string(Some(item)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

/// `Number(text)`: a string read as JavaScript reads it as a number, NaN when it is none.
pub(crate) fn js_string_to_number(text: &str) -> f64 {
    ou_config::js::number(text)
}

/// A text field as `(json[key] as string) || ""` left it, numbers and `true` written out.
fn js_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) if js_truthy(value) => {
            js_number_to_string(number.as_f64().unwrap_or_default())
        }
        Some(Value::Bool(true)) => "true".to_string(),
        _ => String::new(),
    }
}

/// A row as the TS probe's drivers built it: a JavaScript object keyed by column name, its
/// cells already as `SqlMonitor.coerceCell` reported them. A repeated name keeps its first
/// place and its last value.
#[derive(Debug, Clone, Default)]
pub(crate) struct JsRow {
    entries: IndexMap<String, Value>,
}

/// Two rows are the same when their cells are in the same order too.
#[cfg(test)]
impl PartialEq for JsRow {
    fn eq(&self, other: &Self) -> bool {
        self.entries.iter().eq(other.entries.iter())
    }
}

impl JsRow {
    /// Sets the cell of column `name`.
    pub(crate) fn insert(&mut self, name: &str, value: Value) {
        self.entries.insert(name.to_string(), value);
    }

    /// The cell of column `name` (`row[name]`).
    pub(crate) fn get(&self, name: &str) -> Option<&Value> {
        self.entries.get(name)
    }

    /// The column names in the order `Object.keys` lists them: the array indexes first,
    /// smallest first, then the others in the order they were added.
    pub(crate) fn keys(&self) -> Vec<&str> {
        let mut indexes = self
            .entries
            .iter()
            .filter_map(|(key, _)| Some((array_index(key)?, key.as_str())))
            .collect::<Vec<_>>();
        indexes.sort_unstable();
        indexes
            .into_iter()
            .map(|(_, key)| key)
            .chain(
                self.entries
                    .iter()
                    .map(|(key, _)| key.as_str())
                    .filter(|key| array_index(key).is_none()),
            )
            .collect()
    }

    /// The cell `Object.keys` lists first: JavaScript lists the keys that are array indexes
    /// first, smallest first, then the others in the order they were added.
    pub(crate) fn first_value(&self) -> Option<&Value> {
        self.entries
            .iter()
            .filter_map(|(key, value)| Some((array_index(key)?, value)))
            .min_by_key(|(index, _)| *index)
            .map(|(_, value)| value)
            .or_else(|| self.entries.first().map(|(_, value)| value))
    }

    /// The row as a JSON object.
    pub(crate) fn into_map(self) -> Map<String, Value> {
        self.entries.into_iter().collect()
    }

    /// Takes the room that the row needs.
    fn take(&self, room: &TextRoom) -> Result<(), TextTooLong> {
        // A name, and where its cell is found by it.
        const COLUMN: usize = mem::size_of::<String>() + 2 * mem::size_of::<usize>();
        room.take(mem::size_of::<Self>())?;
        for (name, value) in &self.entries {
            room.take(COLUMN + name.len())?;
            room.take_value(value)?;
        }
        Ok(())
    }
}

/// The rows of a database's answer, as a monitor reads them.
pub(crate) struct RowsRead {
    rows: Vec<JsRow>,
    /// Whether only the first is kept with its cells.
    is_counted: bool,
    room: TextRoom,
}

impl RowsRead {
    /// Every row with its cells.
    pub(crate) fn kept() -> Self {
        Self {
            rows: Vec::new(),
            is_counted: false,
            room: TextRoom::of_megabytes(MAX_ROWS_MB),
        }
    }

    /// The first row with its cells, and the others without them: a SQL Query step reports the
    /// first and how many there are.
    pub(crate) fn counted() -> Self {
        Self {
            is_counted: true,
            ..Self::kept()
        }
    }

    /// Adds a row of so many `columns`, which `make` reads. Answers how many there are now.
    pub(crate) fn push(
        &mut self,
        columns: usize,
        make: impl FnOnce() -> JsRow,
    ) -> Result<usize, DbError> {
        if columns > MAX_COLUMNS {
            return Err(DbError::new(format!(
                "The database's answer has more than {MAX_COLUMNS} columns. Select fewer."
            )));
        }
        let row = if self.is_counted && !self.rows.is_empty() {
            JsRow::default()
        } else {
            make()
        };
        row.take(&self.room).map_err(|_| {
            DbError::new(format!(
                "The rows of the database's answer take more than {MAX_ROWS_MB} MB of memory. \
                 Select fewer columns, or shorter values."
            ))
        })?;
        answers_memory::hold(self.room.taken(), MAX_ROWS_MB * 1024 * 1024)
            .map_err(|_| DbError::new("The probe had no memory left to read the answer."))?;
        self.rows.push(row);
        Ok(self.rows.len())
    }

    pub(crate) fn into_rows(self) -> Vec<JsRow> {
        self.rows
    }
}

/// The array index `key` is (`"0"`, `"1"`, …, without leading zeros, below 2³² − 1).
fn array_index(key: &str) -> Option<u32> {
    let canonical = key == "0" || (!key.starts_with('0') && !key.is_empty());
    if !canonical || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index < u32::MAX)
}

/// The codes of a time limit that ran out: the probe's own, as mysql2 and tedious name it, and
/// PostgreSQL's for a statement, a transaction, and a session that waits for one.
const TIMEOUT_CODES: [&str; 6] = ["ETIMEDOUT", "ETIMEOUT", "57014", "25P04", "25P03", "57P05"];

/// MySQL's errors that say so: `ER_LOCK_WAIT_TIMEOUT`, `ER_QUERY_INTERRUPTED`, MariaDB's
/// `ER_STATEMENT_TIMEOUT` and MySQL's `ER_QUERY_TIMEOUT`.
const MYSQL_TIMEOUTS: [i64; 4] = [1205, 1317, 1969, 3024];

/// A driver's error, with what the Database monitor tells failures apart by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DbError {
    /// The message the TS probe's driver gave.
    pub(crate) message: String,
    /// PostgreSQL's SQLSTATE, mysql2's code (`ER_…`) or tedious's (`ETIMEOUT`, `ELOGIN`, …).
    pub(crate) code: Option<String>,
    /// MySQL's error number or SQL Server's.
    pub(crate) number: Option<i64>,
    /// What SQL Server said before its last message, which is this one (mssql's
    /// `precedingErrors`).
    pub(crate) preceding: Vec<DbError>,
}

impl From<Unreadable> for DbError {
    fn from(unreadable: Unreadable) -> Self {
        Self::new(unreadable)
    }
}

impl DbError {
    /// An error with `message` alone.
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }

    /// An error with `message` and the driver's `code`.
    pub(crate) fn coded(message: impl Into<String>, code: &str) -> Self {
        Self {
            message: message.into(),
            code: Some(code.to_string()),
            ..Self::default()
        }
    }

    /// The error of a time limit of the probe's own, `message` saying which.
    pub(crate) fn timed_out(message: impl Into<String>) -> Self {
        Self::coded(message, "ETIMEDOUT")
    }

    /// Whether the check ran out of time (`isTimeout` in `SqlMonitor.execute`,
    /// `DatabaseMonitor.isTimeoutMessage`): the probe's own, or what the server gives a statement.
    /// Told by the error's code, as its message may name a host or a table "timeouts".
    pub(crate) fn is_timeout(&self) -> bool {
        // PostgreSQL's own words come first in its message: a statement that waited too long for a
        // lock or held up a standby is cancelled with other codes than one that took too long.
        self.message.starts_with("canceling statement")
            || match (self.code.as_deref(), self.number) {
                (Some(code), _) => TIMEOUT_CODES.contains(&code),
                // Of the three engines only MySQL's errors have a number and no code.
                (None, Some(number)) => MYSQL_TIMEOUTS.contains(&number),
                (None, None) => false,
            }
    }
}

/// The server's addresses: those that were checked, be it that none may be reached, or those its
/// name has where nobody checked any.
async fn server_addresses(config: &SqlConnectionConfig) -> Result<Vec<IpAddr>, DbError> {
    if let Some(checked) = &config.pinned_ips {
        return Ok(checked.clone());
    }
    let server = config.tls_server_name();
    let found = lookup_host((server, 0))
        .await
        .map_err(|error| socket_error(&error, server, 0))?;
    Ok(found.map(|address| address.ip()).collect())
}

/// Connects to the server for a driver, at one of its addresses. A failure is what the most telling
/// of them said, in the words of the TS probe's sockets.
async fn connect_tcp(config: &SqlConnectionConfig, port: u16) -> Result<TcpStream, DbError> {
    let addresses: Vec<SocketAddr> = server_addresses(config)
        .await?
        .into_iter()
        .map(|ip| SocketAddr::new(ip, port))
        .collect();
    connect_in_turn(&addresses, None)
        .await
        .map_err(|unreached| match most_telling(unreached) {
            Some(one) => socket_error(&one.error, &one.address.ip().to_string(), port),
            None => DbError::new(format!(
                "getaddrinfo ENOTFOUND {}",
                config.tls_server_name()
            )),
        })
}

/// The error of a check whose connection failed with `error`, in the words of
/// [`socket_error_message`].
pub(crate) fn socket_error(error: &std::io::Error, host: &str, port: u16) -> DbError {
    let message = socket_error_message(error, host, port);
    match error.kind() {
        std::io::ErrorKind::TimedOut => DbError::timed_out(message),
        _ => DbError::new(message),
    }
}

/// What the TS probe's sockets said of a connection that failed, by the I/O error: Node's
/// words for the usual ones, the error's own otherwise.
pub(crate) fn socket_error_message(error: &std::io::Error, host: &str, port: u16) -> String {
    use std::io::ErrorKind;
    let text = error.to_string();
    match error.kind() {
        ErrorKind::ConnectionRefused => format!("connect ECONNREFUSED {host}:{port}"),
        ErrorKind::TimedOut => format!("connect ETIMEDOUT {host}:{port}"),
        ErrorKind::ConnectionReset => "read ECONNRESET".to_string(),
        ErrorKind::UnexpectedEof => "Connection terminated unexpectedly".to_string(),
        _ if text.contains("failed to lookup address") || text.contains("not known") => {
            format!("getaddrinfo ENOTFOUND {host}")
        }
        _ => text,
    }
}

/// What the TS probe's drivers said of TLS that failed: Node's words for it.
pub(crate) fn tls_error_message(
    error: &(dyn Error + Send + Sync + 'static),
    host: &str,
    port: u16,
) -> String {
    match error.downcast_ref::<native_tls::Error>() {
        Some(error) => socket_error_message(error.get_ref(), host, port),
        None => error.to_string(),
    }
}

/// `SqlMonitor.sanitizeError`: the message without the password, without any other of the
/// connection's fields at least four characters long, without connection URIs, and without
/// `password=`/`pwd=` settings.
pub(crate) fn sanitize_error(message: &str, password: &str, other_secrets: &[&str]) -> String {
    let mut message = if message.is_empty() {
        "SQL error".to_string()
    } else {
        message.to_string()
    };
    if !password.is_empty() {
        message = message.replace(password, "***");
    }
    for secret in other_secrets {
        if secret.encode_utf16().count() >= 4 {
            message = message.replace(secret, "***");
        }
    }
    redact_password_settings(&redact_dsns(&message, "[redacted-dsn]"))
}

/// JavaScript's `\s`: ECMAScript white space, line terminators and BOM.
pub(crate) fn is_js_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `redactDsns`: each run of non-space characters holding `scheme://…@…` loses everything
/// from the scheme on.
pub(crate) fn redact_dsns(text: &str, replacement: &str) -> String {
    if !text.contains("://") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut run_start = None;
    for (at, c) in text.char_indices() {
        match (is_js_space(c), run_start) {
            (true, Some(start)) => {
                out.push_str(&redact_dsn_in_run(&text[start..at], replacement));
                out.push(c);
                run_start = None;
            }
            (true, None) => out.push(c),
            (false, None) => run_start = Some(at),
            (false, Some(_)) => {}
        }
    }
    if let Some(start) = run_start {
        out.push_str(&redact_dsn_in_run(&text[start..], replacement));
    }
    out
}

/// `redactDsnInRun`.
fn redact_dsn_in_run(run: &str, replacement: &str) -> String {
    let bytes = run.as_bytes();
    let mut from = 0;
    while let Some(found) = run[from..].find("://") {
        let separator = from + found;
        let mut scheme_start = separator;
        while scheme_start > 0 && bytes[scheme_start - 1].is_ascii_alphabetic() {
            scheme_start -= 1;
        }
        if scheme_start == separator {
            from = separator + 1;
            continue;
        }
        if !run[separator + 3..].contains('@') {
            return run.to_string();
        }
        return format!("{}{replacement}", &run[..scheme_start]);
    }
    run.to_string()
}

/// `redactPasswordSettings`: every `password` or `pwd` (any case) followed by `=` or `:`
/// becomes `<name>=***`, its value (braced, quoted or up to `;` or the line's end) removed.
pub(crate) fn redact_password_settings(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut parts = String::new();
    let mut redacted = false;
    let mut copied = 0;
    let mut search_from = 0;
    // `firstCloseFrom`: the first `}` at or after a position, remembered.
    let mut close_search_start: Option<usize> = None;
    let mut known_close: Option<usize> = None;
    let mut first_close_from = |from: usize| -> Option<usize> {
        if let Some(start) = close_search_start {
            if from >= start && known_close.is_none_or(|close| close >= from) {
                return known_close;
            }
        }
        close_search_start = Some(from);
        known_close = text.get(from..)?.find('}').map(|at| at + from);
        known_close
    };
    let whitespace_run = |start: usize| -> usize {
        text.get(start..).map_or(0, |rest| {
            rest.char_indices()
                .find(|(_, c)| !is_js_space(*c))
                .map_or(rest.len(), |(at, _)| at)
        })
    };
    while let Some((name_start, name_len)) = find_password_name(bytes, search_from) {
        let name_end = name_start + name_len;
        let separator = name_end + whitespace_run(name_end);
        if !matches!(bytes.get(separator), Some(b'=' | b':')) {
            search_from = name_start + 1;
            continue;
        }
        let gap_start = separator + 1;
        let value_start = gap_start + whitespace_run(gap_start);
        let mut value_end = |start: usize| -> Option<usize> {
            match bytes.get(start) {
                Some(b'{') => {
                    if let Some(close) = first_close_from(start + 1) {
                        return Some(close + 1);
                    }
                }
                Some(&quote @ (b'"' | b'\'')) => {
                    if let Some(close) = bytes[start + 1..].iter().position(|b| *b == quote) {
                        return Some(start + 1 + close + 1);
                    }
                }
                _ => {}
            }
            match bytes.get(start) {
                None | Some(b';' | b'\r' | b'\n') => None,
                Some(_) => Some(
                    start
                        + bytes[start..]
                            .iter()
                            .position(|b| matches!(b, b';' | b'\r' | b'\n'))
                            .unwrap_or(bytes.len() - start),
                ),
            }
        };
        let mut end = value_end(value_start);
        let mut start = value_start;
        while end.is_none() && start > gap_start {
            start -= 1;
            end = value_end(start);
        }
        let Some(end) = end else {
            search_from = name_start + 1;
            continue;
        };
        parts.push_str(&text[copied..name_start]);
        parts.push_str(&text[name_start..name_end]);
        parts.push_str("=***");
        redacted = true;
        copied = end;
        search_from = end;
    }
    if !redacted {
        return text.to_string();
    }
    parts.push_str(&text[copied..]);
    parts
}

/// The first `password` or `pwd`, any case, at or after `from`: its start and length.
fn find_password_name(bytes: &[u8], from: usize) -> Option<(usize, usize)> {
    (from..bytes.len()).find_map(|at| {
        ["password", "pwd"].iter().find_map(|name| {
            bytes
                .get(at..at + name.len())
                .filter(|candidate| candidate.eq_ignore_ascii_case(name.as_bytes()))
                .map(|_| (at, name.len()))
        })
    })
}

/// `dt` as JavaScript's `Date.prototype.toISOString()` writes it.
pub(crate) fn js_iso_string(dt: DateTime<Utc>) -> String {
    let year = dt.year();
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{year:+07}")
    };
    format!("{year}-{}", dt.format("%m-%dT%H:%M:%S%.3fZ"))
}

/// A JSON cell as the TS probe's drivers parsed it (`JSON.parse`) and `coerceCell` reported
/// it: a scalar as itself, an object or array as its `JSON.stringify` text, with every number the
/// one that the database has.
pub(crate) fn json_cell(text: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(text).ok()?;
    match serde_json::from_str::<Value>(text).ok()? {
        Value::Object(_) | Value::Array(_) => js_json::compact(text).map(Value::String),
        scalar => Some(scalar),
    }
}

/// A number as the TS probe's drivers gave it to JavaScript: a whole number stays whole,
/// NaN and the infinities (which `JSON.stringify` writes as `null`) are `null`.
pub(crate) fn js_number_value(number: f64) -> Value {
    ou_config::js::json_number(number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    #[test]
    fn the_rows_of_an_answer_are_kept_up_to_a_size_and_a_number_of_columns_or_counted() {
        // 1 MB each.
        let row = || {
            let mut row = JsRow::default();
            row.insert("note", Value::String("x".repeat(1024 * 1024)));
            row
        };
        let mut all = RowsRead::kept();
        for read in 1..MAX_ROWS_MB {
            assert_eq!(all.push(1, row), Ok(read));
        }
        let refused = all.push(1, row).err().unwrap_or_default().message;
        assert_eq!(
            refused,
            "The rows of the database's answer take more than 32 MB of memory. Select fewer \
             columns, or shorter values."
        );

        let mut counted = RowsRead::counted();
        for read in 1..=1_001 {
            assert_eq!(counted.push(MAX_COLUMNS, row), Ok(read));
        }
        let refused = counted.push(MAX_COLUMNS + 1, row).err().unwrap_or_default();
        assert_eq!(
            refused.message,
            "The database's answer has more than 4096 columns. Select fewer."
        );
        let rows = counted.into_rows();
        assert_eq!(rows.first(), Some(&row()));
        assert!(rows.iter().skip(1).all(|row| *row == JsRow::default()));
    }

    #[test]
    fn a_host_names_an_instance_on_sql_server_alone() {
        let config = |engine: &str, host: &str| {
            SqlConnectionConfig::from_json(
                &json!({ "databaseType": engine, "host": host, "password": "hidden" }),
                DEFAULT_STATEMENT_TIMEOUT_MS,
            )
        };
        let named = config("Microsoft SQL Server", "sql01.example.com\\REPORTS");
        assert_eq!(
            named.server_and_instance(),
            ("sql01.example.com", Some("REPORTS"))
        );
        assert_eq!(named.tls_server_name(), "sql01.example.com");
        // No message says the server's name, with the instance or without it.
        let said = DbError::new(
            "Failed to connect to sql01.example.com\\REPORTS - Port for REPORTS not found in sql01.example.com",
        );
        assert_eq!(
            named.sanitize(&said),
            "Failed to connect to *** - Port for REPORTS not found in ***"
        );
        let whole = config("Microsoft SQL Server", "[2001:db8::1]");
        assert_eq!(whole.server_and_instance(), ("[2001:db8::1]", None));
        assert_eq!(whole.tls_server_name(), "2001:db8::1");
        let other = config("MySQL", "db.example.com\\REPORTS");
        assert_eq!(
            other.server_and_instance(),
            ("db.example.com\\REPORTS", None)
        );
    }

    #[test]
    fn a_step_reads_as_the_ts_probe_reads_it() {
        let config = SqlConnectionConfig::from_json(&json!({}), DEFAULT_STATEMENT_TIMEOUT_MS);
        assert_eq!(
            config,
            SqlConnectionConfig {
                database_type: "PostgreSQL".to_string(),
                host: String::new(),
                pinned_ips: None,
                onward: Onward::default(),
                port: Ok(5432),
                database_name: String::new(),
                username: String::new(),
                password: String::new(),
                use_windows_integrated_authentication: false,
                use_ssl: false,
                reject_unauthorized_ssl: true,
                connection_timeout_ms: 10_000.0,
                statement_timeout_ms: 15_000.0,
            }
        );
        assert_eq!(config.engine(), Some(SqlDatabaseType::PostgreSql));
        let config = SqlConnectionConfig::from_json(
            &json!({
                "databaseType": "MySQL",
                "host": "db.internal",
                "port": "3306",
                "databaseName": 7,
                "username": true,
                "password": null,
                "useWindowsIntegratedAuthentication": 1,
                "useSsl": "yes",
                "rejectUnauthorizedSsl": 0,
                "connectionTimeoutInMs": 90_000,
                "statementTimeoutInMs": -1,
            }),
            10_000.0,
        );
        assert_eq!(config.engine(), Some(SqlDatabaseType::MySql));
        assert_eq!(config.host, "db.internal");
        assert_eq!(config.port(), Ok(3306));
        assert_eq!(config.database_name, "7");
        assert_eq!(config.username, "true");
        assert_eq!(config.password, "");
        assert!(config.use_windows_integrated_authentication);
        assert!(config.use_ssl);
        assert!(!config.reject_unauthorized_ssl);
        assert_eq!(config.connection_timeout(), Duration::from_secs(30));
        // `clampSqlStatementTimeoutInMs(-1 || 10000)`: a timeout the step sets but that is
        // no time is the SQL default, whatever the monitor's own default.
        assert_eq!(config.statement_timeout(), Duration::from_secs(15));
        assert_eq!(config.hard_statement_timeout(), Duration::from_secs(17));
        for (timeout, ms) in [
            (json!(0), 10_000.0),
            (json!(""), 10_000.0),
            (json!(false), 10_000.0),
            (json!("soon"), 15_000.0),
            (json!("2500"), 2_500.0),
            (json!(61_000), 60_000.0),
        ] {
            let config = SqlConnectionConfig::from_json(
                &json!({ "statementTimeoutInMs": timeout }),
                10_000.0,
            );
            assert_eq!(config.statement_timeout_ms, ms, "{timeout}");
        }
        let config = SqlConnectionConfig::from_json(
            &json!({ "databaseType": "Microsoft SQL Server", "statementTimeoutInMs": 2500.7 }),
            DEFAULT_STATEMENT_TIMEOUT_MS,
        );
        assert_eq!(config.engine(), Some(SqlDatabaseType::MicrosoftSqlServer));
        assert_eq!(config.statement_timeout_whole_ms(), 2500);
        let config = SqlConnectionConfig::from_json(&json!({ "databaseType": "Oracle" }), 15_000.0);
        assert_eq!(config.engine(), None);
        let config = SqlConnectionConfig::from_json(&json!({ "databaseType": [1, 2] }), 15_000.0);
        assert_eq!(config.database_type, "1,2");
    }

    #[test]
    fn steps_the_ts_probe_would_not_run_are_refused() {
        let refusal =
            |step: Value| SqlConnectionConfig::from_json(&step, 15_000.0).runnable_engine();
        assert_eq!(
            refusal(json!({ "databaseType": { "name": "Oracle" } })),
            Err(
                "Database type \"[object Object]\" is not supported yet. Supported: PostgreSQL, \
                 MySQL, Microsoft SQL Server."
                    .to_string()
            )
        );
        for engine in ["PostgreSQL", "MySQL"] {
            assert_eq!(
                refusal(json!({
                    "databaseType": engine,
                    "useWindowsIntegratedAuthentication": true,
                })),
                Err(
                    "Windows Integrated Authentication is only supported for Microsoft SQL \
                     Server."
                        .to_string()
                )
            );
        }
        assert_eq!(
            refusal(json!({
                "databaseType": "Microsoft SQL Server",
                "useWindowsIntegratedAuthentication": true,
            })),
            Ok(SqlDatabaseType::MicrosoftSqlServer)
        );
        assert_eq!(refusal(json!({})), Ok(SqlDatabaseType::PostgreSql));
    }

    #[test]
    fn a_port_that_is_no_port_fails_as_node_sockets_fail() {
        for (port, received) in [(json!(70_000), "70000"), (json!(80.5), "80.5")] {
            let config = SqlConnectionConfig::from_json(&json!({ "port": port }), 15_000.0);
            assert_eq!(
                config.port(),
                Err(DbError::new(format!(
                    "Port should be >= 0 and < 65536. Received type number ({received})."
                )))
            );
        }
        let config = SqlConnectionConfig::from_json(&json!({ "port": 0 }), 15_000.0);
        assert_eq!(config.port(), Ok(5432));
        assert_eq!(config.port_text(), "5432");
        let config = SqlConnectionConfig::from_json(&json!({ "port": 80.5 }), 15_000.0);
        assert_eq!(config.port_text(), "80.5");
    }

    #[test]
    fn json_values_read_as_javascript_reads_them() {
        assert!(!js_truthy(None));
        assert!(!js_truthy(Some(&json!(null))));
        assert!(!js_truthy(Some(&json!(0))));
        assert!(!js_truthy(Some(&json!(""))));
        assert!(js_truthy(Some(&json!([]))));
        assert!(js_truthy(Some(&json!({}))));
        assert!(js_truthy(Some(&json!("false"))));
        assert_eq!(js_number(Some(&json!(" 12 "))), Some(12.0));
        assert_eq!(js_number(Some(&json!("\u{feff}12\u{feff}"))), Some(12.0));
        assert_eq!(js_number(Some(&json!("0x10"))), Some(16.0));
        assert_eq!(js_number(Some(&json!("twelve"))), None);
        assert_eq!(js_number(Some(&json!("inf"))), None);
        assert_eq!(js_number(Some(&json!("-inf"))), None);
        assert_eq!(js_number(Some(&json!("Infinity"))), None);
        assert_eq!(js_number(Some(&json!("NaN"))), None);
        assert_eq!(js_number(Some(&json!("nan"))), None);
        assert_eq!(js_number(Some(&json!("\u{85}12"))), None);
        assert_eq!(js_number(Some(&json!(""))), None);
        assert_eq!(js_number(Some(&json!([]))), None);
        assert_eq!(js_number(None), None);
        assert_eq!(js_string(Some(&json!(0))), "");
        assert_eq!(js_string(Some(&json!(false))), "");
        assert_eq!(js_string(Some(&json!({ "a": 1 }))), "");
    }

    #[test]
    fn strings_read_as_javascript_reads_them_as_numbers() {
        for (text, number) in [
            ("", 0.0),
            (" \u{feff}12\n", 12.0),
            ("+5", 5.0),
            ("-0.5", -0.5),
            (".5", 0.5),
            ("5.", 5.0),
            ("1e3", 1000.0),
            ("1E-3", 0.001),
            ("0x1f", 31.0),
            ("0X1F", 31.0),
            ("0o17", 15.0),
            ("0b101", 5.0),
            ("Infinity", f64::INFINITY),
            ("+Infinity", f64::INFINITY),
            ("-Infinity", f64::NEG_INFINITY),
        ] {
            assert_eq!(js_string_to_number(text), number, "{text:?}");
        }
        for text in [
            "inf", "infinity", "NaN", "nan", "0x", "0xg", "-0x10", "1e", "e5", ".", "1.2.3", "+-1",
            "1_000", "12abc", "١٢",
        ] {
            assert!(js_string_to_number(text).is_nan(), "{text:?}");
        }
    }

    #[test]
    fn rows_list_their_cells_as_javascript_objects_do() {
        let mut row = JsRow::default();
        assert_eq!(row.first_value(), None);
        row.insert("x", json!(5));
        row.insert("2", json!("two"));
        row.insert("10", json!("ten"));
        row.insert("x", json!(6));
        row.insert("01", json!("not an index"));
        // Integer-like keys come first, smallest first.
        assert_eq!(row.first_value(), Some(&json!("two")));
        let map = row.into_map();
        assert_eq!(map.len(), 4);
        assert_eq!(map.get("x"), Some(&json!(6)));
        let mut named = JsRow::default();
        named.insert("b", json!(1));
        named.insert("a", json!(2));
        named.insert("4294967295", json!(3));
        named.insert("", json!(4));
        assert_eq!(named.first_value(), Some(&json!(1)));
        assert_eq!(named.keys(), ["b", "a", "4294967295", ""]);
        assert_eq!(named.get("a"), Some(&json!(2)));
        assert_eq!(named.get("A"), None);
        let mut indexed = JsRow::default();
        indexed.insert("x", json!(1));
        indexed.insert("10", json!(2));
        indexed.insert("2", json!(3));
        assert_eq!(indexed.keys(), ["2", "10", "x"]);
        assert_eq!(array_index("4294967294"), Some(4_294_967_294));
        assert_eq!(array_index("4294967295"), None);
        assert_eq!(array_index("1e3"), None);
    }

    /// Each column was looked for among all those before it: of so many, for minutes.
    #[test]
    fn a_row_takes_its_columns_however_many_it_has() {
        let begun = Instant::now();
        let mut row = JsRow::default();
        for number in 0..200_000 {
            row.insert(&number.to_string(), Value::Null);
            let took = begun.elapsed();
            assert!(took < Duration::from_secs(20), "{number} took {took:?}");
        }
        assert_eq!(row.get("199999"), Some(&Value::Null));
        assert_eq!(row.into_map().len(), 200_000);
    }

    #[test]
    fn errors_lose_the_connections_secrets() {
        assert_eq!(sanitize_error("", "", &[]), "SQL error");
        assert_eq!(
            sanitize_error(
                "password authentication failed for user \"monitor\" at db.internal using hunter2",
                "hunter2",
                &["db.internal", "monitor", "app"],
            ),
            "password authentication failed for user \"***\" at *** using ***"
        );
        assert_eq!(
            sanitize_error(
                "could not connect to postgres://monitor:s3cret@db.internal/app now",
                "",
                &[],
            ),
            "could not connect to [redacted-dsn] now"
        );
        assert_eq!(
            sanitize_error("Server=db;Password=s3cret;Database=app", "", &[]),
            "Server=db;Password=***;Database=app"
        );
        let config = SqlConnectionConfig::from_json(
            &json!({ "host": "db.internal", "password": "pw", "username": "sa" }),
            15_000.0,
        );
        assert_eq!(
            config.sanitize(&DbError::new(
                "Login failed for user 'sa' on db.internal: pw"
            )),
            "Login failed for user 'sa' on ***: ***"
        );
    }

    #[test]
    fn dsns_are_redacted_as_the_ts_probe_redacts_them() {
        for (text, redacted) in [
            ("no scheme here", "no scheme here"),
            ("see mysql://u:p@h/d", "see [redacted-dsn]"),
            ("x=sqlserver://u:p@h;y", "x=[redacted-dsn]"),
            ("a ://b@c", "a ://b@c"),
            ("1://x 2://y@z", "1://x 2://y@z"),
            ("http://example.com/no-user", "http://example.com/no-user"),
            ("\tpostgres://u@h\u{a0}tail", "\t[redacted-dsn]\u{a0}tail"),
            ("postgres://u@h ", "[redacted-dsn] "),
        ] {
            assert_eq!(redact_dsns(text, "[redacted-dsn]"), redacted, "{text}");
        }
    }

    #[test]
    fn password_settings_are_redacted_as_the_ts_probe_redacts_them() {
        for (text, redacted) in [
            ("nothing to see", "nothing to see"),
            ("Password=abc;Server=x", "Password=***;Server=x"),
            ("PWD : 'a b';x", "PWD=***;x"),
            ("pwd={a;b}};c", "pwd=***};c"),
            ("password=\"quoted; value\" tail", "password=*** tail"),
            ("password=\"unclosed", "password=***"),
            ("password={unclosed", "password=***"),
            ("password", "password"),
            ("password is secret", "password is secret"),
            ("password=;next", "password=;next"),
            ("password= \nx", "password=***"),
            ("password= \n", "password=***\n"),
            ("pwd={a;pwd={b", "pwd=***;pwd=***"),
            ("passwords: a\npwd=b", "passwords: a\npwd=***"),
            ("pwd={a} pwd={b}", "pwd=*** pwd=***"),
        ] {
            assert_eq!(redact_password_settings(text), redacted, "{text}");
        }
    }

    #[test]
    fn a_timeout_is_told_by_what_the_error_is_and_not_by_the_names_in_it() {
        use std::io::{Error, ErrorKind};
        let coded = |code: &str, message: &str| DbError::coded(message, code);
        let numbered = |number, message: &str| DbError {
            number: Some(number),
            ..DbError::new(message)
        };
        for error in [
            DbError::timed_out("Connection terminated due to connection timeout"),
            DbError::timed_out("SQL query timed out."),
            socket_error(&Error::from(ErrorKind::TimedOut), "10.0.0.1", 5432),
            coded("57014", "canceling statement due to statement timeout"),
            coded(
                "57014",
                "storniere Anfrage wegen Zeitüberschreitung der Anfrage",
            ),
            coded("55P03", "canceling statement due to lock timeout"),
            coded("40001", "canceling statement due to conflict with recovery"),
            coded("25P04", "terminating connection due to transaction timeout"),
            numbered(
                3024,
                "Query execution was interrupted, maximum statement execution time exceeded",
            ),
            numbered(
                1205,
                "Lock wait timeout exceeded; try restarting transaction",
            ),
            coded("ETIMEOUT", "Timeout: Request failed to complete in 15000ms"),
        ] {
            assert!(error.is_timeout(), "{error:?}");
        }
        let refused = Error::from(ErrorKind::ConnectionRefused);
        for error in [
            coded("42P01", "relation \"timeouts\" does not exist"),
            numbered(1054, "Unknown column 'timeout' in 'field list'"),
            coded("EREQUEST", "Invalid object name 'timeouts'."),
            socket_error(&refused, "timeout.example.com", 5432),
            DbError::new("getaddrinfo ENOTFOUND timeout.example.com"),
        ] {
            assert!(!error.is_timeout(), "{error:?}");
        }
    }

    #[test]
    fn socket_errors_read_as_node_wrote_them() {
        use std::io::{Error, ErrorKind};
        for (error, message) in [
            (
                Error::from(ErrorKind::ConnectionRefused),
                "connect ECONNREFUSED db:5432",
            ),
            (
                Error::from(ErrorKind::TimedOut),
                "connect ETIMEDOUT db:5432",
            ),
            (Error::from(ErrorKind::ConnectionReset), "read ECONNRESET"),
            (
                Error::from(ErrorKind::UnexpectedEof),
                "Connection terminated unexpectedly",
            ),
            (
                Error::other("failed to lookup address information: Name or service not known"),
                "getaddrinfo ENOTFOUND db",
            ),
            (Error::other("something else"), "something else"),
        ] {
            assert_eq!(socket_error_message(&error, "db", 5432), message);
        }
    }

    #[test]
    fn json_cells_read_as_the_ts_probe_reported_them() {
        // JSON.parse, then coerceCell: objects and arrays become their JSON.stringify
        // text, as Node v26 writes it.
        assert_eq!(
            json_cell(
                br#"{"s": "\u00e9\/\n", "n": -0.0, "e": 1E3, "big": 1e21, "small": 0.0000001}"#
            ),
            Some(json!(
                r#"{"s":"é/\n","n":0,"e":1000,"big":1e+21,"small":1e-7}"#
            ))
        );
        assert_eq!(
            json_cell(br#"{"id": 12345678901234567890, "10": 1.0}"#),
            Some(json!(r#"{"10":1,"id":12345678901234567890}"#))
        );
        assert_eq!(json_cell(b"[ ]"), Some(json!("[]")));
        assert_eq!(json_cell(b"42"), Some(json!(42)));
        assert_eq!(json_cell(br#""text""#), Some(json!("text")));
        assert_eq!(json_cell(b"null"), Some(Value::Null));
        assert_eq!(json_cell(b"{"), None);
        assert_eq!(json_cell(&[0xff]), None);
    }

    #[test]
    fn numbers_read_as_javascript_held_them() {
        assert_eq!(js_number_value(5.0), json!(5));
        assert_eq!(js_number_value(-0.5), json!(-0.5));
        assert_eq!(js_number_value(1e300), json!(1e300));
        assert_eq!(js_number_value(f64::NAN), Value::Null);
        assert_eq!(js_number_value(f64::INFINITY), Value::Null);
    }
}
