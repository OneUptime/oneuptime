//! Data Security database & search-cluster scanning on the probe
//! (`packages/Probe/Jobs/DataSecurity/ScanDatabases.ts`,
//! `Common/Server/Utils/DataSecurity/DataSecurityProbeScan.ts`,
//! `Content/DatabaseSampler.ts`, `Content/SearchStoreSampler.ts`,
//! `Content/SearchStoreConnection.ts`, and `Content/SearchEndpointCheck.ts` at `9d77202ce4e`).
//!
//! 1. Claims due self-managed data stores via `POST /probe/data-security/work`.
//!    The server sends only `probeConnectionVariable` (never a connection string).
//! 2. Strictly validates the environment variable name (`^[A-Z_][A-Z0-9_]{0,63}$`,
//!    forbidding probe/runtime settings) and reads the connection string from the
//!    probe's own environment.
//! 3. Samples SQL databases (PostgreSQL, MySQL/MariaDB, SQL Server) read-only or
//!    search clusters (Elasticsearch, OpenSearch) with HTTP `GET` requests only
//!    plus an unauthenticated endpoint exposure check (`posture`).
//! 4. Classifies sampled values in-process with [`ou_data_classifier`] (built-in
//!    detectors, project custom data types, disabled types, allowed values, MinHash
//!    fingerprints, plaintext password detection, unplaced fields, shadow drafts).
//! 5. Posts a [`DataSecurityProbeResultReport`] to `POST /probe/data-security/result`,
//!    never sending raw cell values or connection secrets.

use crate::trusted_ca::TrustedCas;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_data_classifier::content_fields::{
    classify_collected_fields, DataStoreLocationKind, FieldsScan, LocationFindings,
};
use ou_data_classifier::custom_data_type_detector::{
    compile_custom_data_type, CandidateFinder, CustomDataTypeDefinition, CustomDataTypeValidator,
};
use ou_data_classifier::field_classifier::{values_for_model, MAX_FIELD_VALUES};
use ou_data_classifier::field_collector::{CollectedField, FieldCollector, FieldCollectorLimits};
use ou_data_classifier::field_name_hints::NameHints;
use ou_data_classifier::field_value::FieldValue;
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::js::JsString;
use ou_data_classifier::json::JsonValue;
use ou_data_classifier::path_pattern::to_path_pattern;
use ou_data_classifier::shadow_count::{
    compile_shadow_detectors, is_shadow_key, merge_shadow_counts, ShadowCounts, ShadowDetector,
    ShadowDraft, MAX_SHADOW_DETECTORS,
};
use ou_data_classifier::unplaced_fields::{
    UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN, MAX_UNPLACED_LOCATION_LENGTH,
};
use ou_data_classifier::{Scanner, ScannerOptions};
use ou_database_agent::js::{js_trim, utf16_len, utf16_prefix};
use ou_sandbox::js::regexp::JsRegExp;
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use reqwest::{Certificate, Client};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlRow};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgRow};
use sqlx::{AssertSqlSafe, ConnectOptions as _, Connection as _, Executor as _, Row as _};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tiberius::{
    AuthMethod, Client as TdsClient, ColumnData, Config as TdsConfig, EncryptionLevel,
    Query as TdsQuery,
};
use tokio::net::TcpStream;
use tokio_util::compat::TokioAsyncWriteCompatExt;
use url::Url;

/// Probe engine identifier for Elasticsearch / OpenSearch clusters (`SEARCH_PROBE_ENGINE`).
pub const SEARCH_PROBE_ENGINE: &str = "search";

/// Default scan time limit in seconds (`DATA_SECURITY_PROBE_SCAN_TIME_LIMIT_IN_SECONDS`).
pub const DEFAULT_SCAN_TIME_LIMIT_SECS: u64 = 600;
/// Maximum environment variable name length (`PROBE_CONNECTION_VARIABLE_PATTERN`).
pub const MAX_CONNECTION_VARIABLE_LENGTH: usize = 64;
/// Maximum characters read per column cell (`MAX_VALUE_LENGTH`).
pub const MAX_VALUE_LENGTH: usize = 2_048;
/// Maximum cells (rows * columns) sampled per table (`MAX_CELLS_PER_TABLE`).
pub const MAX_CELLS_PER_TABLE: usize = 50_000;
/// Maximum columns sampled per table (`MAX_COLUMNS_PER_TABLE`).
pub const MAX_COLUMNS_PER_TABLE: usize = 250;
/// Maximum documents sampled per search index pattern (`MAX_DOCUMENTS_PER_INDEX`).
pub const MAX_DOCUMENTS_PER_INDEX: usize = 10_000;
/// Search page size before halving (`SEARCH_PAGE_SIZE`).
pub const SEARCH_PAGE_SIZE: usize = 200;
/// Maximum fields collected per search index (`MAX_FIELDS_PER_INDEX`).
pub const MAX_FIELDS_PER_INDEX: usize = 250;
/// Maximum bytes accepted for a single search HTTP response before halving page size (10 MiB).
const MAX_SEARCH_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
/// Maximum consecutive table/index failures before stopping (`MAX_CONSECUTIVE_FAILURES`).
const MAX_CONSECUTIVE_FAILURES: usize = 5;
/// Maximum warnings kept in a scan result (`MAX_WARNINGS`).
const MAX_WARNINGS: usize = 50;
/// Maximum readLog entries kept (`MAX_READ_LOG_ENTRIES`).
const MAX_READ_LOG_ENTRIES: usize = 200;
/// Maximum plaintext password fields reported (`MAX_PLAINTEXT_PASSWORD_FIELDS`).
const MAX_PLAINTEXT_PASSWORD_FIELDS: usize = 50;
/// Table listing multiplier (`TABLE_LISTING_FACTOR`).
const TABLE_LISTING_FACTOR: usize = 5;
/// Maximum listed tables/indices (`MAX_LISTED_TABLES`).
const MAX_LISTED_TABLES: usize = 25_000;
/// Large-table threshold for PostgreSQL `TABLESAMPLE SYSTEM` (`TABLESAMPLE_FACTOR`).
const TABLESAMPLE_FACTOR: i64 = 20;
/// Connect timeout (`CONNECT_TIMEOUT_IN_MS`).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Statement timeout (`STATEMENT_TIMEOUT_IN_MS`).
const STATEMENT_TIMEOUT: Duration = Duration::from_secs(30);
/// Lock timeout (`LOCK_TIMEOUT_IN_MS`).
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
/// Search query server-side timeout (`SEARCH_TIMEOUT_IN_SECONDS`).
const SEARCH_TIMEOUT_IN_SECONDS: u64 = 25;
/// Maximum search request URL length (`MAX_SEARCH_URL_LENGTH`).
const MAX_SEARCH_URL_LENGTH: usize = 3_500;
/// Location separator between index pattern and field path (`LOCATION_SEPARATOR`).
pub const LOCATION_SEPARATOR: &str = " \u{203a} ";
/// Database application name (`APPLICATION_NAME` in `DatabaseSampler.ts`).
const APPLICATION_NAME: &str = "oneuptime-data-security";
/// Exact Node warning when `findNamesAndAddresses` is enabled on a probe without the ONNX file
/// (`modelNotInstalledOnProbe` in `ScanWarnings.ts` + `MODEL_FILE_NAME` in `NameAddressModelFiles.ts`).
pub const MODEL_NOT_INSTALLED_WARNING: &str = "Names and street addresses in free text were not looked for: the model's model_quantized.onnx is not installed on this probe.";

const RESERVED_ENV_PREFIXES: &[&str] = &[
    "PROBE_",
    "ONEUPTIME_",
    "REGISTER_PROBE_",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NODE_",
];

const RESERVED_ENV_NAMES: &[&str] = &["REGISTER_PROBE_KEY", "ONEUPTIME_SECRET"];

const SKIPPED_SQL_TYPES: &[&str] = &[
    // PostgreSQL
    "bytea",
    "boolean",
    "uuid",
    "tsvector",
    "tsquery",
    "point",
    "line",
    "lseg",
    "box",
    "path",
    "polygon",
    "circle",
    "bit",
    "bit varying",
    "interval",
    "oid",
    "regclass",
    "pg_lsn",
    "txid_snapshot",
    // MySQL
    "binary",
    "varbinary",
    "blob",
    "tinyblob",
    "mediumblob",
    "longblob",
    "geometry",
    "linestring",
    "multipoint",
    "multilinestring",
    "multipolygon",
    "geometrycollection",
    // SQL Server
    "image",
    "timestamp",
    "rowversion",
    "uniqueidentifier",
    "geography",
    "hierarchyid",
    "sql_variant",
];

const SQL_SERVER_DATE_TYPES: &[&str] = &[
    "date",
    "datetime",
    "datetime2",
    "smalldatetime",
    "datetimeoffset",
    "time",
];

const SKIPPED_SEARCH_TYPES: &[&str] = &[
    "binary",
    "boolean",
    "geo_point",
    "geo_shape",
    "point",
    "shape",
    "dense_vector",
    "sparse_vector",
    "knn_vector",
    "rank_feature",
    "rank_features",
    "histogram",
    "aggregate_metric_double",
    "alias",
    "join",
    "percolator",
    "completion",
    "token_count",
];

const EXCLUDED_FROM_SOURCE_TYPES: &[&str] =
    &["binary", "dense_vector", "sparse_vector", "knn_vector"];

/// Validates that a server-provided environment variable name is safe for the probe to read
/// (`isValidProbeConnectionVariable` in `DataSecurityProbeScan.ts` + probe-runtime prefixes).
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

/// Maps a `DataStoreKind` to its Data Security probe engine (`getProbeEngineOfKind`).
pub fn probe_engine_of_kind(kind: Option<&str>) -> Option<&'static str> {
    match kind?.trim() {
        "PostgreSQL" => Some("postgresql"),
        "MySQL" => Some("mysql"),
        "SQL Server" => Some("sqlserver"),
        "Elasticsearch" | "OpenSearch" => Some(SEARCH_PROBE_ENGINE),
        other => match other.to_ascii_lowercase().as_str() {
            "postgresql" | "postgres" => Some("postgresql"),
            "mysql" | "mariadb" => Some("mysql"),
            "sqlserver" | "mssql" | "sql server" => Some("sqlserver"),
            "elasticsearch" | "opensearch" | "search" => Some(SEARCH_PROBE_ENGINE),
            _ => None,
        },
    }
}

/// Infers a Data Security scan engine from a connection string when neither `engine` nor `kind`
/// was provided by a minimal server payload.
pub fn infer_engine_from_connection_string(connection_string: &str) -> Option<&'static str> {
    let trimmed = connection_string.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("postgres://") || lower.starts_with("postgresql://") {
        return Some("postgresql");
    }
    if lower.starts_with("mysql://") || lower.starts_with("mariadb://") {
        return Some("mysql");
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
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(SEARCH_PROBE_ENGINE);
    }
    if trimmed.starts_with('{') {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
            if obj.contains_key("url") {
                return Some(SEARCH_PROBE_ENGINE);
            }
        }
    }
    if lower.contains("host=") && lower.contains("dbname=") {
        return Some("postgresql");
    }
    None
}

// ============================================================================
// Secret extraction & error sanitization
// ============================================================================

/// Extracts every secret from a database connection string (`getConnectionSecrets`).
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
                .find_map(|q| value.strip_prefix(*q).and_then(|r| r.strip_suffix(*q)))
                .unwrap_or(value);
            add(unquoted.to_string());
        }
    }

    if js_trim(connection_string).starts_with('{') {
        if let Ok(value) = serde_json::from_str::<Value>(connection_string) {
            add_json_secrets(&value, &mut add, 0);
        }
    }

    secrets.retain(|s| utf16_len(s) >= 3);
    secrets.sort_by_key(|s| std::cmp::Reverse(utf16_len(s)));
    secrets
}

/// Extracts every secret from a search cluster connection string (`getSearchConnectionSecrets`):
/// database secrets + `Authorization` header (with and without `Basic `/`ApiKey ` prefix) +
/// `api_key` URL query parameter (raw and percent-encoded).
pub fn search_connection_secrets(connection_string: &str) -> Vec<String> {
    let mut secrets = connection_secrets(connection_string);
    let mut add = |secret: String| {
        if !secrets.contains(&secret) {
            secrets.push(secret);
        }
    };

    if let Ok(conn) = read_search_connection(connection_string) {
        if let Some(auth) = conn.authorization {
            if let Some(token) = auth
                .strip_prefix("Basic ")
                .or_else(|| auth.strip_prefix("ApiKey "))
            {
                add(token.to_string());
            }
            add(auth);
        }
    }

    if let Ok(url) = Url::parse(connection_string.trim()) {
        for (k, v) in url.query_pairs() {
            if k == "api_key" && !v.is_empty() {
                add(v.to_string());
                let encoded = utf8_percent_encode(&v, NON_ALPHANUMERIC).to_string();
                add(encoded);
            }
        }
    }

    secrets.retain(|s| utf16_len(s) >= 3);
    secrets.sort_by_key(|s| std::cmp::Reverse(utf16_len(s)));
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

/// Scrubs all secrets from an error or warning message, keeps the first line, and truncates to
/// 300 UTF-16 code units (`sanitizeErrorMessage`).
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

// ============================================================================
// Work parsing & scan setup (`DataSecurityProbeScan.ts`)
// ============================================================================

/// Limits handed to a probe scan (`DataSecurityProbeLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataSecurityProbeLimits {
    /// Maximum rows/documents sampled per table/index.
    pub max_rows_per_table: usize,
    /// Maximum tables/index patterns sampled.
    pub max_tables: usize,
    /// Maximum characters/bytes read across the scan.
    pub max_bytes_total: u64,
    /// Maximum wall-clock duration in seconds.
    pub time_limit_in_seconds: u64,
}

/// One due store work item from `POST /probe/data-security/work` (`DataSecurityProbeStoreWork`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataSecurityProbeStoreWork {
    /// Store ID.
    pub data_store_id: String,
    /// Store kind (`PostgreSQL`, `MySQL`, `SQL Server`, `Elasticsearch`, `OpenSearch`, ...).
    pub kind: String,
    /// Probe engine (`postgresql`, `mysql`, `sqlserver`, `search`, or `None` if omitted by a
    /// minimal server so it can be inferred from the connection string).
    pub engine: Option<String>,
    /// Environment variable name holding the connection string on the probe.
    pub probe_connection_variable: String,
    /// Scan limits.
    pub limits: DataSecurityProbeLimits,
    /// Schema/table/column or index/field exclusions.
    pub exclusions: Vec<String>,
    /// Project custom data type definitions.
    pub custom_data_types: Vec<CustomDataTypeDefinition>,
    /// Built-in data type IDs disabled by the project.
    pub disabled_data_type_ids: Vec<String>,
    /// Values marked never-sensitive by the project.
    pub allowed_values: Vec<String>,
    /// Project fingerprint HMAC key.
    pub fingerprint_key: String,
    /// Whether free-text names-and-addresses NER scanning is enabled for this project.
    pub find_names_and_addresses: bool,
    /// Optional model resume cursor (`modelResumeAt`).
    pub model_resume_at: Option<String>,
    /// Shadow data type drafts to count without creating findings.
    pub shadow_data_types: Vec<ShadowDraft>,
}

