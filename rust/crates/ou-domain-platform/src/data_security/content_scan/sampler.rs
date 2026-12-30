//! A database the customer runs, sampled for sensitive data (Node's `Content/DatabaseSampler.ts`
//! and the field half of `Content/ContentClassifier.ts`, at `9d77202ce4e`).
//!
//! Its base tables are listed, the ones it may read chosen - those with rows first - and of each
//! a bounded sample of rows read as text, every statement in a read-only transaction with a time
//! limit of its own. A large PostgreSQL table is sampled from random pages rather than read from
//! its start. The columns are classified by their names and values: what is kept is where data
//! was found, how much, and masked samples - never a value. Columns that cannot hold readable
//! data (bytes, flags, ids, shapes) are skipped, and so is what the store's exclusions name.
//!
//! Which tables a scan reads, in what order, where it ends and what it makes of them is the same
//! for every store that has tables ([`sample_tables`]); how one lists and reads them is its own
//! ([`TableStore`]).

use super::findings::password_fields_of;
use super::model_files::recognize_fields_async;
use super::setup::{ScanLimits, ScanSetup};
use super::sql_server::SqlServerSession;
use crate::data_observability::collection::ApprovedHosts;
use crate::data_observability::table_health::open_session;
use async_trait::async_trait;
use chrono::Utc;
use ou_data_classifier::content_fields::{
    classify_collected_fields, DataStoreLocationKind, FieldsScan, LocationFindings,
};
use ou_data_classifier::field_classifier::ModelRecognitions;
use ou_data_classifier::field_collector::CollectedField;
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::js::JsString;
use ou_data_classifier::ner_model::{get_model_warnings, ScanPlaces, ScanTurns, CONTENT_STORE_KEY};
use ou_data_classifier::password_hashes::{
    keep_unread_password_fields, MAX_PLAINTEXT_PASSWORD_FIELDS,
};
use ou_data_classifier::shadow_count::{merge_shadow_counts, ShadowCounts};
use ou_data_classifier::unplaced_fields::{UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN};
use ou_data_classifier::FieldValue;
use ou_data_source_reader::secrets::{connection_secrets, sanitize_error_message};
use ou_database_agent::session::{Param, ReadOnlySession};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};

/// The most characters of one value the database sends.
pub(super) const MAX_VALUE_LENGTH: usize = 2_048;
/// The most values read from one table: rows times columns.
pub(super) const MAX_CELLS_PER_TABLE: usize = 50_000;
/// The most columns of one table read.
const MAX_COLUMNS_PER_TABLE: usize = 250;
const MAX_LISTED_TABLES: usize = 25_000;
/// A table this much larger than the sample is sampled, not read from its start.
const TABLESAMPLE_FACTOR: i64 = 20;
/// Statements that failed one after another before the scan gives up.
const MAX_CONSECUTIVE_FAILURES: usize = 5;
const MAX_WARNINGS: usize = 50;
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

/// What a store gave of one of its tables.
#[derive(Debug)]
pub(super) struct TableSample {
    /// Its columns with their values, each under the table's name.
    pub(super) fields: Vec<CollectedField>,
    /// How many rows were read.
    pub(super) rows: usize,
    /// How many characters of their values.
    pub(super) characters: u64,
    /// How many rows the table has, as far as is known.
    pub(super) table_rows: i64,
    /// Whether the scan's time or its bytes ended before the sample did.
    pub(super) is_cut: bool,
}

/// Why a table was not read.
#[derive(Debug)]
pub(super) enum NotRead {
    /// What went wrong, in words the store's page knows.
    Failed(String),
    /// The scan's time was over.
    OutOfTime,
    /// The store lets this server in no more: nothing else of it can be read.
    Refused(String),
}

/// A store with tables that are sampled one after another.
#[async_trait]
pub(super) trait TableStore: Send {
    /// What one of its tables is called.
    fn name_of(&self, table: &Table) -> String;

