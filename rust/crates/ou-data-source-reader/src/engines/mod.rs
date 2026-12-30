//! Database engine collectors for Data Observability (Node's `TableHealthCollector.ts` at
//! `9d77202ce4e`).
//!
//! Each engine implements [`CatalogSession`]: read-only catalog metadata (tables, views, columns,
//! row counts, sizes, write/read counters), lineage (views and query history), optional warehouse
//! spend, busy checks, and check aggregate execution.

pub mod athena;
pub mod bigquery;
pub mod clickhouse;
pub mod databricks;
pub mod dataverse;
pub mod http;
pub mod mongodb;
pub mod oracle;
pub mod pg_hosts;
pub mod redshift;
pub mod snowflake;
pub mod sql_server;

use crate::engines::http::EngineError;
use crate::skipped_tables::SkippedTables;
use crate::spend::CollectedJobSpend;
use crate::sql_tables::{read_sql_tables_for_dialect, BiTableDefaults, SqlTableDialect};
use crate::warehouse::ColumnMappingWire;
use async_trait::async_trait;
pub use ou_database_agent::check_types::asset_kind;
pub use ou_database_agent::js::{js_trim, utf16_prefix};
pub use ou_database_agent::rows::{is_table_excluded as is_excluded, read_exclusions};
use ou_database_agent::rows::{Cell, Row};
pub use ou_database_agent::statements::catalog_key as data_table_key;
pub use ou_database_agent::work::{DatabaseAgentColumn as DataAssetColumn, VIEW_DEFINITION_SOURCE};
/// Lineage source for database query history (`DataAssetLineageSource.QueryHistory`).
pub const QUERY_HISTORY_SOURCE: &str = "Query History";
use ou_http_kit::Hosts;
use ou_security_connectors::ConnectorTransport;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// Column-to-column lineage mapping carried by engine lineage edges.
pub type ColumnMapping = ColumnMappingWire;

/// Application name sent to database servers where supported.
pub const APPLICATION_NAME: &str = "OneUptime Data Observability";
/// Connect timeout for direct database drivers.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Statement timeout for catalog and check reads.
pub const STATEMENT_TIMEOUT: Duration = Duration::from_secs(30);
/// Lock timeout in milliseconds.
pub const LOCK_TIMEOUT_IN_MS: u64 = 5_000;
/// Maximum identifier length kept on tables and schemas.
pub const MAX_IDENTIFIER_LENGTH: usize = 240;
/// Maximum column name length kept.
pub const MAX_COLUMN_NAME_LENGTH: usize = 240;
/// Maximum column data type length kept.
pub const MAX_COLUMN_TYPE_LENGTH: usize = 120;
/// Maximum `seenBy` length kept on lineage edges.
pub const MAX_SEEN_BY_LENGTH: usize = 100;
/// Maximum unwatched tables reported in one snapshot.
pub const MAX_UNWATCHED_TABLES_PER_COLLECTION: usize = 10_000;
/// The most tables one collection reads.
pub const MAX_TABLES_PER_COLLECTION: usize = 5_000;
/// The most columns one collection reads.
pub const MAX_COLUMNS_PER_COLLECTION: usize = 200_000;
/// The most columns kept on one data asset.
pub const MAX_COLUMNS_PER_DATA_ASSET: usize = 1600;
/// The most lineage edges one collection reports.
pub const MAX_LINEAGE_EDGES_PER_COLLECTION: usize = 5_000;
/// The query history a store's first collection reads, and the most any collection reads.
pub const MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS: i64 = 7 * 24 * 60 * 60;
/// What a read replica cannot say, as its database's warning.
pub const READ_REPLICA_WARNING: &str = "This is a read replica. It does not count the writes it replays, or the reads on its primary, so a table's last change comes from its rows and size, and its reads are left out. Connect the primary to count both.";

/// Clamps `text` to at most `max_units` UTF-16 code units, matching JavaScript's `.slice(0, n)`.
pub fn clamp_utf16(text: &str, max_units: usize) -> Cow<'_, str> {
    Cow::Borrowed(utf16_prefix(text, max_units))
}