/// Endpoint exposure posture facts reported by a search-cluster scan (`DataStorePostureFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataStorePostureFacts {
    /// ISO-8601 timestamp when checked.
    pub read_at: String,
    /// `"Network"` when checked from a customer's probe (`DataStorePostureReadFrom.Network`).
    pub read_from: String,
    /// Whether unauthenticated reads succeed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anonymous_read: Option<Option<bool>>,
    /// Whether unauthenticated writes succeed (`Some(None)` = unknowable).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anonymous_write: Option<Option<bool>>,
    /// Public internet read (`None` / `Some(None)` from a private probe unless `anonymousRead == false`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_read: Option<Option<bool>>,
    /// Public internet write.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_write: Option<Option<bool>>,
    /// Public network access (`Some(None)` from a private probe).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_network_access: Option<Option<bool>>,
    /// Firewall open to all addresses (`Some(None)`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_to_all_addresses: Option<Option<bool>>,
    /// Whether TLS is enforced (plaintext refused).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encryption_in_transit_enforced: Option<Option<bool>>,
    /// Minimum TLS version (`Some(None)` for HTTPS endpoints).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum_tls_version: Option<Option<String>>,
    /// Fact names that could not be determined from the probe's vantage point.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowable_facts: Vec<String>,
}

/// Full Data Security content scan result (`ContentScanResult` in `DataSecurityScanTypes.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentScanResult {
    /// Sensitive data findings by column or index field.
    pub locations: Vec<LocationFindings>,
    /// Tables or index patterns sampled.
    pub read_log: Vec<String>,
    /// Number of tables or index patterns read.
    pub objects_read: u64,
    /// Number of rows or documents sampled.
    pub rows_read: u64,
    /// Total text bytes/characters read.
    pub bytes_read: u64,
    /// Bounded non-fatal scan warnings.
    pub warnings: Vec<String>,
    /// MinHash fingerprints by High-confidence dataTypeId.
    pub fingerprints: BTreeMap<String, Vec<u16>>,
    /// Password-named columns/fields holding non-hashed values.
    pub plaintext_password_fields: Vec<String>,
    /// Estimated sensitive rows/documents scaled to the store.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_records: Option<u64>,
    /// Whether the scan finished all eligible tables/indices within budgets.
    pub is_complete: bool,
    /// Fields no detector placed, described only by shape (never raw values).
    pub unplaced_fields: Vec<UnplacedField>,
    /// Counts for shadow drafts (omitted when no shadow drafts were configured).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow_counts: Option<ShadowCounts>,
    /// Search cluster exposure posture (only set for Elasticsearch/OpenSearch).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub posture: Option<DataStorePostureFacts>,
}

/// Wire report posted to `POST /probe/data-security/result` (`DataSecurityProbeResultReport`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataSecurityProbeResultReport {
    /// Store ID.
    pub data_store_id: String,
    /// ISO-8601 UTC timestamp when the scan started.
    pub started_at: String,
    /// Scan result on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<ContentScanResult>,
    /// Sanitized error message on failure (never contains credentials).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn read_strings(value: Option<&Value>, max: usize, max_len: usize) -> Vec<String> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .take(max)
        .map(|s| utf16_prefix(s, max_len).to_string())
        .collect()
}

fn read_whole_usize(value: Option<&Value>, fallback: usize, max: usize) -> usize {
    match value.and_then(Value::as_f64) {
        Some(n) if n.is_finite() && n >= 0.0 => (n.floor() as usize).min(max),
        _ => fallback,
    }
}

fn read_whole_u64(value: Option<&Value>, fallback: u64, max: u64) -> u64 {
    match value.and_then(Value::as_f64) {
        Some(n) if n.is_finite() && n >= 0.0 => (n.floor() as u64).min(max),
        _ => fallback,
    }
}

fn read_custom_data_type(value: &Value) -> Option<CustomDataTypeDefinition> {
    let obj = value.as_object()?;
    let data_type_id = obj.get("dataTypeId").and_then(Value::as_str)?;
    if !data_type_id.starts_with("custom:") {
        return None;
    }
    let pattern = obj
        .get("pattern")
        .and_then(Value::as_str)
        .map(|p| utf16_prefix(p, 1_000).to_string());
    let validator = obj
        .get("validator")
        .and_then(Value::as_str)
        .map(CustomDataTypeValidator::read)
        .unwrap_or(CustomDataTypeValidator::None);
    Some(CustomDataTypeDefinition {
        data_type_id: utf16_prefix(data_type_id, 100).to_string(),
        pattern,
        ignore_case: obj.get("ignoreCase") == Some(&Value::Bool(true)),
        keywords: read_strings(obj.get("keywords"), 50, 100),
        requires_keyword: obj.get("requiresKeyword") == Some(&Value::Bool(true)),
        name_hints: read_strings(obj.get("nameHints"), 50, 100),
        validator,
    })
}

fn read_shadow_data_type(value: &Value) -> Option<ShadowDraft> {
    let obj = value.as_object()?;
    let key = obj.get("key").and_then(Value::as_str)?;
    if !is_shadow_key(key) {
        return None;
    }
    let mut def_map = obj
        .get("definition")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    def_map.insert(
        "dataTypeId".to_string(),
        Value::String("custom:shadow".to_string()),
    );
    let definition = read_custom_data_type(&Value::Object(def_map))?;
    if definition.pattern.as_deref().is_none_or(|p| p.is_empty()) {
        return None;
    }
    Some(ShadowDraft {
        key: key.to_string(),
        definition,
    })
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
    item.get("probeConnectionVariable")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
}

/// Strictly parses a Data Security work item from `POST /probe/data-security/work`
/// (`readProbeStoreWork` in `DataSecurityProbeScan.ts`).
///
/// Accepts `engine` directly (Node control plane) and also derives `engine` from `kind` when a
/// Rust `ou-ingest` work response omits `engine`.
pub fn read_probe_store_work(value: &Value) -> Option<DataSecurityProbeStoreWork> {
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

    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    let engine = match item.get("engine").and_then(Value::as_str) {
        Some("postgresql") => Some("postgresql".to_string()),
        Some("mysql") => Some("mysql".to_string()),
        Some("sqlserver") => Some("sqlserver".to_string()),
        Some(SEARCH_PROBE_ENGINE) => {
            if !matches!(kind.as_str(), "Elasticsearch" | "OpenSearch") {
                return None;
            }
            Some(SEARCH_PROBE_ENGINE.to_string())
        }
        Some(_) => return None,
        None => probe_engine_of_kind(if kind.is_empty() { None } else { Some(&kind) })
            .map(ToString::to_string),
    };

    let probe_connection_variable = extract_connection_variable(item)?;
    let limits_obj = item.get("limits").and_then(Value::as_object);
    let limits = DataSecurityProbeLimits {
        max_rows_per_table: read_whole_usize(
            limits_obj.and_then(|l| l.get("maxRowsPerTable")),
            1_000,
            100_000,
        ),
        max_tables: read_whole_usize(limits_obj.and_then(|l| l.get("maxTables")), 200, 5_000),
        max_bytes_total: read_whole_u64(
            limits_obj.and_then(|l| l.get("maxBytesTotal")),
            50 * 1024 * 1024,
            1024 * 1024 * 1024,
        ),
        time_limit_in_seconds: read_whole_u64(
            limits_obj.and_then(|l| l.get("timeLimitInSeconds")),
            DEFAULT_SCAN_TIME_LIMIT_SECS,
            3_600,
        )
        .max(10),
    };

    let exclusions = read_strings(
        item.get("exclusions")
            .or_else(|| item.get("scanExclusions")),
        500,
        500,
    );
    let custom_data_types: Vec<CustomDataTypeDefinition> = item
        .get("customDataTypes")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .take(200)
                .filter_map(read_custom_data_type)
                .collect()
        })
        .unwrap_or_default();
    let shadow_data_types: Vec<ShadowDraft> = item
        .get("shadowDataTypes")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .take(MAX_SHADOW_DETECTORS)
                .filter_map(read_shadow_data_type)
                .collect()
        })
        .unwrap_or_default();
    let model_resume_at = item
        .get("modelResumeAt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| utf16_prefix(s, 500).to_string());

    Some(DataSecurityProbeStoreWork {
        data_store_id,
        kind,
        engine,
        probe_connection_variable,
        limits,
        exclusions,
        custom_data_types,
        disabled_data_type_ids: read_strings(item.get("disabledDataTypeIds"), 500, 100),
        allowed_values: read_strings(item.get("allowedValues"), 1_000, 500),
        fingerprint_key: item
            .get("fingerprintKey")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        find_names_and_addresses: item.get("findNamesAndAddresses") == Some(&Value::Bool(true)),
        model_resume_at,
        shadow_data_types,
    })
}

/// Normalizes allowed values identically to `normalizeAllowedValues` in `DataSecurityProbeScan.ts`:
/// trimmed & lower-cased, plus digits-only for formatted numbers (e.g. `"4111 1111 1111 1111"` ->
/// `"4111111111111111"`).
pub fn normalize_allowed_values(values: &[String]) -> HashSet<String> {
    let mut allowed = HashSet::new();
    for value in values {
        let normalized = value.trim().to_lowercase();
        if normalized.is_empty() {
            continue;
        }
        let mut digits = String::new();
        let mut is_number = true;
        for ch in normalized.chars() {
            if ch.is_ascii_digit() {
                digits.push(ch);
            } else if !matches!(ch, ' ' | '-' | '.' | '(' | ')' | '+' | '/') {
                is_number = false;
                break;
            }
        }
        allowed.insert(normalized);
        if is_number && !digits.is_empty() {
            allowed.insert(digits);
        }
    }
    allowed
}

/// Linear-time ECMAScript `RegExp` candidate finder backed by `ou_sandbox::js::regexp::JsRegExp`.
fn compile_regex_finder(pattern: &str, flags: &str) -> Option<Arc<dyn CandidateFinder>> {
    let regex = JsRegExp::compile(pattern, flags).ok()?;
    let finder = move |text: &str| -> Vec<Range<usize>> {
        regex
            .find_all(text)
            .into_iter()
            .map(|m| m.byte_start..m.byte_end)
            .collect()
    };
    Some(Arc::new(finder))
}

struct CompiledScanOptions {
    scanner: Scanner,
    shadow_detectors: Vec<ShadowDetector>,
    limits: DataSecurityProbeLimits,
    deadline: DateTime<Utc>,
    exclusions: Vec<String>,
    fingerprint_key: String,
    find_names_and_addresses: bool,
}

fn build_scan_options(
    work: &DataSecurityProbeStoreWork,
    now: DateTime<Utc>,
) -> CompiledScanOptions {
    let allowed_values = normalize_allowed_values(&work.allowed_values);
    let mut custom_detectors = Vec::new();
    let mut extra_hints = Vec::new();
    for def in &work.custom_data_types {
        if let Some(det) = compile_custom_data_type(def, compile_regex_finder) {
            custom_detectors.push(det);
        }
        if !def.name_hints.is_empty() {
            extra_hints.push(NameHints {
                data_type_id: def.data_type_id.clone(),
                hints: def.name_hints.clone(),
            });
        }
    }
    let scanner = Scanner::new(ScannerOptions {
        detectors: None,
        custom_detectors,
        disabled_data_type_ids: work.disabled_data_type_ids.iter().cloned().collect(),
        allowed_values: allowed_values.clone(),
        extra_hints,
        reads_query_string_names: None,
    });
    let shadow_detectors = compile_shadow_detectors(
        &work.shadow_data_types,
        &allowed_values,
        compile_regex_finder,
    );
    let deadline = now + ChronoDuration::seconds(work.limits.time_limit_in_seconds as i64);
    CompiledScanOptions {
        scanner,
        shadow_detectors,
        limits: work.limits,
        deadline,
        exclusions: work.exclusions.clone(),
        fingerprint_key: work.fingerprint_key.clone(),
        find_names_and_addresses: work.find_names_and_addresses,
    }
}

/// Scans one Data Security store work item and returns the exact wire report. Never panics.
pub async fn scan_store(
    raw_work: &Value,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
    trusted_cas: &TrustedCas,
) -> Option<DataSecurityProbeResultReport> {
    let work = read_probe_store_work(raw_work)?;
    Some(scan_parsed_store(&work, env_lookup, trusted_cas).await)
}