    /// A sample of a table's columns, within what is `left` of the scan's limits; none when it
    /// has no column that may be read.
    async fn sample(
        &mut self,
        table: &Table,
        excluded: &Exclusions,
        left: &ScanLimits,
    ) -> Result<Option<TableSample>, NotRead>;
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
    /// The store's password fields whose values are not password hashes: those this scan found, and
    /// those that earlier ones found in what it did not read.
    pub plaintext_password_fields: Vec<String>,
    /// How many rows, documents or records hold sensitive data, scaled from what was read, in each
    /// table, index or path pattern that was read, and in those whose files have not changed since.
    pub sensitive_records: BTreeMap<String, i64>,
    /// How many the store holds, as an older probe says it: scaled from all that was read.
    pub estimated_records: Option<i64>,
    /// Whether the store holds files that were not read though nothing went wrong: they have not
    /// changed since an earlier scan read them, or came after the end of a list.
    pub has_unread: bool,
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

impl ContentScanResult {
    /// What is known of a store before a scan reads it, and stays so when the scan cannot.
    pub(super) fn before_reading(previous_state: Option<&Map<String, Value>>) -> Self {
        let mut state = previous_state.cloned().unwrap_or_default();
        let places = ScanPlaces::read(previous_state).unmoved();
        places.write_to(&mut state);
        Self {
            is_complete: true,
            next_state: Some(state),
            plaintext_password_fields: password_fields_of(previous_state),
            ..Self::default()
        }
    }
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
        approved: &ApprovedHosts<'_>,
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
#[derive(Debug)]
pub(super) struct Exclusions(HashSet<String>);

impl Exclusions {
    pub(super) fn read(exclusions: &[String]) -> Self {
        Self(
            exclusions
                .iter()
                .map(|exclusion| exclusion.trim().to_lowercase())
                // A field of a list is named with its "[]", as findings name it, or without.
                .flat_map(|exclusion| [exclusion.replace("[]", ""), exclusion])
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

    pub(super) fn holds_column(&self, table: &Table, column: &str) -> bool {
        let (schema, name) = (table.schema.to_lowercase(), table.name.to_lowercase());
        let column = column.to_lowercase();
        self.0.contains(&format!("{schema}.{name}.{column}"))
            || self.0.contains(&format!("{name}.{column}"))
    }

    /// Whether they name a field of a table by its `path`, or a record that it is in.
    fn holds_path(&self, table: &Table, path: &str) -> bool {
        let path = path.replace("[]", "");
        self.holds_column(table, &path)
            || path
                .match_indices('.')
                .any(|(end, _)| self.holds_column(table, &path[..end]))
    }
}

/// How many tables a store lists for a scan to rotate across.
pub(super) fn tables_to_list(_limits: &ScanLimits) -> usize {
    MAX_LISTED_TABLES
}

/// Every non-excluded table of a store, those with rows first while preserving catalog order
/// within each group (`chooseTables`), so [`ScanTurns`] can rotate across all of them across scans.
fn eligible_tables(listed: Vec<Table>, excluded: &Exclusions) -> Vec<Table> {
    let mut eligible: Vec<Table> = listed
        .into_iter()
        .filter(|table| !excluded.holds_table(table))
        .collect();
    eligible.sort_by_key(|table| table.estimated_rows == 0);
    eligible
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
    approved: &ApprovedHosts<'_>,
    exclusions: &[String],
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
) -> Result<ContentScanResult, String> {
    let secrets = connection_secrets(connection_string);
    let limits = setup.limits;
    let mut result = ContentScanResult::before_reading(previous_state);
    // No time left: not even a connection is made.
    if Utc::now() >= limits.deadline {
        result.is_complete = false;
        result.warnings =
            vec!["The scan reached its time limit before it could connect.".to_string()];
        return Ok(result);
    }
    let session = Session::open(engine, connection_string, approved)
        .await
        .map_err(|error| {
            format!(
                "Could not connect to the database: {}",
                sanitize_error_message(&error, &secrets)
            )
        })?;
    let mut database = Database { session, secrets };
    let sampled = match database.session.tables(tables_to_list(&limits)).await {
        Ok(listed) => {
            let excluded = Exclusions::read(exclusions);
            sample_tables(
                &mut database,
                listed,
                &excluded,
                previous_state,
                setup,
                &mut result,
            )
            .await
        }
        Err(error) => {
            result.is_complete = false;
            result.warnings = vec![format!(
                "Could not list the tables: {}",
                sanitize_error_message(&error, &database.secrets)
            )];
            Ok(())
        }
    };
    database.session.close().await;
    sampled.map(|()| result)
}

/// The tables of a database, read over one session.
struct Database {
    session: Session,
    /// What no error of the database may show.
    secrets: Vec<String>,
}

#[async_trait]
impl TableStore for Database {
    fn name_of(&self, table: &Table) -> String {
        table.qualified()
    }

    async fn sample(
        &mut self,
        table: &Table,
        excluded: &Exclusions,
        left: &ScanLimits,
    ) -> Result<Option<TableSample>, NotRead> {
        let read = read_table(&mut self.session, table, excluded, left.max_rows_per_table);
        match tokio::time::timeout(left.time_left(), read).await {
            Ok(read) => read.map_err(|error| {
                NotRead::Failed(format!(
                    "Could not sample {}: {}",
                    table.qualified(),
                    sanitize_error_message(&error, &self.secrets)
                ))
            }),
            Err(_) => Err(NotRead::OutOfTime),
        }
    }
}

/// A table's readable columns with a sample of its rows; none when it has no readable column.
async fn read_table(
    session: &mut Session,
    table: &Table,
    excluded: &Exclusions,
    max_rows: usize,
) -> Result<Option<TableSample>, String> {
    let columns: Vec<Column> = session
        .columns(table)
        .await?
        .into_iter()
        .filter(|column| {
            !SKIPPED_TYPES.contains(&column.data_type.as_str())
                && !excluded.holds_column(table, &column.name)
        })
        .take(MAX_COLUMNS_PER_TABLE)
        .collect();
    if columns.is_empty() {
        return Ok(None);
    }
    let rows_wanted = max_rows.min(MAX_CELLS_PER_TABLE / columns.len()).max(1);
    let rows = session.sample(table, &columns, rows_wanted).await?;
    let name = table.qualified();
    let mut characters = 0;
    let fields = columns
        .iter()
        .enumerate()
        .map(|(index, column)| CollectedField {
            path: JsString::from(format!("{name}.{}", column.name).as_str()),
            values: rows
                .iter()
                .map(|row| match row.get(index).and_then(Option::as_deref) {
                    Some(text) => {
                        characters += text.encode_utf16().count() as u64;
                        FieldValue::from(text)
                    }
                    None => FieldValue::Null,
                })
                .collect(),
        })
        .collect();
    Ok(Some(TableSample {
        fields,
        rows: rows.len(),
        characters,
        table_rows: table.estimated_rows,
        is_cut: false,
    }))
}

/// Which limit of its own a scan of `total` tables has reached, in words the store's page knows.
fn limit_reached(limits: &ScanLimits, result: &ContentScanResult, total: usize) -> Option<String> {
    let read = result.objects_read;
    if limits.time_left().is_zero() {
        Some(out_of_time(read, total))
    } else if result.bytes_read >= limits.max_bytes_total {
        Some(format!(
            "The scan read its {} bytes after {read} of {total} tables.",
            limits.max_bytes_total
        ))
    } else {
        None
    }
}

fn out_of_time(read: u64, total: usize) -> String {
    format!("The scan reached its time limit after {read} of {total} tables.")
}

/// Samples the tables a store `listed`, but for those it leaves out: the ones the last scan did
/// not get to first, until all are read or the scan reaches a limit. Fails only when the store
/// refuses this server; anything else that goes wrong is a warning of a scan that is not complete.
pub(super) async fn sample_tables(
    store: &mut dyn TableStore,
    listed: Vec<Table>,
    excluded: &Exclusions,
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
    result: &mut ContentScanResult,
) -> Result<(), String> {
    let limits = setup.limits;
    let known_password_fields = std::mem::take(&mut result.plaintext_password_fields);
    let eligible = eligible_tables(listed, excluded);
    let left_out_count = eligible.len().saturating_sub(limits.max_tables);
    if left_out_count > 0 {
        result.is_complete = false;
        warn(
            &mut result.warnings,
            format!(
                "{left_out_count} tables were not sampled: the scan reads at most {} tables.",
                limits.max_tables
            ),
        );
    }
    let mut is_unread = vec![true; eligible.len()];
    let mut turns = ScanTurns::new(
        eligible.iter().map(|table| store.name_of(table)).collect(),
        setup.model.as_ref(),
        ScanPlaces::read(previous_state),
    );
    let mut fingerprints = FingerprintAccumulator::new(&setup.fingerprint_key);
    let mut consecutive_failures = 0;
    let mut tables_tried = 0usize;
    let mut is_cut = false;
    while let Some(turn) = turns.next_turn() {
        if tables_tried >= limits.max_tables {
            break;
        }
        let table = &eligible[turn];
        let stopped = limit_reached(&limits, result, eligible.len()).or_else(|| {
            (consecutive_failures >= MAX_CONSECUTIVE_FAILURES).then(|| {
                format!(
                    "The scan stopped after {MAX_CONSECUTIVE_FAILURES} tables in a row could not be read."
                )
            })
        });
        if let Some(why) = stopped {
            result.is_complete = false;
            warn(&mut result.warnings, why);
            break;
        }
        tables_tried += 1;
        let left = ScanLimits {
            max_bytes_total: limits.max_bytes_total.saturating_sub(result.bytes_read),
            ..limits
        };
        match store.sample(table, excluded, &left).await {
            Ok(sample) => {
                consecutive_failures = 0;
                is_unread[turn] = false;
                if let Some(sample) = sample {
                    is_cut |= sample.is_cut;
                    let name = store.name_of(table);
                    let records =
                        note_table(name.clone(), sample, setup, &mut fingerprints, result).await;
                    result
                        .sensitive_records
                        .insert(name, records.round() as i64);
                }
            }
            Err(NotRead::Failed(why)) => {
                consecutive_failures += 1;
                result.is_complete = false;
                warn(&mut result.warnings, why);
            }
            Err(NotRead::OutOfTime) => {
                result.is_complete = false;
                let why = out_of_time(result.objects_read, eligible.len());
                warn(&mut result.warnings, why);
                break;
            }
            Err(NotRead::Refused(why)) => return Err(why),
        }
    }
    if is_cut {
        // Of the last table too, a part may be all that the scan had room for.
        result.is_complete = false;
        if let Some(why) = limit_reached(&limits, result, eligible.len()) {
            warn(&mut result.warnings, why);
        }
    }
    let unread: Vec<(String, &Table)> = eligible
        .iter()
        .zip(is_unread)
        .filter_map(|(table, is_unread)| is_unread.then_some(table))
        .map(|table| (store.name_of(table), table))
        .collect();
    let is_unread = |field: &str| {
        unread.iter().any(|(name, table)| {
            let path = field.strip_prefix(name.as_str());
            path.and_then(|path| path.strip_prefix('.'))
                .is_some_and(|path| !excluded.holds_path(table, path))
        })
    };
    keep_unread_password_fields(
        &mut result.plaintext_password_fields,
        &known_password_fields,
        is_unread,
    );
    for warning in get_model_warnings(setup.model.as_ref(), CONTENT_STORE_KEY) {
        warn(&mut result.warnings, warning);
    }
    let mut state = previous_state.cloned().unwrap_or_default();
    turns.places().write_to(&mut state);
    result.next_state = Some(state);
    result.fingerprints = fingerprints.fingerprints();
    Ok(())
}

/// Takes in the sample of the table `name`: what was read of it, and what its columns hold.
/// Returns how many of its rows hold sensitive data, scaled from the sample to the table.
async fn note_table(
    name: String,
    sample: TableSample,
    setup: &ScanSetup,
    fingerprints: &mut FingerprintAccumulator,
    result: &mut ContentScanResult,
) -> f64 {
    result.objects_read += 1;
    result.rows_read += sample.rows as u64;
    result.bytes_read += sample.characters;
    if result.read_log.len() < MAX_READ_LOG_ENTRIES {
        result.read_log.push(name);
    }
    if sample.rows == 0 {
        return 0.0;
    }
    let fields = sample.fields;
    let recognitions = if setup.model.is_some() {
        let owned_fields: Vec<(String, Vec<FieldValue>, bool)> = fields
            .iter()
            .map(|f| (f.path.to_string(), f.values.clone(), false))
            .collect();
        recognize_fields_async(setup.model.as_ref(), CONTENT_STORE_KEY, owned_fields).await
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
    let table_rows = sample
        .table_rows
        .max(i64::try_from(sample.rows).unwrap_or(i64::MAX));
    classified.sensitive_share * table_rows as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::content_scan::findings::PASSWORD_FIELDS_KEY;
    use crate::data_security::content_scan::model_files::test_helpers::synthetic_test_scan_setup;
    use serde_json::json;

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
            "public.orders.items[].sku".to_string(),
        ]);
        let listed = vec![
            table("public", "empty", 0),
            table("public", "orders", 10),
            table("public", "sessions", 10),
            table("audit", "events", 10),
            table("public", "unknown", -1),
        ];
        let eligible = eligible_tables(listed, &excluded);
        assert_eq!(
            eligible.iter().map(Table::qualified).collect::<Vec<_>>(),
            vec!["public.orders", "public.unknown", "public.empty"]
        );
        let orders = table("public", "orders", 1);
        assert!(excluded.holds_column(&orders, "Card"));
        assert!(!excluded.holds_column(&orders, "email"));
        assert!(excluded.holds_column(&orders, "items.sku"));
        for (path, is_held) in [
            ("card", true),
            ("card[].number", true),
            ("items[].sku", true),
            ("items[].name", false),
            ("cards.number", false),
        ] {
            assert_eq!(excluded.holds_path(&orders, path), is_held, "{path}");
        }
    }

