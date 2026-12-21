//! A database the customer runs, sampled for sensitive data (Node's `Content/DatabaseSampler.ts`
//! and the field half of `Content/ContentClassifier.ts`, at `9d77202ce4e`).
//!
//! Its base tables are listed, the ones it may read chosen - those with rows first - and of each
//! a bounded sample of rows read as text, every statement in a read-only transaction with a time
//! limit of its own. A large PostgreSQL table is sampled from random pages rather than read from
//! its start. The columns are classified by their names and values: what is kept is where data
//! was found, how much, and masked samples - never a value. Columns that cannot hold readable
//! data (bytes, flags, ids, shapes) are skipped, and so is what the store's exclusions name.

use super::model_files::recognize_fields_async;
use super::setup::ScanSetup;
use super::sql_server::SqlServerSession;
use crate::data_observability::collection::ApprovedHosts;
use crate::data_observability::table_health::{
    connection_secrets, open_session, sanitize_error_message,
};
use chrono::Utc;
use ou_data_classifier::content_fields::{
    classify_collected_fields, DataStoreLocationKind, FieldsScan, LocationFindings,
};
use ou_data_classifier::field_classifier::ModelRecognitions;
use ou_data_classifier::field_collector::CollectedField;
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::js::JsString;
use ou_data_classifier::ner_model::{
    get_model_warnings, read_model_resume_at, rotate_for_model, with_model_resume_at,
    ModelTurnTracker, CONTENT_STORE_KEY,
};
use ou_data_classifier::shadow_count::{merge_shadow_counts, ShadowCounts};
use ou_data_classifier::unplaced_fields::{UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN};
use ou_data_classifier::FieldValue;
use ou_database_agent::session::{Param, ReadOnlySession};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};

/// The most characters of one value the database sends.
pub(super) const MAX_VALUE_LENGTH: usize = 2_048;
/// The most values read from one table: rows times columns.
const MAX_CELLS_PER_TABLE: usize = 50_000;
/// The most columns of one table read.
const MAX_COLUMNS_PER_TABLE: usize = 250;
/// Tables listed for each one the scan may read, to choose from.
const TABLE_LISTING_FACTOR: usize = 5;
const MAX_LISTED_TABLES: usize = 25_000;
/// A table this much larger than the sample is sampled, not read from its start.
const TABLESAMPLE_FACTOR: i64 = 20;
/// Statements that failed one after another before the scan gives up.
const MAX_CONSECUTIVE_FAILURES: usize = 5;
const MAX_WARNINGS: usize = 50;
const MAX_PLAINTEXT_PASSWORD_FIELDS: usize = 50;
/// The most entries a scan's read log keeps.
const MAX_READ_LOG_ENTRIES: usize = 200;
/// The types whose columns are not read.
const SKIPPED_TYPES: [&str; 38] = [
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

/// A base table, with how many rows its statistics say it has; -1 when they do not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Table {
    pub(super) schema: String,
    pub(super) name: String,
    pub(super) estimated_rows: i64,
}

impl Table {
    fn qualified(&self) -> String {
        format!("{}.{}", self.schema, self.name)
    }
}

/// A column, with its type in lower case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Column {
    pub(super) name: String,
    pub(super) data_type: String,
}

/// What a content scan read and found (`ContentScanResult`).
#[derive(Debug, Clone, Default)]
pub struct ContentScanResult {
    /// Where sensitive data was found.
    pub locations: Vec<LocationFindings>,
    /// The tables read, by name.
    pub read_log: Vec<String>,
    /// How many tables were read.
    pub objects_read: u64,
    /// How many rows.
    pub rows_read: u64,
    /// How many characters of their values.
    pub bytes_read: u64,
    /// What the scan could not do, in words the store's page knows.
    pub warnings: Vec<String>,
    /// The fingerprints of what was found, by data type.
    pub fingerprints: BTreeMap<String, Vec<u16>>,
    /// Password fields whose values are not password hashes.
    pub plaintext_password_fields: Vec<String>,
    /// Rows with at least one sensitive value, scaled to the store.
    pub estimated_records: Option<i64>,
    /// Whether everything that should have been read was.
    pub is_complete: bool,
    /// Per-store scan state carried into the next scan (for example, `metricRotationCursor`).
    pub next_state: Option<Map<String, Value>>,
    /// Posture facts read during the content scan (for self-managed Elasticsearch/OpenSearch).
    pub posture: Option<Map<String, Value>>,
    /// Fields the scan could not place, described by name and value shapes (`unplacedFields`).
    pub unplaced_fields: Vec<UnplacedField>,
    /// Counts from drafts proven in shadow during this scan (`shadowCounts`).
    pub shadow_counts: ShadowCounts,
}