/// Strips `prefix` from `text` case-insensitively (ASCII only).
pub fn strip_prefix_ascii_case<'t>(text: &'t str, prefix: &str) -> Option<&'t str> {
    let start = text.get(..prefix.len())?;
    start
        .eq_ignore_ascii_case(prefix)
        .then(|| text.get(prefix.len()..))
        .flatten()
}

/// Returns `true` when `region` is a valid AWS region across standard, China, GovCloud, and ISO
/// partitions (`us-east-1`, `cn-northwest-1`, `us-gov-west-1`, `us-iso-east-1`, etc.).
pub fn is_aws_region(region: &str) -> bool {
    let parts: Vec<&str> = region.split('-').collect();
    let (prefix, middle, suffix) = match parts.as_slice() {
        [p, m, s] => (*p, *m, *s),
        [p, "gov" | "iso" | "isob" | "isoe" | "isof", m, s] => (*p, *m, *s),
        _ => return false,
    };
    prefix.len() == 2
        && prefix.bytes().all(|b| b.is_ascii_lowercase())
        && (2..=12).contains(&middle.len())
        && middle.bytes().all(|b| b.is_ascii_lowercase())
        && (1..=2).contains(&suffix.len())
        && suffix.bytes().all(|b| b.is_ascii_digit())
}

fn is_gcp_project_segment(segment: &str, min_len: usize) -> bool {
    let bytes = segment.as_bytes();
    (min_len..=30).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_gcp_domain_prefix(domain: &str) -> bool {
    if domain.is_empty() || !domain.contains('.') {
        return false;
    }
    domain.split('.').all(|label| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 63
            && bytes
                .first()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && bytes
                .last()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    })
}

/// Returns `true` when `project_id` is a valid Google Cloud project ID (standard or domain-scoped).
pub fn is_valid_gcp_project_id(project_id: &str) -> bool {
    if project_id.len() > 63 {
        return false;
    }
    if let Some((domain, project)) = project_id.split_once(':') {
        !project.contains(':') && is_gcp_domain_prefix(domain) && is_gcp_project_segment(project, 1)
    } else {
        is_gcp_project_segment(project_id, 4)
    }
}

/// Whether the engine is opening a connection from OneUptime's server (which refuses local
/// filesystem driver parameters and local Unix sockets) or from a customer-hosted custom probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineSecurityMode {
    /// OneUptime server: refuses local driver file parameters and local sockets.
    Server,
    /// Customer-hosted custom probe: allows customer-side driver TLS files while still enforcing
    /// host pinning / SSRF policy through [`Hosts`].
    Probe,
}

/// Limits passed to [`CatalogSession::read_aggregate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CheckLimits {
    /// Maximum bytes the query may scan, where the warehouse bills by bytes scanned.
    pub max_bytes_scanned: Option<u64>,
}

/// Collection options passed to [`CatalogSession::read`] and [`CatalogSession::read_lineage`].
#[derive(Debug, Clone, Default)]
pub struct EngineCollectOptions {
    /// Maximum tables to read.
    pub max_tables: usize,
    /// Maximum columns to read.
    pub max_columns: usize,
    /// Store scan exclusions (`schema` or `schema.table`).
    pub exclusions: Vec<String>,
    /// Query history lookback window in seconds (`0` disables query-history lineage).
    pub query_history_lookback_in_seconds: i64,
    /// Tables refused at earlier collections (`tableHealthSkippedTables`).
    pub skipped_tables: Option<SkippedTables>,
    /// Tables explicitly watched on the store (`watchedTables`, Dataverse).
    pub watched_tables: Vec<String>,
}

impl EngineCollectOptions {
    /// Default collection limits (`MAX_TABLES_PER_COLLECTION`, `MAX_COLUMNS_PER_COLLECTION`).
    pub fn new() -> Self {
        Self {
            max_tables: MAX_TABLES_PER_COLLECTION,
            max_columns: MAX_COLUMNS_PER_COLLECTION,
            ..Self::default()
        }
    }
}

