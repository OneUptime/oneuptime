//! Async ClickHouse HTTP client supporting parameterized `Statement` execution,
//! `SETTINGS` injection, timeout detection (`ClickHouseError::Timeout`),
//! gzip-compressed `JSONEachRow` batch inserts, WAL flushing, lightweight/mutation
//! row deletion, schema verification, and idempotent data migrations.

use crate::settings::QuerySettings;
use crate::statement::Statement;
use crate::wal::LocalDiskWal;
use flate2::write::GzEncoder;
use flate2::Compression;
use parking_lot::Mutex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;

/// Errors returned by ClickHouse client, query compiler, or local-disk WAL operations.
#[derive(Debug, Error)]
pub enum ClickHouseError {
    /// Local-disk WAL exceeded its configured byte ceiling; callers must return 429 or 503.
    #[error("WAL backpressure (HTTP {status_code}): disk usage {used_bytes} + {incoming_bytes} exceeds limit {max_bytes}")]
    Backpressure {
        /// Suggested HTTP status (`429` or `503`).
        status_code: u16,
        /// Current buffered bytes on disk.
        used_bytes: u64,
        /// Incoming record frame bytes.
        incoming_bytes: u64,
        /// Configured ceiling in bytes.
        max_bytes: u64,
    },
    /// Disk I/O failure inside the WAL.
    #[error("WAL I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// ClickHouse HTTP transport or server error.
    #[error("ClickHouse HTTP error: {0}")]
    Http(String),
    /// Invalid JSON or schema verification mismatch.
    #[error("ClickHouse protocol error: {0}")]
    Protocol(String),
    /// ClickHouse query execution timeout (`TIMEOUT_EXCEEDED`, HTTP 504).
    #[error("ClickHouse query timeout: {0}")]
    Timeout(String),
    /// Invalid query filter, operator, column, or parameter (HTTP 400).
    #[error("ClickHouse bad query: {0}")]
    BadQuery(String),
    /// The ClickHouse schema cannot be brought to this release's.
    #[error("ClickHouse schema: {0}")]
    Schema(String),
}

impl ClickHouseError {
    /// Returns `true` when this error represents a ClickHouse execution timeout.
    pub const fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout(_))
    }
}

impl From<reqwest::Error> for ClickHouseError {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            Self::Timeout(err.to_string())
        } else {
            Self::Http(err.to_string())
        }
    }
}

/// Configuration for ClickHouse read/ingest/migration HTTP pools.
#[derive(Clone)]
pub struct ClickHouseConfig {
    /// Base HTTP URL (e.g. `http://127.0.0.1:8123`).
    pub url: String,
    /// Target database name (default `"oneuptime"`).
    pub database: String,
    /// Optional username (default `"default"`).
    pub username: String,
    /// Optional password.
    pub password: String,
    /// Per-request timeout.
    pub request_timeout: Duration,
    /// PEM of the CA the server's certificate is checked against, the only
    /// one trusted, as with the Node release (`CLICKHOUSE_TLS_CA`); without
    /// it, the public CAs.
    pub tls_ca_pem: Option<String>,
    /// PEM of the certificate and the key presented to the server, with the
    /// CA only, as the Node release presents them (`CLICKHOUSE_TLS_CERT`,
    /// `CLICKHOUSE_TLS_KEY`).
    pub tls_client_pem: Option<(String, String)>,
}

impl std::fmt::Debug for ClickHouseConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseConfig")
            .field("url", &self.url)
            .field("database", &self.database)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("request_timeout", &self.request_timeout)
            .field("tls_ca_pem", &self.tls_ca_pem.is_some())
            .field("tls_client_pem", &self.tls_client_pem.is_some())
            .finish()
    }
}

