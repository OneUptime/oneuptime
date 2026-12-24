//! Every table of a database, from its catalog, without reading a row: what a collection on
//! OneUptime's workers reads (Node's `TableHealthCollector.ts`, `TableHealthTarget.ts` and the
//! connection-secret helpers of `DatabaseSampler.ts`, at `9d77202ce4e`).
//!
//! Automatic table health needs, for each table and view, its columns, its row count and size,
//! and a sign of when it last changed. Every engine keeps those in its own catalog and
//! statistics, so the collector reads nothing else; then the store's due checks and freshness
//! columns run in the same session. A statistic the login may not read is left out with a
//! warning; only a database that cannot be reached, or a catalog that cannot be listed, fails
//! the collection. The connection string is never logged and is taken out of every error.
//!
//! PostgreSQL and MySQL/MariaDB are read with the statements a Database Agent reads them with
//! ([`ou_database_agent`]); SQL Server, Redshift, Snowflake, BigQuery, ClickHouse, Databricks,
//! Athena, Oracle, MongoDB, and Dataverse are read through [`super::engines`].

use crate::data_observability::asset_facts::{data_table_key, DataAssetColumn};
use crate::data_observability::check_planner::{
    CheckLimits, PlannedDataCheck, PlannedFreshnessRead, PlannedSample,
};
use crate::data_observability::collection::{
    parse_libpq_pairs, resolve_postgres_approved_addresses, verify_postgres_hosts_approved,
    ApprovedHosts,
};
use crate::data_observability::engines::athena::read_athena_connection;
use crate::data_observability::engines::bigquery::read_bigquery_connection;
use crate::data_observability::engines::clickhouse::read_clickhouse_connection;
use crate::data_observability::engines::databricks::read_databricks_connection;
use crate::data_observability::engines::dataverse::{
    get_dataverse_organization, read_dataverse_connection,
};
use crate::data_observability::engines::http::DataCheckRestarts;
use crate::data_observability::engines::mongodb::read_mongo_uri;
use crate::data_observability::engines::oracle::read_oracle_connection;
use crate::data_observability::engines::snowflake::{
    get_snowflake_host, read_snowflake_connection,
};
use crate::data_observability::engines::sql_server::parse_sql_server_connection_string;
use crate::data_observability::engines::{
    open_engine_catalog, CatalogSession, RawColumn, RawTable, UnwatchedTable,
};
use crate::data_observability::failing_rows::mask_read_rows;
use crate::data_observability::lineage::columns::ColumnMapping;
use crate::data_observability::skipped_tables::SkippedTables;
use crate::data_observability::spend_ingest::CollectedJobSpend;
use chrono::{DateTime, Utc};
use ou_database_agent::catalog::{
    is_busy, read_mysql_catalog, read_postgres_catalog, read_view_lineage_of, CatalogRead,
};
use ou_database_agent::rows::{assemble_tables, read_check_rows, read_freshness_age, CheckValue};
use ou_database_agent::session::{Param, ReadOnlySession, SessionError};
use ou_database_agent::work::DatabaseAgentLineageEdge;
use ou_http_kit::outbound_user_agent;
use ou_security_connectors::transport::{ConnectorTransport, GuardedTransport};
use serde_json::{json, Map, Value};
use sqlx::mysql::MySqlConnectOptions;
use sqlx::postgres::PgConnectOptions;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::str::FromStr;
use std::sync::Arc;

/// The most tables one collection reads.
pub const MAX_TABLES_PER_COLLECTION: usize = 5_000;
/// The most columns one collection reads.
pub const MAX_COLUMNS_PER_COLLECTION: usize = 200_000;
/// The most warnings one collection keeps.
pub const MAX_COLLECTION_WARNINGS: usize = 20;
/// The most lineage edges one collection reports.
pub const MAX_LINEAGE_EDGES_PER_COLLECTION: usize = 5_000;
/// The query history a store's first collection reads, and the most any collection reads.
pub const MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS: i64 = 7 * 24 * 60 * 60;
/// Read before the last hour lineage was read in, so a query ending in between is never missed.
pub const QUERY_HISTORY_MARGIN_IN_SECONDS: i64 = 15 * 60;
const HOUR_IN_MS: i64 = 60 * 60 * 1000;

/// What a read replica cannot say, as its database's warning.
pub const READ_REPLICA_WARNING: &str = "This is a read replica. It does not count the writes it replays, or the reads on its primary, so a table's last change comes from its rows and size, and its reads are left out. Connect the primary to count both.";

/// Why the checks that were due wait.
pub const BUSY_DATABASE_WARNING: &str =
    "The database looked busy, so the checks that were due wait for the next collection.";

/// The longest error kept for one check.
pub const MAX_CHECK_ERROR_LENGTH: usize = 500;

/// `getQueryHistoryLookbackInSeconds`: how far back a collection reads the query history, or
/// 0 when it reads no lineage this time - at a store's first collection of each hour, back to
/// the start of the hour of its last collection with a margin; a week at its first.
pub fn query_history_lookback_in_seconds(
    last_collected_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> i64 {
    let Some(last) = last_collected_at else {
        return MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS;
    };
    let last_hour = last.timestamp_millis().div_euclid(HOUR_IN_MS);
    if now.timestamp_millis().div_euclid(HOUR_IN_MS) <= last_hour {
        return 0;
    }
    MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS.min(
        (now.timestamp_millis() - last_hour * HOUR_IN_MS).div_euclid(1000)
            + QUERY_HISTORY_MARGIN_IN_SECONDS,
    )
}

/// One table of a collection.
#[derive(Debug, Clone, PartialEq)]
pub struct CollectedTable {
    /// Its schema.
    pub schema: String,
    /// Its name.
    pub name: String,
    /// Its kind (`DataAssetKind`).
    pub kind: String,
    /// Its rows, by the engine's statistics.
    pub estimated_rows: Option<u64>,
    /// Its size.
    pub size_in_bytes: Option<u64>,
    /// A counter that grows with every insert, update and delete.
    pub write_count: Option<u64>,
    /// How long ago the engine says the table last changed.
    pub seconds_since_change: Option<u64>,
    /// A counter that grows with every read.
    pub read_count: Option<u64>,
    /// How long ago the engine says the table was last read.
    pub seconds_since_read: Option<u64>,
    /// Its columns; none when the collection could not read all of them.
    pub columns: Option<Vec<DataAssetColumn>>,
    /// Whether the columns were worked out from its data, not read from a schema.
    pub columns_are_inferred: bool,
    /// Whether `seconds_since_change` came from the table's freshness column.
    pub is_change_time_from_data: bool,
    /// Whether this collection left its columns unread by design.
    pub columns_not_read: bool,
    /// A Dataverse table's entity set name.
    pub entity_set_name: Option<String>,
}

/// One table feeding another, as the database itself shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectedLineageEdge {
    /// `Query History` or `View Definition`.
    pub source: String,
    /// The upstream table's database, when it is another's.
    pub upstream_database: Option<String>,
    /// The upstream table's schema.
    pub upstream_schema: String,
    /// The upstream table.
    pub upstream_table: String,
    /// The downstream table's schema.
    pub downstream_schema: String,
    /// The downstream table.
    pub downstream_table: String,
    /// How long ago the last query that moved the data ended; none for a view.
    pub seconds_since_seen: Option<u64>,
    /// Whose queries moved it; none for a view.
    pub seen_by: Option<String>,
    /// Column-to-column lineage mappings when known (Snowflake `ACCESS_HISTORY`, OpenLineage).
    pub column_mappings: Vec<ColumnMapping>,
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

/// The database a collection read: its name, host and port. Never a credential.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableHealthTarget {
    /// The database's name.
    pub database_name: Option<String>,
    /// Its host.
    pub host: Option<String>,
    /// Its port.
    pub port: Option<u16>,
}

impl TableHealthTarget {
    /// The target as the store keeps it (`tableHealthTarget`).
    pub fn to_json(&self) -> Value {
        json!({
            "databaseName": self.database_name,
            "host": self.host,
            "port": self.port,
        })
    }
}

/// What one run of a check read, or why it could not run.
#[derive(Debug, Clone, PartialEq)]
pub struct DataCheckRunResult {
    /// The check.
    pub check_id: String,
    /// What it read.
    pub values: Vec<CheckValue>,
    /// Why it could not run, sanitized.
    pub error: Option<String>,
    /// A few of the rows it found failing, already masked, when the project keeps them.
    pub failing_rows: Option<Vec<Map<String, Value>>>,
    /// Why its first try failed for a moment, when it ran when started again.
    pub restarted_after: Option<String>,
}

impl DataCheckRunResult {
    /// A check that could not run.
    pub fn failed(check_id: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            check_id: check_id.into(),
            values: Vec::new(),
            error: Some(error.into()),
            failing_rows: None,
            restarted_after: None,
        }
    }
}

/// What one collection read.
#[derive(Debug, Clone, PartialEq)]
pub struct TableHealthSnapshot {
    /// The engine read.
    pub engine: String,
    /// When.
    pub collected_at: DateTime<Utc>,
    /// The tables.
    pub tables: Vec<CollectedTable>,
    /// False when the table list was cut at its limit, so absence proves nothing.
    pub is_complete: bool,
    /// What the collection could not read.
    pub warnings: Vec<String>,
    /// The database read.
    pub target: Option<TableHealthTarget>,
    /// What each due check read; none when no check ran.
    pub check_results: Option<Vec<DataCheckRunResult>>,
    /// How long the engine's counters have counted for.
    pub seconds_since_stats_reset: Option<u64>,
    /// Tables feeding others, as the database shows it; none when not read this time.
    pub lineage: Option<Vec<CollectedLineageEdge>>,
    /// Whether every view's definition was read.
    pub is_view_lineage_complete: bool,
    /// Warehouse spend jobs collected from query history (Snowflake, BigQuery).
    pub spend: Option<Vec<CollectedJobSpend>>,
    /// Remembered refused tables to persist (`None` = unchanged, `Some(None)` = clear, `Some(Some(s))` = save).
    pub skipped_tables: Option<Option<SkippedTables>>,
    /// Tables still in the database that are no longer watched (Dataverse `#12552`).
    pub unwatched_tables: Option<Vec<UnwatchedTable>>,
}

