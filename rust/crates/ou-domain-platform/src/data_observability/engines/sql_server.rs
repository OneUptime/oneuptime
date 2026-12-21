//! Microsoft SQL Server collector over `tiberius` (Node's `SqlServerCatalog` in
//! `TableHealthCollector.ts`, at `9d77202ce4e`).
//!
//! Connects with `ApplicationIntent=ReadOnly`, TLS encryption enabled by default, and pins TCP
//! dialing to addresses approved by [`ApprovedHosts`] while keeping TLS SNI on the original host.
//! Every query runs with `SET LOCK_TIMEOUT 5000; SET DEADLOCK_PRIORITY LOW;`.

use crate::data_observability::asset_facts::{asset_kind, data_table_key};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::collection::ApprovedHosts;
use crate::data_observability::engines::http::EngineError;
use crate::data_observability::engines::{
    read_column_row, read_count_cell, read_lookback, read_text_cell, read_view_lineage,
    CatalogRead, CatalogSession, LineageRead, RawTable, APPLICATION_NAME, CONNECT_TIMEOUT,
    LOCK_TIMEOUT_IN_MS, MAX_IDENTIFIER_LENGTH, STATEMENT_TIMEOUT,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::table_health::{
    TableHealthCollectOptions, MAX_LINEAGE_EDGES_PER_COLLECTION, READ_REPLICA_WARNING,
};
use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use ou_database_agent::rows::{Cell, Row};
use std::collections::HashMap;
use std::time::Duration;
use tiberius::{
    AuthMethod, Client as TdsClient, ColumnData, Config as TdsConfig, EncryptionLevel, FromSql,
    Query as TdsQuery,
};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt as _};

const DEFAULT_PORT: u16 = 1433;
/// Statement timeout for Dataverse TDS SQL checks (120 seconds, matching `DATAVERSE_SQL_TIMEOUT_IN_MS`).
pub const DATAVERSE_SQL_TIMEOUT: Duration = Duration::from_secs(120);

/// Parsed SQL Server connection string (`parseSqlServerConnectionString`).
#[derive(Clone, PartialEq, Eq)]
pub struct SqlServerConnectionTarget {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: Option<String>,
    pub is_encrypted: bool,
    pub trusts_certificate: bool,
}

impl std::fmt::Debug for SqlServerConnectionTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlServerConnectionTarget")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .finish_non_exhaustive()
    }
}

fn percent_decoded(text: &str) -> String {
    percent_encoding::percent_decode_str(text)
        .decode_utf8_lossy()
        .into_owned()
}

fn after_scheme(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    let start = if lower.starts_with("jdbc:") { 5 } else { 0 };
    ["mssql://", "sqlserver://"]
        .iter()
        .find(|scheme| lower[start..].starts_with(*scheme))
        .and_then(|scheme| text.get(start + scheme.len()..))
}

fn pairs_of(text: &str) -> HashMap<String, String> {
    text.split(';')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| {
            let value = value.trim();
            let unquoted = ['"', '\'']
                .iter()
                .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote))
                .unwrap_or(value);
            (
                key.to_lowercase().split_whitespace().collect::<String>(),
                unquoted.to_string(),
            )
        })
        .collect()
}

fn is_true(value: Option<&String>) -> bool {
    value.is_some_and(|v| matches!(v.to_lowercase().as_str(), "true" | "yes"))
}

fn is_false(value: Option<&String>) -> bool {
    value.is_some_and(|v| matches!(v.to_lowercase().as_str(), "false" | "no" | "optional"))
}

fn first(pairs: &HashMap<String, String>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| pairs.get(*key))
        .filter(|value| !value.is_empty())
        .cloned()
}

fn host_and_port(text: &str) -> (String, u16) {
    let text = text.trim();
    let text = text.strip_prefix("tcp:").unwrap_or(text);
    let text = text.split('\\').next().unwrap_or(text);
    match text.rsplit_once([':', ',']) {
        Some((host, port)) => (
            host.trim().to_string(),
            port.trim().parse().unwrap_or(DEFAULT_PORT),
        ),
        None => (text.to_string(), DEFAULT_PORT),
    }
}