impl ClickHouseConfig {
    /// Creates a `ClickHouseConfig` with default `oneuptime` database and 58s timeout.
    ///
    /// If `url` embeds HTTP basic userinfo (`http://user:pass@host:8123`), extracts
    /// `username` and `password` and strips userinfo from `url` so `reqwest` never
    /// sends an `Authorization: Basic` header alongside `X-ClickHouse-User` /
    /// `X-ClickHouse-Key` (which ClickHouse 26+ rejects with HTTP 403 code 516).
    pub fn new(url: impl Into<String>) -> Self {
        let raw = url.into();
        let mut clean_url = raw.trim().trim_end_matches('/').to_string();
        let mut username = "default".to_string();
        let mut password = String::new();
        if let Ok(mut parsed) = reqwest::Url::parse(&clean_url) {
            let has_user = !parsed.username().is_empty();
            let has_pass = parsed.password().is_some();
            if has_user || has_pass {
                if has_user {
                    username = percent_decode_userinfo(parsed.username());
                }
                if let Some(pass) = parsed.password() {
                    password = percent_decode_userinfo(pass);
                }
                let _ = parsed.set_username("");
                let _ = parsed.set_password(None);
                clean_url = parsed.to_string().trim_end_matches('/').to_string();
            }
        }
        Self {
            url: clean_url,
            database: "oneuptime".to_string(),
            username,
            password,
            request_timeout: Duration::from_secs(58),
            tls_ca_pem: None,
            tls_client_pem: None,
        }
    }
}

fn percent_decode_userinfo(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(decoded) = u8::from_str_radix(hex_str, 16) {
                    out.push(decoded);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

/// Result of verifying a ClickHouse table's columns against expected Schema-IR columns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableCompatibilityReport {
    /// Verified table name.
    pub table_name: String,
    /// Expected columns missing from ClickHouse `system.columns`.
    pub missing_columns: Vec<String>,
    /// Whether all expected columns exist.
    pub compatible: bool,
}

/// How a row deletion was executed: lightweight `DELETE` or `ALTER TABLE ... DELETE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowDeletionKind {
    /// Lightweight `DELETE FROM <local>` setting `_row_exists` mask.
    Lightweight,
    /// Part-rewriting `ALTER TABLE <local> DELETE WHERE ...` fallback.
    Mutation,
}

/// The paired lightweight and mutation statements generated for deleting rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowDeletionStatements {
    /// Qualified local storage table (`<db>.<tableLocal>`).
    pub table: String,
    /// Lightweight `DELETE FROM ... WHERE ...`.
    pub lightweight: Statement,
    /// Fallback `ALTER TABLE ... DELETE WHERE ...`.
    pub mutation: Statement,
}

/// Duration to remember a table's refusal of lightweight DELETE (1 hour).
const LIGHTWEIGHT_REFUSAL_MEMORY: Duration = Duration::from_secs(60 * 60);

fn protocol_err<E: std::fmt::Display>(err: E) -> ClickHouseError {
    ClickHouseError::Protocol(err.to_string())
}

/// The type each `{name:Type}` placeholder in `sql` declares.
fn placeholder_types(sql: &str) -> BTreeMap<&str, &str> {
    sql.split('{')
        .skip(1)
        .filter_map(|piece| piece.split_once('}'))
        .filter_map(|(inside, _)| inside.split_once(':'))
        .collect()
}

/// The text a parameter of type `ch_type` is sent as. ClickHouse reads a
/// scalar parameter (`String`, `JSON`, a number or a date) as escaped text,
/// so a backslash, tab, line feed, carriage return or quote in it is escaped
/// as `@clickhouse/client`'s `formatQueryParams` escapes a string in Node;
/// unescaped, `C:\temp` would read as `C:<tab>emp` and a line feed would be
/// refused. An array is a literal whose strings are already quoted
/// (`to_array_text`), and an identifier is read as it is.
fn wire_param_value(value: &str, ch_type: Option<&str>) -> String {
    if ch_type.is_some_and(|ty| ty == "Identifier" || ty.starts_with("Array(")) {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            other => out.push(other),
        }
    }
    out
}

