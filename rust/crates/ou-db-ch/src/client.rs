//! Async ClickHouse HTTP client supporting parameterized `Statement` execution,
//! `SETTINGS` injection, timeout detection (`ClickHouseError::Timeout`),
//! gzip-compressed `JSONEachRow` batch inserts, WAL flushing, lightweight/mutation
//! row deletion, schema verification, and idempotent data migrations.

mod behind;
mod deserializer;
mod read_settings;
mod shards;
mod tables;
#[cfg(test)]
mod tests;
mod wal_flush;

pub use behind::RowsLeft;
pub use deserializer::*;
pub use read_settings::READ_SETTINGS;
pub use tables::ReleaseTables;
pub use wal_flush::*;

mod on_cluster;
pub(crate) use on_cluster::late_hosts;
use on_cluster::on_cluster_settings;

use crate::insert_partitions::{
    slice_ndjson_by_partition, table_rows_partition, MERGEABLE_MAX_PARTITIONS,
};
use crate::read_refusals::{
    error_at_the_end, exception_of, no_answer, ReadBounds, ReadLimit, EXCEPTION_MARKER,
};
use crate::settings::{
    ClickHouseInsertSettings, InsertCompression, QuerySettings,
    DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK,
};
use crate::statement::{bare_identifier, Statement};
use crate::telemetry_writer::TelemetryWriterClient;
use crate::tls::words;
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_config::{ClickHouseReadEndpoint, ConfigWarning, EnvSource};
use ou_runtime::answer_memory;
use ou_runtime::app_metrics::database::{self as db_metrics, DbPoolRole, DbSystem};
use ou_runtime::app_metrics::telemetry_ingest;
use ou_runtime::job_places::WaitsOutside;
use ou_runtime::own_telemetry::{calls_are_traced, CallSpan, DatabaseCall, DatabaseServer};
use ou_runtime::turns::out_of_the_way;
use ou_wire::ndjson_rows;
use parking_lot::Mutex;
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::io::Write;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// How much one answer may be that is read whole.
const MAX_ANSWER_BYTES: usize = 128 * 1024 * 1024;
/// About how much memory an answer takes for each byte of its text, with the values of its rows.
const MEMORY_PER_BYTE: usize = 4;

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
    /// ClickHouse refused a read for its size.
    #[error("{message}")]
    TooLarge {
        /// The limit it is over.
        limit: ReadLimit,
        /// What to tell whoever asked for the read: how to make it smaller.
        message: String,
    },
    /// ClickHouse did not answer a read: it is stopped, restarting or gone
    /// from the network.
    #[error("ClickHouse did not answer: {0}")]
    Away(String),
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
        // With its causes: on its own it says that the request failed, and not
        // that the connection was refused, or the host name not found.
        let causes = std::iter::successors(std::error::Error::source(&err), |cause| cause.source());
        let said = causes.fold(err.to_string(), |said, cause| {
            format!("{said}: {}", words(cause))
        });
        if err.is_timeout() {
            Self::Timeout(said)
        } else {
            Self::Http(said)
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
    /// The cluster the tables are on (`CLICKHOUSE_CLUSTER_NAME`). A client that knows it asks
    /// ClickHouse for its shards, and inserts straight into the tables that keep the rows while
    /// there is one (`client/shards.rs`); without it, always into the Distributed ones.
    pub cluster: Option<String>,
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
    /// Per-insert ClickHouse HTTP settings (`max_partitions_per_insert_block`,
    /// `async_insert`, `wait_for_async_insert`, etc.).
    pub insert_settings: ClickHouseInsertSettings,
    /// How insert bodies are compressed (`CLICKHOUSE_INSERT_COMPRESSION`,
    /// `CLICKHOUSE_COMPRESSION_REQUEST`).
    pub insert_compression: InsertCompression,
    /// Requests other than inserts that may be open at once, the others
    /// waiting their turn (`CLICKHOUSE_MAX_OPEN_CONNECTIONS`, default 100).
    pub max_open_connections: usize,
    /// Inserts that may be open at once, apart from the other requests so a
    /// burst of telemetry cannot hold up the reads
    /// (`CLICKHOUSE_INGEST_MAX_OPEN_CONNECTIONS`, default
    /// `CLICKHOUSE_MAX_OPEN_CONNECTIONS`).
    pub ingest_max_open_connections: usize,
    /// How long an idle connection is kept to be used again: below
    /// ClickHouse's `keep_alive_timeout` of 10 s, so a request is never sent
    /// on a connection ClickHouse is closing
    /// (`CLICKHOUSE_KEEP_ALIVE_IDLE_SOCKET_TTL_MS`, default 8000).
    pub idle_connection_ttl: Duration,
    /// Ceilings every read of this client carries as HTTP settings, which a
    /// statement's own `SETTINGS` win over (`CLICKHOUSE_READ_MAX_BYTES_TO_READ`,
    /// `CLICKHOUSE_READ_MAX_ROWS_TO_READ`, `CLICKHOUSE_READ_MAX_RESULT_ROWS`;
    /// none by default).
    pub read_ceilings: Vec<(&'static str, u64)>,
    /// Settings every statement [`ClickHouseClient::execute`] and
    /// [`ClickHouseClient::execute_on_server`] send carries as HTTP settings:
    /// the migrations' `distributed_ddl_task_timeout`
    /// (`CLICKHOUSE_DISTRIBUTED_DDL_TASK_TIMEOUT_SECONDS`); none by default.
    pub statement_settings: Vec<(&'static str, String)>,
    /// Where this client's reads go (`CLICKHOUSE_READ_HOST`, #14692), while
    /// inserts, DDL and every other statement go to `url`, as the Node
    /// release's read pool and ingest pool split them; none reads from `url`
    /// too.
    pub read_endpoint: Option<ClickHouseReadEndpoint>,
}

/// Requests other than inserts open at once, by default (Node's 100).
pub const DEFAULT_MAX_OPEN_CONNECTIONS: usize = 100;

/// How long an idle connection is kept, by default.
pub const DEFAULT_IDLE_CONNECTION_TTL: Duration = Duration::from_millis(8_000);

/// The settings a read may carry as ceilings, with the setting of
/// OneUptime's that sets each.
pub(super) const READ_CEILING_SETTINGS: [(&str, &str); 3] = [
    ("max_bytes_to_read", "CLICKHOUSE_READ_MAX_BYTES_TO_READ"),
    ("max_rows_to_read", "CLICKHOUSE_READ_MAX_ROWS_TO_READ"),
    ("max_result_rows", "CLICKHOUSE_READ_MAX_RESULT_ROWS"),
];

impl std::fmt::Debug for ClickHouseConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseConfig")
            .field("url", &self.url)
            .field("database", &self.database)
            .field("cluster", &self.cluster)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("request_timeout", &self.request_timeout)
            .field("tls_ca_pem", &self.tls_ca_pem.is_some())
            .field("tls_client_pem", &self.tls_client_pem.is_some())
            .field("insert_settings", &self.insert_settings)
            .field("insert_compression", &self.insert_compression)
            .field("max_open_connections", &self.max_open_connections)
            .field(
                "ingest_max_open_connections",
                &self.ingest_max_open_connections,
            )
            .field("idle_connection_ttl", &self.idle_connection_ttl)
            .field("read_ceilings", &self.read_ceilings)
            .field("read_endpoint", &self.read_endpoint)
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
            cluster: None,
            username,
            password,
            request_timeout: Duration::from_secs(58),
            tls_ca_pem: None,
            tls_client_pem: None,
            insert_settings: ClickHouseInsertSettings::default(),
            insert_compression: InsertCompression::default(),
            max_open_connections: DEFAULT_MAX_OPEN_CONNECTIONS,
            ingest_max_open_connections: DEFAULT_MAX_OPEN_CONNECTIONS,
            idle_connection_ttl: DEFAULT_IDLE_CONNECTION_TTL,
            read_ceilings: Vec::new(),
            statement_settings: Vec::new(),
            read_endpoint: None,
        }
    }

    /// Reads how this client compresses its inserts, how many requests it
    /// keeps open, how long it keeps an idle connection, and the ceilings
    /// of its reads from `env`, as the Node.js release did (#14400), and
    /// answers the warnings for values it could not use.
    pub fn apply_env(&mut self, env: &EnvSource) -> Vec<ConfigWarning> {
        let mut warnings = Vec::new();
        self.insert_compression = InsertCompression::from_env(env, &mut warnings);
        // A whole number above 0, else `default`.
        let whole = |name: &str, default: u64, warnings: &mut Vec<ConfigWarning>| {
            u64::try_from(env.parse_int(
                name,
                i64::try_from(default).unwrap_or(i64::MAX),
                Some(1),
                None,
                warnings,
            ))
            .unwrap_or(default)
        };
        let max_open = whole(
            "CLICKHOUSE_MAX_OPEN_CONNECTIONS",
            u64::try_from(DEFAULT_MAX_OPEN_CONNECTIONS).unwrap_or(u64::MAX),
            &mut warnings,
        );
        let ingest_max_open = whole(
            "CLICKHOUSE_INGEST_MAX_OPEN_CONNECTIONS",
            max_open,
            &mut warnings,
        );
        self.max_open_connections = usize::try_from(max_open).unwrap_or(usize::MAX);
        self.ingest_max_open_connections = usize::try_from(ingest_max_open).unwrap_or(usize::MAX);
        self.idle_connection_ttl = Duration::from_millis(whole(
            "CLICKHOUSE_KEEP_ALIVE_IDLE_SOCKET_TTL_MS",
            u64::try_from(DEFAULT_IDLE_CONNECTION_TTL.as_millis()).unwrap_or(u64::MAX),
            &mut warnings,
        ));
        self.read_ceilings = READ_CEILING_SETTINGS
            .iter()
            .filter(|(_, name)| env.get_non_empty(name).is_some())
            .filter_map(|&(setting, name)| {
                let read = env.parse_int(name, 0, Some(1), None, &mut warnings);
                u64::try_from(read)
                    .ok()
                    .filter(|value| *value > 0)
                    .map(|value| (setting, value))
            })
            .collect();
        warnings
    }
}

