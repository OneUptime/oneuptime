//! What Data Observability makes of the rows its statements return: a catalog's tables and
//! columns, a check's numbers, a freshness column's newest time (Node's
//! `Common/Utils/DataObservability/DatabaseAgent/DatabaseAgentRows.ts` and the workers' same
//! reading in `TableHealthCollector`, `DataCheckResults`, at `9d77202ce4e`). Pure.

use crate::check_types::{asset_kind, CUSTOM_SQL, MAX_SEGMENTS_PER_CHECK};
use crate::js::{js_string_to_number, js_trim, utf16_prefix};
use crate::statements::catalog_key;
use crate::work::{
    DatabaseAgentColumn, DatabaseAgentLineageEdge, DatabaseAgentTable,
    DATABASE_AGENT_MAX_IDENTIFIER_LENGTH, DATABASE_AGENT_MAX_WARNINGS, VIEW_DEFINITION_SOURCE,
};
use chrono::{DateTime, SecondsFormat, Utc};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

/// The longest column name kept.
pub const MAX_COLUMN_NAME_LENGTH: usize = 256;
/// The longest column type kept.
pub const MAX_COLUMN_TYPE_LENGTH: usize = 128;
/// The most columns one table keeps.
pub const MAX_COLUMNS_PER_TABLE: usize = 1600;
/// The segment a NULL segment value is reported as.
pub const EMPTY_SEGMENT: &str = "(empty)";
/// The longest segment kept.
pub const MAX_SEGMENT_LENGTH: usize = 200;

/// One cell of a row, as the drivers Node read with handed it over: what a reading needs to
/// tell a number from a text from a time.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    /// SQL NULL.
    Null,
    /// A boolean.
    Bool(bool),
    /// A whole number that fits 64 bits.
    Int(i64),
    /// A whole number past `i64`.
    UInt(u64),
    /// A floating-point number.
    Float(f64),
    /// A decimal, as its text (PostgreSQL's NUMERIC, MySQL's DECIMAL).
    Decimal(String),
    /// Text.
    Text(String),
    /// A date and time, in UTC.
    Time(DateTime<Utc>),
    /// Bytes, of a type that holds no text.
    Bytes(Vec<u8>),
}

/// `text` as OneUptime can keep it. PostgreSQL stores no zero character, in a text or in JSON, and
/// refuses the whole row that would hold one.
pub fn storable_text(text: &str) -> String {
    ou_wire::storable_text(text).into_owned()
}

/// `bytes` as the text they are, where a person can read it as one.
pub(crate) fn readable_text(bytes: &[u8]) -> Option<&str> {
    let is_readable = |c: char| !c.is_control() || matches!(c, '\t' | '\n' | '\r');
    let text = std::str::from_utf8(bytes).ok()?;
    text.chars().all(is_readable).then_some(text)
}

/// Bytes as the clients of the databases write them: `0x0A1F`.
fn hexadecimal(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(2 + 2 * bytes.len());
    text.push_str("0x");
    for byte in bytes {
        // A String takes all that is written to it.
        let _ = write!(text, "{byte:02X}");
    }
    text
}

impl Cell {
    /// The cell as text, as `String(value)` writes it, for a person to read and OneUptime to
    /// keep; none for NULL.
    pub fn as_text(&self) -> Option<String> {
        match self {
            Cell::Null => None,
            Cell::Bool(value) => Some(value.to_string()),
            Cell::Int(value) => Some(value.to_string()),
            Cell::UInt(value) => Some(value.to_string()),
            Cell::Float(value) => Some(crate::statements::js_number_text(*value)),
            Cell::Decimal(text) | Cell::Text(text) => Some(storable_text(text)),
            Cell::Time(at) => Some(at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            Cell::Bytes(bytes) => {
                Some(readable_text(bytes).map_or_else(|| hexadecimal(bytes), str::to_string))
            }
        }
    }
}

/// One row: its cells by column name, in the order the statement selected them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    /// The cells, in order.
    pub cells: Vec<(String, Cell)>,
}

impl Row {
    /// The cell named `name`, or NULL.
    pub fn get(&self, name: &str) -> &Cell {
        self.cells
            .iter()
            .find(|(column, _)| column == name)
            .map_or(&Cell::Null, |(_, cell)| cell)
    }