/// The codes and the names of the errors ClickHouse stops a query with at
/// its time limit: TIMEOUT_EXCEEDED (159) once `max_execution_time` has
/// passed, and TOO_SLOW (160) when it estimates up front that the query would
/// not finish in time (`ClickhouseReadResult.ts` in Node).
const TIME_LIMIT_ERROR_CODES: [&str; 2] = ["159", "160"];
const TIME_LIMIT_ERROR_TYPES: [&str; 2] = ["TIMEOUT_EXCEEDED", "TOO_SLOW"];

/// Whether ClickHouse's answer `body` is a stop at the query's time limit,
/// read as Node reads one (`ClickhouseReadResult.isTimeLimitError`): by the
/// code or the type of its error, as `@clickhouse/client` parses them
/// (`clickhouse_error_code_and_type`). Words elsewhere in the answer say
/// nothing, since ClickHouse quotes the query in its errors, its SETTINGS
/// `max_execution_time` included. Nor does the status, which Node's client
/// does not read: ClickHouse answers a stop with 408 and code 159, and a
/// proxy's 504 is no answer of ClickHouse's.
pub fn is_clickhouse_timeout_response(_status_code: u16, body: &str) -> bool {
    clickhouse_error_code_and_type(body).is_some_and(|(code, kind)| {
        TIME_LIMIT_ERROR_CODES.contains(&code) || TIME_LIMIT_ERROR_TYPES.contains(&kind)
    })
}

/// The code and the type of the error in ClickHouse's answer `body`, as
/// `@clickhouse/client` 1.10 reads them (`parseError`), with
/// `/(Code|Error): (?<code>\d+).*Exception: (?<message>.+)\((?<type>(?=.+[A-Z]{3})[A-Z0-9_]+?)\)/s`:
/// the digits after the first `Code: ` or `Error: ` that has any, and the
/// last `(TYPE)` of capitals, digits and underscores with three capitals
/// somewhere after its first character, provided an `Exception: ` and some
/// message come between the two. `None` for an answer of any other shape.
fn clickhouse_error_code_and_type(body: &str) -> Option<(&str, &str)> {
    let (_, digits_at, code_end) = ["Code: ", "Error: "]
        .into_iter()
        .flat_map(|word| {
            body.match_indices(word)
                .map(move |(at, _)| (at, at + word.len()))
        })
        .filter_map(|(at, digits_at)| {
            let digits = body[digits_at..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
            (digits > 0).then_some((at, digits_at, digits_at + digits))
        })
        .min()?;
    let last_capitals = body
        .as_bytes()
        .windows(3)
        .rposition(|three| three.iter().all(u8::is_ascii_uppercase));
    let (open, kind) = body.match_indices('(').rev().find_map(|(open, _)| {
        let start = open + 1;
        let len = body[start..]
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
            .count();
        let closed = body[start + len..].starts_with(')');
        let capitals_after = last_capitals.is_some_and(|at| at > start);
        (len > 0 && closed && capitals_after).then(|| (open, &body[start..start + len]))
    })?;
    let between = body.get(code_end..open)?;
    between
        .match_indices("Exception: ")
        .any(|(at, word)| at + word.len() < between.len())
        .then_some((&body[digits_at..code_end], kind))
}

/// Detects whether a ClickHouse error indicates lightweight DELETE refusal.
pub fn is_lightweight_delete_refusal(message: &str) -> bool {
    message.contains("DELETE query is not allowed")
        || message.contains("DELETE query is not supported")
        || message.contains("(NOT_IMPLEMENTED)")
        || message.contains("(SUPPORT_IS_DISABLED)")
        || message.contains("(UNKNOWN_SETTING)")
}

/// Async ClickHouse HTTP client supporting parameterized `Statement` execution,
/// gzip-compressed batch inserts, `JSONEachRow` queries, lightweight row deletion
/// with mutation fallback, schema verification, and idempotent data migrations.
#[derive(Clone)]
pub struct ClickHouseClient {
    config: ClickHouseConfig,
    http: Client,
    lightweight_delete_refused_until: Arc<Mutex<BTreeMap<String, Instant>>>,
}

impl std::fmt::Debug for ClickHouseClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseClient")
            .field("url", &self.config.url)
            .field("database", &self.config.database)
            .finish()
    }
}

