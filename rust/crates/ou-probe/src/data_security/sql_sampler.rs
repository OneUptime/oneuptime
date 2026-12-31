//! Read-only SQL database sampler for Data Security (`DatabaseSampler.ts`).

use super::*;
use crate::data_observability::{
    default_data_observability_ssrf_policy, open_sql_server, resolve_and_pin_host, AllowedHosts,
};
use ou_data_source_reader::sql_server::{SqlServerClient, SqlServerTarget};
use std::net::IpAddr;
use tiberius::{ColumnData, Query as TdsQuery};

// ============================================================================
// SQL Database Sampler (`DatabaseSampler.ts`)
// ============================================================================

#[derive(Debug, Clone)]
pub(super) struct TableToSample {
    schema: String,
    table: String,
    estimated_rows: i64,
}

#[derive(Debug, Clone)]
pub(super) struct ColumnToSample {
    name: String,
    data_type: String,
}

pub(super) fn check_identifier(name: &str, max_length: usize) -> Result<(), String> {
    if name.is_empty() || utf16_len(name) > max_length || name.contains('\0') {
        return Err("A table or column name could not be quoted safely.".to_string());
    }
    Ok(())
}

/// Quotes a PostgreSQL identifier (`quotePostgresIdentifier`).
pub fn quote_postgres_identifier(name: &str) -> Result<String, String> {
    check_identifier(name, 1_024)?;
    Ok(format!("\"{}\"", name.replace('"', "\"\"")))
}

/// Quotes a MySQL/MariaDB identifier (`quoteMySqlIdentifier`).
pub fn quote_mysql_identifier(name: &str) -> Result<String, String> {
    check_identifier(name, 1_024)?;
    Ok(format!("`{}`", name.replace('`', "``")))
}

/// Quotes a SQL Server identifier (`quoteSqlServerIdentifier`).
pub fn quote_sql_server_identifier(name: &str) -> Result<String, String> {
    check_identifier(name, 128)?;
    Ok(format!("[{}]", name.replace(']', "]]")))
}

