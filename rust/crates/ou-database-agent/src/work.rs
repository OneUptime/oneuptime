//! A database read for Data Observability by the Database Agent beside it
//! (#11148): the conversation's contract, read strictly on both sides (Node's
//! `Common/Utils/DataObservability/DatabaseAgent/DatabaseAgentWork.ts` at
//! `9d77202ce4e`).
//!
//! The server sends the agent what to read, never how. Every few minutes:
//!
//! - `POST /resource-ai-agent-ingest/data-observability/work`: the databases
//!   of this agent's server that are due, claimed so no other poll gets them:
//!   which database, the limits, the exclusions, and each due check as its
//!   type and the names it reads - never a statement, never a credential;
//! - `POST /resource-ai-agent-ingest/data-observability/result`: what one
//!   collection read (catalog facts and each check's number, never a row), or
//!   why it could not run.
//!
//! The agent builds every statement itself ([`crate::statements`]), so what
//! it may run is decided on the agent, whatever the server sends.

use crate::check_types::{is_runnable_check_type, MAX_ACCEPTED_VALUES};
use crate::js::{is_js_uuid, js_number, js_trim, utf16_len};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The route an agent asks for work at, under its ingest path.
pub const DATABASE_AGENT_WORK_ROUTE: &str = "/data-observability/work";
/// The route an agent reports a collection at, under its ingest path.
pub const DATABASE_AGENT_RESULT_ROUTE: &str = "/data-observability/result";

/// The oldest version of the conversation a server hands named-database work to.
pub const DATABASE_AGENT_MIN_WORK_VERSION: u32 = 1;
/// The version that also reads every database of a MySQL/MariaDB server (#11799).
pub const DATABASE_AGENT_SERVER_WIDE_WORK_VERSION: u32 = 2;
/// The version this agent speaks.
pub const DATABASE_AGENT_WORK_VERSION: u32 = 2;

/// How many databases one answer hands an agent.
pub const DATABASE_AGENT_STORES_PER_POLL: usize = 5;

/// The most tables a collection reads.
pub const DATABASE_AGENT_MAX_TABLES: usize = 5_000;
/// The most columns a collection reads.
pub const DATABASE_AGENT_MAX_COLUMNS: usize = 200_000;
/// The most checks one work item carries.
pub const DATABASE_AGENT_MAX_CHECKS: usize = 50;
/// The most freshness columns one work item reads.
pub const DATABASE_AGENT_MAX_FRESHNESS_READS: usize = 50;
/// The most exclusions one work item carries.
pub const DATABASE_AGENT_MAX_EXCLUSIONS: usize = 200;
/// The most lineage edges one collection reports.
pub const DATABASE_AGENT_MAX_LINEAGE_EDGES: usize = 5_000;

/// The longest name a check reads.
pub const DATABASE_AGENT_MAX_IDENTIFIER_LENGTH: usize = 240;
/// The longest value a check compares with.
pub const DATABASE_AGENT_MAX_VALUE_LENGTH: usize = 500;
/// The longest pattern a check matches.
pub const DATABASE_AGENT_MAX_PATTERN_LENGTH: usize = 500;
/// The longest custom query.
pub const DATABASE_AGENT_MAX_CUSTOM_SQL_LENGTH: usize = 10_000;
/// The longest database name: PostgreSQL's is 63 bytes, MySQL's 64 characters.
pub const DATABASE_AGENT_MAX_DATABASE_NAME_LENGTH: usize = 64;

/// The longest error a report carries.
pub const DATABASE_AGENT_MAX_ERROR_LENGTH: usize = 1_000;
/// The most warnings a report carries.
pub const DATABASE_AGENT_MAX_WARNINGS: usize = 20;
/// The longest warning a report carries.
pub const DATABASE_AGENT_MAX_WARNING_LENGTH: usize = 300;

/// The engines a Database Agent reads for Data Observability, by its drivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseAgentEngine {
    /// PostgreSQL.
    Postgresql,
    /// MySQL and MariaDB.
    Mysql,
}