/// One connection to a database, of any engine a worker samples.
enum Session {
    Sql(ReadOnlySession),
    SqlServer(Box<SqlServerSession>),
}

fn quote(name: &str, mark: char) -> Result<String, String> {
    if name.is_empty() || name.encode_utf16().count() > 1_024 || name.contains('\0') {
        return Err("A table or column name could not be quoted safely.".to_string());
    }
    let doubled: String = name
        .chars()
        .flat_map(|c| std::iter::repeat_n(c, if c == mark { 2 } else { 1 }))
        .collect();
    Ok(format!("{mark}{doubled}{mark}"))
}

const POSTGRES_TABLES: &str = r"SELECT t.table_schema::text AS table_schema, t.table_name::text AS table_name,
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
  AND t.table_schema NOT LIKE 'pg\_toast%'
  AND t.table_schema NOT LIKE 'pg\_temp\_%'
  AND NOT c.relispartition
ORDER BY t.table_schema, t.table_name
LIMIT $1";

const POSTGRES_COLUMNS: &str =
    "SELECT column_name::text AS column_name, data_type::text AS data_type
FROM information_schema.columns
WHERE table_schema = $1 AND table_name = $2
ORDER BY ordinal_position
LIMIT 500";

const MYSQL_TABLES: &str =
    "SELECT TABLE_SCHEMA AS table_schema, TABLE_NAME AS table_name, TABLE_ROWS AS estimated_rows
FROM information_schema.TABLES
WHERE TABLE_TYPE = 'BASE TABLE'
  AND TABLE_SCHEMA NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')
  AND (DATABASE() IS NULL OR TABLE_SCHEMA = DATABASE())
ORDER BY TABLE_SCHEMA, TABLE_NAME
LIMIT ?";

const MYSQL_COLUMNS: &str = "SELECT COLUMN_NAME AS column_name, DATA_TYPE AS data_type
FROM information_schema.COLUMNS
WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?
ORDER BY ORDINAL_POSITION
LIMIT 500";

impl Session {
    /// A session of the store: PostgreSQL, MySQL and SQL Server at the addresses the egress guard
    /// approved (`approved`), never by the host names again.
    async fn open(
        engine: &str,
        connection_string: &str,
        approved: &ApprovedHosts,
    ) -> Result<Self, String> {
        if engine == "sqlserver" {
            return SqlServerSession::open(connection_string, approved)
                .await
                .map(|session| Self::SqlServer(Box::new(session)));
        }
        open_session(engine, connection_string, approved)
            .await
            .map(Self::Sql)
            .map_err(|error| error.0)
    }

    async fn close(self) {
        match self {
            Self::Sql(session) => session.close().await,
            Self::SqlServer(session) => session.close().await,
        }
    }

