//! Data Observability table-health collection on the probe
//! (`packages/Probe/Jobs/DataObservability/CollectTableHealth.ts`,
//! `Common/Server/Utils/DataObservability/DataObservabilityProbeCollect.ts`,
//! `TableHealthCollector.ts`, `TableHealthTarget.ts`, `ClickHouseHttpApi.ts`,
//! and `DataCheckResults.ts` at `9d77202ce4e`).
//!
//! 1. Claims due self-managed data stores via `POST /probe/data-observability/work`.
//!    The server sends only `probeConnectionVariable` (never a connection string).
//! 2. Validates the environment variable name against strict allowlist rules and reads
//!    the connection string from the probe's own environment.
//! 3. Reads ONLY catalog metadata (tables, views, columns, row counts, byte sizes,
//!    write/read counters, view/query lineage) plus optional server-planned read-only
//!    aggregate checks and freshness column reads. Never reads table rows for catalog
//!    discovery, and masks any check failing-row sample before it leaves the probe.
//! 4. Reports a [`DataObservabilityProbeResultReport`] to
//!    `POST /probe/data-observability/result`, scrubbing all connection string secrets
//!    from any warning or error message and never sending credentials.

use crate::trusted_ca::TrustedCas;
use base64::Engine as _;
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, Utc};
use ou_data_classifier::data_type_catalog::{built_in_data_type, DataTypeInfo};
use ou_data_classifier::field_name_hints::hinted_data_type_ids;
use ou_data_classifier::js::JsString;
use ou_data_classifier::masking::mask_value;
use ou_database_agent::catalog::{
    is_busy, is_busy_at_share, read_mysql_catalog, read_postgres_catalog, read_view_lineage_of,
    CatalogRead, ViewLineage,
};
use ou_database_agent::check_types::{
    asset_kind, ALL_DATA_CHECK_TYPES, MAX_ACCEPTED_VALUES, MAX_FAILING_ROWS,
};
use ou_database_agent::js::{
    is_js_uuid, is_js_white_space, js_number, js_string_to_number, js_trim, utf16_len, utf16_prefix,
};
use ou_database_agent::rows::{
    assemble_tables, filter_lineage, is_table_excluded, read_check_rows, read_column_row,
    read_count, read_exclusions, read_freshness_age, Cell, CheckValue, ColumnRow, RawTable, Row,
};
use ou_database_agent::session::{
    Param, ReadOnlySession, SessionError, APPLICATION_NAME, CONNECT_TIMEOUT, LOCK_TIMEOUT,
    STATEMENT_TIMEOUT,
};
use ou_database_agent::statements::{catalog_key, postgres_view_lineage_sql};
use ou_database_agent::work::{
    DatabaseAgentLineageEdge, DatabaseAgentTable, DATABASE_AGENT_MAX_CUSTOM_SQL_LENGTH,
    VIEW_DEFINITION_SOURCE,
};
use percent_encoding::percent_decode_str;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::mysql::MySqlConnectOptions;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgRow, PgValueFormat};
use sqlx::{
    AssertSqlSafe, Column as _, ConnectOptions as _, Connection as _, Executor as _, Row as _,
    TypeInfo as _, ValueRef as _,
};
use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::time::Duration;
use tiberius::{
    AuthMethod, Client as TdsClient, ColumnData, Config as TdsConfig, EncryptionLevel, FromSql,
    Query as TdsQuery,
};
use tokio::net::TcpStream;
use tokio_util::compat::TokioAsyncWriteCompatExt;
use url::Url;

/// Maximum tables collected in a single catalog snapshot (`MAX_TABLES_PER_COLLECTION`).
pub const MAX_TABLES_PER_COLLECTION: usize = 5_000;
/// Maximum columns collected in a single catalog snapshot (`MAX_COLUMNS_PER_COLLECTION`).
pub const MAX_COLUMNS_PER_COLLECTION: usize = 200_000;
/// Maximum identifier length kept (`MAX_IDENTIFIER_LENGTH`).
pub const MAX_IDENTIFIER_LENGTH: usize = 240;
/// Maximum warnings kept in one snapshot (`MAX_COLLECTION_WARNINGS`).
pub const MAX_COLLECTION_WARNINGS: usize = 20;
/// Maximum lineage edges kept in one snapshot (`MAX_LINEAGE_EDGES_PER_COLLECTION`).
pub const MAX_LINEAGE_EDGES_PER_COLLECTION: usize = 5_000;
/// Maximum `seenBy` string length on a query-history lineage edge (`MAX_SEEN_BY_LENGTH`).
pub const MAX_SEEN_BY_LENGTH: usize = 100;
/// Maximum query history lookback in seconds (7 days, `MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS`).
pub const MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS: u64 = 7 * 24 * 60 * 60;
/// Maximum exclusions accepted on one work item (`MAX_EXCLUSIONS`).
pub const MAX_EXCLUSIONS: usize = 200;
/// Maximum planned checks / freshness reads accepted on one work item (`MAX_CHECKS_PER_WORK`).
pub const MAX_CHECKS_PER_WORK: usize = 50;
/// Maximum SQL statement length for a planned check (`MAX_CHECK_SQL_LENGTH`).
pub const MAX_CHECK_SQL_LENGTH: usize = DATABASE_AGENT_MAX_CUSTOM_SQL_LENGTH + 200;
/// Maximum check error message length (`MAX_CHECK_ERROR_LENGTH`).
pub const MAX_CHECK_ERROR_LENGTH: usize = 500;
/// Maximum top-level collection error length (`MAX_ERROR_LENGTH`).
pub const MAX_ERROR_LENGTH: usize = 1_000;
/// Maximum value length kept per failing-row cell (`MAX_FAILING_ROW_VALUE_LENGTH`).
pub const MAX_FAILING_ROW_VALUE_LENGTH: usize = 200;
/// Maximum columns kept per failing-row sample (`MAX_FAILING_ROW_COLUMNS`).
pub const MAX_FAILING_ROW_COLUMNS: usize = 30;
/// Maximum ClickHouse statement timeout in seconds (`CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS`).
pub const CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS: u64 = 30;
/// Maximum environment variable name length accepted for connection strings.
pub const MAX_CONNECTION_VARIABLE_LENGTH: usize = 64;

/// Exact warning emitted when connected to a PostgreSQL or SQL Server read replica.
pub const READ_REPLICA_WARNING: &str = "This is a read replica. It does not count the writes it replays, or the reads on its primary, so a table's last change comes from its rows and size, and its reads are left out. Connect the primary to count both.";

/// Exact warning emitted when `waitWhenBusy` skips checks because the database is busy.
pub const BUSY_DATABASE_WARNING: &str =
    "The database looked busy, so the checks that were due wait for the next collection.";

/// Lineage source for query-history derived edges (`DataAssetLineageSource.QueryHistory`).
pub const QUERY_HISTORY_SOURCE: &str = "Query History";

/// Data Observability engines recognized on the wire (`DATA_OBSERVABILITY_ENGINES`).
pub const DATA_OBSERVABILITY_ENGINES: &[&str] = &[
    "postgresql",
    "mysql",
    "sqlserver",
    "redshift",
    "snowflake",
    "bigquery",
    "clickhouse",
    "databricks",
    "athena",
    "oracle",
    "mongodb",
    "dataverse",
];

/// Reserved probe/runtime prefixes that Data Security & Data Observability may never read.
const RESERVED_ENV_PREFIXES: &[&str] = &[
    "PROBE_",
    "ONEUPTIME_",
    "REGISTER_PROBE_",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NODE_",
];

/// Exact forbidden environment variable names matching `DataSecurityProbeScan.ts`.
const RESERVED_ENV_NAMES: &[&str] = &["REGISTER_PROBE_KEY", "ONEUPTIME_SECRET"];

/// Validates that a server-provided environment variable name is strictly safe to read
/// (`isValidProbeConnectionVariable` in `DataSecurityProbeScan.ts` plus probe-runtime guards).
///
/// Rules:
/// - Matches `^[A-Z_][A-Z0-9_]{0,63}$` (1..=64 ASCII uppercase / digits / underscores).
/// - Must not be `PROBE_*`, `REGISTER_PROBE_*`, `ONEUPTIME_*`, `HTTP_PROXY*`, `HTTPS_PROXY*`,
///   `NODE_*`, `REGISTER_PROBE_KEY`, or `ONEUPTIME_SECRET`.
pub fn is_valid_probe_connection_variable(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_CONNECTION_VARIABLE_LENGTH {
        return false;
    }
    let bytes = name.as_bytes();
    if !(bytes[0].is_ascii_uppercase() || bytes[0] == b'_') {
        return false;
    }
    if !bytes[1..]
        .iter()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
    {
        return false;
    }
    if RESERVED_ENV_NAMES.contains(&name) {
        return false;
    }
    !RESERVED_ENV_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Maps a `DataStoreKind` string to its Data Observability collector engine
/// (`getCollectorEngineOfKind` in `DataObservabilityEngines.ts`).
pub fn collector_engine_of_kind(kind: Option<&str>) -> Option<&'static str> {
    let raw = kind?.trim();
    match raw {
        "PostgreSQL" => Some("postgresql"),
        "MySQL" => Some("mysql"),
        "SQL Server" => Some("sqlserver"),
        "AWS Redshift Cluster" => Some("redshift"),
        "Snowflake" => Some("snowflake"),
        "Google BigQuery Dataset" => Some("bigquery"),
        "ClickHouse" => Some("clickhouse"),
        "Databricks" => Some("databricks"),
        "Amazon Athena" => Some("athena"),
        "Oracle" => Some("oracle"),
        "MongoDB" => Some("mongodb"),
        "Microsoft Dataverse" => Some("dataverse"),
        other => match other.to_ascii_lowercase().as_str() {
            "postgresql" | "postgres" => Some("postgresql"),
            "mysql" | "mariadb" => Some("mysql"),
            "sqlserver" | "mssql" | "sql server" => Some("sqlserver"),
            "redshift" | "aws redshift cluster" => Some("redshift"),
            "clickhouse" => Some("clickhouse"),
            "snowflake" => Some("snowflake"),
            "bigquery" | "google bigquery dataset" => Some("bigquery"),
            "databricks" => Some("databricks"),
            "athena" | "amazon athena" => Some("athena"),
            "oracle" | "oracledb" => Some("oracle"),
            "mongodb" => Some("mongodb"),
            "dataverse" | "microsoft dataverse" => Some("dataverse"),
            _ => None,
        },
    }
}

/// Infers a collector engine from a connection string scheme when neither `engine` nor `kind`
/// was supplied by an older/minimal server work item.
pub fn infer_engine_from_connection_string(connection_string: &str) -> Option<&'static str> {
    let lower = connection_string.trim().to_ascii_lowercase();
    if lower.starts_with("postgres://") || lower.starts_with("postgresql://") {
        return Some("postgresql");
    }
    if lower.starts_with("mysql://") || lower.starts_with("mariadb://") {
        return Some("mysql");
    }
    if lower.starts_with("redshift://") {
        return Some("redshift");
    }
    if lower.starts_with("mssql://")
        || lower.starts_with("sqlserver://")
        || lower.starts_with("jdbc:sqlserver://")
        || lower.starts_with("jdbc:mssql://")
        || (lower.contains("server=")
            && (lower.contains("database=")
                || lower.contains("uid=")
                || lower.contains("user id=")))
    {
        return Some("sqlserver");
    }
    if lower.starts_with("clickhouse://")
        || lower.starts_with("clickhouses://")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
    {
        return Some("clickhouse");
    }
    if lower.contains("host=") && lower.contains("dbname=") {
        return Some("postgresql");
    }
    None
}

/// Returns true when `engine` is one of [`DATA_OBSERVABILITY_ENGINES`].
pub fn is_collector_engine(engine: &str) -> bool {
    DATA_OBSERVABILITY_ENGINES.contains(&engine)
}

/// Extracts every secret from a connection string so warnings and error messages can never leak
/// credentials (`getConnectionSecrets` in `DatabaseSampler.ts`):
/// - the whole connection string
/// - URL password (raw and percent-decoded) and `user:password`
/// - semicolon `Password=`, `Pwd=`, `ClientSecret=`, `Secret=` values (unquoted)
/// - JSON credential values (depth <= 3, raw and JSON-escaped)
///
/// Minimum UTF-16 length 3, sorted longest first.
pub fn connection_secrets(connection_string: &str) -> Vec<String> {
    let mut secrets: Vec<String> = vec![connection_string.to_string()];
    let mut add = |secret: String| {
        if !secrets.contains(&secret) {
            secrets.push(secret);
        }
    };

    let normalized = {
        let lower = connection_string.to_ascii_lowercase();
        [
            "jdbc:mssql://",
            "jdbc:sqlserver://",
            "mssql://",
            "sqlserver://",
        ]
        .iter()
        .find(|scheme| lower.starts_with(*scheme))
        .map_or_else(
            || connection_string.to_string(),
            |scheme| format!("mssql://{}", &connection_string[scheme.len()..]),
        )
    };

    match Url::parse(&normalized) {
        Ok(parsed) => {
            if let Some(password) = parsed.password().filter(|p| !p.is_empty()) {
                add(password.to_string());
                if let Some(decoded) = percent_decode(password) {
                    add(decoded);
                }
                add(format!("{}:{password}", parsed.username()));
            }
        }
        Err(_) => {
            if let Some((user, password)) = url_user_info(connection_string) {
                if !password.is_empty() {
                    add(password.to_string());
                    add(format!("{user}:{password}"));
                    if let Some(decoded) = percent_decode(password) {
                        add(decoded);
                    }
                }
            }
        }
    }

    for pair in connection_string.split(';') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if matches!(key.as_str(), "password" | "pwd" | "clientsecret" | "secret") {
            let value = value.trim();
            let unquoted = ['"', '\'']
                .iter()
                .find_map(|quote| {
                    value
                        .strip_prefix(*quote)
                        .and_then(|rest| rest.strip_suffix(*quote))
                })
                .unwrap_or(value);
            add(unquoted.to_string());
        }
    }

    if js_trim(connection_string).starts_with('{') {
        if let Ok(value) = serde_json::from_str::<Value>(connection_string) {
            add_json_secrets(&value, &mut add, 0);
        }
    }

    secrets.retain(|secret| utf16_len(secret) >= 3);
    secrets.sort_by_key(|secret| std::cmp::Reverse(utf16_len(secret)));
    secrets
}

fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    ["pass", "pwd", "secret", "token", "key", "credential"]
        .iter()
        .any(|word| lower.contains(word))
}

fn add_json_secrets(value: &Value, add: &mut dyn FnMut(String), depth: usize) {
    if depth > 3 {
        return;
    }
    match value {
        Value::Object(fields) => {
            for (key, item) in fields {
                match item {
                    Value::String(text) if is_secret_key(key) => {
                        add(text.clone());
                        if let Ok(quoted) = serde_json::to_string(text) {
                            if let Some(inside) =
                                quoted.strip_prefix('"').and_then(|q| q.strip_suffix('"'))
                            {
                                add(inside.to_string());
                            }
                        }
                    }
                    Value::Object(_) | Value::Array(_) => add_json_secrets(item, add, depth + 1),
                    _ => {}
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                if matches!(item, Value::Object(_) | Value::Array(_)) {
                    add_json_secrets(item, add, depth + 1);
                }
            }
        }
        _ => {}
    }
}

fn percent_decode(text: &str) -> Option<String> {
    percent_decode_str(text)
        .decode_utf8()
        .ok()
        .map(std::borrow::Cow::into_owned)
}

fn url_user_info(value: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = value.split_once("://")?;
    let mut chars = scheme.chars();
    if !chars.next()?.is_ascii_alphabetic()
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    {
        return None;
    }
    let at = rest.find('@')?;
    let info = &rest[..at];
    if info.contains('/') {
        return None;
    }
    let (user, password) = info.split_once(':')?;
    if user.contains(':') || user.contains('@') || password.contains('@') {
        return None;
    }
    Some((user, password))
}

/// Scrubs all secrets from an error or warning message, keeps only the first line, and truncates
/// to 300 UTF-16 code units (`sanitizeErrorMessage` in `DatabaseSampler.ts`).
pub fn sanitize_error_message(message: &str, secrets: &[String]) -> String {
    let mut text = message.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            text = text.replace(secret.as_str(), "****");
        }
    }
    let first_line = text.split('\n').next().unwrap_or_default();
    utf16_prefix(first_line, 300).to_string()
}

/// The database read by a collection: its name, host, and port — never a username or password
/// (`TableHealthTarget` in `TableHealthTarget.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableHealthTarget {
    /// Database name (`db.namespace`).
    pub database_name: Option<String>,
    /// Database host (`server.address`).
    pub host: Option<String>,
    /// Database port (`server.port`).
    pub port: Option<u16>,
}

fn read_target_name(value: Option<&str>) -> Option<String> {
    let name = js_trim(value?);
    (!name.is_empty()
        && utf16_len(name) <= MAX_IDENTIFIER_LENGTH
        && !name
            .chars()
            .any(|c| is_js_white_space(c) || matches!(c, '/' | '?' | '#' | '@')))
    .then(|| name.to_string())
}

fn read_target_port(value: Option<&str>) -> Option<u16> {
    let number = js_string_to_number(value?);
    (number.is_finite() && number.fract() == 0.0 && number > 0.0 && number < 65536.0)
        .then_some(number as u16)
}