impl DatabaseAgentEngine {
    /// The engine's name on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Postgresql => "postgresql",
            Self::Mysql => "mysql",
        }
    }

    /// The engine a name on the wire names (`isDatabaseAgentEngine`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "postgresql" => Some(Self::Postgresql),
            "mysql" => Some(Self::Mysql),
            _ => None,
        }
    }

    /// `doesDatabaseAgentEngineSupportServerWide`: whether the engine reads every
    /// accessible non-system database of its server over one connection, naming none.
    pub const fn supports_server_wide(self) -> bool {
        matches!(self, Self::Mysql)
    }

    /// The engine's name as a person reads it.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Postgresql => "PostgreSQL",
            Self::Mysql => "MySQL",
        }
    }
}

/// `getDatabaseAgentEngineOfSystem`: the engine a database system's name is read with.
pub fn database_agent_engine_of_system(system: Option<&str>) -> Option<DatabaseAgentEngine> {
    match js_trim(system.unwrap_or_default()).to_lowercase().as_str() {
        "postgresql" | "postgres" => Some(DatabaseAgentEngine::Postgresql),
        "mysql" | "mariadb" => Some(DatabaseAgentEngine::Mysql),
        _ => None,
    }
}

fn has_control_character(value: &str) -> bool {
    value.chars().any(|c| c < '\u{20}' || c == '\u{7f}')
}

/// `isDatabaseAgentDatabaseName`: a database's name as an agent connects to it - a name,
/// never a path, a URL or anything with a control character in it.
pub fn is_database_agent_database_name(value: &str) -> bool {
    let length = utf16_len(value);
    length > 0
        && length <= DATABASE_AGENT_MAX_DATABASE_NAME_LENGTH
        && js_trim(value) == value
        && !has_control_character(value)
        && !value.contains('/')
        && !value.contains('\\')
}

/// `isDatabaseAgentIdentifier`: a name a check reads, as the catalog names it.
pub fn is_database_agent_identifier(value: &str) -> bool {
    let length = utf16_len(value);
    length > 0 && length <= DATABASE_AGENT_MAX_IDENTIFIER_LENGTH && !has_control_character(value)
}

/// One due check, as the server names it: its type and the names it reads, with the values
/// it compares with. Never a statement.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentCheck {
    /// The check's id.
    pub check_id: String,
    /// Its type (`DataCheckType`).
    #[serde(rename = "type")]
    pub check_type: String,
    /// The table's schema: `""` where the engine has none.
    pub schema_name: String,
    /// The table's name.
    pub table_name: String,
    /// The column it reads.
    pub column_name: Option<String>,
    /// The column it reads one value per, when it has a segment.
    pub segment_column: Option<String>,
    /// The values an Invalid Percent check accepts.
    pub accepted_values: Option<Vec<String>>,
    /// The pattern a Format Mismatch Percent check matches.
    pub pattern: Option<String>,
    /// The schema of the table an Orphan Count check's values refer to.
    pub reference_schema_name: Option<String>,
    /// The table an Orphan Count check's values refer to.
    pub reference_table_name: Option<String>,
    /// The column an Orphan Count check's values refer to.
    pub reference_column_name: Option<String>,
    /// A Custom SQL or Failing Rows check's own query.
    pub custom_sql: Option<String>,
    /// Read this percent of the rows instead of all of them, where the type allows.
    pub sample_percent: Option<f64>,
}

/// A table whose change time comes from a column of its own: its newest value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentFreshnessRead {
    /// `"schema.table"`, as the server keys the table.
    pub table_key: String,
    /// The table's schema.
    pub schema_name: String,
    /// The table's name.
    pub table_name: String,
    /// The column whose newest value says when the table changed.
    pub column_name: String,
}

/// One database to collect, as the agent is handed it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentWork {
    /// The store the database is.
    pub data_store_id: String,
    /// The engine it is read with.
    pub engine: DatabaseAgentEngine,
    /// The database to read, or none for every accessible database (MySQL/MariaDB only).
    pub database_name: Option<String>,
    /// The most tables to read.
    pub max_tables: usize,
    /// The most columns to read.
    pub max_columns: usize,
    /// `"schema"`, `"schema.table"` or `"table"`: never read.
    pub exclusions: Vec<String>,
    /// The checks that are due.
    pub checks: Vec<DatabaseAgentCheck>,
    /// The freshness columns to read.
    pub freshness_reads: Vec<DatabaseAgentFreshnessRead>,
    /// Leave the checks for the next collection when the database is busy.
    pub wait_when_busy: bool,
    /// Read which views select from which tables: once an hour.
    pub reads_view_lineage: bool,
}

