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

#[cfg(test)]
mod dataverse;
mod egress;
mod sql_server;

use crate::data_security::read_store;
use crate::trusted_ca::TrustedCas;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_data_classifier::data_type_catalog::{built_in_data_type, DataTypeInfo};
use ou_data_classifier::field_name_hints::hinted_data_type_ids;
use ou_data_classifier::js::JsString;
use ou_data_classifier::masking::mask_value;
use ou_data_source_reader::dataverse::{
    get_dataverse_organization, read_dataverse_connection, read_watched_dataverse_tables,
};
pub use ou_data_source_reader::engines::athena::{read_athena_connection, AthenaConnection};
pub use ou_data_source_reader::engines::bigquery::{read_bigquery_connection, BigQueryConnection};
pub use ou_data_source_reader::engines::clickhouse::{
    read_clickhouse_connection, ClickHouseConnection,
};
pub use ou_data_source_reader::engines::databricks::{
    read_databricks_connection, DatabricksConnection,
};
pub use ou_data_source_reader::engines::mongodb::{read_mongo_uri, MongoUri, MongoUriHost};
use ou_data_source_reader::engines::sql_server::SqlServerCatalog;
use ou_data_source_reader::engines::{
    open_engine_catalog, CatalogSession, CheckLimits, EngineCollectOptions, EngineSecurityMode,
};
#[cfg(test)]
use ou_data_source_reader::engines::{QUERY_HISTORY_SOURCE, VIEW_DEFINITION_SOURCE};
use ou_data_source_reader::http::EngineError;
use ou_data_source_reader::secrets::{connection_secrets, sanitize_error_message};
use ou_data_source_reader::skipped_tables::{read_skipped_tables, SkippedTables};
use ou_data_source_reader::snowflake::{get_snowflake_host, read_snowflake_connection};
use ou_data_source_reader::spend::CollectedJobSpend;
use ou_data_source_reader::sql_server::SqlServerTarget;
use ou_data_source_reader::warehouse::ColumnMappingWire;
use ou_database_agent::catalog::{
    is_busy, read_mysql_catalog, read_postgres_catalog, read_view_lineage_of, CatalogRead,
    ViewLineage,
};
use ou_database_agent::check_types::{ALL_DATA_CHECK_TYPES, MAX_ACCEPTED_VALUES, MAX_FAILING_ROWS};
use ou_database_agent::connection_string::{
    mysql_error, mysql_options, postgres_error, postgres_options,
};
use ou_database_agent::js::{
    is_js_uuid, is_js_white_space, js_number, js_string_to_number, js_trim, utf16_len, utf16_prefix,
};
use ou_database_agent::probe_variable::{
    is_valid_probe_connection_variable, why_a_variable_is_not_read,
};
#[cfg(test)]
use ou_database_agent::rows::Cell;
use ou_database_agent::rows::{
    assemble_tables, filter_lineage, is_table_excluded, read_check_rows, read_exclusions,
    read_freshness_age, CheckValue, ColumnRow, RawTable, Row,
};
use ou_database_agent::session::{Param, ReadOnlySession, APPLICATION_NAME, CONNECT_TIMEOUT};
use ou_database_agent::statements::catalog_key;
use ou_database_agent::work::{
    DatabaseAgentLineageEdge, DatabaseAgentTable, DATABASE_AGENT_MAX_CUSTOM_SQL_LENGTH,
};
use ou_security_connectors::transport::ConnectorTransport;
use percent_encoding::percent_decode_str;
use reqwest::Client;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use serde_json::json;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use url::Url;

pub use egress::default_data_observability_ssrf_policy;
use egress::{execute_checks_and_freshness, CheckQueryRunner, CollectCtx, GuardedHttpClient};
pub(crate) use egress::{resolve_and_pin_host, AllowedHosts};
use ou_http_kit::SsrfPolicy;
use ou_oracle_reader::OracleSettings;
pub(crate) use sql_server::open_sql_server;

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