/// Scans one already-parsed [`DataSecurityProbeStoreWork`] item.
pub async fn scan_parsed_store(
    work: &DataSecurityProbeStoreWork,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
    trusted_cas: &TrustedCas,
) -> DataSecurityProbeResultReport {
    let now = Utc::now();
    let started_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let var_name = work.probe_connection_variable.as_str();

    if !is_valid_probe_connection_variable(var_name) {
        return DataSecurityProbeResultReport {
            data_store_id: work.data_store_id.clone(),
            started_at,
            result: None,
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
        return DataSecurityProbeResultReport {
            data_store_id: work.data_store_id.clone(),
            started_at,
            result: None,
            error: Some(format!("The probe has no environment variable {var_name}.")),
        };
    };

    let Some(engine) = work
        .engine
        .as_deref()
        .or_else(|| infer_engine_from_connection_string(&connection_string))
    else {
        return DataSecurityProbeResultReport {
            data_store_id: work.data_store_id.clone(),
            started_at,
            result: None,
            error: Some(
                "Data Security could not determine the database or search engine for this store."
                    .to_string(),
            ),
        };
    };

    let options = build_scan_options(work, now);
    let outcome = if engine == SEARCH_PROBE_ENGINE {
        sample_search_store(&work.kind, &connection_string, &options, trusted_cas).await
    } else {
        sample_database(engine, &connection_string, &options).await
    };

    match outcome {
        Ok(result) => DataSecurityProbeResultReport {
            data_store_id: work.data_store_id.clone(),
            started_at,
            result: Some(result),
            error: None,
        },
        Err(err) => {
            let secrets = if engine == SEARCH_PROBE_ENGINE {
                search_connection_secrets(&connection_string)
            } else {
                connection_secrets(&connection_string)
            };
            DataSecurityProbeResultReport {
                data_store_id: work.data_store_id.clone(),
                started_at,
                result: None,
                error: Some(sanitize_error_message(&err, &secrets)),
            }
        }
    }
}

// ============================================================================
// SQL Database Sampler (`DatabaseSampler.ts`)
// ============================================================================

#[derive(Debug, Clone)]
struct TableToSample {
    schema: String,
    table: String,
    estimated_rows: i64,
}

#[derive(Debug, Clone)]
struct ColumnToSample {
    name: String,
    data_type: String,
}

fn check_identifier(name: &str, max_length: usize) -> Result<(), String> {
    if name.is_empty() || utf16_len(name) > max_length || name.contains('\0') {
        return Err("A table or column name could not be quoted safely.".to_string());
    }
    Ok(())
}

/// Quotes a PostgreSQL identifier (`quotePostgresIdentifier`).
pub fn quote_postgres_identifier(name: &str) -> Result<String, String> {
    check_identifier(name, 1_024)?;
    Ok(format!("\"{}\"", name.replace('"', "\"\"")))
}

/// Quotes a MySQL/MariaDB identifier (`quoteMySqlIdentifier`).
pub fn quote_mysql_identifier(name: &str) -> Result<String, String> {
    check_identifier(name, 1_024)?;
    Ok(format!("`{}`", name.replace('`', "``")))
}

/// Quotes a SQL Server identifier (`quoteSqlServerIdentifier`).
pub fn quote_sql_server_identifier(name: &str) -> Result<String, String> {
    check_identifier(name, 128)?;
    Ok(format!("[{}]", name.replace(']', "]]")))
}

fn read_sql_exclusions(exclusions: &[String]) -> HashSet<String> {
    exclusions
        .iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn is_sql_table_excluded(table: &TableToSample, excluded: &HashSet<String>) -> bool {
    let schema = table.schema.to_lowercase();
    let name = table.table.to_lowercase();
    excluded.contains(&schema)
        || excluded.contains(&name)
        || excluded.contains(&format!("{schema}.{name}"))
}

fn is_sql_column_excluded(
    table: &TableToSample,
    column: &ColumnToSample,
    excluded: &HashSet<String>,
) -> bool {
    let schema = table.schema.to_lowercase();
    let table_name = table.table.to_lowercase();
    let col_name = column.name.to_lowercase();
    excluded.contains(&format!("{schema}.{table_name}.{col_name}"))
        || excluded.contains(&format!("{table_name}.{col_name}"))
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

enum SqlSamplerSession {
    Postgres(PgConnection),
    Mysql(MySqlConnection),
    SqlServer(Box<TdsClient<tokio_util::compat::Compat<TcpStream>>>),
}

impl SqlSamplerSession {
    async fn open(engine: &str, connection_string: &str) -> Result<Self, String> {
        match engine {
            "postgresql" => {
                let options = PgConnectOptions::from_str(connection_string.trim())
                    .map_err(|e| e.to_string())?
                    .application_name(APPLICATION_NAME)
                    .statement_cache_capacity(0);
                let mut conn = tokio::time::timeout(CONNECT_TIMEOUT, options.connect())
                    .await
                    .map_err(|_| "Connecting to PostgreSQL timed out.".to_string())?
                    .map_err(|e| e.to_string())?;
                if let Err(err) = tokio::time::timeout(
                    STATEMENT_TIMEOUT,
                    conn.execute(sqlx::raw_sql(
                        "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY",
                    )),
                )
                .await
                .map_err(|_| "Setting PostgreSQL read-only session timed out.".to_string())
                .and_then(|r| r.map_err(|e| e.to_string()))
                {
                    let _ = conn.close().await;
                    return Err(err);
                }
                Ok(Self::Postgres(conn))
            }
            "mysql" => {
                let normalized = without_mariadb_scheme(connection_string);
                let options = MySqlConnectOptions::from_str(&normalized)
                    .map_err(|e| e.to_string())?
                    .statement_cache_capacity(0);
                let mut conn = tokio::time::timeout(CONNECT_TIMEOUT, options.connect())
                    .await
                    .map_err(|_| "Connecting to MySQL timed out.".to_string())?
                    .map_err(|e| e.to_string())?;
                let setup = async {
                    conn.execute(sqlx::raw_sql("SET SESSION TRANSACTION READ ONLY"))
                        .await?;
                    conn.execute(sqlx::raw_sql(AssertSqlSafe(format!(
                        "SET SESSION lock_wait_timeout = {}",
                        LOCK_TIMEOUT.as_secs().max(1)
                    ))))
                    .await?;
                    if conn
                        .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                            "SET SESSION MAX_EXECUTION_TIME = {}",
                            STATEMENT_TIMEOUT.as_millis()
                        ))))
                        .await
                        .is_err()
                    {
                        conn.execute(sqlx::raw_sql(AssertSqlSafe(format!(
                            "SET SESSION max_statement_time = {}",
                            STATEMENT_TIMEOUT.as_secs().max(1)
                        ))))
                        .await?;
                    }
                    Ok::<(), sqlx::Error>(())
                };
                if let Err(err) = tokio::time::timeout(STATEMENT_TIMEOUT, setup)
                    .await
                    .map_err(|_| "Setting MySQL read-only session timed out.".to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))
                {
                    let _ = conn.close().await;
                    return Err(err);
                }
                Ok(Self::Mysql(conn))
            }
            "sqlserver" => {
                let parsed = parse_sql_server_connection(connection_string)?;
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
                let client = tokio::time::timeout(CONNECT_TIMEOUT, async {
                    let tcp = TcpStream::connect((host_only, parsed.port))
                        .await
                        .map_err(|e| e.to_string())?;
                    let _ = tcp.set_nodelay(true);
                    TdsClient::connect(cfg, tcp.compat_write())
                        .await
                        .map_err(|e| e.to_string())
                })
                .await
                .map_err(|_| "Connecting to SQL Server timed out.".to_string())??;
                Ok(Self::SqlServer(Box::new(client)))
            }
            other => Err(format!("Data Security cannot sample {other} databases.")),
        }
    }

    async fn list_tables(&mut self, limit: usize) -> Result<Vec<TableToSample>, String> {
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        match self {
            Self::Postgres(conn) => {
                let rows = pg_ro_query(
                    conn,
                    STATEMENT_TIMEOUT,
                    "SELECT t.table_schema AS table_schema, t.table_name AS table_name,
                       COALESCE(CASE WHEN c.relkind = 'p' THEN (
                         SELECT SUM(GREATEST(child.reltuples, 0))
                         FROM pg_catalog.pg_inherits i
                         JOIN pg_catalog.pg_class child ON child.oid = i.inhrelid
                         WHERE i.inhparent = c.oid
                       ) ELSE c.reltuples END, -1)::bigint AS estimated_rows
                     FROM information_schema.tables t
                     JOIN pg_catalog.pg_namespace n ON n.nspname = t.table_schema
                     JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = t.table_name
                     WHERE t.table_type = 'BASE TABLE'
                       AND t.table_schema NOT IN ('pg_catalog', 'information_schema')
                       AND t.table_schema NOT LIKE 'pg\\_toast%'
                       AND t.table_schema NOT LIKE 'pg\\_temp\\_%'
                       AND NOT c.relispartition
                     ORDER BY t.table_schema, t.table_name
                     LIMIT $1",
                    &[SqlParam::Int(limit_i64)],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let schema: String = row.try_get("table_schema").ok()?;
                        let table: String = row.try_get("table_name").ok()?;
                        if schema.is_empty() || table.is_empty() {
                            return None;
                        }
                        let estimated_rows: i64 = row.try_get("estimated_rows").unwrap_or(-1);
                        Some(TableToSample {
                            schema,
                            table,
                            estimated_rows,
                        })
                    })
                    .collect())
            }
            Self::Mysql(conn) => {
                let rows = mysql_ro_query(
                    conn,
                    STATEMENT_TIMEOUT,
                    "SELECT TABLE_SCHEMA AS table_schema, TABLE_NAME AS table_name, TABLE_ROWS AS estimated_rows
                     FROM information_schema.TABLES
                     WHERE TABLE_TYPE = 'BASE TABLE'
                       AND TABLE_SCHEMA NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')
                       AND (DATABASE() IS NULL OR TABLE_SCHEMA = DATABASE())
                     ORDER BY TABLE_SCHEMA, TABLE_NAME
                     LIMIT ?",
                    &[SqlParam::Int(limit_i64)],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let schema = mysql_text_col(row, 0)?;
                        let table = mysql_text_col(row, 1)?;
                        if schema.is_empty() || table.is_empty() {
                            return None;
                        }
                        let estimated_rows = row
                            .try_get::<Option<i64>, _>(2)
                            .ok()
                            .flatten()
                            .or_else(|| {
                                row.try_get::<Option<u64>, _>(2)
                                    .ok()
                                    .flatten()
                                    .and_then(|u| i64::try_from(u).ok())
                            })
                            .unwrap_or(-1);
                        Some(TableToSample {
                            schema,
                            table,
                            estimated_rows,
                        })
                    })
                    .collect())
            }
            Self::SqlServer(client) => {
                let rows = tds_query(
                    client,
                    STATEMENT_TIMEOUT,
                    "SELECT TOP (@P1) t.TABLE_SCHEMA AS table_schema, t.TABLE_NAME AS table_name,
                       (SELECT SUM(p.rows) FROM sys.partitions p
                         WHERE p.object_id = OBJECT_ID(QUOTENAME(t.TABLE_SCHEMA) + N'.' + QUOTENAME(t.TABLE_NAME))
                           AND p.index_id IN (0, 1)) AS estimated_rows
                     FROM INFORMATION_SCHEMA.TABLES t
                     WHERE t.TABLE_TYPE = 'BASE TABLE'
                       AND t.TABLE_SCHEMA NOT IN ('sys', 'INFORMATION_SCHEMA')
                       AND COALESCE(OBJECTPROPERTY(OBJECT_ID(QUOTENAME(t.TABLE_SCHEMA) + N'.' + QUOTENAME(t.TABLE_NAME)), 'IsMSShipped'), 0) = 0
                     ORDER BY t.TABLE_SCHEMA, t.TABLE_NAME",
                    &[SqlParam::Int(limit_i64)],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let schema = tds_col_text(row, 0)?;
                        let table = tds_col_text(row, 1)?;
                        if schema.is_empty() || table.is_empty() {
                            return None;
                        }
                        let estimated_rows = tds_col_i64(row, 2).unwrap_or(-1);
                        Some(TableToSample {
                            schema,
                            table,
                            estimated_rows,
                        })
                    })
                    .collect())
            }
        }
    }

    async fn list_columns(&mut self, table: &TableToSample) -> Result<Vec<ColumnToSample>, String> {
        let max_cols = MAX_COLUMNS_PER_TABLE * 2;
        match self {
            Self::Postgres(conn) => {
                let sql = format!(
                    "SELECT column_name, data_type
                     FROM information_schema.columns
                     WHERE table_schema = $1 AND table_name = $2
                     ORDER BY ordinal_position
                     LIMIT {max_cols}"
                );
                let rows = pg_ro_query(
                    conn,
                    STATEMENT_TIMEOUT,
                    &sql,
                    &[
                        SqlParam::Text(table.schema.clone()),
                        SqlParam::Text(table.table.clone()),
                    ],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let name: String = row.try_get("column_name").ok()?;
                        if name.is_empty() {
                            return None;
                        }
                        let data_type: String = row
                            .try_get::<Option<String>, _>("data_type")
                            .ok()
                            .flatten()
                            .unwrap_or_default()
                            .to_lowercase();
                        Some(ColumnToSample { name, data_type })
                    })
                    .collect())
            }
            Self::Mysql(conn) => {
                let sql = format!(
                    "SELECT COLUMN_NAME AS column_name, DATA_TYPE AS data_type
                     FROM information_schema.COLUMNS
                     WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?
                     ORDER BY ORDINAL_POSITION
                     LIMIT {max_cols}"
                );
                let rows = mysql_ro_query(
                    conn,
                    STATEMENT_TIMEOUT,
                    &sql,
                    &[
                        SqlParam::Text(table.schema.clone()),
                        SqlParam::Text(table.table.clone()),
                    ],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let name = mysql_text_col(row, 0)?;
                        if name.is_empty() {
                            return None;
                        }
                        let data_type = mysql_text_col(row, 1).unwrap_or_default().to_lowercase();
                        Some(ColumnToSample { name, data_type })
                    })
                    .collect())
            }
            Self::SqlServer(client) => {
                let sql = format!(
                    "SELECT TOP ({max_cols}) COLUMN_NAME AS column_name, DATA_TYPE AS data_type
                     FROM INFORMATION_SCHEMA.COLUMNS
                     WHERE TABLE_SCHEMA = @P1 AND TABLE_NAME = @P2
                     ORDER BY ORDINAL_POSITION"
                );
                let rows = tds_query(
                    client,
                    STATEMENT_TIMEOUT,
                    &sql,
                    &[
                        SqlParam::Text(table.schema.clone()),
                        SqlParam::Text(table.table.clone()),
                    ],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let name = tds_col_text(row, 0)?;
                        if name.is_empty() {
                            return None;
                        }
                        let data_type = tds_col_text(row, 1).unwrap_or_default().to_lowercase();
                        Some(ColumnToSample { name, data_type })
                    })
                    .collect())
            }
        }
    }

    /// Samples up to `limit` rows from `table`, returning `Vec<Vec<Option<String>>>` aligned with
    /// `columns`.
    async fn sample_rows(
        &mut self,
        table: &TableToSample,
        columns: &[ColumnToSample],
        limit: usize,
        timeout: Duration,
    ) -> Result<Vec<Vec<Option<String>>>, String> {
        let limit = limit.max(1);
        match self {
            Self::Postgres(conn) => {
                let mut select_parts = Vec::with_capacity(columns.len());
                for (idx, col) in columns.iter().enumerate() {
                    let qcol = quote_postgres_identifier(&col.name)?;
                    let alias = quote_postgres_identifier(&format!("c{idx}"))?;
                    select_parts.push(format!(
                        "LEFT(CAST({qcol} AS text), {MAX_VALUE_LENGTH}) AS {alias}"
                    ));
                }
                let select = select_parts.join(", ");
                let from = format!(
                    "{}.{}",
                    quote_postgres_identifier(&table.schema)?,
                    quote_postgres_identifier(&table.table)?
                );
                let is_large = table.estimated_rows > (limit as i64) * TABLESAMPLE_FACTOR;
                let rows = if is_large {
                    let percent = (((limit as f64) * 4.0) / (table.estimated_rows as f64) * 100.0)
                        .clamp(0.0001, 100.0);
                    let sampled = pg_ro_query(
                        conn,
                        timeout,
                        &format!(
                            "SELECT {select} FROM {from} TABLESAMPLE SYSTEM ({percent:.4}) LIMIT {limit}"
                        ),
                        &[],
                    )
                    .await?;
                    if sampled.len() >= limit.div_ceil(2) {
                        sampled
                    } else {
                        pg_ro_query(
                            conn,
                            timeout,
                            &format!("SELECT {select} FROM {from} LIMIT {limit}"),
                            &[],
                        )
                        .await?
                    }
                } else {
                    pg_ro_query(
                        conn,
                        timeout,
                        &format!("SELECT {select} FROM {from} LIMIT {limit}"),
                        &[],
                    )
                    .await?
                };
                Ok(rows
                    .iter()
                    .map(|row| {
                        (0..columns.len())
                            .map(|idx| row.try_get::<Option<String>, _>(idx).ok().flatten())
                            .collect()
                    })
                    .collect())
            }
            Self::Mysql(conn) => {
                let mut select_parts = Vec::with_capacity(columns.len());
                for (idx, col) in columns.iter().enumerate() {
                    let qcol = quote_mysql_identifier(&col.name)?;
                    let alias = quote_mysql_identifier(&format!("c{idx}"))?;
                    select_parts.push(format!(
                        "LEFT(CAST({qcol} AS CHAR), {MAX_VALUE_LENGTH}) AS {alias}"
                    ));
                }
                let select = select_parts.join(", ");
                let from = format!(
                    "{}.{}",
                    quote_mysql_identifier(&table.schema)?,
                    quote_mysql_identifier(&table.table)?
                );
                let rows = mysql_ro_query(
                    conn,
                    timeout,
                    &format!("SELECT {select} FROM {from} LIMIT {limit}"),
                    &[],
                )
                .await?;
                Ok(rows
                    .iter()
                    .map(|row| {
                        (0..columns.len())
                            .map(|idx| mysql_text_col(row, idx))
                            .collect()
                    })
                    .collect())
            }
            Self::SqlServer(client) => {
                let mut select_parts = Vec::with_capacity(columns.len());
                for (idx, col) in columns.iter().enumerate() {
                    let qcol = quote_sql_server_identifier(&col.name)?;
                    let alias = quote_sql_server_identifier(&format!("c{idx}"))?;
                    let style = if SQL_SERVER_DATE_TYPES.contains(&col.data_type.as_str()) {
                        ", 126"
                    } else {
                        ""
                    };
                    select_parts.push(format!(
                        "LEFT(CONVERT(NVARCHAR(MAX), {qcol}{style}), {MAX_VALUE_LENGTH}) AS {alias}"
                    ));
                }
                let select = select_parts.join(", ");
                let from = format!(
                    "{}.{}",
                    quote_sql_server_identifier(&table.schema)?,
                    quote_sql_server_identifier(&table.table)?
                );
                let rows = tds_query(
                    client,
                    timeout,
                    &format!("SELECT TOP ({limit}) {select} FROM {from}"),
                    &[],
                )
                .await?;
                Ok(rows
                    .iter()
                    .map(|row| {
                        (0..columns.len())
                            .map(|idx| tds_col_text(row, idx))
                            .collect()
                    })
                    .collect())
            }
        }
    }

    async fn close(self) {
        match self {
            Self::Postgres(conn) => {
                let _ = conn.close().await;
            }
            Self::Mysql(conn) => {
                let _ = conn.close().await;
            }
            Self::SqlServer(client) => {
                let _ = tokio::time::timeout(Duration::from_secs(5), client.close()).await;
            }
        }
    }
}