fn is_url_scheme(value: &str) -> bool {
    let Some((scheme, _)) = value.split_once("://") else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

fn libpq_pairs(value: &str) -> HashMap<String, String> {
    let mut pairs = HashMap::new();
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
            i += 1;
        }
        if i == start {
            i += 1;
            continue;
        }
        let key: String = chars[start..i].iter().collect::<String>().to_lowercase();
        let mut j = i;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        if chars.get(j) != Some(&'=') {
            continue;
        }
        j += 1;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        let mut raw = String::new();
        if chars.get(j) == Some(&'\'') {
            j += 1;
            while j < chars.len() && chars[j] != '\'' {
                if chars[j] == '\\' && j + 1 < chars.len() {
                    j += 1;
                }
                raw.push(chars[j]);
                j += 1;
            }
            j += 1;
        } else {
            while j < chars.len() && !chars[j].is_whitespace() {
                raw.push(chars[j]);
                j += 1;
            }
        }
        pairs.insert(key, raw);
        i = j;
    }
    pairs
}

/// Extracts `TableHealthTarget` (`databaseName`, `host`, `port`) from a connection string without
/// ever including credentials (`readConnectionTarget` in `TableHealthTarget.ts`).
pub fn read_connection_target(engine: &str, connection_string: &str) -> Option<TableHealthTarget> {
    let value = connection_string.trim();
    if value.is_empty() {
        return None;
    }

    if engine == "clickhouse" {
        let ch = read_clickhouse_connection(value).ok()?;
        return Some(TableHealthTarget {
            database_name: read_target_name(ch.database.as_deref()),
            host: read_target_name(Some(&ch.host)),
            port: Some(ch.port),
        });
    }

    if engine == "sqlserver" {
        let parsed = parse_sql_server_connection_string(value).ok()?;
        let host = parsed.server.split('\\').next().unwrap_or_default();
        return Some(TableHealthTarget {
            database_name: read_target_name(parsed.database.as_deref()),
            host: read_target_name(Some(host)),
            port: Some(parsed.port),
        });
    }

    if is_url_scheme(value) {
        let url = Url::parse(value).ok()?;
        let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let path_db = url
            .path()
            .trim_start_matches('/')
            .split('/')
            .next()
            .and_then(percent_decode)
            .unwrap_or_default();
        let database = if path_db.is_empty() {
            params.get("dbname").cloned().unwrap_or_default()
        } else {
            path_db
        };
        let host = url
            .host_str()
            .and_then(percent_decode)
            .filter(|h| !h.is_empty())
            .or_else(|| params.get("host").cloned())
            .unwrap_or_default();
        let port = url
            .port()
            .map(|p| p.to_string())
            .or_else(|| params.get("port").cloned());
        return Some(TableHealthTarget {
            database_name: read_target_name(Some(&database)),
            host: read_target_name(Some(&host)),
            port: read_target_port(port.as_deref()),
        });
    }

    if engine == "postgresql" {
        let pairs = libpq_pairs(value);
        return Some(TableHealthTarget {
            database_name: read_target_name(pairs.get("dbname").map(String::as_str)),
            host: read_target_name(pairs.get("host").map(String::as_str)),
            port: read_target_port(pairs.get("port").map(String::as_str)),
        });
    }

    None
}

/// Limits on how much data a check may scan (`DataCheckLimits`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataCheckLimits {
    /// Maximum bytes billed/scanned if supported by the engine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_bytes_scanned: Option<u64>,
}

/// Server-planned failing-row sample query with column-masking metadata (`PlannedDataCheck.sample`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedCheckSample {
    /// Read-only SELECT returning failing rows.
    pub sql: String,
    /// Bound string parameters.
    pub params: Vec<String>,
    /// Columns already known to hold sensitive data, mapped to their dataTypeId.
    pub masked_columns: HashMap<String, String>,
}

/// One server-planned read-only data check (`PlannedDataCheck` in `DataCheckResults.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedDataCheck {
    /// Check UUID.
    pub check_id: String,
    /// Check type (`DataCheckType`).
    #[serde(rename = "type")]
    pub check_type: String,
    /// Whether the query returns `(segment, value)` pairs.
    pub is_segmented: bool,
    /// Read-only aggregate SQL built by the control plane.
    pub sql: String,
    /// Bound string parameters.
    pub params: Vec<String>,
    /// Optional scan limits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<DataCheckLimits>,
    /// Optional failing-row sample query.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample: Option<PlannedCheckSample>,
}

/// One server-planned freshness column read (`PlannedFreshnessRead` in `DataCheckResults.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedFreshnessRead {
    /// Table key (`"schema.table"` or `"table"`).
    pub table_key: String,
    /// Optional SQL returning a single row with column `value`; `None` means "change time comes
    /// from column, not read this tick".
    pub sql: Option<String>,
    /// Bound string parameters.
    pub params: Vec<String>,
    /// Optional scan limits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<DataCheckLimits>,
}

/// One Data Observability store work item returned by `POST /probe/data-observability/work`
/// (`DataObservabilityProbeStoreWork` in `DataObservabilityProbeCollect.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataObservabilityProbeStoreWork {
    /// Store ID.
    pub data_store_id: String,
    /// Collector engine (`postgresql`, `mysql`, `sqlserver`, `redshift`, `clickhouse`, ...).
    /// `None` only when a minimal control-plane payload omitted both `engine` and `kind` —
    /// inferred from the connection string when present.
    pub engine: Option<String>,
    /// Name of the probe environment variable holding the connection string.
    pub probe_connection_variable: String,
    /// Maximum tables to read (capped at [`MAX_TABLES_PER_COLLECTION`]).
    pub max_tables: usize,
    /// Maximum columns to read (capped at [`MAX_COLUMNS_PER_COLLECTION`]).
    pub max_columns: usize,
    /// Table / schema exclusions (capped at [`MAX_EXCLUSIONS`]).
    pub exclusions: Vec<String>,
    /// Due data checks planned by the control plane (capped at [`MAX_CHECKS_PER_WORK`]).
    pub checks: Vec<PlannedDataCheck>,
    /// Due freshness column reads planned by the control plane (capped at [`MAX_CHECKS_PER_WORK`]).
    pub freshness_reads: Vec<PlannedFreshnessRead>,
    /// Skip checks & freshness reads when the database is busy.
    pub wait_when_busy: bool,
    /// Query history lookback in seconds (0 skips lineage).
    pub query_history_lookback_in_seconds: u64,
}

/// One check segment value (`DataCheckSegmentValue`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataCheckSegmentValue {
    /// Segment text, or `None` for unsegmented checks.
    pub segment: Option<String>,
    /// Finite numeric value.
    pub value: f64,
}

impl From<CheckValue> for DataCheckSegmentValue {
    fn from(v: CheckValue) -> Self {
        Self {
            segment: v.segment,
            value: v.value,
        }
    }
}

/// Result of running one planned data check (`DataCheckRunResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataCheckRunResult {
    /// Check UUID.
    pub check_id: String,
    /// Values read by the check.
    pub values: Vec<DataCheckSegmentValue>,
    /// Sanitized error if the check failed.
    pub error: Option<String>,
    /// Masked failing rows sample when enabled and failures were observed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failing_rows: Option<Vec<Map<String, Value>>>,
    /// Sanitized reason if the check succeeded on a transient restart.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restarted_after: Option<String>,
}

/// One lineage edge in a snapshot (`CollectedLineageEdge`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectedLineageEdge {
    /// `"View Definition"` or `"Query History"`.
    pub source: String,
    /// Upstream database name when cross-database.
    pub upstream_database: Option<String>,
    /// Upstream schema.
    pub upstream_schema: String,
    /// Upstream table.
    pub upstream_table: String,
    /// Downstream schema.
    pub downstream_schema: String,
    /// Downstream table.
    pub downstream_table: String,
    /// Seconds since last observed query (`None` for views).
    pub seconds_since_seen: Option<u64>,
    /// User/account that ran the query (`None` for views).
    pub seen_by: Option<String>,
}

impl From<DatabaseAgentLineageEdge> for CollectedLineageEdge {
    fn from(edge: DatabaseAgentLineageEdge) -> Self {
        Self {
            source: edge.source.to_string(),
            upstream_database: edge.upstream_database,
            upstream_schema: edge.upstream_schema,
            upstream_table: edge.upstream_table,
            downstream_schema: edge.downstream_schema,
            downstream_table: edge.downstream_table,
            seconds_since_seen: edge.seconds_since_seen,
            seen_by: edge.seen_by,
        }
    }
}

/// Full catalog table-health snapshot (`TableHealthSnapshot` in `TableHealthCollector.ts`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableHealthSnapshot {
    /// Engine name (`postgresql`, `mysql`, `sqlserver`, `redshift`, `clickhouse`, ...).
    pub engine: String,
    /// ISO-8601 UTC timestamp when the snapshot was collected.
    pub collected_at: String,
    /// Collected tables and views with columns and statistics.
    pub tables: Vec<DatabaseAgentTable>,
    /// `false` when the table list hit `maxTables`.
    pub is_complete: bool,
    /// Non-fatal warnings (scrubbed of connection secrets).
    pub warnings: Vec<String>,
    /// Target database name, host, and port (never credentials).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<TableHealthTarget>,
    /// How long the engine's read/write counters have counted for.
    pub seconds_since_stats_reset: Option<u64>,
    /// Results of due planned checks (omitted when none ran or skipped due to busy).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_results: Option<Vec<DataCheckRunResult>>,
    /// Lineage edges (views and/or query history).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lineage: Option<Vec<CollectedLineageEdge>>,
    /// Whether every view definition was read without hitting limits or errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_view_lineage_complete: Option<bool>,
}

/// Wire report posted to `POST /probe/data-observability/result`
/// (`DataObservabilityProbeResultReport` in `DataObservabilityProbeCollect.ts`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataObservabilityProbeResultReport {
    /// Store ID.
    pub data_store_id: String,
    /// ISO-8601 UTC timestamp when the probe started collecting this store.
    pub started_at: String,
    /// Catalog snapshot on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<TableHealthSnapshot>,
    /// Sanitized error on failure (never contains credentials).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn bounded_whole_number(value: Option<&Value>, fallback: usize, max: usize) -> usize {
    let number = js_number(value);
    if !number.is_finite() || number <= 0.0 {
        return fallback;
    }
    let floored = number.floor();
    if floored >= max as f64 {
        max
    } else {
        floored as usize
    }
}

fn bounded_u64(value: Option<&Value>, fallback: u64, max: u64) -> u64 {
    let number = js_number(value);
    if !number.is_finite() || number <= 0.0 {
        return fallback;
    }
    let floored = number.floor();
    if floored >= max as f64 {
        max
    } else {
        floored as u64
    }
}

fn read_json_count(value: Option<&Value>) -> Option<u64> {
    let number = js_number(value);
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    let floored = number.floor();
    Some(if floored >= u64::MAX as f64 {
        u64::MAX
    } else {
        floored as u64
    })
}

fn read_planned_sample(value: Option<&Value>) -> Option<PlannedCheckSample> {
    let item = value?.as_object()?;
    let sql = item.get("sql").and_then(Value::as_str)?;
    if sql.is_empty() || utf16_len(sql) > MAX_CHECK_SQL_LENGTH {
        return None;
    }
    let raw_params = item.get("params").and_then(Value::as_array)?;
    if raw_params.len() > MAX_ACCEPTED_VALUES + 1 {
        return None;
    }
    let mut params = Vec::with_capacity(raw_params.len());
    for param in raw_params {
        params.push(param.as_str()?.to_string());
    }
    let mut masked_columns = HashMap::new();
    if let Some(map) = item.get("maskedColumns").and_then(Value::as_object) {
        for (column, data_type) in map {
            if let Some(dt) = data_type.as_str() {
                masked_columns.insert(column.to_lowercase(), dt.to_string());
            }
        }
    }
    Some(PlannedCheckSample {
        sql: sql.to_string(),
        params,
        masked_columns,
    })
}

/// Strictly reads server-planned checks from a work item (`readPlannedChecks`).
pub fn read_planned_checks(value: Option<&Value>) -> Vec<PlannedDataCheck> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut checks = Vec::new();
    for raw in list.iter().take(MAX_CHECKS_PER_WORK) {
        let Some(item) = raw.as_object() else {
            continue;
        };
        let Some(check_id) = item.get("checkId").and_then(Value::as_str) else {
            continue;
        };
        let Some(check_type) = item.get("type").and_then(Value::as_str) else {
            continue;
        };
        let Some(sql) = item.get("sql").and_then(Value::as_str) else {
            continue;
        };
        let Some(raw_params) = item.get("params").and_then(Value::as_array) else {
            continue;
        };
        if !is_js_uuid(check_id)
            || !ALL_DATA_CHECK_TYPES.contains(&check_type)
            || sql.is_empty()
            || utf16_len(sql) > MAX_CHECK_SQL_LENGTH
            || raw_params.len() > MAX_ACCEPTED_VALUES + 1
        {
            continue;
        }
        let mut params = Vec::with_capacity(raw_params.len());
        let mut valid_params = true;
        for param in raw_params {
            if let Some(text) = param.as_str() {
                params.push(text.to_string());
            } else {
                valid_params = false;
                break;
            }
        }
        if !valid_params {
            continue;
        }
        let max_bytes = item
            .get("limits")
            .and_then(Value::as_object)
            .and_then(|l| read_json_count(l.get("maxBytesScanned")))
            .filter(|n| *n > 0);
        checks.push(PlannedDataCheck {
            check_id: check_id.to_string(),
            check_type: check_type.to_string(),
            is_segmented: item.get("isSegmented") == Some(&Value::Bool(true)),
            sql: sql.to_string(),
            params,
            limits: max_bytes.map(|max_bytes_scanned| DataCheckLimits {
                max_bytes_scanned: Some(max_bytes_scanned),
            }),
            sample: read_planned_sample(item.get("sample")),
        });
    }
    checks
}

/// Strictly reads server-planned freshness column reads (`readPlannedFreshnessReads`).
pub fn read_planned_freshness_reads(value: Option<&Value>) -> Vec<PlannedFreshnessRead> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut reads = Vec::new();
    for raw in list.iter().take(MAX_CHECKS_PER_WORK) {
        let Some(item) = raw.as_object() else {
            continue;
        };
        let Some(table_key) = item
            .get("tableKey")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let sql = match item.get("sql") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if utf16_len(text) <= MAX_CHECK_SQL_LENGTH => {
                (!text.is_empty()).then(|| text.clone())
            }
            _ => continue,
        };
        let Some(raw_params) = item.get("params").and_then(Value::as_array) else {
            continue;
        };
        let mut params = Vec::with_capacity(raw_params.len());
        let mut valid_params = true;
        for param in raw_params {
            if let Some(text) = param.as_str() {
                params.push(text.to_string());
            } else {
                valid_params = false;
                break;
            }
        }
        if !valid_params {
            continue;
        }
        let max_bytes = item
            .get("limits")
            .and_then(Value::as_object)
            .and_then(|l| read_json_count(l.get("maxBytesScanned")))
            .filter(|n| *n > 0);
        reads.push(PlannedFreshnessRead {
            table_key: table_key.to_string(),
            sql,
            params,
            limits: max_bytes.map(|max_bytes_scanned| DataCheckLimits {
                max_bytes_scanned: Some(max_bytes_scanned),
            }),
        });
    }
    reads
}

fn extract_connection_variable(item: &Map<String, Value>) -> Option<String> {
    for key in [
        "probeConnectionVariable",
        "connectionEnvironmentVariable",
        "connectionEnvVar",
    ] {
        if let Some(text) = item
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(text.to_string());
        }
    }
    // Preserve explicit empty string on `probeConnectionVariable` so the probe reports an invalid
    // variable error instead of silently dropping the claimed store.
    item.get("probeConnectionVariable")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
}