    /// The base tables the login can see, system schemas left out.
    async fn tables(&mut self, limit: usize) -> Result<Vec<Table>, String> {
        let session = match self {
            Self::Sql(session) => session,
            Self::SqlServer(session) => return session.tables(limit).await,
        };
        let sql = match session.engine() {
            ou_database_agent::work::DatabaseAgentEngine::Postgresql => POSTGRES_TABLES,
            ou_database_agent::work::DatabaseAgentEngine::Mysql => MYSQL_TABLES,
        };
        let limit = Param::Int(i64::try_from(limit).unwrap_or(i64::MAX));
        let rows = session.rows(sql, &[limit]).await.map_err(|error| error.0)?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                Some(Table {
                    schema: row
                        .get("table_schema")
                        .as_text()
                        .filter(|text| !text.is_empty())?,
                    name: row
                        .get("table_name")
                        .as_text()
                        .filter(|text| !text.is_empty())?,
                    estimated_rows: row
                        .get("estimated_rows")
                        .as_text()
                        .and_then(|rows| rows.parse().ok())
                        .unwrap_or(-1),
                })
            })
            .collect())
    }

    async fn columns(&mut self, table: &Table) -> Result<Vec<Column>, String> {
        let session = match self {
            Self::Sql(session) => session,
            Self::SqlServer(session) => return session.columns(table).await,
        };
        let sql = match session.engine() {
            ou_database_agent::work::DatabaseAgentEngine::Postgresql => POSTGRES_COLUMNS,
            ou_database_agent::work::DatabaseAgentEngine::Mysql => MYSQL_COLUMNS,
        };
        let of_table = [
            Param::Text(table.schema.clone()),
            Param::Text(table.name.clone()),
        ];
        let rows = session
            .rows(sql, &of_table)
            .await
            .map_err(|error| error.0)?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                Some(Column {
                    name: row
                        .get("column_name")
                        .as_text()
                        .filter(|text| !text.is_empty())?,
                    data_type: row
                        .get("data_type")
                        .as_text()
                        .unwrap_or_default()
                        .to_lowercase(),
                })
            })
            .collect())
    }

    /// Rows of the given columns, each value as text, none for a null.
    async fn sample(
        &mut self,
        table: &Table,
        columns: &[Column],
        rows: usize,
    ) -> Result<Vec<Vec<Option<String>>>, String> {
        let session = match self {
            Self::Sql(session) => session,
            Self::SqlServer(session) => return session.sample(table, columns, rows).await,
        };
        let limit = rows.max(1);
        let is_postgres =
            session.engine() == ou_database_agent::work::DatabaseAgentEngine::Postgresql;
        let (mark, text_type) = if is_postgres {
            ('"', "text")
        } else {
            ('`', "CHAR")
        };
        let select = columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                Ok(format!(
                    "LEFT(CAST({} AS {text_type}), {MAX_VALUE_LENGTH}) AS {mark}c{index}{mark}",
                    quote(&column.name, mark)?
                ))
            })
            .collect::<Result<Vec<_>, String>>()?
            .join(", ");
        let from = format!(
            "{}.{}",
            quote(&table.schema, mark)?,
            quote(&table.name, mark)?
        );
        let whole = i64::try_from(limit).unwrap_or(i64::MAX);
        if is_postgres && table.estimated_rows > whole.saturating_mul(TABLESAMPLE_FACTOR) {
            // Random pages for about four times the rows wanted.
            let percent =
                (whole as f64 * 4.0 / table.estimated_rows as f64 * 100.0).clamp(0.0001, 100.0);
            let sampled = read_rows(
                session,
                &format!(
                    "SELECT {select} FROM {from} TABLESAMPLE SYSTEM ({percent:.4}) LIMIT {limit}"
                ),
                columns.len(),
            )
            .await?;
            // Statistics can be stale: too few rows came back, so read the start.
            if sampled.len() >= limit.div_ceil(2) {
                return Ok(sampled);
            }
        }
        read_rows(
            session,
            &format!("SELECT {select} FROM {from} LIMIT {limit}"),
            columns.len(),
        )
        .await
    }
}

async fn read_rows(
    session: &mut ReadOnlySession,
    sql: &str,
    columns: usize,
) -> Result<Vec<Vec<Option<String>>>, String> {
    let rows = session.rows(sql, &[]).await.map_err(|error| error.0)?;
    Ok(rows
        .iter()
        .map(|row| {
            (0..columns)
                .map(|index| row.get(&format!("c{index}")).as_text())
                .collect()
        })
        .collect())
}

/// What a store leaves out of its scans: a schema, a table, or a column, by name.
struct Exclusions(HashSet<String>);

impl Exclusions {
    fn read(exclusions: &[String]) -> Self {
        Self(
            exclusions
                .iter()
                .map(|exclusion| exclusion.trim().to_lowercase())
                .filter(|exclusion| !exclusion.is_empty())
                .collect(),
        )
    }