    /// The cells in order (`Object.values(row)`).
    pub fn values(&self) -> impl Iterator<Item = &Cell> {
        self.cells.iter().map(|(_, cell)| cell)
    }
}

/// `readNumber`: a finite number, from a number, a big number or a numeric text.
pub fn read_number(cell: &Cell) -> Option<f64> {
    let number = match cell {
        Cell::Int(value) => *value as f64,
        Cell::UInt(value) => *value as f64,
        Cell::Float(value) => *value,
        Cell::Decimal(text) | Cell::Text(text) if !js_trim(text).is_empty() => {
            js_string_to_number(text)
        }
        _ => f64::NAN,
    };
    number.is_finite().then_some(number)
}

/// `readCount`: a whole, non-negative number, floored.
pub fn read_count(cell: &Cell) -> Option<u64> {
    let number = read_number(cell)?;
    if number < 0.0 {
        return None;
    }
    let floored = number.floor();
    Some(if floored >= u64::MAX as f64 {
        u64::MAX
    } else {
        floored as u64
    })
}

/// `readSegment`: a segment's value as text, `(empty)` for none.
pub fn read_segment(cell: &Cell) -> String {
    let text = cell.as_text().unwrap_or_default();
    let trimmed = js_trim(&text);
    let text = if trimmed.is_empty() {
        EMPTY_SEGMENT
    } else {
        trimmed
    };
    utf16_prefix(text, MAX_SEGMENT_LENGTH).to_string()
}

/// One value a check read.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckValue {
    /// The segment, for a segmented check.
    pub segment: Option<String>,
    /// The value.
    pub value: f64,
}

/// `readCheckRows`: the values in the rows a check's statement returned.
pub fn read_check_rows(check_type: &str, is_segmented: bool, rows: &[Row]) -> Vec<CheckValue> {
    let rows = &rows[..rows.len().min(MAX_SEGMENTS_PER_CHECK)];
    if check_type == CUSTOM_SQL {
        if is_segmented {
            return rows
                .iter()
                .filter_map(|row| {
                    let cells: Vec<&Cell> = row.values().collect();
                    let value = read_number(cells.get(1)?)?;
                    Some(CheckValue {
                        segment: Some(read_segment(cells.first().copied().unwrap_or(&Cell::Null))),
                        value,
                    })
                })
                .collect();
        }
        return rows
            .first()
            .and_then(|row| row.values().find_map(read_number))
            .map(|value| {
                vec![CheckValue {
                    segment: None,
                    value,
                }]
            })
            .unwrap_or_default();
    }
    if is_segmented {
        return rows
            .iter()
            .filter_map(|row| {
                let value = read_number(row.get("value"))?;
                Some(CheckValue {
                    segment: Some(read_segment(row.get("segment"))),
                    value,
                })
            })
            .collect();
    }
    // A percentage of no rows is NULL: nothing to report, not 0.
    rows.first()
        .and_then(|row| read_number(row.get("value")))
        .map(|value| {
            vec![CheckValue {
                segment: None,
                value,
            }]
        })
        .unwrap_or_default()
}

/// `readFreshnessAge`: how long ago a freshness column's newest value was, in whole seconds;
/// none when it says nothing usable. A time in the future is the table changing just now.
pub fn read_freshness_age(cell: &Cell, now: DateTime<Utc>) -> Option<u64> {
    let time_ms = match cell {
        Cell::Time(at) => at.timestamp_millis(),
        Cell::Text(text) | Cell::Decimal(text) if !js_trim(text).is_empty() => js_date_parse(text)?,
        _ => return None,
    };
    let seconds = (now.timestamp_millis() - time_ms).div_euclid(1000);
    Some(u64::try_from(seconds.max(0)).unwrap_or(0))
}