enum SqlParam {
    Int(i64),
    Text(String),
}

async fn pg_ro_query(
    conn: &mut PgConnection,
    timeout: Duration,
    sql: &str,
    params: &[SqlParam],
) -> Result<Vec<PgRow>, String> {
    let stmt_ms = timeout.as_millis().max(1_000);
    let lock_ms = LOCK_TIMEOUT.min(timeout).as_millis().max(1_000);
    let outer = timeout + Duration::from_secs(5);
    let fut = async {
        conn.execute(sqlx::raw_sql("BEGIN")).await?;
        let res = async {
            conn.execute(sqlx::raw_sql("SET TRANSACTION READ ONLY"))
                .await?;
            conn.execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "SET LOCAL statement_timeout = {stmt_ms}"
            ))))
            .await?;
            conn.execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "SET LOCAL lock_timeout = {lock_ms}"
            ))))
            .await?;
            let mut query = sqlx::query(AssertSqlSafe(sql.to_string())).persistent(false);
            for param in params {
                query = match param {
                    SqlParam::Int(n) => query.bind(*n),
                    SqlParam::Text(s) => query.bind(s.clone()),
                };
            }
            query.fetch_all(&mut *conn).await
        }
        .await;
        let _ = conn.execute(sqlx::raw_sql("ROLLBACK")).await;
        res
    };
    match tokio::time::timeout(outer, fut).await {
        Ok(Ok(rows)) => Ok(rows),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("PostgreSQL query timed out.".to_string()),
    }
}

async fn mysql_ro_query(
    conn: &mut MySqlConnection,
    timeout: Duration,
    sql: &str,
    params: &[SqlParam],
) -> Result<Vec<MySqlRow>, String> {
    let outer = timeout + Duration::from_secs(5);
    let fut = async {
        conn.execute(sqlx::raw_sql("START TRANSACTION READ ONLY"))
            .await?;
        let res = if params.is_empty() {
            sqlx::raw_sql(AssertSqlSafe(sql.to_string()))
                .fetch_all(&mut *conn)
                .await
        } else {
            let mut query = sqlx::query(AssertSqlSafe(sql.to_string())).persistent(false);
            for param in params {
                query = match param {
                    SqlParam::Int(n) => query.bind(*n),
                    SqlParam::Text(s) => query.bind(s.clone()),
                };
            }
            query.fetch_all(&mut *conn).await
        };
        let _ = conn.execute(sqlx::raw_sql("ROLLBACK")).await;
        res
    };
    match tokio::time::timeout(outer, fut).await {
        Ok(Ok(rows)) => Ok(rows),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("MySQL query timed out.".to_string()),
    }
}

fn mysql_text_col(row: &MySqlRow, index: usize) -> Option<String> {
    if let Ok(opt) = row.try_get::<Option<String>, _>(index) {
        return opt;
    }
    row.try_get::<Option<Vec<u8>>, _>(index)
        .ok()
        .flatten()
        .map(|bytes| {
            let text = String::from_utf8_lossy(&bytes);
            utf16_prefix(&text, MAX_VALUE_LENGTH).to_string()
        })
}

async fn tds_query(
    client: &mut TdsClient<tokio_util::compat::Compat<TcpStream>>,
    timeout: Duration,
    sql: &str,
    params: &[SqlParam],
) -> Result<Vec<tiberius::Row>, String> {
    let prefixed = format!(
        "SET LOCK_TIMEOUT {}; SET DEADLOCK_PRIORITY LOW; SET TEXTSIZE {}; {sql}",
        LOCK_TIMEOUT.as_millis(),
        MAX_VALUE_LENGTH * 2
    );
    let fut = async {
        let mut query = TdsQuery::new(prefixed);
        for param in params {
            match param {
                SqlParam::Int(n) => query.bind(*n),
                SqlParam::Text(s) => query.bind(s.as_str()),
            }
        }
        query.query(client).await?.into_first_result().await
    };
    match tokio::time::timeout(timeout, fut).await {
        Ok(Ok(rows)) => Ok(rows),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("SQL Server query timed out.".to_string()),
    }
}

fn tds_col_text(row: &tiberius::Row, index: usize) -> Option<String> {
    let data = row.cells().nth(index).map(|(_, d)| d)?;
    match data {
        ColumnData::String(s) => s.as_ref().map(|v| v.to_string()),
        ColumnData::U8(v) => v.map(|n| n.to_string()),
        ColumnData::I16(v) => v.map(|n| n.to_string()),
        ColumnData::I32(v) => v.map(|n| n.to_string()),
        ColumnData::I64(v) => v.map(|n| n.to_string()),
        ColumnData::F32(v) => v.map(|n| n.to_string()),
        ColumnData::F64(v) => v.map(|n| n.to_string()),
        ColumnData::Bit(v) => v.map(|b| b.to_string()),
        ColumnData::Guid(v) => v.map(|g| g.to_string().to_uppercase()),
        ColumnData::Binary(v) => v.as_ref().map(|b| {
            let text = String::from_utf8_lossy(b);
            utf16_prefix(&text, MAX_VALUE_LENGTH).to_string()
        }),
        ColumnData::Numeric(v) => v.map(|n| f64::from(n).to_string()),
        ColumnData::Xml(v) => v.as_ref().map(|x| x.to_string()),
        _ => None,
    }
}

fn tds_col_i64(row: &tiberius::Row, index: usize) -> Option<i64> {
    let data = row.cells().nth(index).map(|(_, d)| d)?;
    match data {
        ColumnData::U8(v) => v.map(i64::from),
        ColumnData::I16(v) => v.map(i64::from),
        ColumnData::I32(v) => v.map(i64::from),
        ColumnData::I64(v) => *v,
        ColumnData::Numeric(v) => v.map(|n| f64::from(n) as i64),
        _ => None,
    }
}

struct ParsedSqlServerConnection {
    server: String,
    port: u16,
    user: Option<String>,
    password: Option<String>,
    database: Option<String>,
    encrypt: bool,
    trust_server_certificate: bool,
}

fn parse_sql_server_connection(
    connection_string: &str,
) -> Result<ParsedSqlServerConnection, String> {
    let trimmed = connection_string.trim();
    if trimmed.is_empty() {
        return Err("SQL Server connection string is empty.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    let stripped = [
        "jdbc:sqlserver://",
        "jdbc:mssql://",
        "sqlserver://",
        "mssql://",
    ]
    .iter()
    .find(|p| lower.starts_with(*p))
    .map(|p| &trimmed[p.len()..]);

    if let Some(rest) = stripped {
        let semicolon = rest.find(';');
        let has_authority = rest.contains('@')
            && semicolon.is_none_or(|semi| rest.find('@').is_some_and(|at| at < semi));
        if !has_authority {
            let host_part = semicolon.map_or(rest, |s| &rest[..s]);
            let (server, port) = match host_part.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(1433)),
                None => (host_part.to_string(), 1433),
            };
            let mut pairs = HashMap::new();
            if let Some(semi) = semicolon {
                for pair in rest[semi + 1..].split(';') {
                    if let Some((k, v)) = pair.split_once('=') {
                        pairs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
            }
            return Ok(ParsedSqlServerConnection {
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
        return Ok(ParsedSqlServerConnection {
            server: url.host_str().unwrap_or_default().to_string(),
            port: url.port().unwrap_or(1433),
            user: percent_decode(url.username()).filter(|s| !s.is_empty()),
            password: url
                .password()
                .and_then(percent_decode)
                .filter(|s| !s.is_empty()),
            database,
            encrypt: params.get("encrypt").map(String::as_str) != Some("false"),
            trust_server_certificate: params
                .get("trustServerCertificate")
                .or_else(|| params.get("trustservercertificate"))
                .is_some_and(|v| v.eq_ignore_ascii_case("true")),
        });
    }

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
    Ok(ParsedSqlServerConnection {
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
        encrypt: pairs
            .get("encrypt")
            .map(|v| {
                !matches!(
                    v.to_ascii_lowercase().as_str(),
                    "false" | "no" | "0" | "off"
                )
            })
            .unwrap_or(true),
        trust_server_certificate: pairs
            .get("trustservercertificate")
            .or_else(|| pairs.get("trust server certificate"))
            .is_some_and(|v| {
                matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1" | "on")
            }),
    })
}

fn push_warning(warnings: &mut Vec<String>, message: String) {
    if warnings.len() < MAX_WARNINGS && !warnings.contains(&message) {
        warnings.push(message);
    }
}

async fn sample_database(
    engine: &str,
    connection_string: &str,
    options: &CompiledScanOptions,
) -> Result<ContentScanResult, String> {
    let secrets = connection_secrets(connection_string);
    let mut result = ContentScanResult {
        is_complete: true,
        ..ContentScanResult::default()
    };
    let mut warnings: Vec<String> = Vec::new();
    let mut fingerprints = FingerprintAccumulator::new(&options.fingerprint_key);
    let mut locations: Vec<LocationFindings> = Vec::new();
    let mut plaintext_password_fields: Vec<String> = Vec::new();
    let mut unplaced_fields: Vec<UnplacedField> = Vec::new();
    let mut shadow_counts: ShadowCounts = BTreeMap::new();
    let excluded = read_sql_exclusions(&options.exclusions);
    let mut is_complete = true;
    let mut estimated_records: f64 = 0.0;
    let mut saw_model_free_text = false;

    if Utc::now() >= options.deadline {
        result.warnings =
            vec!["The scan reached its time limit before it could connect.".to_string()];
        result.is_complete = false;
        return Ok(result);
    }

    let mut session = SqlSamplerSession::open(engine, connection_string)
        .await
        .map_err(|err| {
            format!(
                "Could not connect to the database: {}",
                sanitize_error_message(&err, &secrets)
            )
        })?;

    let list_limit = MAX_LISTED_TABLES.min(options.limits.max_tables.max(1) * TABLE_LISTING_FACTOR);
    let listed = match session.list_tables(list_limit).await {
        Ok(tables) => tables,
        Err(err) => {
            session.close().await;
            push_warning(
                &mut warnings,
                format!(
                    "Could not list the tables: {}",
                    sanitize_error_message(&err, &secrets)
                ),
            );
            result.warnings = warnings;
            result.is_complete = false;
            return Ok(result);
        }
    };

    let mut eligible: Vec<TableToSample> = listed
        .into_iter()
        .filter(|t| !is_sql_table_excluded(t, &excluded))
        .collect();
    let eligible_count = eligible.len();
    // Non-empty tables first, preserving catalog order within each group.
    eligible.sort_by_key(|t| i32::from(t.estimated_rows == 0));
    let chosen: Vec<TableToSample> = eligible
        .into_iter()
        .take(options.limits.max_tables)
        .collect();

    if eligible_count > chosen.len() {
        is_complete = false;
        push_warning(
            &mut warnings,
            format!(
                "{} tables were not sampled: the scan reads at most {} tables.",
                eligible_count - chosen.len(),
                options.limits.max_tables,
            ),
        );
    }

    let mut consecutive_failures = 0usize;
    let total_chosen = chosen.len();

    for table in &chosen {
        let name = format!("{}.{}", table.schema, table.table);
        let time_left_ms = (options.deadline - Utc::now()).num_milliseconds();
        if time_left_ms <= 0 {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan reached its time limit after {} of {} tables.",
                    result.objects_read, total_chosen
                ),
            );
            break;
        }
        if result.bytes_read >= options.limits.max_bytes_total {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan read its {} bytes after {} of {} tables.",
                    options.limits.max_bytes_total, result.objects_read, total_chosen
                ),
            );
            break;
        }
        if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan stopped after {MAX_CONSECUTIVE_FAILURES} tables in a row could not be read."
                ),
            );
            break;
        }

        let sample_res = async {
            let columns: Vec<ColumnToSample> = session
                .list_columns(table)
                .await?
                .into_iter()
                .filter(|col| {
                    !SKIPPED_SQL_TYPES.contains(&col.data_type.as_str())
                        && !is_sql_column_excluded(table, col, &excluded)
                })
                .take(MAX_COLUMNS_PER_TABLE)
                .collect();
            if columns.is_empty() {
                return Ok::<Option<(Vec<ColumnToSample>, Vec<Vec<Option<String>>>)>, String>(None);
            }
            let rows_wanted = options
                .limits
                .max_rows_per_table
                .min(MAX_CELLS_PER_TABLE / columns.len())
                .max(1);
            let timeout = STATEMENT_TIMEOUT.min(Duration::from_millis(time_left_ms as u64));
            let rows = session
                .sample_rows(table, &columns, rows_wanted, timeout)
                .await?;
            Ok(Some((columns, rows)))
        }
        .await;

        match sample_res {
            Ok(None) => {
                consecutive_failures = 0;
            }
            Ok(Some((columns, rows))) => {
                consecutive_failures = 0;
                result.objects_read += 1;
                result.rows_read += rows.len() as u64;
                if result.read_log.len() < MAX_READ_LOG_ENTRIES {
                    result.read_log.push(name.clone());
                }

                let mut fields = Vec::with_capacity(columns.len());
                for (col_idx, col) in columns.iter().enumerate() {
                    let mut values = Vec::with_capacity(rows.len());
                    for row in &rows {
                        match row.get(col_idx).and_then(Option::as_deref) {
                            Some(text) => {
                                result.bytes_read += utf16_len(text) as u64;
                                values.push(FieldValue::Text(JsString::from(text)));
                            }
                            None => values.push(FieldValue::Null),
                        }
                    }
                    fields.push(CollectedField {
                        path: JsString::from(format!("{name}.{}", col.name)),
                        values,
                    });
                }

                if rows.is_empty() {
                    continue;
                }

                if options.find_names_and_addresses
                    && !saw_model_free_text
                    && fields.iter().any(|f| {
                        !values_for_model(&f.path.to_string(), &f.values, false).is_empty()
                    })
                {
                    saw_model_free_text = true;
                }

                let scan_ctx = FieldsScan {
                    scanner: &options.scanner,
                    location_kind: DataStoreLocationKind::Column,
                    recognitions: None,
                    shadow_detectors: &options.shadow_detectors,
                };
                let classified = classify_collected_fields(&fields, &scan_ctx, &mut fingerprints);
                locations.extend(classified.locations);

                for unplaced in classified.unplaced_fields {
                    if unplaced_fields.len() < MAX_UNPLACED_FIELDS_PER_SCAN {
                        unplaced_fields.push(unplaced);
                    }
                }
                merge_shadow_counts(&mut shadow_counts, &classified.shadow_counts, "");
                for field in classified.plaintext_password_fields {
                    if plaintext_password_fields.len() < MAX_PLAINTEXT_PASSWORD_FIELDS {
                        plaintext_password_fields.push(field);
                    }
                }

                let table_rows = if table.estimated_rows > rows.len() as i64 {
                    table.estimated_rows as f64
                } else {
                    rows.len() as f64
                };
                estimated_records += classified.sensitive_share * table_rows;
            }
            Err(err) => {
                consecutive_failures += 1;
                is_complete = false;
                push_warning(
                    &mut warnings,
                    format!(
                        "Could not sample {name}: {}",
                        sanitize_error_message(&err, &secrets)
                    ),
                );
            }
        }
    }

    session.close().await;

    if saw_model_free_text {
        push_warning(&mut warnings, MODEL_NOT_INSTALLED_WARNING.to_string());
    }

    result.locations = locations;
    result.fingerprints = fingerprints.fingerprints();
    result.plaintext_password_fields = plaintext_password_fields;
    result.warnings = warnings;
    result.is_complete = is_complete;
    result.estimated_records =
        (result.objects_read > 0).then_some(estimated_records.round() as u64);
    result.unplaced_fields = unplaced_fields;
    if !options.shadow_detectors.is_empty() {
        result.shadow_counts = Some(shadow_counts);
    }

    Ok(result)
}