/// One lineage edge collected by a Data Observability engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectedLineageEdge {
    /// `Query History` or `View Definition`.
    pub source: String,
    /// Upstream table's database when it belongs to another database.
    pub upstream_database: Option<String>,
    /// Upstream table's schema.
    pub upstream_schema: String,
    /// Upstream table name.
    pub upstream_table: String,
    /// Downstream table's schema.
    pub downstream_schema: String,
    /// Downstream table name.
    pub downstream_table: String,
    /// Seconds since the last query moving data ended (`None` for views).
    pub seconds_since_seen: Option<u64>,
    /// User/actor whose queries moved data (`None` for views).
    pub seen_by: Option<String>,
    /// Column-to-column lineage mappings when known.
    pub column_mappings: Vec<ColumnMapping>,
}

/// A table still in the database that is no longer watched (`UnwatchedTable`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnwatchedTable {
    pub schema: String,
    pub name: String,
}

/// One raw table read from an engine's catalog before column assembly.
#[derive(Debug, Clone, PartialEq)]
pub struct RawTable {
    pub schema: String,
    pub name: String,
    pub kind: String,
    pub estimated_rows: Option<u64>,
    pub size_in_bytes: Option<u64>,
    pub write_count: Option<u64>,
    pub seconds_since_change: Option<u64>,
    pub read_count: Option<u64>,
    pub seconds_since_read: Option<u64>,
    pub columns_are_inferred: bool,
    pub is_change_time_from_data: bool,
    pub columns_not_read: bool,
    pub entity_set_name: Option<String>,
}

/// One raw column read from an engine's catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawColumn {
    pub schema: String,
    pub table: String,
    pub column: DataAssetColumn,
}

/// Output of `CatalogSession::read`.
#[derive(Debug, Clone, Default)]
pub struct CatalogRead {
    pub tables: Vec<RawTable>,
    pub columns: Vec<RawColumn>,
    pub warnings: Vec<String>,
    pub seconds_since_stats_reset: Option<u64>,
    pub columns_unknown: HashSet<String>,
    pub is_table_list_partial: bool,
    /// `None` = engine does not track skipped tables; `Some(None)` = clear stored list; `Some(Some(s))` = persist.
    pub skipped_tables: Option<Option<SkippedTables>>,
    pub unwatched_tables: Option<Vec<UnwatchedTable>>,
}

/// Output of `CatalogSession::read_lineage`.
#[derive(Debug, Clone, Default)]
pub struct LineageRead {
    pub edges: Vec<CollectedLineageEdge>,
    pub is_view_lineage_complete: bool,
    pub warnings: Vec<String>,
}

/// Output of `CatalogSession::read_spend`.
#[derive(Debug, Clone, Default)]
pub struct SpendRead {
    pub jobs: Vec<CollectedJobSpend>,
    pub warnings: Vec<String>,
    pub is_read: bool,
}

/// Common read-only session interface implemented by every Data Observability engine.
#[async_trait]
pub trait CatalogSession: Send {
    /// Reads tables, views, columns, and per-table health statistics.
    async fn read(&mut self, options: &EngineCollectOptions) -> Result<CatalogRead, EngineError>;

    /// Reads view and/or query-history lineage.
    async fn read_lineage(
        &mut self,
        _options: &EngineCollectOptions,
    ) -> Result<LineageRead, EngineError> {
        Ok(LineageRead::default())
    }

    /// Reads warehouse job spend (Snowflake, BigQuery).
    async fn read_spend(
        &mut self,
        _options: &EngineCollectOptions,
    ) -> Result<SpendRead, EngineError> {
        Ok(SpendRead::default())
    }

    /// Returns true if the database looks too busy to run checks right now.
    async fn is_busy(&mut self) -> Result<bool, EngineError> {
        Ok(false)
    }

    /// Runs one read-only aggregate check or freshness query.
    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError>;

    /// Closes any underlying connection.
    async fn close(self: Box<Self>);
}