pub(super) fn read_sql_exclusions(exclusions: &[String]) -> HashSet<String> {
    exclusions
        .iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

pub(super) fn is_sql_table_excluded(table: &TableToSample, excluded: &HashSet<String>) -> bool {
    let schema = table.schema.to_lowercase();
    let name = table.table.to_lowercase();
    excluded.contains(&schema)
        || excluded.contains(&name)
        || excluded.contains(&format!("{schema}.{name}"))
}

pub(super) fn is_sql_column_excluded(
    table: &TableToSample,
    column: &str,
    excluded: &HashSet<String>,
) -> bool {
    let schema = table.schema.to_lowercase();
    let table_name = table.table.to_lowercase();
    let col_name = column.to_lowercase();
    excluded.contains(&format!("{schema}.{table_name}.{col_name}"))
        || excluded.contains(&format!("{table_name}.{col_name}"))
}

/// Whether a column known to hold passwords, by its name in a finding, is in one of the tables that
/// a scan has not read, and not one that the exclusions name.
fn is_in_unread(field: &str, unread: &[&TableToSample], excluded: &HashSet<String>) -> bool {
    unread.iter().any(|table| {
        field
            .strip_prefix(&format!("{}.{}.", table.schema, table.table))
            .is_some_and(|column| !is_sql_column_excluded(table, column, excluded))
    })
}

pub(super) enum SqlSamplerSession {
    Postgres(PgConnection),
    Mysql(MySqlConnection),
    SqlServer(Box<SqlServerClient>),
}

/// Connects to the first of `addresses` that answers. What it answers is final, also when it is
/// a refusal; when none does, the first address says why.
pub(crate) async fn connect_mysql_at(
    options: &MySqlConnectOptions,
    addresses: &[IpAddr],
) -> Result<MySqlConnection, String> {
    let mut unreachable = None;
    for address in addresses {
        let pinned = options.clone().host(&address.to_string());
        let why = match tokio::time::timeout(CONNECT_TIMEOUT, connect_mysql(&pinned)).await {
            Ok(Ok(connection)) => return Ok(connection),
            Ok(Err(error @ sqlx::Error::Io(_))) => mysql_error(error).to_string(),
            Ok(Err(refusal)) => return Err(mysql_error(refusal).to_string()),
            Err(_) => "Connecting to MySQL timed out.".to_string(),
        };
        unreachable.get_or_insert(why);
    }
    Err(unreachable.unwrap_or_else(|| "Connecting to MySQL failed.".to_string()))
}

impl SqlSamplerSession {
    async fn open(
        engine: &str,
        connection_string: &str,
        trusted_cas: &TrustedCas,
    ) -> Result<Self, String> {
        let policy = default_data_observability_ssrf_policy();
        match engine {
            "postgresql" => {
                let options = postgres_options(connection_string)
                    .await
                    .map_err(|e| e.to_string())?
                    .application_name(APPLICATION_NAME)
                    .statement_cache_capacity(0);
                let approved =
                    resolve_and_pin_host(options.get_host(), options.get_port(), &policy).await?;
                let connecting = ou_postgres_relay::connect_at(&options, &approved);
                let mut conn = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
                    .await
                    .map_err(|_| "Connecting to PostgreSQL timed out.".to_string())?
                    .map_err(|e| postgres_error(e).to_string())?;
                if let Err(err) = tokio::time::timeout(
                    STATEMENT_TIMEOUT,
                    conn.execute(sqlx::raw_sql(
                        "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY",
                    )),
                )
                .await
                .map_err(|_| "Setting PostgreSQL read-only session timed out.".to_string())
                .and_then(|r| r.map_err(|e| e.to_string()))
                {
                    let _ = conn.close().await;
                    return Err(err);
                }
                Ok(Self::Postgres(conn))
            }
            "mysql" => {
                let options = mysql_options(connection_string)
                    .await
                    .map_err(|e| e.to_string())?
                    .statement_cache_capacity(0);
                if options.get_socket().is_some() {
                    return Err(
                        "Unix socket paths are not allowed in MySQL data security sampling."
                            .to_string(),
                    );
                }
                let approved =
                    resolve_and_pin_host(options.get_host(), options.get_port(), &policy).await?;
                let mut conn = connect_mysql_at(&options, &approved).await?;
                let setup = async {
                    conn.execute(sqlx::raw_sql("SET SESSION TRANSACTION READ ONLY"))
                        .await?;
                    conn.execute(sqlx::raw_sql(AssertSqlSafe(format!(
                        "SET SESSION lock_wait_timeout = {}",
                        LOCK_TIMEOUT.as_secs().max(1)
                    ))))
                    .await?;
                    if conn
                        .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                            "SET SESSION MAX_EXECUTION_TIME = {}",
                            STATEMENT_TIMEOUT.as_millis()
                        ))))
                        .await
                        .is_err()
                    {
                        conn.execute(sqlx::raw_sql(AssertSqlSafe(format!(
                            "SET SESSION max_statement_time = {}",
                            STATEMENT_TIMEOUT.as_secs().max(1)
                        ))))
                        .await?;
                    }
                    Ok::<(), sqlx::Error>(())
                };
                if let Err(err) = tokio::time::timeout(STATEMENT_TIMEOUT, setup)
                    .await
                    .map_err(|_| "Setting MySQL read-only session timed out.".to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))
                {
                    let _ = conn.close().await;
                    return Err(err);
                }
                Ok(Self::Mysql(conn))
            }
            "sqlserver" => {
                let target = SqlServerTarget::read(connection_string)?;
                let hosts = AllowedHosts(&policy);
                let client =
                    open_sql_server(&target, &hosts, APPLICATION_NAME, trusted_cas).await?;
                Ok(Self::SqlServer(Box::new(client)))
            }
            other => Err(format!("Data Security cannot sample {other} databases.")),
        }
    }

    async fn list_tables(&mut self, limit: usize) -> Result<Vec<TableToSample>, String> {
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        match self {
            Self::Postgres(conn) => {
                let rows = pg_ro_query(
                    conn,
                    STATEMENT_TIMEOUT,
                    "SELECT t.table_schema AS table_schema, t.table_name AS table_name,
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
                       AND t.table_schema NOT LIKE 'pg\\_toast%'
                       AND t.table_schema NOT LIKE 'pg\\_temp\\_%'
                       AND NOT c.relispartition
                     ORDER BY t.table_schema, t.table_name
                     LIMIT $1",
                    &[SqlParam::Int(limit_i64)],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let schema: String = row.try_get("table_schema").ok()?;
                        let table: String = row.try_get("table_name").ok()?;
                        if schema.is_empty() || table.is_empty() {
                            return None;
                        }
                        let estimated_rows: i64 = row.try_get("estimated_rows").unwrap_or(-1);
                        Some(TableToSample {
                            schema,
                            table,
                            estimated_rows,
                        })
                    })
                    .collect())
            }
            Self::Mysql(conn) => {
                let rows = mysql_ro_query(
                    conn,
                    STATEMENT_TIMEOUT,
                    "SELECT TABLE_SCHEMA AS table_schema, TABLE_NAME AS table_name, TABLE_ROWS AS estimated_rows
                     FROM information_schema.TABLES
                     WHERE TABLE_TYPE = 'BASE TABLE'
                       AND TABLE_SCHEMA NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')
                       AND (DATABASE() IS NULL OR TABLE_SCHEMA = DATABASE())
                     ORDER BY TABLE_SCHEMA, TABLE_NAME
                     LIMIT ?",
                    &[SqlParam::Int(limit_i64)],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let schema = mysql_text_col(row, 0)?;
                        let table = mysql_text_col(row, 1)?;
                        if schema.is_empty() || table.is_empty() {
                            return None;
                        }
                        let estimated_rows = row
                            .try_get::<Option<i64>, _>(2)
                            .ok()
                            .flatten()
                            .or_else(|| {
                                row.try_get::<Option<u64>, _>(2)
                                    .ok()
                                    .flatten()
                                    .and_then(|u| i64::try_from(u).ok())
                            })
                            .unwrap_or(-1);
                        Some(TableToSample {
                            schema,
                            table,
                            estimated_rows,
                        })
                    })
                    .collect())
            }
            Self::SqlServer(client) => {
                let rows = tds_query(
                    client,
                    STATEMENT_TIMEOUT,
                    "SELECT TOP (@P1) t.TABLE_SCHEMA AS table_schema, t.TABLE_NAME AS table_name,
                       (SELECT SUM(p.rows) FROM sys.partitions p
                         WHERE p.object_id = OBJECT_ID(QUOTENAME(t.TABLE_SCHEMA) + N'.' + QUOTENAME(t.TABLE_NAME))
                           AND p.index_id IN (0, 1)) AS estimated_rows
                     FROM INFORMATION_SCHEMA.TABLES t
                     WHERE t.TABLE_TYPE = 'BASE TABLE'
                       AND t.TABLE_SCHEMA NOT IN ('sys', 'INFORMATION_SCHEMA')
                       AND COALESCE(OBJECTPROPERTY(OBJECT_ID(QUOTENAME(t.TABLE_SCHEMA) + N'.' + QUOTENAME(t.TABLE_NAME)), 'IsMSShipped'), 0) = 0
                     ORDER BY t.TABLE_SCHEMA, t.TABLE_NAME",
                    &[SqlParam::Int(limit_i64)],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let schema = tds_col_text(row, 0)?;
                        let table = tds_col_text(row, 1)?;
                        if schema.is_empty() || table.is_empty() {
                            return None;
                        }
                        let estimated_rows = tds_col_i64(row, 2).unwrap_or(-1);
                        Some(TableToSample {
                            schema,
                            table,
                            estimated_rows,
                        })
                    })
                    .collect())
            }
        }
    }

    async fn list_columns(&mut self, table: &TableToSample) -> Result<Vec<ColumnToSample>, String> {
        let max_cols = MAX_COLUMNS_PER_TABLE * 2;
        match self {
            Self::Postgres(conn) => {
                let sql = format!(
                    "SELECT column_name, data_type
                     FROM information_schema.columns
                     WHERE table_schema = $1 AND table_name = $2
                     ORDER BY ordinal_position
                     LIMIT {max_cols}"
                );
                let rows = pg_ro_query(
                    conn,
                    STATEMENT_TIMEOUT,
                    &sql,
                    &[
                        SqlParam::Text(table.schema.clone()),
                        SqlParam::Text(table.table.clone()),
                    ],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let name: String = row.try_get("column_name").ok()?;
                        if name.is_empty() {
                            return None;
                        }
                        let data_type: String = row
                            .try_get::<Option<String>, _>("data_type")
                            .ok()
                            .flatten()
                            .unwrap_or_default()
                            .to_lowercase();
                        Some(ColumnToSample { name, data_type })
                    })
                    .collect())
            }
            Self::Mysql(conn) => {
                let sql = format!(
                    "SELECT COLUMN_NAME AS column_name, DATA_TYPE AS data_type
                     FROM information_schema.COLUMNS
                     WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?
                     ORDER BY ORDINAL_POSITION
                     LIMIT {max_cols}"
                );
                let rows = mysql_ro_query(
                    conn,
                    STATEMENT_TIMEOUT,
                    &sql,
                    &[
                        SqlParam::Text(table.schema.clone()),
                        SqlParam::Text(table.table.clone()),
                    ],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let name = mysql_text_col(row, 0)?;
                        if name.is_empty() {
                            return None;
                        }
                        let data_type = mysql_text_col(row, 1).unwrap_or_default().to_lowercase();
                        Some(ColumnToSample { name, data_type })
                    })
                    .collect())
            }
            Self::SqlServer(client) => {
                let sql = format!(
                    "SELECT TOP ({max_cols}) COLUMN_NAME AS column_name, DATA_TYPE AS data_type
                     FROM INFORMATION_SCHEMA.COLUMNS
                     WHERE TABLE_SCHEMA = @P1 AND TABLE_NAME = @P2
                     ORDER BY ORDINAL_POSITION"
                );
                let rows = tds_query(
                    client,
                    STATEMENT_TIMEOUT,
                    &sql,
                    &[
                        SqlParam::Text(table.schema.clone()),
                        SqlParam::Text(table.table.clone()),
                    ],
                )
                .await?;
                Ok(rows
                    .iter()
                    .filter_map(|row| {
                        let name = tds_col_text(row, 0)?;
                        if name.is_empty() {
                            return None;
                        }
                        let data_type = tds_col_text(row, 1).unwrap_or_default().to_lowercase();
                        Some(ColumnToSample { name, data_type })
                    })
                    .collect())
            }
        }
    }

    /// Samples up to `limit` rows from `table`, returning `Vec<Vec<Option<String>>>` aligned with
    /// `columns`.
    async fn sample_rows(
        &mut self,
        table: &TableToSample,
        columns: &[ColumnToSample],
        limit: usize,
        timeout: Duration,
    ) -> Result<Vec<Vec<Option<String>>>, String> {
        let limit = limit.max(1);
        match self {
            Self::Postgres(conn) => {
                let mut select_parts = Vec::with_capacity(columns.len());
                for (idx, col) in columns.iter().enumerate() {
                    let qcol = quote_postgres_identifier(&col.name)?;
                    let alias = quote_postgres_identifier(&format!("c{idx}"))?;
                    select_parts.push(format!(
                        "LEFT(CAST({qcol} AS text), {MAX_VALUE_LENGTH}) AS {alias}"
                    ));
                }
                let select = select_parts.join(", ");
                let from = format!(
                    "{}.{}",
                    quote_postgres_identifier(&table.schema)?,
                    quote_postgres_identifier(&table.table)?
                );
                let is_large = table.estimated_rows > (limit as i64) * TABLESAMPLE_FACTOR;
                let rows = if is_large {
                    let percent = (((limit as f64) * 4.0) / (table.estimated_rows as f64) * 100.0)
                        .clamp(0.0001, 100.0);
                    let sampled = pg_ro_query(
                        conn,
                        timeout,
                        &format!(
                            "SELECT {select} FROM {from} TABLESAMPLE SYSTEM ({percent:.4}) LIMIT {limit}"
                        ),
                        &[],
                    )
                    .await?;
                    if sampled.len() >= limit.div_ceil(2) {
                        sampled
                    } else {
                        pg_ro_query(
                            conn,
                            timeout,
                            &format!("SELECT {select} FROM {from} LIMIT {limit}"),
                            &[],
                        )
                        .await?
                    }
                } else {
                    pg_ro_query(
                        conn,
                        timeout,
                        &format!("SELECT {select} FROM {from} LIMIT {limit}"),
                        &[],
                    )
                    .await?
                };
                Ok(rows
                    .iter()
                    .map(|row| {
                        (0..columns.len())
                            .map(|idx| row.try_get::<Option<String>, _>(idx).ok().flatten())
                            .collect()
                    })
                    .collect())
            }
            Self::Mysql(conn) => {
                let mut select_parts = Vec::with_capacity(columns.len());
                for (idx, col) in columns.iter().enumerate() {
                    let qcol = quote_mysql_identifier(&col.name)?;
                    let alias = quote_mysql_identifier(&format!("c{idx}"))?;
                    select_parts.push(format!(
                        "LEFT(CAST({qcol} AS CHAR), {MAX_VALUE_LENGTH}) AS {alias}"
                    ));
                }
                let select = select_parts.join(", ");
                let from = format!(
                    "{}.{}",
                    quote_mysql_identifier(&table.schema)?,
                    quote_mysql_identifier(&table.table)?
                );
                let rows = mysql_ro_query(
                    conn,
                    timeout,
                    &format!("SELECT {select} FROM {from} LIMIT {limit}"),
                    &[],
                )
                .await?;
                Ok(rows
                    .iter()
                    .map(|row| {
                        (0..columns.len())
                            .map(|idx| mysql_text_col(row, idx))
                            .collect()
                    })
                    .collect())
            }
            Self::SqlServer(client) => {
                let mut select_parts = Vec::with_capacity(columns.len());
                for (idx, col) in columns.iter().enumerate() {
                    let qcol = quote_sql_server_identifier(&col.name)?;
                    let alias = quote_sql_server_identifier(&format!("c{idx}"))?;
                    let style = if SQL_SERVER_DATE_TYPES.contains(&col.data_type.as_str()) {
                        ", 126"
                    } else {
                        ""
                    };
                    select_parts.push(format!(
                        "LEFT(CONVERT(NVARCHAR(MAX), {qcol}{style}), {MAX_VALUE_LENGTH}) AS {alias}"
                    ));
                }
                let select = select_parts.join(", ");
                let from = format!(
                    "{}.{}",
                    quote_sql_server_identifier(&table.schema)?,
                    quote_sql_server_identifier(&table.table)?
                );
                let rows = tds_query(
                    client,
                    timeout,
                    &format!("SELECT TOP ({limit}) {select} FROM {from}"),
                    &[],
                )
                .await?;
                Ok(rows
                    .iter()
                    .map(|row| {
                        (0..columns.len())
                            .map(|idx| tds_col_text(row, idx))
                            .collect()
                    })
                    .collect())
            }
        }
    }

    async fn close(self) {
        match self {
            Self::Postgres(conn) => {
                let _ = conn.close().await;
            }
            Self::Mysql(conn) => {
                let _ = conn.close().await;
            }
            Self::SqlServer(client) => {
                let _ = tokio::time::timeout(Duration::from_secs(5), client.close()).await;
            }
        }
    }
}