/// `Date.parse` of the texts a database writes a time in: ISO 8601 and SQL's
/// `YYYY-MM-DD HH:MM:SS[.fff]`, read as UTC when it names no zone.
pub fn js_date_parse(text: &str) -> Option<i64> {
    let text = js_trim(text);
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Some(at.timestamp_millis());
    }
    for format in [
        "%Y-%m-%d %H:%M:%S%.f%#z",
        "%Y-%m-%dT%H:%M:%S%.f%#z",
        "%Y-%m-%d %H:%M:%S%#z",
    ] {
        if let Ok(at) = DateTime::parse_from_str(text, format) {
            return Some(at.timestamp_millis());
        }
    }
    for format in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(at) = chrono::NaiveDateTime::parse_from_str(text, format) {
            return Some(at.and_utc().timestamp_millis());
        }
    }
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|at| at.and_utc().timestamp_millis())
}

/// `readPostgresRelationKind`: a PostgreSQL relation's kind code, as a data asset kind.
pub fn read_postgres_relation_kind(relkind: &Cell) -> Option<&'static str> {
    match relkind.as_text().as_deref() {
        Some("r") => Some(asset_kind::TABLE),
        Some("p") => Some(asset_kind::PARTITIONED_TABLE),
        Some("v") => Some(asset_kind::VIEW),
        Some("m") => Some(asset_kind::MATERIALIZED_VIEW),
        Some("f") => Some(asset_kind::FOREIGN_TABLE),
        _ => None,
    }
}

/// `readMySqlTableKind`: SYSTEM VIEW and SEQUENCE are no data.
pub fn read_mysql_table_kind(table_type: &Cell) -> Option<&'static str> {
    match table_type.as_text()?.to_uppercase().as_str() {
        "BASE TABLE" => Some(asset_kind::TABLE),
        "VIEW" => Some(asset_kind::VIEW),
        _ => None,
    }
}

fn read_text(cell: &Cell, max: usize) -> String {
    utf16_prefix(&cell.as_text().unwrap_or_default(), max).to_string()
}

fn read_nullable(cell: &Cell) -> bool {
    match cell {
        Cell::Bool(value) => *value,
        other => js_trim(&other.as_text().unwrap_or_default())
            .to_uppercase()
            .starts_with('Y'),
    }
}

/// One row of a catalog's column list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnRow {
    /// The table's schema.
    pub schema: String,
    /// The table.
    pub table: String,
    /// The column.
    pub column: DatabaseAgentColumn,
}

/// `readDatabaseAgentColumnRow`: none when it names no table or column.
pub fn read_column_row(row: &Row) -> Option<ColumnRow> {
    let schema = read_text(
        row.get("table_schema"),
        DATABASE_AGENT_MAX_IDENTIFIER_LENGTH,
    );
    let table = read_text(row.get("table_name"), DATABASE_AGENT_MAX_IDENTIFIER_LENGTH);
    let name = read_text(row.get("column_name"), MAX_COLUMN_NAME_LENGTH);
    if table.is_empty() || name.is_empty() {
        return None;
    }
    let position = read_count(row.get("ordinal_position"))
        .filter(|p| *p > 0)
        .unwrap_or(1);
    Some(ColumnRow {
        schema,
        table,
        column: DatabaseAgentColumn {
            name,
            data_type: js_trim(&read_text(row.get("data_type"), MAX_COLUMN_TYPE_LENGTH))
                .to_lowercase(),
            is_nullable: read_nullable(row.get("is_nullable")),
            position,
        },
    })
}

/// A table of a catalog read, before its columns are put with it.
pub type RawTable = DatabaseAgentTable;

/// `readPostgresTableRows`: on a replica the counters are the primary's to keep, so they are
/// left unknown.
pub fn read_postgres_table_rows(rows: &[Row], is_replica: bool) -> Vec<RawTable> {
    rows.iter()
        .filter_map(|row| {
            let kind = read_postgres_relation_kind(row.get("relkind"))?;
            let name = read_text(row.get("table_name"), DATABASE_AGENT_MAX_IDENTIFIER_LENGTH);
            if name.is_empty() {
                return None;
            }
            Some(DatabaseAgentTable {
                schema: read_text(
                    row.get("table_schema"),
                    DATABASE_AGENT_MAX_IDENTIFIER_LENGTH,
                ),
                name,
                kind: kind.to_string(),
                estimated_rows: read_count(row.get("estimated_rows")),
                size_in_bytes: read_count(row.get("size_bytes")),
                write_count: if is_replica {
                    None
                } else {
                    read_count(row.get("write_count"))
                },
                seconds_since_change: None,
                read_count: if is_replica {
                    None
                } else {
                    read_count(row.get("read_count"))
                },
                seconds_since_read: None,
                columns: None,
                columns_are_inferred: None,
                is_change_time_from_data: None,
                columns_not_read: None,
                entity_set_name: None,
            })
        })
        .collect()
}