pub(super) fn percent_decode_userinfo(raw: &str) -> String {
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
pub(super) const LIGHTWEIGHT_REFUSAL_MEMORY: Duration = Duration::from_secs(60 * 60);

pub(super) fn protocol_err<E: std::fmt::Display>(err: E) -> ClickHouseError {
    ClickHouseError::Protocol(err.to_string())
}

/// The type each `{name:Type}` placeholder in `sql` declares.
pub(super) fn placeholder_types(sql: &str) -> BTreeMap<&str, &str> {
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
/// Maximum estimated request URL length before sending `query` and `param_*`
/// bindings in a `multipart/form-data` POST body instead of URL query
/// parameters. `http::Uri` (used by `reqwest`) rejects URIs exceeding
/// `u16::MAX - 1` (65,534 bytes), while ClickHouse's `http_max_field_value_size`
/// permits up to 128 KiB per parameter (and `Statement::push_hex_set_param`
/// splits hex parameters at 100 KiB). Switching at 32 KiB keeps every URI safely
/// under `http::Uri`'s ceiling while preserving raw-body wire format for small
/// statements.
pub(super) const MAX_STATEMENT_URL_QUERY_BYTES: usize = 32 * 1024;

pub(super) static MULTIPART_BOUNDARY_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(super) fn encoded_query_component_len(value: &str) -> usize {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'*' | b' ') {
                1
            } else {
                3
            }
        })
        .sum()
}

pub(super) fn estimated_encoded_query_len(pairs: &[(String, String)]) -> usize {
    pairs
        .iter()
        .map(|(k, v)| encoded_query_component_len(k) + 1 + encoded_query_component_len(v) + 1)
        .sum()
}

pub(super) fn build_multipart_statement_body(
    sql: &str,
    param_pairs: &[(String, String)],
) -> (String, String) {
    let seq = MULTIPART_BOUNDARY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut attempt: u64 = 0;
    let boundary = loop {
        let candidate = if attempt == 0 {
            format!("----ouChMultipart{seq:016x}")
        } else {
            format!("----ouChMultipart{seq:016x}_{attempt}")
        };
        let collides = sql.contains(&candidate)
            || param_pairs
                .iter()
                .any(|(k, v)| k.contains(&candidate) || v.contains(&candidate));
        if !collides {
            break candidate;
        }
        attempt = attempt.saturating_add(1);
    };

    let estimated_body_len = sql.len()
        + param_pairs
            .iter()
            .map(|(k, v)| k.len() + v.len() + boundary.len() + 64)
            .sum::<usize>()
        + boundary.len() * 2
        + 96;
    let mut body = String::with_capacity(estimated_body_len);
    body.push_str("--");
    body.push_str(&boundary);
    body.push_str("\r\nContent-Disposition: form-data; name=\"query\"\r\n\r\n");
    body.push_str(sql);
    body.push_str("\r\n");
    for (name, value) in param_pairs {
        body.push_str("--");
        body.push_str(&boundary);
        body.push_str("\r\nContent-Disposition: form-data; name=\"");
        body.push_str(name);
        body.push_str("\"\r\n\r\n");
        body.push_str(value);
        body.push_str("\r\n");
    }
    body.push_str("--");
    body.push_str(&boundary);
    body.push_str("--\r\n");
    (boundary, body)
}

pub(super) fn wire_param_value(value: &str, ch_type: Option<&str>) -> String {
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
pub(super) const TIME_LIMIT_ERROR_CODES: [&str; 2] = ["159", "160"];
pub(super) const TIME_LIMIT_ERROR_TYPES: [&str; 2] = ["TIMEOUT_EXCEEDED", "TOO_SLOW"];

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
pub(crate) fn clickhouse_error_code_and_type(body: &str) -> Option<(&str, &str)> {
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

/// The error of a request that ended in what ClickHouse `said`.
fn failed(said: String) -> ClickHouseError {
    if is_clickhouse_timeout_response(200, &said) {
        ClickHouseError::Timeout(said)
    } else {
        ClickHouseError::Http(said)
    }
}

/// The error of a read that ClickHouse stopped with `said` once its rows had
/// begun: those that came are not the whole answer.
fn broke_off(said: &str) -> ClickHouseError {
    failed(format!("the answer broke off: {said}"))
}

/// What came of an answer's body, and how it ended.
///
/// # Errors
/// When it is larger than one answer may be, or other requests hold the memory for it.
async fn body_of(
    mut response: reqwest::Response,
) -> Result<(String, Result<(), reqwest::Error>), ClickHouseError> {
    let mut body = Vec::new();
    let end = loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                body.extend_from_slice(&chunk);
                hold_answer(body.len())?;
            }
            Ok(None) => break Ok(()),
            Err(error) => break Err(error),
        }
    };
    let text = String::from_utf8(body)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    Ok((text, end))
}

/// Whether an answer may have `bytes`: as many as one may at all, and as there is memory for in
/// the request that reads it.
fn hold_answer(bytes: usize) -> Result<(), ClickHouseError> {
    if bytes > MAX_ANSWER_BYTES {
        return Err(ReadLimit::Answer.refused());
    }
    let with_its_rows = bytes.saturating_mul(MEMORY_PER_BYTE);
    answer_memory::hold(with_its_rows).map_err(|_| ClickHouseError::TooLarge {
        limit: ReadLimit::Answer,
        message: "OneUptime is answering many large requests right now. Try again in a moment, or ask for fewer rows at a time.".to_string(),
    })
}