pub(super) enum SqlParam {
    Int(i64),
    Text(String),
}

pub(super) async fn pg_ro_query(
    conn: &mut PgConnection,
    timeout: Duration,
    sql: &str,
    params: &[SqlParam],
) -> Result<Vec<PgRow>, String> {
    let stmt_ms = timeout.as_millis().max(1_000);
    let lock_ms = LOCK_TIMEOUT.min(timeout).as_millis().max(1_000);
    let outer = timeout + Duration::from_secs(5);
    let fut = async {
        conn.execute(sqlx::raw_sql("BEGIN")).await?;
        let res = async {
            conn.execute(sqlx::raw_sql("SET TRANSACTION READ ONLY"))
                .await?;
            conn.execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "SET LOCAL statement_timeout = {stmt_ms}"
            ))))
            .await?;
            conn.execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "SET LOCAL lock_timeout = {lock_ms}"
            ))))
            .await?;
            let mut query = sqlx::query(AssertSqlSafe(sql.to_string())).persistent(false);
            for param in params {
                query = match param {
                    SqlParam::Int(n) => query.bind(*n),
                    SqlParam::Text(s) => query.bind(s.clone()),
                };
            }
            query.fetch_all(&mut *conn).await
        }
        .await;
        let _ = conn.execute(sqlx::raw_sql("ROLLBACK")).await;
        res
    };
    match tokio::time::timeout(outer, fut).await {
        Ok(Ok(rows)) => Ok(rows),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("PostgreSQL query timed out.".to_string()),
    }
}