/// Opens a [`CatalogSession`] for any of the 10 shared Data Observability engines (`sqlserver`,
/// `redshift`, `clickhouse`, `snowflake`, `bigquery`, `databricks`, `athena`, `oracle`,
/// `mongodb`, `dataverse`).
pub async fn open_engine_catalog(
    engine: &str,
    connection_string: &str,
    hosts: &dyn Hosts,
    transport: Arc<dyn ConnectorTransport>,
    mode: EngineSecurityMode,
) -> Result<Box<dyn CatalogSession>, EngineError> {
    match engine {
        "sqlserver" => Ok(Box::new(
            sql_server::SqlServerCatalog::open(connection_string, hosts, transport).await?,
        )),
        "redshift" => Ok(Box::new(
            redshift::RedshiftCatalog::open(connection_string, hosts, mode).await?,
        )),
        "clickhouse" => Ok(Box::new(
            clickhouse::ClickHouseCatalog::open(connection_string, transport).await?,
        )),
        "snowflake" => Ok(Box::new(
            snowflake::SnowflakeCatalog::open(connection_string, transport).await?,
        )),
        "bigquery" => Ok(Box::new(
            bigquery::BigQueryCatalog::open(connection_string, transport).await?,
        )),
        "databricks" => Ok(Box::new(
            databricks::DatabricksCatalog::open(connection_string, transport).await?,
        )),
        "athena" => Ok(Box::new(
            athena::AthenaCatalog::open(connection_string, transport).await?,
        )),
        "oracle" => Ok(Box::new(
            oracle::OracleCatalog::open(connection_string, hosts).await?,
        )),
        "mongodb" => Ok(Box::new(
            mongodb::MongoCatalog::open(connection_string, hosts, mode).await?,
        )),
        "dataverse" => Ok(Box::new(
            dataverse::DataverseCatalog::open(connection_string, hosts, transport).await?,
        )),
        other => Err(EngineError::plain(format!(
            "Data Observability cannot collect {other} databases yet."
        ))),
    }
}

// ============================================================================
// Shared cell/row parsing helpers matching TableHealthCollector.ts
// ============================================================================

/// Parses a non-negative integer count from a [`Cell`] (`readCount`).
pub fn read_count_cell(cell: &Cell) -> Option<u64> {
    match cell {
        Cell::Null | Cell::Bool(_) | Cell::Time(_) | Cell::Bytes(_) => None,
        Cell::Int(n) => (*n >= 0).then_some(*n as u64),
        Cell::UInt(u) => Some(*u),
        Cell::Float(v) => (v.is_finite() && *v >= 0.0).then_some(v.floor() as u64),
        Cell::Decimal(s) | Cell::Text(s) => {
            let t = js_trim(s);
            if t.is_empty() {
                return None;
            }
            if let Ok(n) = t.parse::<u64>() {
                return Some(n);
            }
            let v = t.parse::<f64>().ok()?;
            (v.is_finite() && v >= 0.0).then_some(v.floor() as u64)
        }
    }
}

/// Parses a non-negative integer count from a JSON [`Value`] (`readCount`).
pub fn read_count_json(value: Option<&Value>) -> Option<u64> {
    let cell = json_value_to_cell(value?);
    read_count_cell(&cell)
}

/// Reads a string from a [`Cell`], clamped to `max_length` UTF-16 units (`readText`).
pub fn read_text_cell(cell: &Cell, max_length: usize) -> String {
    let raw = match cell {
        Cell::Null => return String::new(),
        Cell::Text(s) | Cell::Decimal(s) => s.clone(),
        Cell::Int(n) => n.to_string(),
        Cell::UInt(u) => u.to_string(),
        Cell::Float(f) => f.to_string(),
        Cell::Bool(b) => b.to_string(),
        Cell::Time(t) => t.to_rfc3339(),
        Cell::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
    };
    clamp_utf16(&raw, max_length).into_owned()
}

/// Reads a trimmed string from a JSON [`Value`], clamped to `max_length` UTF-16 units.
pub fn read_text_json(value: Option<&Value>, max_length: usize) -> String {
    match value {
        Some(Value::String(s)) => clamp_utf16(js_trim(s), max_length).into_owned(),
        _ => String::new(),
    }
}