    /// A password as it should be kept.
    const HASHED: &str = "0123456789abcdef0123456789abcdef";

    /// Tables by their name, each with what its column `password` holds. One without it cannot be
    /// read.
    #[derive(Clone)]
    struct Held(Vec<(&'static str, Option<&'static str>)>);

    #[async_trait]
    impl TableStore for Held {
        fn name_of(&self, table: &Table) -> String {
            table.qualified()
        }

        async fn sample(
            &mut self,
            table: &Table,
            excluded: &Exclusions,
            _left: &ScanLimits,
        ) -> Result<Option<TableSample>, NotRead> {
            if excluded.holds_column(table, "password") {
                return Ok(None);
            }
            let name = table.qualified();
            let held = self.0.iter().find(|(held, _)| *held == table.name);
            let Some(password) = held.and_then(|(_, password)| *password) else {
                return Err(NotRead::Failed(format!("Could not sample {name}: denied")));
            };
            let field = CollectedField {
                path: JsString::from(format!("{name}.password").as_str()),
                values: vec![FieldValue::from(password)],
            };
            Ok(Some(TableSample {
                fields: vec![field],
                rows: 1,
                characters: 10,
                table_rows: 1,
                is_cut: false,
            }))
        }
    }

    impl Held {
        /// One more scan, for `max_tables` tables and `max_bytes` characters: the fields that are
        /// known to hold passwords after it.
        async fn scan(
            &self,
            exclusions: &[&str],
            (max_tables, max_bytes): (usize, u64),
            state: &mut Map<String, Value>,
        ) -> Result<Vec<String>, String> {
            let mut setup = synthetic_test_scan_setup(None);
            setup.limits.max_tables = max_tables;
            setup.limits.max_bytes_total = max_bytes;
            let listed = self.0.iter().map(|(name, _)| table("public", name, 1));
            let lines: Vec<String> = exclusions.iter().map(ToString::to_string).collect();
            let mut result = ContentScanResult::before_reading(Some(state));
            sample_tables(
                &mut self.clone(),
                listed.collect(),
                &Exclusions::read(&lines),
                Some(state),
                &setup,
                &mut result,
            )
            .await?;
            *state = result.next_state.unwrap_or_default();
            let mut fields = result.plaintext_password_fields;
            state.insert(PASSWORD_FIELDS_KEY.to_string(), json!(fields));
            fields.sort_unstable();
            Ok(fields)
        }
    }