/// The error of a request that ClickHouse refused.
async fn refusal_in(response: reqwest::Response) -> ClickHouseError {
    let status = response.status();
    match body_of(response).await {
        Ok((said, _)) => failed(format!("HTTP {status}: {said}")),
        Err(refused) => refused,
    }
}

/// The answer to a read: all of it, or an error.
async fn whole_answer(response: reqwest::Response) -> Result<String, ClickHouseError> {
    if !response.status().is_success() {
        return Err(refusal_in(response).await);
    }
    let (answer, end) = body_of(response).await?;
    if let Some(said) = error_at_the_end(&answer) {
        return Err(broke_off(&said));
    }
    end.map_err(no_answer)?;
    Ok(answer)
}

/// What a read within a budget found
/// ([`ClickHouseClient::query_statement_within_budget`]).
#[derive(Debug, Clone, Default)]
pub struct BudgetedRows {
    /// Its rows.
    pub rows: Vec<Value>,
    /// Whether ClickHouse had read all there is when it answered.
    pub is_complete: bool,
}

/// The rows of a `FORMAT JSONEachRow` answer, read as ClickHouse sends
/// them ([`ClickHouseClient::stream_statement_json_rows`]).
#[derive(Debug)]
pub struct JsonRowStream {
    pub(super) response: reqwest::Response,
    pub(super) buffer: Vec<u8>,
    // Where in the buffer the next line begins, and up to where no line ends.
    pub(super) unread: usize,
    pub(super) searched: usize,
    pub(super) is_done: bool,
    // The limits the read runs under, for the error it may end in.
    pub(super) bounds: ReadBounds,
    // The client's turn for a request, held while the answer is read.
    pub(super) _turn: OwnedSemaphorePermit,
}

impl JsonRowStream {
    /// The next row, or `None` once the answer is read to its end. An
    /// exception ClickHouse writes into the answer once its rows have
    /// started, or a line that is no row, is an error: the rows before it
    /// are not the whole answer.
    pub async fn next_row(&mut self) -> Result<Option<Value>, ClickHouseError> {
        // Thousands of rows may be there at once: whoever reads them lets others have their turn.
        tokio::task::coop::consume_budget().await;
        let row = self.read_row().await;
        row.map_err(|error| self.bounds.told(error))
    }

    async fn read_row(&mut self) -> Result<Option<Value>, ClickHouseError> {
        loop {
            let Some(line) = self.next_line() else {
                if self.is_done {
                    return Ok(None);
                }
                self.read_more().await?;
                continue;
            };
            let line = &self.buffer[line];
            if line.trim_ascii() == EXCEPTION_MARKER.as_bytes() {
                // The rest says why no more rows come.
                while !self.is_done && self.read_more().await.is_ok() {}
                let rest = String::from_utf8_lossy(&self.buffer[self.unread..]);
                let said = rest.trim().trim_end_matches(EXCEPTION_MARKER);
                return Err(broke_off(said.trim()));
            }
            if let Some(row) = read_streamed_row(line)? {
                return Ok(Some(row));
            }
        }
    }

    /// Where the next line is in what was read: a whole one, or what is left
    /// at the end of the answer.
    fn next_line(&mut self) -> Option<Range<usize>> {
        let unsearched = &self.buffer[self.searched..];
        let end = match unsearched.iter().position(|byte| *byte == b'\n') {
            Some(length) => self.searched + length,
            None if self.is_done && self.unread < self.buffer.len() => self.buffer.len(),
            None => {
                self.searched = self.buffer.len();
                return None;
            }
        };
        let line = self.unread..end;
        self.unread = self.buffer.len().min(end + 1);
        self.searched = self.unread;
        Some(line)
    }

    /// Waits for more of the answer, or its end.
    async fn read_more(&mut self) -> Result<(), ClickHouseError> {
        self.buffer.drain(..self.unread);
        self.searched = self.searched.saturating_sub(self.unread);
        self.unread = 0;
        match self.response.chunk().await.map_err(no_answer)? {
            Some(chunk) => self.buffer.extend_from_slice(&chunk),
            None => self.is_done = true,
        }
        Ok(())
    }
}

/// One line of a streamed answer: a row, nothing for a blank line, or the
/// exception ClickHouse wrote in its place.
pub(super) fn read_streamed_row(line: &[u8]) -> Result<Option<Value>, ClickHouseError> {
    let text = String::from_utf8_lossy(line);
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let row: Value = serde_json::from_str(text).map_err(|_| broke_off(text))?;
    match exception_of(&row) {
        Some(exception) => Err(broke_off(&exception)),
        None => Ok(Some(row)),
    }
}

/// The SQL of `statement` with its `SETTINGS`: those of `settings`, unless it
/// has its own.
fn statement_with_settings(statement: &Statement, settings: &QuerySettings) -> String {
    let mut sql = statement.sql.clone();
    if !sql.to_ascii_uppercase().contains(" SETTINGS ") {
        sql.push_str(&settings.to_sql_clause());
    }
    sql
}

/// `request`, sent as `username` with `password`, if it has one.
pub(super) fn with_credentials(
    request: reqwest::RequestBuilder,
    username: &str,
    password: &str,
) -> reqwest::RequestBuilder {
    let request = request.header("X-ClickHouse-User", username);
    if password.is_empty() {
        request
    } else {
        request.header("X-ClickHouse-Key", password)
    }
}

/// The statements that only read, by their first word.
pub(super) const READ_KEYWORDS: [&str; 7] = [
    "SELECT", "WITH", "SHOW", "DESCRIBE", "DESC", "EXPLAIN", "EXISTS",
];

/// Whether `sql` only reads, so a read endpoint may serve it: its first word,
/// past comments and opening brackets, is one of a read's. Anything else - an
/// `INSERT` (from a `SELECT` too), DDL, `ALTER ... DELETE`, `SYSTEM` and
/// `OPTIMIZE` - is the primary's.
pub(super) fn is_read_statement(sql: &str) -> bool {
    let mut rest = sql.trim_start();
    loop {
        rest = if let Some(line) = rest.strip_prefix("--") {
            line.split_once('\n').map_or("", |(_, after)| after)
        } else if let Some(block) = rest.strip_prefix("/*") {
            block.split_once("*/").map_or("", |(_, after)| after)
        } else if let Some(inside) = rest.strip_prefix('(') {
            inside
        } else {
            break;
        }
        .trim_start();
    }
    let word: String = rest
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect::<String>()
        .to_ascii_uppercase();
    READ_KEYWORDS.contains(&word.as_str())
}

/// Whether `sql` reads ClickHouse's own tables (`system.*`): the state of
/// the server it is sent to - its disks, parts, merges, mutations, replicas
/// and clusters - which the primary, where the writes go, has to tell.
pub(super) fn reads_server_state(sql: &str) -> bool {
    let lower = sql.to_ascii_lowercase();
    lower.match_indices("system.").any(|(at, _)| {
        lower[..at]
            .chars()
            .next_back()
            .is_none_or(|before| !(before.is_ascii_alphanumeric() || matches!(before, '_' | '.')))
    })
}

/// An insert's body, compressed as `compression` says.
pub(super) fn compress_insert_body(
    ndjson_bytes: &[u8],
    compression: InsertCompression,
) -> Result<Vec<u8>, ClickHouseError> {
    match compression {
        InsertCompression::Gzip => {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(ndjson_bytes)?;
            Ok(encoder.finish()?)
        }
        InsertCompression::Zstd => Ok(ruzstd::encoding::compress_to_vec(
            ndjson_bytes,
            ruzstd::encoding::CompressionLevel::Fastest,
        )),
        InsertCompression::None => Ok(ndjson_bytes.to_vec()),
    }
}

