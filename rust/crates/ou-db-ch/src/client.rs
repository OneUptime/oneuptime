//! Async ClickHouse HTTP client supporting parameterized `Statement` execution,
//! `SETTINGS` injection, timeout detection (`ClickHouseError::Timeout`),
//! gzip-compressed `JSONEachRow` batch inserts, WAL flushing, lightweight/mutation
//! row deletion, schema verification, and idempotent data migrations.

use crate::settings::{
    ClickHouseInsertSettings, InsertCompression, QuerySettings,
    DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK,
};
use crate::statement::{bare_identifier, Statement};
use crate::telemetry_writer::TelemetryWriterClient;
use crate::wal::{LocalDiskWal, WalRecord};
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_config::{ClickHouseReadEndpoint, ConfigWarning, EnvSource};
use ou_runtime::app_metrics::database::{self as db_metrics, DbPoolRole, DbSystem};
use ou_runtime::app_metrics::telemetry_ingest;
use parking_lot::Mutex;
use reqwest::Client;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime};
use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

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
        // With its causes: on its own it says that the request failed, and not
        // that the connection was refused, or the host name not found.
        let causes = std::iter::successors(std::error::Error::source(&err), |cause| cause.source());
        let said = causes.fold(err.to_string(), |said, cause| format!("{said}: {cause}"));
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
const READ_CEILING_SETTINGS: [(&str, &str); 3] = [
    ("max_bytes_to_read", "CLICKHOUSE_READ_MAX_BYTES_TO_READ"),
    ("max_rows_to_read", "CLICKHOUSE_READ_MAX_ROWS_TO_READ"),
    ("max_result_rows", "CLICKHOUSE_READ_MAX_RESULT_ROWS"),
];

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
/// Maximum estimated request URL length before sending `query` and `param_*`
/// bindings in a `multipart/form-data` POST body instead of URL query
/// parameters. `http::Uri` (used by `reqwest`) rejects URIs exceeding
/// `u16::MAX - 1` (65,534 bytes), while ClickHouse's `http_max_field_value_size`
/// permits up to 128 KiB per parameter (and `Statement::push_hex_set_param`
/// splits hex parameters at 100 KiB). Switching at 32 KiB keeps every URI safely
/// under `http::Uri`'s ceiling while preserving raw-body wire format for small
/// statements.
const MAX_STATEMENT_URL_QUERY_BYTES: usize = 32 * 1024;

static MULTIPART_BOUNDARY_COUNTER: AtomicU64 = AtomicU64::new(1);

fn encoded_query_component_len(value: &str) -> usize {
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

fn estimated_encoded_query_len(pairs: &[(String, String)]) -> usize {
    pairs
        .iter()
        .map(|(k, v)| encoded_query_component_len(k) + 1 + encoded_query_component_len(v) + 1)
        .sum()
}

fn build_multipart_statement_body(sql: &str, param_pairs: &[(String, String)]) -> (String, String) {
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

/// Summary of a single WAL-to-ClickHouse flush pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WalFlushReport {
    /// Number of WAL records successfully inserted into ClickHouse.
    pub flushed_records: usize,
    /// Number of coalesced ClickHouse HTTP `INSERT` requests executed.
    pub merged_inserts: usize,
    /// Number of permanently rejected poison records/chunks moved to the dead-letter log.
    pub dead_lettered_records: usize,
    /// When the earliest of the segments those were in was begun: about when the first of
    /// them was received (`None` when none was dead-lettered).
    pub dead_lettered_since: Option<SystemTime>,
    /// Number of sealed WAL segments compacted (deleted) after completion.
    pub compacted_segments: usize,
}

/// Serde helper that accepts either a JSON number or a quoted decimal string as `u64`
/// (ClickHouse versions prior to 25.8 quote `UInt64` in `JSONEachRow` by default).
pub fn de_u64_from_str_or_num<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StrOrU64 {
        Num(u64),
        Signed(i64),
        Str(String),
    }
    match StrOrU64::deserialize(deserializer)? {
        StrOrU64::Num(n) => Ok(n),
        StrOrU64::Signed(n) => u64::try_from(n).map_err(de::Error::custom),
        StrOrU64::Str(s) => s.trim().parse::<u64>().map_err(de::Error::custom),
    }
}

/// Serde helper that accepts either a JSON number or a quoted decimal string as `i64`
/// (ClickHouse versions prior to 25.8 quote `Int64` in `JSONEachRow` by default).
pub fn de_i64_from_str_or_num<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StrOrI64 {
        Num(i64),
        Unsigned(u64),
        Str(String),
    }
    match StrOrI64::deserialize(deserializer)? {
        StrOrI64::Num(n) => Ok(n),
        StrOrI64::Unsigned(n) => i64::try_from(n).map_err(de::Error::custom),
        StrOrI64::Str(s) => s.trim().parse::<i64>().map_err(de::Error::custom),
    }
}

/// Deserializer wrapper over `&serde_json::Value` that transparently parses
/// ClickHouse-quoted integer strings (e.g. `"12345"`) when the Rust target type
/// expects a numeric primitive, while leaving `String` and `Value` fields untouched.
struct ClickHouseValueDeserializer<'de>(&'de Value);

impl<'de> ClickHouseValueDeserializer<'de> {
    fn map_err<E: de::Error>(err: serde_json::Error) -> E {
        de::Error::custom(err)
    }
}

struct ClickHouseSeqAccess<'de> {
    iter: std::slice::Iter<'de, Value>,
}

impl<'de> SeqAccess<'de> for ClickHouseSeqAccess<'de> {
    type Error = serde_json::Error;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>, Self::Error>
    where
        T: de::DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some(v) => seed.deserialize(ClickHouseValueDeserializer(v)).map(Some),
            None => Ok(None),
        }
    }
}

struct ClickHouseMapAccess<'de> {
    iter: serde_json::map::Iter<'de>,
    value: Option<&'de Value>,
}

impl<'de> MapAccess<'de> for ClickHouseMapAccess<'de> {
    type Error = serde_json::Error;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error>
    where
        K: de::DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some((k, v)) => {
                self.value = Some(v);
                seed.deserialize(de::value::StrDeserializer::<serde_json::Error>::new(
                    k.as_str(),
                ))
                .map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: de::DeserializeSeed<'de>,
    {
        let Some(v) = self.value.take() else {
            return Err(de::Error::custom("map value requested before key"));
        };
        seed.deserialize(ClickHouseValueDeserializer(v))
    }
}