/// Strictly parses a Data Observability work item from `POST /probe/data-observability/work`
/// (`readProbeCollectWork` in `DataObservabilityProbeCollect.ts`).
///
/// Accepts `engine` directly (Node control plane) and also derives `engine` from `kind` when a
/// Rust `ou-ingest` work response omits `engine`.
pub fn read_probe_collect_work(value: &Value) -> Option<DataObservabilityProbeStoreWork> {
    let item = value.as_object()?;
    let data_store_id = ["dataStoreId", "storeId", "id"].iter().find_map(|key| {
        item.get(*key).and_then(|v| {
            v.as_str()
                .or_else(|| v.get("value").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
    })?;

    let engine = match item.get("engine").and_then(Value::as_str) {
        Some(raw) if is_collector_engine(raw) => Some(raw.to_string()),
        Some(_) => return None,
        None => collector_engine_of_kind(item.get("kind").and_then(Value::as_str))
            .map(ToString::to_string),
    };

    let probe_connection_variable = extract_connection_variable(item)?;

    let exclusions = item
        .get("exclusions")
        .or_else(|| item.get("scanExclusions"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .take(MAX_EXCLUSIONS)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    Some(DataObservabilityProbeStoreWork {
        data_store_id,
        engine,
        probe_connection_variable,
        max_tables: bounded_whole_number(
            item.get("maxTables"),
            MAX_TABLES_PER_COLLECTION,
            MAX_TABLES_PER_COLLECTION,
        ),
        max_columns: bounded_whole_number(
            item.get("maxColumns"),
            MAX_COLUMNS_PER_COLLECTION,
            MAX_COLUMNS_PER_COLLECTION,
        ),
        exclusions,
        checks: read_planned_checks(item.get("checks")),
        freshness_reads: read_planned_freshness_reads(item.get("freshnessReads")),
        wait_when_busy: item.get("waitWhenBusy") == Some(&Value::Bool(true)),
        query_history_lookback_in_seconds: bounded_u64(
            item.get("queryHistoryLookbackInSeconds"),
            0,
            MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS,
        ),
    })
}

fn data_table_key(schema: &str, name: &str) -> String {
    if schema.is_empty() {
        name.to_string()
    } else {
        format!("{schema}.{name}")
    }
}

fn sensitivity_rank(sensitivity: &str) -> i32 {
    match sensitivity {
        "Internal" => 0,
        "Confidential" => 1,
        "Restricted" => 2,
        _ => -1,
    }
}

fn find_data_type_of_column_name(column_name: &str) -> Option<&'static DataTypeInfo> {
    let js_name = JsString::from(column_name);
    let mut best: Option<&'static DataTypeInfo> = None;
    for data_type_id in hinted_data_type_ids(js_name.as_js(), &[]) {
        if let Some(info) = built_in_data_type(&data_type_id) {
            if best.is_none_or(|prev| {
                sensitivity_rank(info.sensitivity) > sensitivity_rank(prev.sensitivity)
            }) {
                best = Some(info);
            }
        }
    }
    best
}

/// Masks a sample of failing rows before they leave the probe (`maskFailingRows`).
pub fn mask_failing_rows(
    rows: &[Row],
    masked_columns: &HashMap<String, String>,
) -> Vec<Map<String, Value>> {
    rows.iter()
        .take(MAX_FAILING_ROWS)
        .map(|row| {
            row.cells
                .iter()
                .take(MAX_FAILING_ROW_COLUMNS)
                .map(|(column, cell)| {
                    let raw = cell.as_text().unwrap_or_default();
                    let bounded = utf16_prefix(&raw, MAX_FAILING_ROW_VALUE_LENGTH).to_string();
                    let mask_type =
                        masked_columns
                            .get(&column.to_lowercase())
                            .cloned()
                            .or_else(|| {
                                find_data_type_of_column_name(column)
                                    .map(|info| info.id.to_string())
                            });
                    let masked = match mask_type {
                        Some(dt) if !bounded.is_empty() => mask_value(&dt, &bounded),
                        _ => bounded,
                    };
                    (column.clone(), Value::String(masked))
                })
                .collect()
        })
        .collect()
}

/// Collects one store for Data Observability and returns the exact wire report. Never panics.
pub async fn collect_store(
    raw_work: &Value,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
    trusted_cas: &TrustedCas,
) -> Option<DataObservabilityProbeResultReport> {
    let work = read_probe_collect_work(raw_work)?;
    Some(collect_parsed_store(&work, env_lookup, trusted_cas).await)
}

/// Collects one already-parsed [`DataObservabilityProbeStoreWork`] item.
pub async fn collect_parsed_store(
    work: &DataObservabilityProbeStoreWork,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
    trusted_cas: &TrustedCas,
) -> DataObservabilityProbeResultReport {
    let started_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let var_name = work.probe_connection_variable.as_str();

    if !is_valid_probe_connection_variable(var_name) {
        return DataObservabilityProbeResultReport {
            data_store_id: work.data_store_id.clone(),
            started_at,
            snapshot: None,
            error: Some(format!(
                "The probe does not read the environment variable \"{}\": name a variable of upper-case letters, digits and underscores that is not one of the probe's own settings.",
                utf16_prefix(var_name, MAX_CONNECTION_VARIABLE_LENGTH),
            )),
        };
    }

    let Some(connection_string) = env_lookup(var_name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    else {
        return DataObservabilityProbeResultReport {
            data_store_id: work.data_store_id.clone(),
            started_at,
            snapshot: None,
            error: Some(format!("The probe has no environment variable {var_name}.")),
        };
    };

    let secrets = connection_secrets(&connection_string);
    let Some(engine) = work
        .engine
        .as_deref()
        .or_else(|| infer_engine_from_connection_string(&connection_string))
    else {
        return DataObservabilityProbeResultReport {
            data_store_id: work.data_store_id.clone(),
            started_at,
            snapshot: None,
            error: Some(
                "Table health collection could not determine the database engine for this store."
                    .to_string(),
            ),
        };
    };

    match collect_table_health(engine, &connection_string, work, trusted_cas).await {
        Ok(snapshot) => DataObservabilityProbeResultReport {
            data_store_id: work.data_store_id.clone(),
            started_at,
            snapshot: Some(snapshot),
            error: None,
        },
        Err(error) => DataObservabilityProbeResultReport {
            data_store_id: work.data_store_id.clone(),
            started_at,
            snapshot: None,
            error: Some(
                utf16_prefix(&sanitize_error_message(&error, &secrets), MAX_ERROR_LENGTH)
                    .to_string(),
            ),
        },
    }
}

async fn collect_table_health(
    engine: &str,
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    trusted_cas: &TrustedCas,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let result = match engine {
        "postgresql" => collect_postgres_or_mysql(true, connection_string, work, &secrets).await,
        "mysql" => collect_postgres_or_mysql(false, connection_string, work, &secrets).await,
        "sqlserver" => collect_sql_server(connection_string, work, &secrets).await,
        "redshift" => collect_redshift(connection_string, work, &secrets).await,
        "clickhouse" => collect_clickhouse(connection_string, work, &secrets, trusted_cas).await,
        other => Err(format!(
            "Table health collection for engine \"{other}\" is not yet supported by the Rust probe."
        )),
    };
    result.map_err(|err| sanitize_error_message(&err, &secrets))
}

fn without_mariadb_scheme(value: &str) -> String {
    let trimmed = value.trim();
    match trimmed.get(..10) {
        Some(prefix) if prefix.eq_ignore_ascii_case("mariadb://") => {
            format!("mysql://{}", &trimmed[10..])
        }
        _ => trimmed.to_string(),
    }
}

fn without_redshift_scheme(value: &str) -> String {
    let trimmed = value.trim();
    match trimmed.get(..11) {
        Some(prefix) if prefix.eq_ignore_ascii_case("redshift://") => {
            format!("postgresql://{}", &trimmed[11..])
        }
        _ => trimmed.to_string(),
    }
}

struct LineageRead {
    edges: Vec<CollectedLineageEdge>,
    is_view_lineage_complete: bool,
    warnings: Vec<String>,
}

impl LineageRead {
    fn empty() -> Self {
        Self {
            edges: Vec::new(),
            is_view_lineage_complete: false,
            warnings: Vec::new(),
        }
    }
}

struct SnapshotInputs<'a> {
    engine: &'a str,
    connection_string: &'a str,
    collected_at: DateTime<Utc>,
    catalog: CatalogRead,
    lineage: Option<LineageRead>,
    check_results: Option<Vec<DataCheckRunResult>>,
    freshness_ages: &'a HashMap<String, Option<u64>>,
    extra_warnings: Vec<String>,
    work: &'a DataObservabilityProbeStoreWork,
    secrets: &'a [String],
}

fn finalize_snapshot(inputs: SnapshotInputs<'_>) -> TableHealthSnapshot {
    let SnapshotInputs {
        engine,
        connection_string,
        collected_at,
        catalog,
        lineage,
        check_results,
        freshness_ages,
        extra_warnings,
        work,
        secrets,
    } = inputs;
    let assembled = assemble_tables(
        catalog.tables,
        catalog.columns,
        work.max_tables,
        work.max_columns,
        &work.exclusions,
        &HashSet::new(),
    );

    let tables = assembled
        .tables
        .into_iter()
        .map(|mut table| {
            let key = data_table_key(&table.schema, &table.name);
            if let Some(age) = freshness_ages.get(&key) {
                table.seconds_since_change = *age;
                table.is_change_time_from_data = Some(true);
            }
            table
        })
        .collect();

    let mut warnings: Vec<String> = Vec::new();
    warnings.extend(catalog.warnings);
    if let Some(ref lin) = lineage {
        warnings.extend(lin.warnings.iter().cloned());
    }
    warnings.extend(extra_warnings);
    warnings.extend(assembled.warnings);
    let warnings: Vec<String> = warnings
        .into_iter()
        .map(|w| sanitize_error_message(&w, secrets))
        .take(MAX_COLLECTION_WARNINGS)
        .collect();

    let excluded = read_exclusions(&work.exclusions);
    let (filtered_lineage, is_view_lineage_complete) = match lineage {
        Some(lin) => {
            let edges: Vec<CollectedLineageEdge> = lin
                .edges
                .into_iter()
                .filter(|edge| {
                    !is_table_excluded(&edge.downstream_schema, &edge.downstream_table, &excluded)
                        && !is_table_excluded(
                            &edge.upstream_schema,
                            &edge.upstream_table,
                            &excluded,
                        )
                })
                .take(MAX_LINEAGE_EDGES_PER_COLLECTION)
                .collect();
            (Some(edges), Some(lin.is_view_lineage_complete))
        }
        None => (None, None),
    };

    TableHealthSnapshot {
        engine: engine.to_string(),
        collected_at: collected_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        tables,
        is_complete: assembled.is_complete,
        warnings,
        target: read_connection_target(engine, connection_string),
        seconds_since_stats_reset: catalog.seconds_since_stats_reset,
        check_results,
        lineage: filtered_lineage,
        is_view_lineage_complete,
    }
}

// ============================================================================
// PostgreSQL & MySQL/MariaDB (reusing `ou-database-agent`)
// ============================================================================

async fn collect_postgres_or_mysql(
    is_postgres: bool,
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
) -> Result<TableHealthSnapshot, String> {
    let mut session = if is_postgres {
        let options =
            PgConnectOptions::from_str(connection_string.trim()).map_err(|e| e.to_string())?;
        ReadOnlySession::open_postgres(options)
            .await
            .map_err(|e| e.to_string())?
    } else {
        let normalized = without_mariadb_scheme(connection_string);
        let options = MySqlConnectOptions::from_str(&normalized).map_err(|e| e.to_string())?;
        ReadOnlySession::open_mysql(options)
            .await
            .map_err(|e| e.to_string())?
    };

    let collected_at = Utc::now();
    let catalog_result = if is_postgres {
        read_postgres_catalog(
            &mut session,
            work.max_tables,
            work.max_columns,
            READ_REPLICA_WARNING,
        )
        .await
    } else {
        read_mysql_catalog(&mut session, work.max_tables, work.max_columns).await
    };

    let catalog = match catalog_result {
        Ok(c) => c,
        Err(err) => {
            session.close().await;
            return Err(err.to_string());
        }
    };

    let lineage = if work.query_history_lookback_in_seconds > 0 {
        let ViewLineage {
            edges,
            is_complete,
            warning,
        } = read_view_lineage_of(&mut session).await;
        let filtered = filter_lineage(edges, &work.exclusions);
        Some(LineageRead {
            edges: filtered.into_iter().map(Into::into).collect(),
            is_view_lineage_complete: is_complete,
            warnings: warning.into_iter().collect(),
        })
    } else {
        None
    };

    let has_reads = !work.checks.is_empty() || !work.freshness_reads.is_empty();
    let waits = has_reads && work.wait_when_busy && is_busy(&mut session).await;
    let mut extra_warnings = Vec::new();
    if waits {
        extra_warnings.push(BUSY_DATABASE_WARNING.to_string());
    }

    let mut check_results = Vec::new();
    if !waits {
        for check in &work.checks {
            let params: Vec<Param> = check.params.iter().cloned().map(Param::Text).collect();
            match session.rows(&check.sql, &params).await {
                Ok(rows) => {
                    let values: Vec<DataCheckSegmentValue> =
                        read_check_rows(&check.check_type, check.is_segmented, &rows)
                            .into_iter()
                            .map(Into::into)
                            .collect();
                    let failing_rows = match &check.sample {
                        None => None,
                        Some(sample) => {
                            if values.iter().any(|v| v.value > 0.0) {
                                let s_params: Vec<Param> =
                                    sample.params.iter().cloned().map(Param::Text).collect();
                                match session.rows(&sample.sql, &s_params).await {
                                    Ok(sample_rows) => Some(mask_failing_rows(
                                        &sample_rows,
                                        &sample.masked_columns,
                                    )),
                                    Err(_) => None,
                                }
                            } else {
                                Some(Vec::new())
                            }
                        }
                    };
                    check_results.push(DataCheckRunResult {
                        check_id: check.check_id.clone(),
                        values,
                        error: None,
                        failing_rows,
                        restarted_after: None,
                    });
                }
                Err(error) => {
                    check_results.push(DataCheckRunResult {
                        check_id: check.check_id.clone(),
                        values: Vec::new(),
                        error: Some(
                            utf16_prefix(
                                &sanitize_error_message(&error.0, secrets),
                                MAX_CHECK_ERROR_LENGTH,
                            )
                            .to_string(),
                        ),
                        failing_rows: None,
                        restarted_after: None,
                    });
                }
            }
        }
    }

    let mut freshness_ages: HashMap<String, Option<u64>> = HashMap::new();
    if !waits {
        for read in &work.freshness_reads {
            let Some(sql) = read.sql.as_deref() else {
                freshness_ages.insert(read.table_key.clone(), None);
                continue;
            };
            let params: Vec<Param> = read.params.iter().cloned().map(Param::Text).collect();
            match session.rows(sql, &params).await {
                Ok(rows) => {
                    let age = rows
                        .first()
                        .and_then(|row| read_freshness_age(row.get("value"), collected_at));
                    freshness_ages.insert(read.table_key.clone(), age);
                }
                Err(error) => {
                    extra_warnings.push(format!(
                        "The freshness column of {} could not be read: {}",
                        read.table_key,
                        utf16_prefix(&error.0, 200),
                    ));
                }
            }
        }
    }

    session.close().await;

    let engine = if is_postgres { "postgresql" } else { "mysql" };
    let reported_checks = (!work.checks.is_empty() && !waits).then_some(check_results);
    Ok(finalize_snapshot(SnapshotInputs {
        engine,
        connection_string,
        collected_at,
        catalog,
        lineage,
        check_results: reported_checks,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

// ============================================================================
// SQL Server (tiberius, read-only intent + LOCK_TIMEOUT + DEADLOCK_PRIORITY LOW)
// ============================================================================

/// Parsed SQL Server connection string (`parseSqlServerConnectionString` in `DatabaseSampler.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSqlServerConfig {
    /// Host or `host\instance`.
    pub server: String,
    /// TCP port (default 1433).
    pub port: u16,
    /// SQL Server username.
    pub user: Option<String>,
    /// SQL Server password.
    pub password: Option<String>,
    /// Database name.
    pub database: Option<String>,
    /// Encrypt TLS connection (defaults to `true`).
    pub encrypt: bool,
    /// Trust server TLS certificate without chain verification (defaults to `false`).
    pub trust_server_certificate: bool,
}

fn strip_sql_server_scheme(trimmed: &str) -> Option<&str> {
    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "jdbc:sqlserver://",
        "jdbc:mssql://",
        "sqlserver://",
        "mssql://",
    ] {
        if lower.starts_with(prefix) {
            return Some(&trimmed[prefix.len()..]);
        }
    }
    None
}

/// Parses SQL Server URL (`mssql://`/`sqlserver://`), JDBC (`jdbc:sqlserver://host:port;...`),
/// or ADO.NET (`Server=host,port;Database=...;User Id=...;Password=...`) connection strings.
pub fn parse_sql_server_connection_string(
    connection_string: &str,
) -> Result<ParsedSqlServerConfig, String> {
    let trimmed = connection_string.trim();
    if trimmed.is_empty() {
        return Err("SQL Server connection string is empty.".to_string());
    }

    if let Some(rest) = strip_sql_server_scheme(trimmed) {
        let semicolon = rest.find(';');
        let has_authority = rest.contains('@')
            && semicolon.is_none_or(|semi| rest.find('@').is_some_and(|at| at < semi));

        if !has_authority {
            // JDBC: host[:port][;key=value]...
            let host_part = semicolon.map_or(rest, |semi| &rest[..semi]);
            let (server, port) = if let Some(colon) = host_part.rfind(':') {
                let port = host_part[colon + 1..].parse::<u16>().unwrap_or(1433);
                (host_part[..colon].to_string(), port)
            } else {
                (host_part.to_string(), 1433)
            };
            let mut pairs = HashMap::new();
            if let Some(semi) = semicolon {
                for pair in rest[semi + 1..].split(';') {
                    if let Some((k, v)) = pair.split_once('=') {
                        pairs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
            }
            return Ok(ParsedSqlServerConfig {
                server,
                port,
                user: pairs.get("user").or_else(|| pairs.get("username")).cloned(),
                password: pairs.get("password").cloned(),
                database: pairs
                    .get("databasename")
                    .or_else(|| pairs.get("database"))
                    .cloned(),
                encrypt: pairs.get("encrypt").map(String::as_str) != Some("false"),
                trust_server_certificate: pairs
                    .get("trustservercertificate")
                    .is_some_and(|v| v.eq_ignore_ascii_case("true")),
            });
        }

        let url = Url::parse(&format!("mssql://{rest}")).map_err(|e| e.to_string())?;
        let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let path_db = percent_decode(url.path().trim_start_matches('/')).unwrap_or_default();
        let database = if !path_db.is_empty() {
            Some(path_db)
        } else {
            params
                .get("database")
                .or_else(|| params.get("databaseName"))
                .filter(|s| !s.is_empty())
                .cloned()
        };
        let user = percent_decode(url.username()).filter(|s| !s.is_empty());
        let password = url
            .password()
            .and_then(percent_decode)
            .filter(|s| !s.is_empty());
        return Ok(ParsedSqlServerConfig {
            server: url.host_str().unwrap_or_default().to_string(),
            port: url.port().unwrap_or(1433),
            user,
            password,
            database,
            encrypt: params.get("encrypt").map(String::as_str) != Some("false"),
            trust_server_certificate: params
                .get("trustServerCertificate")
                .or_else(|| params.get("trustservercertificate"))
                .is_some_and(|v| v.eq_ignore_ascii_case("true")),
        });
    }

    // ADO.NET key=value; pairs.
    let mut pairs = HashMap::new();
    for pair in trimmed.split(';') {
        if let Some((k, v)) = pair.split_once('=') {
            let value = v.trim();
            let unquoted = ['"', '\'']
                .iter()
                .find_map(|q| value.strip_prefix(*q).and_then(|r| r.strip_suffix(*q)))
                .unwrap_or(value);
            pairs.insert(k.trim().to_ascii_lowercase(), unquoted.to_string());
        }
    }
    let raw_server = pairs
        .get("server")
        .or_else(|| pairs.get("data source"))
        .or_else(|| pairs.get("addr"))
        .or_else(|| pairs.get("address"))
        .cloned()
        .ok_or_else(|| "SQL Server connection string is missing Server.".to_string())?;
    let stripped_proto = raw_server
        .strip_prefix("tcp:")
        .or_else(|| raw_server.strip_prefix("TCP:"))
        .unwrap_or(&raw_server);
    let (server, port) = if let Some((h, p)) = stripped_proto.rsplit_once(',') {
        (
            h.trim().to_string(),
            p.trim().parse::<u16>().unwrap_or(1433),
        )
    } else if let Some((h, p)) = stripped_proto.rsplit_once(':') {
        (
            h.trim().to_string(),
            p.trim().parse::<u16>().unwrap_or(1433),
        )
    } else {
        (stripped_proto.trim().to_string(), 1433)
    };
    let encrypt = pairs
        .get("encrypt")
        .map(|v| {
            !matches!(
                v.to_ascii_lowercase().as_str(),
                "false" | "no" | "0" | "off"
            )
        })
        .unwrap_or(true);
    let trust_server_certificate = pairs
        .get("trustservercertificate")
        .or_else(|| pairs.get("trust server certificate"))
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1" | "on"));

    Ok(ParsedSqlServerConfig {
        server,
        port,
        user: pairs
            .get("user id")
            .or_else(|| pairs.get("uid"))
            .or_else(|| pairs.get("user"))
            .cloned(),
        password: pairs.get("password").or_else(|| pairs.get("pwd")).cloned(),
        database: pairs
            .get("database")
            .or_else(|| pairs.get("initial catalog"))
            .cloned(),
        encrypt,
        trust_server_certificate,
    })
}

/// Rewrites Node `mssql` parameter names (`@p0`, `@p1`, ...) to tiberius positional parameters
/// (`@P1`, `@P2`, ...) outside single-quoted string literals.
fn rewrite_mssql_params_to_tiberius(sql: &str, param_count: usize) -> String {
    if param_count == 0 {
        return sql.to_string();
    }
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let mut in_single_quote = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' {
            in_single_quote = !in_single_quote;
            out.push('\'');
            i += 1;
            continue;
        }
        if !in_single_quote
            && b == b'@'
            && i + 2 < bytes.len()
            && (bytes[i + 1] == b'p' || bytes[i + 1] == b'P')
        {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let boundary =
                j == bytes.len() || !(bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_');
            if j > i + 2 && boundary {
                if let Ok(idx) = sql[i + 2..j].parse::<usize>() {
                    if idx < param_count {
                        out.push_str(&format!("@P{}", idx + 1));
                        i = j;
                        continue;
                    }
                }
            }
        }
        let ch = sql[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn tiberius_cell(data: &ColumnData<'static>) -> Cell {
    match data {
        ColumnData::U8(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I16(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I32(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I64(v) => v.map_or(Cell::Null, Cell::Int),
        ColumnData::F32(v) => v.map_or(Cell::Null, |n| Cell::Float(f64::from(n))),
        ColumnData::F64(v) => v.map_or(Cell::Null, Cell::Float),
        ColumnData::Bit(v) => v.map_or(Cell::Null, Cell::Bool),
        ColumnData::String(v) => v.as_ref().map_or(Cell::Null, |s| Cell::Text(s.to_string())),
        ColumnData::Guid(v) => v.map_or(Cell::Null, |g| Cell::Text(g.to_string().to_uppercase())),
        ColumnData::Binary(v) => v.as_ref().map_or(Cell::Null, |b| Cell::Bytes(b.to_vec())),
        ColumnData::Numeric(v) => v.map_or(Cell::Null, |n| Cell::Float(n.into())),
        ColumnData::Xml(v) => v.as_ref().map_or(Cell::Null, |x| Cell::Text(x.to_string())),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            NaiveDateTime::from_sql(data)
                .ok()
                .flatten()
                .map_or(Cell::Null, |dt| Cell::Time(dt.and_utc()))
        }
        ColumnData::Date(_) => NaiveDate::from_sql(data)
            .ok()
            .flatten()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map_or(Cell::Null, |dt| Cell::Time(dt.and_utc())),
        ColumnData::Time(_) => NaiveTime::from_sql(data)
            .ok()
            .flatten()
            .map_or(Cell::Null, |t| {
                Cell::Time(NaiveDateTime::new(NaiveDate::default(), t).and_utc())
            }),
        ColumnData::DateTimeOffset(_) => DateTime::<FixedOffset>::from_sql(data)
            .ok()
            .flatten()
            .map_or(Cell::Null, |dt| Cell::Time(dt.with_timezone(&Utc))),
    }
}

fn tiberius_row(row: &tiberius::Row) -> Row {
    Row {
        cells: row
            .cells()
            .map(|(col, data)| (col.name().to_string(), tiberius_cell(data)))
            .collect(),
    }
}

async fn tiberius_run(
    client: &mut TdsClient<tokio_util::compat::Compat<TcpStream>>,
    sql: &str,
    params: &[Param],
) -> Result<Vec<Row>, String> {
    let rewritten = rewrite_mssql_params_to_tiberius(sql, params.len());
    let prefixed = format!(
        "SET LOCK_TIMEOUT {}; SET DEADLOCK_PRIORITY LOW; {}",
        LOCK_TIMEOUT.as_millis(),
        rewritten
    );
    let fut = async {
        let mut query = TdsQuery::new(prefixed);
        for param in params {
            match param {
                Param::Int(n) => query.bind(*n),
                Param::Text(s) => query.bind(s.as_str()),
            }
        }
        let rows = query.query(client).await?.into_first_result().await?;
        Ok::<Vec<Row>, tiberius::error::Error>(rows.iter().map(tiberius_row).collect())
    };
    match tokio::time::timeout(STATEMENT_TIMEOUT, fut).await {
        Ok(Ok(rows)) => Ok(rows),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("SQL Server statement timed out.".to_string()),
    }
}

fn read_sql_server_kind(cell: &Cell) -> Option<&'static str> {
    match js_trim(&cell.as_text()?).to_uppercase().as_str() {
        "U" => Some(asset_kind::TABLE),
        "V" => Some(asset_kind::VIEW),
        _ => None,
    }
}

async fn collect_sql_server(
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
) -> Result<TableHealthSnapshot, String> {
    let parsed = parse_sql_server_connection_string(connection_string)?;
    let host_only = parsed.server.split('\\').next().unwrap_or(&parsed.server);
    let mut cfg = TdsConfig::new();
    cfg.host(host_only);
    cfg.port(parsed.port);
    if let Some(ref db) = parsed.database {
        if !db.is_empty() {
            cfg.database(db);
        }
    }
    cfg.application_name(APPLICATION_NAME);
    cfg.readonly(true);
    cfg.authentication(AuthMethod::sql_server(
        parsed.user.as_deref().unwrap_or_default(),
        parsed.password.as_deref().unwrap_or_default(),
    ));
    if parsed.encrypt {
        cfg.encryption(EncryptionLevel::Required);
        if parsed.trust_server_certificate {
            cfg.trust_cert();
        }
    } else {
        cfg.encryption(EncryptionLevel::NotSupported);
        cfg.trust_cert();
    }

    let mut client = tokio::time::timeout(CONNECT_TIMEOUT, async {
        let tcp = TcpStream::connect((host_only, parsed.port))
            .await
            .map_err(|e| e.to_string())?;
        tcp.set_nodelay(true).ok();
        TdsClient::connect(cfg, tcp.compat_write())
            .await
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "Connecting to SQL Server timed out.".to_string())??;

    let collected_at = Utc::now();
    let max_tables_param = [Param::Int(
        i64::try_from(work.max_tables).unwrap_or(i64::MAX),
    )];
    let max_columns_param = [Param::Int(
        i64::try_from(work.max_columns).unwrap_or(i64::MAX),
    )];
    let mut warnings = Vec::new();

    let table_rows = tiberius_run(
        &mut client,
        "SELECT TOP (@p0) s.name AS table_schema, o.name AS table_name, o.type AS object_type,
           (SELECT SUM(p.rows) FROM sys.partitions p
             WHERE p.object_id = o.object_id AND p.index_id IN (0, 1)) AS estimated_rows
         FROM sys.objects o
         JOIN sys.schemas s ON s.schema_id = o.schema_id
         WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0
         ORDER BY s.name, o.name",
        &max_tables_param,
    )
    .await?;

    let role_rows = tiberius_run(
        &mut client,
        "SELECT CAST(DATABASEPROPERTYEX(DB_NAME(), 'Updateability') AS nvarchar(20)) AS updateability",
        &[],
    )
    .await?;
    let is_replica = role_rows
        .first()
        .and_then(|r| r.get("updateability").as_text())
        .is_some_and(|v| v == "READ_ONLY");
    if is_replica {
        warnings.push(READ_REPLICA_WARNING.to_string());
    }

    struct SqlServerStats {
        size_in_bytes: Option<u64>,
        seconds_since_change: Option<u64>,
        write_count: Option<u64>,
        read_count: Option<u64>,
        seconds_since_read: Option<u64>,
    }
    let mut stats_map: HashMap<String, SqlServerStats> = HashMap::new();
    match tiberius_run(
        &mut client,
        "SELECT TOP (@p0) s.name AS table_schema, o.name AS table_name,
           (SELECT SUM(ps.reserved_page_count) FROM sys.dm_db_partition_stats ps
             WHERE ps.object_id = o.object_id) * CAST(8192 AS bigint) AS size_bytes,
           (SELECT DATEDIFF(SECOND, MAX(u.last_user_update), GETDATE()) FROM sys.dm_db_index_usage_stats u
             WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS seconds_since_change,
           (SELECT SUM(u.user_updates) FROM sys.dm_db_index_usage_stats u
             WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS write_count,
           (SELECT SUM(u.user_seeks + u.user_scans + u.user_lookups) FROM sys.dm_db_index_usage_stats u
             WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS read_count,
           (SELECT DATEDIFF(SECOND, MAX(r.last_read), GETDATE())
             FROM sys.dm_db_index_usage_stats u
             CROSS APPLY (VALUES (u.last_user_seek), (u.last_user_scan), (u.last_user_lookup)) AS r(last_read)
             WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS seconds_since_read
         FROM sys.objects o
         JOIN sys.schemas s ON s.schema_id = o.schema_id
         WHERE o.type = 'U' AND o.is_ms_shipped = 0
         ORDER BY s.name, o.name",
        &max_tables_param,
    )
    .await
    {
        Ok(stat_rows) => {
            for row in stat_rows {
                let key = catalog_key(
                    &row.get("table_schema").as_text().unwrap_or_default(),
                    &row.get("table_name").as_text().unwrap_or_default(),
                );
                stats_map.insert(
                    key,
                    SqlServerStats {
                        size_in_bytes: read_count(row.get("size_bytes")),
                        seconds_since_change: if is_replica {
                            None
                        } else {
                            read_count(row.get("seconds_since_change"))
                        },
                        write_count: if is_replica {
                            None
                        } else {
                            read_count(row.get("write_count"))
                        },
                        read_count: if is_replica {
                            None
                        } else {
                            read_count(row.get("read_count"))
                        },
                        seconds_since_read: if is_replica {
                            None
                        } else {
                            read_count(row.get("seconds_since_read"))
                        },
                    },
                );
            }
        }
        Err(error) => {
            warnings.push(format!(
                "Sizes and last updates were left out (the login needs VIEW DATABASE STATE): {}",
                utf16_prefix(&error, 200),
            ));
        }
    }

    let mut tables = Vec::new();
    for row in &table_rows {
        let Some(kind) = read_sql_server_kind(row.get("object_type")) else {
            continue;
        };
        let schema = utf16_prefix(
            &row.get("table_schema").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        let name = utf16_prefix(
            &row.get("table_name").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        if name.is_empty() {
            continue;
        }
        let is_table = kind == asset_kind::TABLE;
        let stat = stats_map.get(&catalog_key(&schema, &name));
        tables.push(RawTable {
            schema,
            name,
            kind: kind.to_string(),
            estimated_rows: if is_table {
                read_count(row.get("estimated_rows"))
            } else {
                None
            },
            size_in_bytes: stat.and_then(|s| s.size_in_bytes),
            write_count: stat.and_then(|s| s.write_count),
            seconds_since_change: stat.and_then(|s| s.seconds_since_change),
            read_count: stat.and_then(|s| s.read_count),
            seconds_since_read: stat.and_then(|s| s.seconds_since_read),
            columns: None,
            is_change_time_from_data: None,
        });
    }

    let seconds_since_stats_reset = tiberius_run(
        &mut client,
        "SELECT DATEDIFF(SECOND, sqlserver_start_time, GETDATE()) AS seconds FROM sys.dm_os_sys_info",
        &[],
    )
    .await
    .ok()
    .and_then(|rows| rows.first().and_then(|r| read_count(r.get("seconds"))));

    let column_rows = tiberius_run(
        &mut client,
        "SELECT TOP (@p0) TABLE_SCHEMA AS table_schema, TABLE_NAME AS table_name, COLUMN_NAME AS column_name,
           DATA_TYPE + CASE
             WHEN CHARACTER_MAXIMUM_LENGTH IS NULL THEN ''
             WHEN CHARACTER_MAXIMUM_LENGTH = -1 THEN '(max)'
             ELSE '(' + CAST(CHARACTER_MAXIMUM_LENGTH AS varchar(12)) + ')'
           END AS data_type,
           IS_NULLABLE AS is_nullable, ORDINAL_POSITION AS ordinal_position
         FROM INFORMATION_SCHEMA.COLUMNS
         WHERE TABLE_SCHEMA NOT IN ('sys', 'INFORMATION_SCHEMA')
         ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION",
        &max_columns_param,
    )
    .await?;
    let columns: Vec<ColumnRow> = column_rows.iter().filter_map(read_column_row).collect();

    let lineage = if work.query_history_lookback_in_seconds > 0 {
        let lin_limit = [Param::Int(
            i64::try_from(MAX_LINEAGE_EDGES_PER_COLLECTION).unwrap_or(i64::MAX),
        )];
        match tiberius_run(
            &mut client,
            "SELECT DISTINCT TOP (@p0) vs.name AS downstream_schema, v.name AS downstream_table,
               os.name AS upstream_schema, o.name AS upstream_table
             FROM sys.sql_expression_dependencies d
             JOIN sys.views v ON v.object_id = d.referencing_id
             JOIN sys.schemas vs ON vs.schema_id = v.schema_id
             JOIN sys.objects o ON o.object_id = d.referenced_id
             JOIN sys.schemas os ON os.schema_id = o.schema_id
             WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0 AND v.is_ms_shipped = 0
               AND o.object_id <> v.object_id
             ORDER BY downstream_schema, downstream_table, upstream_schema, upstream_table",
            &lin_limit,
        )
        .await
        {
            Ok(rows) => {
                let edges = read_lineage_rows(&rows, VIEW_DEFINITION_SOURCE);
                Some(LineageRead {
                    edges,
                    is_view_lineage_complete: rows.len() < MAX_LINEAGE_EDGES_PER_COLLECTION,
                    warnings: Vec::new(),
                })
            }
            Err(error) => Some(LineageRead {
                edges: Vec::new(),
                is_view_lineage_complete: false,
                warnings: vec![format!(
                    "The lineage of views was left out (their definitions could not be read): {}",
                    utf16_prefix(&error, 200),
                )],
            }),
        }
    } else {
        None
    };

    let has_reads = !work.checks.is_empty() || !work.freshness_reads.is_empty();
    let waits = if has_reads && work.wait_when_busy {
        tiberius_run(
            &mut client,
            "SELECT SUM(runnable_tasks_count) AS waiting, COUNT(*) AS schedulers
             FROM sys.dm_os_schedulers WHERE status = 'VISIBLE ONLINE'",
            &[],
        )
        .await
        .ok()
        .and_then(|rows| rows.first().cloned())
        .is_some_and(|row| {
            match (
                read_count(row.get("waiting")),
                read_count(row.get("schedulers")),
            ) {
                (Some(waiting), Some(schedulers)) => waiting > schedulers,
                _ => false,
            }
        })
    } else {
        false
    };

    let mut extra_warnings = Vec::new();
    if waits {
        extra_warnings.push(BUSY_DATABASE_WARNING.to_string());
    }

    let mut check_results = Vec::new();
    if !waits {
        for check in &work.checks {
            let params: Vec<Param> = check.params.iter().cloned().map(Param::Text).collect();
            match tiberius_run(&mut client, &check.sql, &params).await {
                Ok(rows) => {
                    let values: Vec<DataCheckSegmentValue> =
                        read_check_rows(&check.check_type, check.is_segmented, &rows)
                            .into_iter()
                            .map(Into::into)
                            .collect();
                    let failing_rows = match &check.sample {
                        None => None,
                        Some(sample) => {
                            if values.iter().any(|v| v.value > 0.0) {
                                let s_params: Vec<Param> =
                                    sample.params.iter().cloned().map(Param::Text).collect();
                                match tiberius_run(&mut client, &sample.sql, &s_params).await {
                                    Ok(sample_rows) => Some(mask_failing_rows(
                                        &sample_rows,
                                        &sample.masked_columns,
                                    )),
                                    Err(_) => None,
                                }
                            } else {
                                Some(Vec::new())
                            }
                        }
                    };
                    check_results.push(DataCheckRunResult {
                        check_id: check.check_id.clone(),
                        values,
                        error: None,
                        failing_rows,
                        restarted_after: None,
                    });
                }
                Err(error) => {
                    check_results.push(DataCheckRunResult {
                        check_id: check.check_id.clone(),
                        values: Vec::new(),
                        error: Some(
                            utf16_prefix(
                                &sanitize_error_message(&error, secrets),
                                MAX_CHECK_ERROR_LENGTH,
                            )
                            .to_string(),
                        ),
                        failing_rows: None,
                        restarted_after: None,
                    });
                }
            }
        }
    }

    let mut freshness_ages = HashMap::new();
    if !waits {
        for read in &work.freshness_reads {
            let Some(sql) = read.sql.as_deref() else {
                freshness_ages.insert(read.table_key.clone(), None);
                continue;
            };
            let params: Vec<Param> = read.params.iter().cloned().map(Param::Text).collect();
            match tiberius_run(&mut client, sql, &params).await {
                Ok(rows) => {
                    let age = rows
                        .first()
                        .and_then(|row| read_freshness_age(row.get("value"), collected_at));
                    freshness_ages.insert(read.table_key.clone(), age);
                }
                Err(error) => {
                    extra_warnings.push(format!(
                        "The freshness column of {} could not be read: {}",
                        read.table_key,
                        utf16_prefix(&error, 200),
                    ));
                }
            }
        }
    }

    let _ = tokio::time::timeout(Duration::from_secs(5), client.close()).await;

    let catalog = CatalogRead {
        tables,
        columns,
        warnings,
        seconds_since_stats_reset,
    };
    let reported_checks = (!work.checks.is_empty() && !waits).then_some(check_results);
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "sqlserver",
        connection_string,
        collected_at,
        catalog,
        lineage,
        check_results: reported_checks,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

// ============================================================================
// Amazon Redshift (PostgreSQL wire protocol with Redshift system views)
// ============================================================================

const REDSHIFT_SCHEMA_FILTER: &str =
    "NOT IN ('pg_catalog', 'information_schema', 'pg_internal', 'pg_automv', 'catalog_history')";

fn pg_row_to_agent_row(row: &PgRow) -> Row {
    Row {
        cells: row
            .columns()
            .iter()
            .enumerate()
            .map(|(idx, col)| {
                let name = col.name().to_string();
                let cell = pg_cell(row, idx, col.type_info().name());
                (name, cell)
            })
            .collect(),
    }
}

fn pg_cell(row: &PgRow, index: usize, type_name: &str) -> Cell {
    let Ok(raw) = row.try_get_raw(index) else {
        return Cell::Null;
    };
    if raw.is_null() {
        return Cell::Null;
    }
    let is_text = raw.format() == PgValueFormat::Text;
    let text = || raw.as_str().ok().map(str::to_string);
    let bytes = || raw.as_bytes().ok();
    match type_name {
        "BOOL" => row.try_get::<bool, _>(index).map_or(Cell::Null, Cell::Bool),
        "INT2" => row
            .try_get::<i16, _>(index)
            .map_or(Cell::Null, |v| Cell::Int(i64::from(v))),
        "INT4" => row
            .try_get::<i32, _>(index)
            .map_or(Cell::Null, |v| Cell::Int(i64::from(v))),
        "INT8" => row.try_get::<i64, _>(index).map_or(Cell::Null, Cell::Int),
        "FLOAT4" => row
            .try_get::<f32, _>(index)
            .map_or(Cell::Null, |v| Cell::Float(f64::from(v))),
        "FLOAT8" => row.try_get::<f64, _>(index).map_or(Cell::Null, Cell::Float),
        "NUMERIC" => if is_text {
            text()
        } else {
            bytes().and_then(ou_database_agent::session::pg_numeric_text)
        }
        .map_or(Cell::Null, Cell::Decimal),
        "TIMESTAMPTZ" => row
            .try_get::<DateTime<Utc>, _>(index)
            .map_or(Cell::Null, Cell::Time),
        "TIMESTAMP" => row
            .try_get::<NaiveDateTime, _>(index)
            .map_or(Cell::Null, |at| Cell::Time(at.and_utc())),
        "DATE" => row
            .try_get::<NaiveDate, _>(index)
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map_or(Cell::Null, |at| Cell::Time(at.and_utc())),
        _ => match bytes() {
            Some(b) => match std::str::from_utf8(b) {
                Ok(t) => Cell::Text(t.to_string()),
                Err(_) => Cell::Bytes(b.to_vec()),
            },
            None => Cell::Null,
        },
    }
}

async fn redshift_rows(
    conn: &mut PgConnection,
    sql: &str,
    params: &[Param],
) -> Result<Vec<Row>, SessionError> {
    let limit = STATEMENT_TIMEOUT + Duration::from_secs(5);
    let fut = async {
        conn.execute(sqlx::raw_sql("BEGIN READ ONLY")).await?;
        let mut query = sqlx::query(AssertSqlSafe(sql.to_string())).persistent(false);
        for param in params {
            query = match param {
                Param::Int(v) => query.bind(*v),
                Param::Text(v) => query.bind(v.clone()),
            };
        }
        let res = query.fetch_all(&mut *conn).await;
        let _ = conn.execute(sqlx::raw_sql("ROLLBACK")).await;
        Ok::<Vec<Row>, sqlx::Error>(res?.iter().map(pg_row_to_agent_row).collect())
    };
    match tokio::time::timeout(limit, fut).await {
        Ok(res) => res.map_err(SessionError::from),
        Err(_) => Err(SessionError("Redshift statement timed out.".to_string())),
    }
}

fn read_redshift_kind(cell: &Cell) -> Option<&'static str> {
    match cell.as_text()?.to_uppercase().as_str() {
        "BASE TABLE" => Some(asset_kind::TABLE),
        "VIEW" => Some(asset_kind::VIEW),
        _ => None,
    }
}

fn read_redshift_size(cell: &Cell) -> Option<u64> {
    read_count(cell).map(|blocks| blocks.saturating_mul(1024 * 1024))
}

fn redshift_tables_sql(with_info: bool) -> String {
    if with_info {
        format!(
            "SELECT t.table_schema, t.table_name, t.table_type,
               i.estimated_visible_rows AS estimated_rows, i.size AS size_blocks
             FROM svv_tables t
             LEFT JOIN svv_table_info i ON i.\"schema\" = t.table_schema AND i.\"table\" = t.table_name
             WHERE t.table_catalog = current_database()
               AND t.table_schema {REDSHIFT_SCHEMA_FILTER}
               AND t.table_schema NOT LIKE 'pg\\_temp\\_%'
               AND t.table_type IN ('BASE TABLE', 'VIEW')
             ORDER BY t.table_schema, t.table_name
             LIMIT $1"
        )
    } else {
        format!(
            "SELECT t.table_schema, t.table_name, t.table_type,
               NULL::bigint AS estimated_rows, NULL::bigint AS size_blocks
             FROM svv_tables t
             WHERE t.table_catalog = current_database()
               AND t.table_schema {REDSHIFT_SCHEMA_FILTER}
               AND t.table_schema NOT LIKE 'pg\\_temp\\_%'
               AND t.table_type IN ('BASE TABLE', 'VIEW')
             ORDER BY t.table_schema, t.table_name
             LIMIT $1"
        )
    }
}

async fn collect_redshift(
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
) -> Result<TableHealthSnapshot, String> {
    let normalized = without_redshift_scheme(connection_string);
    let options = PgConnectOptions::from_str(&normalized)
        .map_err(|e| e.to_string())?
        .application_name(APPLICATION_NAME)
        .statement_cache_capacity(0);

    let mut conn = tokio::time::timeout(CONNECT_TIMEOUT, options.connect())
        .await
        .map_err(|_| "Connecting to Redshift timed out.".to_string())?
        .map_err(|e| SessionError::from(e).to_string())?;

    if let Err(err) = tokio::time::timeout(
        STATEMENT_TIMEOUT,
        conn.execute(sqlx::raw_sql(AssertSqlSafe(format!(
            "SET statement_timeout TO {}",
            STATEMENT_TIMEOUT.as_millis()
        )))),
    )
    .await
    {
        let _ = conn.close().await;
        return Err(format!(
            "Setting Redshift statement_timeout timed out: {err}"
        ));
    }

    let collected_at = Utc::now();
    let max_tables_param = [Param::Int(
        i64::try_from(work.max_tables).unwrap_or(i64::MAX),
    )];
    let max_columns_param = [Param::Int(
        i64::try_from(work.max_columns).unwrap_or(i64::MAX),
    )];
    let mut warnings = Vec::new();

    let table_rows = match redshift_rows(&mut conn, &redshift_tables_sql(true), &max_tables_param)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            warnings.push(format!(
                "Row counts and sizes were left out (svv_table_info needs SYSLOG ACCESS UNRESTRICTED): {}",
                utf16_prefix(&error.0, 200),
            ));
            match redshift_rows(&mut conn, &redshift_tables_sql(false), &max_tables_param).await {
                Ok(rows) => rows,
                Err(e) => {
                    let _ = conn.close().await;
                    return Err(e.to_string());
                }
            }
        }
    };

    let read_last_times = |rows: Result<Vec<Row>, SessionError>| -> Option<HashMap<String, u64>> {
        let rows = rows.ok()?;
        let mut map = HashMap::new();
        for row in rows {
            if let Some(secs) = read_count(row.get("seconds")) {
                let key = catalog_key(
                    &row.get("table_schema").as_text().unwrap_or_default(),
                    &row.get("table_name").as_text().unwrap_or_default(),
                );
                map.insert(key, secs);
            }
        }
        Some(map)
    };

    let writes = read_last_times(
        redshift_rows(
            &mut conn,
            "SELECT n.nspname AS table_schema, c.relname AS table_name,
               DATEDIFF(second, MAX(s.endtime), GETDATE()) AS seconds
             FROM (SELECT tbl, endtime FROM stl_insert UNION ALL SELECT tbl, endtime FROM stl_delete) s
             JOIN pg_class c ON c.oid = s.tbl
             JOIN pg_namespace n ON n.oid = c.relnamespace
             GROUP BY n.nspname, c.relname",
            &[],
        )
        .await,
    );
    let reads = read_last_times(
        redshift_rows(
            &mut conn,
            "SELECT n.nspname AS table_schema, c.relname AS table_name,
               DATEDIFF(second, MAX(s.endtime), GETDATE()) AS seconds
             FROM stl_scan s
             JOIN pg_class c ON c.oid = s.tbl
             JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE s.userid > 1
             GROUP BY n.nspname, c.relname",
            &[],
        )
        .await,
    );
    if writes.is_none() || reads.is_none() {
        warnings.push(
            "Last writes and reads were left out: the stl views need SYSLOG ACCESS UNRESTRICTED."
                .to_string(),
        );
    }

    let mut tables = Vec::new();
    for row in &table_rows {
        let Some(kind) = read_redshift_kind(row.get("table_type")) else {
            continue;
        };
        let schema = utf16_prefix(
            &row.get("table_schema").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        let name = utf16_prefix(
            &row.get("table_name").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        if name.is_empty() {
            continue;
        }
        let is_table = kind == asset_kind::TABLE;
        let key = catalog_key(&schema, &name);
        tables.push(RawTable {
            schema,
            name,
            kind: kind.to_string(),
            estimated_rows: if is_table {
                read_count(row.get("estimated_rows"))
            } else {
                None
            },
            size_in_bytes: if is_table {
                read_redshift_size(row.get("size_blocks"))
            } else {
                None
            },
            write_count: None,
            seconds_since_change: writes.as_ref().and_then(|m| m.get(&key).copied()),
            read_count: None,
            seconds_since_read: reads.as_ref().and_then(|m| m.get(&key).copied()),
            columns: None,
            is_change_time_from_data: None,
        });
    }

    let column_rows = match redshift_rows(
        &mut conn,
        &format!(
            "SELECT table_schema, table_name, column_name, data_type, is_nullable, ordinal_position
             FROM svv_columns
             WHERE table_catalog = current_database()
               AND table_schema {REDSHIFT_SCHEMA_FILTER}
             ORDER BY table_schema, table_name, ordinal_position
             LIMIT $1"
        ),
        &max_columns_param,
    )
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            let _ = conn.close().await;
            return Err(e.to_string());
        }
    };
    let columns: Vec<ColumnRow> = column_rows.iter().filter_map(read_column_row).collect();

    let lineage = if work.query_history_lookback_in_seconds > 0 {
        let lin_limit = [Param::Int(
            i64::try_from(MAX_LINEAGE_EDGES_PER_COLLECTION).unwrap_or(i64::MAX),
        )];
        let view_sql = postgres_view_lineage_sql(REDSHIFT_SCHEMA_FILTER);
        let mut lin = match redshift_rows(&mut conn, &view_sql, &lin_limit).await {
            Ok(rows) => LineageRead {
                edges: read_lineage_rows(&rows, VIEW_DEFINITION_SOURCE),
                is_view_lineage_complete: rows.len() < MAX_LINEAGE_EDGES_PER_COLLECTION,
                warnings: Vec::new(),
            },
            Err(error) => LineageRead {
                edges: Vec::new(),
                is_view_lineage_complete: false,
                warnings: vec![format!(
                    "The lineage of views was left out (their definitions could not be read): {}",
                    utf16_prefix(&error.0, 200),
                )],
            },
        };
        let lookback = work.query_history_lookback_in_seconds;
        let query_sql = format!(
            "SELECT sn.nspname AS upstream_schema, sc.relname AS upstream_table,
               dn.nspname AS downstream_schema, dc.relname AS downstream_table,
               DATEDIFF(second, MAX(w.endtime), GETDATE()) AS seconds_since_seen,
               MAX(TRIM(u.usename)) AS seen_by
             FROM (SELECT query, tbl, MAX(endtime) AS endtime FROM stl_insert
               WHERE endtime > DATEADD(second, -{lookback}, GETDATE())
               GROUP BY query, tbl) w
             JOIN (SELECT DISTINCT query, tbl, userid FROM stl_scan
               WHERE type = 2 AND userid > 1
                 AND endtime > DATEADD(second, -{lookback}, GETDATE())) r
               ON r.query = w.query AND r.tbl <> w.tbl
             JOIN pg_class dc ON dc.oid = w.tbl
             JOIN pg_namespace dn ON dn.oid = dc.relnamespace
             JOIN pg_class sc ON sc.oid = r.tbl
             JOIN pg_namespace sn ON sn.oid = sc.relnamespace
             LEFT JOIN pg_user u ON u.usesysid = r.userid
             WHERE dn.nspname {REDSHIFT_SCHEMA_FILTER}
               AND sn.nspname {REDSHIFT_SCHEMA_FILTER}
               AND dn.nspname NOT LIKE 'pg\\_%'
               AND sn.nspname NOT LIKE 'pg\\_%'
             GROUP BY sn.nspname, sc.relname, dn.nspname, dc.relname
             ORDER BY seconds_since_seen
             LIMIT $1"
        );
        match redshift_rows(&mut conn, &query_sql, &lin_limit).await {
            Ok(rows) => lin
                .edges
                .extend(read_lineage_rows(&rows, QUERY_HISTORY_SOURCE)),
            Err(error) => lin.warnings.push(format!(
                "Lineage from the query log was left out (stl_insert and stl_scan need SYSLOG ACCESS UNRESTRICTED): {}",
                utf16_prefix(&error.0, 200),
            )),
        }
        Some(lin)
    } else {
        None
    };

    let mut extra_warnings = Vec::new();
    let mut check_results = Vec::new();
    for check in &work.checks {
        let params: Vec<Param> = check.params.iter().cloned().map(Param::Text).collect();
        match redshift_rows(&mut conn, &check.sql, &params).await {
            Ok(rows) => {
                let values: Vec<DataCheckSegmentValue> =
                    read_check_rows(&check.check_type, check.is_segmented, &rows)
                        .into_iter()
                        .map(Into::into)
                        .collect();
                let failing_rows = match &check.sample {
                    None => None,
                    Some(sample) => {
                        if values.iter().any(|v| v.value > 0.0) {
                            let s_params: Vec<Param> =
                                sample.params.iter().cloned().map(Param::Text).collect();
                            match redshift_rows(&mut conn, &sample.sql, &s_params).await {
                                Ok(sample_rows) => {
                                    Some(mask_failing_rows(&sample_rows, &sample.masked_columns))
                                }
                                Err(_) => None,
                            }
                        } else {
                            Some(Vec::new())
                        }
                    }
                };
                check_results.push(DataCheckRunResult {
                    check_id: check.check_id.clone(),
                    values,
                    error: None,
                    failing_rows,
                    restarted_after: None,
                });
            }
            Err(error) => {
                check_results.push(DataCheckRunResult {
                    check_id: check.check_id.clone(),
                    values: Vec::new(),
                    error: Some(
                        utf16_prefix(
                            &sanitize_error_message(&error.0, secrets),
                            MAX_CHECK_ERROR_LENGTH,
                        )
                        .to_string(),
                    ),
                    failing_rows: None,
                    restarted_after: None,
                });
            }
        }
    }

    let mut freshness_ages = HashMap::new();
    for read in &work.freshness_reads {
        let Some(sql) = read.sql.as_deref() else {
            freshness_ages.insert(read.table_key.clone(), None);
            continue;
        };
        let params: Vec<Param> = read.params.iter().cloned().map(Param::Text).collect();
        match redshift_rows(&mut conn, sql, &params).await {
            Ok(rows) => {
                let age = rows
                    .first()
                    .and_then(|row| read_freshness_age(row.get("value"), collected_at));
                freshness_ages.insert(read.table_key.clone(), age);
            }
            Err(error) => {
                extra_warnings.push(format!(
                    "The freshness column of {} could not be read: {}",
                    read.table_key,
                    utf16_prefix(&error.0, 200),
                ));
            }
        }
    }

    let _ = conn.close().await;

    let catalog = CatalogRead {
        tables,
        columns,
        warnings,
        seconds_since_stats_reset: None,
    };
    let reported_checks = (!work.checks.is_empty()).then_some(check_results);
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "redshift",
        connection_string,
        collected_at,
        catalog,
        lineage,
        check_results: reported_checks,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

// ============================================================================
// ClickHouse over HTTP (`ClickHouseHttpApi.ts` + `ClickHouseCatalog`)
// ============================================================================

const CLICKHOUSE_SECURE_PORT: u16 = 8443;
const CLICKHOUSE_PLAIN_PORT: u16 = 8123;
const CLICKHOUSE_NATIVE_PORTS: &[u16] = &[9000, 9440];
const CLICKHOUSE_SYSTEM_DATABASES: &str = "('system', 'INFORMATION_SCHEMA', 'information_schema')";
const CLICKHOUSE_FOREIGN_ENGINES: &[&str] = &[
    "MySQL",
    "PostgreSQL",
    "MaterializedPostgreSQL",
    "MongoDB",
    "Redis",
    "SQLite",
    "JDBC",
    "ODBC",
    "S3",
    "S3Queue",
    "URL",
    "HDFS",
    "AzureBlobStorage",
    "AzureQueue",
    "Kafka",
    "RabbitMQ",
    "NATS",
    "Iceberg",
    "IcebergS3",
    "IcebergAzure",
    "IcebergHDFS",
    "IcebergLocal",
    "DeltaLake",
    "DeltaLakeS3",
    "DeltaLakeAzure",
    "Hudi",
    "Hive",
];

/// Parsed ClickHouse HTTP connection (`ClickHouseConnection` in `ClickHouseHttpApi.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickHouseConnection {
    /// Whether HTTPS is used.
    pub secure: bool,
    /// Hostname or IP literal.
    pub host: String,
    /// HTTP/HTTPS port (8443 or 8123 by default; never native 9000/9440).
    pub port: u16,
    /// Username (`default` if omitted).
    pub user: String,
    /// Password (empty if omitted).
    pub password: String,
    /// Optional single database filter.
    pub database: Option<String>,
}

fn is_valid_clickhouse_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.starts_with('[') && host.ends_with(']') {
        return host[1..host.len() - 1]
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.');
    }
    host.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn is_valid_clickhouse_database(db: &str) -> bool {
    !db.is_empty()
        && db.len() <= MAX_IDENTIFIER_LENGTH
        && !db
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '`' | '"' | '\\'))
}

fn parse_bool_flag(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Some(true),
            "false" | "0" | "no" | "off" => Some(false),
            _ => None,
        },
        Value::Number(n) => match n.as_i64() {
            Some(1) => Some(true),
            Some(0) => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn clickhouse_raw_from_url(value: &str) -> Result<Map<String, Value>, String> {
    let url = Url::parse(value).map_err(|e| e.to_string())?;
    let scheme = url.scheme().to_ascii_lowercase();
    let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
    let path_db = url
        .path()
        .trim_start_matches('/')
        .split('/')
        .next()
        .and_then(percent_decode)
        .unwrap_or_default();
    let database = if !path_db.is_empty() {
        path_db
    } else {
        params.get("database").cloned().unwrap_or_default()
    };
    let secure = match scheme.as_str() {
        "https" | "clickhouses" => Value::Bool(true),
        "http" => Value::Bool(false),
        _ => params
            .get("secure")
            .map(|v| Value::String(v.clone()))
            .unwrap_or(Value::String(String::new())),
    };
    let mut map = Map::new();
    map.insert(
        "host".to_string(),
        Value::String(url.host_str().unwrap_or_default().to_string()),
    );
    if let Some(port) = url.port() {
        map.insert("port".to_string(), json!(port));
    }
    map.insert(
        "user".to_string(),
        Value::String(percent_decode(url.username()).unwrap_or_default()),
    );
    map.insert(
        "password".to_string(),
        Value::String(url.password().and_then(percent_decode).unwrap_or_default()),
    );
    map.insert("database".to_string(), Value::String(database));
    map.insert("secure".to_string(), secure);
    Ok(map)
}

/// Parses a ClickHouse URL (`clickhouse://`, `clickhouses://`, `http://`, `https://`) or JSON
/// object (`readClickHouseConnection` in `ClickHouseHttpApi.ts`).
pub fn read_clickhouse_connection(value: &str) -> Result<ClickHouseConnection, String> {
    let text = value.trim();
    let mut raw: Map<String, Value> = Map::new();

    if text.starts_with('{') {
        if let Ok(Value::Object(json_obj)) = serde_json::from_str::<Value>(text) {
            let host_str = json_obj
                .get("host")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if is_url_scheme(host_str) {
                if let Ok(from_u) = clickhouse_raw_from_url(host_str) {
                    raw = from_u;
                }
            } else {
                raw.insert("host".to_string(), Value::String(host_str.to_string()));
            }
            for key in ["port", "user", "username", "password", "database", "secure"] {
                if let Some(v) = json_obj.get(key) {
                    if !v.is_null() && v.as_str() != Some("") {
                        raw.insert(key.to_string(), v.clone());
                    }
                }
            }
        }
    } else {
        let lower = text.to_ascii_lowercase();
        if lower.starts_with("clickhouse://")
            || lower.starts_with("clickhouses://")
            || lower.starts_with("http://")
            || lower.starts_with("https://")
        {
            if let Ok(from_u) = clickhouse_raw_from_url(text) {
                raw = from_u;
            }
        }
    }

    let host = raw
        .get("host")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let explicit_port = raw
        .get("port")
        .and_then(|v| match v {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        })
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0);
    let secure_flag = parse_bool_flag(raw.get("secure"));
    let secure = secure_flag.unwrap_or(matches!(explicit_port, Some(CLICKHOUSE_SECURE_PORT | 443)));
    let port = explicit_port.unwrap_or(if secure {
        CLICKHOUSE_SECURE_PORT
    } else {
        CLICKHOUSE_PLAIN_PORT
    });
    let database = raw
        .get("database")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if host.is_empty() || !is_valid_clickhouse_host(&host) {
        return Err(
            "The ClickHouse connection needs the server's host, such as clickhouse://reader:password@abc123.us-east-1.aws.clickhouse.cloud:8443/default."
                .to_string(),
        );
    }
    if CLICKHOUSE_NATIVE_PORTS.contains(&port) {
        return Err(format!(
            "Port {port} is ClickHouse's native protocol; OneUptime reads over HTTP: use port 8443 with TLS, or 8123 without."
        ));
    }
    if let Some(ref db) = database {
        if !is_valid_clickhouse_database(db) {
            return Err("The ClickHouse connection names a database that is not one.".to_string());
        }
    }

    let user = raw
        .get("user")
        .or_else(|| raw.get("username"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_string();
    let password = raw
        .get("password")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    Ok(ClickHouseConnection {
        secure,
        host,
        port,
        user,
        password,
        database,
    })
}

fn with_json_format(statement: &str) -> String {
    let trimmed = statement
        .trim()
        .trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    format!("{trimmed}\nFORMAT JSON")
}

struct ClickHouseHttpClient {
    connection: ClickHouseConnection,
    http: Client,
    sends_settings: bool,
}

impl ClickHouseHttpClient {
    fn new(connection: ClickHouseConnection, trusted_cas: &TrustedCas) -> Result<Self, String> {
        let http = trusted_cas
            .trusted_by(Client::builder())
            .timeout(Duration::from_secs(
                CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS + 15,
            ))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            connection,
            http,
            sends_settings: true,
        })
    }

    fn url(&self, params: &[String]) -> Result<Url, String> {
        let scheme = if self.connection.secure {
            "https"
        } else {
            "http"
        };
        let mut url = Url::parse(&format!(
            "{scheme}://{}:{}/",
            self.connection.host, self.connection.port
        ))
        .map_err(|e| e.to_string())?;
        {
            let mut pairs = url.query_pairs_mut();
            if let Some(ref db) = self.connection.database {
                pairs.append_pair("database", db);
            }
            for (index, value) in params.iter().enumerate() {
                pairs.append_pair(&format!("param_p{}", index + 1), value);
            }
            if self.sends_settings {
                pairs.append_pair("readonly", "2");
                pairs.append_pair(
                    "max_execution_time",
                    &CLICKHOUSE_STATEMENT_TIMEOUT_IN_SECONDS.to_string(),
                );
                pairs.append_pair("wait_end_of_query", "1");
            }
        }
        Ok(url)
    }

    async fn query(
        &mut self,
        statement: &str,
        params: &[String],
        operation: &str,
    ) -> Result<Vec<Row>, String> {
        let body_text = with_json_format(statement);
        let auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!(
                "{}:{}",
                self.connection.user, self.connection.password
            ))
        );

        let mut readonly_fallback_tried = false;
        let mut attempt = 0u32;
        loop {
            let url = self.url(params)?;
            let resp = match self
                .http
                .post(url)
                .header(reqwest::header::AUTHORIZATION, &auth)
                .header(reqwest::header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .body(body_text.clone())
                .send()
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    if attempt < 2 {
                        attempt += 1;
                        tokio::time::sleep(Duration::from_millis(250 * u64::from(attempt))).await;
                        continue;
                    }
                    return Err(format!(
                        "ClickHouse could not be reached while {operation}: {err}"
                    ));
                }
            };

            let status = resp.status();
            let exc_code = resp
                .headers()
                .get("x-clickhouse-exception-code")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u32>().ok());
            let resp_text = resp.text().await.unwrap_or_default();

            if status.is_client_error() || status.is_server_error() {
                if self.sends_settings
                    && !readonly_fallback_tried
                    && (resp_text.contains("(READONLY)")
                        || resp_text.to_ascii_lowercase().contains("in readonly mode"))
                {
                    self.sends_settings = false;
                    readonly_fallback_tried = true;
                    continue;
                }

                let is_retryable = matches!(exc_code, Some(202 | 210))
                    || status.as_u16() == 503
                    || (exc_code.is_none() && matches!(status.as_u16(), 429 | 502 | 504));
                if is_retryable && attempt < 2 {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(500 * u64::from(attempt))).await;
                    continue;
                }

                let first_line = resp_text.lines().next().unwrap_or_default().trim();
                return Err(format!(
                    "ClickHouse returned HTTP {} while {operation}: {first_line}",
                    status.as_u16()
                ));
            }

            let json_body: Value = serde_json::from_str(&resp_text)
                .map_err(|_| "ClickHouse did not answer with valid JSON.".to_string())?;
            let data = json_body
                .get("data")
                .and_then(Value::as_array)
                .ok_or_else(|| "ClickHouse did not answer with rows.".to_string())?;

            let rows = data
                .iter()
                .filter_map(|item| {
                    let obj = item.as_object()?;
                    Some(Row {
                        cells: obj
                            .iter()
                            .map(|(k, v)| (k.clone(), json_value_to_cell(v)))
                            .collect(),
                    })
                })
                .collect();
            return Ok(rows);
        }
    }
}

fn json_value_to_cell(v: &Value) -> Cell {
    match v {
        Value::Null => Cell::Null,
        Value::Bool(b) => Cell::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Cell::Int(i)
            } else if let Some(u) = n.as_u64() {
                Cell::UInt(u)
            } else if let Some(f) = n.as_f64() {
                Cell::Float(f)
            } else {
                Cell::Text(n.to_string())
            }
        }
        Value::String(s) => Cell::Text(s.clone()),
        other => Cell::Text(other.to_string()),
    }
}

fn read_clickhouse_kind(engine: &Cell, name: &Cell) -> Option<&'static str> {
    let table_engine = engine.as_text().unwrap_or_default();
    let table_name = name.as_text().unwrap_or_default();
    if table_name.starts_with(".inner") || table_engine == "Dictionary" {
        return None;
    }
    if table_engine == "View" || table_engine == "LiveView" {
        return Some(asset_kind::VIEW);
    }
    if table_engine == "MaterializedView" {
        return Some(asset_kind::MATERIALIZED_VIEW);
    }
    if CLICKHOUSE_FOREIGN_ENGINES.contains(&table_engine.as_str()) {
        Some(asset_kind::FOREIGN_TABLE)
    } else {
        Some(asset_kind::TABLE)
    }
}

async fn collect_clickhouse(
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
    trusted_cas: &TrustedCas,
) -> Result<TableHealthSnapshot, String> {
    let connection = read_clickhouse_connection(connection_string)?;
    let database = connection.database.clone();
    let mut api = ClickHouseHttpClient::new(connection, trusted_cas)?;

    api.query("SELECT 1 AS reachable", &[], "checking the connection")
        .await?;

    let collected_at = Utc::now();
    let mut warnings = Vec::new();

    let db_filter = |col: &str| -> (String, Vec<String>) {
        match &database {
            Some(db) => (format!("{col} = {{p1:String}}"), vec![db.clone()]),
            None => (
                format!("{col} NOT IN {CLICKHOUSE_SYSTEM_DATABASES}"),
                Vec::new(),
            ),
        }
    };

    let (filter_sql, filter_params) = db_filter("t.database");
    let tables_sql = |with_parts: bool| -> String {
        let parts_col = if with_parts {
            ", p.table AS parts_table, p.write_count AS write_count"
        } else {
            ""
        };
        let parts_join = if with_parts {
            "LEFT JOIN (
               SELECT database, table, sum(partition_max) AS write_count
               FROM (
                 SELECT database, table, partition_id, max(max_block_number) AS partition_max
                 FROM system.parts
                 WHERE active
                 GROUP BY database, table, partition_id
               )
               GROUP BY database, table
             ) AS p ON p.database = t.database AND p.table = t.name"
        } else {
            ""
        };
        format!(
            "SELECT t.database AS table_schema, t.name AS table_name, t.engine AS engine,
               t.total_rows AS total_rows, t.total_bytes AS total_bytes{parts_col}
             FROM system.tables AS t
             {parts_join}
             WHERE {filter_sql} AND t.is_temporary = 0
             ORDER BY t.database, t.name
             LIMIT {}",
            work.max_tables
        )
    };

    let rows = match api
        .query(
            &tables_sql(true),
            &filter_params,
            "listing the tables (system.tables, system.parts)",
        )
        .await
    {
        Ok(r) => r,
        Err(error) => {
            let r = api
                .query(
                    &tables_sql(false),
                    &filter_params,
                    "listing the tables (system.tables)",
                )
                .await?;
            warnings.push(format!(
                "Inserts are seen by a table's rows alone (system.parts could not be read): {}",
                utf16_prefix(&error, 200),
            ));
            r
        }
    };

    // Optional part_log insert times.
    let mut inserted_ago: HashMap<String, u64> = HashMap::new();
    let (pl_sql, pl_params) = db_filter("database");
    if let Ok(pl_rows) = api
        .query(
            &format!(
                "SELECT database AS table_schema, table AS table_name,
                   dateDiff('second', max(event_time), now()) AS seconds_since_change
                 FROM system.part_log
                 WHERE event_date >= yesterday() AND event_type = 'NewPart' AND {pl_sql}
                 GROUP BY database, table"
            ),
            &pl_params,
            "reading insert times (system.part_log)",
        )
        .await
    {
        for row in pl_rows {
            if let Some(secs) = read_count(row.get("seconds_since_change")) {
                let key = catalog_key(
                    &row.get("table_schema").as_text().unwrap_or_default(),
                    &row.get("table_name").as_text().unwrap_or_default(),
                );
                inserted_ago.insert(key, secs);
            }
        }
    }

    // Optional query_log last read times when lookback > 0.
    let mut read_ago: HashMap<String, u64> = HashMap::new();
    if work.query_history_lookback_in_seconds > 0 {
        let lookback = work.query_history_lookback_in_seconds;
        match api
            .query(
                &format!(
                    "SELECT full_name, dateDiff('second', max(event_time), now()) AS seconds_since_read
                     FROM system.query_log
                     ARRAY JOIN tables AS full_name
                     WHERE event_date >= toDate(now() - INTERVAL {lookback} SECOND)
                       AND event_time > now() - INTERVAL {lookback} SECOND
                       AND type = 'QueryFinish' AND query_kind = 'Select' AND user != currentUser()
                     GROUP BY full_name
                     LIMIT {}",
                    MAX_TABLES_PER_COLLECTION * 2
                ),
                &[],
                "reading when tables were read (system.query_log)",
            )
            .await
        {
            Ok(q_rows) => {
                for row in q_rows {
                    let full_name = row.get("full_name").as_text().unwrap_or_default();
                    if let Some((db, tbl)) = full_name.split_once('.') {
                        if let Some(secs) = read_count(row.get("seconds_since_read")) {
                            read_ago.insert(catalog_key(db, tbl), secs);
                        }
                    }
                }
            }
            Err(error) => {
                warnings.push(format!(
                    "When each table was last read was left out (system.query_log could not be read): {}",
                    utf16_prefix(&error, 200),
                ));
            }
        }
    }

    let mut tables = Vec::new();
    for row in &rows {
        let schema = utf16_prefix(
            &row.get("table_schema").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        let name = utf16_prefix(
            &row.get("table_name").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        let Some(kind) = read_clickhouse_kind(row.get("engine"), row.get("table_name")) else {
            continue;
        };
        if schema.is_empty() || name.is_empty() {
            continue;
        }
        let key = catalog_key(&schema, &name);
        let has_parts = !row
            .get("parts_table")
            .as_text()
            .unwrap_or_default()
            .is_empty();
        let holds_rows = kind == asset_kind::TABLE || kind == asset_kind::MATERIALIZED_VIEW;
        tables.push(RawTable {
            schema,
            name,
            kind: kind.to_string(),
            estimated_rows: if holds_rows {
                read_count(row.get("total_rows"))
            } else {
                None
            },
            size_in_bytes: if holds_rows {
                read_count(row.get("total_bytes"))
            } else {
                None
            },
            write_count: if has_parts {
                read_count(row.get("write_count"))
            } else {
                None
            },
            seconds_since_change: inserted_ago.get(&key).copied(),
            read_count: None,
            seconds_since_read: read_ago.get(&key).copied(),
            columns: None,
            is_change_time_from_data: None,
        });
    }

    let (col_filter_sql, col_filter_params) = db_filter("database");
    let columns = match api
        .query(
            &format!(
                "SELECT database AS table_schema, table AS table_name, name AS column_name,
                   type AS data_type, position AS ordinal_position,
                   if(startsWith(type, 'Nullable(') OR startsWith(type, 'LowCardinality(Nullable('), 'YES', 'NO') AS is_nullable
                 FROM system.columns
                 WHERE {col_filter_sql}
                 ORDER BY database, table, position
                 LIMIT {}",
                work.max_columns
            ),
            &col_filter_params,
            "reading the columns (system.columns)",
        )
        .await
    {
        Ok(col_rows) => col_rows.iter().filter_map(read_column_row).collect(),
        Err(error) => {
            warnings.push(format!(
                "Columns were left out (system.columns could not be read): {}",
                utf16_prefix(&error, 200),
            ));
            Vec::new()
        }
    };

    // ClickHouse materialized-view dependencies lineage (always lightweight from system.tables).
    let lineage = {
        let (dep_sql, dep_params) = db_filter("database");
        match api
            .query(
                &format!(
                    "SELECT database, name, dependencies_database, dependencies_table
                     FROM system.tables
                     WHERE {dep_sql} AND length(dependencies_table) > 0
                     LIMIT {MAX_LINEAGE_EDGES_PER_COLLECTION}"
                ),
                &dep_params,
                "reading view lineage (system.tables)",
            )
            .await
        {
            Ok(dep_rows) => {
                let mut edges = Vec::new();
                for row in &dep_rows {
                    let up_db = row.get("database").as_text().unwrap_or_default();
                    let up_tbl = row.get("name").as_text().unwrap_or_default();
                    let dep_dbs: Vec<String> = row
                        .get("dependencies_database")
                        .as_text()
                        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
                        .unwrap_or_default();
                    let dep_tbls: Vec<String> = row
                        .get("dependencies_table")
                        .as_text()
                        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
                        .unwrap_or_default();
                    for (idx, dep_tbl) in dep_tbls.into_iter().enumerate() {
                        let dep_db = dep_dbs.get(idx).cloned().unwrap_or_else(|| up_db.clone());
                        if !up_tbl.is_empty()
                            && !dep_tbl.is_empty()
                            && !(up_db == dep_db && up_tbl == dep_tbl)
                        {
                            edges.push(CollectedLineageEdge {
                                source: VIEW_DEFINITION_SOURCE.to_string(),
                                upstream_database: None,
                                upstream_schema: up_db.clone(),
                                upstream_table: up_tbl.clone(),
                                downstream_schema: dep_db,
                                downstream_table: dep_tbl,
                                seconds_since_seen: None,
                                seen_by: None,
                            });
                        }
                    }
                }
                let is_complete = dep_rows.len() < MAX_LINEAGE_EDGES_PER_COLLECTION;
                Some(LineageRead {
                    edges,
                    is_view_lineage_complete: is_complete,
                    warnings: Vec::new(),
                })
            }
            Err(_) => Some(LineageRead::empty()),
        }
    };

    let mut extra_warnings = Vec::new();
    let mut check_results = Vec::new();
    for check in &work.checks {
        match api
            .query(&check.sql, &check.params, "running a check")
            .await
        {
            Ok(rows) => {
                let values: Vec<DataCheckSegmentValue> =
                    read_check_rows(&check.check_type, check.is_segmented, &rows)
                        .into_iter()
                        .map(Into::into)
                        .collect();
                let failing_rows = match &check.sample {
                    None => None,
                    Some(sample) => {
                        if values.iter().any(|v| v.value > 0.0) {
                            match api
                                .query(&sample.sql, &sample.params, "reading failing rows")
                                .await
                            {
                                Ok(sample_rows) => {
                                    Some(mask_failing_rows(&sample_rows, &sample.masked_columns))
                                }
                                Err(_) => None,
                            }
                        } else {
                            Some(Vec::new())
                        }
                    }
                };
                check_results.push(DataCheckRunResult {
                    check_id: check.check_id.clone(),
                    values,
                    error: None,
                    failing_rows,
                    restarted_after: None,
                });
            }
            Err(error) => {
                check_results.push(DataCheckRunResult {
                    check_id: check.check_id.clone(),
                    values: Vec::new(),
                    error: Some(
                        utf16_prefix(
                            &sanitize_error_message(&error, secrets),
                            MAX_CHECK_ERROR_LENGTH,
                        )
                        .to_string(),
                    ),
                    failing_rows: None,
                    restarted_after: None,
                });
            }
        }
    }

    let mut freshness_ages = HashMap::new();
    for read in &work.freshness_reads {
        let Some(sql) = read.sql.as_deref() else {
            freshness_ages.insert(read.table_key.clone(), None);
            continue;
        };
        match api
            .query(sql, &read.params, "reading a freshness column")
            .await
        {
            Ok(rows) => {
                let age = rows
                    .first()
                    .and_then(|row| read_freshness_age(row.get("value"), collected_at));
                freshness_ages.insert(read.table_key.clone(), age);
            }
            Err(error) => {
                extra_warnings.push(format!(
                    "The freshness column of {} could not be read: {}",
                    read.table_key,
                    utf16_prefix(&error, 200),
                ));
            }
        }
    }

    let catalog = CatalogRead {
        tables,
        columns,
        warnings,
        seconds_since_stats_reset: None,
    };
    let reported_checks = (!work.checks.is_empty()).then_some(check_results);
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "clickhouse",
        connection_string,
        collected_at,
        catalog,
        lineage,
        check_results: reported_checks,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

fn read_lineage_rows(rows: &[Row], source: &str) -> Vec<CollectedLineageEdge> {
    let is_query = source == QUERY_HISTORY_SOURCE;
    rows.iter()
        .filter_map(|row| {
            let upstream_database = row
                .get("upstream_database")
                .as_text()
                .map(|s| utf16_prefix(s.trim(), MAX_IDENTIFIER_LENGTH).to_string())
                .filter(|s| !s.is_empty());
            let upstream_schema = utf16_prefix(
                &row.get("upstream_schema").as_text().unwrap_or_default(),
                MAX_IDENTIFIER_LENGTH,
            )
            .to_string();
            let upstream_table = utf16_prefix(
                &row.get("upstream_table").as_text().unwrap_or_default(),
                MAX_IDENTIFIER_LENGTH,
            )
            .to_string();
            let downstream_schema = utf16_prefix(
                &row.get("downstream_schema").as_text().unwrap_or_default(),
                MAX_IDENTIFIER_LENGTH,
            )
            .to_string();
            let downstream_table = utf16_prefix(
                &row.get("downstream_table").as_text().unwrap_or_default(),
                MAX_IDENTIFIER_LENGTH,
            )
            .to_string();
            if upstream_table.is_empty() || downstream_table.is_empty() {
                return None;
            }
            if upstream_database.is_none()
                && upstream_schema == downstream_schema
                && upstream_table == downstream_table
            {
                return None;
            }
            Some(CollectedLineageEdge {
                source: source.to_string(),
                upstream_database,
                upstream_schema,
                upstream_table,
                downstream_schema,
                downstream_table,
                seconds_since_seen: is_query
                    .then(|| read_count(row.get("seconds_since_seen")))
                    .flatten(),
                seen_by: is_query
                    .then(|| {
                        row.get("seen_by")
                            .as_text()
                            .map(|s| utf16_prefix(s.trim(), MAX_SEEN_BY_LENGTH).to_string())
                            .filter(|s| !s.is_empty())
                    })
                    .flatten(),
            })
        })
        .collect()
}

#[allow(dead_code)]
fn _touch_busy_helper(a: &Cell, b: &Cell) -> bool {
    is_busy_at_share(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::serve;
    use axum::{
        extract::State,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
        Json, Router,
    };
    use parking_lot::Mutex;
    use std::sync::Arc;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const STORE_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const CHECK_ID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

    #[test]
    fn validates_probe_connection_variables_with_node_rules() {
        assert!(is_valid_probe_connection_variable("ORDERS_DB_URL"));
        assert!(is_valid_probe_connection_variable("_PRIVATE_PG_1"));
        assert!(is_valid_probe_connection_variable(&"A".repeat(64)));
        assert!(!is_valid_probe_connection_variable(&"A".repeat(65)));
        assert!(!is_valid_probe_connection_variable(""));
        assert!(!is_valid_probe_connection_variable("lower_case"));
        assert!(!is_valid_probe_connection_variable("1_STARTS_WITH_DIGIT"));
        assert!(!is_valid_probe_connection_variable("PROBE_KEY"));
        assert!(!is_valid_probe_connection_variable("PROBE_ID"));
        assert!(!is_valid_probe_connection_variable("REGISTER_PROBE_KEY"));
        assert!(!is_valid_probe_connection_variable("ONEUPTIME_SECRET"));
        assert!(!is_valid_probe_connection_variable("ONEUPTIME_URL"));
        assert!(!is_valid_probe_connection_variable("HTTP_PROXY"));
        assert!(!is_valid_probe_connection_variable("HTTPS_PROXY"));
        assert!(!is_valid_probe_connection_variable("NODE_EXTRA_CA_CERTS"));
    }

    #[test]
    fn extracts_and_scrubs_all_connection_secrets() {
        let url_conn = "postgres://reader:hunter2%21secret@db.internal:5432/orders";
        let secrets = connection_secrets(url_conn);
        let scrubbed = sanitize_error_message(
            "could not connect to postgres://reader:hunter2%21secret@db.internal:5432/orders (password hunter2!secret failed)\nsecond line",
            &secrets,
        );
        assert!(!scrubbed.contains("hunter2"));
        assert!(!scrubbed.contains("secret"));
        assert!(!scrubbed.contains('\n'));
        assert!(scrubbed.contains("****"));

        let ado_conn = "Server=sql.internal,1433;Database=sales;User Id=ro;Password='SuperSecretValue99';Encrypt=true";
        let ado_secrets = connection_secrets(ado_conn);
        let ado_scrubbed = sanitize_error_message(
            "Login failed for SuperSecretValue99 on sql.internal",
            &ado_secrets,
        );
        assert!(!ado_scrubbed.contains("SuperSecretValue99"));
        assert!(ado_scrubbed.contains("****"));

        let json_conn =
            r#"{"host":"ch.internal","port":8443,"user":"ro","password":"chPassword123!"}"#;
        let json_secrets = connection_secrets(json_conn);
        let json_scrubbed = sanitize_error_message("auth failed: chPassword123!", &json_secrets);
        assert!(!json_scrubbed.contains("chPassword123!"));
    }

    #[test]
    fn reads_connection_target_without_credentials() {
        let pg = read_connection_target(
            "postgresql",
            "postgres://reader:supersecret@db.internal:5432/orders?sslmode=require",
        );
        assert_eq!(
            pg,
            Some(TableHealthTarget {
                database_name: Some("orders".to_string()),
                host: Some("db.internal".to_string()),
                port: Some(5432),
            })
        );

        let libpq = read_connection_target(
            "postgresql",
            "host=pg.internal port=5433 dbname='analytics' user=ro password=secret",
        );
        assert_eq!(
            libpq,
            Some(TableHealthTarget {
                database_name: Some("analytics".to_string()),
                host: Some("pg.internal".to_string()),
                port: Some(5433),
            })
        );

        let sqls = read_connection_target(
            "sqlserver",
            "Server=mssql.internal\\SQLEXPRESS,1434;Database=erp;User Id=ro;Password=pw",
        );
        assert_eq!(
            sqls,
            Some(TableHealthTarget {
                database_name: Some("erp".to_string()),
                host: Some("mssql.internal".to_string()),
                port: Some(1434),
            })
        );

        let ch = read_connection_target(
            "clickhouse",
            "clickhouse://reader:pw@ch.internal:8443/events",
        );
        assert_eq!(
            ch,
            Some(TableHealthTarget {
                database_name: Some("events".to_string()),
                host: Some("ch.internal".to_string()),
                port: Some(8443),
            })
        );
    }

    #[test]
    fn parses_clickhouse_connections_and_rejects_native_ports() -> TestResult {
        let url_ch = read_clickhouse_connection("clickhouse://ro:pw@ch.internal:8443/analytics")?;
        assert!(url_ch.secure);
        assert_eq!(url_ch.host, "ch.internal");
        assert_eq!(url_ch.port, 8443);
        assert_eq!(url_ch.user, "ro");
        assert_eq!(url_ch.password, "pw");
        assert_eq!(url_ch.database.as_deref(), Some("analytics"));

        let json_ch = read_clickhouse_connection(
            r#"{"host":"http://ch.internal:8123","user":"reader","password":"p","database":"logs"}"#,
        )?;
        assert!(!json_ch.secure);
        assert_eq!(json_ch.port, 8123);
        assert_eq!(json_ch.user, "reader");
        assert_eq!(json_ch.database.as_deref(), Some("logs"));

        let err = read_clickhouse_connection("clickhouse://ro:pw@ch.internal:9000/default")
            .err()
            .ok_or("expected native port rejection")?;
        assert!(err.contains("native protocol"));
        Ok(())
    }

    #[test]
    fn parses_sql_server_url_jdbc_and_ado_and_rewrites_params() -> TestResult {
        let from_url = parse_sql_server_connection_string(
            "mssql://reader:p%40ss@sql.internal:1433/orders?encrypt=true&trustServerCertificate=true",
        )?;
        assert_eq!(from_url.server, "sql.internal");
        assert_eq!(from_url.port, 1433);
        assert_eq!(from_url.user.as_deref(), Some("reader"));
        assert_eq!(from_url.password.as_deref(), Some("p@ss"));
        assert_eq!(from_url.database.as_deref(), Some("orders"));
        assert!(from_url.encrypt);
        assert!(from_url.trust_server_certificate);

        let from_jdbc = parse_sql_server_connection_string(
            "jdbc:sqlserver://sql2.internal:1435;databaseName=crm;user=ro;password=pw;encrypt=false",
        )?;
        assert_eq!(from_jdbc.server, "sql2.internal");
        assert_eq!(from_jdbc.port, 1435);
        assert_eq!(from_jdbc.database.as_deref(), Some("crm"));
        assert!(!from_jdbc.encrypt);

        let from_ado = parse_sql_server_connection_string(
            "Server=tcp:sql3.internal,1440;Initial Catalog=billing;UID=ro;PWD=pw;TrustServerCertificate=yes",
        )?;
        assert_eq!(from_ado.server, "sql3.internal");
        assert_eq!(from_ado.port, 1440);
        assert_eq!(from_ado.database.as_deref(), Some("billing"));
        assert!(from_ado.trust_server_certificate);

        // Parameter rewrite leaves single-quoted literals untouched.
        let rewritten = rewrite_mssql_params_to_tiberius(
            "SELECT COUNT(*) AS value FROM [dbo].[t] WHERE status NOT IN (@p0, @p1) AND note <> '@p0'",
            2,
        );
        assert_eq!(
            rewritten,
            "SELECT COUNT(*) AS value FROM [dbo].[t] WHERE status NOT IN (@P1, @P2) AND note <> '@p0'"
        );
        Ok(())
    }

    #[test]
    fn reads_work_item_strictly_and_bounds_limits() -> TestResult {
        let raw = json!({
            "dataStoreId": STORE_ID,
            "engine": "postgresql",
            "probeConnectionVariable": "ORDERS_DB_URL",
            "maxTables": 99_999,
            "maxColumns": 500,
            "exclusions": ["audit", "tmp"],
            "waitWhenBusy": true,
            "queryHistoryLookbackInSeconds": 99_999_999,
            "checks": [{
                "checkId": CHECK_ID,
                "type": "Row Count",
                "isSegmented": false,
                "sql": "SELECT COUNT(*) AS value FROM \"public\".\"orders\"",
                "params": [],
                "sample": {
                    "sql": "SELECT id, email FROM \"public\".\"orders\" LIMIT 5",
                    "params": [],
                    "maskedColumns": { "Tax_Id": "us-ssn" }
                }
            }],
            "freshnessReads": [{
                "tableKey": "public.orders",
                "sql": "SELECT MAX(\"updated_at\") AS value FROM \"public\".\"orders\"",
                "params": []
            }]
        });
        let work = read_probe_collect_work(&raw).ok_or("work should parse")?;
        assert_eq!(work.max_tables, MAX_TABLES_PER_COLLECTION);
        assert_eq!(work.max_columns, 500);
        assert_eq!(work.exclusions, vec!["audit", "tmp"]);
        assert!(work.wait_when_busy);
        assert_eq!(
            work.query_history_lookback_in_seconds,
            MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS
        );
        assert_eq!(work.checks.len(), 1);
        assert_eq!(
            work.checks[0]
                .sample
                .as_ref()
                .and_then(|s| s.masked_columns.get("tax_id"))
                .map(String::as_str),
            Some("us-ssn")
        );
        assert_eq!(work.freshness_reads.len(), 1);

        // Derives engine from `kind` when `engine` is omitted (Rust `ou-ingest` shape).
        let from_kind = read_probe_collect_work(&json!({
            "dataStoreId": STORE_ID,
            "kind": "PostgreSQL",
            "probeConnectionVariable": "ORDERS_DB_URL",
        }))
        .ok_or("kind-based work should parse")?;
        assert_eq!(from_kind.engine.as_deref(), Some("postgresql"));
        Ok(())
    }

    #[tokio::test]
    async fn reports_exact_errors_for_missing_and_reserved_variables() -> TestResult {
        let cas = TrustedCas::default();

        let missing = collect_store(
            &json!({
                "dataStoreId": STORE_ID,
                "engine": "postgresql",
                "probeConnectionVariable": "ORDERS_DB_URL",
            }),
            &|_| None,
            &cas,
        )
        .await
        .ok_or("expected report")?;
        assert!(missing.snapshot.is_none());
        assert_eq!(
            missing.error.as_deref(),
            Some("The probe has no environment variable ORDERS_DB_URL.")
        );

        let reserved = collect_store(
            &json!({
                "dataStoreId": STORE_ID,
                "engine": "postgresql",
                "probeConnectionVariable": "PROBE_KEY",
            }),
            &|k| (k == "PROBE_KEY").then(|| "secret-probe-key".to_string()),
            &cas,
        )
        .await
        .ok_or("expected report")?;
        assert!(reserved.snapshot.is_none());
        let err = reserved.error.as_deref().unwrap_or_default();
        assert!(err.contains("does not read the environment variable \"PROBE_KEY\""));
        assert!(!err.contains("secret-probe-key"));

        // Connection failure error never leaks password.
        let conn_err = collect_store(
            &json!({
                "dataStoreId": STORE_ID,
                "engine": "postgresql",
                "probeConnectionVariable": "BAD_PG_URL",
            }),
            &|k| {
                (k == "BAD_PG_URL")
                    .then(|| "postgres://reader:hunter2supersecret@127.0.0.1:1/nope".to_string())
            },
            &cas,
        )
        .await
        .ok_or("expected report")?;
        assert!(conn_err.snapshot.is_none());
        let msg = conn_err.error.as_deref().unwrap_or_default();
        assert!(!msg.is_empty());
        assert!(!msg.contains("hunter2supersecret"));
        Ok(())
    }

    #[tokio::test]
    async fn clickhouse_http_collector_handles_readonly_fallback_and_assembles_snapshot(
    ) -> TestResult {
        #[derive(Clone, Default)]
        struct MockCh {
            seen_queries: Arc<Mutex<Vec<(String, String)>>>,
            rejected_readonly2: Arc<Mutex<bool>>,
        }
        let state = MockCh::default();
        let app = Router::new()
            .route(
                "/",
                post(
                    |State(s): State<MockCh>,
                     headers: HeaderMap,
                     axum::extract::RawQuery(raw_q): axum::extract::RawQuery,
                     body: String| async move {
                        assert!(headers.contains_key(axum::http::header::AUTHORIZATION));
                        let query_str = raw_q.unwrap_or_default();
                        s.seen_queries
                            .lock()
                            .push((query_str.clone(), body.clone()));

                        // First request triggers readonly=1 fallback like a locked-down profile.
                        if query_str.contains("readonly=2") {
                            *s.rejected_readonly2.lock() = true;
                            return (
                                StatusCode::FORBIDDEN,
                                "Code: 164. DB::Exception: Cannot modify 'readonly' setting in readonly mode (READONLY)",
                            )
                                .into_response();
                        }

                        if body.contains("SELECT 1 AS reachable") {
                            return Json(json!({ "data": [{ "reachable": 1 }] })).into_response();
                        }
                        if body.contains("FROM system.tables AS t") {
                            return Json(json!({
                                "data": [{
                                    "table_schema": "analytics",
                                    "table_name": "events",
                                    "engine": "MergeTree",
                                    "total_rows": "42",
                                    "total_bytes": "1024",
                                    "parts_table": "events",
                                    "write_count": "7"
                                }]
                            }))
                            .into_response();
                        }
                        if body.contains("FROM system.part_log") {
                            return Json(json!({
                                "data": [{
                                    "table_schema": "analytics",
                                    "table_name": "events",
                                    "seconds_since_change": 15
                                }]
                            }))
                            .into_response();
                        }
                        if body.contains("FROM system.columns") {
                            return Json(json!({
                                "data": [
                                    {
                                        "table_schema": "analytics",
                                        "table_name": "events",
                                        "column_name": "id",
                                        "data_type": "UInt64",
                                        "ordinal_position": 1,
                                        "is_nullable": "NO"
                                    },
                                    {
                                        "table_schema": "analytics",
                                        "table_name": "events",
                                        "column_name": "payload",
                                        "data_type": "Nullable(String)",
                                        "ordinal_position": 2,
                                        "is_nullable": "YES"
                                    }
                                ]
                            }))
                            .into_response();
                        }
                        if body.contains("dependencies_table") {
                            return Json(json!({ "data": [] })).into_response();
                        }
                        if body.contains("COUNT(*) AS value") {
                            return Json(json!({ "data": [{ "value": 42 }] })).into_response();
                        }
                        Json(json!({ "data": [] })).into_response()
                    },
                ),
            )
            .with_state(state.clone());

        let addr = serve(app).await?;
        let conn_url = format!("http://reader:chSecret999@{addr}/analytics");
        let report = collect_store(
            &json!({
                "dataStoreId": STORE_ID,
                "engine": "clickhouse",
                "probeConnectionVariable": "CH_URL",
                "checks": [{
                    "checkId": CHECK_ID,
                    "type": "Row Count",
                    "isSegmented": false,
                    "sql": "SELECT COUNT(*) AS value FROM `analytics`.`events`",
                    "params": []
                }]
            }),
            &|k| (k == "CH_URL").then(|| conn_url.clone()),
            &TrustedCas::default(),
        )
        .await
        .ok_or("expected report")?;

        assert!(*state.rejected_readonly2.lock());
        assert!(
            report.error.is_none(),
            "unexpected error: {:?}",
            report.error
        );
        let snap = report.snapshot.as_ref().ok_or("expected snapshot")?;
        assert_eq!(snap.engine, "clickhouse");
        assert!(snap.is_complete);
        assert_eq!(snap.tables.len(), 1);
        let tbl = &snap.tables[0];
        assert_eq!(tbl.schema, "analytics");
        assert_eq!(tbl.name, "events");
        assert_eq!(tbl.kind, "Table");
        assert_eq!(tbl.estimated_rows, Some(42));
        assert_eq!(tbl.size_in_bytes, Some(1024));
        assert_eq!(tbl.write_count, Some(7));
        assert_eq!(tbl.seconds_since_change, Some(15));
        let cols = tbl.columns.as_ref().ok_or("expected columns")?;
        assert_eq!(cols.len(), 2);
        assert_eq!(cols[0].name, "id");
        assert!(!cols[0].is_nullable);
        assert_eq!(cols[1].name, "payload");
        assert!(cols[1].is_nullable);
        let checks = snap.check_results.as_ref().ok_or("expected checkResults")?;
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].values[0].value, 42.0);
        // Never leak the connection string or password in the report JSON.
        let serialized = serde_json::to_string(&report)?;
        assert!(!serialized.contains("chSecret999"));
        Ok(())
    }

    #[tokio::test]
    async fn collects_real_postgres_catalog_views_checks_failing_rows_and_freshness() -> TestResult
    {
        let Some(pg_url) = std::env::var("OU_TEST_PG_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
        else {
            if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
                return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into());
            }
            return Ok(());
        };

        let schema_name = format!("ou_probe_do_{}", Uuid::new_v4().simple());
        let mut admin = PgConnection::connect(&pg_url).await?;
        admin
            .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "CREATE SCHEMA \"{schema_name}\";
                 CREATE TABLE \"{schema_name}\".\"orders\" (
                     id integer NOT NULL,
                     customer_email text,
                     amount numeric(10, 2) NOT NULL,
                     updated_at timestamptz NOT NULL
                 );
                 CREATE TABLE \"{schema_name}\".\"excluded_audit\" (id integer NOT NULL);
                 INSERT INTO \"{schema_name}\".\"orders\" VALUES
                     (1, 'alice@example.com', 19.99, NOW() - INTERVAL '120 seconds'),
                     (2, 'bob@example.com', -5.00, NOW() - INTERVAL '30 seconds');
                 CREATE VIEW \"{schema_name}\".\"recent_orders\" AS
                     SELECT id, amount FROM \"{schema_name}\".\"orders\";"
            ))))
            .await?;
        // Run ANALYZE in its own committed transaction so pg_class.reltuples & pg_stat_user_tables reflect the inserted rows.
        admin
            .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "ANALYZE \"{schema_name}\".\"orders\""
            ))))
            .await?;

        let work = json!({
            "dataStoreId": STORE_ID,
            "engine": "postgresql",
            "probeConnectionVariable": "LIVE_PG_DO_URL",
            "maxTables": 5000,
            "maxColumns": 200000,
            "exclusions": [format!("{schema_name}.excluded_audit")],
            "queryHistoryLookbackInSeconds": 3600,
            "checks": [{
                "checkId": CHECK_ID,
                "type": "Custom SQL",
                "isSegmented": false,
                "sql": format!("SELECT COUNT(*) AS value FROM \"{schema_name}\".\"orders\" WHERE amount < 0"),
                "params": [],
                "sample": {
                    "sql": format!("SELECT id, customer_email, amount FROM \"{schema_name}\".\"orders\" WHERE amount < 0"),
                    "params": [],
                    "maskedColumns": {}
                }
            }],
            "freshnessReads": [{
                "tableKey": format!("{schema_name}.orders"),
                "sql": format!("SELECT MAX(\"updated_at\") AS value FROM \"{schema_name}\".\"orders\""),
                "params": []
            }]
        });

        let report_opt = collect_store(
            &work,
            &|k| (k == "LIVE_PG_DO_URL").then(|| pg_url.clone()),
            &TrustedCas::default(),
        )
        .await;

        // Always drop the test schema before asserting.
        let _ = admin
            .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "DROP SCHEMA IF EXISTS \"{schema_name}\" CASCADE"
            ))))
            .await;
        let _ = admin.close().await;

        let report = report_opt.ok_or("expected report")?;
        assert!(
            report.error.is_none(),
            "unexpected error: {:?}",
            report.error
        );
        let snap = report.snapshot.as_ref().ok_or("expected snapshot")?;
        assert_eq!(snap.engine, "postgresql");
        assert!(snap.is_complete);
        assert!(snap.target.is_some());

        // Excluded table must not be present.
        assert!(!snap
            .tables
            .iter()
            .any(|t| t.schema == schema_name && t.name == "excluded_audit"));

        // `orders` table must have exact columns, row count, size, and freshness age from data.
        let orders = snap
            .tables
            .iter()
            .find(|t| t.schema == schema_name && t.name == "orders")
            .ok_or("orders table missing from snapshot")?;
        assert_eq!(orders.kind, "Table");
        assert_eq!(orders.estimated_rows, Some(2));
        assert!(orders.size_in_bytes.unwrap_or(0) > 0);
        assert_eq!(orders.is_change_time_from_data, Some(true));
        let age = orders
            .seconds_since_change
            .ok_or("freshness seconds_since_change missing")?;
        assert!(age <= 60, "expected freshness age <= 60s, got {age}");
        let cols = orders.columns.as_ref().ok_or("orders columns missing")?;
        let col_names: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            col_names,
            vec!["id", "customer_email", "amount", "updated_at"]
        );
        assert!(!cols[0].is_nullable);
        assert!(cols[1].is_nullable);

        // `recent_orders` view must be present along with its view lineage edge.
        let view = snap
            .tables
            .iter()
            .find(|t| t.schema == schema_name && t.name == "recent_orders")
            .ok_or("recent_orders view missing from snapshot")?;
        assert_eq!(view.kind, "View");
        let lineage = snap.lineage.as_ref().ok_or("expected view lineage")?;
        assert!(
            lineage.iter().any(|e| {
                e.source == VIEW_DEFINITION_SOURCE
                    && e.upstream_schema == schema_name
                    && e.upstream_table == "orders"
                    && e.downstream_schema == schema_name
                    && e.downstream_table == "recent_orders"
            }),
            "expected view lineage edge orders -> recent_orders in {lineage:?}"
        );

        // Check result must report 1 failing row AND mask `customer_email`.
        let check_results = snap.check_results.as_ref().ok_or("expected checkResults")?;
        assert_eq!(check_results.len(), 1);
        assert_eq!(check_results[0].error, None);
        assert_eq!(check_results[0].values.len(), 1);
        assert_eq!(check_results[0].values[0].value, 1.0);
        let failing_rows = check_results[0]
            .failing_rows
            .as_ref()
            .ok_or("expected failingRows")?;
        assert_eq!(failing_rows.len(), 1);
        let masked_email = failing_rows[0]
            .get("customer_email")
            .and_then(Value::as_str)
            .unwrap_or_default();
        assert_ne!(masked_email, "bob@example.com");
        assert!(!masked_email.is_empty());

        // Report JSON must never contain the raw connection URL.
        let serialized = serde_json::to_string(&report)?;
        assert!(!serialized.contains(&pg_url));
        assert!(!serialized.contains("bob@example.com"));
        Ok(())
    }

    #[tokio::test]
    async fn collects_real_clickhouse_catalog_end_to_end() -> TestResult {
        let Some(ch_url) = std::env::var("OU_TEST_CLICKHOUSE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
        else {
            if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
                return Err(
                    "OU_TEST_CLICKHOUSE_URL is required when OU_TEST_REQUIRE_SERVICES=1".into(),
                );
            }
            return Ok(());
        };

        let db_name = format!("ou_probe_do_{}", Uuid::new_v4().simple());
        let http = Client::new();
        let ch_conn = read_clickhouse_connection(&ch_url)?;
        let auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD
                .encode(format!("{}:{}", ch_conn.user, ch_conn.password))
        );
        let base_url = format!("http://{}:{}/", ch_conn.host, ch_conn.port);
        for ddl in [
            format!("CREATE DATABASE IF NOT EXISTS {db_name}"),
            format!(
                "CREATE TABLE {db_name}.metrics_sample (id UInt64, label Nullable(String)) ENGINE = MergeTree ORDER BY id"
            ),
            format!("INSERT INTO {db_name}.metrics_sample VALUES (1, 'a'), (2, NULL)"),
        ] {
            let resp = http
                .post(&base_url)
                .header(reqwest::header::AUTHORIZATION, &auth)
                .body(ddl)
                .send()
                .await?;
            if !resp.status().is_success() {
                return Err(format!("ClickHouse DDL failed: {}", resp.text().await?).into());
            }
        }

        let target_url = format!(
            "http://{}:{}@{}:{}/{db_name}",
            ch_conn.user, ch_conn.password, ch_conn.host, ch_conn.port
        );
        let report_opt = collect_store(
            &json!({
                "dataStoreId": STORE_ID,
                "engine": "clickhouse",
                "probeConnectionVariable": "LIVE_CH_DO_URL",
                "checks": [{
                    "checkId": CHECK_ID,
                    "type": "Row Count",
                    "isSegmented": false,
                    "sql": format!("SELECT count() AS value FROM `{db_name}`.`metrics_sample`"),
                    "params": []
                }]
            }),
            &|k| (k == "LIVE_CH_DO_URL").then(|| target_url.clone()),
            &TrustedCas::default(),
        )
        .await;

        let _ = http
            .post(&base_url)
            .header(reqwest::header::AUTHORIZATION, &auth)
            .body(format!("DROP DATABASE IF EXISTS {db_name}"))
            .send()
            .await;

        let report = report_opt.ok_or("expected report")?;
        assert!(
            report.error.is_none(),
            "unexpected error: {:?}",
            report.error
        );
        let snap = report.snapshot.as_ref().ok_or("expected snapshot")?;
        assert_eq!(snap.engine, "clickhouse");
        let tbl = snap
            .tables
            .iter()
            .find(|t| t.schema == db_name && t.name == "metrics_sample")
            .ok_or("metrics_sample table missing")?;
        assert_eq!(tbl.kind, "Table");
        assert_eq!(tbl.estimated_rows, Some(2));
        let cols = tbl.columns.as_ref().ok_or("expected columns")?;
        assert_eq!(cols.len(), 2);
        assert_eq!(cols[0].name, "id");
        assert!(!cols[0].is_nullable);
        assert_eq!(cols[1].name, "label");
        assert!(cols[1].is_nullable);
        let checks = snap.check_results.as_ref().ok_or("expected checkResults")?;
        assert_eq!(checks[0].values[0].value, 2.0);
        let serialized = serde_json::to_string(&report)?;
        if ch_conn.password.len() >= 3 {
            assert!(!serialized.contains(&ch_conn.password));
        }
        Ok(())
    }
}