fn read_identifier_or_null(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| is_database_agent_identifier(text))
        .map(str::to_string)
}

/// `readSchemaName`: `""` for none, the name for an identifier, `None` for anything else.
fn read_schema_name(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(text)) if text.is_empty() => Some(String::new()),
        Some(Value::String(text)) if is_database_agent_identifier(text) => Some(text.clone()),
        _ => None,
    }
}

/// `boundedWholeNumber`: a positive number, floored and held to `max`; `fallback` otherwise.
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

fn is_object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

/// `readDatabaseAgentCheck`: one check of a work item, read strictly; anything malformed is
/// not a check.
pub fn read_database_agent_check(value: &Value) -> Option<DatabaseAgentCheck> {
    let item = is_object(value)?;
    let check_id = item.get("checkId").and_then(Value::as_str)?;
    let check_type = item.get("type").and_then(Value::as_str)?;
    let schema_name = read_schema_name(item.get("schemaName"))?;
    let table_name = item.get("tableName").and_then(Value::as_str)?;
    if !is_js_uuid(check_id)
        || !is_runnable_check_type(check_type)
        || !is_database_agent_identifier(table_name)
    {
        return None;
    }

    let accepted_values = match item.get("acceptedValues") {
        None | Some(Value::Null) => None,
        Some(Value::Array(values)) => {
            if values.len() > MAX_ACCEPTED_VALUES {
                return None;
            }
            let mut out = Vec::with_capacity(values.len());
            for entry in values {
                let text = entry.as_str()?;
                if utf16_len(text) > DATABASE_AGENT_MAX_VALUE_LENGTH {
                    return None;
                }
                out.push(text.to_string());
            }
            Some(out)
        }
        Some(_) => return None,
    };

    let pattern = match item.get("pattern") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            if utf16_len(text) > DATABASE_AGENT_MAX_PATTERN_LENGTH {
                return None;
            }
            Some(text.clone()).filter(|text| !text.is_empty())
        }
        Some(_) => return None,
    };

    let custom_sql = match item.get("customSql") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            if utf16_len(text) > DATABASE_AGENT_MAX_CUSTOM_SQL_LENGTH {
                return None;
            }
            Some(text.clone()).filter(|text| !text.is_empty())
        }
        Some(_) => return None,
    };

    let reference_schema_name = match item.get("referenceTableName") {
        None | Some(Value::Null) => None,
        Some(_) => read_schema_name(item.get("referenceSchemaName")),
    };

    let sample_percent = js_number(item.get("samplePercent"));

    Some(DatabaseAgentCheck {
        check_id: check_id.to_string(),
        check_type: check_type.to_string(),
        schema_name,
        table_name: table_name.to_string(),
        column_name: read_identifier_or_null(item.get("columnName")),
        segment_column: read_identifier_or_null(item.get("segmentColumn")),
        accepted_values,
        pattern,
        reference_schema_name,
        reference_table_name: read_identifier_or_null(item.get("referenceTableName")),
        reference_column_name: read_identifier_or_null(item.get("referenceColumnName")),
        custom_sql,
        sample_percent: (sample_percent.is_finite()
            && sample_percent > 0.0
            && sample_percent < 100.0)
            .then_some(sample_percent),
    })
}

/// `readDatabaseAgentFreshnessRead`.
pub fn read_database_agent_freshness_read(value: &Value) -> Option<DatabaseAgentFreshnessRead> {
    let item = is_object(value)?;
    let table_key = item.get("tableKey").and_then(Value::as_str)?;
    let schema_name = read_schema_name(item.get("schemaName"))?;
    let table_name = item.get("tableName").and_then(Value::as_str)?;
    let column_name = item.get("columnName").and_then(Value::as_str)?;
    if table_key.is_empty()
        || utf16_len(table_key) > 2 * DATABASE_AGENT_MAX_IDENTIFIER_LENGTH + 1
        || !is_database_agent_identifier(table_name)
        || !is_database_agent_identifier(column_name)
    {
        return None;
    }
    Some(DatabaseAgentFreshnessRead {
        table_key: table_key.to_string(),
        schema_name,
        table_name: table_name.to_string(),
        column_name: column_name.to_string(),
    })
}