/// How a collection reads a store.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableHealthCollectOptions {
    /// The most tables.
    pub max_tables: usize,
    /// The most columns.
    pub max_columns: usize,
    /// The store's scan exclusions.
    pub exclusions: Vec<String>,
    /// The store's due checks.
    pub checks: Vec<PlannedDataCheck>,
    /// The tables whose change time comes from a column of their own.
    pub freshness_reads: Vec<PlannedFreshnessRead>,
    /// The most bytes one of those reads may scan, where the warehouse bills by them.
    pub freshness_max_bytes_scanned: Option<u64>,
    /// Leave the checks for the next collection when the database is busy.
    pub wait_when_busy: bool,
    /// How far back to read the query history; 0 reads no lineage.
    pub query_history_lookback_in_seconds: i64,
    /// Tables the database refused at earlier collections (`tableHealthSkippedTables`).
    pub skipped_tables: Option<SkippedTables>,
    /// Tables explicitly named to watch on the store (`watchedTables`, Dataverse).
    pub watched_tables: Vec<String>,
}

/// Normalizes scan exclusions for matching (`readExclusions`).
pub fn read_exclusions(exclusions: &[String]) -> HashSet<String> {
    ou_database_agent::rows::read_exclusions(exclusions)
}

/// Whether `schema.name` matches any scan exclusion (`isExcluded`).
pub fn is_excluded(schema: &str, name: &str, excluded: &HashSet<String>) -> bool {
    ou_database_agent::rows::is_table_excluded(schema, name, excluded)
}

impl TableHealthCollectOptions {
    /// `DEFAULT_COLLECT_OPTIONS`.
    pub fn new() -> Self {
        Self {
            max_tables: MAX_TABLES_PER_COLLECTION,
            max_columns: MAX_COLUMNS_PER_COLLECTION,
            ..Self::default()
        }
    }
}

/// The scheme MariaDB connection strings may use.
fn without_mariadb_scheme(value: &str) -> String {
    let trimmed = value.trim();
    match trimmed.get(..10) {
        Some(prefix) if prefix.eq_ignore_ascii_case("mariadb://") => {
            format!("mysql://{}", &trimmed[10..])
        }
        _ => trimmed.to_string(),
    }
}

/// `getConnectionSecrets`: the whole string, its password (as written and decoded) and its
/// `user:password`, and every `Password=`, `Pwd=`, `ClientSecret=` and `Secret=` value - to take
/// out of error messages. Longest first; none shorter than three characters.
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
    match url::Url::parse(&normalized) {
        Ok(parsed) => {
            if let Some(password) = parsed.password().filter(|p| !p.is_empty()) {
                add(password.to_string());
                add(percent_decode(password).unwrap_or_else(|| password.to_string()));
                add(format!("{}:{password}", parsed.username()));
            }
        }
        Err(_) => {
            // A URL's user and password, read by hand: scheme://user:password@...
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
        let key = key.trim().to_lowercase();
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
    // A JSON connection (Snowflake, BigQuery, Databricks) or a BI tool's credentials: each value
    // of a key that names a secret.
    if ou_database_agent::js::js_trim(connection_string).starts_with('{') {
        if let Ok(value) = serde_json::from_str::<Value>(connection_string) {
            add_json_secrets(&value, &mut add, 0);
        }
    }
    secrets.retain(|secret| secret.encode_utf16().count() >= 3);
    // Longest first, the order kept among equals.
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.encode_utf16().count()));
    secrets
}

/// `SECRET_KEY`: a key whose value is a credential - a password, a token, a key, a secret
/// (`/pass|pwd|secret|token|key|credential/i`).
fn is_secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["pass", "pwd", "secret", "token", "key", "credential"]
        .iter()
        .any(|word| key.contains(word))
}

/// `addJsonSecrets`: each string whose key names a credential, as written and as JSON writes it
/// inside its quotes, at most four objects deep.
fn add_json_secrets(value: &Value, add: &mut dyn FnMut(String), depth: usize) {
    if depth > 3 {
        return;
    }
    let entries: Vec<(String, &Value)> = match value {
        Value::Object(fields) => fields
            .iter()
            .map(|(key, item)| (key.clone(), item))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(at, item)| (at.to_string(), item))
            .collect(),
        _ => return,
    };
    for (key, item) in entries {
        match item {
            Value::String(text) if is_secret_key(&key) => {
                add(text.clone());
                let quoted = serde_json::to_string(text).unwrap_or_default();
                if let Some(inside) = quoted.strip_prefix('"').and_then(|q| q.strip_suffix('"')) {
                    add(inside.to_string());
                }
            }
            Value::Object(_) | Value::Array(_) => add_json_secrets(item, add, depth + 1),
            _ => {}
        }
    }
}

fn percent_decode(text: &str) -> Option<String> {
    percent_encoding::percent_decode_str(text)
        .decode_utf8()
        .ok()
        .map(|decoded| decoded.into_owned())
}

/// `^[a-z][a-z0-9+.-]*://([^:@/]*):([^@/]*)@`, case-insensitive.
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

/// `sanitizeErrorMessage`: every secret out, the first line, 300 characters at most.
pub fn sanitize_error_message(message: &str, secrets: &[String]) -> String {
    let mut text = message.to_string();
    for secret in secrets {
        text = text.replace(secret.as_str(), "****");
    }
    let first_line = text.split('\n').next().unwrap_or_default();
    ou_database_agent::js::utf16_prefix(first_line, 300).to_string()
}

const MAX_TARGET_NAME_LENGTH: usize = 240;

/// `readName`: a name a span carries - never a path, a query or a credential.
fn read_target_name(value: Option<&str>) -> Option<String> {
    let name = ou_database_agent::js::js_trim(value?);
    (!name.is_empty()
        && ou_database_agent::js::utf16_len(name) <= MAX_TARGET_NAME_LENGTH
        && !name.chars().any(|c| {
            ou_database_agent::js::is_js_white_space(c) || matches!(c, '/' | '?' | '#' | '@')
        }))
    .then(|| name.to_string())
}

fn read_target_port(value: Option<&str>) -> Option<u16> {
    let number = ou_database_agent::js::js_string_to_number(value?);
    (number.fract() == 0.0 && number > 0.0 && number < 65536.0).then_some(number as u16)
}

fn is_url(value: &str) -> bool {
    let Some((scheme, _)) = value.split_once("://") else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

/// `readConnectionTarget` for all twelve Data Observability engines: its database, host and port,
/// never a credential (`TableHealthTarget.ts`).
pub fn read_connection_target(engine: &str, connection_string: &str) -> Option<TableHealthTarget> {
    let value = connection_string.trim();
    if value.is_empty() {
        return None;
    }

    match engine {
        "bigquery" => {
            let bq = read_bigquery_connection(value).ok()?;
            return Some(TableHealthTarget {
                database_name: read_target_name(Some(&bq.project_id)),
                host: None,
                port: None,
            });
        }
        "snowflake" => {
            let sf = read_snowflake_connection(value).ok()?;
            return Some(TableHealthTarget {
                database_name: read_target_name(Some(&sf.database)),
                host: read_target_name(Some(&get_snowflake_host(&sf.account))),
                port: Some(443),
            });
        }
        "clickhouse" => {
            let ch = read_clickhouse_connection(value).ok()?;
            return Some(TableHealthTarget {
                database_name: read_target_name(ch.database.as_deref()),
                host: read_target_name(Some(&ch.host)),
                port: Some(ch.port).filter(|&p| p > 0),
            });
        }
        "databricks" => {
            let dbx = read_databricks_connection(value).ok()?;
            return Some(TableHealthTarget {
                database_name: read_target_name(Some(&dbx.catalog)),
                host: read_target_name(Some(&dbx.host)),
                port: Some(443),
            });
        }
        "athena" => {
            let ath = read_athena_connection(value).ok()?;
            return Some(TableHealthTarget {
                database_name: read_target_name(Some(&ath.database)),
                host: read_target_name(Some(&format!("athena.{}.amazonaws.com", ath.region))),
                port: Some(443),
            });
        }
        "dataverse" => {
            let dv = read_dataverse_connection(value).ok()?;
            return Some(TableHealthTarget {
                database_name: read_target_name(Some(get_dataverse_organization(&dv.host))),
                host: read_target_name(Some(&dv.host)),
                port: Some(443),
            });
        }
        "mongodb" => {
            let uri = read_mongo_uri(value)?;
            let first = uri.hosts.first()?;
            return Some(TableHealthTarget {
                database_name: read_target_name(uri.database.as_deref()),
                host: read_target_name(Some(&first.host)),
                port: first.port,
            });
        }
        "oracle" => {
            let ora = read_oracle_connection(value).ok()?;
            let stripped = ora
                .connect_string
                .strip_prefix("//")
                .unwrap_or(&ora.connect_string);
            let before_query = stripped.split('?').next().unwrap_or(stripped);
            let (host_port, service) = match before_query.split_once('/') {
                Some((hp, svc)) => (hp, Some(svc)),
                None => (before_query, None),
            };
            let (host, port_str) = match host_port.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (host_port, None),
            };
            if host.is_empty() || host.contains('(') {
                return None;
            }
            return Some(TableHealthTarget {
                database_name: read_target_name(service),
                host: read_target_name(Some(host)),
                port: read_target_port(port_str.or(Some("1521"))),
            });
        }
        "sqlserver" => {
            let parsed = parse_sql_server_connection_string(value).ok()?;
            let host_base = parsed.host.split('\\').next().unwrap_or(&parsed.host);
            return Some(TableHealthTarget {
                database_name: read_target_name(parsed.database.as_deref()),
                host: read_target_name(Some(host_base)),
                port: Some(parsed.port).filter(|&p| p > 0),
            });
        }
        _ => {}
    }

    if is_url(value) {
        let url = url::Url::parse(value).ok()?;
        let params: std::collections::HashMap<String, String> =
            url.query_pairs().into_owned().collect();
        let path_database = url
            .path()
            .trim_start_matches('/')
            .split('/')
            .next()
            .and_then(percent_decode)
            .unwrap_or_default();
        let database = if path_database.is_empty() {
            params.get("dbname").cloned().unwrap_or_default()
        } else {
            path_database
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
        let Ok(pairs) = parse_libpq_pairs(value) else {
            return None;
        };
        let last = |name: &str| {
            pairs
                .iter()
                .rev()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        return Some(TableHealthTarget {
            database_name: read_target_name(last("dbname")),
            host: read_target_name(last("host")),
            port: read_target_port(last("port")),
        });
    }
    None
}

/// The addresses the egress guard approved for `host`, the host the driver dials.
fn approved_addresses_of<'a>(
    approved: &'a ApprovedHosts,
    host: &str,
) -> Result<&'a [IpAddr], SessionError> {
    approved
        .addresses_of(host)
        .filter(|addresses| !addresses.is_empty())
        .ok_or_else(|| SessionError(format!("Database host {host} could not be reached.")))
}