pub(super) async fn mysql_ro_query(
    conn: &mut MySqlConnection,
    timeout: Duration,
    sql: &str,
    params: &[SqlParam],
) -> Result<Vec<MySqlRow>, String> {
    let outer = timeout + Duration::from_secs(5);
    let fut = async {
        conn.execute(sqlx::raw_sql("START TRANSACTION READ ONLY"))
            .await?;
        let res = async {
            if params.is_empty() {
                let statement = one_mysql_statement(conn, sql).await?;
                return statement.fetch_all(&mut *conn).await;
            }
            let mut query = sqlx::query(AssertSqlSafe(sql.to_string())).persistent(false);
            for param in params {
                query = match param {
                    SqlParam::Int(n) => query.bind(*n),
                    SqlParam::Text(s) => query.bind(s.clone()),
                };
            }
            query.fetch_all(&mut *conn).await
        }
        .await;
        let _ = conn.execute(sqlx::raw_sql("ROLLBACK")).await;
        res
    };
    match tokio::time::timeout(outer, fut).await {
        Ok(Ok(rows)) => Ok(rows),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("MySQL query timed out.".to_string()),
    }
}

pub(super) fn mysql_text_col(row: &MySqlRow, index: usize) -> Option<String> {
    if let Ok(opt) = row.try_get::<Option<String>, _>(index) {
        return opt;
    }
    row.try_get::<Option<Vec<u8>>, _>(index)
        .ok()
        .flatten()
        .map(|bytes| {
            let text = String::from_utf8_lossy(&bytes);
            utf16_prefix(&text, MAX_VALUE_LENGTH).to_string()
        })
}

