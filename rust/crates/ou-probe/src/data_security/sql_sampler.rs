//! Read-only SQL database sampler for Data Security (`DatabaseSampler.ts`).

use super::*;
use ou_http_kit::{AnswerSize, CountedAnswers};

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
    column: &ColumnToSample,
    excluded: &HashSet<String>,
) -> bool {
    let schema = table.schema.to_lowercase();
    let table_name = table.table.to_lowercase();
    let col_name = column.name.to_lowercase();
    excluded.contains(&format!("{schema}.{table_name}.{col_name}"))
        || excluded.contains(&format!("{table_name}.{col_name}"))
}

pub(super) enum SqlSamplerSession {
    Postgres(PgConnection),
    Mysql(MySqlConnection),
    SqlServer(Box<TdsClient<tokio_util::compat::Compat<CountedAnswers<TcpStream>>>>),
}

impl SqlSamplerSession {
    async fn open(engine: &str, connection_string: &str) -> Result<Self, String> {
        match engine {
            "postgresql" => {
                let options = postgres_options(connection_string)
                    .await
                    .map_err(|e| e.to_string())?
                    .application_name(APPLICATION_NAME)
                    .statement_cache_capacity(0);
                let connecting = ou_postgres_relay::connect(&options);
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
                let mut conn = tokio::time::timeout(CONNECT_TIMEOUT, connect_mysql(&options))
                    .await
                    .map_err(|_| "Connecting to MySQL timed out.".to_string())?
                    .map_err(|e| mysql_error(e).to_string())?;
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
                let parsed = parse_sql_server_connection(connection_string)?;
                let host_only = parsed.server.split('\\').next().unwrap_or(&parsed.server);
                let mut cfg = TdsConfig::new();
                cfg.host(host_only);
                cfg.port(parsed.port);
                if let Some(ref db) = parsed.database {
                    if !db.is_empty() {
                        cfg.database(db);
                    }
                }
                cfg.application_name(APPLICATION_NAME);
                cfg.readonly(true);
                cfg.authentication(AuthMethod::sql_server(
                    parsed.user.as_deref().unwrap_or_default(),
                    parsed.password.as_deref().unwrap_or_default(),
                ));
                if parsed.encrypt {
                    cfg.encryption(EncryptionLevel::Required);
                    if parsed.trust_server_certificate {
                        cfg.trust_cert();
                    }
                } else {
                    cfg.encryption(EncryptionLevel::NotSupported);
                    cfg.trust_cert();
                }
                let client = tokio::time::timeout(CONNECT_TIMEOUT, async {
                    let addresses: Vec<SocketAddr> = lookup_host((host_only, parsed.port))
                        .await
                        .map_err(|e| e.to_string())?
                        .collect();
                    let tcp = connect_to_one_of(&addresses)
                        .await
                        .map_err(|e| e.to_string())?;
                    let _ = tcp.set_nodelay(true);
                    let tcp = CountedAnswers::new(tcp, AnswerSize::of_an_answer());
                    TdsClient::connect(cfg, tcp.compat_write())
                        .await
                        .map_err(|e| e.to_string())
                })
                .await
                .map_err(|_| "Connecting to SQL Server timed out.".to_string())??;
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
    client: &mut TdsClient<tokio_util::compat::Compat<CountedAnswers<TcpStream>>>,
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

pub(super) struct ParsedSqlServerConnection {
    server: String,
    port: u16,
    user: Option<String>,
    password: Option<String>,
    database: Option<String>,
    encrypt: bool,
    trust_server_certificate: bool,
}

pub(super) fn parse_sql_server_connection(
    connection_string: &str,
) -> Result<ParsedSqlServerConnection, String> {
    let trimmed = connection_string.trim();
    if trimmed.is_empty() {
        return Err("SQL Server connection string is empty.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    let stripped = [
        "jdbc:sqlserver://",
        "jdbc:mssql://",
        "sqlserver://",
        "mssql://",
    ]
    .iter()
    .find(|p| lower.starts_with(*p))
    .map(|p| &trimmed[p.len()..]);

    if let Some(rest) = stripped {
        let semicolon = rest.find(';');
        let has_authority = rest.contains('@')
            && semicolon.is_none_or(|semi| rest.find('@').is_some_and(|at| at < semi));
        if !has_authority {
            let host_part = semicolon.map_or(rest, |s| &rest[..s]);
            let (server, port) = match host_part.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(1433)),
                None => (host_part.to_string(), 1433),
            };
            let mut pairs = HashMap::new();
            if let Some(semi) = semicolon {
                for pair in rest[semi + 1..].split(';') {
                    if let Some((k, v)) = pair.split_once('=') {
                        pairs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
            }
            return Ok(ParsedSqlServerConnection {
                server,
                port,
                user: pairs.get("user").or_else(|| pairs.get("username")).cloned(),
                password: pairs.get("password").cloned(),
                database: pairs
                    .get("databasename")
                    .or_else(|| pairs.get("database"))
                    .cloned(),
                encrypt: pairs.get("encrypt").map(String::as_str) != Some("false"),
                trust_server_certificate: pairs
                    .get("trustservercertificate")
                    .is_some_and(|v| v.eq_ignore_ascii_case("true")),
            });
        }
        let url = Url::parse(&format!("mssql://{rest}")).map_err(|e| e.to_string())?;
        let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let path_db = percent_decode(url.path().trim_start_matches('/')).unwrap_or_default();
        let database = if !path_db.is_empty() {
            Some(path_db)
        } else {
            params
                .get("database")
                .or_else(|| params.get("databaseName"))
                .filter(|s| !s.is_empty())
                .cloned()
        };
        return Ok(ParsedSqlServerConnection {
            server: url.host_str().unwrap_or_default().to_string(),
            port: url.port().unwrap_or(1433),
            user: percent_decode(url.username()).filter(|s| !s.is_empty()),
            password: url
                .password()
                .and_then(percent_decode)
                .filter(|s| !s.is_empty()),
            database,
            encrypt: params.get("encrypt").map(String::as_str) != Some("false"),
            trust_server_certificate: params
                .get("trustServerCertificate")
                .or_else(|| params.get("trustservercertificate"))
                .is_some_and(|v| v.eq_ignore_ascii_case("true")),
        });
    }

    let mut pairs = HashMap::new();
    for pair in trimmed.split(';') {
        if let Some((k, v)) = pair.split_once('=') {
            let value = v.trim();
            let unquoted = ['"', '\'']
                .iter()
                .find_map(|q| value.strip_prefix(*q).and_then(|r| r.strip_suffix(*q)))
                .unwrap_or(value);
            pairs.insert(k.trim().to_ascii_lowercase(), unquoted.to_string());
        }
    }
    let raw_server = pairs
        .get("server")
        .or_else(|| pairs.get("data source"))
        .or_else(|| pairs.get("addr"))
        .or_else(|| pairs.get("address"))
        .cloned()
        .ok_or_else(|| "SQL Server connection string is missing Server.".to_string())?;
    let stripped_proto = raw_server
        .strip_prefix("tcp:")
        .or_else(|| raw_server.strip_prefix("TCP:"))
        .unwrap_or(&raw_server);
    let (server, port) = if let Some((h, p)) = stripped_proto.rsplit_once(',') {
        (
            h.trim().to_string(),
            p.trim().parse::<u16>().unwrap_or(1433),
        )
    } else if let Some((h, p)) = stripped_proto.rsplit_once(':') {
        (
            h.trim().to_string(),
            p.trim().parse::<u16>().unwrap_or(1433),
        )
    } else {
        (stripped_proto.trim().to_string(), 1433)
    };
    Ok(ParsedSqlServerConnection {
        server,
        port,
        user: pairs
            .get("user id")
            .or_else(|| pairs.get("uid"))
            .or_else(|| pairs.get("user"))
            .cloned(),
        password: pairs.get("password").or_else(|| pairs.get("pwd")).cloned(),
        database: pairs
            .get("database")
            .or_else(|| pairs.get("initial catalog"))
            .cloned(),
        encrypt: pairs
            .get("encrypt")
            .map(|v| {
                !matches!(
                    v.to_ascii_lowercase().as_str(),
                    "false" | "no" | "0" | "off"
                )
            })
            .unwrap_or(true),
        trust_server_certificate: pairs
            .get("trustservercertificate")
            .or_else(|| pairs.get("trust server certificate"))
            .is_some_and(|v| {
                matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1" | "on")
            }),
    })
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
) -> Result<ContentScanResult, String> {
    let secrets = connection_secrets(connection_string);
    let mut result = ContentScanResult {
        is_complete: true,
        ..ContentScanResult::default()
    };
    let mut warnings: Vec<String> = Vec::new();
    let mut fingerprints = FingerprintAccumulator::new(&options.fingerprint_key);
    let mut locations: Vec<LocationFindings> = Vec::new();
    let mut plaintext_password_fields: Vec<String> = Vec::new();
    let mut unplaced_fields: Vec<UnplacedField> = Vec::new();
    let mut shadow_counts: ShadowCounts = BTreeMap::new();
    let excluded = read_sql_exclusions(&options.exclusions);
    let mut is_complete = true;
    let mut estimated_records: f64 = 0.0;

    if Utc::now() >= options.deadline {
        result.warnings =
            vec!["The scan reached its time limit before it could connect.".to_string()];
        result.is_complete = false;
        return Ok(result);
    }

    let mut session = SqlSamplerSession::open(engine, connection_string)
        .await
        .map_err(|err| {
            format!(
                "Could not connect to the database: {}",
                sanitize_error_message(&err, &secrets)
            )
        })?;

    let list_limit = MAX_LISTED_TABLES.min(options.limits.max_tables.max(1) * TABLE_LISTING_FACTOR);
    let listed = match session.list_tables(list_limit).await {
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

    let mut eligible: Vec<TableToSample> = listed
        .into_iter()
        .filter(|t| !is_sql_table_excluded(t, &excluded))
        .collect();
    let eligible_count = eligible.len();
    // Non-empty tables first, preserving catalog order within each group.
    eligible.sort_by_key(|t| i32::from(t.estimated_rows == 0));
    let mut chosen: Vec<TableToSample> = eligible
        .into_iter()
        .take(options.limits.max_tables)
        .collect();
    let mut turn = ModelTurnTracker::new(options.model.as_ref(), options.model_resume_at.clone());
    if turn.is_turning() {
        let indexed: Vec<(usize, String)> = chosen
            .iter()
            .enumerate()
            .map(|(i, t)| (i, format!("{}.{}", t.schema, t.table)))
            .collect();
        let rotated = rotate_for_model(
            &indexed,
            |(_, name)| name.as_str(),
            options.model_resume_at.as_deref(),
        );
        let original = chosen;
        chosen = rotated
            .into_iter()
            .filter_map(|(i, _)| original.get(i).cloned())
            .collect();
    }

    if eligible_count > chosen.len() {
        is_complete = false;
        push_warning(
            &mut warnings,
            format!(
                "{} tables were not sampled: the scan reads at most {} tables.",
                eligible_count - chosen.len(),
                options.limits.max_tables,
            ),
        );
    }

    let mut consecutive_failures = 0usize;
    let total_chosen = chosen.len();
    let table_names: Vec<String> = chosen
        .iter()
        .map(|t| format!("{}.{}", t.schema, t.table))
        .collect();

    for (idx, table) in chosen.iter().enumerate() {
        let name = table_names[idx].clone();
        let time_left_ms = (options.deadline - Utc::now()).num_milliseconds();
        if time_left_ms <= 0 {
            turn.not_reached(&name);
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
            turn.not_reached(&name);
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
            turn.not_reached(&name);
            is_complete = false;
            push_warning(
                &mut warnings,
                format!(
                    "The scan stopped after {MAX_CONSECUTIVE_FAILURES} tables in a row could not be read."
                ),
            );
            break;
        }

        let sample_res = async {
            let columns: Vec<ColumnToSample> = session
                .list_columns(table)
                .await?
                .into_iter()
                .filter(|col| {
                    !SKIPPED_SQL_TYPES.contains(&col.data_type.as_str())
                        && !is_sql_column_excluded(table, col, &excluded)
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
            }
            Ok(Some((columns, rows))) => {
                consecutive_failures = 0;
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
                    continue;
                }

                let next_name = if table_names.len() > 1 {
                    table_names
                        .get((idx + 1) % table_names.len())
                        .map(String::as_str)
                } else {
                    None
                };
                let recognitions = if options.model.is_some() {
                    turn.begin();
                    let owned_fields: Vec<(String, Vec<FieldValue>, bool)> = fields
                        .iter()
                        .map(|f| (f.path.to_string(), f.values.clone(), false))
                        .collect();
                    let found =
                        recognize_fields_probe_async(options.model.as_ref(), owned_fields).await;
                    turn.end(&name, next_name);
                    found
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
                estimated_records += classified.sensitive_share * table_rows;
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

    for warning in get_model_warnings(options.model.as_ref(), CONTENT_STORE_KEY) {
        push_warning(&mut warnings, warning);
    }
    if turn.is_turning() {
        let next_val = with_model_resume_at(None, turn.next_resume_at().as_deref());
        if let Value::Object(map) = next_val {
            if !map.is_empty() {
                result.next_state = Some(map);
            }
        }
    }

    result.locations = locations;
    result.fingerprints = fingerprints.fingerprints();
    result.plaintext_password_fields = plaintext_password_fields;
    result.warnings = warnings;
    result.is_complete = is_complete;
    result.estimated_records =
        (result.objects_read > 0).then_some(estimated_records.round() as u64);
    result.unplaced_fields = unplaced_fields;
    if !options.shadow_detectors.is_empty() {
        result.shadow_counts = Some(shadow_counts);
    }

    Ok(result)
}