/// `readDatabaseAgentWork`: a work item from the server, read strictly - anything malformed is
/// not work, and every list and number is held to this agent's own limits.
pub fn read_database_agent_work(value: &Value) -> Option<DatabaseAgentWork> {
    let item = is_object(value)?;
    let data_store_id = item.get("dataStoreId").and_then(Value::as_str)?;
    let engine = item
        .get("engine")
        .and_then(Value::as_str)
        .and_then(DatabaseAgentEngine::parse)?;
    if !is_js_uuid(data_store_id) {
        return None;
    }

    let database_name = match item.get("databaseName") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(Value::String(text)) if is_database_agent_database_name(text) => Some(text.clone()),
        Some(_) => return None,
    };
    if database_name.is_none() && !engine.supports_server_wide() {
        return None;
    }

    let checks = item
        .get("checks")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .take(DATABASE_AGENT_MAX_CHECKS)
                .filter_map(read_database_agent_check)
                .collect()
        })
        .unwrap_or_default();

    let freshness_reads = item
        .get("freshnessReads")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .take(DATABASE_AGENT_MAX_FRESHNESS_READS)
                .filter_map(read_database_agent_freshness_read)
                .collect()
        })
        .unwrap_or_default();

    let exclusions = item
        .get("exclusions")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .filter(|text| utf16_len(text) <= 2 * DATABASE_AGENT_MAX_IDENTIFIER_LENGTH + 1)
                .take(DATABASE_AGENT_MAX_EXCLUSIONS)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    Some(DatabaseAgentWork {
        data_store_id: data_store_id.to_string(),
        engine,
        database_name,
        max_tables: bounded_whole_number(
            item.get("maxTables"),
            DATABASE_AGENT_MAX_TABLES,
            DATABASE_AGENT_MAX_TABLES,
        ),
        max_columns: bounded_whole_number(
            item.get("maxColumns"),
            DATABASE_AGENT_MAX_COLUMNS,
            DATABASE_AGENT_MAX_COLUMNS,
        ),
        exclusions,
        checks,
        freshness_reads,
        wait_when_busy: item.get("waitWhenBusy") == Some(&Value::Bool(true)),
        reads_view_lineage: item.get("readsViewLineage") == Some(&Value::Bool(true)),
    })
}

/// `readDatabaseAgentWorkList`: every work item of a work answer, the malformed ones left out.
pub fn read_database_agent_work_list(body: &Value) -> Vec<DatabaseAgentWork> {
    body.as_object()
        .and_then(|body| body.get("stores"))
        .and_then(Value::as_array)
        .map(|stores| {
            stores
                .iter()
                .take(DATABASE_AGENT_STORES_PER_POLL)
                .filter_map(read_database_agent_work)
                .collect()
        })
        .unwrap_or_default()
}

/// One column of a table, as a collection reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentColumn {
    /// Its name.
    pub name: String,
    /// The engine's name for its type, lower case.
    pub data_type: String,
    /// Whether it allows empty values.
    pub is_nullable: bool,
    /// Its 1-based position.
    pub position: u64,
}

/// One table of a collection.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentTable {
    /// Its schema.
    pub schema: String,
    /// Its name.
    pub name: String,
    /// Its kind (`DataAssetKind`).
    pub kind: String,
    /// Its rows, by the engine's statistics.
    pub estimated_rows: Option<u64>,
    /// Its size in bytes.
    pub size_in_bytes: Option<u64>,
    /// A counter of its inserts, updates and deletes.
    pub write_count: Option<u64>,
    /// How long ago it last changed.
    pub seconds_since_change: Option<u64>,
    /// A counter of its reads.
    pub read_count: Option<u64>,
    /// How long ago it was last read.
    pub seconds_since_read: Option<u64>,
    /// Its columns; `None` when the column list was cut before them.
    pub columns: Option<Vec<DatabaseAgentColumn>>,
    /// Whether `columns` were inferred from sampled documents rather than a declared schema.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns_are_inferred: Option<bool>,
    /// Whether `seconds_since_change` came from its freshness column.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_change_time_from_data: Option<bool>,
    /// Whether its columns were left for a later collection: those last read stand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns_not_read: Option<bool>,
    /// The name a Dataverse table has in its Web API.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_set_name: Option<String>,
}