impl<'de> Deserializer<'de> for ClickHouseValueDeserializer<'de> {
    type Error = serde_json::Error;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_any(visitor)
    }

    fn deserialize_bool<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_bool(visitor)
    }

    fn deserialize_i8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<i8>() {
                return visitor.visit_i8(n);
            }
        }
        self.0.deserialize_i8(visitor)
    }

    fn deserialize_i16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<i16>() {
                return visitor.visit_i16(n);
            }
        }
        self.0.deserialize_i16(visitor)
    }

    fn deserialize_i32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<i32>() {
                return visitor.visit_i32(n);
            }
        }
        self.0.deserialize_i32(visitor)
    }

    fn deserialize_i64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<i64>() {
                return visitor.visit_i64(n);
            }
        }
        self.0.deserialize_i64(visitor)
    }

    fn deserialize_i128<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<i128>() {
                return visitor.visit_i128(n);
            }
        }
        self.0.deserialize_i128(visitor)
    }

    fn deserialize_u8<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<u8>() {
                return visitor.visit_u8(n);
            }
        }
        self.0.deserialize_u8(visitor)
    }

    fn deserialize_u16<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<u16>() {
                return visitor.visit_u16(n);
            }
        }
        self.0.deserialize_u16(visitor)
    }

    fn deserialize_u32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<u32>() {
                return visitor.visit_u32(n);
            }
        }
        self.0.deserialize_u32(visitor)
    }

    fn deserialize_u64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<u64>() {
                return visitor.visit_u64(n);
            }
        }
        self.0.deserialize_u64(visitor)
    }

    fn deserialize_u128<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<u128>() {
                return visitor.visit_u128(n);
            }
        }
        self.0.deserialize_u128(visitor)
    }

    fn deserialize_f32<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<f32>() {
                return visitor.visit_f32(n);
            }
        }
        self.0.deserialize_f32(visitor)
    }

    fn deserialize_f64<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if let Value::String(s) = self.0 {
            if let Ok(n) = s.trim().parse::<f64>() {
                return visitor.visit_f64(n);
            }
        }
        self.0.deserialize_f64(visitor)
    }

    fn deserialize_char<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_char(visitor)
    }

    fn deserialize_str<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_str(visitor)
    }

    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_string(visitor)
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_bytes(visitor)
    }

    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_byte_buf(visitor)
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            Value::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_unit<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_unit(visitor)
    }

    fn deserialize_unit_struct<V>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_unit_struct(name, visitor)
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            Value::Array(arr) => visitor.visit_seq(ClickHouseSeqAccess { iter: arr.iter() }),
            _ => self.0.deserialize_seq(visitor),
        }
    }

    fn deserialize_tuple<V>(self, _len: usize, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            Value::Object(obj) => visitor.visit_map(ClickHouseMapAccess {
                iter: obj.iter(),
                value: None,
            }),
            _ => self.0.deserialize_map(visitor),
        }
    }

    fn deserialize_struct<V>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.deserialize_map(visitor)
    }

    fn deserialize_enum<V>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_enum(name, variants, visitor)
    }

    fn deserialize_identifier<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0.deserialize_identifier(visitor)
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.0
            .deserialize_ignored_any(visitor)
            .map_err(Self::map_err)
    }
}

/// Deserializes a single `JSONEachRow` line returned by ClickHouse, transparently
/// unquoting 64-bit integer strings emitted by ClickHouse `< 25.8` (or default
/// `output_format_json_quote_64bit_integers=1`) when the target field is numeric.
pub fn deserialize_clickhouse_json_row<T: for<'de> Deserialize<'de>>(
    line: &str,
) -> Result<T, ClickHouseError> {
    match serde_json::from_str::<T>(line) {
        Ok(item) => Ok(item),
        Err(direct_err) => {
            let value: Value = serde_json::from_str(line).map_err(|_| protocol_err(direct_err))?;
            T::deserialize(ClickHouseValueDeserializer(&value)).map_err(protocol_err)
        }
    }
}