/// Exact warning emitted when connected to a PostgreSQL or SQL Server read replica.
pub const READ_REPLICA_WARNING: &str = "This is a read replica. It does not count the writes it replays, or the reads on its primary, so a table's last change comes from its rows and size, and its reads are left out. Connect the primary to count both.";

/// Exact warning emitted when `waitWhenBusy` skips checks because the database is busy.
pub const BUSY_DATABASE_WARNING: &str =
    "The database looked busy, so the checks that were due wait for the next collection.";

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

fn percent_decode(text: &str) -> Option<String> {
    percent_decode_str(text)
        .decode_utf8()
        .ok()
        .map(std::borrow::Cow::into_owned)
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
        let target = SqlServerTarget::read(value).ok()?;
        return Some(TableHealthTarget {
            database_name: read_target_name(target.database.as_deref()),
            host: read_target_name(Some(&target.host)),
            port: target.port(),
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
        let place = OracleSettings::read(value).ok()?.connect_string;
        let first = place.addresses().next()?;
        return Some(TableHealthTarget {
            database_name: read_target_name(place.service()),
            host: read_target_name(Some(&first.host)),
            port: Some(first.port),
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
    /// Column-to-column lineage mappings when the engine reports them (e.g. Snowflake).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub column_mappings: Vec<ColumnMappingWire>,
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
            column_mappings: Vec::new(),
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
    /// Warehouse job spend over the last day (Snowflake, BigQuery).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spend: Option<Vec<CollectedJobSpend>>,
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
            error: Some(why_a_variable_is_not_read(var_name)),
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

/// Default per-request HTTP timeout for Data Observability cloud/HTTP engines on the probe.
const SHARED_ENGINE_HTTP_TIMEOUT: Duration = Duration::from_secs(60);

struct SharedSessionCheckRunner<'a>(&'a mut dyn CatalogSession);

#[async_trait]
impl CheckQueryRunner for SharedSessionCheckRunner<'_> {
    async fn run_check_query(
        &mut self,
        sql: &str,
        params: &[String],
        max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, EngineError> {
        let limits = max_bytes_scanned.map(|bytes| CheckLimits {
            max_bytes_scanned: Some(bytes),
        });
        self.0.read_aggregate(sql, params, limits.as_ref()).await
    }
}

async fn collect_via_shared_engine(
    engine: &str,
    ctx: &CollectCtx<'_>,
) -> Result<TableHealthSnapshot, String> {
    let transport: Arc<dyn ConnectorTransport> = Arc::new(GuardedHttpClient::new(
        ctx.trusted_cas,
        ctx.policy,
        SHARED_ENGINE_HTTP_TIMEOUT,
    ));
    collect_via_shared_engine_with_transport(engine, ctx, transport).await
}

async fn collect_via_shared_engine_with_transport(
    engine: &str,
    ctx: &CollectCtx<'_>,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<TableHealthSnapshot, String> {
    let hosts = AllowedHosts(ctx.policy);
    let mut session: Box<dyn CatalogSession> = if engine == "sqlserver" {
        let target = SqlServerTarget::read(ctx.connection_string)?;
        let client = open_sql_server(&target, &hosts, APPLICATION_NAME, ctx.trusted_cas).await?;
        Box::new(SqlServerCatalog::from_client(client))
    } else {
        open_engine_catalog(
            engine,
            ctx.connection_string,
            &hosts,
            transport,
            EngineSecurityMode::Probe,
        )
        .await
        .map_err(EngineError::into_message)?
    };

    let collected_at = Utc::now();
    let options = EngineCollectOptions {
        max_tables: ctx.work.max_tables,
        max_columns: ctx.work.max_columns,
        exclusions: ctx.work.exclusions.clone(),
        query_history_lookback_in_seconds: i64::try_from(
            ctx.work.query_history_lookback_in_seconds,
        )
        .unwrap_or(i64::MAX),
        skipped_tables: ctx.work.skipped_tables.clone(),
        watched_tables: ctx.work.watched_tables.clone(),
    };
    let read = match session.read(&options).await {
        Ok(read) => read,
        Err(err) => {
            session.close().await;
            return Err(err.into_message());
        }
    };

    let mut extra_warnings = Vec::new();
    let lineage = if ctx.work.query_history_lookback_in_seconds > 0 {
        match session.read_lineage(&options).await {
            Ok(lin) => Some(LineageRead {
                edges: lin
                    .edges
                    .into_iter()
                    .map(|edge| CollectedLineageEdge {
                        source: edge.source,
                        upstream_database: edge.upstream_database,
                        upstream_schema: edge.upstream_schema,
                        upstream_table: edge.upstream_table,
                        downstream_schema: edge.downstream_schema,
                        downstream_table: edge.downstream_table,
                        seconds_since_seen: edge.seconds_since_seen,
                        seen_by: edge.seen_by,
                        column_mappings: edge.column_mappings,
                    })
                    .collect(),
                is_view_lineage_complete: lin.is_view_lineage_complete,
                warnings: lin.warnings,
            }),
            Err(err) => {
                extra_warnings.push(format!(
                    "Lineage could not be read: {}",
                    utf16_prefix(&err.message, 200)
                ));
                None
            }
        }
    } else {
        None
    };

    let spend = if ctx.work.query_history_lookback_in_seconds > 0 {
        match session.read_spend(&options).await {
            Ok(sp) => Some(SpendRead {
                jobs: sp.jobs,
                warnings: sp.warnings,
                is_read: sp.is_read,
            }),
            Err(err) => {
                extra_warnings.push(format!(
                    "Warehouse spend could not be read: {}",
                    utf16_prefix(&err.message, 200)
                ));
                None
            }
        }
    } else {
        None
    };

    let has_reads = !ctx.work.checks.is_empty() || !ctx.work.freshness_reads.is_empty();
    let waits = if has_reads && ctx.work.wait_when_busy {
        session.is_busy().await.unwrap_or(false)
    } else {
        false
    };

    let (check_results, freshness_ages) = if waits {
        extra_warnings.push(BUSY_DATABASE_WARNING.to_string());
        (None, HashMap::new())
    } else {
        let mut runner = SharedSessionCheckRunner(session.as_mut());
        let (check_warnings, check_results, freshness_ages) =
            execute_checks_and_freshness(ctx.work, ctx.secrets, collected_at, &mut runner).await;
        extra_warnings.extend(check_warnings);
        (check_results, freshness_ages)
    };
    session.close().await;

    let tables: Vec<RawTable> = read
        .tables
        .into_iter()
        .map(|table| RawTable {
            schema: table.schema,
            name: table.name,
            kind: table.kind,
            estimated_rows: table.estimated_rows,
            size_in_bytes: table.size_in_bytes,
            write_count: table.write_count,
            seconds_since_change: table.seconds_since_change,
            read_count: table.read_count,
            seconds_since_read: table.seconds_since_read,
            columns: None,
            columns_are_inferred: table.columns_are_inferred.then_some(true),
            is_change_time_from_data: table.is_change_time_from_data.then_some(true),
            columns_not_read: table.columns_not_read.then_some(true),
            entity_set_name: table.entity_set_name,
        })
        .collect();
    let columns: Vec<ColumnRow> = read
        .columns
        .into_iter()
        .map(|col| ColumnRow {
            schema: col.schema,
            table: col.table,
            column: col.column,
        })
        .collect();

    let mut snapshot = finalize_snapshot(SnapshotInputs {
        engine,
        connection_string: ctx.connection_string,
        collected_at,
        catalog: CatalogRead {
            tables,
            columns,
            warnings: read.warnings,
            seconds_since_stats_reset: read.seconds_since_stats_reset,
        },
        lineage,
        spend,
        columns_unknown: read.columns_unknown,
        is_table_list_partial: read.is_table_list_partial,
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work: ctx.work,
        secrets: ctx.secrets,
    });
    if let Some(skipped) = read.skipped_tables {
        snapshot.skipped_tables =
            Some(skipped.as_ref().map_or(Value::Null, SkippedTables::to_json));
    }
    if let Some(unwatched) = read.unwatched_tables {
        snapshot.unwatched_tables = Some(
            unwatched
                .into_iter()
                .take(ou_data_source_reader::engines::MAX_UNWATCHED_TABLES_PER_COLLECTION)
                .map(|table| UnwatchedTable {
                    schema: table.schema,
                    name: table.name,
                })
                .collect(),
        );
    }
    Ok(snapshot)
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
        "sqlserver" | "redshift" | "clickhouse" | "snowflake" | "bigquery" | "databricks"
        | "athena" | "oracle" | "mongodb" | "dataverse" => {
            collect_via_shared_engine(engine, &ctx).await
        }
        other => Err(format!(
            "Table health collection for engine \"{other}\" is not supported by the Rust probe."
        )),
    };
    result.map_err(|err| sanitize_error_message(&err, &secrets))
}

struct LineageRead {
    edges: Vec<CollectedLineageEdge>,
    is_view_lineage_complete: bool,
    warnings: Vec<String>,
}

#[derive(Default)]
struct SpendRead {
    jobs: Vec<CollectedJobSpend>,
    warnings: Vec<String>,
    is_read: bool,
}

struct SnapshotInputs<'a> {
    engine: &'a str,
    connection_string: &'a str,
    collected_at: DateTime<Utc>,
    catalog: CatalogRead,
    lineage: Option<LineageRead>,
    spend: Option<SpendRead>,
    columns_unknown: HashSet<String>,
    is_table_list_partial: bool,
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
        spend,
        columns_unknown,
        is_table_list_partial,
        check_results,
        freshness_ages,
        extra_warnings,
        work,
        secrets,
    } = inputs;
    let mut unknown_columns: HashSet<String> = catalog
        .tables
        .iter()
        .filter(|table| table.columns_not_read == Some(true))
        .map(|table| catalog_key(&table.schema, &table.name))
        .collect();
    unknown_columns.extend(columns_unknown);
    let assembled = assemble_tables(
        catalog.tables,
        catalog.columns,
        work.max_tables,
        work.max_columns,
        &work.exclusions,
        &unknown_columns,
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
    let reported_spend = match spend {
        Some(spend_read) => {
            warnings.extend(spend_read.warnings);
            spend_read.is_read.then_some(spend_read.jobs)
        }
        None => None,
    };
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
        is_complete: assembled.is_complete && !is_table_list_partial,
        warnings,
        target: read_connection_target(engine, connection_string),
        seconds_since_stats_reset: catalog.seconds_since_stats_reset,
        check_results,
        lineage: filtered_lineage,
        is_view_lineage_complete,
        spend: reported_spend,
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
        let options = options.map_err(|e| e.to_string())?;
        let approved = resolve_and_pin_host(options.get_host(), options.get_port(), policy).await?;
        ReadOnlySession::open_postgres(options, Some(&approved), postgres_error)
            .await
            .map_err(|e| e.to_string())?
    } else {
        let options = mysql_options(connection_string).await;
        let options = options.map_err(|e| e.to_string())?;
        let approved = resolve_and_pin_host(options.get_host(), options.get_port(), policy).await?;
        ReadOnlySession::open_mysql(options, Some(&approved), mysql_error)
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
            let check_type = &check.check_type;
            match session.rows_of_check(check_type, &check.sql, &params).await {
                Ok(rows) => {
                    let values: Vec<DataCheckSegmentValue> =
                        read_check_rows(check_type, check.is_segmented, &rows)
                            .into_iter()
                            .map(Into::into)
                            .collect();
                    let failing_rows = match &check.sample {
                        None => None,
                        Some(sample) => {
                            if values.iter().any(|v| v.value > 0.0) {
                                let s_params: Vec<Param> =
                                    sample.params.iter().cloned().map(Param::Text).collect();
                                let reading =
                                    session.rows_of_check(check_type, &sample.sql, &s_params);
                                match reading.await {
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
        spend: None,
        columns_unknown: HashSet::new(),
        is_table_list_partial: false,
        check_results: reported_checks,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod tests;