/// Told of rows once ClickHouse has taken them: their table, and the rows as `JSONEachRow`.
pub type ClickHouseInsertObserver = Arc<dyn Fn(&str, &[u8]) + Send + Sync>;

/// Async ClickHouse HTTP client supporting parameterized `Statement` execution,
/// gzip-compressed batch inserts, `JSONEachRow` queries, lightweight row deletion
/// with mutation fallback, schema verification, and idempotent data migrations.
#[derive(Clone)]
pub struct ClickHouseClient {
    pub(super) config: ClickHouseConfig,
    pub(super) http: Client,
    // Pool-less HTTP client used to open a fresh TCP connection on retry after
    // missing-table/missing-database refusals (codes 60/81, HTTP 404) so a
    // load-balanced ClickHouse Service can route the retry to a host with tables.
    pub(super) fresh_http: Client,
    pub(super) fresh_connection_tables: Arc<Mutex<HashSet<String>>>,
    pub(super) lightweight_delete_refused_until: Arc<Mutex<BTreeMap<String, Instant>>>,
    // Turns for requests other than inserts (`max_open_connections`).
    pub(super) request_turns: Arc<Semaphore>,
    // Turns for inserts (`ingest_max_open_connections`).
    pub(super) insert_turns: Arc<Semaphore>,
    // The telemetry writers the write-ahead log is delivered through, if any.
    pub(super) writer: Option<Arc<TelemetryWriterClient>>,
    // Told of all rows this client inserts.
    pub(super) insert_observer: Arc<OnceLock<ClickHouseInsertObserver>>,
    // Told of telemetry somebody sent (used for per-project activation milestones,
    // `TelemetryMilestones.ts`, #14805).
    pub(super) received_observer: Arc<OnceLock<ClickHouseInsertObserver>>,
    // The rows kept to be written behind whoever made them, if this client does so.
    behind: Option<Arc<behind::RowsBehind>>,
    // Whether the tables are this release's: nothing is written to them, or read, until they are.
    tables: ReleaseTables,
    // Whether the tables are on one shard, as ClickHouse last said.
    shards: Arc<shards::Shards>,
}

impl std::fmt::Debug for ClickHouseClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseClient")
            .field("url", &self.config.url)
            .field("database", &self.config.database)
            .finish()
    }
}

/// Extracts a bounded `error.type` label from a `ClickHouseError` matching Node's
/// `describeDatabaseError`: ClickHouse symbolic name like `TIMEOUT_EXCEEDED` or numeric
/// code when ClickHouse answered with one, else the transport/error category.
pub(super) fn describe_clickhouse_error(err: &ClickHouseError) -> String {
    let text = err.to_string();
    if let Some((_code, kind)) = clickhouse_error_code_and_type(&text) {
        return kind.to_string();
    }
    match err {
        ClickHouseError::Timeout(msg) if is_clickhouse_timeout_response(0, msg) => {
            "TIMEOUT_EXCEEDED".to_string()
        }
        ClickHouseError::Timeout(_) => "RequestTimeout".to_string(),
        ClickHouseError::Http(_) | ClickHouseError::Away(_) => "HttpError".to_string(),
        ClickHouseError::TooLarge { .. } => "TooLarge".to_string(),
        ClickHouseError::Backpressure { .. } => "Backpressure".to_string(),
        ClickHouseError::BadQuery(_) => "BadQuery".to_string(),
        ClickHouseError::Protocol(_) => "ProtocolError".to_string(),
        ClickHouseError::Schema(_) => "SchemaError".to_string(),
        ClickHouseError::Io(_) => "IoError".to_string(),
    }
}

pub(super) fn record_ch_op<T>(
    operation: &str,
    duration: Duration,
    result: &Result<T, ClickHouseError>,
) {
    db_metrics::record_operation(
        DbSystem::ClickHouse,
        operation,
        DbPoolRole::Default,
        result.is_ok(),
        duration,
    );
    if let Err(err) = result {
        let err_type = describe_clickhouse_error(err);
        db_metrics::record_error(
            DbSystem::ClickHouse,
            operation,
            DbPoolRole::Default,
            &err_type,
        );
        if let ClickHouseError::Timeout(msg) = err {
            let reason = if is_clickhouse_timeout_response(0, msg) {
                "max_execution_time"
            } else {
                "request_timeout"
            };
            db_metrics::record_timeout(DbSystem::ClickHouse, reason);
        }
    }
}

/// The next of `turns` to be free. A job that has to wait for it gives its place up, as it does
/// while ClickHouse answers.
async fn next_turn(turns: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, ClickHouseError> {
    let turn = match Arc::clone(turns).try_acquire_owned() {
        Ok(turn) => Ok(turn),
        Err(_) => Arc::clone(turns).acquire_owned().outside().await,
    };
    turn.map_err(|_| ClickHouseError::Http("the ClickHouse client was closed".to_string()))
}

/// The rows of a `JSONEachRow` answer.
fn json_values(text: &str) -> Result<Vec<Value>, ClickHouseError> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(deserialize_clickhouse_json_row)
        .collect()
}

impl ClickHouseClient {
    /// Creates a new `ClickHouseClient`.
    pub fn new(config: ClickHouseConfig) -> Result<Self, ClickHouseError> {
        let max_open = config.max_open_connections.max(1);
        let ingest_max_open = config.ingest_max_open_connections.max(1);
        let http = crate::tls::with_tls(
            // One of OneUptime's own services: never asked through the outbound proxy.
            Client::builder()
                .no_proxy()
                .timeout(config.request_timeout)
                .pool_idle_timeout(config.idle_connection_ttl)
                .pool_max_idle_per_host(max_open.saturating_add(ingest_max_open)),
            &config,
        )?
        .build()?;
        let fresh_http = crate::tls::with_tls(
            Client::builder()
                .no_proxy()
                .timeout(config.request_timeout)
                .pool_max_idle_per_host(0),
            &config,
        )?
        .build()?;
        Ok(Self {
            config,
            http,
            fresh_http,
            fresh_connection_tables: Arc::new(Mutex::new(HashSet::new())),
            lightweight_delete_refused_until: Arc::new(Mutex::new(BTreeMap::new())),
            request_turns: Arc::new(Semaphore::new(max_open)),
            insert_turns: Arc::new(Semaphore::new(ingest_max_open)),
            writer: None,
            insert_observer: Arc::new(OnceLock::new()),
            received_observer: Arc::new(OnceLock::new()),
            behind: None,
            tables: ReleaseTables::default(),
            shards: Arc::default(),
        })
    }

    /// Registers the observer told of every `JSONEachRow` insert ClickHouse has taken. Shared
    /// across all clones of this client.
    pub fn set_insert_observer(&self, observer: ClickHouseInsertObserver) -> bool {
        self.insert_observer.set(observer).is_ok()
    }

    pub(super) fn notify_insert_accepted(&self, table: &str, ndjson_bytes: &[u8]) {
        if let Some(observer) = self.insert_observer.get() {
            observer(table, ndjson_bytes);
        }
    }

    /// Registers the observer told of telemetry somebody sent once ClickHouse has taken it: what
    /// a write-ahead log drains ([`Self::flush_wal_with_observer`]) and what
    /// [`Self::insert_received_telemetry`] inserts. It is not told of what OneUptime measures
    /// itself, which any other insert writes. Shared across all clones of this client.
    pub fn set_received_telemetry_observer(&self, observer: ClickHouseInsertObserver) -> bool {
        self.received_observer.set(observer).is_ok()
    }

    pub(super) fn note_received_telemetry(&self, table: &str, ndjson_bytes: &[u8]) {
        if let Some(observer) = self.received_observer.get() {
            observer(table, ndjson_bytes);
        }
    }

