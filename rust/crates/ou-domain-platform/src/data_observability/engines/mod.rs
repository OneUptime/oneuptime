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
pub mod redshift;
pub mod snowflake;
pub mod sql_server;

use crate::data_observability::asset_facts::{data_table_key, DataAssetColumn};
use crate::data_observability::bi::tables::{read_sql_tables, BiTableDefaults};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::collection::ApprovedHosts;
use crate::data_observability::engines::http::EngineError;
use crate::data_observability::js::{clamp_utf16, js_trim};
use crate::data_observability::lineage::columns::ColumnMapping;
use crate::data_observability::skipped_tables::SkippedTables;
use crate::data_observability::spend_ingest::CollectedJobSpend;
use crate::data_observability::table_health::{
    CollectedLineageEdge, TableHealthCollectOptions, MAX_LINEAGE_EDGES_PER_COLLECTION,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_database_agent::rows::{Cell, Row};
use ou_security_connectors::ConnectorTransport;
use serde_json::Value;
use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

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
/// Share of active connections at which a database is considered busy.
pub const BUSY_SHARE_OF_CONNECTIONS: f64 = 0.5;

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
    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError>;

    /// Reads view and/or query-history lineage.
    async fn read_lineage(
        &mut self,
        _options: &TableHealthCollectOptions,
    ) -> Result<LineageRead, EngineError> {
        Ok(LineageRead::default())
    }

    /// Reads warehouse job spend (Snowflake, BigQuery).
    async fn read_spend(
        &mut self,
        _options: &TableHealthCollectOptions,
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

/// Opens a [`CatalogSession`] for any of the 10 engines added in this module (`sqlserver`,
/// `redshift`, `clickhouse`, `snowflake`, `bigquery`, `databricks`, `athena`, `oracle`,
/// `mongodb`, `dataverse`).
pub async fn open_engine_catalog(
    engine: &str,
    connection_string: &str,
    approved: &ApprovedHosts,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<Box<dyn CatalogSession>, EngineError> {
    match engine {
        "sqlserver" => Ok(Box::new(
            sql_server::SqlServerCatalog::open(connection_string, approved).await?,
        )),
        "redshift" => Ok(Box::new(
            redshift::RedshiftCatalog::open(connection_string, approved).await?,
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
            oracle::OracleCatalog::open(connection_string, approved).await?,
        )),
        "mongodb" => Ok(Box::new(
            mongodb::MongoCatalog::open(connection_string, approved).await?,
        )),
        "dataverse" => Ok(Box::new(
            dataverse::DataverseCatalog::open(connection_string, approved.clone(), transport)
                .await?,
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

/// Parses a non-negative finite floating-point number from a JSON [`Value`].
pub fn read_f64_json(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite() && *v >= 0.0),
        Value::String(s) => {
            let t = js_trim(s);
            (!t.is_empty())
                .then(|| t.parse::<f64>().ok())
                .flatten()
                .filter(|v| v.is_finite() && *v >= 0.0)
        }
        _ => None,
    }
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

pub fn extract_sql_tables(sql: &str) -> Vec<SqlTableRef> {
    read_sql_tables(sql, &BiTableDefaults::default())
        .into_iter()
        .map(|item| SqlTableRef {
            database: item.database,
            schema: item.schema,
            table: item.table,
        })
        .collect()
}

/// Clamps `options.query_history_lookback_in_seconds` as Node's `readLookback`.
pub fn read_lookback(options: &TableHealthCollectOptions) -> u64 {
    let raw = options.query_history_lookback_in_seconds;
    if raw <= 0 {
        0
    } else {
        (raw as u64).min(
            crate::data_observability::table_health::MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS as u64,
        )
    }
}

/// Computes elapsed non-negative seconds since `past` relative to `now`.
pub fn seconds_since(past: DateTime<Utc>, now: DateTime<Utc>) -> u64 {
    let diff = (now - past).num_seconds();
    if diff > 0 {
        diff as u64
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(read_f64_json(Some(&json!(1.25))), Some(1.25));
        assert_eq!(read_f64_json(Some(&json!(" 2.5 "))), Some(2.5));
        assert_eq!(read_f64_json(Some(&json!(-1.0))), None);
        assert_eq!(read_f64_json(Some(&json!(true))), None);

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

        // seconds_since clamps future timestamps to 0.
        assert_eq!(seconds_since(now + chrono::Duration::seconds(10), now), 0);

        // open_engine_catalog dispatches unsupported engine & fails closed for sqlserver/oracle/mongodb.
        let transport: Arc<dyn ConnectorTransport> =
            FakeApi::new(|_, _| Ok(answer(200, &json!({}))));
        let empty = ApprovedHosts::default();
        assert!(
            open_engine_catalog("unknown_db", "", &empty, Arc::clone(&transport))
                .await
                .is_err()
        );
        assert!(
            open_engine_catalog("sqlserver", "not-valid", &empty, Arc::clone(&transport))
                .await
                .is_err()
        );
        assert!(
            open_engine_catalog("oracle", "not-valid", &empty, Arc::clone(&transport))
                .await
                .is_err()
        );
        assert!(
            open_engine_catalog("mongodb", "not-valid", &empty, Arc::clone(&transport))
                .await
                .is_err()
        );
    }
}