async fn join_all_futures<'a, T>(
    mut futures: Vec<Pin<Box<dyn Future<Output = T> + Send + 'a>>>,
) -> Vec<T> {
    let mut results: Vec<Option<T>> = (0..futures.len()).map(|_| None).collect();
    let mut pending: Vec<Option<Pin<Box<dyn Future<Output = T> + Send + 'a>>>> =
        futures.drain(..).map(Some).collect();
    std::future::poll_fn(|cx| {
        let mut all_done = true;
        for (idx, slot) in pending.iter_mut().enumerate() {
            if let Some(fut) = slot.as_mut() {
                match fut.as_mut().poll(cx) {
                    Poll::Ready(val) => {
                        results[idx] = Some(val);
                        *slot = None;
                    }
                    Poll::Pending => {
                        all_done = false;
                    }
                }
            }
        }
        if all_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    results.into_iter().flatten().collect()
}

struct MergedWalBatch {
    table: String,
    payload: Vec<u8>,
    source_records: usize,
    rows: usize,
}

/// The rows of an NDJSON payload: its lines that hold anything.
fn ndjson_rows(payload: &[u8]) -> usize {
    payload
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
        .count()
}

/// `payload` in pieces of at most `max_rows` rows each, in order: itself
/// when it holds no more.
fn split_ndjson_rows(payload: Vec<u8>, max_rows: usize) -> Vec<(Vec<u8>, usize)> {
    let rows = ndjson_rows(&payload);
    if rows <= max_rows {
        return vec![(payload, rows)];
    }
    let mut pieces = Vec::with_capacity(rows.div_ceil(max_rows));
    let mut piece: Vec<u8> = Vec::new();
    let mut in_piece = 0usize;
    for line in payload.split(|byte| *byte == b'\n') {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if in_piece == max_rows {
            pieces.push((std::mem::take(&mut piece), in_piece));
            in_piece = 0;
        }
        piece.extend_from_slice(line);
        piece.push(b'\n');
        in_piece += 1;
    }
    if in_piece > 0 {
        pieces.push((piece, in_piece));
    }
    pieces
}

fn coalesce_segment_records_by_table(
    records: Vec<WalRecord>,
    max_batch_bytes: usize,
    max_batch_rows: usize,
) -> Vec<(String, Vec<MergedWalBatch>)> {
    let cap = max_batch_bytes.max(1);
    let row_cap = max_batch_rows.max(1);
    let mut table_order: Vec<String> = Vec::new();
    let mut by_table: BTreeMap<String, Vec<MergedWalBatch>> = BTreeMap::new();

    for rec in records {
        if rec.payload.is_empty() {
            continue;
        }
        if !by_table.contains_key(&rec.table) {
            table_order.push(rec.table.clone());
        }
        let batches = by_table.entry(rec.table.clone()).or_default();
        // A record of more rows than an insert holds goes as several; the
        // record counts once, with its first piece.
        for (index, (payload, rows)) in split_ndjson_rows(rec.payload, row_cap)
            .into_iter()
            .enumerate()
        {
            let source_records = usize::from(index == 0);
            let incoming_len = payload.len();
            let can_append = batches.last().is_some_and(|last| {
                last.payload.len().saturating_add(incoming_len) <= cap
                    && last.rows.saturating_add(rows) <= row_cap
            });
            if can_append {
                if let Some(last) = batches.last_mut() {
                    if !last.payload.is_empty() && !last.payload.ends_with(b"\n") {
                        last.payload.push(b'\n');
                    }
                    last.payload.extend_from_slice(&payload);
                    last.source_records = last.source_records.saturating_add(source_records);
                    last.rows = last.rows.saturating_add(rows);
                }
            } else {
                batches.push(MergedWalBatch {
                    table: rec.table.clone(),
                    payload,
                    source_records,
                    rows,
                });
            }
        }
    }

    table_order
        .into_iter()
        .filter_map(|table| {
            let batches = by_table.remove(&table)?;
            Some((table, batches))
        })
        .collect()
}

/// ClickHouse error codes representing transient overload, timeouts, or ambiguous
/// server/storage state (matching Node's `RETRYABLE_CLICKHOUSE_CODES`).
const RETRYABLE_CLICKHOUSE_INSERT_CODES: &[&str] = &[
    "159", "160", "164", "202", "209", "210", "241", "242", "252", "319", "999",
];

/// ClickHouse error codes representing permanent client, schema, or row-data errors
/// that will never succeed on verbatim retry (matching Node's `ROW_DATA_CLICKHOUSE_CODES`
/// plus missing table/database/syntax errors).
const PERMANENT_CLICKHOUSE_INSERT_CODES: &[&str] = &[
    "6", "16", "25", "26", "27", "32", "33", "36", "38", "41", "47", "53", "60", "62", "69", "70",
    "72", "81", "117", "128", "130", "131", "190", "321", "349", "376", "407", "441", "467", "469",
    "563", "632", "675", "676", "691",
];

/// ClickHouse error codes indicating a table/schema/syntax refusal where splitting rows
/// inside the same batch cannot help.
const TABLE_LEVEL_CLICKHOUSE_INSERT_CODES: &[&str] = &["16", "47", "60", "62", "81"];

/// Detects whether a ClickHouse insert error is a `TOO_MANY_PARTITIONS` block refusal
/// (Code 252 `Too many partitions for single insert block` or `TOO_MANY_PARTITIONS_PER_INSERT_BLOCK`).
pub fn is_too_many_partitions_error(err: &ClickHouseError) -> bool {
    match err {
        ClickHouseError::Http(msg) => {
            let lower = msg.to_ascii_lowercase();
            lower.contains("too many partitions for single insert block")
                || lower.contains("too_many_partitions_per_insert_block")
        }
        _ => false,
    }
}

fn extract_http_status_code(msg: &str) -> Option<u16> {
    let (_, after) = msg.split_once("HTTP ")?;
    let digits: String = after
        .bytes()
        .take(3)
        .take_while(u8::is_ascii_digit)
        .map(char::from)
        .collect();
    if digits.len() == 3 {
        digits.parse::<u16>().ok()
    } else {
        None
    }
}

/// Returns `true` when `err` represents a permanent ClickHouse client, schema, or
/// row-data error (4xx except 401/403/408/429, or permanent ClickHouse exception codes)
/// that must be dead-lettered/skipped rather than blocking the WAL forever.
///
/// Transient errors (5xx server overload, 408 timeout, 429 rate-limit, network errors,
/// and 401/403 auth/permission outages) return `false` so the WAL stops and retries
/// without discarding data.
pub fn is_permanent_clickhouse_insert_error(err: &ClickHouseError) -> bool {
    match err {
        ClickHouseError::BadQuery(_) | ClickHouseError::Protocol(_) => true,
        ClickHouseError::Timeout(_)
        | ClickHouseError::Backpressure { .. }
        | ClickHouseError::Io(_)
        | ClickHouseError::Schema(_) => false,
        ClickHouseError::Http(msg) => {
            if is_too_many_partitions_error(err) {
                return true;
            }
            if let Some((code, _)) = clickhouse_error_code_and_type(msg) {
                if RETRYABLE_CLICKHOUSE_INSERT_CODES.contains(&code) {
                    return false;
                }
                if PERMANENT_CLICKHOUSE_INSERT_CODES.contains(&code) {
                    return true;
                }
            }
            if let Some(status) = extract_http_status_code(msg) {
                if matches!(status, 401 | 403 | 408 | 429) {
                    return false;
                }
                if (400..500).contains(&status) {
                    return true;
                }
            }
            let upper = msg.to_ascii_uppercase();
            let permanent_needles = [
                "CANNOT_PARSE",
                "NO_SUCH_COLUMN",
                "TYPE_MISMATCH",
                "UNKNOWN_TABLE",
                "UNKNOWN_DATABASE",
                "INCORRECT_DATA",
                "SYNTAX_ERROR",
                "VALUE_IS_OUT_OF_RANGE",
                "CANNOT_INSERT_NULL_IN_ORDINARY_COLUMN",
            ];
            permanent_needles
                .iter()
                .any(|needle| upper.contains(needle))
        }
    }
}

fn is_table_level_clickhouse_error(err: &ClickHouseError) -> bool {
    let ClickHouseError::Http(msg) = err else {
        return false;
    };
    if clickhouse_error_code_and_type(msg)
        .is_some_and(|(code, _)| TABLE_LEVEL_CLICKHOUSE_INSERT_CODES.contains(&code))
    {
        return true;
    }
    if extract_http_status_code(msg) == Some(404) {
        return true;
    }
    let upper = msg.to_ascii_uppercase();
    [
        "UNKNOWN_TABLE",
        "UNKNOWN_DATABASE",
        "NO_SUCH_COLUMN",
        "SYNTAX_ERROR",
    ]
    .iter()
    .any(|needle| upper.contains(needle))
}

/// `payload` in two halves of its rows, or `None` when it holds no more than one.
pub(crate) fn split_ndjson_bytes(payload: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let lines: Vec<&[u8]> = payload
        .split(|&b| b == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() <= 1 {
        return None;
    }
    let mid = lines.len() / 2;
    let join_lines = |slice: &[&[u8]]| -> Vec<u8> {
        let cap: usize = slice.iter().map(|l| l.len() + 1).sum();
        let mut out = Vec::with_capacity(cap);
        for line in slice {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
        out
    };
    Some((join_lines(&lines[..mid]), join_lines(&lines[mid..])))
}

enum RecordDelivery {
    Flushed,
    DeadLettered {
        flushed_chunks: usize,
        dead_lettered: usize,
    },
}

/// Detects whether a ClickHouse error indicates lightweight DELETE refusal.
pub fn is_lightweight_delete_refusal(message: &str) -> bool {
    message.contains("DELETE query is not allowed")
        || message.contains("DELETE query is not supported")
        || message.contains("(NOT_IMPLEMENTED)")
        || message.contains("(SUPPORT_IS_DISABLED)")
        || message.contains("(UNKNOWN_SETTING)")
}

/// The rows of a `FORMAT JSONEachRow` answer, read as ClickHouse sends
/// them ([`ClickHouseClient::stream_statement_json_rows`]).
#[derive(Debug)]
pub struct JsonRowStream {
    response: reqwest::Response,
    buffer: Vec<u8>,
    is_done: bool,
    // The client's turn for a request, held while the answer is read.
    _turn: OwnedSemaphorePermit,
}

impl JsonRowStream {
    /// The next row, or `None` once the answer is read to its end. An
    /// exception ClickHouse writes into the answer once its rows have
    /// started, or a line that is no row, is an error: the rows before it
    /// are not the whole answer.
    pub async fn next_row(&mut self) -> Result<Option<Value>, ClickHouseError> {
        loop {
            if let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                if let Some(row) = read_streamed_row(&line)? {
                    return Ok(Some(row));
                }
                continue;
            }
            if self.is_done {
                let rest = std::mem::take(&mut self.buffer);
                return read_streamed_row(&rest);
            }
            match self.response.chunk().await? {
                Some(chunk) => self.buffer.extend_from_slice(&chunk),
                None => self.is_done = true,
            }
        }
    }
}

/// One line of a streamed answer: a row, nothing for a blank line, or the
/// exception ClickHouse wrote in its place.
fn read_streamed_row(line: &[u8]) -> Result<Option<Value>, ClickHouseError> {
    let text = String::from_utf8_lossy(line);
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let row: Value = serde_json::from_str(text).map_err(|_| {
        if is_clickhouse_timeout_response(200, text) {
            ClickHouseError::Timeout(text.to_string())
        } else {
            ClickHouseError::Http(format!("the answer broke off: {text}"))
        }
    })?;
    if let Some(exception) = row
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.get("exception"))
    {
        let message = exception
            .as_str()
            .map_or_else(|| exception.to_string(), ToString::to_string);
        return Err(if is_clickhouse_timeout_response(200, &message) {
            ClickHouseError::Timeout(message)
        } else {
            ClickHouseError::Http(format!("the answer broke off: {message}"))
        });
    }
    Ok(Some(row))
}

/// `request`, sent as `username` with `password`, if it has one.
fn with_credentials(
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
const READ_KEYWORDS: [&str; 7] = [
    "SELECT", "WITH", "SHOW", "DESCRIBE", "DESC", "EXPLAIN", "EXISTS",
];

/// Whether `sql` only reads, so a read endpoint may serve it: its first word,
/// past comments and opening brackets, is one of a read's. Anything else - an
/// `INSERT` (from a `SELECT` too), DDL, `ALTER ... DELETE`, `SYSTEM` and
/// `OPTIMIZE` - is the primary's.
fn is_read_statement(sql: &str) -> bool {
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
fn reads_server_state(sql: &str) -> bool {
    let lower = sql.to_ascii_lowercase();
    lower.match_indices("system.").any(|(at, _)| {
        lower[..at]
            .chars()
            .next_back()
            .is_none_or(|before| !(before.is_ascii_alphanumeric() || matches!(before, '_' | '.')))
    })
}

/// An insert's body, compressed as `compression` says.
fn compress_insert_body(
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

/// Process-shared observer invoked whenever ClickHouse accepts a `JSONEachRow` insert
/// (`TelemetryMilestones`, #14805).
pub type ClickHouseInsertObserver = Arc<dyn Fn(&str, &[u8]) + Send + Sync>;

/// Async ClickHouse HTTP client supporting parameterized `Statement` execution,
/// gzip-compressed batch inserts, `JSONEachRow` queries, lightweight row deletion
/// with mutation fallback, schema verification, and idempotent data migrations.
#[derive(Clone)]
pub struct ClickHouseClient {
    config: ClickHouseConfig,
    http: Client,
    lightweight_delete_refused_until: Arc<Mutex<BTreeMap<String, Instant>>>,
    // Turns for requests other than inserts (`max_open_connections`).
    request_turns: Arc<Semaphore>,
    // Turns for inserts (`ingest_max_open_connections`).
    insert_turns: Arc<Semaphore>,
    // The telemetry writers the write-ahead log is delivered through, if any.
    writer: Option<Arc<TelemetryWriterClient>>,
    // Optional callback notified once ClickHouse accepts a `JSONEachRow` batch (used for
    // per-project activation milestones, `TelemetryMilestones.ts`, #14805).
    insert_observer: Arc<OnceLock<ClickHouseInsertObserver>>,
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
fn describe_clickhouse_error(err: &ClickHouseError) -> String {
    let text = err.to_string();
    if let Some((_code, kind)) = clickhouse_error_code_and_type(&text) {
        return kind.to_string();
    }
    match err {
        ClickHouseError::Timeout(msg) if is_clickhouse_timeout_response(0, msg) => {
            "TIMEOUT_EXCEEDED".to_string()
        }
        ClickHouseError::Timeout(_) => "RequestTimeout".to_string(),
        ClickHouseError::Http(_) => "HttpError".to_string(),
        ClickHouseError::Backpressure { .. } => "Backpressure".to_string(),
        ClickHouseError::BadQuery(_) => "BadQuery".to_string(),
        ClickHouseError::Protocol(_) => "ProtocolError".to_string(),
        ClickHouseError::Schema(_) => "SchemaError".to_string(),
        ClickHouseError::Io(_) => "IoError".to_string(),
    }
}

fn record_ch_op<T>(operation: &str, duration: Duration, result: &Result<T, ClickHouseError>) {
    db_metrics::record_operation(
        DbSystem::ClickHouse,
        operation,
        DbPoolRole::Default,
        result.is_ok(),
        duration,
    );
    if let Err(err) = result {
        let err_type = describe_clickhouse_error(err);
        db_metrics::record_error(DbSystem::ClickHouse, operation, DbPoolRole::Default, &err_type);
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

impl ClickHouseClient {
    /// Creates a new `ClickHouseClient`.
    pub fn new(config: ClickHouseConfig) -> Result<Self, ClickHouseError> {
        let max_open = config.max_open_connections.max(1);
        let ingest_max_open = config.ingest_max_open_connections.max(1);
        let http = crate::tls::with_tls(
            Client::builder()
                .timeout(config.request_timeout)
                .pool_idle_timeout(config.idle_connection_ttl)
                .pool_max_idle_per_host(max_open.saturating_add(ingest_max_open)),
            &config,
        )?
        .build()?;
        Ok(Self {
            config,
            http,
            lightweight_delete_refused_until: Arc::new(Mutex::new(BTreeMap::new())),
            request_turns: Arc::new(Semaphore::new(max_open)),
            insert_turns: Arc::new(Semaphore::new(ingest_max_open)),
            writer: None,
            insert_observer: Arc::new(OnceLock::new()),
        })
    }

    /// Registers a process-shared observer invoked whenever ClickHouse accepts a `JSONEachRow`
    /// insert (`TelemetryMilestones`, #14805). Shared across all clones of this client.
    pub fn set_insert_observer(&self, observer: ClickHouseInsertObserver) -> bool {
        self.insert_observer.set(observer).is_ok()
    }

    fn notify_insert_accepted(&self, table: &str, ndjson_bytes: &[u8]) {
        if let Some(observer) = self.insert_observer.get() {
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
        Self::new(ClickHouseConfig {
            request_timeout: timeout,
            ..self.config.clone()
        })
    }

    /// This client's turn for a request other than an insert, waiting while
    /// `max_open_connections` are open.
    async fn request_turn(&self) -> Result<OwnedSemaphorePermit, ClickHouseError> {
        Arc::clone(&self.request_turns)
            .acquire_owned()
            .await
            .map_err(|_| ClickHouseError::Http("the ClickHouse client was closed".to_string()))
    }

    /// This client's turn for an insert, waiting while
    /// `ingest_max_open_connections` are open.
    async fn insert_turn(&self) -> Result<OwnedSemaphorePermit, ClickHouseError> {
        Arc::clone(&self.insert_turns)
            .acquire_owned()
            .await
            .map_err(|_| ClickHouseError::Http("the ClickHouse client was closed".to_string()))
    }

    /// The ceilings a read carries as HTTP settings.
    fn read_ceiling_params(&self) -> Vec<(&'static str, String)> {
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

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        with_credentials(req, &self.config.username, &self.config.password)
    }

    /// The request that sends the statement `sql`, as its user: to the read
    /// endpoint when `sql` only reads, reads no `system` table, and there is
    /// one (`CLICKHOUSE_READ_HOST`), which is then asked to read its own copy
    /// where it has one (`prefer_localhost_replica`, as Node asked), else to
    /// the primary.
    fn statement_post(&self, path: &str, sql: &str) -> reqwest::RequestBuilder {
        match self
            .config
            .read_endpoint
            .as_ref()
            .filter(|_| is_read_statement(sql) && !reads_server_state(sql))
        {
            Some(read) => with_credentials(
                self.http.post(format!("{}{path}", read.url)),
                &read.username,
                &read.password,
            )
            .query(&[("prefer_localhost_replica", "1")]),
            None => self.apply_auth(self.http.post(format!("{}{path}", self.config.url))),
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

    async fn ping_at(&self, url: &str) -> Result<(), ClickHouseError> {
        let started = Instant::now();
        let result = async {
            let resp = self.http.get(format!("{url}/ping")).send().await?;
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
        record_ch_op("PING", started.elapsed(), &result);
        result
    }

    /// Executes a raw DDL/DML statement against ClickHouse.
    pub async fn execute(&self, sql: &str) -> Result<String, ClickHouseError> {
        self.post(&format!("/?database={}", self.config.database), sql)
            .await
    }

    /// Executes a statement outside the configured database: one that names
    /// its database itself, or creates it.
    pub async fn execute_on_server(&self, sql: &str) -> Result<String, ClickHouseError> {
        self.post("/", sql).await
    }

    async fn post(&self, path: &str, sql: &str) -> Result<String, ClickHouseError> {
        let op = db_metrics::summarize_sql_operation(sql);
        let started = Instant::now();
        let result = async {
            let _turn = self.request_turn().await?;
            let resp = self
                .statement_post(path, sql)
                .query(&self.config.statement_settings)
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
        .await;
        record_ch_op(op, started.elapsed(), &result);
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
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(deserialize_clickhouse_json_row)
            .collect()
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
        let op = db_metrics::summarize_sql_operation(&statement.sql);
        let started = Instant::now();
        let result = async {
            let turn = self.request_turn().await?;
            let response = self
                .statement_request(statement, settings, Some("JSONEachRow"), &[])
                .send()
                .await?;
            let status = response.status();
            if !status.is_success() {
                let text = response.text().await?;
                return Err(if is_clickhouse_timeout_response(status.as_u16(), &text) {
                    ClickHouseError::Timeout(format!("HTTP {status}: {text}"))
                } else {
                    ClickHouseError::Http(format!("HTTP {status}: {text}"))
                });
            }
            Ok(JsonRowStream {
                response,
                buffer: Vec::new(),
                is_done: false,
                _turn: turn,
            })
        }
        .await;
        record_ch_op(op, started.elapsed(), &result);
        result
    }

    /// The request that runs `statement`: its SQL with `settings` and
    /// `format`, its values as `param_pN` bindings. When the URL query string
    /// would exceed [`MAX_STATEMENT_URL_QUERY_BYTES`], sends `query` and
    /// `param_*` bindings in a `multipart/form-data` POST body instead so
    /// large bound sets (e.g., enumerated `/24` address lists or 100 KiB hex
    /// parameter chunks) never hit `http::Uri`'s 65,534-byte ceiling.
    fn statement_request(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
        format: Option<&str>,
        extra_http_params: &[(&str, &str)],
    ) -> reqwest::RequestBuilder {
        let mut sql = statement.sql.clone();
        if !sql.to_ascii_uppercase().contains(" SETTINGS ") {
            sql.push_str(&settings.to_sql_clause());
        }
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

    async fn execute_statement_with_format(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
        format: Option<&str>,
        extra_http_params: &[(&str, &str)],
    ) -> Result<String, ClickHouseError> {
        let op = db_metrics::summarize_sql_operation(&statement.sql);
        let started = Instant::now();
        let result = async {
            let _turn = self.request_turn().await?;
            let resp = self
                .statement_request(statement, settings, format, extra_http_params)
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
        .await;
        record_ch_op(op, started.elapsed(), &result);
        result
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
        let clean = sql.trim().trim_end_matches(';').trim();
        let query = format!("{clean} FORMAT JSONEachRow");
        let timeout_str = max_execution_time_secs.to_string();
        let ceilings = self.read_ceiling_params();
        let op = db_metrics::summarize_sql_operation(clean);
        let started = Instant::now();
        let text_res = async {
            let _turn = self.request_turn().await?;
            let resp = self
                .statement_post("/", &query)
                .query(&[
                    ("database", self.config.database.as_str()),
                    ("readonly", "1"),
                    ("max_execution_time", timeout_str.as_str()),
                ])
                .query(&ceilings)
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
            Ok(text)
        }
        .await;
        record_ch_op(op, started.elapsed(), &text_res);
        let text = text_res?;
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
            let _turn = self.request_turn().await?;
            let resp = self
                .statement_post("/", sql)
                .query(&pairs)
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
        .await;
        record_ch_op(op, started.elapsed(), &result);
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

    /// Inserts gzip-compressed `JSONEachRow` payload bytes into `table` with explicit
    /// ClickHouse HTTP insert settings (`max_partitions_per_insert_block`, `async_insert`, etc.).
    pub async fn insert_json_each_row_bytes_with_settings(
        &self,
        table: &str,
        ndjson_bytes: &[u8],
        insert_settings: &ClickHouseInsertSettings,
    ) -> Result<(), ClickHouseError> {
        // `table` or `database.table`: a name alone, so the statement inserts
        // into that table and does nothing else.
        for part in table.splitn(2, '.') {
            bare_identifier(part)?;
        }
        let compression = self.config.insert_compression;
        let body = compress_insert_body(ndjson_bytes, compression)?;

        let query = format!("INSERT INTO {table} FORMAT JSONEachRow");
        let extra_settings = insert_settings.http_query_pairs_for(table);
        let mut query_pairs: Vec<(String, String)> = Vec::with_capacity(2 + extra_settings.len());
        query_pairs.push(("database".to_string(), self.config.database.clone()));
        query_pairs.push(("query".to_string(), query));
        query_pairs.extend(extra_settings);

        let started = Instant::now();
        let insert_res: Result<(), ClickHouseError> = async {
            let _turn = self.insert_turn().await?;
            let mut request = self
                .apply_auth(self.http.post(format!("{}/", self.config.url)))
                .query(&query_pairs);
            if let Some(encoding) = compression.content_encoding() {
                request = request.header("Content-Encoding", encoding);
            }
            let resp = request.body(body).send().await?;
            let status = resp.status();
            if status.is_success() {
                // What ClickHouse took, by table (Node's `telemetry.ingest.persisted.*`, counted
                // for every insert of `AnalyticsDatabaseService`).
                let collection = [("db.collection.name", collection_name(table))];
                telemetry_ingest::PERSISTED_ROWS
                    .add(ndjson_row_count(ndjson_bytes) as f64, &collection);
                telemetry_ingest::PERSISTED_BYTES.add(ndjson_bytes.len() as f64, &collection);
                // ClickHouse takes the table's inserts again (#12765).
                crate::insert_refusals::clear(table);
                // Tell any registered observer (activation milestones, #14805).
                self.notify_insert_accepted(table, ndjson_bytes);
                Ok(())
            } else {
                let body = resp.text().await.unwrap_or_default();
                let err = if is_clickhouse_timeout_response(status.as_u16(), &body) {
                    ClickHouseError::Timeout(format!("insert HTTP {status}: {body}"))
                } else {
                    ClickHouseError::Http(format!("insert HTTP {status}: {body}"))
                };
                // A read-only table, a full disk, Keeper out of reach, a password
                // ClickHouse no longer takes: kept for OneUptime Health to say
                // (#12765), as nothing else would. Any other error marks nothing.
                crate::insert_refusals::record(table, &err);
                Err(err)
            }
        }
        .await;
        record_ch_op("INSERT", started.elapsed(), &insert_res);
        insert_res
    }

    async fn insert_wal_chunk(&self, table: &str, chunk: &[u8]) -> Result<(), ClickHouseError> {
        if let Some(writer) = &self.writer {
            writer.insert(table, chunk).await?;
            self.notify_insert_accepted(table, chunk);
            return Ok(());
        }
        match self.insert_json_each_row_bytes(table, chunk).await {
            Ok(()) => Ok(()),
            Err(err)
                if self.config.insert_settings.async_insert
                    && is_too_many_partitions_error(&err) =>
            {
                telemetry_ingest::FANIN_TOO_MANY_PARTITIONS_ROWS.add(
                    ndjson_row_count(chunk) as f64,
                    &[("db.collection.name", collection_name(table))],
                );
                let mut sync_settings = self.config.insert_settings.synchronous();
                sync_settings.max_partitions_per_insert_block = sync_settings
                    .max_partitions_per_insert_block
                    .max(DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK);
                self.insert_json_each_row_bytes_with_settings(table, chunk, &sync_settings)
                    .await
            }
            Err(err) => Err(err),
        }
    }

    async fn deliver_wal_record(
        &self,
        wal: &LocalDiskWal,
        record: WalRecord,
        on_flushed: &(dyn Fn(&str, &[u8]) + Send + Sync),
    ) -> Result<RecordDelivery, (WalRecord, ClickHouseError)> {
        const MAX_SPLITS_PER_RECORD: usize = 64;

        let table = record.table;
        let mut pending_chunks = VecDeque::new();
        pending_chunks.push_back(record.payload);

        let mut flushed_chunks = 0usize;
        let mut dead_lettered = 0usize;
        let mut splits_performed = 0usize;

        while let Some(chunk) = pending_chunks.pop_front() {
            match self.insert_wal_chunk(&table, &chunk).await {
                Ok(()) => {
                    on_flushed(&table, &chunk);
                    flushed_chunks += 1;
                }
                Err(err) if is_permanent_clickhouse_insert_error(&err) => {
                    let can_split = !is_table_level_clickhouse_error(&err)
                        && splits_performed < MAX_SPLITS_PER_RECORD;
                    if let Some((left, right)) =
                        can_split.then(|| split_ndjson_bytes(&chunk)).flatten()
                    {
                        splits_performed += 1;
                        pending_chunks.push_front(right);
                        pending_chunks.push_front(left);
                        continue;
                    }

                    let reason = err.to_string();
                    let poison = WalRecord {
                        table: table.clone(),
                        payload: chunk,
                    };
                    match wal.dead_letter_record(&poison, &reason) {
                        Ok(dlq_path) => {
                            tracing::error!(
                                table = %poison.table,
                                payload_bytes = poison.payload.len(),
                                dead_letter_path = %dlq_path.display(),
                                error = %reason,
                                "ClickHouse permanently rejected telemetry WAL record; moved to dead-letter log and continuing WAL drain"
                            );
                        }
                        Err(dlq_err) => {
                            tracing::error!(
                                table = %poison.table,
                                payload_bytes = poison.payload.len(),
                                error = %reason,
                                dead_letter_error = %dlq_err,
                                "ClickHouse permanently rejected telemetry WAL record and dead-letter write failed; skipping poison record"
                            );
                        }
                    }
                    dead_lettered += 1;
                }
                Err(err) => {
                    let mut unsent_payload = chunk;
                    while let Some(rest) = pending_chunks.pop_front() {
                        unsent_payload.extend_from_slice(&rest);
                    }
                    return Err((
                        WalRecord {
                            table,
                            payload: unsent_payload,
                        },
                        err,
                    ));
                }
            }
        }

        if dead_lettered == 0 {
            Ok(RecordDelivery::Flushed)
        } else {
            Ok(RecordDelivery::DeadLettered {
                flushed_chunks,
                dead_lettered,
            })
        }
    }

    /// Flushes all sealed WAL segments to ClickHouse safely, coalescing small
    /// per-table records up to `insert_settings.max_merged_batch_bytes` and
    /// executing up to `insert_settings.max_concurrent_inserts` distinct table
    /// inserts in parallel. Compacts each segment as soon as it finishes and
    /// dead-letters permanent 4xx poison records without blocking subsequent
    /// segments.
    ///
    /// Rotates any non-empty active segment under the WAL lock before releasing the
    /// lock for network I/O, so records concurrently appended while a flush is in
    /// flight land in a newer segment and are never deleted.
    pub async fn flush_wal_detailed(
        &self,
        wal: &LocalDiskWal,
    ) -> Result<WalFlushReport, ClickHouseError> {
        self.flush_wal_with_observer(wal, &|_, _| {}).await
    }

    /// Like [`Self::flush_wal_detailed`], invoking `on_flushed(table, ndjson_chunk)` right
    /// after each NDJSON chunk is accepted by ClickHouse (never for dead-lettered or failed
    /// chunks).
    pub async fn flush_wal_with_observer(
        &self,
        wal: &LocalDiskWal,
        on_flushed: &(dyn Fn(&str, &[u8]) + Send + Sync),
    ) -> Result<WalFlushReport, ClickHouseError> {
        let _flush_guard = wal.lock_flush().await;
        let segments = wal.read_sealed_segments_sync()?;
        if segments.is_empty() {
            return Ok(WalFlushReport::default());
        }

        let max_concurrent = self.config.insert_settings.max_concurrent_inserts.max(1);
        let max_batch_bytes = self.config.insert_settings.max_merged_batch_bytes.max(1);
        let max_batch_rows = self.config.insert_settings.max_merged_batch_rows.max(1);
        let semaphore = Arc::new(Semaphore::new(max_concurrent));

        let mut report = WalFlushReport::default();
        for (seg_id, records) in segments {
            if records.is_empty() {
                if wal.compact_sealed_segment(seg_id)? {
                    report.compacted_segments += 1;
                }
                continue;
            }

            let per_table =
                coalesce_segment_records_by_table(records, max_batch_bytes, max_batch_rows);
            if per_table.is_empty() {
                if wal.compact_sealed_segment(seg_id)? {
                    report.compacted_segments += 1;
                }
                continue;
            }

            type TableFlushResult = (usize, usize, usize, Vec<WalRecord>, Option<ClickHouseError>);
            type TableFlushFuture<'a> = Pin<Box<dyn Future<Output = TableFlushResult> + Send + 'a>>;

            let mut futures: Vec<TableFlushFuture<'_>> = Vec::with_capacity(per_table.len());

            for (_table, batches) in per_table {
                let sem = Arc::clone(&semaphore);
                futures.push(Box::pin(async move {
                    let mut flushed_recs = 0usize;
                    let mut inserts_done = 0usize;
                    let mut dlq_recs = 0usize;
                    let mut unsent = Vec::new();
                    let mut first_err: Option<ClickHouseError> = None;

                    let mut iter = batches.into_iter();
                    for batch in iter.by_ref() {
                        let Ok(_permit) = sem.acquire().await else {
                            unsent.push(WalRecord {
                                table: batch.table,
                                payload: batch.payload,
                            });
                            first_err = Some(ClickHouseError::Protocol(
                                "WAL flush semaphore closed".to_string(),
                            ));
                            break;
                        };
                        let source_records = batch.source_records;
                        let rec = WalRecord {
                            table: batch.table,
                            payload: batch.payload,
                        };
                        let flushing = FlushedBatch::start(&rec);
                        let delivered = self.deliver_wal_record(wal, rec, on_flushed).await;
                        flushing.finish(&delivered);
                        match delivered {
                            Ok(RecordDelivery::Flushed) => {
                                flushed_recs = flushed_recs.saturating_add(source_records);
                                inserts_done = inserts_done.saturating_add(1);
                            }
                            Ok(RecordDelivery::DeadLettered {
                                flushed_chunks,
                                dead_lettered,
                            }) => {
                                if flushed_chunks > 0 {
                                    flushed_recs = flushed_recs.saturating_add(source_records);
                                    inserts_done = inserts_done.saturating_add(flushed_chunks);
                                }
                                dlq_recs = dlq_recs.saturating_add(dead_lettered);
                            }
                            Err((unsent_rec, err)) => {
                                unsent.push(unsent_rec);
                                first_err = Some(err);
                                break;
                            }
                        }
                    }

                    if first_err.is_some() {
                        for rem in iter {
                            unsent.push(WalRecord {
                                table: rem.table,
                                payload: rem.payload,
                            });
                        }
                    }

                    (flushed_recs, inserts_done, dlq_recs, unsent, first_err)
                }));
            }

            let outcomes = join_all_futures(futures).await;
            let mut remaining = Vec::new();
            let mut transient_err: Option<ClickHouseError> = None;
            let mut segment_dead_lettered = 0usize;
            for (flushed_recs, inserts_done, dlq_recs, unsent, err) in outcomes {
                report.flushed_records = report.flushed_records.saturating_add(flushed_recs);
                report.merged_inserts = report.merged_inserts.saturating_add(inserts_done);
                report.dead_lettered_records =
                    report.dead_lettered_records.saturating_add(dlq_recs);
                segment_dead_lettered = segment_dead_lettered.saturating_add(dlq_recs);
                remaining.extend(unsent);
                if transient_err.is_none() {
                    transient_err = err;
                }
            }
            // What was dead-lettered of the segment was received from about when it was begun.
            if segment_dead_lettered > 0 {
                let begun = wal.segment_begun_at(seg_id).unwrap_or_else(SystemTime::now);
                report.dead_lettered_since = Some(
                    report
                        .dead_lettered_since
                        .map_or(begun, |since| since.min(begun)),
                );
            }

            if let Some(err) = transient_err {
                // Keep only unsent records in this sealed segment so already-delivered
                // tables/records are never re-sent on the next retry.
                wal.rewrite_sealed_segment(seg_id, &remaining)?;
                return Err(err);
            }

            if wal.compact_sealed_segment(seg_id)? {
                report.compacted_segments += 1;
            }
        }

        Ok(report)
    }

    /// Flushes all pending WAL segments to ClickHouse and compacts acknowledged segments.
    pub async fn flush_wal(&self, wal: &LocalDiskWal) -> Result<usize, ClickHouseError> {
        Ok(self.flush_wal_detailed(wal).await?.flushed_records)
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

/// The rows of a JSONEachRow body: its lines that hold anything.
pub(crate) fn ndjson_row_count(ndjson: &[u8]) -> usize {
    ndjson
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.trim_ascii().is_empty())
        .count()
}

/// A table as the metrics name it (`db.collection.name`): without its database.
pub fn collection_name(table: &str) -> &str {
    table.rsplit('.').next().unwrap_or(table)
}

/// The write-ahead log's batches this process is writing to ClickHouse now.
static ACTIVE_WAL_INSERTS: AtomicUsize = AtomicUsize::new(0);

/// The write-ahead log's batches this process is writing to ClickHouse now, as Node's fan-in
/// writer counted its inserts in flight (`oneuptime.telemetry.fanin.active_inserts`).
pub fn active_wal_inserts() -> usize {
    ACTIVE_WAL_INSERTS.load(Ordering::Relaxed)
}

/// One batch the write-ahead log hands on, to ClickHouse or to the telemetry writer, counted
/// as Node's fan-in writer counted each flush (`dispatchInsert`): its rows and bytes, and by its
/// outcome how many and how long. One that failed for a while is written again later: a retry.
/// It is in flight ([`active_wal_inserts`]) until it is finished, or dropped unfinished.
struct FlushedBatch {
    table: String,
    started: Instant,
}

impl FlushedBatch {
    fn start(record: &WalRecord) -> Self {
        let collection = [("db.collection.name", collection_name(&record.table))];
        telemetry_ingest::FANIN_BATCH_ROWS
            .record(ndjson_row_count(&record.payload) as f64, &collection);
        if !record.payload.is_empty() {
            telemetry_ingest::FANIN_BATCH_BYTES.record(record.payload.len() as f64, &collection);
        }
        ACTIVE_WAL_INSERTS.fetch_add(1, Ordering::Relaxed);
        Self {
            table: record.table.clone(),
            started: Instant::now(),
        }
    }

    fn finish(self, delivered: &Result<RecordDelivery, (WalRecord, ClickHouseError)>) {
        let collection = collection_name(&self.table);
        let outcome = match delivered {
            Ok(RecordDelivery::Flushed) => "success",
            _ => "failure",
        };
        let attributes = [("db.collection.name", collection), ("outcome", outcome)];
        telemetry_ingest::FANIN_FLUSH_COUNT.add(1.0, &attributes);
        telemetry_ingest::FANIN_FLUSH_DURATION
            .record(self.started.elapsed().as_secs_f64() * 1000.0, &attributes);
        if delivered.is_err() {
            telemetry_ingest::FANIN_RETRY_COUNT.add(1.0, &[("db.collection.name", collection)]);
        }
    }
}

impl Drop for FlushedBatch {
    fn drop(&mut self) {
        ACTIVE_WAL_INSERTS.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n1\n")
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
            "insert HTTP 404 Not Found: Code: 60. DB::Exception: Unknown table (UNKNOWN_TABLE)"
                .into()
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
        let rows = match client
            .query_with_settings("SELECT 1 AS ok", &[])
            .await
        {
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
            .query_with_settings(
                "SELECT sleep(3)",
                &[("max_execution_time", "1")],
            )
            .await;
        assert!(matches!(timed_out, Err(ClickHouseError::Timeout(_))));
        assert!(
            db_metrics::TIMEOUT_COUNT.sum_of(&[
                ("db.system.name", "clickhouse"),
                ("reason", "max_execution_time"),
            ]) >= timeout_before + 1.0
        );
    }
}