/// One view selecting from a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentLineageEdge {
    /// Always `"View Definition"`.
    pub source: &'static str,
    /// Always none: the edge is within the database.
    pub upstream_database: Option<String>,
    /// The table's schema.
    pub upstream_schema: String,
    /// The table read.
    pub upstream_table: String,
    /// The view's schema.
    pub downstream_schema: String,
    /// The view.
    pub downstream_table: String,
    /// Always none for a view.
    pub seconds_since_seen: Option<u64>,
    /// Always none for a view.
    pub seen_by: Option<String>,
}

/// The source of a view's edge.
pub const VIEW_DEFINITION_SOURCE: &str = "View Definition";

/// One value a check read.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentCheckValue {
    /// The segment column's value as text; none for an unsegmented check.
    pub segment: Option<String>,
    /// The value.
    pub value: f64,
}

/// What one check read, or why it did not run.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentCheckResult {
    /// The check's id.
    pub check_id: String,
    /// The values it read.
    pub values: Vec<DatabaseAgentCheckValue>,
    /// Why it did not run: refused on the agent, or the database's error.
    pub error: Option<String>,
}

/// The database read: its name, host and port. Never a login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentTarget {
    /// The database's name; none for a server-wide read.
    pub database_name: Option<String>,
    /// The host the applications name it by.
    pub host: Option<String>,
    /// The port.
    pub port: Option<u16>,
}

/// What one collection read.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentSnapshot {
    /// The engine read.
    pub engine: DatabaseAgentEngine,
    /// When, as an ISO date.
    pub collected_at: String,
    /// The tables.
    pub tables: Vec<DatabaseAgentTable>,
    /// False when the table list was cut at its limit.
    pub is_complete: bool,
    /// What the collection could not read.
    pub warnings: Vec<String>,
    /// How long the engine's counters have counted for.
    pub seconds_since_stats_reset: Option<u64>,
    /// The database read.
    pub target: DatabaseAgentTarget,
    /// Set when checks were due and the database was not too busy for them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_results: Option<Vec<DatabaseAgentCheckResult>>,
    /// Set when view lineage was read this time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lineage: Option<Vec<DatabaseAgentLineageEdge>>,
    /// Whether every view's definition was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_view_lineage_complete: Option<bool>,
}

/// What an agent reports of one work item: its snapshot, or why it could not read it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentReport {
    /// The store read.
    pub data_store_id: String,
    /// When the collection started, as an ISO date.
    pub started_at: String,
    /// What it read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<DatabaseAgentSnapshot>,
    /// Why it could not read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What an agent says of itself, in its posture: whether its owner turned Data Observability
/// on, whether it runs the project's checks and Custom SQL, and the version it speaks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentDataObservabilityPosture {
    /// Whether it reads databases for Data Observability.
    pub is_on: bool,
    /// `ONEUPTIME_DATA_OBSERVABILITY` as set.
    pub setting: Option<String>,
    /// Why it is off though it was asked to be on.
    pub off_reason: Option<String>,
    /// The engine it reads.
    pub engine: Option<DatabaseAgentEngine>,
    /// Whether it runs checks.
    pub runs_checks: bool,
    /// Whether it runs Custom SQL.
    pub runs_custom_sql: bool,
    /// The version of the conversation it speaks.
    pub work_version: u32,
}

const MAX_POSTURE_TEXT_LENGTH: usize = 256;

fn read_posture_text(value: Option<&Value>) -> Option<String> {
    let text = js_trim(value?.as_str()?);
    if text.is_empty() {
        return None;
    }
    Some(crate::js::utf16_prefix(text, MAX_POSTURE_TEXT_LENGTH).to_string())
}