/// A table's write and read counters, from `performance_schema`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    /// Inserts, updates and deletes.
    pub writes: Option<u64>,
    /// Reads.
    pub reads: Option<u64>,
}

/// `readMySqlCounterRows`: by `"schema\0table"`.
pub fn read_mysql_counter_rows(rows: &[Row]) -> HashMap<String, Counters> {
    rows.iter()
        .map(|row| {
            (
                catalog_key(
                    &row.get("table_schema").as_text().unwrap_or_default(),
                    &row.get("table_name").as_text().unwrap_or_default(),
                ),
                Counters {
                    writes: read_count(row.get("write_count")),
                    reads: read_count(row.get("read_count")),
                },
            )
        })
        .collect()
}

/// `readMySqlTableRows`: with the counters `performance_schema` keeps for each.
pub fn read_mysql_table_rows(rows: &[Row], counters: &HashMap<String, Counters>) -> Vec<RawTable> {
    rows.iter()
        .filter_map(|row| {
            let kind = read_mysql_table_kind(row.get("table_type"))?;
            let schema = read_text(
                row.get("table_schema"),
                DATABASE_AGENT_MAX_IDENTIFIER_LENGTH,
            );
            let name = read_text(row.get("table_name"), DATABASE_AGENT_MAX_IDENTIFIER_LENGTH);
            if name.is_empty() {
                return None;
            }
            let is_table = kind == asset_kind::TABLE;
            let counted = counters.get(&catalog_key(&schema, &name));
            Some(DatabaseAgentTable {
                schema,
                name,
                kind: kind.to_string(),
                estimated_rows: if is_table {
                    read_count(row.get("estimated_rows"))
                } else {
                    None
                },
                size_in_bytes: if is_table {
                    read_count(row.get("size_bytes"))
                } else {
                    None
                },
                write_count: counted.and_then(|c| c.writes),
                seconds_since_change: if is_table {
                    read_count(row.get("seconds_since_change"))
                } else {
                    None
                },
                read_count: counted.and_then(|c| c.reads),
                seconds_since_read: None,
                columns: None,
                columns_are_inferred: None,
                is_change_time_from_data: None,
                columns_not_read: None,
                entity_set_name: None,
            })
        })
        .collect()
}

/// `readDatabaseAgentViewLineage`: a view's tables, as edges; a view selecting from itself is
/// none.
pub fn read_view_lineage(rows: &[Row]) -> Vec<DatabaseAgentLineageEdge> {
    rows.iter()
        .filter_map(|row| {
            let max = DATABASE_AGENT_MAX_IDENTIFIER_LENGTH;
            let upstream_schema = read_text(row.get("upstream_schema"), max);
            let upstream_table = read_text(row.get("upstream_table"), max);
            let downstream_schema = read_text(row.get("downstream_schema"), max);
            let downstream_table = read_text(row.get("downstream_table"), max);
            if upstream_table.is_empty()
                || downstream_table.is_empty()
                || (upstream_schema == downstream_schema && upstream_table == downstream_table)
            {
                return None;
            }
            Some(DatabaseAgentLineageEdge {
                source: VIEW_DEFINITION_SOURCE,
                upstream_database: None,
                upstream_schema,
                upstream_table,
                downstream_schema,
                downstream_table,
                seconds_since_seen: None,
                seen_by: None,
            })
        })
        .collect()
}

/// The store's exclusions, lower case.
pub fn read_exclusions(exclusions: &[String]) -> HashSet<String> {
    exclusions
        .iter()
        .map(|exclusion| js_trim(exclusion).to_lowercase())
        .filter(|exclusion| !exclusion.is_empty())
        .collect()
}

/// `isDatabaseAgentTableExcluded`: by its schema, its name, or both.
pub fn is_table_excluded(schema: &str, table: &str, excluded: &HashSet<String>) -> bool {
    let lower_schema = schema.to_lowercase();
    let lower_table = table.to_lowercase();
    excluded.contains(&lower_schema)
        || excluded.contains(&lower_table)
        || excluded.contains(&format!("{lower_schema}.{lower_table}"))
}