    /// This client, delivering what a write-ahead log drains
    /// ([`Self::flush_wal_detailed`]) through the telemetry writers of
    /// `writer` (`TELEMETRY_WRITER_URL`), not into ClickHouse itself. Every
    /// other insert, and every read, is its own as before.
    pub fn delivering_through(mut self, writer: TelemetryWriterClient) -> Self {
        self.writer = Some(Arc::new(writer));
        self
    }

    /// A client of the same server that waits `timeout` for each answer: a
    /// distributed DDL (`RENAME`, `DROP ... ON CLUSTER`) outlasts a query.
    pub fn with_request_timeout(&self, timeout: Duration) -> Result<Self, ClickHouseError> {
        let client = Self::new(ClickHouseConfig {
            request_timeout: timeout,
            ..self.config.clone()
        })?;
        Ok(client.needing(self.tables.clone()))
    }

    /// This client's turn to send `sql`, which is no insert, waiting while
    /// `max_open_connections` are open.
    pub(super) async fn request_turn(
        &self,
        sql: &str,
    ) -> Result<OwnedSemaphorePermit, ClickHouseError> {
        self.may_run(sql)?;
        next_turn(&self.request_turns).await
    }

    /// This client's turn for an insert, waiting while
    /// `ingest_max_open_connections` are open.
    pub(super) async fn insert_turn(&self) -> Result<OwnedSemaphorePermit, ClickHouseError> {
        self.may_insert()?;
        next_turn(&self.insert_turns).await
    }

    /// The ceilings a read carries as HTTP settings.
    pub(super) fn read_ceiling_params(&self) -> Vec<(&'static str, String)> {
        self.config
            .read_ceilings
            .iter()
            .map(|&(setting, value)| (setting, value.to_string()))
            .collect()
    }

    /// Returns the configured target database name.
    pub fn database(&self) -> &str {
        &self.config.database
    }

    /// The insert settings this client sends with every insert, for a caller that asks for
    /// some of them differently.
    pub fn insert_settings(&self) -> &ClickHouseInsertSettings {
        &self.config.insert_settings
    }

    /// Whether this client's reads go to a read endpoint
    /// (`CLICKHOUSE_READ_HOST`).
    #[cfg(any(test, feature = "testing"))]
    pub fn reads_elsewhere(&self) -> bool {
        self.config.read_endpoint.is_some()
    }

    /// This client, reading from the primary too, whatever
    /// `CLICKHOUSE_READ_HOST` says: for what acts on what it reads (an
    /// erasure checked after its deletes, retention, data pruning, schema
    /// migrations) and for the primary's own state, such as its disks and
    /// parts, as the Node release read those over its primary connections.
    pub fn reading_from_primary(&self) -> Self {
        let mut client = self.clone();
        client.config.read_endpoint = None;
        client
    }