/// Parses a SQL Server URL (`mssql://`, `sqlserver://`), JDBC (`jdbc:sqlserver://`), or ADO.NET
/// (`Server=...;Database=...;`) connection string (`parseSqlServerConnectionString`).
pub fn parse_sql_server_connection_string(
    connection_string: &str,
) -> Result<SqlServerConnectionTarget, EngineError> {
    const NO_SERVER: &str = "The connection string names no server.";
    let text = connection_string.trim();
    let target = match after_scheme(text) {
        None => {
            let pairs = pairs_of(text);
            let server = first(&pairs, &["server", "datasource", "address", "addr"])
                .ok_or_else(|| EngineError::plain(NO_SERVER))?;
            let (host, port) = host_and_port(&server);
            SqlServerConnectionTarget {
                host,
                port,
                user: first(&pairs, &["userid", "uid", "user", "username"]).unwrap_or_default(),
                password: first(&pairs, &["password", "pwd"]).unwrap_or_default(),
                database: first(&pairs, &["database", "initialcatalog"]),
                is_encrypted: !is_false(pairs.get("encrypt")),
                trusts_certificate: is_true(pairs.get("trustservercertificate")),
            }
        }
        Some(rest) => {
            let authority = rest.split(';').next().unwrap_or(rest);
            if authority.contains('@') {
                let url = url::Url::parse(&format!("mssql://{rest}"))
                    .map_err(|_| EngineError::plain("The connection string is not a URL."))?;
                let query: HashMap<String, String> = url
                    .query_pairs()
                    .map(|(k, v)| (k.to_lowercase(), v.into_owned()))
                    .collect();
                let path = percent_decoded(url.path().trim_start_matches('/'));
                SqlServerConnectionTarget {
                    host: percent_decoded(url.host_str().unwrap_or_default()),
                    port: url.port().unwrap_or(DEFAULT_PORT),
                    user: percent_decoded(url.username()),
                    password: percent_decoded(url.password().unwrap_or_default()),
                    database: Some(path)
                        .filter(|p| !p.is_empty())
                        .or_else(|| first(&query, &["database", "databasename"])),
                    is_encrypted: !is_false(query.get("encrypt")),
                    trusts_certificate: is_true(query.get("trustservercertificate")),
                }
            } else {
                let (server, options) = rest.split_once(';').unwrap_or((rest, ""));
                let pairs = pairs_of(options);
                let (host, port) = host_and_port(server);
                SqlServerConnectionTarget {
                    host,
                    port,
                    user: first(&pairs, &["user", "username"]).unwrap_or_default(),
                    password: first(&pairs, &["password"]).unwrap_or_default(),
                    database: first(&pairs, &["databasename", "database"]),
                    is_encrypted: !is_false(pairs.get("encrypt")),
                    trusts_certificate: is_true(pairs.get("trustservercertificate")),
                }
            }
        }
    };
    if target.host.is_empty() {
        return Err(EngineError::plain(NO_SERVER));
    }
    Ok(target)
}