/// A catalog read put together.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogTables {
    /// The tables, each with its columns.
    pub tables: Vec<DatabaseAgentTable>,
    /// False when the table list was cut at its limit.
    pub is_complete: bool,
    /// What was left out.
    pub warnings: Vec<String>,
}

/// `assembleDatabaseAgentTables`: each table with its columns, the store's exclusions left out.
/// When the column list was cut at its limit, the last table it reached may have only some of
/// its columns and the ones after it none, so their columns are unknown (none), never an empty
/// list a comparison would read as every column dropped.
pub fn assemble_tables(
    tables: Vec<RawTable>,
    columns: Vec<ColumnRow>,
    max_tables: usize,
    max_columns: usize,
    exclusions: &[String],
    columns_unknown: &HashSet<String>,
) -> CatalogTables {
    let excluded = read_exclusions(exclusions);
    let columns_cut = columns.len() >= max_columns;
    let table_count = tables.len();
    let mut by_table: HashMap<String, Vec<DatabaseAgentColumn>> = HashMap::new();
    let mut last_key: Option<String> = None;
    for raw in columns {
        let key = catalog_key(&raw.schema, &raw.table);
        let list = by_table.entry(key.clone()).or_default();
        if list.len() < MAX_COLUMNS_PER_TABLE {
            list.push(raw.column);
        }
        last_key = Some(key);
    }
    if columns_cut {
        if let Some(key) = last_key {
            by_table.remove(&key);
        }
    }
    let assembled = tables
        .into_iter()
        .filter(|raw| !is_table_excluded(&raw.schema, &raw.name, &excluded))
        .map(|mut raw| {
            let key = catalog_key(&raw.schema, &raw.name);
            raw.columns = match by_table.remove(&key) {
                Some(mut list) => {
                    // `Array.prototype.sort` is stable, as is this.
                    list.sort_by_key(|column| column.position);
                    Some(list)
                }
                None if columns_cut || columns_unknown.contains(&key) => None,
                None => Some(Vec::new()),
            };
            raw
        })
        .collect();
    let mut warnings = Vec::new();
    if table_count >= max_tables {
        warnings.push(format!(
            "Only the first {max_tables} tables were collected; add exclusions to watch the rest."
        ));
    }
    if columns_cut {
        warnings.push(format!(
            "Only the first {max_columns} columns were read; schema changes of the tables after them are not compared."
        ));
    }
    warnings.truncate(DATABASE_AGENT_MAX_WARNINGS);
    CatalogTables {
        tables: assembled,
        is_complete: table_count < max_tables,
        warnings,
    }
}