// ============================================================================
// Search Cluster Sampler (`SearchStoreConnection`, `SearchEndpointCheck`,
// `SearchStoreSampler`) — Strictly HTTP GET ONLY
// ============================================================================

const SEARCH_CONNECTION_EXAMPLE: &str = "https://reader:password@search.internal:9200";
const SEARCH_JSON_KEYS: &[&str] = &[
    "url",
    "username",
    "password",
    "apiKey",
    "caCertificate",
    "verifyCertificate",
];

/// Parsed Elasticsearch/OpenSearch connection (`SearchConnection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchConnection {
    /// Cluster base URL with no credentials, query string, fragment, or trailing slash.
    pub base_url: String,
    /// Whether the cluster URL uses HTTPS.
    pub is_https: bool,
    /// Optional `Authorization` header (`Basic ...` or `ApiKey ...`).
    pub authorization: Option<String>,
    /// Whether to skip TLS server certificate verification (`verify_certificate=false`).
    pub danger_accept_invalid_certs: bool,
    /// Optional custom PEM CA certificate.
    pub ca_certificate_pem: Option<String>,
}

fn to_api_key_authorization(api_key: &str) -> Result<String, String> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err("The API key is empty. Paste the key's encoded value.".to_string());
    }
    let encoded = if trimmed.contains(':') {
        base64::engine::general_purpose::STANDARD.encode(trimmed.as_bytes())
    } else {
        trimmed.to_string()
    };
    Ok(format!("ApiKey {encoded}"))
}

fn to_basic_authorization(username: &str, password: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD
            .encode(format!("{username}:{password}").as_bytes())
    )
}

fn read_search_flag(value: &str, name: &str) -> Result<bool, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(format!("Set {name} to true or false.")),
    }
}

fn parse_search_address(value: &str) -> Result<(Url, bool), String> {
    let url = Url::parse(value.trim()).map_err(|_| {
        format!("Enter the cluster's address with a read-only user, such as {SEARCH_CONNECTION_EXAMPLE}.")
    })?;
    let is_https = match url.scheme() {
        "https" => true,
        "http" => false,
        _ => {
            return Err(format!(
                "Start the cluster's address with https:// or http://, such as {SEARCH_CONNECTION_EXAMPLE}."
            ));
        }
    };
    if url.host_str().is_none_or(str::is_empty) {
        return Err(format!(
            "Name the cluster's host, such as {SEARCH_CONNECTION_EXAMPLE}."
        ));
    }
    if url.fragment().is_some() {
        return Err("Remove the # and what follows it from the address.".to_string());
    }
    Ok((url, is_https))
}

fn to_search_base_url(url: &Url) -> String {
    let mut base = url.clone();
    let _ = base.set_username("");
    let _ = base.set_password(None);
    base.set_query(None);
    base.set_fragment(None);
    base.to_string().trim_end_matches('/').to_string()
}

/// Parses an Elasticsearch or OpenSearch URL or JSON connection string (`readSearchConnection`).
pub fn read_search_connection(connection_string: &str) -> Result<SearchConnection, String> {
    let trimmed = connection_string.trim();
    if trimmed.is_empty() {
        return Err(format!(
            "Enter the cluster's address with a read-only user, such as {SEARCH_CONNECTION_EXAMPLE}."
        ));
    }

    if trimmed.starts_with('{') {
        let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
            "The connection is not valid JSON. Write it as {\"url\": \"https://search.internal:9200\", \"username\": \"reader\", \"password\": \"...\"}."
                .to_string()
        })?;
        let obj = parsed.as_object().ok_or_else(|| {
            "Write the connection as one JSON object, such as {\"url\": \"https://search.internal:9200\", \"username\": \"reader\", \"password\": \"...\"}."
                .to_string()
        })?;
        for key in obj.keys() {
            if !SEARCH_JSON_KEYS.contains(&key.as_str()) {
                return Err(format!(
                    "OneUptime reads only url, username, password, apiKey, caCertificate and verifyCertificate. Remove {}.",
                    utf16_prefix(key, 64)
                ));
            }
        }
        let read_str = |k: &str| -> Result<Option<String>, String> {
            match obj.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.clone())),
                Some(_) => Err(format!("Write {k} as text, in quotes.")),
            }
        };
        let address = read_str("url")?.filter(|s| !s.is_empty()).ok_or_else(|| {
            "Give the cluster's address as \"url\", such as \"https://search.internal:9200\"."
                .to_string()
        })?;
        let (url, is_https) = parse_search_address(&address)?;
        if !url.username().is_empty() || url.password().is_some() || url.query().is_some() {
            return Err(
                "Give the user, password and API key as \"username\", \"password\" and \"apiKey\", not in the url."
                    .to_string(),
            );
        }
        let username = read_str("username")?.unwrap_or_default();
        let password = read_str("password")?.unwrap_or_default();
        let api_key = read_str("apiKey")?;
        let ca_certificate = read_str("caCertificate")?;
        let verify_raw = obj.get("verifyCertificate");
        let verify_certificate = match verify_raw {
            None | Some(Value::Null) => true,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                return Err("Set verifyCertificate to true or false, without quotes.".to_string());
            }
        };
        if api_key.is_some() && (!username.is_empty() || !password.is_empty()) {
            return Err("Give a user and password, or an API key, not both.".to_string());
        }
        if let Some(ref pem) = ca_certificate {
            let has_begin = pem.contains("-----BEGIN CERTIFICATE-----");
            let has_end = pem.contains("-----END CERTIFICATE-----");
            if !(has_begin && has_end) {
                return Err(
                    "Paste the CA's certificate as PEM, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----."
                        .to_string(),
                );
            }
        }
        if !is_https && (ca_certificate.is_some() || verify_raw == Some(&Value::Bool(false))) {
            return Err(
                "A certificate is checked only over https://. Start the url with https://, or leave caCertificate and verifyCertificate out."
                    .to_string(),
            );
        }
        let authorization = match api_key {
            Some(key) => Some(to_api_key_authorization(&key)?),
            None if !username.is_empty() || !password.is_empty() => {
                Some(to_basic_authorization(&username, &password))
            }
            None => None,
        };
        return Ok(SearchConnection {
            base_url: to_search_base_url(&url),
            is_https,
            authorization,
            danger_accept_invalid_certs: is_https && !verify_certificate,
            ca_certificate_pem: if is_https && verify_certificate {
                ca_certificate
            } else {
                None
            },
        });
    }

    let (url, is_https) = parse_search_address(trimmed)?;
    let mut api_key: Option<String> = None;
    let mut verify_certificate = true;
    for (name, val) in url.query_pairs() {
        if name == "api_key" {
            api_key = Some(val.into_owned());
        } else if name == "verify_certificate" {
            verify_certificate = read_search_flag(&val, "verify_certificate")?;
        } else {
            return Err(format!(
                "OneUptime reads only api_key and verify_certificate after the address. Remove {}.",
                utf16_prefix(&name, 64)
            ));
        }
    }
    let username = percent_decode(url.username()).unwrap_or_else(|| url.username().to_string());
    let password = url
        .password()
        .map(|p| percent_decode(p).unwrap_or_else(|| p.to_string()))
        .unwrap_or_default();
    if api_key.is_some() && (!username.is_empty() || !password.is_empty()) {
        return Err("Give a user and password, or an API key, not both.".to_string());
    }
    let authorization = match api_key {
        Some(key) => Some(to_api_key_authorization(&key)?),
        None if !username.is_empty() || !password.is_empty() => {
            Some(to_basic_authorization(&username, &password))
        }
        None => None,
    };
    Ok(SearchConnection {
        base_url: to_search_base_url(&url),
        is_https,
        authorization,
        danger_accept_invalid_certs: is_https && !verify_certificate,
        ca_certificate_pem: None,
    })
}

/// Converts a concrete index name into a normalized index pattern (`toIndexPattern`), collapsing
/// dates, numbers, and star runs so daily indices report under one stable pattern name.
pub fn to_index_pattern(index: &str) -> String {
    let mut pattern = to_path_pattern(index).replace('/', "_");
    loop {
        let next = collapse_star_runs(&pattern);
        if next == pattern {
            return pattern;
        }
        pattern = next;
    }
}