/// The session `open` makes at the first of `addresses` that answers, each tried in turn; why
/// the last did not, when none did.
async fn open_at_each<F, Fut>(
    addresses: &[IpAddr],
    mut open: F,
) -> Result<ReadOnlySession, SessionError>
where
    F: FnMut(IpAddr) -> Fut,
    Fut: std::future::Future<Output = Result<ReadOnlySession, SessionError>>,
{
    let mut failed = None;
    for &address in addresses {
        match open(address).await {
            Ok(session) => return Ok(session),
            Err(error) => failed = Some(error),
        }
    }
    Err(failed.unwrap_or_else(|| SessionError("No database address to connect to.".to_string())))
}

/// Pins a parsed `MySqlConnectOptions` to the guard-approved IP addresses for its configured host
/// while preserving the original hostname in `tls_sni_servername` (unless the caller already
/// passed an explicit `tls-sni-servername` query override). Never weakens
/// `MySqlSslMode::VerifyIdentity` when dialing the approved IP literal.
fn pin_mysql_options(
    options: MySqlConnectOptions,
    approved: &ApprovedHosts,
    has_explicit_sni: bool,
) -> Result<(Vec<IpAddr>, MySqlConnectOptions), SessionError> {
    let original_host = options
        .get_host()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let addresses = approved_addresses_of(approved, &original_host)?.to_vec();
    let pinned = if has_explicit_sni {
        options
    } else {
        options.tls_sni_servername(&original_host)
    };
    Ok((addresses, pinned))
}

/// How the session of a store's connection string is opened: at an address the egress guard
/// approved for the host it names (`approved`), never by the name again, so a name that resolves
/// elsewhere a moment later is never reached. Both PostgreSQL (`hostaddr`) and MySQL
/// (`tls_sni_servername`) keep certificate hostname verification bound to the original host name
/// when dialing the guard-approved IP literal.
pub(crate) async fn open_session(
    engine: &str,
    connection_string: &str,
    approved: &ApprovedHosts,
) -> Result<ReadOnlySession, SessionError> {
    match engine {
        "postgresql" => {
            verify_postgres_hosts_approved("postgresql", connection_string, approved)
                .map_err(SessionError)?;
            let options =
                PgConnectOptions::from_str(connection_string.trim()).map_err(SessionError::from)?;
            let addresses = resolve_postgres_approved_addresses(
                "postgresql",
                connection_string,
                &options,
                approved,
            )
            .map_err(SessionError)?;
            open_at_each(addresses, |address| {
                ReadOnlySession::open_postgres(options.clone().hostaddr(address))
            })
            .await
        }
        "mysql" => {
            let normalized = without_mariadb_scheme(connection_string);
            let options = MySqlConnectOptions::from_str(&normalized).map_err(SessionError::from)?;
            let has_explicit_sni = url::Url::parse(&normalized)
                .ok()
                .is_some_and(|u| u.query_pairs().any(|(k, _)| k == "tls-sni-servername"));
            let (addresses, pinned) = pin_mysql_options(options, approved, has_explicit_sni)?;
            open_at_each(&addresses, |address| {
                ReadOnlySession::open_mysql(pinned.clone().host(&address.to_string()))
            })
            .await
        }
        other => Err(SessionError(format!(
            "Data Observability cannot collect {other} databases yet."
        ))),
    }
}

/// Whether this server reads `engine`'s catalog itself.
pub fn is_collected_here(engine: &str) -> bool {
    matches!(
        engine,
        "postgresql"
            | "mysql"
            | "sqlserver"
            | "redshift"
            | "snowflake"
            | "bigquery"
            | "clickhouse"
            | "databricks"
            | "athena"
            | "oracle"
            | "mongodb"
            | "dataverse"
    )
}

/// Default guarded HTTP transport for collector HTTP engines when the caller supplies none.
pub fn default_collector_transport() -> Arc<dyn ConnectorTransport> {
    let env = ou_config::EnvSource::from_process_env().unwrap_or_default();
    let mut warnings = Vec::new();
    let block_private = env.parse_switch("BILLING_ENABLED", false, false, &mut warnings)
        || env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            false,
            false,
            &mut warnings,
        );
    Arc::new(GuardedTransport::new(
        block_private,
        outbound_user_agent(&env.app_version()),
    ))
}

fn params_of(params: &[String]) -> Vec<Param> {
    params.iter().cloned().map(Param::Text).collect()
}

async fn read_catalog(
    session: &mut ReadOnlySession,
    options: &TableHealthCollectOptions,
) -> Result<CatalogRead, SessionError> {
    match session.engine() {
        ou_database_agent::work::DatabaseAgentEngine::Postgresql => {
            read_postgres_catalog(
                session,
                options.max_tables,
                options.max_columns,
                READ_REPLICA_WARNING,
            )
            .await
        }
        ou_database_agent::work::DatabaseAgentEngine::Mysql => {
            read_mysql_catalog(session, options.max_tables, options.max_columns).await
        }
    }
}

fn to_collected(table: ou_database_agent::work::DatabaseAgentTable) -> CollectedTable {
    CollectedTable {
        schema: table.schema,
        name: table.name,
        kind: table.kind,
        estimated_rows: table.estimated_rows,
        size_in_bytes: table.size_in_bytes,
        write_count: table.write_count,
        seconds_since_change: table.seconds_since_change,
        read_count: table.read_count,
        seconds_since_read: table.seconds_since_read,
        columns: table.columns,
        columns_are_inferred: false,
        is_change_time_from_data: table.is_change_time_from_data == Some(true),
        columns_not_read: false,
        entity_set_name: None,
    }
}

/// `collectTableHealth`: one store's catalog, its due checks and its freshness columns, read
/// in one session. A database that cannot be reached, or a catalog that cannot be listed, is
/// the error - with every secret of the connection string taken out.
pub async fn collect_table_health(
    engine: &str,
    connection_string: &str,
    approved: &ApprovedHosts,
    options: &TableHealthCollectOptions,
) -> Result<TableHealthSnapshot, String> {
    collect_table_health_with_transport(
        engine,
        connection_string,
        approved,
        options,
        default_collector_transport(),
    )
    .await
}