/// Reads an arbitrary JSON [`Value`] stringified as JS `String(value ?? "")`, clamped.
pub fn stringify_json(value: Option<&Value>, max_length: usize) -> String {
    let raw = match value {
        None | Some(Value::Null) => return String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    };
    clamp_utf16(&raw, max_length).into_owned()
}

/// Converts a JSON value to an [`ou_database_agent::rows::Cell`].
pub fn json_value_to_cell(value: &Value) -> Cell {
    match value {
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
                Cell::Null
            }
        }
        Value::String(s) => Cell::Text(s.clone()),
        Value::Array(_) | Value::Object(_) => Cell::Text(value.to_string()),
    }
}

/// Converts a JSON object row (with keys already lowered or normalized) into a [`Row`].
pub fn json_map_to_row(map: &serde_json::Map<String, Value>) -> Row {
    let cells = map
        .iter()
        .map(|(k, v)| (k.to_lowercase(), json_value_to_cell(v)))
        .collect();
    Row { cells }
}

/// Parses `is_nullable` from catalog cells (`YES`/`Y`/`TRUE`/`1` -> true).
pub fn read_nullable_cell(cell: &Cell) -> bool {
    match cell {
        Cell::Bool(b) => *b,
        Cell::Int(n) => *n != 0,
        Cell::UInt(u) => *u != 0,
        _ => {
            let s = read_text_cell(cell, 20).trim().to_uppercase();
            !matches!(s.as_str(), "NO" | "N" | "FALSE" | "0")
        }
    }
}

/// Parses a standard catalog column row (`table_schema`, `table_name`, `column_name`, `data_type`,
/// `is_nullable`, `ordinal_position`).
pub fn read_column_row(row: &Row) -> Option<RawColumn> {
    let schema = read_text_cell(row.get("table_schema"), MAX_IDENTIFIER_LENGTH);
    let table = read_text_cell(row.get("table_name"), MAX_IDENTIFIER_LENGTH);
    let name = read_text_cell(row.get("column_name"), MAX_COLUMN_NAME_LENGTH);
    if schema.is_empty() || table.is_empty() || name.is_empty() {
        return None;
    }
    let data_type = read_text_cell(row.get("data_type"), MAX_COLUMN_TYPE_LENGTH)
        .trim()
        .to_lowercase();
    let position = read_count_cell(row.get("ordinal_position"))
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
        .unwrap_or(0);
    Some(RawColumn {
        schema,
        table,
        column: DataAssetColumn {
            name,
            data_type,
            is_nullable: read_nullable_cell(row.get("is_nullable")),
            position: position as u64,
        },
    })
}

/// Parses one lineage edge row (`readLineageRow`).
pub fn read_lineage_row(row: &Row, source: &str) -> Option<CollectedLineageEdge> {
    let upstream_schema = read_text_cell(row.get("upstream_schema"), MAX_IDENTIFIER_LENGTH);
    let upstream_table = read_text_cell(row.get("upstream_table"), MAX_IDENTIFIER_LENGTH);
    let downstream_schema = read_text_cell(row.get("downstream_schema"), MAX_IDENTIFIER_LENGTH);
    let downstream_table = read_text_cell(row.get("downstream_table"), MAX_IDENTIFIER_LENGTH);
    if upstream_schema.is_empty()
        || upstream_table.is_empty()
        || downstream_schema.is_empty()
        || downstream_table.is_empty()
    {
        return None;
    }
    let upstream_database = {
        let raw = read_text_cell(row.get("upstream_database"), MAX_IDENTIFIER_LENGTH);
        (!raw.is_empty()).then_some(raw)
    };
    if upstream_database.is_none()
        && data_table_key(&upstream_schema, &upstream_table)
            == data_table_key(&downstream_schema, &downstream_table)
    {
        return None;
    }
    let seen_by = {
        let raw = read_text_cell(row.get("seen_by"), MAX_SEEN_BY_LENGTH);
        let trimmed = raw.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    };
    Some(CollectedLineageEdge {
        source: source.to_string(),
        upstream_database,
        upstream_schema,
        upstream_table,
        downstream_schema,
        downstream_table,
        seconds_since_seen: read_count_cell(row.get("seconds_since_seen")),
        seen_by,
        column_mappings: Vec::<ColumnMapping>::new(),
    })
}