pub(super) async fn tds_query(
    client: &mut SqlServerClient,
    timeout: Duration,
    sql: &str,
    params: &[SqlParam],
) -> Result<Vec<tiberius::Row>, String> {
    let prefixed = format!(
        "SET LOCK_TIMEOUT {}; SET DEADLOCK_PRIORITY LOW; SET TEXTSIZE {}; {sql}",
        LOCK_TIMEOUT.as_millis(),
        MAX_VALUE_LENGTH * 2
    );
    let fut = async {
        let mut query = TdsQuery::new(prefixed);
        for param in params {
            match param {
                SqlParam::Int(n) => query.bind(*n),
                SqlParam::Text(s) => query.bind(s.as_str()),
            }
        }
        query.query(client).await?.into_first_result().await
    };
    match tokio::time::timeout(timeout, fut).await {
        Ok(Ok(rows)) => Ok(rows),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("SQL Server query timed out.".to_string()),
    }
}

pub(super) fn tds_col_text(row: &tiberius::Row, index: usize) -> Option<String> {
    let data = row.cells().nth(index).map(|(_, d)| d)?;
    match data {
        ColumnData::String(s) => s.as_ref().map(|v| v.to_string()),
        ColumnData::U8(v) => v.map(|n| n.to_string()),
        ColumnData::I16(v) => v.map(|n| n.to_string()),
        ColumnData::I32(v) => v.map(|n| n.to_string()),
        ColumnData::I64(v) => v.map(|n| n.to_string()),
        ColumnData::F32(v) => v.map(|n| n.to_string()),
        ColumnData::F64(v) => v.map(|n| n.to_string()),
        ColumnData::Bit(v) => v.map(|b| b.to_string()),
        ColumnData::Guid(v) => v.map(|g| g.to_string().to_uppercase()),
        ColumnData::Binary(v) => v.as_ref().map(|b| {
            let text = String::from_utf8_lossy(b);
            utf16_prefix(&text, MAX_VALUE_LENGTH).to_string()
        }),
        ColumnData::Numeric(v) => v.map(|n| f64::from(n).to_string()),
        ColumnData::Xml(v) => v.as_ref().map(|x| x.to_string()),
        _ => None,
    }
}

