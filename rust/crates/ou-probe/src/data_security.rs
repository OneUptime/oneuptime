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

mod search_sampler;
mod sql_sampler;

use crate::trusted_ca::TrustedCas;
use crate::unreadable;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_data_classifier::content_fields::{
    classify_collected_fields, DataStoreLocationKind, FieldsScan, LocationFindings,
};
use ou_data_classifier::custom_data_type_detector::{
    compile_custom_data_type, CandidateFinder, CustomDataTypeDefinition, CustomDataTypeValidator,
};
use ou_data_classifier::field_classifier::{ModelRecognitions, MAX_FIELD_VALUES};
use ou_data_classifier::field_collector::{CollectedField, FieldCollector, FieldCollectorLimits};
use ou_data_classifier::field_name_hints::NameHints;
use ou_data_classifier::field_value::FieldValue;
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::js::JsString;
use ou_data_classifier::json::JsonValue;
use ou_data_classifier::ner_model::{
    create_model_scan_context_with, get_model_warnings, get_name_address_recognizer,
    recognize_fields, BudgetScope, FieldForModel, LoadOptions, ModelPlace, ModelScanContext,
    RecognitionMap, ScanPlaces, ScanTurns, CONTENT_STORE_KEY, DEFAULT_MODEL_DIRECTORY,
    MODEL_DIRECTORY_VARIABLE,
};
use ou_data_classifier::password_hashes::{
    keep_unread_password_fields, MAX_PLAINTEXT_PASSWORD_FIELDS,
};
use ou_data_classifier::path_pattern::to_path_pattern;
use ou_data_classifier::shadow_count::{
    compile_shadow_detectors, is_shadow_key, merge_shadow_counts, ShadowCounts, ShadowDetector,
    ShadowDraft, MAX_SHADOW_DETECTORS,
};
use ou_data_classifier::unplaced_fields::{
    UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN, MAX_UNPLACED_LOCATION_LENGTH,
};
use ou_data_classifier::{Scanner, ScannerOptions};
use ou_database_agent::connection_string::{
    mysql_error, mysql_options, postgres_error, postgres_options,
};
use ou_database_agent::js::{js_trim, utf16_len, utf16_prefix};
use ou_database_agent::probe_variable::{
    is_valid_probe_connection_variable, why_a_variable_is_not_read,
};
use ou_database_agent::session::{connect_mysql, one_mysql_statement};
use ou_http_kit::connect_to_one_of;
use ou_sandbox::js::regexp::JsRegExp;
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use reqwest::{Certificate, Client};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::mysql::{MySqlConnection, MySqlRow};
use sqlx::postgres::{PgConnection, PgRow};
use sqlx::{AssertSqlSafe, Connection as _, Executor as _, Row as _};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::net::SocketAddr;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;
use tiberius::{
    AuthMethod, Client as TdsClient, ColumnData, Config as TdsConfig, EncryptionLevel,
    Query as TdsQuery,
};
use tokio::net::{lookup_host, TcpStream};
use tokio_util::compat::TokioAsyncWriteCompatExt;
use url::Url;

/// Probe engine identifier for Elasticsearch / OpenSearch clusters (`SEARCH_PROBE_ENGINE`).
pub const SEARCH_PROBE_ENGINE: &str = "search";

use search_sampler::sample_search_store;
pub use search_sampler::{
    matches_glob, read_search_connection, to_index_pattern, SearchConnection,
};
use sql_sampler::sample_database;
pub use sql_sampler::{
    quote_mysql_identifier, quote_postgres_identifier, quote_sql_server_identifier,
};

/// Default scan time limit in seconds (`DATA_SECURITY_PROBE_SCAN_TIME_LIMIT_IN_SECONDS`).
pub const DEFAULT_SCAN_TIME_LIMIT_SECS: u64 = 600;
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
/// What the values of the documents read of one index may take in memory, in MB.
const MAX_VALUES_MB: usize = 256;
/// Maximum consecutive table/index failures before stopping (`MAX_CONSECUTIVE_FAILURES`).
const MAX_CONSECUTIVE_FAILURES: usize = 5;
/// Maximum warnings kept in a scan result (`MAX_WARNINGS`).
const MAX_WARNINGS: usize = 50;
/// Maximum readLog entries kept (`MAX_READ_LOG_ENTRIES`).
const MAX_READ_LOG_ENTRIES: usize = 200;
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
    /// Where the scan goes on (`resumeAt`), and the search for names and addresses
    /// (`modelResumeAt`).
    pub places: ScanPlaces,
    /// The store's fields that earlier scans found holding passwords as they were typed
    /// (`plaintextPasswordFields`).
    pub password_fields: Vec<String>,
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
    /// The store's password-named columns/fields holding non-hashed values: those this scan found,
    /// and those that earlier ones found in what it did not read.
    pub plaintext_password_fields: Vec<String>,
    /// How many rows or documents hold sensitive data, scaled from what was read, in each table or
    /// index pattern that was read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sensitive_records: BTreeMap<String, u64>,
    /// How many that is in all.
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
    /// Where the next scan goes on, returned to the server (`nextState`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_state: Option<Map<String, Value>>,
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
    let place = |key: &str| {
        item.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| utf16_prefix(s, 500).to_string())
    };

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
        places: ScanPlaces {
            scan: place("resumeAt"),
            model: place("modelResumeAt"),
            part: None,
        },
        password_fields: read_strings(
            item.get("plaintextPasswordFields"),
            MAX_PLAINTEXT_PASSWORD_FIELDS,
            500,
        ),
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
    places: ScanPlaces,
    password_fields: Vec<String>,
    model: Option<ModelScanContext>,
}