impl ClickHouseClient {
    /// Creates a new `ClickHouseClient`.
    pub fn new(config: ClickHouseConfig) -> Result<Self, ClickHouseError> {
        let http =
            crate::tls::with_tls(Client::builder().timeout(config.request_timeout), &config)?
                .build()?;
        Ok(Self {
            config,
            http,
            lightweight_delete_refused_until: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Returns the configured target database name.
    pub fn database(&self) -> &str {
        &self.config.database
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let req = req.header("X-ClickHouse-User", &self.config.username);
        if self.config.password.is_empty() {
            req
        } else {
            req.header("X-ClickHouse-Key", &self.config.password)
        }
    }

    /// Health ping (`GET /ping`).
    pub async fn ping(&self) -> Result<(), ClickHouseError> {
        let resp = self
            .http
            .get(format!("{}/ping", self.config.url))
            .send()
            .await?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(ClickHouseError::Http(format!(
                "ping failed with status {}",
                resp.status()
            )))
        }
    }

    /// Executes a raw DDL/DML statement against ClickHouse.
    pub async fn execute(&self, sql: &str) -> Result<String, ClickHouseError> {
        self.post(
            format!("{}/?database={}", self.config.url, self.config.database),
            sql,
        )
        .await
    }

    /// Executes a statement outside the configured database: one that names
    /// its database itself, or creates it.
    pub async fn execute_on_server(&self, sql: &str) -> Result<String, ClickHouseError> {
        self.post(format!("{}/", self.config.url), sql).await
    }

    async fn post(&self, url: String, sql: &str) -> Result<String, ClickHouseError> {
        let resp = self
            .apply_auth(self.http.post(url))
            .body(sql.to_string())
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        if status.is_success() {
            Ok(text)
        } else if is_clickhouse_timeout_response(status.as_u16(), &text) {
            Err(ClickHouseError::Timeout(format!("HTTP {status}: {text}")))
        } else {
            Err(ClickHouseError::Http(format!("HTTP {status}: {text}")))
        }
    }

    /// Executes a parameterized `Statement` with `param_pN=...` query bindings
    /// and a `SETTINGS` clause.
    pub async fn execute_statement(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
    ) -> Result<String, ClickHouseError> {
        self.execute_statement_with_format(statement, settings, None, &[])
            .await
    }

    /// Executes a parameterized `Statement` with `FORMAT JSONEachRow` and
    /// deserializes every returned NDJSON row into `T`.
    pub async fn query_statement_rows<T: for<'de> Deserialize<'de>>(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
    ) -> Result<Vec<T>, ClickHouseError> {
        let text = self
            .execute_statement_with_format(statement, settings, Some("JSONEachRow"), &[])
            .await?;
        let mut rows = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let item: T = serde_json::from_str(line).map_err(protocol_err)?;
            rows.push(item);
        }
        Ok(rows)
    }

    /// Executes a parameterized `Statement` with `FORMAT JSONEachRow` and
    /// returns raw `serde_json::Value` rows.
    pub async fn query_statement_json_values(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
    ) -> Result<Vec<Value>, ClickHouseError> {
        self.query_statement_rows::<Value>(statement, settings)
            .await
    }

    /// Executes a row deletion trying lightweight `DELETE FROM ...Local` first
    /// (with `lightweight_deletes_sync=0`) and falling back to `ALTER TABLE ... DELETE`.
    pub async fn execute_row_deletion(
        &self,
        statements: &RowDeletionStatements,
        settings: &QuerySettings,
    ) -> Result<RowDeletionKind, ClickHouseError> {
        let skip_lightweight = {
            let guard = self.lightweight_delete_refused_until.lock();
            guard
                .get(&statements.table)
                .is_some_and(|&until| Instant::now() < until)
        };

        if !skip_lightweight {
            match self
                .execute_statement_with_format(
                    &statements.lightweight,
                    settings,
                    None,
                    &[("lightweight_deletes_sync", "0")],
                )
                .await
            {
                Ok(_) => {
                    self.lightweight_delete_refused_until
                        .lock()
                        .remove(&statements.table);
                    return Ok(RowDeletionKind::Lightweight);
                }
                Err(err) => {
                    if is_lightweight_delete_refusal(&err.to_string()) {
                        self.lightweight_delete_refused_until.lock().insert(
                            statements.table.clone(),
                            Instant::now() + LIGHTWEIGHT_REFUSAL_MEMORY,
                        );
                    }
                }
            }
        }

        self.execute_statement(&statements.mutation, settings)
            .await?;
        Ok(RowDeletionKind::Mutation)
    }

    async fn execute_statement_with_format(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
        format: Option<&str>,
        extra_http_params: &[(&str, &str)],
    ) -> Result<String, ClickHouseError> {
        let mut sql = statement.sql.clone();
        if !sql.to_ascii_uppercase().contains(" SETTINGS ") {
            sql.push_str(&settings.to_sql_clause());
        }
        if let Some(fmt) = format {
            sql.push_str(" FORMAT ");
            sql.push_str(fmt);
        }

        let mut query_pairs: Vec<(String, String)> =
            Vec::with_capacity(statement.params.len() + extra_http_params.len() + 1);
        query_pairs.push(("database".to_string(), self.config.database.clone()));
        for &(k, v) in extra_http_params {
            query_pairs.push((k.to_string(), v.to_string()));
        }
        let types = placeholder_types(&sql);
        for (k, v) in &statement.params {
            let wire = wire_param_value(v, types.get(k.as_str()).copied());
            query_pairs.push((format!("param_{k}"), wire));
        }

        let resp = self
            .apply_auth(self.http.post(format!("{}/", self.config.url)))
            .query(&query_pairs)
            .body(sql)
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        if status.is_success() {
            Ok(text)
        } else if is_clickhouse_timeout_response(status.as_u16(), &text) {
            Err(ClickHouseError::Timeout(format!("HTTP {status}: {text}")))
        } else {
            Err(ClickHouseError::Http(format!("HTTP {status}: {text}")))
        }
    }

    /// Executes a query with `FORMAT JSONEachRow` and deserializes each returned row.
    pub async fn query_json_rows<T: for<'de> Deserialize<'de>>(
        &self,
        sql: &str,
    ) -> Result<Vec<T>, ClickHouseError> {
        let query = format!("{sql} FORMAT JSONEachRow");
        let text = self.execute(&query).await?;
        let mut rows = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let item: T = serde_json::from_str(line).map_err(protocol_err)?;
            rows.push(item);
        }
        Ok(rows)
    }