/// Like [`collect_table_health`], using an explicit [`ConnectorTransport`] for HTTP-based engines.
pub async fn collect_table_health_with_transport(
    engine: &str,
    connection_string: &str,
    approved: &ApprovedHosts,
    options: &TableHealthCollectOptions,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<TableHealthSnapshot, String> {
    let secrets = connection_secrets(connection_string);
    let sanitize = |message: &str| sanitize_error_message(message, &secrets);
    let mut snapshot = if matches!(engine, "postgresql" | "mysql") {
        let mut session = open_session(engine, connection_string, approved)
            .await
            .map_err(|e| sanitize(&e.0))?;
        let result = collect_in_session(&mut session, engine, options, &sanitize).await;
        session.close().await;
        result.map_err(|e| sanitize(&e.0))?
    } else {
        let mut session = open_engine_catalog(engine, connection_string, approved, transport)
            .await
            .map_err(|e| sanitize(&e.message))?;
        let result = collect_in_engine_session(session.as_mut(), engine, options, &sanitize).await;
        session.close().await;
        result.map_err(|e| sanitize(&e))?
    };
    snapshot.target = read_connection_target(engine, connection_string);
    Ok(snapshot)
}

fn assemble_raw_tables(
    tables: Vec<RawTable>,
    columns: Vec<RawColumn>,
    max_tables: usize,
    max_columns: usize,
    exclusions: &[String],
    columns_unknown: &HashSet<String>,
) -> (Vec<CollectedTable>, Vec<String>) {
    let excluded = read_exclusions(exclusions);
    let mut warnings = Vec::new();
    let mut by_table: HashMap<String, Vec<DataAssetColumn>> = HashMap::new();
    for raw_col in &columns {
        by_table
            .entry(data_table_key(&raw_col.schema, &raw_col.table))
            .or_default()
            .push(raw_col.column.clone());
    }
    let columns_complete = columns.len() < max_columns;
    if !columns_complete {
        warnings.push(format!(
            "Column limit of {max_columns} reached: column changes are skipped until fewer tables are watched."
        ));
    }
    if tables.len() >= max_tables {
        warnings.push(format!(
            "Table limit of {max_tables} reached: add schemas to scan exclusions to watch the rest."
        ));
    }

    let mut assembled = Vec::new();
    for table in tables {
        if is_excluded(&table.schema, &table.name, &excluded) {
            continue;
        }
        let key = data_table_key(&table.schema, &table.name);
        let cols = if columns_complete && !columns_unknown.contains(&key) {
            Some(by_table.remove(&key).unwrap_or_default())
        } else {
            None
        };
        assembled.push(CollectedTable {
            schema: table.schema,
            name: table.name,
            kind: table.kind,
            estimated_rows: table.estimated_rows,
            size_in_bytes: table.size_in_bytes,
            write_count: table.write_count,
            seconds_since_change: table.seconds_since_change,
            read_count: table.read_count,
            seconds_since_read: table.seconds_since_read,
            columns: cols,
            columns_are_inferred: table.columns_are_inferred,
            is_change_time_from_data: table.is_change_time_from_data,
            columns_not_read: table.columns_not_read,
            entity_set_name: table.entity_set_name,
        });
    }
    (assembled, warnings)
}

fn limits_of(max_bytes_scanned: Option<u64>) -> Option<CheckLimits> {
    max_bytes_scanned.map(|bytes| CheckLimits {
        max_bytes_scanned: Some(bytes),
    })
}

async fn failing_rows_of_engine(
    session: &mut dyn CatalogSession,
    sample: &PlannedSample,
    values: &[CheckValue],
    limits: Option<&CheckLimits>,
) -> Option<Vec<Map<String, Value>>> {
    if !values.iter().any(|value| value.value > 0.0) {
        return Some(Vec::new());
    }
    session
        .read_aggregate(&sample.sql, &sample.params, limits)
        .await
        .ok()
        .map(|rows| mask_read_rows(&rows, &sample.masked_columns))
}

async fn run_engine_check(
    session: &mut dyn CatalogSession,
    check: &PlannedDataCheck,
    restarts: &mut DataCheckRestarts,
    sanitize: &(dyn Fn(&str) -> String + Sync),
) -> DataCheckRunResult {
    let limits = limits_of(check.max_bytes_scanned);
    let outcome = match session
        .read_aggregate(&check.sql, &check.params, limits.as_ref())
        .await
    {
        Ok(rows) => Ok((rows, None)),
        Err(first) => match restarts.begin_restart(&first).await {
            None => Err(crate::data_observability::engines::http::CheckRunError {
                message: first.into_message(),
                restart_note: None,
            }),
            Some(wait_ms) => {
                match session
                    .read_aggregate(&check.sql, &check.params, limits.as_ref())
                    .await
                {
                    Ok(rows) => Ok((rows, Some(DataCheckRestarts::finish_restart_ok(&first)))),
                    Err(again) => Err(restarts.finish_restart_err(again, wait_ms)),
                }
            }
        },
    };
    match outcome {
        Ok((rows, restarted_after)) => {
            let values = read_check_rows(&check.check_type, check.is_segmented, &rows);
            let failing_rows = match &check.sample {
                Some(sample) => {
                    failing_rows_of_engine(session, sample, &values, limits.as_ref()).await
                }
                None => None,
            };
            DataCheckRunResult {
                check_id: check.check_id.clone(),
                values,
                error: None,
                failing_rows,
                restarted_after: restarted_after.map(|msg| sanitize(&msg)),
            }
        }
        Err(err) => DataCheckRunResult::failed(
            check.check_id.clone(),
            err.describe(sanitize, MAX_CHECK_ERROR_LENGTH),
        ),
    }
}

async fn collect_in_engine_session(
    session: &mut dyn CatalogSession,
    engine: &str,
    options: &TableHealthCollectOptions,
    sanitize: &(dyn Fn(&str) -> String + Sync),
) -> Result<TableHealthSnapshot, String> {
    let collected_at = crate::data_observability::js::to_ms(Utc::now());
    let read = session.read(options).await.map_err(|e| e.into_message())?;

    let mut warnings: Vec<String> = read.warnings.clone();

    let (lineage_edges, is_view_lineage_complete) = if options.query_history_lookback_in_seconds > 0
    {
        match session.read_lineage(options).await {
            Ok(lin) => {
                warnings.extend(lin.warnings);
                let excluded = read_exclusions(&options.exclusions);
                let filtered: Vec<CollectedLineageEdge> = lin
                    .edges
                    .into_iter()
                    .filter(|edge| {
                        !is_excluded(&edge.downstream_schema, &edge.downstream_table, &excluded)
                            && !is_excluded(&edge.upstream_schema, &edge.upstream_table, &excluded)
                    })
                    .take(MAX_LINEAGE_EDGES_PER_COLLECTION)
                    .collect();
                (Some(filtered), lin.is_view_lineage_complete)
            }
            Err(err) => {
                warnings.push(format!(
                    "Lineage could not be read: {}",
                    ou_database_agent::js::utf16_prefix(&err.message, 200)
                ));
                (None, false)
            }
        }
    } else {
        (None, false)
    };

    let spend = if options.query_history_lookback_in_seconds > 0 {
        match session.read_spend(options).await {
            Ok(sp) => {
                warnings.extend(sp.warnings);
                sp.is_read.then_some(sp.jobs)
            }
            Err(err) => {
                warnings.push(format!(
                    "Warehouse spend could not be read: {}",
                    ou_database_agent::js::utf16_prefix(&err.message, 200)
                ));
                None
            }
        }
    } else {
        None
    };

    let has_reads = !options.checks.is_empty() || !options.freshness_reads.is_empty();
    let waits = if has_reads && options.wait_when_busy {
        session.is_busy().await.unwrap_or(false)
    } else {
        false
    };

    let mut check_results = Vec::new();
    let mut restarts = DataCheckRestarts::new();
    if !waits {
        for check in &options.checks {
            check_results.push(run_engine_check(session, check, &mut restarts, sanitize).await);
        }
    }

    let mut freshness_ages: Vec<(String, Option<u64>)> = Vec::new();
    let freshness_limits = limits_of(options.freshness_max_bytes_scanned);
    if !waits {
        for item in &options.freshness_reads {
            let Some(sql) = &item.sql else {
                freshness_ages.push((item.table_key.clone(), None));
                continue;
            };
            let read = session.read_aggregate(sql, &item.params, freshness_limits.as_ref());
            match read.await {
                Ok(rows) => freshness_ages.push((
                    item.table_key.clone(),
                    rows.first()
                        .and_then(|row| read_freshness_age(row.get("value"), collected_at)),
                )),
                Err(error) => warnings.push(format!(
                    "The freshness column of {} could not be read: {}",
                    item.table_key,
                    ou_database_agent::js::utf16_prefix(&error.message, 200)
                )),
            }
        }
    }

    if waits {
        warnings.push(BUSY_DATABASE_WARNING.to_string());
    }

    let table_count = read.tables.len();
    let (mut tables, assemble_warnings) = assemble_raw_tables(
        read.tables,
        read.columns,
        options.max_tables,
        options.max_columns,
        &options.exclusions,
        &read.columns_unknown,
    );
    for table in &mut tables {
        let key = data_table_key(&table.schema, &table.name);
        if let Some((_, age)) = freshness_ages.iter().find(|(k, _)| *k == key) {
            table.seconds_since_change = *age;
            table.is_change_time_from_data = true;
        }
    }

    let mut all_warnings: Vec<String> = warnings.iter().map(|w| sanitize(w)).collect();
    all_warnings.extend(assemble_warnings);
    all_warnings.truncate(MAX_COLLECTION_WARNINGS);

    Ok(TableHealthSnapshot {
        engine: engine.to_string(),
        collected_at,
        tables,
        is_complete: !read.is_table_list_partial && table_count < options.max_tables,
        warnings: all_warnings,
        target: None,
        check_results: (!options.checks.is_empty() && !waits).then_some(check_results),
        seconds_since_stats_reset: read.seconds_since_stats_reset,
        lineage: lineage_edges,
        is_view_lineage_complete,
        spend,
        skipped_tables: read.skipped_tables,
        unwatched_tables: read.unwatched_tables,
    })
}

async fn collect_in_session(
    session: &mut ReadOnlySession,
    engine: &str,
    options: &TableHealthCollectOptions,
    sanitize: &(dyn Fn(&str) -> String + Sync),
) -> Result<TableHealthSnapshot, SessionError> {
    // To the millisecond, as Node's `new Date()` is.
    let collected_at = crate::data_observability::js::to_ms(Utc::now());
    let read = read_catalog(session, options).await?;
    // Lineage is extra: an engine that cannot say it never fails the collection.
    let lineage = if options.query_history_lookback_in_seconds > 0 {
        Some(read_view_lineage_of(session).await)
    } else {
        None
    };
    let has_reads = !options.checks.is_empty() || !options.freshness_reads.is_empty();
    let waits = has_reads && options.wait_when_busy && is_busy(session).await;
    let mut check_results = Vec::new();
    if !waits {
        // Each check on its own: one that cannot run never stops the others.
        for check in &options.checks {
            check_results.push(run_check(session, check, sanitize).await);
        }
    }
    let mut freshness_ages: Vec<(String, Option<u64>)> = Vec::new();
    let mut freshness_warnings = Vec::new();
    if !waits {
        for item in &options.freshness_reads {
            let Some(sql) = &item.sql else {
                freshness_ages.push((item.table_key.clone(), None));
                continue;
            };
            match session.rows(sql, &params_of(&item.params)).await {
                Ok(rows) => freshness_ages.push((
                    item.table_key.clone(),
                    rows.first()
                        .and_then(|row| read_freshness_age(row.get("value"), collected_at)),
                )),
                Err(error) => freshness_warnings.push(format!(
                    "The freshness column of {} could not be read: {}",
                    item.table_key,
                    ou_database_agent::js::utf16_prefix(&error.0, 200)
                )),
            }
        }
    }

    let mut warnings: Vec<String> = read.warnings.clone();
    if let Some(lineage) = &lineage {
        warnings.extend(lineage.warning.clone());
    }
    if waits {
        warnings.push(BUSY_DATABASE_WARNING.to_string());
    }
    warnings.extend(freshness_warnings);
    let warnings: Vec<String> = warnings.iter().map(|w| sanitize(w)).collect();

    let table_count = read.tables.len();
    let assembled = assemble_tables(
        read.tables,
        read.columns,
        options.max_tables,
        options.max_columns,
        &options.exclusions,
        &HashSet::new(),
    );
    let mut all_warnings = warnings;
    all_warnings.extend(assembled.warnings);
    all_warnings.truncate(MAX_COLLECTION_WARNINGS);
    let excluded = ou_database_agent::rows::read_exclusions(&options.exclusions);
    let tables = assembled
        .tables
        .into_iter()
        .map(|table| {
            let mut table = to_collected(table);
            let key = data_table_key(&table.schema, &table.name);
            if let Some((_, age)) = freshness_ages.iter().find(|(k, _)| *k == key) {
                table.seconds_since_change = *age;
                table.is_change_time_from_data = true;
            }
            table
        })
        .collect();
    let (lineage_edges, is_view_lineage_complete) = match lineage {
        Some(lineage) => (
            Some(
                lineage
                    .edges
                    .into_iter()
                    .filter(|edge| {
                        !ou_database_agent::rows::is_table_excluded(
                            &edge.downstream_schema,
                            &edge.downstream_table,
                            &excluded,
                        ) && !ou_database_agent::rows::is_table_excluded(
                            &edge.upstream_schema,
                            &edge.upstream_table,
                            &excluded,
                        )
                    })
                    .take(MAX_LINEAGE_EDGES_PER_COLLECTION)
                    .map(CollectedLineageEdge::from)
                    .collect(),
            ),
            lineage.is_complete,
        ),
        None => (None, false),
    };
    Ok(TableHealthSnapshot {
        engine: engine.to_string(),
        collected_at,
        tables,
        is_complete: table_count < options.max_tables,
        warnings: all_warnings,
        target: None,
        check_results: (!options.checks.is_empty() && !waits).then_some(check_results),
        seconds_since_stats_reset: read.seconds_since_stats_reset,
        lineage: lineage_edges,
        is_view_lineage_complete,
        spend: None,
        skipped_tables: None,
        unwatched_tables: None,
    })
}

/// A few of a check's failing rows, masked, when the project keeps them and the check found any
/// (`readFailingRowsOf`): none read when it found none; nothing said of them when they could not
/// be read - they are extra to the number the check read, which stands without them.
async fn failing_rows_of(
    session: &mut ReadOnlySession,
    sample: &PlannedSample,
    values: &[CheckValue],
) -> Option<Vec<Map<String, Value>>> {
    if !values.iter().any(|value| value.value > 0.0) {
        return Some(Vec::new());
    }
    session
        .rows(&sample.sql, &params_of(&sample.params))
        .await
        .ok()
        .map(|rows| mask_read_rows(&rows, &sample.masked_columns))
}

/// `readCheckValues`: what `checks` read, in one read-only session of the store - each check on
/// its own, its failure the database's words with every secret of the connection string taken
/// out. A database that cannot be reached is the error, sanitized the same way.
pub async fn read_check_values(
    engine: &str,
    connection_string: &str,
    approved: &ApprovedHosts,
    checks: &[PlannedDataCheck],
) -> Result<Vec<DataCheckRunResult>, String> {
    read_check_values_with_transport(
        engine,
        connection_string,
        approved,
        checks,
        default_collector_transport(),
    )
    .await
}

/// Like [`read_check_values`], using an explicit [`ConnectorTransport`] for HTTP-based engines.
pub async fn read_check_values_with_transport(
    engine: &str,
    connection_string: &str,
    approved: &ApprovedHosts,
    checks: &[PlannedDataCheck],
    transport: Arc<dyn ConnectorTransport>,
) -> Result<Vec<DataCheckRunResult>, String> {
    if checks.is_empty() {
        return Ok(Vec::new());
    }
    let secrets = connection_secrets(connection_string);
    let sanitize = |message: &str| sanitize_error_message(message, &secrets);
    if matches!(engine, "postgresql" | "mysql") {
        let mut session = open_session(engine, connection_string, approved)
            .await
            .map_err(|e| sanitize(&e.0))?;
        let mut results = Vec::with_capacity(checks.len());
        for check in checks {
            results.push(run_check(&mut session, check, &sanitize).await);
        }
        session.close().await;
        Ok(results)
    } else {
        let mut session = open_engine_catalog(engine, connection_string, approved, transport)
            .await
            .map_err(|e| sanitize(&e.message))?;
        let mut results = Vec::with_capacity(checks.len());
        let mut restarts = DataCheckRestarts::new();
        for check in checks {
            results.push(run_engine_check(session.as_mut(), check, &mut restarts, &sanitize).await);
        }
        session.close().await;
        Ok(results)
    }
}

/// One check's aggregate, read-only; its failure the database's words, sanitized.
async fn run_check(
    session: &mut ReadOnlySession,
    check: &PlannedDataCheck,
    sanitize: &(dyn Fn(&str) -> String + Sync),
) -> DataCheckRunResult {
    match session.rows(&check.sql, &params_of(&check.params)).await {
        Ok(rows) => {
            let values = read_check_rows(&check.check_type, check.is_segmented, &rows);
            let failing_rows = match &check.sample {
                Some(sample) => failing_rows_of(session, sample, &values).await,
                None => None,
            };
            DataCheckRunResult {
                check_id: check.check_id.clone(),
                values,
                error: None,
                failing_rows,
                restarted_after: None,
            }
        }
        Err(error) => DataCheckRunResult::failed(
            check.check_id.clone(),
            ou_database_agent::js::utf16_prefix(&sanitize(&error.0), MAX_CHECK_ERROR_LENGTH),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::engines::http::{DataSourceBusy, EngineError, EngineErrorInner};
    use crate::data_observability::engines::{CatalogRead, LineageRead, SpendRead};
    use crate::data_observability::spend_ingest::CollectedJobSpend;
    use async_trait::async_trait;
    use ou_database_agent::rows::{Cell, Row};
    use ou_http_kit::testing::{TestCa, TestError};
    use ou_security_connectors::transport::{HttpBody, HttpRequest, HttpResponse, TransportError};
    use ou_testkit::{DatabaseProtocol, TlsDatabase};
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use sqlx::mysql::MySqlSslMode;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn lineage_is_read_at_each_hours_first_collection() -> Result<(), chrono::ParseError> {
        let at = |text: &str| DateTime::parse_from_rfc3339(text).map(|t| t.to_utc());
        assert_eq!(
            query_history_lookback_in_seconds(None, at("2026-01-01T00:00:00Z")?),
            MAX_QUERY_HISTORY_LOOKBACK_IN_SECONDS
        );
        assert_eq!(
            query_history_lookback_in_seconds(
                Some(at("2026-01-01T10:05:00Z")?),
                at("2026-01-01T10:55:00Z")?
            ),
            0
        );
        assert_eq!(
            query_history_lookback_in_seconds(
                Some(at("2026-01-01T10:55:00Z")?),
                at("2026-01-01T11:00:30Z")?
            ),
            3630 + 900
        );
        Ok(())
    }

    #[test]
    fn secrets_are_taken_out_of_errors() {
        let secrets = connection_secrets("postgres://reader:s3cr%3Et@db.internal:5432/shop");
        assert!(secrets.contains(&"s3cr%3Et".to_string()));
        assert!(secrets.contains(&"s3cr>t".to_string()));
        assert_eq!(
            sanitize_error_message("password authentication failed for s3cr>t\nmore", &secrets),
            "password authentication failed for ****"
        );
        let json = connection_secrets(
            r#"{"account": "acme", "auth": {"privateKey": "-----BEGIN\nKEY", "user": "reader"}, "clientSecret": "s3cr3t"}"#,
        );
        assert!(json.contains(&"-----BEGIN\nKEY".to_string()));
        assert!(json.contains(&r"-----BEGIN\nKEY".to_string()));
        assert!(json.contains(&"s3cr3t".to_string()));
        assert!(!json.contains(&"reader".to_string()));
        assert!(!json.contains(&"acme".to_string()));
        let ado = connection_secrets("Server=x;User Id=a;Password='p@ss;word'");
        assert!(ado.iter().any(|s| s == "'p@ss"), "{ado:?}");
    }

    #[test]
    fn the_target_names_the_database_never_a_login() {
        assert_eq!(
            read_connection_target(
                "postgresql",
                "postgres://u:p@db.example.com:6432/shop?sslmode=require"
            ),
            Some(TableHealthTarget {
                database_name: Some("shop".to_string()),
                host: Some("db.example.com".to_string()),
                port: Some(6432),
            })
        );
        assert_eq!(
            read_connection_target(
                "postgresql",
                "host=db.local port=5433 dbname='my db' user=x"
            ),
            Some(TableHealthTarget {
                database_name: None,
                host: Some("db.local".to_string()),
                port: Some(5433),
            })
        );
        assert_eq!(
            read_connection_target("mysql", "mariadb://u:p@maria:3306/app"),
            Some(TableHealthTarget {
                database_name: Some("app".to_string()),
                host: Some("maria".to_string()),
                port: Some(3306),
            })
        );
    }

    #[tokio::test]
    async fn open_session_refuses_keyword_value_file_params_and_unapproved_hostaddr() {
        let mut approved = ApprovedHosts::default();
        approved.approve("db.example.com", vec![IpAddr::from([198, 51, 100, 1])]);

        let file_err = open_session(
            "postgresql",
            "host=db.example.com sslrootcert=/etc/passwd dbname=app",
            &approved,
        )
        .await
        .err()
        .map(|e| e.0)
        .unwrap_or_default();
        assert!(
            file_err.contains("sslrootcert"),
            "expected file-param refusal, got: {file_err}"
        );

        for payload in [
            "host=db.example.com hostaddr=169.254.169.254 dbname=app",
            "postgres://u:p@db.example.com/app?hostaddr=169.254.169.254",
        ] {
            let hostaddr_err = open_session("postgresql", payload, &approved)
                .await
                .err()
                .map(|e| e.0)
                .unwrap_or_default();
            assert_eq!(
                hostaddr_err, "Database host 169.254.169.254 could not be reached.",
                "{payload}"
            );
        }
    }

    /// `sslmode=verify-ca`, and MySQL's `ssl-mode=VERIFY_CA`, check who signed a certificate and
    /// not the name in it.
    #[tokio::test]
    async fn a_connection_that_checks_the_authority_alone_reads_the_database(
    ) -> Result<(), TestError> {
        ou_runtime::choose_tls_cryptography();
        let ca = TestCa::new("Database CA")?;
        let trusted = ca.pem_file()?;
        let mut approved = ApprovedHosts::default();
        approved.approve("127.0.0.1", vec![IpAddr::from([127, 0, 0, 1])]);
        for (engine, scheme, protocol, settings, expected) in [
            // A connection saved here names no file, so it trusts the public authorities alone.
            (
                "postgresql",
                "postgres",
                DatabaseProtocol::Postgres,
                "sslmode=verify-ca".to_string(),
                "certificate",
            ),
            (
                "redshift",
                "redshift",
                DatabaseProtocol::Postgres,
                "sslmode=verify-ca".to_string(),
                "certificate",
            ),
            (
                "mysql",
                "mysql",
                DatabaseProtocol::MySql,
                "ssl-mode=VERIFY_CA".to_string(),
                "certificate",
            ),
            (
                "mysql",
                "mysql",
                DatabaseProtocol::MySql,
                format!("ssl-mode=VERIFY_CA&ssl-ca={}", trusted.path().display()),
                TlsDatabase::REFUSAL,
            ),
        ] {
            let database =
                TlsDatabase::start(protocol, ca.server_config(&["db.example.com"])?).await?;
            let url = format!(
                "{scheme}://reader:made-up@127.0.0.1:{}/shop?{settings}",
                database.port()
            );
            let error =
                collect_table_health(engine, &url, &approved, &TableHealthCollectOptions::new())
                    .await
                    .err()
                    .ok_or("the database let someone in")?;
            assert!(error.contains(expected), "{engine}?{settings}: {error}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn mysql_verify_identity_enforces_original_hostname_when_dialing_approved_ip() {
        // 1. pin_mysql_options never downgrades VerifyIdentity to VerifyCa.
        let mut approved = ApprovedHosts::default();
        approved.approve("expected-host.example", vec![IpAddr::from([127, 0, 0, 1])]);
        let parsed = MySqlConnectOptions::from_str(
            "mysql://user:pass@expected-host.example:3306/db?ssl-mode=VERIFY_IDENTITY",
        );
        assert!(parsed.is_ok());
        if let Ok(opts) = parsed {
            let pinned = pin_mysql_options(opts, &approved, false);
            assert!(pinned.is_ok());
            if let Ok((addrs, opts)) = pinned {
                assert_eq!(addrs, vec![IpAddr::from([127, 0, 0, 1])]);
                assert!(matches!(opts.get_ssl_mode(), MySqlSslMode::VerifyIdentity));
            }
        }

        // 2. Build a test CA and two CA-signed leaf certs: one for other-host.example, one for
        // expected-host.example.
        let Ok(ca_key) = rcgen::KeyPair::generate() else {
            return;
        };
        let mut ca_params = rcgen::CertificateParams::default();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let Ok(ca_cert) = ca_params.self_signed(&ca_key) else {
            return;
        };
        let ca_pem = ca_cert.pem();

        let sign_leaf = |dns_name: &str| -> Option<(Vec<u8>, Vec<u8>)> {
            let leaf_key = rcgen::KeyPair::generate().ok()?;
            let params = rcgen::CertificateParams::new(vec![dns_name.to_string()]).ok()?;
            let issuer = rcgen::Issuer::new(ca_params.clone(), &ca_key);
            let leaf = params.signed_by(&leaf_key, &issuer).ok()?;
            Some((
                leaf.pem().into_bytes(),
                leaf_key.serialize_pem().into_bytes(),
            ))
        };

        let Some((wrong_cert_pem, wrong_key_pem)) = sign_leaf("other-host.example") else {
            return;
        };
        let Some((right_cert_pem, right_key_pem)) = sign_leaf("expected-host.example") else {
            return;
        };

        let ca_path = std::env::temp_dir().join(format!(
            "ou-mysql-verify-identity-ca-{}.pem",
            uuid::Uuid::new_v4()
        ));
        if std::fs::write(&ca_path, ca_pem.as_bytes()).is_err() {
            return;
        }

        // MySQL 8.0.18 Initial Handshake v10 payload with SSL capability enabled.
        const MYSQL_HANDSHAKE_V10: &[u8] = b"\n8.0.18\x00\x19\x00\x00\x00\x114aB0c\x06g\x00\xff\xff\xff\x02\x00\xff\xc7\x15\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00tL\x03s\x0f[4\rl4. \x00caching_sha2_password\x00";

        async fn run_mock_mysql_tls_server(
            cert_pem: Vec<u8>,
            key_pem: Vec<u8>,
        ) -> Option<(u16, tokio::task::JoinHandle<Result<Option<String>, String>>)> {
            let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&cert_pem)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            let key = PrivateKeyDer::from_pem_slice(&key_pem).ok()?;
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let server_config = rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .ok()?
                .with_no_client_auth()
                .with_single_cert(certs, key)
                .ok()?;
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.ok()?;
            let port = listener.local_addr().ok()?.port();

            let handle = tokio::spawn(async move {
                let (mut tcp, _) = listener
                    .accept()
                    .await
                    .map_err(|e| format!("accept: {e}"))?;
                let len = MYSQL_HANDSHAKE_V10.len();
                let mut packet = Vec::with_capacity(4 + len);
                packet.push((len & 0xff) as u8);
                packet.push(((len >> 8) & 0xff) as u8);
                packet.push(((len >> 16) & 0xff) as u8);
                packet.push(0); // sequence_id = 0
                packet.extend_from_slice(MYSQL_HANDSHAKE_V10);
                tcp.write_all(&packet)
                    .await
                    .map_err(|e| format!("write handshake: {e}"))?;
                tcp.flush().await.map_err(|e| format!("flush: {e}"))?;

                // Read MySQL SslRequest packet (4-byte header + 32-byte payload).
                let mut ssl_req = [0u8; 36];
                tcp.read_exact(&mut ssl_req)
                    .await
                    .map_err(|e| format!("read ssl_req: {e}"))?;

                let tls = acceptor
                    .accept(tcp)
                    .await
                    .map_err(|e| format!("tls accept: {e}"))?;
                let sni = tls.get_ref().1.server_name().map(str::to_string);
                Ok(sni)
            });

            Some((port, handle))
        }

        // Case A: CA-signed cert for `other-host.example` while dialing approved IP for
        // `expected-host.example` under `ssl-mode=VERIFY_IDENTITY` MUST fail TLS hostname check.
        let Some((wrong_port, wrong_server)) =
            run_mock_mysql_tls_server(wrong_cert_pem, wrong_key_pem).await
        else {
            let _ = std::fs::remove_file(&ca_path);
            return;
        };
        let wrong_url = format!(
            "mysql://user:pass@expected-host.example:{wrong_port}/db?ssl-mode=VERIFY_IDENTITY&ssl-ca={}",
            ca_path.display()
        );
        let wrong_err = open_session("mysql", &wrong_url, &approved)
            .await
            .err()
            .map(|e| e.0)
            .unwrap_or_default();
        let wrong_server_res = wrong_server.await;
        assert!(
            wrong_server_res
                .as_ref()
                .is_ok_and(|res| res.is_err()),
            "TLS server must observe client rejecting mismatched certificate: {wrong_server_res:?}, client_err={wrong_err}"
        );
        assert!(
            wrong_err.to_ascii_lowercase().contains("certificate")
                || wrong_err.to_ascii_lowercase().contains("tls")
                || wrong_err.contains("NotValidForName"),
            "expected TLS hostname verification failure, got: {wrong_err}"
        );

        // Case B: CA-signed cert for `expected-host.example` dialed via approved IP 127.0.0.1
        // MUST pass TLS verification AND send SNI `expected-host.example`.
        let Some((right_port, right_server)) =
            run_mock_mysql_tls_server(right_cert_pem, right_key_pem).await
        else {
            let _ = std::fs::remove_file(&ca_path);
            return;
        };
        let right_url = format!(
            "mysql://user:pass@expected-host.example:{right_port}/db?ssl-mode=VERIFY_IDENTITY&ssl-ca={}",
            ca_path.display()
        );
        // Server closes after completing TLS handshake (no auth OK packet), so open_session fails
        // AFTER TLS verification succeeds.
        let right_err = open_session("mysql", &right_url, &approved)
            .await
            .err()
            .map(|e| e.0)
            .unwrap_or_default();
        let right_server_res = right_server.await;
        let _ = std::fs::remove_file(&ca_path);
        assert!(
            right_server_res
                .as_ref()
                .ok()
                .and_then(|res| res.as_ref().ok())
                .and_then(|sni| sni.as_deref())
                == Some("expected-host.example"),
            "TLS handshake must succeed with SNI expected-host.example: {right_server_res:?}, client_err={right_err}"
        );
    }

    struct FakeEngineSession {
        busy: bool,
        lineage_err: bool,
        spend_err: bool,
        agg_calls: AtomicUsize,
        limits_seen: Vec<(String, Option<u64>)>,
    }

    #[async_trait]
    impl CatalogSession for FakeEngineSession {
        async fn is_busy(&mut self) -> Result<bool, EngineError> {
            Ok(self.busy)
        }

        async fn read(
            &mut self,
            _options: &TableHealthCollectOptions,
        ) -> Result<CatalogRead, EngineError> {
            let mut cols_unknown = HashSet::new();
            cols_unknown.insert(data_table_key("public", "unknown_cols"));
            Ok(CatalogRead {
                tables: vec![
                    RawTable {
                        schema: "public".into(),
                        name: "orders".into(),
                        kind: "Table".into(),
                        estimated_rows: Some(10),
                        size_in_bytes: Some(512),
                        write_count: None,
                        seconds_since_change: None,
                        read_count: None,
                        seconds_since_read: None,
                        columns_are_inferred: false,
                        is_change_time_from_data: false,
                        columns_not_read: false,
                        entity_set_name: None,
                    },
                    RawTable {
                        schema: "public".into(),
                        name: "unknown_cols".into(),
                        kind: "Table".into(),
                        estimated_rows: None,
                        size_in_bytes: None,
                        write_count: None,
                        seconds_since_change: None,
                        read_count: None,
                        seconds_since_read: None,
                        columns_are_inferred: false,
                        is_change_time_from_data: false,
                        columns_not_read: false,
                        entity_set_name: None,
                    },
                    RawTable {
                        schema: "excluded".into(),
                        name: "skip_me".into(),
                        kind: "Table".into(),
                        estimated_rows: None,
                        size_in_bytes: None,
                        write_count: None,
                        seconds_since_change: None,
                        read_count: None,
                        seconds_since_read: None,
                        columns_are_inferred: false,
                        is_change_time_from_data: false,
                        columns_not_read: false,
                        entity_set_name: None,
                    },
                ],
                columns: vec![RawColumn {
                    schema: "public".into(),
                    table: "orders".into(),
                    column: DataAssetColumn {
                        name: "id".into(),
                        data_type: "int".into(),
                        is_nullable: false,
                        position: 1,
                    },
                }],
                warnings: vec!["base warning s3cr3t".into()],
                seconds_since_stats_reset: Some(3600),
                columns_unknown: cols_unknown,
                ..CatalogRead::default()
            })
        }

        async fn read_lineage(
            &mut self,
            _options: &TableHealthCollectOptions,
        ) -> Result<LineageRead, EngineError> {
            if self.lineage_err {
                return Err(EngineError::plain("lineage denied"));
            }
            Ok(LineageRead {
                edges: vec![
                    CollectedLineageEdge {
                        source: "View Definition".into(),
                        upstream_database: None,
                        upstream_schema: "public".into(),
                        upstream_table: "orders".into(),
                        downstream_schema: "public".into(),
                        downstream_table: "v_orders".into(),
                        seconds_since_seen: None,
                        seen_by: None,
                        column_mappings: Vec::new(),
                    },
                    CollectedLineageEdge {
                        source: "View Definition".into(),
                        upstream_database: None,
                        upstream_schema: "excluded".into(),
                        upstream_table: "skip_me".into(),
                        downstream_schema: "public".into(),
                        downstream_table: "v_orders".into(),
                        seconds_since_seen: None,
                        seen_by: None,
                        column_mappings: Vec::new(),
                    },
                ],
                is_view_lineage_complete: true,
                warnings: vec!["lin warn".into()],
            })
        }

        async fn read_spend(
            &mut self,
            _options: &TableHealthCollectOptions,
        ) -> Result<SpendRead, EngineError> {
            if self.spend_err {
                return Err(EngineError::plain("spend denied"));
            }
            Ok(SpendRead {
                jobs: vec![CollectedJobSpend {
                    job_key: "j1".into(),
                    name: "nightly_etl".into(),
                    user: Some("etl".into()),
                    warehouse: Some("wh".into()),
                    team: Some("data".into()),
                    runs: 4,
                    failed_runs: 0,
                    credits: Some(0.1),
                    bytes_billed: Some(1024),
                    written_tables: Vec::new(),
                    seconds_since_last_run: Some(60),
                }],
                warnings: Vec::new(),
                is_read: true,
            })
        }

        async fn read_aggregate(
            &mut self,
            sql: &str,
            _params: &[String],
            limits: Option<&CheckLimits>,
        ) -> Result<Vec<Row>, EngineError> {
            let limit = limits.and_then(|limits| limits.max_bytes_scanned);
            self.limits_seen.push((sql.to_string(), limit));
            let n = self.agg_calls.fetch_add(1, Ordering::SeqCst);
            if sql.contains("SAMPLE_ROWS") {
                return Ok(vec![Row {
                    cells: vec![("email".into(), Cell::Text("ada@example.com".into()))],
                }]);
            }
            if sql.contains("ZERO_CHECK") {
                return Ok(vec![Row {
                    cells: vec![("value".into(), Cell::Float(0.0))],
                }]);
            }
            if sql.contains("RETRY_OK") && n == 0 {
                return Err(EngineError::new(EngineErrorInner {
                    message: "warehouse busy".into(),
                    reason: Some("warehouse was busy".into()),
                    status_code: Some(503),
                    error_code: None,
                    request_id: None,
                    attempts: 1,
                    busy: Some(DataSourceBusy {
                        code: None,
                        wait_in_ms: Some(10),
                    }),
                    throttled_retry_after_seconds: None,
                    is_network: false,
                    is_login_refused: false,
                }));
            }
            if sql.contains("RETRY_FAIL") {
                return Err(EngineError::new(EngineErrorInner {
                    message: "warehouse still busy".into(),
                    reason: Some("warehouse still busy".into()),
                    status_code: Some(503),
                    error_code: None,
                    request_id: None,
                    attempts: 1,
                    busy: Some(DataSourceBusy {
                        code: None,
                        wait_in_ms: Some(10),
                    }),
                    throttled_retry_after_seconds: None,
                    is_network: false,
                    is_login_refused: false,
                }));
            }
            if sql.contains("PLAIN_ERR") || sql.contains("BAD_FRESH") {
                return Err(EngineError::plain("syntax error s3cr3t"));
            }
            if sql.contains("GOOD_FRESH") {
                return Ok(vec![Row {
                    cells: vec![(
                        "value".into(),
                        Cell::Time(Utc::now() - chrono::Duration::seconds(60)),
                    )],
                }]);
            }
            Ok(vec![Row {
                cells: vec![("value".into(), Cell::Float(3.0))],
            }])
        }

        async fn close(self: Box<Self>) {}
    }

    #[derive(Debug)]
    struct MiniClickHouseTransport;

    #[async_trait]
    impl ConnectorTransport for MiniClickHouseTransport {
        async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
            let body = match &request.body {
                Some(HttpBody::Text(t)) => t.as_str(),
                _ => "",
            };
            if body.contains("system.tables") && !body.contains("create_table_query") {
                Ok(HttpResponse::new(
                    200,
                    json!({"data": [{"table_schema": "app", "table_name": "events", "engine": "MergeTree", "total_rows": 10, "total_bytes": 100}]}).to_string(),
                    BTreeMap::new(),
                ))
            } else if body.contains("system.columns") {
                Ok(HttpResponse::new(
                    200,
                    json!({"data": [{"table_schema": "app", "table_name": "events", "column_name": "id", "data_type": "UInt64", "ordinal_position": 1}]}).to_string(),
                    BTreeMap::new(),
                ))
            } else if body.contains("COUNT") {
                Ok(HttpResponse::new(
                    200,
                    json!({"data": [{"value": 10}]}).to_string(),
                    BTreeMap::new(),
                ))
            } else {
                Ok(HttpResponse::new(
                    200,
                    json!({"data": []}).to_string(),
                    BTreeMap::new(),
                ))
            }
        }
    }

    #[tokio::test]
    async fn covers_targets_secrets_assemble_engine_session_restarts_and_http_transport() {
        // 1. is_collected_here + TableHealthTarget::to_json + default_collector_transport.
        for eng in [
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
        ] {
            assert!(is_collected_here(eng));
        }
        assert!(!is_collected_here("unknown_db"));
        let _ = default_collector_transport();
        let target_json = TableHealthTarget {
            database_name: Some("db".into()),
            host: Some("h".into()),
            port: Some(5432),
        }
        .to_json();
        assert_eq!(target_json["port"], json!(5432));

        // 2. read_connection_target across every engine + edge cases.
        assert_eq!(read_connection_target("postgresql", "   "), None);
        assert_eq!(read_connection_target("unknown", "not a url"), None);
        assert_eq!(
            read_connection_target("postgresql", "host='unterminated"),
            None
        );
        assert_eq!(
            read_connection_target(
                "bigquery",
                r#"{"projectId":"my-gcp-123","dataset":"analytics","serviceAccountJson":{"client_email":"a@b.iam","private_key":"-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----"}}"#
            )
            .and_then(|t| t.database_name),
            Some("my-gcp-123".into())
        );
        assert_eq!(
            read_connection_target("snowflake", r#"{"account":"acme","user":"ro","privateKey":"-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----","database":"DW"}"#)
                .and_then(|t| t.port),
            Some(443)
        );
        assert_eq!(
            read_connection_target("clickhouse", "http://default:pw@ch.internal:8123/analytics")
                .and_then(|t| t.database_name),
            Some("analytics".into())
        );
        assert_eq!(
            read_connection_target(
                "databricks",
                r#"{"host":"adb.azuredatabricks.net","token":"dapi123","catalog":"main"}"#
            )
            .and_then(|t| t.database_name),
            Some("main".into())
        );
        assert_eq!(
            read_connection_target("athena", r#"{"region":"us-east-1","database":"d","workgroup":"primary","accessKeyId":"AKIA","secretAccessKey":"sec"}"#)
                .and_then(|t| t.host),
            Some("athena.us-east-1.amazonaws.com".into())
        );
        assert_eq!(
            read_connection_target("dataverse", r#"{"environmentUrl":"https://contoso.crm.dynamics.com","clientId":"11111111-2222-3333-4444-555555555555","clientSecret":"sec"}"#)
                .and_then(|t| t.database_name),
            Some("contoso".into())
        );
        assert_eq!(
            read_connection_target("mongodb", "mongodb://u:p@m1.local:27017/shop")
                .and_then(|t| t.database_name),
            Some("shop".into())
        );
        assert_eq!(
            read_connection_target("oracle", "oracle://u:p@ora.local:1522/ORCL")
                .and_then(|t| t.port),
            Some(1522)
        );
        assert_eq!(
            read_connection_target(
                "oracle",
                r#"{"user":"u","password":"p","connectString":"(DESCRIPTION=(ADDRESS=(HOST=ora)(PORT=1521)))"}"#
            ),
            None
        );
        assert_eq!(
            read_connection_target(
                "sqlserver",
                "Server=db.local\\INST,1434;Database=sales;UID=u;PWD=p"
            )
            .and_then(|t| t.host),
            Some("db.local".into())
        );
        assert_eq!(
            read_connection_target(
                "postgresql",
                "postgres:///?host=pg.local&port=5433&dbname=shop"
            )
            .and_then(|t| t.database_name),
            Some("shop".into())
        );

        // 3. connection_secrets non-URL userinfo, JSON depth > 3, and short secrets.
        let s1 = connection_secrets("custom://user:p%20w@host/db");
        assert!(s1.contains(&"p w".to_string()));
        let s2 = connection_secrets(r#"{"a":[{"b":[{"c":{"deepSecret":"ignored"}}]}]}"#);
        assert!(!s2.contains(&"ignored".to_string()));
        assert!(open_session("unknown_eng", "x", &ApprovedHosts::default())
            .await
            .is_err());
        assert!(
            open_at_each(&[], |_| async { Err(SessionError("x".into())) })
                .await
                .is_err()
        );

        // Explicit tls-sni-servername preserved by pin_mysql_options.
        let mut approved = ApprovedHosts::default();
        approved.approve("mysql.local", vec![IpAddr::from([127, 0, 0, 1])]);
        if let Ok(opts) = MySqlConnectOptions::from_str(
            "mysql://u:p@mysql.local:3306/db?tls-sni-servername=custom.sni",
        ) {
            assert!(pin_mysql_options(opts, &approved, true).is_ok());
        }

        // 4. assemble_raw_tables warnings (table limit & column limit) + exclusions.
        let (assembled, warns) = assemble_raw_tables(
            vec![RawTable {
                schema: "public".into(),
                name: "t1".into(),
                kind: "Table".into(),
                estimated_rows: None,
                size_in_bytes: None,
                write_count: None,
                seconds_since_change: None,
                read_count: None,
                seconds_since_read: None,
                columns_are_inferred: false,
                is_change_time_from_data: false,
                columns_not_read: false,
                entity_set_name: None,
            }],
            vec![RawColumn {
                schema: "public".into(),
                table: "t1".into(),
                column: DataAssetColumn {
                    name: "id".into(),
                    data_type: "int".into(),
                    is_nullable: false,
                    position: 1,
                },
            }],
            1,
            1,
            &[],
            &HashSet::new(),
        );
        assert_eq!(assembled.len(), 1);
        assert_eq!(assembled[0].columns, None);
        assert_eq!(warns.len(), 2);

        // 5. run_engine_check & collect_in_engine_session (happy + restarts + busy + errors).
        let sanitize = |msg: &str| sanitize_error_message(msg, &["s3cr3t".to_string()]);
        let mut sess = FakeEngineSession {
            busy: false,
            lineage_err: false,
            spend_err: false,
            agg_calls: AtomicUsize::new(0),
            limits_seen: Vec::new(),
        };
        let mut restarts = DataCheckRestarts::new().without_sleep();
        let retry_ok = run_engine_check(
            &mut sess,
            &PlannedDataCheck {
                check_id: "c1".into(),
                check_type: "Null Count".into(),
                is_segmented: false,
                sql: "SELECT RETRY_OK".into(),
                params: Vec::new(),
                max_bytes_scanned: Some(1024),
                sample: Some(PlannedSample {
                    sql: "SELECT SAMPLE_ROWS".into(),
                    params: Vec::new(),
                    masked_columns: HashMap::from([("email".into(), "email-address".into())]),
                }),
            },
            &mut restarts,
            &sanitize,
        )
        .await;
        assert!(retry_ok.error.is_none());
        assert!(retry_ok.restarted_after.is_some());
        assert!(retry_ok
            .failing_rows
            .as_ref()
            .is_some_and(|r| !r.is_empty()));
        // The check, its second try and the rows it found failing all keep to its limit.
        assert_eq!(sess.limits_seen.len(), 3, "{:?}", sess.limits_seen);
        assert!(sess.limits_seen.iter().all(|(_, l)| *l == Some(1024)));

        let zero_check = run_engine_check(
            &mut sess,
            &PlannedDataCheck {
                check_id: "c2".into(),
                check_type: "Null Count".into(),
                is_segmented: false,
                sql: "SELECT ZERO_CHECK".into(),
                params: Vec::new(),
                max_bytes_scanned: None,
                sample: Some(PlannedSample {
                    sql: "SELECT SAMPLE_ROWS".into(),
                    params: Vec::new(),
                    masked_columns: HashMap::new(),
                }),
            },
            &mut restarts,
            &sanitize,
        )
        .await;
        assert_eq!(zero_check.failing_rows, Some(Vec::new()));

        let retry_fail = run_engine_check(
            &mut sess,
            &PlannedDataCheck {
                check_id: "c3".into(),
                check_type: "Row Count".into(),
                is_segmented: false,
                sql: "SELECT RETRY_FAIL".into(),
                params: Vec::new(),
                max_bytes_scanned: None,
                sample: None,
            },
            &mut restarts,
            &sanitize,
        )
        .await;
        assert!(retry_fail
            .error
            .as_deref()
            .is_some_and(|e| e.contains("started again")));

        let plain_fail = run_engine_check(
            &mut sess,
            &PlannedDataCheck {
                check_id: "c4".into(),
                check_type: "Row Count".into(),
                is_segmented: false,
                sql: "SELECT PLAIN_ERR".into(),
                params: Vec::new(),
                max_bytes_scanned: None,
                sample: None,
            },
            &mut restarts,
            &sanitize,
        )
        .await;
        assert!(plain_fail
            .error
            .as_deref()
            .is_some_and(|e| !e.contains("s3cr3t")));

        // Full collect_in_engine_session with lineage, spend, freshness (ok, err, None), exclusions.
        let mut opts = TableHealthCollectOptions::new();
        opts.query_history_lookback_in_seconds = 3600;
        opts.exclusions = vec!["excluded".into()];
        opts.freshness_reads = vec![
            PlannedFreshnessRead {
                table_key: data_table_key("public", "orders"),
                sql: Some("SELECT GOOD_FRESH".into()),
                params: Vec::new(),
            },
            PlannedFreshnessRead {
                table_key: data_table_key("public", "unknown_cols"),
                sql: None,
                params: Vec::new(),
            },
            PlannedFreshnessRead {
                table_key: data_table_key("public", "bad"),
                sql: Some("SELECT BAD_FRESH".into()),
                params: Vec::new(),
            },
        ];
        opts.freshness_max_bytes_scanned = Some(2048);
        opts.checks = vec![PlannedDataCheck {
            check_id: "c-ok".into(),
            check_type: "Row Count".into(),
            is_segmented: false,
            sql: "SELECT 1".into(),
            params: Vec::new(),
            max_bytes_scanned: None,
            sample: None,
        }];
        sess.limits_seen.clear();
        let snap = collect_in_engine_session(&mut sess, "snowflake", &opts, &sanitize).await;
        assert!(snap.is_ok(), "{snap:?}");
        assert_eq!(
            sess.limits_seen,
            vec![
                ("SELECT 1".to_string(), None),
                ("SELECT GOOD_FRESH".to_string(), Some(2048)),
                ("SELECT BAD_FRESH".to_string(), Some(2048)),
            ]
        );
        if let Ok(s) = snap {
            assert_eq!(s.tables.len(), 2);
            assert!(s.tables[0].is_change_time_from_data);
            assert!(s.tables[0].seconds_since_change.is_some());
            assert_eq!(s.lineage.as_ref().map(Vec::len), Some(1));
            assert_eq!(s.spend.as_ref().map(Vec::len), Some(1));
            assert_eq!(s.check_results.as_ref().map(Vec::len), Some(1));
            assert!(s.warnings.iter().all(|w| !w.contains("s3cr3t")));
            assert!(s.warnings.iter().any(|w| w.contains("freshness column")));
        }

        // Busy session + lineage/spend errors.
        let mut busy_sess = FakeEngineSession {
            busy: true,
            lineage_err: true,
            spend_err: true,
            agg_calls: AtomicUsize::new(0),
            limits_seen: Vec::new(),
        };
        opts.wait_when_busy = true;
        let busy_snap =
            collect_in_engine_session(&mut busy_sess, "snowflake", &opts, &sanitize).await;
        assert!(busy_snap.is_ok());
        if let Ok(s) = busy_snap {
            assert_eq!(s.check_results, None);
            assert!(s.warnings.iter().any(|w| w == BUSY_DATABASE_WARNING));
            assert!(s
                .warnings
                .iter()
                .any(|w| w.contains("Lineage could not be read")));
            assert!(s
                .warnings
                .iter()
                .any(|w| w.contains("Warehouse spend could not be read")));
        }

        // 6. collect_table_health_with_transport & read_check_values_with_transport over mock ClickHouse.
        let transport: Arc<dyn ConnectorTransport> = Arc::new(MiniClickHouseTransport);
        assert_eq!(
            read_check_values_with_transport(
                "clickhouse",
                "http://default:@ch.local:8123/app",
                &ApprovedHosts::default(),
                &[],
                Arc::clone(&transport)
            )
            .await,
            Ok(Vec::new())
        );
        let ch_snap = collect_table_health_with_transport(
            "clickhouse",
            "http://default:@ch.local:8123/app",
            &ApprovedHosts::default(),
            &TableHealthCollectOptions::new(),
            Arc::clone(&transport),
        )
        .await;
        assert!(ch_snap.is_ok(), "{ch_snap:?}");
        if let Ok(s) = ch_snap {
            assert_eq!(s.tables.len(), 1);
            assert_eq!(s.target.and_then(|t| t.database_name), Some("app".into()));
        }
        let ch_checks = read_check_values_with_transport(
            "clickhouse",
            "http://default:@ch.local:8123/app",
            &ApprovedHosts::default(),
            &[PlannedDataCheck {
                check_id: "ch1".into(),
                check_type: "Row Count".into(),
                is_segmented: false,
                sql: "SELECT COUNT(*) AS value FROM app.events".into(),
                params: Vec::new(),
                max_bytes_scanned: None,
                sample: None,
            }],
            transport,
        )
        .await;
        assert_eq!(ch_checks.ok().map(|r| r.len()), Some(1));

        // 7. Extra helpers: without_mariadb_scheme, jdbc:sqlserver secret, url_user_info edge cases,
        //    collect_table_health & read_check_values fast refusal paths.
        assert_eq!(
            without_mariadb_scheme("mariadb://u:p@h/d"),
            "mysql://u:p@h/d"
        );
        let jdbc_sec = connection_secrets("jdbc:sqlserver://u:myPass@h/d");
        assert!(jdbc_sec.iter().any(|s| s == "myPass"));
        assert!(url_user_info("1bad://u:p@h").is_none());
        assert!(url_user_info("http://u/slash:p@h").is_none());
        assert_eq!(url_user_info("http://u:p@extra@h"), Some(("u", "p")));
        let fallback_sec = connection_secrets("postgres://u:my%20pass@extra@[bad]/db");
        assert!(fallback_sec.iter().any(|s| s == "my pass"));
        assert!(collect_table_health(
            "unknown_db",
            "postgres://u:secret@h/d",
            &ApprovedHosts::default(),
            &TableHealthCollectOptions::new()
        )
        .await
        .is_err());
        assert!(read_check_values(
            "unknown_db",
            "postgres://u:secret@h/d",
            &ApprovedHosts::default(),
            &[PlannedDataCheck {
                check_id: "c".into(),
                check_type: "Row Count".into(),
                is_segmented: false,
                sql: "SELECT 1".into(),
                params: Vec::new(),
                max_bytes_scanned: None,
                sample: None,
            }]
        )
        .await
        .is_err());
    }
}