/// Parses a slice of lineage rows (`readLineageRows`).
pub fn read_lineage_rows(rows: &[Row], source: &str) -> Vec<CollectedLineageEdge> {
    rows.iter()
        .filter_map(|row| read_lineage_row(row, source))
        .take(MAX_LINEAGE_EDGES_PER_COLLECTION)
        .collect()
}

/// Runs a view-lineage query and converts its result into a [`LineageRead`] (`readViewLineage`).
pub async fn read_view_lineage<F, Fut>(query: F) -> LineageRead
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Vec<Row>, EngineError>>,
{
    match query().await {
        Ok(rows) => {
            let is_complete = rows.len() < MAX_LINEAGE_EDGES_PER_COLLECTION;
            LineageRead {
                edges: read_lineage_rows(&rows, "View Definition"),
                is_view_lineage_complete: is_complete,
                warnings: Vec::new(),
            }
        }
        Err(error) => LineageRead {
            edges: Vec::new(),
            is_view_lineage_complete: false,
            warnings: vec![format!(
                "The lineage of views was left out: {}",
                clamp_utf16(&error.message, 200)
            )],
        },
    }
}

/// Extracts SQL table references (`FROM`/`JOIN`) from a view definition using the shared BI SQL
/// table parser (`bi::tables::read_sql_tables`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlTableRef {
    pub database: Option<String>,
    pub schema: Option<String>,
    pub table: String,
}

/// Extracts SQL table references (`FROM`/`JOIN`) from a view definition using dialect-specific
/// lexical rules (`SqlTableDialect`).
pub fn extract_sql_tables_for_dialect(sql: &str, dialect: SqlTableDialect) -> Vec<SqlTableRef> {
    read_sql_tables_for_dialect(sql, &BiTableDefaults::default(), dialect)
        .into_iter()
        .map(|item| SqlTableRef {
            database: item.database,
            schema: item.schema,
            table: item.table,
        })
        .collect()
}