/// `readDatabaseAgentDataObservabilityPosture`: read strictly, failing closed - on only for the
/// boolean true with a version spoken. None when the agent says nothing of Data Observability.
pub fn read_database_agent_posture(value: &Value) -> Option<DatabaseAgentDataObservabilityPosture> {
    let raw = value.as_object()?;
    let work_version = js_number(raw.get("workVersion"));
    if !(work_version.is_finite() && work_version.fract() == 0.0 && work_version > 0.0) {
        return None;
    }
    Some(DatabaseAgentDataObservabilityPosture {
        is_on: raw.get("isOn") == Some(&Value::Bool(true)),
        setting: read_posture_text(raw.get("setting")),
        off_reason: read_posture_text(raw.get("offReason")),
        engine: raw
            .get("engine")
            .and_then(Value::as_str)
            .and_then(DatabaseAgentEngine::parse),
        runs_checks: raw.get("runsChecks") == Some(&Value::Bool(true)),
        runs_custom_sql: raw.get("runsCustomSql") == Some(&Value::Bool(true)),
        work_version: if work_version >= f64::from(u32::MAX) {
            u32::MAX
        } else {
            work_version as u32
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CHECK_ID: &str = "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d";
    const STORE_ID: &str = "1c7c5ae4-5e4a-4a3f-8a54-7b2f3a4c5d6e";

    #[test]
    fn a_check_is_read_strictly() {
        let check = read_database_agent_check(&json!({
            "checkId": CHECK_ID,
            "type": "Null Percent",
            "schemaName": "public",
            "tableName": "orders",
            "columnName": "email",
            "segmentColumn": null,
            "samplePercent": 25,
        }));
        assert_eq!(
            check
                .as_ref()
                .map(|c| (c.schema_name.as_str(), c.sample_percent)),
            Some(("public", Some(25.0)))
        );
        // A dbt test is dbt's to run.
        assert!(read_database_agent_check(&json!({
            "checkId": CHECK_ID, "type": "dbt Test", "tableName": "t"
        }))
        .is_none());
        // Not a UUID, a name with a control character, a list too long.
        assert!(read_database_agent_check(&json!({
            "checkId": "x", "type": "Row Count", "tableName": "t"
        }))
        .is_none());
        assert!(read_database_agent_check(&json!({
            "checkId": CHECK_ID, "type": "Row Count", "tableName": "t\u{0}"
        }))
        .is_none());
        assert!(read_database_agent_check(&json!({
            "checkId": CHECK_ID, "type": "Invalid Percent", "tableName": "t",
            "acceptedValues": vec!["a"; 201],
        }))
        .is_none());
        // A sample of 100 percent or more reads every row.
        let full = read_database_agent_check(&json!({
            "checkId": CHECK_ID, "type": "Row Count", "tableName": "t", "samplePercent": 100
        }));
        assert_eq!(full.and_then(|c| c.sample_percent), None);
        // A schema of MySQL's is its database: none.
        let mysql = read_database_agent_check(&json!({
            "checkId": CHECK_ID, "type": "Row Count", "tableName": "t", "schemaName": ""
        }));
        assert_eq!(mysql.map(|c| c.schema_name), Some(String::new()));
    }

    #[test]
    fn a_work_item_is_held_to_the_agents_limits() -> Result<(), String> {
        let work = read_database_agent_work(&json!({
            "dataStoreId": STORE_ID,
            "engine": "postgresql",
            "databaseName": "shop",
            "maxTables": 99_999,
            "maxColumns": "12",
            "exclusions": ["audit", 5],
            "checks": [],
            "freshnessReads": [{
                "tableKey": "public.orders", "schemaName": "public",
                "tableName": "orders", "columnName": "updated_at"
            }],
            "waitWhenBusy": true,
            "readsViewLineage": "true",
        }));
        let work = work.ok_or("the work item was refused")?;
        assert_eq!(work.max_tables, DATABASE_AGENT_MAX_TABLES);
        assert_eq!(work.max_columns, 12);
        assert_eq!(work.exclusions, vec!["audit".to_string()]);
        assert_eq!(work.freshness_reads.len(), 1);
        assert!(work.wait_when_busy);
        assert!(!work.reads_view_lineage);
        // PostgreSQL always names its database.
        assert!(read_database_agent_work(&json!({
            "dataStoreId": STORE_ID, "engine": "postgresql", "databaseName": null
        }))
        .is_none());
        // MySQL reads every database of its server when none is named.
        let server_wide = read_database_agent_work(&json!({
            "dataStoreId": STORE_ID, "engine": "mysql", "databaseName": ""
        }));
        assert_eq!(server_wide.map(|w| w.database_name), Some(None));
        // A path is no database name.
        assert!(read_database_agent_work(&json!({
            "dataStoreId": STORE_ID, "engine": "mysql", "databaseName": "a/b"
        }))
        .is_none());
        assert_eq!(
            read_database_agent_work_list(&json!({ "stores": [
                { "dataStoreId": STORE_ID, "engine": "mysql" },
                { "dataStoreId": "nope", "engine": "mysql" },
            ]}))
            .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn a_posture_is_read_failing_closed() {
        let posture = read_database_agent_posture(&json!({
            "isOn": true, "engine": "mysql", "runsChecks": true,
            "runsCustomSql": "true", "workVersion": 2, "setting": "  true "
        }));
        assert_eq!(
            posture.map(|p| (p.is_on, p.runs_custom_sql, p.work_version, p.setting)),
            Some((true, false, 2, Some("true".to_string())))
        );
        assert!(read_database_agent_posture(&json!({ "isOn": true })).is_none());
        assert!(read_database_agent_posture(&json!({ "workVersion": 1.5 })).is_none());
    }

    #[test]
    fn the_engine_of_a_system_reads_forks_as_their_family() {
        assert_eq!(
            database_agent_engine_of_system(Some(" MariaDB ")),
            Some(DatabaseAgentEngine::Mysql)
        );
        assert_eq!(
            database_agent_engine_of_system(Some("postgres")),
            Some(DatabaseAgentEngine::Postgresql)
        );
        assert_eq!(database_agent_engine_of_system(Some("oracle")), None);
        assert_eq!(DatabaseAgentEngine::Postgresql.as_str(), "postgresql");
        assert_eq!(DatabaseAgentEngine::Mysql.as_str(), "mysql");
        assert_eq!(DatabaseAgentEngine::Postgresql.display_name(), "PostgreSQL");
        assert_eq!(DatabaseAgentEngine::Mysql.display_name(), "MySQL");
        assert_eq!(DatabaseAgentEngine::parse("unknown"), None);
    }

    #[test]
    fn check_and_freshness_parsers_reject_invalid_shapes_and_bounds() {
        let base_check = |extra: serde_json::Value| {
            let mut obj = json!({
                "checkId": CHECK_ID,
                "type": "Invalid Percent",
                "schemaName": "public",
                "tableName": "orders",
                "columnName": "status",
            });
            if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
            }
            read_database_agent_check(&obj)
        };
        assert!(base_check(json!({ "schemaName": 123 })).is_none());
        assert!(base_check(json!({ "acceptedValues": "not-array" })).is_none());
        assert!(base_check(json!({ "acceptedValues": [123] })).is_none());
        assert!(base_check(
            json!({ "acceptedValues": ["x".repeat(DATABASE_AGENT_MAX_VALUE_LENGTH + 1)] })
        )
        .is_none());
        let too_many: Vec<String> = (0..=MAX_ACCEPTED_VALUES).map(|i| i.to_string()).collect();
        assert!(base_check(json!({ "acceptedValues": too_many })).is_none());
        let accepted = base_check(json!({
            "acceptedValues": ["open", "closed"],
            "pattern": "^[a-z]+$",
            "customSql": "SELECT 1",
            "referenceSchemaName": "public",
            "referenceTableName": "customers",
            "referenceColumnName": "id",
            "samplePercent": 25.5
        }));
        assert!(accepted.is_some());
        if let Some(c) = accepted {
            assert_eq!(
                c.accepted_values,
                Some(vec!["open".to_string(), "closed".to_string()])
            );
            assert_eq!(c.pattern.as_deref(), Some("^[a-z]+$"));
            assert_eq!(c.custom_sql.as_deref(), Some("SELECT 1"));
            assert_eq!(c.reference_schema_name.as_deref(), Some("public"));
            assert_eq!(c.sample_percent, Some(25.5));
        }
        assert!(base_check(json!({ "pattern": 42 })).is_none());
        assert!(base_check(
            json!({ "pattern": "a".repeat(DATABASE_AGENT_MAX_PATTERN_LENGTH + 1) })
        )
        .is_none());
        assert!(base_check(json!({ "customSql": 42 })).is_none());
        assert!(base_check(
            json!({ "customSql": "a".repeat(DATABASE_AGENT_MAX_CUSTOM_SQL_LENGTH + 1) })
        )
        .is_none());

        assert!(read_database_agent_freshness_read(&json!({
            "tableKey": "",
            "schemaName": "public",
            "tableName": "orders",
            "columnName": "updated_at"
        }))
        .is_none());
        assert!(read_database_agent_freshness_read(&json!({
            "tableKey": "public.orders",
            "schemaName": "public",
            "tableName": "orders",
            "columnName": "updated_at"
        }))
        .is_some());
        assert!(read_database_agent_work_list(&json!({})).is_empty());
        assert!(read_database_agent_posture(&json!("not-an-object")).is_none());
    }
}