    fn holds_table(&self, table: &Table) -> bool {
        let (schema, name) = (table.schema.to_lowercase(), table.name.to_lowercase());
        self.0.contains(&format!("{schema}.{name}"))
            || self.0.contains(&schema)
            || self.0.contains(&name)
    }

    fn holds_column(&self, table: &Table, column: &Column) -> bool {
        let (schema, name) = (table.schema.to_lowercase(), table.name.to_lowercase());
        let column = column.name.to_lowercase();
        self.0.contains(&format!("{schema}.{name}.{column}"))
            || self.0.contains(&format!("{name}.{column}"))
    }
}

/// The tables read, those with rows first, and how many there are to read (`chooseTables`).
fn choose_tables(listed: Vec<Table>, excluded: &Exclusions, max: usize) -> (Vec<Table>, usize) {
    let mut eligible: Vec<Table> = listed
        .into_iter()
        .filter(|table| !excluded.holds_table(table))
        .collect();
    let count = eligible.len();
    eligible.sort_by_key(|table| table.estimated_rows == 0);
    eligible.truncate(max);
    (eligible, count)
}

fn warn(warnings: &mut Vec<String>, message: String) {
    if warnings.len() < MAX_WARNINGS && !warnings.contains(&message) {
        warnings.push(message);
    }
}

/// Samples one database (`sampleDatabase`). Fails when it cannot be connected to at all; anything
/// else that goes wrong is a warning of a scan that is not complete.
pub async fn sample_database(
    engine: &str,
    connection_string: &str,
    approved: &ApprovedHosts,
    exclusions: &[String],
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
) -> Result<ContentScanResult, String> {
    let secrets = connection_secrets(connection_string);
    let limits = setup.limits;
    let mut result = ContentScanResult {
        is_complete: true,
        ..ContentScanResult::default()
    };
    // No time left: not even a connection is made.
    if Utc::now() >= limits.deadline {
        result.is_complete = false;
        result.warnings =
            vec!["The scan reached its time limit before it could connect.".to_string()];
        return Ok(result);
    }
    let mut session = Session::open(engine, connection_string, approved)
        .await
        .map_err(|error| {
            format!(
                "Could not connect to the database: {}",
                sanitize_error_message(&error, &secrets)
            )
        })?;
    let wanted = (limits.max_tables.max(1) * TABLE_LISTING_FACTOR).min(MAX_LISTED_TABLES);
    match session.tables(wanted).await {
        Ok(listed) => {
            let excluded = Exclusions::read(exclusions);
            sample_tables(
                &mut session,
                listed,
                &excluded,
                previous_state,
                setup,
                &secrets,
                &mut result,
            )
            .await;
        }
        Err(error) => {
            result.is_complete = false;
            result.warnings = vec![format!(
                "Could not list the tables: {}",
                sanitize_error_message(&error, &secrets)
            )];
        }
    }
    session.close().await;
    Ok(result)
}