/// Clamps `options.query_history_lookback_in_seconds` as Node's `readLookback`.
pub fn read_lookback(options: &EngineCollectOptions) -> u64 {
    let raw = options.query_history_lookback_in_seconds;
    if raw <= 0 {
        0
    } else {
        (raw as u64).min(MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS as u64)
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestApprovedHosts {
    addresses: std::collections::BTreeMap<String, Vec<std::net::IpAddr>>,
}

#[cfg(test)]
impl TestApprovedHosts {
    pub(crate) fn approve(&mut self, host: &str, addresses: Vec<std::net::IpAddr>) {
        let bare = host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.')
            .to_ascii_lowercase();
        self.addresses.insert(bare, addresses);
    }
}

#[cfg(test)]
#[async_trait]
impl Hosts for TestApprovedHosts {
    async fn addresses(&self, host: &str, _port: u16) -> Result<Vec<std::net::IpAddr>, String> {
        let bare = host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let list = self.addresses.get(&bare).cloned().unwrap_or_default();
        if list.is_empty() {
            return Err(format!("Database host {host} could not be reached."));
        }
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ou_security_connectors::testing::{answer, FakeApi};
    use serde_json::json;

    #[tokio::test]
    async fn shared_engine_cell_row_lineage_and_open_helpers_cover_edge_cases() {
        // read_count_cell & read_count_json & read_f64_json across every Cell/JSON variant.
        assert_eq!(read_count_cell(&Cell::Null), None);
        assert_eq!(read_count_cell(&Cell::Bool(true)), None);
        assert_eq!(read_count_cell(&Cell::Int(-5)), None);
        assert_eq!(read_count_cell(&Cell::Int(7)), Some(7));
        assert_eq!(read_count_cell(&Cell::UInt(9)), Some(9));
        assert_eq!(read_count_cell(&Cell::Float(3.9)), Some(3));
        assert_eq!(read_count_cell(&Cell::Float(f64::NAN)), None);
        assert_eq!(read_count_cell(&Cell::Text("  ".to_string())), None);
        assert_eq!(read_count_cell(&Cell::Text("42".to_string())), Some(42));
        assert_eq!(
            read_count_cell(&Cell::Decimal("12.8".to_string())),
            Some(12)
        );

        assert_eq!(
            read_count_json(Some(&json!(18_000_000_000_000_000_000u64))),
            Some(18_000_000_000_000_000_000)
        );

        // read_text_cell, read_text_json, stringify_json, json_value_to_cell, read_nullable_cell.
        let now = Utc::now();
        assert_eq!(read_text_cell(&Cell::Null, 10), "");
        assert_eq!(read_text_cell(&Cell::Int(5), 10), "5");
        assert_eq!(read_text_cell(&Cell::UInt(6), 10), "6");
        assert_eq!(read_text_cell(&Cell::Float(1.5), 10), "1.5");
        assert_eq!(read_text_cell(&Cell::Bool(false), 10), "false");
        assert!(!read_text_cell(&Cell::Time(now), 40).is_empty());
        assert_eq!(read_text_cell(&Cell::Bytes(b"hi".to_vec()), 10), "hi");
        assert_eq!(read_text_json(Some(&json!(123)), 10), "");
        assert_eq!(stringify_json(Some(&json!(true)), 10), "true");
        assert_eq!(stringify_json(Some(&json!([1, 2])), 10), "[1,2]");
        assert!(matches!(json_value_to_cell(&json!(true)), Cell::Bool(true)));
        assert!(matches!(json_value_to_cell(&json!(1.5)), Cell::Float(_)));
        assert!(matches!(json_value_to_cell(&json!({"a":1})), Cell::Text(_)));
        assert!(!read_nullable_cell(&Cell::Bool(false)));
        assert!(read_nullable_cell(&Cell::Int(1)));
        assert!(!read_nullable_cell(&Cell::UInt(0)));
        assert!(!read_nullable_cell(&Cell::Text("NO".to_string())));

        // read_column_row missing required fields -> None; read_lineage_row self-edge / missing -> None.
        assert!(read_column_row(&Row { cells: Vec::new() }).is_none());
        let self_edge = Row {
            cells: vec![
                ("upstream_schema".to_string(), Cell::Text("pub".to_string())),
                ("upstream_table".to_string(), Cell::Text("t".to_string())),
                (
                    "downstream_schema".to_string(),
                    Cell::Text("pub".to_string()),
                ),
                ("downstream_table".to_string(), Cell::Text("t".to_string())),
            ],
        };
        assert!(read_lineage_row(&self_edge, "View Definition").is_none());
        assert!(read_lineage_row(&Row { cells: Vec::new() }, "View Definition").is_none());

        // read_view_lineage error path returns warning + incomplete flag.
        let failed_lineage =
            read_view_lineage(|| async { Err(EngineError::plain("permission denied")) }).await;
        assert!(!failed_lineage.is_view_lineage_complete);
        assert_eq!(failed_lineage.warnings.len(), 1);

        // open_engine_catalog dispatches unsupported engine & fails closed for sqlserver/oracle/mongodb.
        let transport: Arc<dyn ConnectorTransport> =
            FakeApi::new(|_, _| Ok(answer(200, &json!({}))));
        let empty = TestApprovedHosts::default();
        assert!(open_engine_catalog(
            "unknown_db",
            "",
            &empty,
            Arc::clone(&transport),
            EngineSecurityMode::Server,
        )
        .await
        .is_err());
        assert!(open_engine_catalog(
            "sqlserver",
            "not-valid",
            &empty,
            Arc::clone(&transport),
            EngineSecurityMode::Server,
        )
        .await
        .is_err());
        assert!(open_engine_catalog(
            "oracle",
            "not-valid",
            &empty,
            Arc::clone(&transport),
            EngineSecurityMode::Server,
        )
        .await
        .is_err());
        assert!(open_engine_catalog(
            "mongodb",
            "not-valid",
            &empty,
            Arc::clone(&transport),
            EngineSecurityMode::Server,
        )
        .await
        .is_err());
    }
}