    /// Executes a read-only query with `FORMAT JSONEachRow`, enforcing server-side
    /// ClickHouse HTTP parameters `readonly=1` and `max_execution_time=<secs>`.
    pub async fn query_readonly_json_rows<T: for<'de> Deserialize<'de>>(
        &self,
        sql: &str,
        max_execution_time_secs: u64,
    ) -> Result<Vec<T>, ClickHouseError> {
        let clean = sql.trim().trim_end_matches(';').trim();
        let query = format!("{clean} FORMAT JSONEachRow");
        let timeout_str = max_execution_time_secs.to_string();
        let resp = self
            .apply_auth(self.http.post(format!("{}/", self.config.url)))
            .query(&[
                ("database", self.config.database.as_str()),
                ("readonly", "1"),
                ("max_execution_time", timeout_str.as_str()),
            ])
            .body(query)
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return if is_clickhouse_timeout_response(status.as_u16(), &text) {
                Err(ClickHouseError::Timeout(format!("HTTP {status}: {text}")))
            } else {
                Err(ClickHouseError::Http(format!("HTTP {status}: {text}")))
            };
        }
        let mut rows = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let item: T = serde_json::from_str(line).map_err(protocol_err)?;
            rows.push(item);
        }
        Ok(rows)
    }

    /// Inserts gzip-compressed `JSONEachRow` payload bytes into `table`.
    pub async fn insert_json_each_row_bytes(
        &self,
        table: &str,
        ndjson_bytes: &[u8],
    ) -> Result<(), ClickHouseError> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(ndjson_bytes)?;
        let compressed = encoder.finish()?;

        let query = format!("INSERT INTO {table} FORMAT JSONEachRow");
        let resp = self
            .apply_auth(self.http.post(format!("{}/", self.config.url)))
            .query(&[
                ("database", self.config.database.as_str()),
                ("query", query.as_str()),
            ])
            .header("Content-Encoding", "gzip")
            .body(compressed)
            .send()
            .await?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            let body = resp.text().await.unwrap_or_default();
            if is_clickhouse_timeout_response(status.as_u16(), &body) {
                Err(ClickHouseError::Timeout(format!(
                    "insert HTTP {status}: {body}"
                )))
            } else {
                Err(ClickHouseError::Http(format!(
                    "insert HTTP {status}: {body}"
                )))
            }
        }
    }

    /// Flushes all pending WAL segments to ClickHouse and compacts acknowledged segments.
    pub async fn flush_wal(&self, wal: &LocalDiskWal) -> Result<usize, ClickHouseError> {
        let entries = wal.read_all_sync()?;
        if entries.is_empty() {
            return Ok(0);
        }
        let mut max_seg = 0u64;
        let count = entries.len();
        for (seg_id, rec) in entries {
            self.insert_json_each_row_bytes(&rec.table, &rec.payload)
                .await?;
            max_seg = max_seg.max(seg_id);
        }
        wal.compact_through(max_seg)?;
        Ok(count)
    }

    /// Verifies that every column in `expected_columns` exists in ClickHouse `system.columns`.
    pub async fn verify_table_columns(
        &self,
        table: &str,
        expected_columns: &[&str],
    ) -> Result<TableCompatibilityReport, ClickHouseError> {
        #[derive(Deserialize)]
        struct ColRow {
            name: String,
        }
        let sql = format!(
            "SELECT name FROM system.columns WHERE database = '{}' AND table = '{}'",
            self.config.database.replace('\'', ""),
            table.replace('\'', "")
        );
        let rows: Vec<ColRow> = self.query_json_rows(&sql).await?;
        let existing: BTreeSet<String> = rows.into_iter().map(|r| r.name).collect();
        let missing_columns: Vec<String> = expected_columns
            .iter()
            .filter(|&&c| !existing.contains(c))
            .map(|&c| c.to_string())
            .collect();
        let compatible = missing_columns.is_empty();
        Ok(TableCompatibilityReport {
            table_name: table.to_string(),
            missing_columns,
            compatible,
        })
    }

    /// Runs idempotent ClickHouse data migrations tracked in `ou_ch_data_migrations`.
    pub async fn run_data_migrations(
        &self,
        migrations: &[(&str, &str)],
    ) -> Result<Vec<String>, ClickHouseError> {
        self.execute(
            "CREATE TABLE IF NOT EXISTS ou_ch_data_migrations (name String, executed_at DateTime DEFAULT now()) ENGINE = MergeTree ORDER BY name",
        )
        .await?;
        #[derive(Deserialize)]
        struct MigRow {
            name: String,
        }
        let existing: BTreeSet<String> = self
            .query_json_rows::<MigRow>("SELECT name FROM ou_ch_data_migrations")
            .await?
            .into_iter()
            .map(|r| r.name)
            .collect();

        let mut applied = Vec::new();
        for &(name, sql) in migrations {
            if existing.contains(name) {
                continue;
            }
            self.execute(sql).await?;
            let record = serde_json::json!({ "name": name }).to_string();
            self.insert_json_each_row_bytes(
                "ou_ch_data_migrations",
                format!("{record}\n").as_bytes(),
            )
            .await?;
            applied.push(name.to_string());
        }
        Ok(applied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