    #[tokio::test]
    async fn passwords_count_until_their_table_is_read_without_them() -> Result<(), String> {
        const NONE: (usize, u64) = (10, 0);
        const ONE_TABLE: (usize, u64) = (10, 10);
        const ALL: (usize, u64) = (10, 1_000);
        let mut held = Held(vec![
            ("a", Some("sunflower 7")),
            ("b", Some(HASHED)),
            ("c", Some("tulip 8")),
        ]);
        let mut state = Map::new();
        for known in [
            &["public.a.password"][..],
            // The table with them is left to a later scan.
            &["public.a.password"],
            &["public.a.password", "public.c.password"],
        ] {
            assert_eq!(held.scan(&[], ONE_TABLE, &mut state).await?, known);
        }

        // They are hashed, and the scan that comes to their table sees it.
        held.0[0].1 = Some(HASHED);
        let left = ["public.c.password"];
        assert_eq!(held.scan(&[], ONE_TABLE, &mut state).await?, left);

        // No time or room, a limit on the tables, and a table that cannot be read.
        let mut denied = held.clone();
        denied.0[2].1 = None;
        for (held, limits) in [(&held, NONE), (&held, (1, 1_000)), (&denied, ALL)] {
            assert_eq!(held.scan(&[], limits, &mut state).await?, left);
        }

        // It is read without them, is gone, or is left out by the exclusions.
        let mut hashed = held.clone();
        hashed.0[2].1 = Some(HASHED);
        let mut dropped = held.clone();
        dropped.0.truncate(2);
        for (held, exclusions, limits) in [
            (&hashed, "", ALL),
            (&dropped, "", ALL),
            (&denied, "public.c", ALL),
            (&held, "c.password", NONE),
        ] {
            let known = held.scan(&[exclusions], limits, &mut state.clone()).await?;
            assert!(known.is_empty(), "{known:?} without {exclusions:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn tables_beyond_max_tables_per_scan_are_read_in_turn_and_finish_a_round(
    ) -> Result<(), String> {
        use crate::data_security::content_scan::rounds::ScanRounds;
        use ou_data_classifier::ner_model::ScanPart;

        // 12 tables with max_tables = 5: scans rotate across all 12 instead of repeating 0..5.
        struct EmailTables;

        #[async_trait]
        impl TableStore for EmailTables {
            fn name_of(&self, table: &Table) -> String {
                table.qualified()
            }

            async fn sample(
                &mut self,
                table: &Table,
                _excluded: &Exclusions,
                _left: &ScanLimits,
            ) -> Result<Option<TableSample>, NotRead> {
                let name = table.qualified();
                let field = CollectedField {
                    path: JsString::from(format!("{name}.email").as_str()),
                    values: vec![FieldValue::from("person@example.com")],
                };
                Ok(Some(TableSample {
                    fields: vec![field],
                    rows: 1,
                    characters: 18,
                    table_rows: 50,
                    is_cut: false,
                }))
            }
        }

        let names: Vec<String> = (0..12).map(|i| format!("people_{i:02}")).collect();
        let listed: Vec<Table> = names.iter().map(|n| table("public", n, 50)).collect();
        let mut store = EmailTables;
        let mut setup = synthetic_test_scan_setup(None);
        setup.limits.max_tables = 5;
        setup.limits.max_bytes_total = 1_000_000;
        assert!(
            tables_to_list(&setup.limits) >= 30,
            "table listing must not stop at 5x max_tables"
        );

        let mut state = Map::new();
        let mut seen: Vec<Vec<String>> = Vec::new();
        let mut rounds = ScanRounds::default();
        let base = Utc::now();
        for scan_idx in 0..3 {
            let mut result = ContentScanResult::before_reading(Some(&state));
            sample_tables(
                &mut store,
                listed.clone(),
                &Exclusions::read(&[]),
                Some(&state),
                &setup,
                &mut result,
            )
            .await?;
            assert!(!result.is_complete);
            assert!(
                result
                    .warnings
                    .iter()
                    .any(|w| w.contains("7 tables were not sampled")),
                "warnings: {:?}",
                result.warnings
            );
            seen.push(result.read_log.clone());
            let mut next = result.next_state.unwrap_or_default();
            let part = ScanPart::take_from(&mut next);
            assert_eq!(part, Some(ScanPart { passed: 5, all: 12 }));
            rounds.add(part, base + chrono::Duration::hours(scan_idx));
            state = next;
        }

        assert_eq!(
            seen[0],
            vec![
                "public.people_00",
                "public.people_01",
                "public.people_02",
                "public.people_03",
                "public.people_04",
            ]
        );
        assert_eq!(
            seen[1],
            vec![
                "public.people_05",
                "public.people_06",
                "public.people_07",
                "public.people_08",
                "public.people_09",
            ]
        );
        assert_eq!(
            seen[2],
            vec![
                "public.people_10",
                "public.people_11",
                "public.people_00",
                "public.people_01",
                "public.people_02",
            ]
        );
        assert_eq!(
            state.get("resumeAt").and_then(Value::as_str),
            Some("public.people_03")
        );
        // After 3 scans (15 >= 12 tables), one whole round completed.
        let rounds_json = json!(rounds);
        assert_eq!(rounds_json["took"], json!(3));
        assert_eq!(rounds_json["whole"].as_array().map(Vec::len), Some(1));
        Ok(())
    }
}