pub(super) fn tds_col_i64(row: &tiberius::Row, index: usize) -> Option<i64> {
    let data = row.cells().nth(index).map(|(_, d)| d)?;
    match data {
        ColumnData::U8(v) => v.map(i64::from),
        ColumnData::I16(v) => v.map(i64::from),
        ColumnData::I32(v) => v.map(i64::from),
        ColumnData::I64(v) => *v,
        ColumnData::Numeric(v) => v.map(|n| f64::from(n) as i64),
        _ => None,
    }
}

pub(super) fn push_warning(warnings: &mut Vec<String>, message: String) {
    if warnings.len() < MAX_WARNINGS && !warnings.contains(&message) {
        warnings.push(message);
    }
}

pub(super) async fn sample_database(
    engine: &str,
    connection_string: &str,
    options: &CompiledScanOptions,
    trusted_cas: &TrustedCas,
) -> Result<ContentScanResult, String> {
    let secrets = connection_secrets(connection_string);
    let mut result = ContentScanResult::before_reading(options);
    let mut warnings: Vec<String> = Vec::new();
    let mut fingerprints = FingerprintAccumulator::new(&options.fingerprint_key);
    let mut locations: Vec<LocationFindings> = Vec::new();
    let mut plaintext_password_fields: Vec<String> = Vec::new();
    let mut unplaced_fields: Vec<UnplacedField> = Vec::new();
    let mut shadow_counts: ShadowCounts = BTreeMap::new();
    let excluded = read_sql_exclusions(&options.exclusions);
    let mut is_complete = true;

    if Utc::now() >= options.deadline {
        result.warnings =
            vec!["The scan reached its time limit before it could connect.".to_string()];
        result.is_complete = false;
        return Ok(result);
    }

    let mut session = SqlSamplerSession::open(engine, connection_string, trusted_cas)
        .await
        .map_err(|err| {
            format!(
                "Could not connect to the database: {}",
                sanitize_error_message(&err, &secrets)
            )
        })?;

    let listed = match session.list_tables(MAX_LISTED_TABLES).await {
        Ok(tables) => tables,
        Err(err) => {
            session.close().await;
            push_warning(
                &mut warnings,
                format!(
                    "Could not list the tables: {}",
                    sanitize_error_message(&err, &secrets)
                ),
            );
            result.warnings = warnings;
            result.is_complete = false;
            return Ok(result);
        }
    };

    let mut chosen: Vec<TableToSample> = listed
        .into_iter()
        .filter(|t| !is_sql_table_excluded(t, &excluded))
        .collect();
    // Non-empty tables first, preserving catalog order within each group.
    chosen.sort_by_key(|t| i32::from(t.estimated_rows == 0));
    let mut is_unread = vec![true; chosen.len()];
    let left_out_count = chosen.len().saturating_sub(options.limits.max_tables);

    if left_out_count > 0 {
        is_complete = false;
        push_warning(
            &mut warnings,
            format!(
                "{left_out_count} tables were not sampled: the scan reads at most {} tables.",
                options.limits.max_tables,
            ),
        );
    }

    let mut consecutive_failures = 0usize;
    let mut tables_tried = 0usize;
    let total_chosen = chosen.len();
    let table_names: Vec<String> = chosen
        .iter()
        .map(|t| format!("{}.{}", t.schema, t.table))
        .collect();
    let mut turns = ScanTurns::new(
        table_names.clone(),
        options.model.as_ref(),
        options.places.clone(),
    );

    while let Some(turn) = turns.next_turn() {
        if tables_tried >= options.limits.max_tables {
            break;
        }
        let (table, name) = (&chosen[turn], &table_names[turn]);
        let time_left_ms = (options.deadline - Utc::now()).num_milliseconds();
        if time_left_ms <= 0 {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan reached its time limit after {} of {} tables.",
                    result.objects_read, total_chosen
                ),
            );
            break;
        }
        if result.bytes_read >= options.limits.max_bytes_total {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan read its {} bytes after {} of {} tables.",
                    options.limits.max_bytes_total, result.objects_read, total_chosen
                ),
            );
            break;
        }
        if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan stopped after {MAX_CONSECUTIVE_FAILURES} tables in a row could not be read."
                ),
            );
            break;
        }
        tables_tried += 1;

        let sample_res = async {
            let columns: Vec<ColumnToSample> = session
                .list_columns(table)
                .await?
                .into_iter()
                .filter(|col| {
                    !SKIPPED_SQL_TYPES.contains(&col.data_type.as_str())
                        && !is_sql_column_excluded(table, &col.name, &excluded)
                })
                .take(MAX_COLUMNS_PER_TABLE)
                .collect();
            if columns.is_empty() {
                return Ok::<Option<(Vec<ColumnToSample>, Vec<Vec<Option<String>>>)>, String>(None);
            }
            let rows_wanted = options
                .limits
                .max_rows_per_table
                .min(MAX_CELLS_PER_TABLE / columns.len())
                .max(1);
            let timeout = STATEMENT_TIMEOUT.min(Duration::from_millis(time_left_ms as u64));
            let rows = session
                .sample_rows(table, &columns, rows_wanted, timeout)
                .await?;
            Ok(Some((columns, rows)))
        }
        .await;

        match sample_res {
            Ok(None) => {
                consecutive_failures = 0;
                is_unread[turn] = false;
            }
            Ok(Some((columns, rows))) => {
                consecutive_failures = 0;
                is_unread[turn] = false;
                result.objects_read += 1;
                result.rows_read += rows.len() as u64;
                if result.read_log.len() < MAX_READ_LOG_ENTRIES {
                    result.read_log.push(name.clone());
                }

                let mut fields = Vec::with_capacity(columns.len());
                for (col_idx, col) in columns.iter().enumerate() {
                    let mut values = Vec::with_capacity(rows.len());
                    for row in &rows {
                        match row.get(col_idx).and_then(Option::as_deref) {
                            Some(text) => {
                                result.bytes_read += utf16_len(text) as u64;
                                values.push(FieldValue::Text(JsString::from(text)));
                            }
                            None => values.push(FieldValue::Null),
                        }
                    }
                    fields.push(CollectedField {
                        path: JsString::from(format!("{name}.{}", col.name)),
                        values,
                    });
                }

                if rows.is_empty() {
                    result.sensitive_records.insert(name.clone(), 0);
                    continue;
                }

                let recognitions = if options.model.is_some() {
                    let owned_fields: Vec<(String, Vec<FieldValue>, bool)> = fields
                        .iter()
                        .map(|f| (f.path.to_string(), f.values.clone(), false))
                        .collect();
                    recognize_fields_probe_async(options.model.as_ref(), owned_fields).await
                } else {
                    None
                };

                let scan_ctx = FieldsScan {
                    scanner: &options.scanner,
                    location_kind: DataStoreLocationKind::Column,
                    recognitions: recognitions.as_ref().map(|r| r as &dyn ModelRecognitions),
                    shadow_detectors: &options.shadow_detectors,
                };
                let classified = classify_collected_fields(&fields, &scan_ctx, &mut fingerprints);
                locations.extend(classified.locations);

                for unplaced in classified.unplaced_fields {
                    if unplaced_fields.len() < MAX_UNPLACED_FIELDS_PER_SCAN {
                        unplaced_fields.push(unplaced);
                    }
                }
                merge_shadow_counts(&mut shadow_counts, &classified.shadow_counts, "");
                for field in classified.plaintext_password_fields {
                    if plaintext_password_fields.len() < MAX_PLAINTEXT_PASSWORD_FIELDS {
                        plaintext_password_fields.push(field);
                    }
                }

                let table_rows = if table.estimated_rows > rows.len() as i64 {
                    table.estimated_rows as f64
                } else {
                    rows.len() as f64
                };
                let records = (classified.sensitive_share * table_rows).round() as u64;
                result.sensitive_records.insert(name.clone(), records);
            }
            Err(err) => {
                consecutive_failures += 1;
                is_complete = false;
                push_warning(
                    &mut warnings,
                    format!(
                        "Could not sample {name}: {}",
                        sanitize_error_message(&err, &secrets)
                    ),
                );
            }
        }
    }

    session.close().await;

    let unread: Vec<&TableToSample> = chosen
        .iter()
        .zip(is_unread)
        .filter_map(|(table, is_unread)| is_unread.then_some(table))
        .collect();
    keep_unread_password_fields(
        &mut plaintext_password_fields,
        &options.password_fields,
        |field| is_in_unread(field, &unread, &excluded),
    );
    for warning in get_model_warnings(options.model.as_ref(), CONTENT_STORE_KEY) {
        push_warning(&mut warnings, warning);
    }
    result.next_state = next_state_at(&turns.places());

    result.locations = locations;
    result.fingerprints = fingerprints.fingerprints();
    result.plaintext_password_fields = plaintext_password_fields;
    result.warnings = warnings;
    result.is_complete = is_complete;
    result.estimated_records =
        (result.objects_read > 0).then(|| result.sensitive_records.values().sum());
    result.unplaced_fields = unplaced_fields;
    if !options.shadow_detectors.is_empty() {
        result.shadow_counts = Some(shadow_counts);
    }

    Ok(result)
}