async fn sample_tables(
    session: &mut Session,
    listed: Vec<Table>,
    excluded: &Exclusions,
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
    secrets: &[String],
    result: &mut ContentScanResult,
) {
    let limits = setup.limits;
    let (mut chosen, eligible) = choose_tables(listed, excluded, limits.max_tables);
    let prev_val = previous_state.cloned().map(Value::Object);
    let resume_at = read_model_resume_at(prev_val.as_ref());
    let mut turn = ModelTurnTracker::new(setup.model.as_ref(), resume_at.clone());
    if turn.is_turning() {
        let names: Vec<String> = chosen.iter().map(Table::qualified).collect();
        let indexed: Vec<(usize, String)> = names.into_iter().enumerate().collect();
        let rotated = rotate_for_model(&indexed, |(_, name)| name.as_str(), resume_at.as_deref());
        let original = chosen;
        chosen = rotated
            .into_iter()
            .filter_map(|(i, _)| original.get(i).cloned())
            .collect();
    }
    if eligible > chosen.len() {
        result.is_complete = false;
        warn(
            &mut result.warnings,
            format!(
                "{} tables were not sampled: the scan reads at most {} tables.",
                eligible - chosen.len(),
                limits.max_tables
            ),
        );
    }
    let mut fingerprints = FingerprintAccumulator::new(&setup.fingerprint_key);
    let mut estimated_records = 0.0;
    let mut consecutive_failures = 0;
    let table_names: Vec<String> = chosen.iter().map(Table::qualified).collect();
    for (idx, table) in chosen.iter().enumerate() {
        let stopped = if Utc::now() >= limits.deadline {
            Some(format!(
                "The scan reached its time limit after {} of {} tables.",
                result.objects_read,
                chosen.len()
            ))
        } else if result.bytes_read >= limits.max_bytes_total {
            Some(format!(
                "The scan read its {} bytes after {} of {} tables.",
                limits.max_bytes_total,
                result.objects_read,
                chosen.len()
            ))
        } else if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
            Some(format!(
                "The scan stopped after {MAX_CONSECUTIVE_FAILURES} tables in a row could not be read."
            ))
        } else {
            None
        };
        if let Some(why) = stopped {
            turn.not_reached(&table_names[idx]);
            result.is_complete = false;
            warn(&mut result.warnings, why);
            break;
        }
        let next_name = if table_names.len() > 1 {
            table_names
                .get((idx + 1) % table_names.len())
                .map(String::as_str)
        } else {
            None
        };
        match read_table(session, table, excluded, limits.max_rows_per_table).await {
            Ok(read) => {
                consecutive_failures = 0;
                let Some((columns, rows)) = read else {
                    continue;
                };
                let records = note_table(
                    table,
                    next_name,
                    &columns,
                    &rows,
                    setup,
                    &mut turn,
                    &mut fingerprints,
                    result,
                )
                .await;
                estimated_records += records;
            }
            Err(error) => {
                consecutive_failures += 1;
                result.is_complete = false;
                warn(
                    &mut result.warnings,
                    format!(
                        "Could not sample {}: {}",
                        table.qualified(),
                        sanitize_error_message(&error, secrets)
                    ),
                );
            }
        }
    }
    for warning in get_model_warnings(setup.model.as_ref(), CONTENT_STORE_KEY) {
        warn(&mut result.warnings, warning);
    }
    if turn.is_turning() || previous_state.is_some() {
        let next_val = with_model_resume_at(prev_val.as_ref(), turn.next_resume_at().as_deref());
        if let Value::Object(map) = next_val {
            result.next_state = Some(map);
        }
    }
    result.fingerprints = fingerprints.fingerprints();
    result.estimated_records = (result.objects_read > 0).then(|| estimated_records.round() as i64);
}

type SampledRows = Vec<Vec<Option<String>>>;

/// A table's readable columns and a sample of its rows; none when it has no readable column.
async fn read_table(
    session: &mut Session,
    table: &Table,
    excluded: &Exclusions,
    max_rows: usize,
) -> Result<Option<(Vec<Column>, SampledRows)>, String> {
    let columns: Vec<Column> = session
        .columns(table)
        .await?
        .into_iter()
        .filter(|column| {
            !SKIPPED_TYPES.contains(&column.data_type.as_str())
                && !excluded.holds_column(table, column)
        })
        .take(MAX_COLUMNS_PER_TABLE)
        .collect();
    if columns.is_empty() {
        return Ok(None);
    }
    let rows_wanted = max_rows.min(MAX_CELLS_PER_TABLE / columns.len()).max(1);
    let rows = session.sample(table, &columns, rows_wanted).await?;
    Ok(Some((columns, rows)))
}