impl ContentScanResult {
    /// What is known of a store before a scan reads it, and stays so when the scan cannot.
    fn before_reading(options: &CompiledScanOptions) -> Self {
        Self {
            is_complete: true,
            next_state: next_state_at(&options.places.clone().unmoved()),
            plaintext_password_fields: options.password_fields.clone(),
            ..Self::default()
        }
    }
}

/// Where the next scan goes on, for the server to keep; none when there is nothing left to read.
fn next_state_at(places: &ScanPlaces) -> Option<Map<String, Value>> {
    let mut state = Map::new();
    places.write_to(&mut state);
    Some(state).filter(|state| !state.is_empty())
}

async fn create_probe_model_context(
    is_enabled: bool,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
) -> Option<ModelScanContext> {
    if !is_enabled {
        return None;
    }
    let dir = env_lookup(MODEL_DIRECTORY_VARIABLE)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL_DIRECTORY.to_string());
    tokio::task::spawn_blocking(move || {
        create_model_scan_context_with(true, BudgetScope::Content, ModelPlace::Probe, || {
            get_name_address_recognizer(LoadOptions {
                directory: Some(dir),
                idle_release: None,
            })
        })
    })
    .await
    .ok()
    .flatten()
}

pub(super) async fn recognize_fields_probe_async(
    model: Option<&ModelScanContext>,
    fields: Vec<(String, Vec<FieldValue>, bool)>,
) -> Option<RecognitionMap> {
    let model = model?.clone();
    if fields.is_empty() {
        return None;
    }
    let budget = model.budget.for_store(CONTENT_STORE_KEY);
    let values = fields.iter().map(|(_, values, _)| values.len()).sum();
    let read = tokio::task::spawn_blocking(move || {
        let borrowed: Vec<FieldForModel<'_>> = fields
            .iter()
            .map(|(path, values, read_with_model)| FieldForModel {
                path: path.as_str(),
                values: values.as_slice(),
                read_with_model: *read_with_model,
            })
            .collect();
        recognize_fields(Some(&model), CONTENT_STORE_KEY, &borrowed)
    });
    read.await.unwrap_or_else(|_| {
        // An error in the model's code: the scan goes on without it, as after one it reports.
        budget.note_unavailable("the model stopped part-way through this scan", values);
        None
    })
}

fn build_scan_options(
    work: &DataSecurityProbeStoreWork,
    now: DateTime<Utc>,
    model: Option<ModelScanContext>,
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
        places: work.places.clone(),
        password_fields: work.password_fields.clone(),
        model,
    }
}

/// What `reading` the store gives, or why it has no result when the probe's own code failed in it.
pub(crate) async fn read_store<T>(
    data_store_id: &str,
    reading: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    unreadable::checking(
        format!("Data store {data_store_id}"),
        unreadable::part(reading),
    )
    .await
    .unwrap_or_else(|| Err(unreadable::not_read("this store")))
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
    let model = create_probe_model_context(work.find_names_and_addresses, env_lookup).await;
    scan_parsed_store_with_model(work, env_lookup, trusted_cas, model).await
}

async fn scan_parsed_store_with_model(
    work: &DataSecurityProbeStoreWork,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
    trusted_cas: &TrustedCas,
    model: Option<ModelScanContext>,
) -> DataSecurityProbeResultReport {
    let now = Utc::now();
    let started_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let var_name = work.probe_connection_variable.as_str();

    if !is_valid_probe_connection_variable(var_name) {
        return DataSecurityProbeResultReport {
            data_store_id: work.data_store_id.clone(),
            started_at,
            result: None,
            error: Some(why_a_variable_is_not_read(var_name)),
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

    let options = build_scan_options(work, now, model);
    let scan = async {
        if engine == SEARCH_PROBE_ENGINE {
            sample_search_store(&work.kind, &connection_string, &options, trusted_cas).await
        } else {
            sample_database(engine, &connection_string, &options).await
        }
    };
    match read_store(&work.data_store_id, scan).await {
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

#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod tests;