fn collapse_star_runs(input: &str) -> String {
    // Collapses:
    //   \d[.\-_]*\*  -> *
    //   \*[.\-_]*\d  -> *
    //   \*[.\-_]*\*  -> *
    let chars: Vec<char> = input.chars().collect();
    let is_sep = |c: char| matches!(c, '.' | '-' | '_');
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() {
            let mut j = i + 1;
            while j < chars.len() && is_sep(chars[j]) {
                j += 1;
            }
            if chars.get(j) == Some(&'*') {
                out.push('*');
                i = j + 1;
                continue;
            }
        }
        if c == '*' {
            let mut j = i + 1;
            while j < chars.len() && is_sep(chars[j]) {
                j += 1;
            }
            if let Some(&after) = chars.get(j) {
                if after == '*' || after.is_ascii_digit() {
                    out.push('*');
                    i = j + 1;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Non-backtracking case-insensitive glob matcher (`matchesGlob` in `SearchStoreSampler.ts`).
pub fn matches_glob(name: &str, glob: &str) -> bool {
    let text = name.to_lowercase();
    let lower_glob = glob.to_lowercase();
    let parts: Vec<&str> = lower_glob.split('*').collect();
    if parts.len() == 1 {
        return text == parts[0];
    }
    let first = parts[0];
    let last = parts[parts.len() - 1];
    if !text.starts_with(first) || !text.ends_with(last) || text.len() < first.len() + last.len() {
        return false;
    }
    let mut at = first.len();
    let end = text.len() - last.len();
    for part in &parts[1..parts.len() - 1] {
        let Some(rel) = text[at..].find(part) else {
            return false;
        };
        let found = at + rel;
        if found + part.len() > end {
            return false;
        }
        at = found + part.len();
    }
    true
}

#[derive(Debug, Clone)]
struct ListedIndex {
    name: String,
    is_open: bool,
    documents: u64,
    created_at: u64,
}

#[derive(Debug, Clone)]
struct ListedDataStream {
    name: String,
    indices: Vec<String>,
    timestamp_field: String,
}

#[derive(Debug, Clone)]
struct IndexGroup {
    name: String,
    target: String,
    mapping_index: String,
    documents: u64,
    timestamp_field: Option<String>,
}

fn is_backing_index(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(".ds-") else {
        return false;
    };
    // Ends with 6 digits preceded by '-' (and optional yyyy.MM.dd-).
    rest.len() > 7
        && rest.as_bytes()[rest.len() - 7] == b'-'
        && rest.as_bytes()[rest.len() - 6..]
            .iter()
            .all(u8::is_ascii_digit)
}

fn read_listed_indices(body: Option<&Value>) -> Vec<ListedIndex> {
    let Some(list) = body.and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|row| {
            let obj = row.as_object()?;
            let name = obj
                .get("index")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?
                .to_string();
            let is_open = obj.get("status").and_then(Value::as_str) != Some("close");
            let parse_u64 = |k: &str| -> u64 {
                match obj.get(k) {
                    Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
                    Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
                    _ => 0,
                }
            };
            Some(ListedIndex {
                name,
                is_open,
                documents: parse_u64("docs.count"),
                created_at: parse_u64("creation.date"),
            })
        })
        .collect()
}

fn read_data_streams(body: Option<&Value>) -> Vec<ListedDataStream> {
    let Some(list) = body
        .and_then(Value::as_object)
        .and_then(|o| o.get("data_streams"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|stream| {
            let obj = stream.as_object()?;
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?
                .to_string();
            let indices = obj
                .get("indices")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|i| {
                            i.as_object()
                                .and_then(|o| o.get("index_name"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let timestamp_field = obj
                .get("timestamp_field")
                .and_then(Value::as_object)
                .and_then(|o| o.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("@timestamp")
                .to_string();
            Some(ListedDataStream {
                name,
                indices,
                timestamp_field,
            })
        })
        .collect()
}

fn group_indices(indices: &[ListedIndex], data_streams: &[ListedDataStream]) -> Vec<IndexGroup> {
    let by_name: HashMap<&str, &ListedIndex> =
        indices.iter().map(|i| (i.name.as_str(), i)).collect();
    let mut in_stream: HashSet<String> = HashSet::new();
    let mut groups: Vec<IndexGroup> = Vec::new();

    for stream in data_streams {
        if stream.name.starts_with('.') {
            for idx in &stream.indices {
                in_stream.insert(idx.clone());
            }
            continue;
        }
        let mut backing: Vec<&ListedIndex> = stream
            .indices
            .iter()
            .filter_map(|name| {
                in_stream.insert(name.clone());
                by_name.get(name.as_str()).copied().filter(|i| i.is_open)
            })
            .collect();
        if backing.is_empty() {
            continue;
        }
        backing.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.name.cmp(&a.name))
        });
        let newest = backing[0];
        groups.push(IndexGroup {
            name: stream.name.clone(),
            target: stream.name.clone(),
            mapping_index: newest.name.clone(),
            documents: backing.iter().map(|i| i.documents).sum(),
            timestamp_field: Some(stream.timestamp_field.clone()),
        });
    }

    let mut patterns: HashMap<String, Vec<&ListedIndex>> = HashMap::new();
    for index in indices {
        if in_stream.contains(&index.name)
            || !index.is_open
            || index.name.starts_with('.')
            || is_backing_index(&index.name)
        {
            continue;
        }
        let pattern = to_index_pattern(&index.name);
        patterns.entry(pattern).or_default().push(index);
    }

    for (pattern, mut members) in patterns {
        members.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.name.cmp(&a.name))
        });
        let chosen = members
            .iter()
            .copied()
            .find(|i| i.documents > 0)
            .unwrap_or(members[0]);
        groups.push(IndexGroup {
            name: pattern,
            target: chosen.name.clone(),
            mapping_index: chosen.name.clone(),
            documents: members.iter().map(|i| i.documents).sum(),
            timestamp_field: None,
        });
    }

    groups.sort_by(|a, b| a.name.cmp(&b.name));
    groups
}

fn is_search_group_excluded(group: &IndexGroup, lines: &[String]) -> bool {
    let names = [
        group.name.as_str(),
        group.target.as_str(),
        group.mapping_index.as_str(),
    ];
    lines
        .iter()
        .any(|glob| names.iter().any(|name| matches_glob(name, glob)))
}

fn is_search_field_excluded(group: &IndexGroup, field_path: &str, lines: &[String]) -> bool {
    let field = field_path.replace("[]", "").to_lowercase();
    let names = [
        group.name.to_lowercase(),
        group.target.to_lowercase(),
        group.mapping_index.to_lowercase(),
    ];
    lines.iter().any(|line| {
        let lower = line.to_lowercase();
        names.iter().any(|idx| {
            lower == format!("{idx}.{field}")
                || lower == format!("{idx}{LOCATION_SEPARATOR}{field}")
        })
    })
}

fn read_mapping_fields(body: Option<&Value>) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    let Some(root) = body.and_then(Value::as_object) else {
        return fields;
    };
    fn walk(props: &Value, prefix: &str, depth: usize, out: &mut Vec<(String, String)>) {
        if depth > 12 {
            return;
        }
        let Some(map) = props.as_object() else {
            return;
        };
        for (name, def) in map {
            let Some(def_obj) = def.as_object() else {
                continue;
            };
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}.{name}")
            };
            if let Some(sub) = def_obj.get("properties") {
                walk(sub, &path, depth + 1, out);
                continue;
            }
            let field_type = def_obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("object")
                .to_string();
            out.push((path, field_type));
        }
    }
    if let Some((_, index_val)) = root.iter().next() {
        if let Some(mut mappings) = index_val.get("mappings").and_then(Value::as_object) {
            if !mappings.contains_key("properties") && mappings.len() == 1 {
                if let Some(inner) = mappings.values().next().and_then(Value::as_object) {
                    mappings = inner;
                }
            }
            if let Some(props) = mappings.get("properties") {
                walk(props, "", 0, &mut fields);
            }
        }
    }
    fields
}