/// `filterDatabaseAgentLineage`: none with an excluded table at either end.
pub fn filter_lineage(
    edges: Vec<DatabaseAgentLineageEdge>,
    exclusions: &[String],
) -> Vec<DatabaseAgentLineageEdge> {
    let excluded = read_exclusions(exclusions);
    edges
        .into_iter()
        .filter(|edge| {
            !is_table_excluded(&edge.downstream_schema, &edge.downstream_table, &excluded)
                && !is_table_excluded(&edge.upstream_schema, &edge.upstream_table, &excluded)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: &[(&str, Cell)]) -> Row {
        Row {
            cells: cells
                .iter()
                .map(|(name, cell)| ((*name).to_string(), cell.clone()))
                .collect(),
        }
    }

    #[test]
    fn check_rows_are_read_strictly() {
        let value = [row(&[("value", Cell::Decimal("12.50".to_string()))])];
        assert_eq!(
            read_check_rows("Null Percent", false, &value),
            vec![CheckValue {
                segment: None,
                value: 12.5
            }]
        );
        assert!(
            read_check_rows("Null Percent", false, &[row(&[("value", Cell::Null)])]).is_empty()
        );
        let segmented = [
            row(&[("segment", Cell::Null), ("value", Cell::Int(3))]),
            row(&[
                ("segment", Cell::Text(" eu ".to_string())),
                ("value", Cell::Float(1.5)),
            ]),
            row(&[
                ("segment", Cell::Text("us".to_string())),
                ("value", Cell::Text("x".to_string())),
            ]),
        ];
        assert_eq!(
            read_check_rows("Row Count", true, &segmented),
            vec![
                CheckValue {
                    segment: Some(EMPTY_SEGMENT.to_string()),
                    value: 3.0
                },
                CheckValue {
                    segment: Some("eu".to_string()),
                    value: 1.5
                },
            ]
        );
        // Custom SQL: the first number of its first row, whatever the column is called.
        let custom = [row(&[
            ("name", Cell::Text("a".to_string())),
            ("n", Cell::Int(7)),
        ])];
        assert_eq!(
            read_check_rows("Custom SQL", false, &custom),
            vec![CheckValue {
                segment: None,
                value: 7.0
            }]
        );
        assert_eq!(
            read_check_rows("Custom SQL", true, &custom),
            vec![CheckValue {
                segment: Some("a".to_string()),
                value: 7.0
            }]
        );
    }

    #[test]
    fn freshness_reads_times_and_their_texts() -> Result<(), chrono::ParseError> {
        let now = DateTime::parse_from_rfc3339("2026-01-01T00:01:00Z")?.with_timezone(&Utc);
        let then = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")?.with_timezone(&Utc);
        assert_eq!(read_freshness_age(&Cell::Time(then), now), Some(60));
        assert_eq!(
            read_freshness_age(&Cell::Text("2026-01-01 00:00:30".to_string()), now),
            Some(30)
        );
        assert_eq!(
            read_freshness_age(&Cell::Time(now + chrono::Duration::hours(1)), now),
            Some(0)
        );
        assert_eq!(read_freshness_age(&Cell::Int(5), now), None);
        Ok(())
    }

    #[test]
    fn a_catalog_is_assembled_without_its_exclusions() {
        let table = |schema: &str, name: &str| DatabaseAgentTable {
            schema: schema.to_string(),
            name: name.to_string(),
            kind: asset_kind::TABLE.to_string(),
            estimated_rows: None,
            size_in_bytes: None,
            write_count: None,
            seconds_since_change: None,
            read_count: None,
            seconds_since_read: None,
            columns: None,
            columns_are_inferred: None,
            is_change_time_from_data: None,
            columns_not_read: None,
            entity_set_name: None,
        };
        let column = |table: &str, name: &str, position: u64| ColumnRow {
            schema: "public".to_string(),
            table: table.to_string(),
            column: DatabaseAgentColumn {
                name: name.to_string(),
                data_type: "text".to_string(),
                is_nullable: true,
                position,
            },
        };
        let assembled = assemble_tables(
            vec![
                table("public", "a"),
                table("public", "b"),
                table("audit", "c"),
            ],
            vec![
                column("a", "y", 2),
                column("a", "x", 1),
                column("b", "z", 1),
            ],
            10,
            3,
            &["AUDIT".to_string()],
            &HashSet::new(),
        );
        // The column list was cut at 3: b, the last table it reached, is unknown.
        assert_eq!(assembled.tables.len(), 2);
        assert_eq!(
            assembled.tables[0]
                .columns
                .as_ref()
                .map(|c| c.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()),
            Some(vec!["x", "y"])
        );
        assert_eq!(assembled.tables[1].columns, None);
        assert!(assembled.is_complete);
        assert_eq!(assembled.warnings.len(), 1);
    }

    #[test]
    fn cell_conversions_dates_mysql_rows_and_lineage_filtering_cover_all_variants() {
        let ts = DateTime::parse_from_rfc3339("2026-06-15T12:30:00.000Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        assert_eq!(Cell::Null.as_text(), None);
        assert_eq!(Cell::Bool(true).as_text().as_deref(), Some("true"));
        assert_eq!(Cell::Int(-7).as_text().as_deref(), Some("-7"));
        assert_eq!(Cell::UInt(u64::MAX).as_text(), Some(u64::MAX.to_string()));
        assert_eq!(Cell::Float(2.5).as_text().as_deref(), Some("2.5"));
        assert_eq!(
            Cell::Time(ts).as_text().as_deref(),
            Some("2026-06-15T12:30:00.000Z")
        );
        assert_eq!(
            Cell::Bytes(vec![b'o', b'k']).as_text().as_deref(),
            Some("ok")
        );
        // Bytes that are no text are shown as the databases' clients show them, and no text has a
        // zero character: PostgreSQL would refuse the row that keeps it.
        for (bytes, shown) in [
            (vec![0x0b, 0x6b, 0x00, 0x00], "0x0B6B0000"),
            (vec![1], "0x01"),
            (vec![0xff, 0xfe], "0xFFFE"),
            ("a\nb\u{e9}".as_bytes().to_vec(), "a\nb\u{e9}"),
        ] {
            assert_eq!(Cell::Bytes(bytes).as_text().as_deref(), Some(shown));
        }
        let broken_off = Cell::Text("north\0".to_string());
        assert_eq!(broken_off.as_text().as_deref(), Some("north\u{FFFD}"));
        assert_eq!(read_segment(&broken_off), "north\u{FFFD}");
        assert_eq!(read_number(&Cell::UInt(42)), Some(42.0));
        assert_eq!(read_count(&Cell::Int(-1)), None);
        assert_eq!(read_count(&Cell::Float(1e30)), Some(u64::MAX));

        assert_eq!(
            js_date_parse("2026-06-15T12:30:00Z"),
            Some(ts.timestamp_millis())
        );
        assert!(js_date_parse("2026-06-15 12:30:00+0200").is_some());
        assert!(js_date_parse("2026-06-15 12:30:00").is_some());
        assert!(js_date_parse("2026-06-15").is_some());
        assert_eq!(js_date_parse("not-a-date"), None);

        assert_eq!(
            read_postgres_relation_kind(&Cell::Text("r".to_string())),
            Some(asset_kind::TABLE)
        );
        assert_eq!(
            read_postgres_relation_kind(&Cell::Text("p".to_string())),
            Some(asset_kind::PARTITIONED_TABLE)
        );
        assert_eq!(
            read_postgres_relation_kind(&Cell::Text("v".to_string())),
            Some(asset_kind::VIEW)
        );
        assert_eq!(
            read_postgres_relation_kind(&Cell::Text("m".to_string())),
            Some(asset_kind::MATERIALIZED_VIEW)
        );
        assert_eq!(
            read_postgres_relation_kind(&Cell::Text("f".to_string())),
            Some(asset_kind::FOREIGN_TABLE)
        );
        assert_eq!(
            read_postgres_relation_kind(&Cell::Text("x".to_string())),
            None
        );

        assert_eq!(
            read_mysql_table_kind(&Cell::Text("BASE TABLE".to_string())),
            Some(asset_kind::TABLE)
        );
        assert_eq!(
            read_mysql_table_kind(&Cell::Text("VIEW".to_string())),
            Some(asset_kind::VIEW)
        );
        assert_eq!(
            read_mysql_table_kind(&Cell::Text("SYSTEM VIEW".to_string())),
            None
        );

        let missing_col = row(&[("table_name", Cell::Text("orders".to_string()))]);
        assert!(read_column_row(&missing_col).is_none());
        let valid_col = row(&[
            ("table_schema", Cell::Text("app".to_string())),
            ("table_name", Cell::Text("orders".to_string())),
            ("column_name", Cell::Text("id".to_string())),
            ("data_type", Cell::Text(" INT ".to_string())),
            ("is_nullable", Cell::Text("YES".to_string())),
            ("ordinal_position", Cell::Int(1)),
        ]);
        let col = read_column_row(&valid_col);
        assert!(col.as_ref().is_some_and(|c| c.column.is_nullable));
        let bool_col = row(&[
            ("table_schema", Cell::Text("app".to_string())),
            ("table_name", Cell::Text("orders".to_string())),
            ("column_name", Cell::Text("flag".to_string())),
            ("data_type", Cell::Text("bool".to_string())),
            ("is_nullable", Cell::Bool(false)),
            ("ordinal_position", Cell::Int(2)),
        ]);
        assert!(read_column_row(&bool_col).is_some_and(|c| !c.column.is_nullable));

        let pg_rows = vec![
            row(&[
                ("relkind", Cell::Text("r".to_string())),
                ("table_schema", Cell::Text("public".to_string())),
                ("table_name", Cell::Text("orders".to_string())),
                ("estimated_rows", Cell::Int(10)),
                ("size_bytes", Cell::Int(4096)),
                ("write_count", Cell::Int(5)),
                ("read_count", Cell::Int(20)),
            ]),
            row(&[
                ("relkind", Cell::Text("r".to_string())),
                ("table_schema", Cell::Text("public".to_string())),
                ("table_name", Cell::Text(String::new())),
            ]),
        ];
        let replica = read_postgres_table_rows(&pg_rows, true);
        assert_eq!(replica.len(), 1);
        assert_eq!(replica[0].write_count, None);
        assert_eq!(replica[0].read_count, None);
        let primary = read_postgres_table_rows(&pg_rows, false);
        assert_eq!(primary[0].write_count, Some(5));
        assert_eq!(primary[0].read_count, Some(20));

        let counters = read_mysql_counter_rows(&[row(&[
            ("table_schema", Cell::Text("app".to_string())),
            ("table_name", Cell::Text("orders".to_string())),
            ("write_count", Cell::Int(12)),
            ("read_count", Cell::Int(34)),
        ])]);
        let mysql_tables = read_mysql_table_rows(
            &[
                row(&[
                    ("table_type", Cell::Text("BASE TABLE".to_string())),
                    ("table_schema", Cell::Text("app".to_string())),
                    ("table_name", Cell::Text("orders".to_string())),
                    ("estimated_rows", Cell::Int(99)),
                    ("size_bytes", Cell::Int(8192)),
                    ("seconds_since_change", Cell::Int(60)),
                ]),
                row(&[
                    ("table_type", Cell::Text("VIEW".to_string())),
                    ("table_schema", Cell::Text("app".to_string())),
                    ("table_name", Cell::Text("orders_v".to_string())),
                    ("estimated_rows", Cell::Int(99)),
                    ("size_bytes", Cell::Int(8192)),
                    ("seconds_since_change", Cell::Int(60)),
                ]),
                row(&[
                    ("table_type", Cell::Text("BASE TABLE".to_string())),
                    ("table_schema", Cell::Text("app".to_string())),
                    ("table_name", Cell::Text(String::new())),
                ]),
            ],
            &counters,
        );
        assert_eq!(mysql_tables.len(), 2);
        assert_eq!(mysql_tables[0].write_count, Some(12));
        assert_eq!(mysql_tables[0].read_count, Some(34));
        assert_eq!(mysql_tables[0].seconds_since_change, Some(60));
        assert_eq!(mysql_tables[1].estimated_rows, None);
        assert_eq!(mysql_tables[1].size_in_bytes, None);
        assert_eq!(mysql_tables[1].seconds_since_change, None);

        let edges = read_view_lineage(&[
            row(&[
                ("upstream_schema", Cell::Text("app".to_string())),
                ("upstream_table", Cell::Text("orders".to_string())),
                ("downstream_schema", Cell::Text("app".to_string())),
                ("downstream_table", Cell::Text("orders_v".to_string())),
            ]),
            // Self-reference is dropped.
            row(&[
                ("upstream_schema", Cell::Text("app".to_string())),
                ("upstream_table", Cell::Text("orders_v".to_string())),
                ("downstream_schema", Cell::Text("app".to_string())),
                ("downstream_table", Cell::Text("orders_v".to_string())),
            ]),
            row(&[
                ("upstream_schema", Cell::Text("audit".to_string())),
                ("upstream_table", Cell::Text("log".to_string())),
                ("downstream_schema", Cell::Text("app".to_string())),
                ("downstream_table", Cell::Text("audit_v".to_string())),
            ]),
        ]);
        assert_eq!(edges.len(), 2);
        let filtered = filter_lineage(edges, &["audit".to_string()]);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].downstream_table, "orders_v");

        // Table cap warning and unknown columns path.
        let mut unknown = HashSet::new();
        unknown.insert(catalog_key("app", "orders"));
        let cut_tables = assemble_tables(mysql_tables, Vec::new(), 2, 100, &[], &unknown);
        assert!(!cut_tables.is_complete);
        assert_eq!(cut_tables.tables[0].columns, None);
        assert_eq!(cut_tables.tables[1].columns, Some(Vec::new()));
        assert_eq!(cut_tables.warnings.len(), 1);
    }
}