/// Takes in a table's sample: what was read of it, and what its columns hold. Returns how many of
/// its rows hold sensitive data, scaled from the sample to the table.
#[allow(clippy::too_many_arguments)]
async fn note_table(
    table: &Table,
    next_table: Option<&str>,
    columns: &[Column],
    rows: &SampledRows,
    setup: &ScanSetup,
    turn: &mut ModelTurnTracker,
    fingerprints: &mut FingerprintAccumulator,
    result: &mut ContentScanResult,
) -> f64 {
    let name = table.qualified();
    result.objects_read += 1;
    result.rows_read += rows.len() as u64;
    if result.read_log.len() < MAX_READ_LOG_ENTRIES {
        result.read_log.push(name.clone());
    }
    let fields: Vec<CollectedField> = columns
        .iter()
        .enumerate()
        .map(|(index, column)| CollectedField {
            path: JsString::from(format!("{name}.{}", column.name).as_str()),
            values: rows
                .iter()
                .map(|row| match row.get(index).and_then(Option::as_deref) {
                    Some(text) => {
                        result.bytes_read += text.encode_utf16().count() as u64;
                        FieldValue::from(text)
                    }
                    None => FieldValue::Null,
                })
                .collect(),
        })
        .collect();
    if rows.is_empty() {
        return 0.0;
    }
    let recognitions = if setup.model.is_some() {
        turn.begin();
        let owned_fields: Vec<(String, Vec<FieldValue>, bool)> = fields
            .iter()
            .map(|f| (f.path.to_string(), f.values.clone(), false))
            .collect();
        let found =
            recognize_fields_async(setup.model.as_ref(), CONTENT_STORE_KEY, owned_fields).await;
        turn.end(&name, next_table);
        found
    } else {
        None
    };
    let mut scan = FieldsScan::new(&setup.scanner, DataStoreLocationKind::Column);
    scan.recognitions = recognitions.as_ref().map(|r| r as &dyn ModelRecognitions);
    scan.shadow_detectors = &setup.shadow_detectors;
    let classified = classify_collected_fields(&fields, &scan, fingerprints);
    result.locations.extend(classified.locations);
    let unplaced_room = MAX_UNPLACED_FIELDS_PER_SCAN.saturating_sub(result.unplaced_fields.len());
    result
        .unplaced_fields
        .extend(classified.unplaced_fields.into_iter().take(unplaced_room));
    if !setup.shadow_detectors.is_empty() {
        merge_shadow_counts(&mut result.shadow_counts, &classified.shadow_counts, "");
    }
    let room = MAX_PLAINTEXT_PASSWORD_FIELDS.saturating_sub(result.plaintext_password_fields.len());
    result
        .plaintext_password_fields
        .extend(classified.plaintext_password_fields.into_iter().take(room));
    let table_rows = table
        .estimated_rows
        .max(i64::try_from(rows.len()).unwrap_or(i64::MAX));
    classified.sensitive_share * table_rows as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(schema: &str, name: &str, rows: i64) -> Table {
        Table {
            schema: schema.to_string(),
            name: name.to_string(),
            estimated_rows: rows,
        }
    }

    #[test]
    fn names_are_quoted_by_doubling_the_mark() {
        assert_eq!(
            quote("weird\"name", '"').as_deref(),
            Ok("\"weird\"\"name\"")
        );
        assert_eq!(quote("a`b", '`').as_deref(), Ok("`a``b`"));
        assert!(quote("", '"').is_err());
        assert!(quote("a\0b", '"').is_err());
    }

    #[test]
    fn tables_with_rows_are_read_first_and_excluded_ones_never() {
        let excluded = Exclusions::read(&[
            " Audit ".to_string(),
            "public.Sessions".to_string(),
            "orders.card".to_string(),
        ]);
        let listed = vec![
            table("public", "empty", 0),
            table("public", "orders", 10),
            table("public", "sessions", 10),
            table("audit", "events", 10),
            table("public", "unknown", -1),
        ];
        let (chosen, eligible) = choose_tables(listed, &excluded, 2);
        assert_eq!(eligible, 3);
        assert_eq!(
            chosen.iter().map(Table::qualified).collect::<Vec<_>>(),
            vec!["public.orders", "public.unknown"]
        );
        let column = |name: &str| Column {
            name: name.to_string(),
            data_type: "text".to_string(),
        };
        assert!(excluded.holds_column(&table("public", "orders", 1), &column("Card")));
        assert!(!excluded.holds_column(&table("public", "orders", 1), &column("email")));
    }
}