    pub(super) fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        with_credentials(req, &self.config.username, &self.config.password)
    }

    /// The read endpoint (`CLICKHOUSE_READ_HOST`), when there is one and it serves `sql`, which
    /// then only reads, and reads no `system` table.
    fn read_endpoint_for(&self, sql: &str) -> Option<&ClickHouseReadEndpoint> {
        let read = self.config.read_endpoint.as_ref()?;
        (is_read_statement(sql) && !reads_server_state(sql)).then_some(read)
    }

    /// The request that sends the statement `sql`, as its user: to the read
    /// endpoint when that serves it, which is then asked to read its own copy
    /// where it has one (`prefer_localhost_replica`, as Node asked), else to
    /// the primary. Whatever only reads goes with [`READ_SETTINGS`].
    pub(super) fn statement_post(&self, path: &str, sql: &str) -> reqwest::RequestBuilder {
        let (request, server) = match self.read_endpoint_for(sql) {
            Some(read) => {
                let request = with_credentials(
                    self.http.post(format!("{}{path}", read.url)),
                    &read.username,
                    &read.password,
                );
                let own_copy = request.query(&[("prefer_localhost_replica", "1")]);
                (own_copy, &read.url)
            }
            None => {
                let request = self.http.post(format!("{}{path}", self.config.url));
                (self.apply_auth(request), &self.config.url)
            }
        };
        if is_read_statement(sql) {
            request.query(&read_settings::of_server(server))
        } else {
            request
        }
    }

    /// Health ping (`GET /ping`): of the primary, and of the read endpoint
    /// when there is one, as nothing can be read while it is down.
    pub async fn ping(&self) -> Result<(), ClickHouseError> {
        self.ping_at(&self.config.url).await?;
        let Some(read) = &self.config.read_endpoint else {
            return Ok(());
        };
        self.ping_at(&read.url).await.map_err(|error| {
            let reads = format!("the read endpoint (CLICKHOUSE_READ_HOST): {error}");
            if error.is_timeout() {
                ClickHouseError::Timeout(reads)
            } else {
                ClickHouseError::Http(reads)
            }
        })
    }

    /// Counts `sql`, a request of an `operation` that was asked at `asked_at` and ended as `result`
    /// says, and says it in the trace that is open here.
    fn measured<T>(
        &self,
        operation: &str,
        sql: &str,
        asked_at: Instant,
        result: &Result<T, ClickHouseError>,
    ) {
        let took = asked_at.elapsed();
        record_ch_op(operation, took, result);
        if !calls_are_traced() {
            return;
        }
        let url = reqwest::Url::parse(&self.config.url).ok();
        let server = DatabaseServer {
            address: url
                .as_ref()
                .and_then(|url| url.host_str())
                .unwrap_or_default()
                .to_string(),
            port: url
                .and_then(|url| url.port_or_known_default())
                .unwrap_or_default(),
            namespace: self.config.database.clone(),
        };
        let mut span = CallSpan::of_database(
            &DatabaseCall {
                system: DbSystem::ClickHouse,
                server: &server,
                pool: None,
                operation,
                statement: Some(sql),
            },
            took,
        );
        let Err(error) = result else {
            return span.answered();
        };
        let message = error.to_string();
        if let Some((code, _)) = clickhouse_error_code_and_type(&message) {
            span.say("db.response.status_code", code.to_string().as_str());
        }
        span.failed(&describe_clickhouse_error(error), &message);
    }

    pub(super) async fn ping_at(&self, url: &str) -> Result<(), ClickHouseError> {
        let started = Instant::now();
        let result = async {
            let resp = self
                .http
                .get(format!("{url}/ping"))
                .send()
                .outside()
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
        .await;
        self.measured("PING", "PING", started, &result);
        result
    }

    /// Executes a raw DDL/DML statement against ClickHouse. For one that is `ON CLUSTER` the answer
    /// has a line for each host; one that is late, busy or away does it later, and is no error.
    pub async fn execute(&self, sql: &str) -> Result<String, ClickHouseError> {
        self.post(&format!("/?database={}", self.config.database), sql)
            .await
    }

    /// Executes a raw DDL/DML statement against ClickHouse with extra HTTP query
    /// settings (such as `materialize_ttl_after_modify=0`, `alter_sync=0`, or
    /// `mutations_sync=0`).
    pub async fn execute_with_settings(
        &self,
        sql: &str,
        settings: &[(&str, &str)],
    ) -> Result<String, ClickHouseError> {
        self.post_with_settings(
            &format!("/?database={}", self.config.database),
            sql,
            settings,
        )
        .await
    }

    /// Executes a statement outside the configured database: one that names
    /// its database itself, or creates it.
    pub async fn execute_on_server(&self, sql: &str) -> Result<String, ClickHouseError> {
        self.post("/", sql).await
    }

    /// Executes a statement outside the configured database with extra HTTP
    /// query settings.
    pub async fn execute_on_server_with_settings(
        &self,
        sql: &str,
        settings: &[(&str, &str)],
    ) -> Result<String, ClickHouseError> {
        self.post_with_settings("/", sql, settings).await
    }

    pub(super) async fn post(&self, path: &str, sql: &str) -> Result<String, ClickHouseError> {
        self.post_with_settings(path, sql, &[]).await
    }

    pub(super) async fn post_with_settings(
        &self,
        path: &str,
        sql: &str,
        extra_settings: &[(&str, &str)],
    ) -> Result<String, ClickHouseError> {
        let configured = &self.config.statement_settings;
        let named = extra_settings.iter().map(|(name, _)| *name);
        let named = named.chain(configured.iter().map(|(name, _)| *name));
        let on_cluster = on_cluster_settings(sql, self.config.request_timeout, named);
        let op = db_metrics::summarize_sql_operation(sql);
        let started = Instant::now();
        let result = async {
            let _turn = self.request_turn(sql).await?;
            let request = || {
                self.statement_post(path, sql)
                    .query(&self.config.statement_settings)
                    .query(&on_cluster)
                    .query(extra_settings)
                    .body(sql.to_string())
            };
            let resp = self.send(sql, request).await?;
            let status = resp.status();
            let (text, end) = body_of(resp).outside().await?;
            end?;
            if status.is_success() {
                Ok(text)
            } else if is_clickhouse_timeout_response(status.as_u16(), &text) {
                Err(ClickHouseError::Timeout(format!("HTTP {status}: {text}")))
            } else {
                Err(ClickHouseError::Http(format!("HTTP {status}: {text}")))
            }
        }
        .await;
        self.measured(op, sql, started, &result);
        result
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
            let item: T = deserialize_clickhouse_json_row(line)?;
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

    /// [`Self::query_statement_json_values`] for a read that stops at its
    /// limits instead of failing there ([`QuerySettings::suggestion`]), with
    /// whether it stopped. Its rows must be sorted or grouped: of any others
    /// the first are answered before that is known.
    pub async fn query_statement_within_budget(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
    ) -> Result<BudgetedRows, ClickHouseError> {
        let mut answer = self.stream_statement_json_rows(statement, settings).await?;
        let is_complete = !answer.bounds.stopped(answer.response.headers());
        let mut rows = Vec::new();
        while let Some(row) = answer.next_row().outside().await? {
            rows.push(row);
        }
        Ok(BudgetedRows { rows, is_complete })
    }

    /// [`Self::query_statement_json_values`] for a statement a job runs for a
    /// project: ClickHouse holds it to reading (`readonly=2`, under which the
    /// statement's own `SETTINGS` still apply).
    pub async fn query_readonly_statement_json_values(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
    ) -> Result<Vec<Value>, ClickHouseError> {
        let text = self
            .execute_statement_with_format(
                statement,
                settings,
                Some("JSONEachRow"),
                &[("readonly", "2")],
            )
            .await?;
        json_values(&text)
    }

    /// [`Self::query_statement_json_values`] for a question a job asks again and again, under the
    /// name `query_id`: while ClickHouse still works on the last one of that name it does not
    /// start another, and the answer is `None`. ClickHouse lets go of a name a moment after it
    /// has answered, so different questions need different names.
    pub async fn query_statement_json_values_unless_running(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
        query_id: &str,
    ) -> Result<Option<Vec<Value>>, ClickHouseError> {
        let answer = self
            .execute_statement_with_format(
                statement,
                settings,
                Some("JSONEachRow"),
                &[("query_id", query_id)],
            )
            .await;
        match answer {
            Ok(text) => json_values(&text).map(Some),
            Err(ClickHouseError::Http(said))
                if said.contains("QUERY_WITH_SAME_ID_IS_ALREADY_RUNNING") =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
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
                    } else {
                        tracing::warn!(
                            table = %statements.table,
                            error = %err,
                            "The quick deletion of rows failed. They are deleted the slower way, which writes the files that hold them anew."
                        );
                    }
                }
            }
        }

        self.execute_statement(&statements.mutation, settings)
            .await?;
        Ok(RowDeletionKind::Mutation)
    }

    /// Runs a parameterized `Statement` with `FORMAT JSONEachRow` and hands
    /// its rows back as ClickHouse sends them ([`JsonRowStream`]), so an
    /// answer too large to hold is never held whole. A query ClickHouse
    /// refuses outright is refused here; one that fails once its rows have
    /// started is the stream's error.
    pub async fn stream_statement_json_rows(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
    ) -> Result<JsonRowStream, ClickHouseError> {
        let request = || self.statement_request(statement, settings, Some("JSONEachRow"), &[]);
        let bounds = self.read_bounds(statement, settings);
        self.rows_as_sent(&statement.sql, request, bounds).await
    }

    /// The rows that the request which `make` makes, and which asks `sql` within `bounds`, is
    /// answered with.
    async fn rows_as_sent(
        &self,
        sql: &str,
        make: impl Fn() -> reqwest::RequestBuilder,
        bounds: ReadBounds,
    ) -> Result<JsonRowStream, ClickHouseError> {
        let op = db_metrics::summarize_sql_operation(sql);
        let started = Instant::now();
        let result = async {
            let turn = self.request_turn(sql).await?;
            let response = self.send(sql, make).await.map_err(no_answer)?;
            if !response.status().is_success() {
                return Err(refusal_in(response).outside().await);
            }
            Ok(JsonRowStream {
                response,
                buffer: Vec::new(),
                unread: 0,
                searched: 0,
                is_done: false,
                bounds,
                _turn: turn,
            })
        }
        .await;
        self.measured(op, sql, started, &result);
        result.map_err(|error| bounds.told(error))
    }

    /// The limits `statement` runs under.
    fn read_bounds(&self, statement: &Statement, settings: &QuerySettings) -> ReadBounds {
        ReadBounds::of(
            &statement_with_settings(statement, settings),
            &self.config.read_ceilings,
        )
    }

    /// The request that runs `statement`: its SQL with `settings` and
    /// `format`, its values as `param_pN` bindings. When the URL query string
    /// would exceed [`MAX_STATEMENT_URL_QUERY_BYTES`], sends `query` and
    /// `param_*` bindings in a `multipart/form-data` POST body instead so
    /// large bound sets (e.g., enumerated `/24` address lists or 100 KiB hex
    /// parameter chunks) never hit `http::Uri`'s 65,534-byte ceiling.
    pub(super) fn statement_request(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
        format: Option<&str>,
        extra_http_params: &[(&str, &str)],
    ) -> reqwest::RequestBuilder {
        let mut sql = statement_with_settings(statement, settings);
        if let Some(fmt) = format {
            sql.push_str(" FORMAT ");
            sql.push_str(fmt);
        }

        let mut control_pairs: Vec<(String, String)> =
            Vec::with_capacity(extra_http_params.len() + 4);
        control_pairs.push(("database".to_string(), self.config.database.clone()));
        // A read carries the ceilings; its own SETTINGS win over them.
        if format.is_some() {
            for (setting, value) in self.read_ceiling_params() {
                control_pairs.push((setting.to_string(), value));
            }
        }
        for &(k, v) in extra_http_params {
            control_pairs.push((k.to_string(), v.to_string()));
        }
        // The statement's own SETTINGS win over these too.
        let named = extra_http_params.iter().map(|(name, _)| *name);
        for (setting, value) in on_cluster_settings(&sql, self.config.request_timeout, named) {
            control_pairs.push((setting.to_string(), value));
        }

        let types = placeholder_types(&sql);
        let mut param_pairs: Vec<(String, String)> = Vec::with_capacity(statement.params.len());
        for (k, v) in &statement.params {
            let wire = wire_param_value(v, types.get(k.as_str()).copied());
            param_pairs.push((format!("param_{k}"), wire));
        }

        let estimated_url_len = self.config.url.len()
            + 2
            + estimated_encoded_query_len(&control_pairs)
            + estimated_encoded_query_len(&param_pairs);
        if !param_pairs.is_empty() && estimated_url_len > MAX_STATEMENT_URL_QUERY_BYTES {
            let (boundary, body) = build_multipart_statement_body(&sql, &param_pairs);
            return self
                .statement_post("/", &sql)
                .query(&control_pairs)
                .header(
                    reqwest::header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(body);
        }

        control_pairs.extend(param_pairs);
        self.statement_post("/", &sql)
            .query(&control_pairs)
            .body(sql)
    }

    pub(super) async fn execute_statement_with_format(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
        format: Option<&str>,
        extra_http_params: &[(&str, &str)],
    ) -> Result<String, ClickHouseError> {
        let op = db_metrics::summarize_sql_operation(&statement.sql);
        let started = Instant::now();
        let result = async {
            let _turn = self.request_turn(&statement.sql).await?;
            let request = || self.statement_request(statement, settings, format, extra_http_params);
            let response = self.send(&statement.sql, request).await;
            whole_answer(response.map_err(no_answer)?).outside().await
        }
        .await;
        self.measured(op, &statement.sql, started, &result);
        result.map_err(|error| self.read_bounds(statement, settings).told(error))
    }

    /// How long ClickHouse works on a read that says nothing of it: as long as this client waits
    /// for the answer. Nobody needs it after that.
    fn time_limit(&self) -> [(&'static str, String); 2] {
        let waits_for = self.config.request_timeout.as_millis().div_ceil(1_000);
        [
            ("max_execution_time", waits_for.max(1).to_string()),
            ("timeout_overflow_mode", "throw".to_string()),
        ]
    }

    /// [`Self::query_json_rows`] with its rows as ClickHouse sends them, for an answer that may be
    /// too large to hold.
    pub async fn stream_json_rows(&self, sql: &str) -> Result<JsonRowStream, ClickHouseError> {
        let query = format!("{sql} FORMAT JSONEachRow");
        let path = format!("/?database={}", self.config.database);
        let request = || {
            self.statement_post(&path, &query)
                .query(&self.config.statement_settings)
                .query(&self.time_limit())
                .body(query.clone())
        };
        self.rows_as_sent(sql, request, ReadBounds::of(sql, &[]))
            .await
    }

    /// Executes a query with `FORMAT JSONEachRow` and deserializes each returned row.
    pub async fn query_json_rows<T: for<'de> Deserialize<'de>>(
        &self,
        sql: &str,
    ) -> Result<Vec<T>, ClickHouseError> {
        let query = format!("{sql} FORMAT JSONEachRow");
        let limit = self.time_limit();
        let limit = limit
            .each_ref()
            .map(|(name, value)| (*name, value.as_str()));
        let text = self.execute_with_settings(&query, &limit).await?;
        if let Some(said) = error_at_the_end(&text) {
            return Err(broke_off(&said));
        }
        let mut rows = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let item: T = deserialize_clickhouse_json_row(line)?;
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
        self.query_readonly_json_rows_with(sql, max_execution_time_secs, &[])
            .await
    }

    /// [`Self::query_readonly_json_rows`] under `settings` too, which a read-only query cannot
    /// name in its text.
    pub async fn query_readonly_json_rows_with<T: for<'de> Deserialize<'de>>(
        &self,
        sql: &str,
        max_execution_time_secs: u64,
        settings: &[(&str, &str)],
    ) -> Result<Vec<T>, ClickHouseError> {
        let clean = sql.trim().trim_end_matches(';').trim();
        let query = format!("{clean} FORMAT JSONEachRow");
        let timeout_str = max_execution_time_secs.to_string();
        let ceilings = self.read_ceiling_params();
        let op = db_metrics::summarize_sql_operation(clean);
        let started = Instant::now();
        let text_res = async {
            let _turn = self.request_turn(&query).await?;
            let request = || {
                self.statement_post("/", &query)
                    .query(&[
                        ("database", self.config.database.as_str()),
                        ("readonly", "1"),
                        ("max_execution_time", timeout_str.as_str()),
                    ])
                    .query(&ceilings)
                    .query(settings)
                    .body(query.clone())
            };
            let response = self.send(&query, request).await;
            whole_answer(response.map_err(no_answer)?).outside().await
        }
        .await;
        self.measured(op, clean, started, &text_res);
        let text = text_res.map_err(|error| {
            let limits = [("max_execution_time", max_execution_time_secs)];
            let limits = [&limits, self.config.read_ceilings.as_slice()].concat();
            ReadBounds::of(clean, &limits).told(error)
        })?;
        let mut rows = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let item: T = deserialize_clickhouse_json_row(line)?;
            rows.push(item);
        }
        Ok(rows)
    }

    /// Runs `sql` as it is written - its own `FORMAT`, if it reads one - in
    /// the configured database, with `settings` as ClickHouse HTTP settings,
    /// and answers the body ClickHouse sent: for a caller that reads a format
    /// of its own, as the OneUptime Health query console reads `FORMAT JSON`'s
    /// `meta` and `data`, or runs a statement under settings of its own
    /// (`max_execution_time`, `max_result_rows`, `readonly`).
    pub async fn query_with_settings(
        &self,
        sql: &str,
        settings: &[(&str, &str)],
    ) -> Result<String, ClickHouseError> {
        let mut pairs: Vec<(&str, &str)> = Vec::with_capacity(settings.len() + 1);
        pairs.push(("database", self.config.database.as_str()));
        pairs.extend_from_slice(settings);
        let op = db_metrics::summarize_sql_operation(sql);
        let started = Instant::now();
        let result = async {
            let _turn = self.request_turn(sql).await?;
            let request = || {
                self.statement_post("/", sql)
                    .query(&pairs)
                    .body(sql.to_string())
            };
            let resp = self.send(sql, request).await?;
            let status = resp.status();
            let (text, end) = body_of(resp).outside().await?;
            end?;
            if status.is_success() {
                Ok(text)
            } else if is_clickhouse_timeout_response(status.as_u16(), &text) {
                Err(ClickHouseError::Timeout(format!("HTTP {status}: {text}")))
            } else {
                Err(ClickHouseError::Http(format!("HTTP {status}: {text}")))
            }
        }
        .await;
        self.measured(op, sql, started, &result);
        result
    }

    /// Inserts gzip-compressed `JSONEachRow` payload bytes into `table` using this
    /// client's configured [`ClickHouseInsertSettings`].
    pub async fn insert_json_each_row_bytes(
        &self,
        table: &str,
        ndjson_bytes: &[u8],
    ) -> Result<(), ClickHouseError> {
        self.insert_json_each_row_bytes_with_settings(
            table,
            ndjson_bytes,
            &self.config.insert_settings,
        )
        .await
    }

    /// Synchronous insert settings with at least [`DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK`]
    /// partitions allowed, used for isolated wide-span backfills and `TOO_MANY_PARTITIONS`
    /// synchronous retries.
    pub(crate) fn isolated_sync_insert_settings(&self) -> ClickHouseInsertSettings {
        let mut sync_settings = self.config.insert_settings.synchronous();
        sync_settings.max_partitions_per_insert_block = sync_settings
            .max_partitions_per_insert_block
            .max(DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK);
        sync_settings
    }

    /// Inserts `ndjson_bytes` into `table` with partition-span isolation (#12716, #21223):
    /// - Batches spanning more than [`MERGEABLE_MAX_PARTITIONS`] distinct partitions are grouped
    ///   by partition key and written synchronously in slices of at most
    ///   `max_partitions_per_insert_block` (at least 1,000) partitions so they never merge into
    ///   ClickHouse's async insert flush or fail with `TOO_MANY_PARTITIONS_PER_INSERT_BLOCK`.
    /// - Normal batches use this client's configured settings and fall back to one synchronous
    ///   insert if another pod's backfill pushed a shared ClickHouse async flush over the limit.
    pub(crate) async fn insert_ndjson_partition_aware(
        &self,
        table: &str,
        ndjson_bytes: &[u8],
    ) -> Result<(), ClickHouseError> {
        let sync_settings = self.isolated_sync_insert_settings();
        let max_slice =
            usize::try_from(sync_settings.max_partitions_per_insert_block).unwrap_or(usize::MAX);
        let slice = || {
            let partition = table_rows_partition(table)?;
            slice_ndjson_by_partition(ndjson_bytes, partition, MERGEABLE_MAX_PARTITIONS, max_slice)
        };
        if let Some(slices) = out_of_the_way(ndjson_bytes.len(), slice).await {
            for slice in slices {
                self.insert_json_each_row_bytes_with_settings(table, &slice, &sync_settings)
                    .await?;
            }
            return Ok(());
        }
        match self.insert_json_each_row_bytes(table, ndjson_bytes).await {
            Ok(()) => Ok(()),
            Err(err)
                if self.config.insert_settings.async_insert
                    && is_too_many_partitions_error(&err) =>
            {
                telemetry_ingest::FANIN_TOO_MANY_PARTITIONS_ROWS.add(
                    ndjson_rows(ndjson_bytes).count() as f64,
                    &[("db.collection.name", collection_name(table))],
                );
                self.insert_json_each_row_bytes_with_settings(table, ndjson_bytes, &sync_settings)
                    .await
            }
            Err(err) => Err(err),
        }
    }

    /// [`Self::insert_json_each_row_bytes`] of telemetry somebody sent to OneUptime, by an ingest
    /// path that does not keep it in a write-ahead log first.
    pub async fn insert_received_telemetry(
        &self,
        table: &str,
        ndjson_bytes: &[u8],
    ) -> Result<(), ClickHouseError> {
        self.insert_ndjson_partition_aware(table, ndjson_bytes)
            .await?;
        let note = || self.note_received_telemetry(table, ndjson_bytes);
        out_of_the_way(ndjson_bytes.len(), note).await;
        Ok(())
    }

    /// [`Self::insert_received_telemetry`] of rows of a history, in an insert of their own: what
    /// ClickHouse puts together with others' rows holds those up, and fails them with it.
    pub async fn insert_received_history(
        &self,
        table: &str,
        ndjson_bytes: &[u8],
    ) -> Result<(), ClickHouseError> {
        let settings = self.isolated_sync_insert_settings();
        self.insert_json_each_row_bytes_with_settings(table, ndjson_bytes, &settings)
            .await?;
        let note = || self.note_received_telemetry(table, ndjson_bytes);
        out_of_the_way(ndjson_bytes.len(), note).await;
        Ok(())
    }

    /// Inserts gzip-compressed `JSONEachRow` payload bytes into `table` with explicit
    /// ClickHouse HTTP insert settings (`max_partitions_per_insert_block`, `async_insert`, etc.).
    pub async fn insert_json_each_row_bytes_with_settings(
        &self,
        table: &str,
        ndjson_bytes: &[u8],
        insert_settings: &ClickHouseInsertSettings,
    ) -> Result<(), ClickHouseError> {
        let body = self.insert_body(ndjson_bytes).await?;
        let rows = async { Ok((Cow::Borrowed(ndjson_bytes), body)) };
        self.insert_in_turn(table, insert_settings, rows).await
    }

    /// [`Self::insert_json_each_row_bytes_with_settings`] of rows that `make` makes once it is the
    /// insert's turn, however long it waited for it: for rows that say when they are stored.
    pub async fn insert_json_each_row_made_in_turn(
        &self,
        table: &str,
        insert_settings: &ClickHouseInsertSettings,
        make: impl FnOnce() -> Vec<u8> + Send,
    ) -> Result<(), ClickHouseError> {
        let rows = async {
            let rows = make();
            let body = self.insert_body(&rows).await?;
            Ok((Cow::Owned(rows), body))
        };
        self.insert_in_turn(table, insert_settings, rows).await
    }

    /// The body of an insert of `ndjson_bytes`.
    async fn insert_body(&self, ndjson_bytes: &[u8]) -> Result<Vec<u8>, ClickHouseError> {
        let compress = || compress_insert_body(ndjson_bytes, self.config.insert_compression);
        out_of_the_way(ndjson_bytes.len(), compress).await
    }

    /// Inserts into `table` the rows that `rows` gives in the insert's turn, with the body of the
    /// request that sends them.
    async fn insert_in_turn<'a>(
        &self,
        table: &str,
        insert_settings: &ClickHouseInsertSettings,
        rows: impl Future<Output = Result<(Cow<'a, [u8]>, Vec<u8>), ClickHouseError>> + Send,
    ) -> Result<(), ClickHouseError> {
        // `table` or `database.table`: a name alone, so the statement inserts
        // into that table and does nothing else.
        for part in table.splitn(2, '.') {
            bare_identifier(part)?;
        }
        let compression = self.config.insert_compression;

        let insert_into = |table: &str| format!("INSERT INTO {table} FORMAT JSONEachRow");
        let mut query = insert_into(table);
        let extra_settings = insert_settings.http_query_pairs_for(table);

        let started = Instant::now();
        let insert_res: Result<(), ClickHouseError> = async {
            let _turn = self.insert_turn().await?;
            query = insert_into(&self.table_to_insert_into(table).await);
            let (rows, body) = rows.await?;
            let use_fresh = self.fresh_connection_tables.lock().contains(table);
            let http = if use_fresh {
                &self.fresh_http
            } else {
                &self.http
            };
            let mut request = self
                .apply_auth(http.post(format!("{}/", self.config.url)))
                .query(&[("database", &self.config.database), ("query", &query)])
                .query(&extra_settings);
            if use_fresh {
                request = request.header(reqwest::header::CONNECTION, "close");
            }
            if let Some(encoding) = compression.content_encoding() {
                request = request.header("Content-Encoding", encoding);
            }
            let resp = request.body(body).send().outside().await?;
            let status = resp.status();
            if status.is_success() {
                self.fresh_connection_tables.lock().remove(table);
                // What ClickHouse took, by table (Node's `telemetry.ingest.persisted.*`, counted
                // for every insert of `AnalyticsDatabaseService`).
                let collection = [("db.collection.name", collection_name(table))];
                telemetry_ingest::PERSISTED_BYTES.add(rows.len() as f64, &collection);
                // ClickHouse takes the table's inserts again (#12765).
                crate::insert_refusals::clear(table);
                let tell = || {
                    let count = ndjson_rows(&rows).count() as f64;
                    telemetry_ingest::PERSISTED_ROWS.add(count, &collection);
                    self.notify_insert_accepted(table, &rows);
                };
                out_of_the_way(rows.len(), tell).await;
                Ok(())
            } else {
                let body = resp.text().outside().await.unwrap_or_default();
                let err = if is_clickhouse_timeout_response(status.as_u16(), &body) {
                    ClickHouseError::Timeout(format!("insert HTTP {status}: {body}"))
                } else {
                    ClickHouseError::Http(format!("insert HTTP {status}: {body}"))
                };
                if is_missing_table_or_database_error(&err) {
                    self.fresh_connection_tables
                        .lock()
                        .insert(table.to_string());
                }
                // A read-only table, a full disk, Keeper out of reach, a password
                // ClickHouse no longer takes, or a missing table/database: kept for
                // OneUptime Health to say (#12765, #21749), as nothing else would.
                // Any other error marks nothing.
                crate::insert_refusals::record(table, &err);
                Err(err)
            }
        }
        .await;
        self.measured("INSERT", &query, started, &insert_res);
        insert_res
    }
}