/// Rewrites Node `mssql` parameter names (`@p0`, `@p1`, ...) to `tiberius` positional parameters
/// (`@P1`, `@P2`, ...) outside single-quoted string literals, quoted/bracketed identifiers,
/// `-- ...` line comments, and `/* ... */` (including nested T-SQL) block comments.
pub fn rewrite_mssql_params_to_tiberius(sql: &str, param_count: usize) -> String {
    if param_count == 0 {
        return sql.to_string();
    }
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        // Line comment `-- ... \n`
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            let start = i;
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'\n' {
                i += 1;
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        // Block comment `/* ... */` (T-SQL allows nested block comments).
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let start = i;
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else if let Some(ch) = sql[i..].chars().next() {
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        // Single-quoted string literal `'...'` with `''` escapes.
        if b == b'\'' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                if let Some(ch) = sql[i..].chars().next() {
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        // Double-quoted identifier `"..."` with `""` escapes.
        if b == b'"' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    if bytes.get(i + 1) == Some(&b'"') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                if let Some(ch) = sql[i..].chars().next() {
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        // Bracketed identifier `[...]` with `]]` escapes.
        if b == b'[' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b']' {
                    if bytes.get(i + 1) == Some(&b']') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                if let Some(ch) = sql[i..].chars().next() {
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        if b == b'@' && i + 2 < bytes.len() && (bytes[i + 1] == b'p' || bytes[i + 1] == b'P') {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let boundary =
                j == bytes.len() || !(bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_');
            if j > i + 2 && boundary {
                if let Ok(idx) = sql[i + 2..j].parse::<usize>() {
                    if idx < param_count {
                        out.push_str(&format!("@P{}", idx + 1));
                        i = j;
                        continue;
                    }
                }
            }
        }
        if let Some(ch) = sql[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Converts a `tiberius::ColumnData` cell into [`ou_database_agent::rows::Cell`].
pub fn tiberius_cell(data: &ColumnData<'static>) -> Cell {
    match data {
        ColumnData::U8(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I16(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I32(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I64(v) => v.map_or(Cell::Null, Cell::Int),
        ColumnData::F32(v) => v.map_or(Cell::Null, |n| Cell::Float(f64::from(n))),
        ColumnData::F64(v) => v.map_or(Cell::Null, Cell::Float),
        ColumnData::Bit(v) => v.map_or(Cell::Null, Cell::Bool),
        ColumnData::String(v) => v.as_ref().map_or(Cell::Null, |s| Cell::Text(s.to_string())),
        ColumnData::Guid(v) => v.map_or(Cell::Null, |g| Cell::Text(g.to_string().to_uppercase())),
        ColumnData::Binary(v) => v.as_ref().map_or(Cell::Null, |b| Cell::Bytes(b.to_vec())),
        ColumnData::Numeric(v) => v.map_or(Cell::Null, |n| Cell::Float(n.into())),
        ColumnData::Xml(v) => v.as_ref().map_or(Cell::Null, |x| Cell::Text(x.to_string())),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            NaiveDateTime::from_sql(data)
                .ok()
                .flatten()
                .map_or(Cell::Null, |dt| Cell::Time(dt.and_utc()))
        }
        ColumnData::Date(_) => NaiveDate::from_sql(data)
            .ok()
            .flatten()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map_or(Cell::Null, |dt| Cell::Time(dt.and_utc())),
        ColumnData::Time(_) => NaiveTime::from_sql(data)
            .ok()
            .flatten()
            .map_or(Cell::Null, |t| {
                Cell::Time(NaiveDateTime::new(NaiveDate::default(), t).and_utc())
            }),
        ColumnData::DateTimeOffset(_) => DateTime::<FixedOffset>::from_sql(data)
            .ok()
            .flatten()
            .map_or(Cell::Null, |dt| Cell::Time(dt.with_timezone(&Utc))),
    }
}

/// Converts a `tiberius::Row` into [`ou_database_agent::rows::Row`].
pub fn tiberius_row(row: &tiberius::Row) -> Row {
    Row {
        cells: row
            .cells()
            .map(|(col, data)| (col.name().to_string(), tiberius_cell(data)))
            .collect(),
    }
}

/// Maps a SQL Server `sys.objects.type` (`U` / `V`) to a Data Asset kind (`readSqlServerKind`).
pub fn read_sql_server_kind(cell: &Cell) -> Option<&'static str> {
    match cell.as_text()?.trim().to_uppercase().as_str() {
        "U" => Some(asset_kind::TABLE),
        "V" => Some(asset_kind::VIEW),
        _ => None,
    }
}

enum SqlServerParam<'a> {
    Int(i64),
    Text(&'a str),
}

const SQL_SERVER_CONNECTION_CLOSED: &str =
    "The SQL Server connection was closed after a previous statement timed out or failed.";

/// SQL Server catalog session (`SqlServerCatalog`).
pub struct SqlServerCatalog {
    client: Option<TdsClient<Compat<TcpStream>>>,
}

impl SqlServerCatalog {
    pub async fn open(
        connection_string: &str,
        approved: &ApprovedHosts,
    ) -> Result<Self, EngineError> {
        let target = parse_sql_server_connection_string(connection_string)?;
        let addresses = approved
            .addresses_of(&target.host)
            .filter(|addrs| !addrs.is_empty())
            .ok_or_else(|| {
                EngineError::plain(format!(
                    "Database host {} could not be reached.",
                    target.host
                ))
            })?;

        let mut last_error: Option<String> = None;
        for &address in addresses {
            let mut config = TdsConfig::new();
            config.host(&target.host);
            config.port(target.port);
            if let Some(database) = &target.database {
                config.database(database);
            }
            config.application_name(APPLICATION_NAME);
            config.readonly(true);
            config.authentication(AuthMethod::sql_server(&target.user, &target.password));
            config.encryption(if target.is_encrypted {
                EncryptionLevel::Required
            } else {
                EncryptionLevel::Off
            });
            if target.trusts_certificate {
                config.trust_cert();
            }

            let connect = async {
                let tcp = TcpStream::connect((address, target.port))
                    .await
                    .map_err(|e| e.to_string())?;
                let _ = tcp.set_nodelay(true);
                TdsClient::connect(config, tcp.compat_write())
                    .await
                    .map_err(|e| e.to_string())
            };
            match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
                Ok(Ok(client)) => {
                    return Ok(Self {
                        client: Some(client),
                    })
                }
                Ok(Err(err)) => last_error = Some(err),
                Err(_) => last_error = Some("Connecting timed out.".to_string()),
            }
        }
        Err(EngineError::plain(last_error.unwrap_or_else(|| {
            "No database address to connect to.".to_string()
        })))
    }

    async fn run(
        &mut self,
        sql: &str,
        params: &[SqlServerParam<'_>],
    ) -> Result<Vec<Row>, EngineError> {
        let Some(client) = self.client.as_mut() else {
            return Err(EngineError::plain(SQL_SERVER_CONNECTION_CLOSED));
        };
        let rewritten = rewrite_mssql_params_to_tiberius(sql, params.len());
        let prefixed = format!(
            "SET LOCK_TIMEOUT {LOCK_TIMEOUT_IN_MS}; SET DEADLOCK_PRIORITY LOW; {rewritten}"
        );
        let fut = async {
            let mut query = TdsQuery::new(prefixed);
            for param in params {
                match param {
                    SqlServerParam::Int(n) => query.bind(*n),
                    SqlServerParam::Text(s) => query.bind(*s),
                }
            }
            let rows = query.query(client).await?.into_first_result().await?;
            Ok::<Vec<Row>, tiberius::error::Error>(rows.iter().map(tiberius_row).collect())
        };
        match tokio::time::timeout(STATEMENT_TIMEOUT, fut).await {
            Ok(Ok(rows)) => Ok(rows),
            Ok(Err(err)) => {
                // Only clean TDS server error tokens leave the wire framing synchronized; any
                // I/O, TLS, or protocol error leaves the connection poisoned and must drop it.
                if !matches!(err, tiberius::error::Error::Server(_)) {
                    self.client = None;
                }
                Err(EngineError::plain(err.to_string()))
            }
            Err(_) => {
                self.client = None;
                Err(EngineError::plain("SQL Server statement timed out."))
            }
        }
    }
}

#[async_trait]
impl CatalogSession for SqlServerCatalog {
    async fn is_busy(&mut self) -> Result<bool, EngineError> {
        let rows = self
            .run(
                "SELECT SUM(runnable_tasks_count) AS waiting, COUNT(*) AS schedulers
                 FROM sys.dm_os_schedulers WHERE status = 'VISIBLE ONLINE'",
                &[],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(false);
        };
        let waiting = read_count_cell(row.get("waiting"));
        let schedulers = read_count_cell(row.get("schedulers"));
        Ok(matches!((waiting, schedulers), (Some(w), Some(s)) if w > s))
    }

    async fn read_lineage(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<LineageRead, EngineError> {
        if read_lookback(options) == 0 {
            return Ok(LineageRead::default());
        }
        let max_edges = MAX_LINEAGE_EDGES_PER_COLLECTION as i64;
        Ok(read_view_lineage(|| async {
            self.run(
                "SELECT DISTINCT TOP (@p0) vs.name AS downstream_schema, v.name AS downstream_table,
                   os.name AS upstream_schema, o.name AS upstream_table
                 FROM sys.sql_expression_dependencies d
                 JOIN sys.views v ON v.object_id = d.referencing_id
                 JOIN sys.schemas vs ON vs.schema_id = v.schema_id
                 JOIN sys.objects o ON o.object_id = d.referenced_id
                 JOIN sys.schemas os ON os.schema_id = o.schema_id
                 WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0 AND v.is_ms_shipped = 0
                   AND o.object_id <> v.object_id
                 ORDER BY downstream_schema, downstream_table, upstream_schema, upstream_table",
                &[SqlServerParam::Int(max_edges)],
            )
            .await
        })
        .await)
    }

    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let mut warnings = Vec::new();
        let max_tables = options.max_tables as i64;
        let max_columns = options.max_columns as i64;

        let table_rows = self
            .run(
                "SELECT TOP (@p0) s.name AS table_schema, o.name AS table_name, o.type AS object_type,
                   (SELECT SUM(p.rows) FROM sys.partitions p
                     WHERE p.object_id = o.object_id AND p.index_id IN (0, 1)) AS estimated_rows
                 FROM sys.objects o
                 JOIN sys.schemas s ON s.schema_id = o.schema_id
                 WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0
                 ORDER BY s.name, o.name",
                &[SqlServerParam::Int(max_tables)],
            )
            .await?;

        let role_rows = self
            .run(
                "SELECT CAST(DATABASEPROPERTYEX(DB_NAME(), 'Updateability') AS nvarchar(20)) AS updateability",
                &[],
            )
            .await?;
        let is_replica = role_rows
            .first()
            .and_then(|r| r.get("updateability").as_text())
            .is_some_and(|v| v == "READ_ONLY");
        if is_replica {
            warnings.push(READ_REPLICA_WARNING.to_string());
        }

        struct TableStats {
            size_in_bytes: Option<u64>,
            seconds_since_change: Option<u64>,
            write_count: Option<u64>,
            read_count: Option<u64>,
            seconds_since_read: Option<u64>,
        }

        let mut statistics: HashMap<String, TableStats> = HashMap::new();
        match self
            .run(
                "SELECT TOP (@p0) s.name AS table_schema, o.name AS table_name,
                   (SELECT SUM(ps.reserved_page_count) FROM sys.dm_db_partition_stats ps
                     WHERE ps.object_id = o.object_id) * CAST(8192 AS bigint) AS size_bytes,
                   (SELECT DATEDIFF(SECOND, MAX(u.last_user_update), GETDATE()) FROM sys.dm_db_index_usage_stats u
                     WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS seconds_since_change,
                   (SELECT SUM(u.user_updates) FROM sys.dm_db_index_usage_stats u
                     WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS write_count,
                   (SELECT SUM(u.user_seeks + u.user_scans + u.user_lookups) FROM sys.dm_db_index_usage_stats u
                     WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS read_count,
                   (SELECT DATEDIFF(SECOND, MAX(r.last_read), GETDATE())
                     FROM sys.dm_db_index_usage_stats u
                     CROSS APPLY (VALUES (u.last_user_seek), (u.last_user_scan), (u.last_user_lookup)) AS r(last_read)
                     WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS seconds_since_read
                 FROM sys.objects o
                 JOIN sys.schemas s ON s.schema_id = o.schema_id
                 WHERE o.type = 'U' AND o.is_ms_shipped = 0
                 ORDER BY s.name, o.name",
                &[SqlServerParam::Int(max_tables)],
            )
            .await
        {
            Ok(stat_rows) => {
                for row in &stat_rows {
                    let schema = row.get("table_schema").as_text().unwrap_or_default();
                    let name = row.get("table_name").as_text().unwrap_or_default();
                    statistics.insert(
                        data_table_key(&schema, &name),
                        TableStats {
                            size_in_bytes: read_count_cell(row.get("size_bytes")),
                            seconds_since_change: if is_replica {
                                None
                            } else {
                                read_count_cell(row.get("seconds_since_change"))
                            },
                            write_count: if is_replica {
                                None
                            } else {
                                read_count_cell(row.get("write_count"))
                            },
                            read_count: if is_replica {
                                None
                            } else {
                                read_count_cell(row.get("read_count"))
                            },
                            seconds_since_read: if is_replica {
                                None
                            } else {
                                read_count_cell(row.get("seconds_since_read"))
                            },
                        },
                    );
                }
            }
            Err(err) => {
                warnings.push(format!(
                    "Sizes and last updates were left out (the login needs VIEW DATABASE STATE): {}",
                    clamp_utf16(&err.message, 200)
                ));
            }
        }

        let mut tables = Vec::new();
        for row in &table_rows {
            let Some(kind) = read_sql_server_kind(row.get("object_type")) else {
                continue;
            };
            let schema = read_text_cell(row.get("table_schema"), MAX_IDENTIFIER_LENGTH);
            let name = read_text_cell(row.get("table_name"), MAX_IDENTIFIER_LENGTH);
            if name.is_empty() {
                continue;
            }
            let is_table = kind == asset_kind::TABLE;
            let stats = statistics.get(&data_table_key(&schema, &name));
            tables.push(RawTable {
                schema,
                name,
                kind: kind.to_string(),
                estimated_rows: if is_table {
                    read_count_cell(row.get("estimated_rows"))
                } else {
                    None
                },
                size_in_bytes: stats.and_then(|s| s.size_in_bytes),
                write_count: stats.and_then(|s| s.write_count),
                seconds_since_change: stats.and_then(|s| s.seconds_since_change),
                read_count: stats.and_then(|s| s.read_count),
                seconds_since_read: stats.and_then(|s| s.seconds_since_read),
                columns_are_inferred: false,
                is_change_time_from_data: false,
                columns_not_read: false,
                entity_set_name: None,
            });
        }

        let seconds_since_stats_reset = self
            .run(
                "SELECT DATEDIFF(SECOND, sqlserver_start_time, GETDATE()) AS seconds FROM sys.dm_os_sys_info",
                &[],
            )
            .await
            .ok()
            .and_then(|rows| rows.first().and_then(|r| read_count_cell(r.get("seconds"))));

        let column_rows = self
            .run(
                "SELECT TOP (@p0) TABLE_SCHEMA AS table_schema, TABLE_NAME AS table_name, COLUMN_NAME AS column_name,
                   DATA_TYPE + CASE
                     WHEN CHARACTER_MAXIMUM_LENGTH IS NULL THEN ''
                     WHEN CHARACTER_MAXIMUM_LENGTH = -1 THEN '(max)'
                     ELSE '(' + CAST(CHARACTER_MAXIMUM_LENGTH AS varchar(12)) + ')'
                   END AS data_type,
                   IS_NULLABLE AS is_nullable, ORDINAL_POSITION AS ordinal_position
                 FROM INFORMATION_SCHEMA.COLUMNS
                 WHERE TABLE_SCHEMA NOT IN ('sys', 'INFORMATION_SCHEMA')
                 ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION",
                &[SqlServerParam::Int(max_columns)],
            )
            .await?;

        let columns = column_rows.iter().filter_map(read_column_row).collect();

        Ok(CatalogRead {
            tables,
            columns,
            warnings,
            seconds_since_stats_reset,
            ..CatalogRead::default()
        })
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        _limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let bound: Vec<SqlServerParam<'_>> = params
            .iter()
            .map(|s| SqlServerParam::Text(s.as_str()))
            .collect();
        self.run(sql, &bound).await
    }

    async fn close(mut self: Box<Self>) {
        if let Some(client) = self.client.take() {
            let _ = tokio::time::timeout(CONNECT_TIMEOUT, client.close()).await;
        }
    }
}

impl std::fmt::Debug for SqlServerCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlServerCatalog").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;
    use tiberius::numeric::Numeric;
    use tiberius::time::{
        Date as TdsDate, DateTime as TdsDateTime, DateTime2 as TdsDateTime2,
        DateTimeOffset as TdsDateTimeOffset, SmallDateTime as TdsSmallDateTime, Time as TdsTime,
    };
    use tiberius::xml::XmlData;
    use uuid::Uuid;

    #[test]
    fn parses_sql_server_url_jdbc_and_adonet_forms() {
        let url_target = parse_sql_server_connection_string(
            "mssql://reader:pw@db.example.com:14330/orders?encrypt=true&trustServerCertificate=true",
        );
        assert!(url_target.is_ok());
        if let Ok(t) = url_target {
            assert_eq!(t.host, "db.example.com");
            assert_eq!(t.port, 14330);
            assert_eq!(t.database.as_deref(), Some("orders"));
            assert!(t.is_encrypted);
            assert!(t.trusts_certificate);
        }

        let jdbc_target = parse_sql_server_connection_string(
            "jdbc:sqlserver://sql.internal:1433;databaseName=analytics;user=ro;password=pw;encrypt=false",
        );
        assert!(jdbc_target.is_ok());
        if let Ok(t) = jdbc_target {
            assert_eq!(t.host, "sql.internal");
            assert_eq!(t.database.as_deref(), Some("analytics"));
            assert!(!t.is_encrypted);
        }

        let ado_target = parse_sql_server_connection_string(
            "Server=tcp:db.corp.local,1434;Initial Catalog=sales;User Id=ro;Password=pw;",
        );
        assert!(ado_target.is_ok());
        if let Ok(t) = ado_target {
            assert_eq!(t.host, "db.corp.local");
            assert_eq!(t.port, 1434);
            assert_eq!(t.database.as_deref(), Some("sales"));
        }
    }

    #[test]
    fn rewrites_mssql_params_preserving_string_literals_identifiers_and_comments() {
        assert_eq!(
            rewrite_mssql_params_to_tiberius(
                "SELECT '@p0', 'it''s @p0', col FROM t WHERE a = @p0 AND b = @p1",
                2
            ),
            "SELECT '@p0', 'it''s @p0', col FROM t WHERE a = @P1 AND b = @P2"
        );
        // Apostrophe inside `--` line comment must not suppress parameter rewriting below it.
        assert_eq!(
            rewrite_mssql_params_to_tiberius("-- don't break @p0\nSELECT @p0, @p1", 2),
            "-- don't break @p0\nSELECT @P1, @P2"
        );
        // Apostrophe inside `/* ... */` (including nested T-SQL block comments) must not suppress rewriting.
        assert_eq!(
            rewrite_mssql_params_to_tiberius(
                "/* don't touch @p0 /* nested ' @p1 */ still comment */ SELECT @p0, @p1",
                2
            ),
            "/* don't touch @p0 /* nested ' @p1 */ still comment */ SELECT @P1, @P2"
        );
        // Bracketed and double-quoted identifiers keep their text verbatim.
        assert_eq!(
            rewrite_mssql_params_to_tiberius(
                "SELECT [@p0], \"@p0\" FROM [it's]]ok] WHERE x = @p0",
                1
            ),
            "SELECT [@p0], \"@p0\" FROM [it's]]ok] WHERE x = @P1"
        );
    }

    #[tokio::test]
    async fn closed_sql_server_catalog_fails_fast_instead_of_reusing_poisoned_connection() {
        let mut catalog = SqlServerCatalog { client: None };
        let err = catalog
            .run("SELECT 1", &[])
            .await
            .err()
            .map(EngineError::into_message);
        assert_eq!(err.as_deref(), Some(SQL_SERVER_CONNECTION_CLOSED));
    }

    #[test]
    fn classifies_sql_server_object_kinds() {
        assert_eq!(
            read_sql_server_kind(&Cell::Text("U ".to_string())),
            Some(asset_kind::TABLE)
        );
        assert_eq!(
            read_sql_server_kind(&Cell::Text("V".to_string())),
            Some(asset_kind::VIEW)
        );
        assert_eq!(read_sql_server_kind(&Cell::Text("P".to_string())), None);
    }

    #[test]
    fn covers_sql_server_parsing_edge_cases_debug_and_every_tiberius_cell_variant() {
        // Parsing edge cases + Debug redaction.
        assert!(parse_sql_server_connection_string("Database=only").is_err());
        assert!(parse_sql_server_connection_string("mssql://user:pw@:1433/db").is_err());
        let quoted = parse_sql_server_connection_string(
            "Data Source='tcp:srv.local,2433';Database=\"sales\";UID=ro;PWD='s3cr3t';Encrypt=optional;TrustServerCertificate=yes",
        );
        assert!(quoted.is_ok());
        if let Ok(t) = quoted {
            assert_eq!(t.host, "srv.local");
            assert_eq!(t.port, 2433);
            assert_eq!(t.database.as_deref(), Some("sales"));
            assert!(!t.is_encrypted);
            assert!(t.trusts_certificate);
            let dbg = format!("{t:?}");
            assert!(dbg.contains("srv.local"));
            assert!(!dbg.contains("s3cr3t"));
        }
        let no_port = parse_sql_server_connection_string(
            "sqlserver://db.local;database=app;user=u;password=p",
        );
        assert!(no_port.is_ok());
        if let Ok(t) = no_port {
            assert_eq!(t.port, 1433);
            assert_eq!(t.database.as_deref(), Some("app"));
        }
        assert_eq!(rewrite_mssql_params_to_tiberius("SELECT 1", 0), "SELECT 1");
        assert_eq!(
            rewrite_mssql_params_to_tiberius("SELECT @p5, @p0x", 1),
            "SELECT @p5, @p0x"
        );

        // Every tiberius::ColumnData variant (both Some and None).
        assert_eq!(tiberius_cell(&ColumnData::U8(Some(5))), Cell::Int(5));
        assert_eq!(tiberius_cell(&ColumnData::U8(None)), Cell::Null);
        assert_eq!(tiberius_cell(&ColumnData::I16(Some(-2))), Cell::Int(-2));
        assert_eq!(tiberius_cell(&ColumnData::I16(None)), Cell::Null);
        assert_eq!(tiberius_cell(&ColumnData::I32(Some(42))), Cell::Int(42));
        assert_eq!(tiberius_cell(&ColumnData::I32(None)), Cell::Null);
        assert_eq!(tiberius_cell(&ColumnData::I64(Some(99))), Cell::Int(99));
        assert_eq!(tiberius_cell(&ColumnData::I64(None)), Cell::Null);
        assert_eq!(tiberius_cell(&ColumnData::F32(Some(1.5))), Cell::Float(1.5));
        assert_eq!(tiberius_cell(&ColumnData::F32(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::F64(Some(2.25))),
            Cell::Float(2.25)
        );
        assert_eq!(tiberius_cell(&ColumnData::F64(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::Bit(Some(true))),
            Cell::Bool(true)
        );
        assert_eq!(tiberius_cell(&ColumnData::Bit(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::String(Some(Cow::Borrowed("ok")))),
            Cell::Text("ok".into())
        );
        assert_eq!(tiberius_cell(&ColumnData::String(None)), Cell::Null);
        let guid = Uuid::nil();
        assert_eq!(
            tiberius_cell(&ColumnData::Guid(Some(guid))),
            Cell::Text(guid.to_string().to_uppercase())
        );
        assert_eq!(tiberius_cell(&ColumnData::Guid(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::Binary(Some(Cow::Borrowed(&[1, 2])))),
            Cell::Bytes(vec![1, 2])
        );
        assert_eq!(tiberius_cell(&ColumnData::Binary(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::Numeric(Some(Numeric::new_with_scale(125, 2)))),
            Cell::Float(1.25)
        );
        assert_eq!(tiberius_cell(&ColumnData::Numeric(None)), Cell::Null);
        assert_eq!(
            tiberius_cell(&ColumnData::Xml(Some(Cow::Owned(XmlData::new("<a/>"))))),
            Cell::Text("<a/>".into())
        );
        assert_eq!(tiberius_cell(&ColumnData::Xml(None)), Cell::Null);

        assert!(matches!(
            tiberius_cell(&ColumnData::DateTime(Some(TdsDateTime::new(40000, 300)))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::DateTime(None)), Cell::Null);
        assert!(matches!(
            tiberius_cell(&ColumnData::SmallDateTime(Some(TdsSmallDateTime::new(
                40000, 10
            )))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::SmallDateTime(None)), Cell::Null);
        let d = TdsDate::new(738_000);
        let t = TdsTime::new(100, 0);
        let dt2 = TdsDateTime2::new(d, t);
        assert!(matches!(
            tiberius_cell(&ColumnData::DateTime2(Some(dt2))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::DateTime2(None)), Cell::Null);
        assert!(matches!(
            tiberius_cell(&ColumnData::Date(Some(d))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::Date(None)), Cell::Null);
        assert!(matches!(
            tiberius_cell(&ColumnData::Time(Some(t))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::Time(None)), Cell::Null);
        assert!(matches!(
            tiberius_cell(&ColumnData::DateTimeOffset(Some(TdsDateTimeOffset::new(
                dt2, 60
            )))),
            Cell::Time(_)
        ));
        assert_eq!(tiberius_cell(&ColumnData::DateTimeOffset(None)), Cell::Null);
    }

    #[tokio::test]
    async fn sql_server_catalog_open_refusals_and_closed_session_methods() {
        let empty = ApprovedHosts::default();
        assert!(SqlServerCatalog::open("Database=only", &empty)
            .await
            .is_err());
        assert!(
            SqlServerCatalog::open("mssql://u:p@unapproved.example.com:1433/db", &empty)
                .await
                .is_err()
        );

        // Approved loopback port that closes immediately exercises TCP connect + error path cleanly.
        if let Ok(listener) = tokio::net::TcpListener::bind("127.0.0.1:0").await {
            if let Ok(addr) = listener.local_addr() {
                drop(listener);
                let mut approved = ApprovedHosts::default();
                approved.approve("127.0.0.1", vec![std::net::IpAddr::from([127, 0, 0, 1])]);
                assert!(SqlServerCatalog::open(
                    &format!(
                        "mssql://u:p@127.0.0.1:{}/db?encrypt=false&trustServerCertificate=true",
                        addr.port()
                    ),
                    &approved
                )
                .await
                .is_err());
            }
        }

        // Closed SqlServerCatalog exercises CatalogSession trait methods & Debug.
        let mut cat = SqlServerCatalog { client: None };
        assert!(format!("{cat:?}").contains("SqlServerCatalog"));
        assert!(cat.is_busy().await.is_err());
        let mut opts = TableHealthCollectOptions::new();
        assert!(cat.read(&opts).await.is_err());
        opts.query_history_lookback_in_seconds = 0;
        assert!(cat.read_lineage(&opts).await.is_ok());
        opts.query_history_lookback_in_seconds = 3600;
        let lin_err = cat.read_lineage(&opts).await;
        assert!(lin_err.ok().is_some_and(|l| !l.warnings.is_empty()));
        assert!(cat
            .read_aggregate("SELECT @p0", &["a".into()], None)
            .await
            .is_err());
        Box::new(cat).close().await;
    }
}