fn encode_search_target(target: &str) -> String {
    target
        .split(',')
        .map(|part| utf8_percent_encode(part, NON_ALPHANUMERIC).to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn build_search_path(
    target: &str,
    from: usize,
    size: usize,
    sort_field: Option<&str>,
    excluded_fields: &[String],
) -> String {
    let sort = sort_field
        .map(|f| format!("{f}:desc"))
        .unwrap_or_else(|| "_doc".to_string());
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("size", &size.to_string());
    query.append_pair("from", &from.to_string());
    query.append_pair("sort", &sort);
    query.append_pair("timeout", &format!("{SEARCH_TIMEOUT_IN_SECONDS}s"));
    query.append_pair("track_total_hits", "false");
    query.append_pair("ignore_unavailable", "true");
    query.append_pair("allow_no_indices", "true");
    let base = format!(
        "/{}/_search?{}",
        encode_search_target(target),
        query.finish()
    );
    if !excluded_fields.is_empty() {
        let joined = excluded_fields.join(",");
        let with_excludes = format!(
            "{base}&_source_excludes={}",
            utf8_percent_encode(&joined, NON_ALPHANUMERIC)
        );
        if with_excludes.len() <= MAX_SEARCH_URL_LENGTH {
            return with_excludes;
        }
    }
    base
}

fn serde_to_classifier_json(value: &Value) -> JsonValue {
    match value {
        Value::Null => JsonValue::Null,
        Value::Bool(b) => JsonValue::Bool(*b),
        Value::Number(n) => JsonValue::Number(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => JsonValue::String(JsString::from(s.as_str())),
        Value::Array(items) => {
            JsonValue::Array(items.iter().map(serde_to_classifier_json).collect())
        }
        Value::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(k, v)| (JsString::from(k.as_str()), serde_to_classifier_json(v)))
                .collect(),
        ),
    }
}

fn read_hit_sources(body: Option<&Value>) -> Vec<JsonValue> {
    let Some(hits) = body
        .and_then(|v| v.get("hits"))
        .and_then(|v| v.get("hits"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    hits.iter()
        .filter_map(|hit| {
            let obj = hit.as_object()?;
            let src = obj.get("_source").filter(|v| v.is_object());
            Some(
                src.map(serde_to_classifier_json)
                    .unwrap_or(JsonValue::Object(Vec::new())),
            )
        })
        .collect()
}

fn read_search_engine(root_body: Option<&Value>, kind: &str) -> &'static str {
    let version = root_body.and_then(|v| v.get("version"));
    if let Some(dist) = version
        .and_then(|v| v.get("distribution"))
        .and_then(Value::as_str)
    {
        return if dist.eq_ignore_ascii_case("opensearch") {
            "opensearch"
        } else {
            "elasticsearch"
        };
    }
    if version.is_some() {
        return "elasticsearch";
    }
    if kind == "OpenSearch" {
        "opensearch"
    } else {
        "elasticsearch"
    }
}

fn plaintext_url_of(base_url: &str) -> Option<String> {
    let mut url = Url::parse(base_url).ok()?;
    let port = url.port().unwrap_or(443);
    url.set_scheme("http").ok()?;
    let _ = url.set_port(Some(port));
    Some(url.to_string().trim_end_matches('/').to_string())
}

fn format_search_http_error(status: u16, body_text: &str) -> String {
    let reason = serde_json::from_str::<Value>(body_text)
        .ok()
        .and_then(|v| match v.get("error") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Object(o)) => {
                let parts: Vec<&str> = ["type", "reason"]
                    .iter()
                    .filter_map(|k| o.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()))
                    .collect();
                (!parts.is_empty()).then(|| parts.join(": "))
            }
            _ => None,
        });
    match reason {
        Some(r) => format!("HTTP {status}: {r}"),
        None if !body_text.is_empty() => format!("HTTP {status}: {body_text}"),
        None => format!("HTTP {status}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchAccessControl {
    CredentialsRequired,
    AnonymousAllowed,
    None,
    Unknown,
}

fn read_access_control(status: Option<u16>, body_text: &str) -> SearchAccessControl {
    let Some(code) = status else {
        return SearchAccessControl::Unknown;
    };
    if code == 401 || code == 403 {
        return SearchAccessControl::CredentialsRequired;
    }
    if (200..300).contains(&code) {
        return SearchAccessControl::AnonymousAllowed;
    }
    if matches!(code, 400 | 404 | 405) {
        return SearchAccessControl::None;
    }
    let lower = body_text.to_ascii_lowercase();
    if code == 500
        && (lower.contains("security must be explicitly enabled")
            || lower.contains("security is not enabled")
            || lower.contains("no handler found"))
    {
        return SearchAccessControl::None;
    }
    SearchAccessControl::Unknown
}

fn read_total_hits(body: Option<&Value>) -> Option<u64> {
    let total = body?.get("hits")?.get("total")?;
    if let Some(n) = total.as_u64() {
        return Some(n);
    }
    total.get("value").and_then(Value::as_u64)
}

enum SearchGetError {
    Timeout(String),
    TooLarge,
    Transport(String),
}

async fn search_get(
    http: &Client,
    url: &str,
    authorization: Option<&str>,
    timeout: Duration,
) -> Result<(u16, String), SearchGetError> {
    let mut req = http
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(timeout);
    if let Some(auth) = authorization {
        req = req.header(reqwest::header::AUTHORIZATION, auth);
    }
    let resp = req.send().await.map_err(|err| {
        if err.is_timeout() {
            SearchGetError::Timeout(err.to_string())
        } else {
            SearchGetError::Transport(err.to_string())
        }
    })?;
    let status = resp.status().as_u16();
    if resp
        .content_length()
        .is_some_and(|len| len as usize > MAX_SEARCH_RESPONSE_BYTES)
    {
        return Err(SearchGetError::TooLarge);
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|err| SearchGetError::Transport(err.to_string()))?;
    if bytes.len() > MAX_SEARCH_RESPONSE_BYTES {
        return Err(SearchGetError::TooLarge);
    }
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

async fn check_search_endpoint_from_probe(
    http: &Client,
    connection: &SearchConnection,
    engine: &str,
    documents_readable_with_credentials: Option<u64>,
) -> DataStorePostureFacts {
    let mut unknowable: Vec<String> = Vec::new();
    let mut facts = DataStorePostureFacts {
        read_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        read_from: "Network".to_string(),
        ..DataStorePostureFacts::default()
    };

    let who_am_i = if engine == "opensearch" {
        "/_plugins/_security/authinfo"
    } else {
        "/_security/_authenticate"
    };
    let auth_ans = search_get(
        http,
        &format!("{}{who_am_i}", connection.base_url),
        None,
        CONNECT_TIMEOUT,
    )
    .await;
    let access = match auth_ans {
        Ok((status, body)) => read_access_control(Some(status), &body),
        Err(_) => SearchAccessControl::Unknown,
    };

    match access {
        SearchAccessControl::CredentialsRequired => {
            facts.anonymous_read = Some(Some(false));
            facts.anonymous_write = Some(Some(false));
        }
        SearchAccessControl::Unknown => {
            facts.anonymous_read = Some(None);
            facts.anonymous_write = Some(None);
        }
        SearchAccessControl::None | SearchAccessControl::AnonymousAllowed => {
            let search_url = format!("{}/_search?size=0&track_total_hits=1", connection.base_url);
            let (status, body_text) =
                match search_get(http, &search_url, None, CONNECT_TIMEOUT).await {
                    Ok((s, b)) => (Some(s), b),
                    Err(_) => (None, String::new()),
                };
            let is_served = status.is_some_and(|s| (200..300).contains(&s));
            let is_refused = matches!(status, Some(401 | 403));
            if access == SearchAccessControl::None {
                facts.anonymous_read = Some(if is_served {
                    Some(true)
                } else if is_refused {
                    Some(false)
                } else {
                    None
                });
                facts.anonymous_write = Some(if is_served { Some(true) } else { None });
            } else {
                let parsed = serde_json::from_str::<Value>(&body_text).ok();
                let total = if is_served {
                    read_total_hits(parsed.as_ref())
                } else {
                    None
                };
                facts.anonymous_read = Some(if is_refused {
                    Some(false)
                } else if total.is_some_and(|t| t > 0) {
                    Some(true)
                } else if total == Some(0) && documents_readable_with_credentials.unwrap_or(0) > 0 {
                    Some(false)
                } else {
                    None
                });
                facts.anonymous_write = Some(None);
                unknowable.push("anonymousWrite".to_string());
            }
        }
    }

    let anon_read = facts.anonymous_read.flatten();
    let anon_write = facts.anonymous_write.flatten();
    facts.public_read = Some(if anon_read == Some(false) {
        Some(false)
    } else {
        None
    });
    facts.public_write = Some(if anon_write == Some(false) {
        Some(false)
    } else {
        None
    });
    if facts.public_read == Some(None) && anon_read.is_some() {
        unknowable.push("publicRead".to_string());
    }
    if facts.public_write == Some(None) && anon_write.is_some() {
        unknowable.push("publicWrite".to_string());
    }

    facts.public_network_access = Some(None);
    unknowable.push("publicNetworkAccess".to_string());
    facts.open_to_all_addresses = Some(None);
    unknowable.push("openToAllAddresses".to_string());

    if !connection.is_https {
        facts.encryption_in_transit_enforced = Some(Some(false));
    } else {
        let served = match plaintext_url_of(&connection.base_url) {
            Some(plain_base) => {
                match search_get(http, &format!("{plain_base}/"), None, CONNECT_TIMEOUT).await {
                    Ok((code, _)) => Some((200..300).contains(&code) || code == 401 || code == 403),
                    Err(SearchGetError::Timeout(_)) => None,
                    Err(_) => Some(false),
                }
            }
            None => None,
        };
        facts.encryption_in_transit_enforced = Some(served.map(|s| !s));
        facts.minimum_tls_version = Some(None);
        unknowable.push("minimumTlsVersion".to_string());
    }

    facts.unknowable_facts = unknowable;
    facts
}

async fn sample_search_store(
    kind: &str,
    connection_string: &str,
    options: &CompiledScanOptions,
    trusted_cas: &TrustedCas,
) -> Result<ContentScanResult, String> {
    let secrets = search_connection_secrets(connection_string);
    let clean = |err: &str| sanitize_error_message(err, &secrets);
    let mut result = ContentScanResult {
        is_complete: true,
        ..ContentScanResult::default()
    };
    let mut warnings: Vec<String> = Vec::new();
    let mut fingerprints = FingerprintAccumulator::new(&options.fingerprint_key);
    let mut locations: Vec<LocationFindings> = Vec::new();
    let mut plaintext_password_fields: Vec<String> = Vec::new();
    let mut unplaced_fields: Vec<UnplacedField> = Vec::new();
    let mut shadow_counts: ShadowCounts = BTreeMap::new();
    let mut is_complete = true;
    let mut estimated_records: f64 = 0.0;
    let mut saw_model_free_text = false;

    if Utc::now() >= options.deadline {
        result.warnings =
            vec!["The scan reached its time limit before it could connect.".to_string()];
        result.is_complete = false;
        return Ok(result);
    }

    let connection = read_search_connection(connection_string)
        .map_err(|err| format!("Could not read the connection: {}", clean(&err)))?;

    let mut builder = trusted_cas.trusted_by(Client::builder());
    if connection.danger_accept_invalid_certs {
        builder = builder.danger_accept_invalid_certs(true);
    }
    if let Some(ref pem) = connection.ca_certificate_pem {
        let cert = Certificate::from_pem(pem.as_bytes())
            .map_err(|e| format!("Could not read the connection: {}", clean(&e.to_string())))?;
        builder = builder.add_root_certificate(cert);
    }
    let http = builder.timeout(STATEMENT_TIMEOUT).build().map_err(|e| {
        format!(
            "Could not connect to the cluster: {}",
            clean(&e.to_string())
        )
    })?;

    let bounded_timeout = |preferred: Duration| -> Duration {
        let left_ms = (options.deadline - Utc::now())
            .num_milliseconds()
            .max(1_000) as u64;
        preferred
            .min(Duration::from_millis(left_ms))
            .max(Duration::from_secs(1))
    };

    // 1. Connect to cluster root (`GET /`) with credentials.
    let root_body = match search_get(
        &http,
        &format!("{}/", connection.base_url),
        connection.authorization.as_deref(),
        bounded_timeout(CONNECT_TIMEOUT),
    )
    .await
    {
        Ok((401, body)) => {
            return Err(format!(
                "Could not connect to the cluster: the cluster refused the user or API key in the connection string ({})",
                clean(&format_search_http_error(401, &body))
            ));
        }
        Ok((code, body)) if code >= 500 => {
            return Err(format!(
                "Could not connect to the cluster: {}",
                clean(&format_search_http_error(code, &body))
            ));
        }
        Ok((_, body)) => serde_json::from_str::<Value>(&body).ok(),
        Err(SearchGetError::Timeout(e)) | Err(SearchGetError::Transport(e)) => {
            return Err(format!("Could not connect to the cluster: {}", clean(&e)));
        }
        Err(SearchGetError::TooLarge) => {
            return Err("Could not connect to the cluster: response too large".to_string());
        }
    };

    let engine = read_search_engine(root_body.as_ref(), kind);

    // 2. List indices & data streams.
    let groups = match search_get(
        &http,
        &format!(
            "{}/_cat/indices?format=json&h=index,status,docs.count,creation.date&expand_wildcards=all&s=index",
            connection.base_url
        ),
        connection.authorization.as_deref(),
        bounded_timeout(STATEMENT_TIMEOUT),
    )
    .await
    {
        Ok((code, body)) if (200..300).contains(&code) => {
            let parsed = serde_json::from_str::<Value>(&body).ok();
            let mut indices = read_listed_indices(parsed.as_ref());
            indices.truncate(MAX_LISTED_TABLES);
            let data_streams = match search_get(
                &http,
                &format!("{}/_data_stream", connection.base_url),
                connection.authorization.as_deref(),
                bounded_timeout(STATEMENT_TIMEOUT),
            )
            .await
            {
                Ok((s_code, s_body)) if (200..300).contains(&s_code) => {
                    let s_parsed = serde_json::from_str::<Value>(&s_body).ok();
                    read_data_streams(s_parsed.as_ref())
                }
                _ => Vec::new(),
            };
            group_indices(&indices, &data_streams)
        }
        Ok((code, body)) => {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "Could not list the indices: {}",
                    clean(&format_search_http_error(code, &body))
                ),
            );
            Vec::new()
        }
        Err(SearchGetError::Timeout(e)) | Err(SearchGetError::Transport(e)) => {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!("Could not list the indices: {}", clean(&e)),
            );
            Vec::new()
        }
        Err(SearchGetError::TooLarge) => {
            is_complete = false;
            push_warning(
                &mut warnings,
                "Could not list the indices: response too large".to_string(),
            );
            Vec::new()
        }
    };

    let readable_docs: u64 = groups.iter().map(|g| g.documents).sum();

    // 3. Unauthenticated exposure check (`SearchEndpointCheck`).
    result.posture = Some(
        check_search_endpoint_from_probe(
            &http,
            &connection,
            engine,
            is_complete.then_some(readable_docs),
        )
        .await,
    );

    if groups.is_empty() {
        result.warnings = warnings;
        result.is_complete = is_complete;
        return Ok(result);
    }

    // 4. Filter exclusions and pick up to `max_tables` index groups (non-empty first).
    let exclusion_lines: Vec<String> = options
        .exclusions
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let mut eligible: Vec<IndexGroup> = groups
        .into_iter()
        .filter(|g| !is_search_group_excluded(g, &exclusion_lines))
        .collect();
    let eligible_count = eligible.len();
    eligible.sort_by_key(|g| i32::from(g.documents == 0));
    let chosen: Vec<IndexGroup> = eligible
        .into_iter()
        .take(options.limits.max_tables)
        .collect();

    if eligible_count > chosen.len() {
        is_complete = false;
        push_warning(
            &mut warnings,
            format!(
                "{} indices were not sampled: the scan reads at most {} indices.",
                eligible_count - chosen.len(),
                options.limits.max_tables,
            ),
        );
    }

    let mut consecutive_failures = 0usize;
    let total_chosen = chosen.len();

    for group in &chosen {
        if Utc::now() >= options.deadline {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan reached its time limit after {} of {} indices.",
                    result.objects_read, total_chosen
                ),
            );
            break;
        }
        if result.bytes_read >= options.limits.max_bytes_total {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan read its {} bytes after {} of {} indices.",
                    options.limits.max_bytes_total, result.objects_read, total_chosen
                ),
            );
            break;
        }
        if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan stopped after {MAX_CONSECUTIVE_FAILURES} indices in a row could not be read."
                ),
            );
            break;
        }
        if group.documents == 0 {
            consecutive_failures = 0;
            continue;
        }

        // Read mapping (optional; a user without mapping permission still samples documents).
        let mapped: Vec<(String, String)> = match search_get(
            &http,
            &format!(
                "{}/{}/_mapping",
                connection.base_url,
                encode_search_target(&group.mapping_index)
            ),
            connection.authorization.as_deref(),
            bounded_timeout(STATEMENT_TIMEOUT),
        )
        .await
        {
            Ok((code, body)) if (200..300).contains(&code) => {
                let parsed = serde_json::from_str::<Value>(&body).ok();
                read_mapping_fields(parsed.as_ref())
            }
            Err(SearchGetError::Timeout(e)) => {
                consecutive_failures += 1;
                is_complete = false;
                push_warning(
                    &mut warnings,
                    format!("Could not sample {}: {}", group.name, clean(&e)),
                );
                continue;
            }
            _ => Vec::new(),
        };

        let readable_field_count = mapped
            .iter()
            .filter(|(_, ty)| !SKIPPED_SEARCH_TYPES.contains(&ty.as_str()))
            .count();
        let sort_field: Option<String> = group.timestamp_field.clone().or_else(|| {
            mapped
                .iter()
                .any(|(path, ty)| {
                    path == "@timestamp" && matches!(ty.as_str(), "date" | "date_nanos")
                })
                .then(|| "@timestamp".to_string())
        });
        let excluded_fields: Vec<String> = mapped
            .iter()
            .filter(|(_, ty)| EXCLUDED_FROM_SOURCE_TYPES.contains(&ty.as_str()))
            .map(|(path, _)| path.clone())
            .collect();
        let width = readable_field_count.clamp(1, MAX_FIELDS_PER_INDEX).max(1);
        let wanted = options
            .limits
            .max_rows_per_table
            .min(MAX_DOCUMENTS_PER_INDEX)
            .min(MAX_CELLS_PER_TABLE / width)
            .max(1);

        let mut sources: Vec<JsonValue> = Vec::new();
        let mut page_size = SEARCH_PAGE_SIZE.min(wanted).max(1);
        let mut read_error: Option<String> = None;

        while sources.len() < wanted {
            if Utc::now() >= options.deadline || result.bytes_read >= options.limits.max_bytes_total
            {
                is_complete = false;
                break;
            }
            let size = page_size.min(wanted - sources.len());
            let path = build_search_path(
                &group.target,
                sources.len(),
                size,
                sort_field.as_deref(),
                &excluded_fields,
            );
            let page = search_get(
                &http,
                &format!("{}{path}", connection.base_url),
                connection.authorization.as_deref(),
                bounded_timeout(STATEMENT_TIMEOUT),
            )
            .await;

            match page {
                Err(SearchGetError::TooLarge) if page_size > 1 => {
                    page_size = (page_size / 2).max(1);
                    continue;
                }
                Err(SearchGetError::TooLarge) => {
                    read_error = Some("response too large".to_string());
                    break;
                }
                Err(SearchGetError::Timeout(e)) | Err(SearchGetError::Transport(e)) => {
                    read_error = Some(e);
                    break;
                }
                Ok((400, _)) if sort_field.is_some() && sources.is_empty() => {
                    // Fallback to unsorted `_doc` order when `@timestamp` sort is rejected.
                    let fallback_path = build_search_path(
                        &group.target,
                        0,
                        SEARCH_PAGE_SIZE.min(wanted),
                        None,
                        &excluded_fields,
                    );
                    match search_get(
                        &http,
                        &format!("{}{fallback_path}", connection.base_url),
                        connection.authorization.as_deref(),
                        bounded_timeout(STATEMENT_TIMEOUT),
                    )
                    .await
                    {
                        Ok((code, body)) if (200..300).contains(&code) => {
                            result.bytes_read += body.len() as u64;
                            let parsed = serde_json::from_str::<Value>(&body).ok();
                            sources = read_hit_sources(parsed.as_ref());
                        }
                        Ok((code, body)) => {
                            read_error = Some(format_search_http_error(code, &body));
                        }
                        Err(SearchGetError::Timeout(e)) | Err(SearchGetError::Transport(e)) => {
                            read_error = Some(e);
                        }
                        Err(SearchGetError::TooLarge) => {
                            read_error = Some("response too large".to_string());
                        }
                    }
                    break;
                }
                Ok((code, body)) if !(200..300).contains(&code) => {
                    read_error = Some(format_search_http_error(code, &body));
                    break;
                }
                Ok((_, body)) => {
                    result.bytes_read += body.len() as u64;
                    let parsed = serde_json::from_str::<Value>(&body).ok();
                    let hits = read_hit_sources(parsed.as_ref());
                    let hit_count = hits.len();
                    sources.extend(hits);
                    if hit_count < size {
                        break;
                    }
                }
            }
        }

        if let Some(err) = read_error {
            consecutive_failures += 1;
            is_complete = false;
            push_warning(
                &mut warnings,
                format!("Could not sample {}: {}", group.name, clean(&err)),
            );
            continue;
        }

        sources.truncate(wanted);
        consecutive_failures = 0;
        result.objects_read += 1;
        result.rows_read += sources.len() as u64;
        if result.read_log.len() < MAX_READ_LOG_ENTRIES {
            result.read_log.push(if group.target == group.name {
                group.name.clone()
            } else {
                format!("{} ({})", group.name, group.target)
            });
        }

        let mut collector = FieldCollector::new(FieldCollectorLimits {
            max_fields: MAX_FIELDS_PER_INDEX,
            max_values_per_field: MAX_FIELD_VALUES,
            max_depth: 12,
            max_value_length: MAX_VALUE_LENGTH,
        });
        for source in &sources {
            collector.add_record(source, "");
        }
        let fields: Vec<CollectedField> = collector
            .into_fields()
            .into_iter()
            .filter(|f| !is_search_field_excluded(group, &f.path.to_string(), &exclusion_lines))
            .collect();

        if sources.is_empty() || fields.is_empty() {
            continue;
        }

        if options.find_names_and_addresses
            && !saw_model_free_text
            && fields
                .iter()
                .any(|f| !values_for_model(&f.path.to_string(), &f.values, false).is_empty())
        {
            saw_model_free_text = true;
        }

        let scan_ctx = FieldsScan {
            scanner: &options.scanner,
            location_kind: DataStoreLocationKind::Field,
            recognitions: None,
            shadow_detectors: &options.shadow_detectors,
        };
        let classified = classify_collected_fields(&fields, &scan_ctx, &mut fingerprints);
        let prefix = format!("{}{LOCATION_SEPARATOR}", group.name);

        for mut loc in classified.locations {
            loc.location = format!("{prefix}{}", loc.location);
            locations.push(loc);
        }
        for mut unplaced in classified.unplaced_fields {
            let path = format!("{prefix}{}", unplaced.location);
            if unplaced_fields.len() < MAX_UNPLACED_FIELDS_PER_SCAN
                && utf16_len(&path) <= MAX_UNPLACED_LOCATION_LENGTH
            {
                unplaced.location = path;
                unplaced_fields.push(unplaced);
            }
        }
        merge_shadow_counts(&mut shadow_counts, &classified.shadow_counts, &prefix);
        for field in classified.plaintext_password_fields {
            if plaintext_password_fields.len() < MAX_PLAINTEXT_PASSWORD_FIELDS {
                plaintext_password_fields.push(format!("{prefix}{field}"));
            }
        }

        let total_docs = group.documents.max(sources.len() as u64) as f64;
        estimated_records += classified.sensitive_share * total_docs;
    }

    if saw_model_free_text {
        push_warning(&mut warnings, MODEL_NOT_INSTALLED_WARNING.to_string());
    }

    result.locations = locations;
    result.fingerprints = fingerprints.fingerprints();
    result.plaintext_password_fields = plaintext_password_fields;
    result.warnings = warnings;
    result.is_complete = is_complete;
    result.estimated_records =
        (result.objects_read > 0).then_some(estimated_records.round() as u64);
    result.unplaced_fields = unplaced_fields;
    if !options.shadow_detectors.is_empty() {
        result.shadow_counts = Some(shadow_counts);
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::serve;
    use axum::{
        extract::State,
        http::{HeaderMap, Method, StatusCode},
        response::IntoResponse,
        routing::any,
        Json, Router,
    };
    use parking_lot::Mutex;
    use serde_json::json;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const STORE_ID: &str = "66666666-6666-4666-8666-666666666666";

    #[test]
    fn validates_env_var_names_and_normalizes_allowed_values() {
        assert!(is_valid_probe_connection_variable("CUSTOMERS_DB_URL"));
        assert!(is_valid_probe_connection_variable(&"A".repeat(64)));
        assert!(!is_valid_probe_connection_variable(&"A".repeat(65)));
        assert!(!is_valid_probe_connection_variable("customers_db_url"));
        assert!(!is_valid_probe_connection_variable("PROBE_KEY"));
        assert!(!is_valid_probe_connection_variable("REGISTER_PROBE_KEY"));
        assert!(!is_valid_probe_connection_variable("ONEUPTIME_SECRET"));
        assert!(!is_valid_probe_connection_variable("1DB"));
        assert!(!is_valid_probe_connection_variable("DB-URL"));

        let mut normalized: Vec<String> =
            normalize_allowed_values(&["4111 1111 1111 1111".to_string()])
                .into_iter()
                .collect();
        normalized.sort();
        assert_eq!(normalized, vec!["4111 1111 1111 1111", "4111111111111111"]);
    }

    #[test]
    fn scrubs_database_and_search_api_key_secrets_from_errors() {
        let db_conn = "postgresql://reader:Probe0nly-Secret@db.internal:5432/app";
        let db_secrets = connection_secrets(db_conn);
        let msg = sanitize_error_message(
            &format!("Could not connect to the database: connect ECONNREFUSED using {db_conn}"),
            &db_secrets,
        );
        assert!(msg.contains("ECONNREFUSED"));
        assert!(!msg.contains("Probe0nly-Secret"));

        let api_key_url =
            "https://search.internal:9200?api_key=Key1d-Probe0nly:Key-Probe0nly-Value";
        let encoded =
            base64::engine::general_purpose::STANDARD.encode("Key1d-Probe0nly:Key-Probe0nly-Value");
        let search_secrets = search_connection_secrets(api_key_url);
        let search_msg = sanitize_error_message(
            &format!("The cluster refused ApiKey {encoded} from {api_key_url}"),
            &search_secrets,
        );
        assert!(search_msg.contains("The cluster refused"));
        assert!(!search_msg.contains("Probe0nly"));
        assert!(!search_msg.contains(&encoded));
    }

    #[test]
    fn parses_search_connections_and_index_patterns_and_globs() -> TestResult {
        let url_conn = read_search_connection(
            "https://reader:pw%21@search.internal:9200/es/?verify_certificate=false",
        )?;
        assert_eq!(url_conn.base_url, "https://search.internal:9200/es");
        assert!(url_conn.is_https);
        assert!(url_conn.danger_accept_invalid_certs);
        assert!(url_conn
            .authorization
            .as_deref()
            .is_some_and(|a| a.starts_with("Basic ")));

        let json_conn = read_search_connection(
            r#"{"url":"https://search.internal:9200","apiKey":"id1:secret1","verifyCertificate":false}"#,
        )?;
        assert_eq!(json_conn.base_url, "https://search.internal:9200");
        assert!(json_conn
            .authorization
            .as_deref()
            .is_some_and(|a| a.starts_with("ApiKey ")));

        assert_eq!(to_index_pattern("logstash-2026.11.27"), "logstash-*");
        assert_eq!(to_index_pattern("orders"), "orders");
        assert!(matches_glob("audit-2026-11", "audit-*"));
        assert!(matches_glob("customers", "CUSTOMERS"));
        assert!(!matches_glob("orders", "audit-*"));
        Ok(())
    }

    #[tokio::test]
    async fn reports_missing_and_reserved_variables_without_connecting() -> TestResult {
        let cas = TrustedCas::default();

        let missing = scan_store(
            &json!({
                "dataStoreId": STORE_ID,
                "kind": "PostgreSQL",
                "engine": "postgresql",
                "probeConnectionVariable": "MISSING_DB_URL",
            }),
            &|_| None,
            &cas,
        )
        .await
        .ok_or("expected report")?;
        assert!(missing.result.is_none());
        assert_eq!(
            missing.error.as_deref(),
            Some("The probe has no environment variable MISSING_DB_URL.")
        );

        for bad_var in [
            "customers_db_url",
            "PROBE_KEY",
            "REGISTER_PROBE_KEY",
            "ONEUPTIME_SECRET",
            "1DB",
            "DB-URL",
        ] {
            let report = scan_store(
                &json!({
                    "dataStoreId": STORE_ID,
                    "kind": "PostgreSQL",
                    "engine": "postgresql",
                    "probeConnectionVariable": bad_var,
                }),
                &|_| Some("postgres://u:secret@localhost/db".to_string()),
                &cas,
            )
            .await
            .ok_or("expected report")?;
            assert!(report.result.is_none());
            assert!(
                report
                    .error
                    .as_deref()
                    .unwrap_or_default()
                    .contains("The probe does not read the environment variable"),
                "expected refusal for {bad_var}, got {:?}",
                report.error
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn scans_mock_elasticsearch_with_get_only_posture_and_classification() -> TestResult {
        #[derive(Clone, Default)]
        struct MockEs {
            methods: Arc<Mutex<Vec<(String, String)>>>,
        }
        let state = MockEs::default();
        let expected_auth = to_basic_authorization("reader", "EsSecretPassword!");
        let expected_auth_c = expected_auth.clone();

        let app = Router::new()
            .fallback(any(
                move |State(s): State<MockEs>,
                      method: Method,
                      headers: HeaderMap,
                      uri: axum::http::Uri| {
                    let expected_auth = expected_auth_c.clone();
                    async move {
                        assert_eq!(method, Method::GET, "search scanner must ONLY send GET");
                        let path = uri.path().to_string();
                        s.methods.lock().push((method.to_string(), path.clone()));

                        let auth = headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok());

                        // Unauthenticated exposure probe endpoints
                        if path == "/_security/_authenticate" {
                            return if auth == Some(expected_auth.as_str()) {
                                Json(json!({ "username": "reader" })).into_response()
                            } else {
                                (StatusCode::UNAUTHORIZED, Json(json!({ "error": "unauthorized" })))
                                    .into_response()
                            };
                        }

                        if auth != Some(expected_auth.as_str()) {
                            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                        }

                        if path == "/" {
                            return Json(json!({
                                "version": { "number": "8.14.0" }
                            }))
                            .into_response();
                        }
                        if path == "/_cat/indices" {
                            return Json(json!([
                                { "index": "customers-2026.11.27", "status": "open", "docs.count": "10", "creation.date": "1732700000000" },
                                { "index": "audit-2026.11.27", "status": "open", "docs.count": "5", "creation.date": "1732700000000" },
                                { "index": ".kibana", "status": "open", "docs.count": "50", "creation.date": "1732700000000" }
                            ]))
                            .into_response();
                        }
                        if path == "/_data_stream" {
                            return Json(json!({ "data_streams": [] })).into_response();
                        }
                        if path.ends_with("/_mapping") {
                            return Json(json!({
                                "customers-2026.11.27": {
                                    "mappings": {
                                        "properties": {
                                            "customer": {
                                                "properties": {
                                                    "email": { "type": "keyword" },
                                                    "emp_code": { "type": "keyword" }
                                                }
                                            },
                                            "password": { "type": "keyword" }
                                        }
                                    }
                                }
                            }))
                            .into_response();
                        }
                        if path.ends_with("/_search") {
                            return Json(json!({
                                "hits": {
                                    "hits": [
                                        { "_source": { "customer": { "email": "alice@acme.io", "emp_code": "EMP-123456" }, "password": "plain-password-1" } },
                                        { "_source": { "customer": { "email": "bob@acme.io", "emp_code": "EMP-654321" }, "password": "plain-password-2" } }
                                    ]
                                }
                            }))
                            .into_response();
                        }
                        (StatusCode::NOT_FOUND, "not found").into_response()
                    }
                },
            ))
            .with_state(state.clone());

        let addr = serve(app).await?;
        let search_url = format!("http://reader:EsSecretPassword!@{addr}");

        let work = json!({
            "dataStoreId": STORE_ID,
            "kind": "Elasticsearch",
            "engine": "search",
            "probeConnectionVariable": "SEARCH_URL",
            "exclusions": ["audit-*"],
            "customDataTypes": [{
                "dataTypeId": "custom:emp-id",
                "pattern": "EMP-[0-9]{6}",
                "keywords": ["employee"],
                "nameHints": ["emp code"]
            }],
            "fingerprintKey": "project-fp-key",
            "findNamesAndAddresses": false
        });

        let report = scan_store(
            &work,
            &|k| (k == "SEARCH_URL").then(|| search_url.clone()),
            &TrustedCas::default(),
        )
        .await
        .ok_or("expected report")?;

        assert!(
            report.error.is_none(),
            "unexpected error: {:?}",
            report.error
        );
        let res = report.result.as_ref().ok_or("expected result")?;
        assert!(res.is_complete);
        assert_eq!(res.objects_read, 1);
        assert_eq!(res.rows_read, 2);
        // audit-* excluded, .kibana skipped, customers-2026.11.27 grouped as customers-*.
        assert_eq!(res.read_log, vec!["customers-* (customers-2026.11.27)"]);
        // Posture verified from Network with anonymousRead=false & encryptionInTransitEnforced=false (plain HTTP).
        let posture = res.posture.as_ref().ok_or("expected posture")?;
        assert_eq!(posture.read_from, "Network");
        assert_eq!(posture.anonymous_read, Some(Some(false)));
        assert_eq!(posture.encryption_in_transit_enforced, Some(Some(false)));
        // Email + custom employee ID found; plaintext password detected.
        assert!(res.locations.iter().any(|l| {
            l.location == format!("customers-*{LOCATION_SEPARATOR}customer.email")
                && l.location_kind == DataStoreLocationKind::Field
                && l.classifications
                    .iter()
                    .any(|c| c.found.data_type_id == "email-address")
        }));
        assert!(res.locations.iter().any(|l| {
            l.location == format!("customers-*{LOCATION_SEPARATOR}customer.emp_code")
                && l.classifications
                    .iter()
                    .any(|c| c.found.data_type_id == "custom:emp-id")
        }));
        assert_eq!(
            res.plaintext_password_fields,
            vec![format!("customers-*{LOCATION_SEPARATOR}password")]
        );
        // Raw values & credentials must NEVER appear in the serialized report!
        let serialized = serde_json::to_string(&report)?;
        assert!(!serialized.contains("EsSecretPassword"));
        assert!(!serialized.contains("alice@acme.io"));
        assert!(!serialized.contains("EMP-123456"));
        assert!(!serialized.contains("plain-password-1"));
        Ok(())
    }

    #[tokio::test]
    async fn scans_real_postgres_classifies_pii_custom_shadow_and_never_leaks_raw_values(
    ) -> TestResult {
        let Some(pg_url) = std::env::var("OU_TEST_PG_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
        else {
            if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
                return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into());
            }
            return Ok(());
        };

        let schema = format!("ou_probe_ds_{}", Uuid::new_v4().simple());
        let mut admin = PgConnection::connect(&pg_url).await?;
        admin
            .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "CREATE SCHEMA \"{schema}\";
                 CREATE TABLE \"{schema}\".\"customers\" (
                     id integer NOT NULL,
                     email text NOT NULL,
                     badge_code text NOT NULL,
                     password text NOT NULL,
                     notes text NOT NULL
                 );
                 CREATE TABLE \"{schema}\".\"excluded_logs\" (email text);
                 INSERT INTO \"{schema}\".\"customers\" VALUES
                     (1, 'alice@acme.io', 'EMP-100001', 'sunflower-77', 'The customer asked about delivery for their order and was told it would arrive tomorrow morning.'),
                     (2, 'bob@acme.io', 'EMP-100002', 'tulip-88', 'Called back about the damaged parcel and confirmed a replacement shipment was sent via express.'),
                     (3, 'carol@acme.io', 'EMP-100003', 'daisy-99', 'Follow up note from support regarding order history and updated shipping instructions for next week.');
                 INSERT INTO \"{schema}\".\"excluded_logs\" VALUES ('ignored@acme.io');"
            ))))
            .await?;

        let work = json!({
            "dataStoreId": STORE_ID,
            "kind": "PostgreSQL",
            "engine": "postgresql",
            "probeConnectionVariable": "LIVE_PG_DS_URL",
            "limits": {
                "maxRowsPerTable": 100,
                "maxTables": 500,
                "maxBytesTotal": 5_000_000,
                "timeLimitInSeconds": 120
            },
            "exclusions": [format!("{schema}.excluded_logs")],
            "customDataTypes": [{
                "dataTypeId": "custom:badge",
                "pattern": "EMP-[0-9]{6}",
                "keywords": ["badge"],
                "nameHints": ["badge code"]
            }],
            "disabledDataTypeIds": [],
            "allowedValues": [],
            "fingerprintKey": "pg-test-fingerprint-key",
            "findNamesAndAddresses": true,
            "shadowDataTypes": [{
                "key": "draft:badge",
                "definition": {
                    "pattern": "EMP-[0-9]{6}",
                    "nameHints": ["badge code"]
                }
            }]
        });

        let report_opt = scan_store(
            &work,
            &|k| (k == "LIVE_PG_DS_URL").then(|| pg_url.clone()),
            &TrustedCas::default(),
        )
        .await;

        let _ = admin
            .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"
            ))))
            .await;
        let _ = admin.close().await;

        let report = report_opt.ok_or("expected report")?;
        assert!(
            report.error.is_none(),
            "unexpected error: {:?}",
            report.error
        );
        let res = report.result.as_ref().ok_or("expected result")?;
        assert!(res.is_complete);
        assert!(res.objects_read >= 1);
        assert!(res.rows_read >= 3);
        assert!(!res
            .read_log
            .iter()
            .any(|t| t == &format!("{schema}.excluded_logs")));

        let email_loc = format!("{schema}.customers.email");
        assert!(
            res.locations.iter().any(|l| {
                l.location == email_loc
                    && l.location_kind == DataStoreLocationKind::Column
                    && l.classifications
                        .iter()
                        .any(|c| c.found.data_type_id == "email-address")
            }),
            "expected email-address finding at {email_loc} in {:?}",
            res.locations
        );

        let badge_loc = format!("{schema}.customers.badge_code");
        assert!(
            res.locations.iter().any(|l| {
                l.location == badge_loc
                    && l.classifications
                        .iter()
                        .any(|c| c.found.data_type_id == "custom:badge")
            }),
            "expected custom:badge finding at {badge_loc}"
        );

        assert!(res
            .plaintext_password_fields
            .contains(&format!("{schema}.customers.password")));
        assert!(res.fingerprints.contains_key("email-address"));
        assert!(res
            .shadow_counts
            .as_ref()
            .and_then(|m| m.get("draft:badge"))
            .is_some_and(|c| c.matched >= 3));
        assert!(
            res.warnings
                .iter()
                .any(|w| w == MODEL_NOT_INSTALLED_WARNING),
            "expected exact model warning in {:?}",
            res.warnings
        );

        // Raw PII values and the DB connection URL must NEVER leave the probe!
        let serialized = serde_json::to_string(&report)?;
        assert!(!serialized.contains(&pg_url));
        assert!(!serialized.contains("alice@acme.io"));
        assert!(!serialized.contains("EMP-100001"));
        assert!(!serialized.contains("sunflower-77"));
        Ok(())
    }
}
