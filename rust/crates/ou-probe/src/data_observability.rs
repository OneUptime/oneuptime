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

mod athena;
mod bigquery;
mod clickhouse;
mod databricks;
mod dataverse;
mod egress;
mod mongodb;
mod oracle;
mod redshift;
mod snowflake;
mod sql_server;

use crate::data_security::read_store;
use crate::trusted_ca::TrustedCas;
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_data_classifier::data_type_catalog::{built_in_data_type, DataTypeInfo};
use ou_data_classifier::field_name_hints::hinted_data_type_ids;
use ou_data_classifier::js::JsString;
use ou_data_classifier::masking::mask_value;
use ou_data_source_reader::dataverse::{
    get_dataverse_organization, read_dataverse_connection, read_watched_dataverse_tables,
};
use ou_data_source_reader::skipped_tables::{read_skipped_tables, SkippedTables};
use ou_database_agent::catalog::{
    is_busy, read_mysql_catalog, read_postgres_catalog, read_view_lineage_of, CatalogRead,
    ViewLineage,
};
use ou_database_agent::check_types::{
    asset_kind, ALL_DATA_CHECK_TYPES, MAX_ACCEPTED_VALUES, MAX_FAILING_ROWS,
};
use ou_database_agent::connection_string::{
    mysql_error, mysql_options, postgres_error, postgres_options,
};
use ou_database_agent::js::{
    is_js_uuid, is_js_white_space, js_number, js_string_to_number, js_trim, utf16_len, utf16_prefix,
};
use ou_database_agent::rows::{
    assemble_tables, filter_lineage, is_table_excluded, read_check_rows, read_column_row,
    read_count, read_exclusions, read_freshness_age, Cell, CheckValue, ColumnRow, RawTable, Row,
};
use ou_database_agent::session::{
    pg_row_to_agent_row, Param, ReadOnlySession, SessionError, APPLICATION_NAME, CONNECT_TIMEOUT,
    LOCK_TIMEOUT, STATEMENT_TIMEOUT,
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
use sqlx::postgres::PgConnection;
use sqlx::{AssertSqlSafe, Connection as _, Executor as _};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tiberius::{
    AuthMethod, Client as TdsClient, Config as TdsConfig, EncryptionLevel, Query as TdsQuery,
};
use tokio::net::TcpStream;
use tokio_util::compat::TokioAsyncWriteCompatExt;
use url::Url;

use athena::collect_athena;
pub use athena::{read_athena_connection, AthenaConnection};
use bigquery::collect_bigquery;
pub use bigquery::{read_bigquery_connection, BigQueryConnection};
use clickhouse::collect_clickhouse;
pub use clickhouse::{read_clickhouse_connection, ClickHouseConnection};
use databricks::collect_databricks;
pub use databricks::{read_databricks_connection, DatabricksConnection};
use dataverse::collect_dataverse;
pub use egress::default_data_observability_ssrf_policy;
use egress::{resolve_and_pin_host, CollectCtx};
use mongodb::collect_mongodb;
pub use mongodb::{read_mongo_uri, MongoUri, MongoUriHost};
use oracle::{collect_oracle, read_oracle_hosts};
pub use oracle::{read_oracle_connection, OracleConnectAttributes};
use ou_http_kit::SsrfPolicy;
use redshift::collect_redshift;
use snowflake::{collect_snowflake, get_snowflake_host};
pub use snowflake::{read_snowflake_connection, SnowflakeConnection};
use sql_server::collect_sql_server;
pub use sql_server::{parse_sql_server_connection_string, ParsedSqlServerConfig};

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

/// Validates that a server-provided environment variable name is strictly safe to read
/// (`isValidProbeConnectionVariable` in `DataSecurityProbeScan.ts` plus probe-runtime and
/// ambient cloud/Kubernetes credential guards).
///
/// Rules:
/// - Matches `^[A-Z_][A-Z0-9_]{0,63}$` (1..=64 ASCII uppercase / digits / underscores).
/// - Rejects probe runtime, proxy (`HTTP_PROXY*`, `HTTPS_PROXY*`, `ALL_PROXY*`, `NO_PROXY*`),
///   TLS/runtime (`SSL_CERT_*`, `RUST_*`, `NODE_*`, `LD_*`, `PATH`), and ambient cloud/cluster
///   credential prefixes (`AWS_*`, `AZURE_*`, `GCP_*`, `GOOGLE_*`, `KUBERNETES_*`).
pub fn is_valid_probe_connection_variable(name: &str) -> bool {
    crate::data_security::is_valid_probe_connection_variable(name)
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
    if lower.starts_with("snowflake://") {
        return Some("snowflake");
    }
    if lower.starts_with("databricks://") {
        return Some("databricks");
    }
    if lower.starts_with("oracle://") {
        return Some("oracle");
    }
    if lower.starts_with("mongodb://") || lower.starts_with("mongodb+srv://") {
        return Some("mongodb");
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

    if engine == "snowflake" {
        let sf = read_snowflake_connection(value).ok()?;
        let host = get_snowflake_host(&sf.account);
        return Some(TableHealthTarget {
            database_name: read_target_name(Some(&sf.database)),
            host: read_target_name(Some(&host)),
            port: Some(443),
        });
    }

    if engine == "bigquery" {
        let bq = read_bigquery_connection(value).ok()?;
        return Some(TableHealthTarget {
            database_name: read_target_name(Some(&bq.dataset)),
            host: read_target_name(Some("bigquery.googleapis.com")),
            port: Some(443),
        });
    }

    if engine == "databricks" {
        let dbx = read_databricks_connection(value).ok()?;
        return Some(TableHealthTarget {
            database_name: read_target_name(Some(&dbx.catalog)),
            host: read_target_name(Some(&dbx.host)),
            port: Some(443),
        });
    }

    if engine == "athena" {
        let ath = read_athena_connection(value).ok()?;
        let host = format!("athena.{}.amazonaws.com", ath.region);
        return Some(TableHealthTarget {
            database_name: read_target_name(Some(&ath.database)),
            host: read_target_name(Some(&host)),
            port: Some(443),
        });
    }

    if engine == "oracle" {
        let ora = read_oracle_connection(value).ok()?;
        let first_host = read_oracle_hosts(&ora.connect_string).into_iter().next();
        return Some(TableHealthTarget {
            database_name: None,
            host: first_host
                .as_ref()
                .and_then(|(h, _)| read_target_name(Some(h))),
            port: first_host.map(|(_, p)| p),
        });
    }

    if engine == "mongodb" {
        let mongo = read_mongo_uri(value)?;
        let first = mongo.hosts.first();
        return Some(TableHealthTarget {
            database_name: read_target_name(mongo.database.as_deref()),
            host: first.and_then(|h| read_target_name(Some(&h.host))),
            port: first.and_then(|h| h.port),
        });
    }

    if engine == "dataverse" {
        let dv = read_dataverse_connection(value).ok()?;
        return Some(TableHealthTarget {
            database_name: read_target_name(Some(get_dataverse_organization(&dv.host))),
            host: read_target_name(Some(&dv.host)),
            port: Some(443),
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
    /// Query history lookback in seconds (0 skips lineage, and the columns of a Dataverse
    /// environment).
    pub query_history_lookback_in_seconds: u64,
    /// The Dataverse tables somebody named to watch, beside those watched by default.
    pub watched_tables: Vec<String>,
    /// The tables the database refused at earlier collections, as the last report told them.
    pub skipped_tables: Option<SkippedTables>,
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

/// A table the database has that is not watched (`UnwatchedTable`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnwatchedTable {
    /// Its schema.
    pub schema: String,
    /// Its name.
    pub name: String,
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
    /// The tables the database refuses, which come back with the next work: `null` when it refuses
    /// none any more, left out for an engine that remembers none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped_tables: Option<Value>,
    /// The tables the database has that are not watched; left out when it did not list them all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unwatched_tables: Option<Vec<UnwatchedTable>>,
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
        watched_tables: read_watched_dataverse_tables(item.get("watchedTables")),
        skipped_tables: read_skipped_tables(item.get("skippedTables"), Utc::now()),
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
    let policy = default_data_observability_ssrf_policy();
    collect_store_with_policy(raw_work, env_lookup, trusted_cas, &policy).await
}

/// Collects one store for Data Observability enforcing an explicit [`SsrfPolicy`]. Never panics.
pub async fn collect_store_with_policy(
    raw_work: &Value,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
    trusted_cas: &TrustedCas,
    ssrf_policy: &SsrfPolicy,
) -> Option<DataObservabilityProbeResultReport> {
    let work = read_probe_collect_work(raw_work)?;
    Some(collect_parsed_store_with_policy(&work, env_lookup, trusted_cas, ssrf_policy).await)
}

/// Collects one already-parsed [`DataObservabilityProbeStoreWork`] item.
pub async fn collect_parsed_store(
    work: &DataObservabilityProbeStoreWork,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
    trusted_cas: &TrustedCas,
) -> DataObservabilityProbeResultReport {
    let policy = default_data_observability_ssrf_policy();
    collect_parsed_store_with_policy(work, env_lookup, trusted_cas, &policy).await
}

/// Collects one already-parsed [`DataObservabilityProbeStoreWork`] item enforcing `ssrf_policy`.
pub async fn collect_parsed_store_with_policy(
    work: &DataObservabilityProbeStoreWork,
    env_lookup: &(dyn Fn(&str) -> Option<String> + Send + Sync),
    trusted_cas: &TrustedCas,
    ssrf_policy: &SsrfPolicy,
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

    let collected =
        collect_table_health(engine, &connection_string, work, trusted_cas, ssrf_policy);
    match read_store(&work.data_store_id, collected).await {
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
    ssrf_policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let ctx = CollectCtx {
        connection_string,
        work,
        secrets: &secrets,
        trusted_cas,
        policy: ssrf_policy,
    };
    let result = match engine {
        "postgresql" => {
            collect_postgres_or_mysql(true, connection_string, work, &secrets, ssrf_policy).await
        }
        "mysql" => {
            collect_postgres_or_mysql(false, connection_string, work, &secrets, ssrf_policy).await
        }
        "sqlserver" => collect_sql_server(connection_string, work, &secrets, ssrf_policy).await,
        "redshift" => collect_redshift(connection_string, work, &secrets, ssrf_policy).await,
        "clickhouse" => {
            collect_clickhouse(connection_string, work, &secrets, trusted_cas, ssrf_policy).await
        }
        "snowflake" => collect_snowflake(&ctx).await,
        "bigquery" => collect_bigquery(&ctx).await,
        "databricks" => collect_databricks(&ctx).await,
        "athena" => collect_athena(&ctx).await,
        "oracle" => collect_oracle(connection_string, work, &secrets, ssrf_policy).await,
        "mongodb" => collect_mongodb(connection_string, work, &secrets, ssrf_policy).await,
        "dataverse" => collect_dataverse(&ctx).await,
        other => Err(format!(
            "Table health collection for engine \"{other}\" is not supported by the Rust probe."
        )),
    };
    result.map_err(|err| sanitize_error_message(&err, &secrets))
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
    let columns_not_read: HashSet<String> = catalog
        .tables
        .iter()
        .filter(|table| table.columns_not_read == Some(true))
        .map(|table| catalog_key(&table.schema, &table.name))
        .collect();
    let assembled = assemble_tables(
        catalog.tables,
        catalog.columns,
        work.max_tables,
        work.max_columns,
        &work.exclusions,
        &columns_not_read,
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
        skipped_tables: None,
        unwatched_tables: None,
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
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let mut session = if is_postgres {
        let options = postgres_options(connection_string).await;
        let mut options = options.map_err(|e| e.to_string())?;
        let pinned_ips =
            resolve_and_pin_host(options.get_host(), options.get_port(), policy).await?;
        if let Some(&ip) = pinned_ips.first() {
            options = options.hostaddr(ip);
        }
        ReadOnlySession::open_postgres(options, postgres_error)
            .await
            .map_err(|e| e.to_string())?
    } else {
        let options = mysql_options(connection_string).await;
        let mut options = options.map_err(|e| e.to_string())?;
        let pinned_ips =
            resolve_and_pin_host(options.get_host(), options.get_port(), policy).await?;
        if let Some(&ip) = pinned_ips.first() {
            options = options.host(&ip.to_string());
        }
        ReadOnlySession::open_mysql(options, mysql_error)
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

#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod tests;
