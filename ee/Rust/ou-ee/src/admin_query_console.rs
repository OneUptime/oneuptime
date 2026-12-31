//! The OneUptime Health query console of the Enterprise Admin Dashboard
//! (`ee/Server/AdminHealth/QueryConsole.ts`): a statement run against the
//! instance's PostgreSQL or ClickHouse, or a list of Valkey commands, as a
//! master admin types it, answered as `QueryConsole.tsx` reads it.
//!
//! Read-only mode (the default) runs PostgreSQL in a `READ ONLY` transaction
//! that is rolled back, one statement at a time, with neither transaction
//! control nor the functions that act on the server outside the transaction;
//! ClickHouse under `readonly = 2`, reads only; and Valkey's read commands
//! only. Statements that act on the database host are refused in either mode.
//! Every cell is answered as a value - numbers, times, UUIDs, numerics, JSON,
//! bytes - and only SQL `NULL` as `null`.

use crate::admin_health::{iso, js_number, parse_time};
use chrono::NaiveDate;
use fred::interfaces::ClientLike;
use fred::types::{ClusterHash, ConnectHandle, CustomCommand, Value as Reply};
use futures::TryStreamExt;
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::ClickHouseClient;
pub use ou_db_pg::sql_guard::{
    first_sql_keyword, strip_postgres_literals_and_comments as strip_literals_and_comments,
};
use ou_db_pg::sql_guard::{
    strip_postgres_comments_and_string_literals, strip_postgres_comments_keeping_literals,
};
use regex_automata::meta::Regex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, Column, Either, PgPool, Row, TypeInfo, ValueRef};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// Why the console is refused on OneUptime Cloud (`QUERY_CONSOLE_NOT_ON_CLOUD_MESSAGE`).
pub const QUERY_CONSOLE_NOT_ON_CLOUD_MESSAGE: &str = "The OneUptime Health query console is not available on OneUptime Cloud. It runs statements directly against the datastores behind the instance, so it is offered on self-hosted OneUptime Enterprise Edition only.";
/// The most rows a statement answers (`QUERY_MAX_ROWS`).
pub const QUERY_MAX_ROWS: usize = 1000;
/// The rows a statement answers when the request names no limit.
pub const QUERY_DEFAULT_ROWS: usize = 100;
/// The longest a cell is answered, in characters.
pub const QUERY_MAX_CELL_LENGTH: usize = 10000;
/// The most Valkey commands one request runs.
pub const QUERY_REDIS_MAX_COMMANDS: usize = 50;
const QUERY_PG_TIMEOUT_MS: u64 = 30000;
const QUERY_CH_TIMEOUT_SECONDS: u64 = 30;
const QUERY_CH_HARD_TIMEOUT: Duration = Duration::from_secs(QUERY_CH_TIMEOUT_SECONDS + 5);
const QUERY_CH_MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const QUERY_REDIS_TIMEOUT: Duration = Duration::from_millis(15000);
const ERROR_MAX_LENGTH: usize = 4000;
const CURSOR: &str = "oneuptime_console_cursor";

/// The datastores the console runs statements against.
pub const QUERY_CONSOLE_ENGINES: [&str; 3] = ["postgres", "clickhouse", "redis"];

/// Node's `resolveRowLimit`: the rows asked for, at most 1000; 100 when the
/// request asks for none, or for no positive number.
pub fn resolve_row_limit(value: Option<&Value>) -> usize {
    let parsed = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    match parsed {
        Some(rows) if rows.is_finite() && rows > 0.0 => (rows.floor() as usize).min(QUERY_MAX_ROWS),
        _ => QUERY_DEFAULT_ROWS,
    }
}

/// Node's `getQueryErrorMessage`: the message, cut at 4000 characters.
pub fn query_error_message(message: &str) -> String {
    let message = if message.is_empty() {
        "Query failed."
    } else {
        message
    };
    if message.chars().count() > ERROR_MAX_LENGTH {
        format!(
            "{}…",
            message.chars().take(ERROR_MAX_LENGTH).collect::<String>()
        )
    } else {
        message.to_string()
    }
}

fn capped_text(text: &str) -> Value {
    if text.chars().count() > QUERY_MAX_CELL_LENGTH {
        json!(format!(
            "{}… (truncated)",
            text.chars().take(QUERY_MAX_CELL_LENGTH).collect::<String>()
        ))
    } else {
        json!(text)
    }
}

/// Node's `toQueryCell` for a value already read as JSON: text and nested
/// values that would write more than 10000 characters are cut.
pub fn to_query_cell(value: Value) -> Value {
    match value {
        Value::String(text) => capped_text(&text),
        Value::Array(_) | Value::Object(_) => {
            let serialized = value.to_string();
            if serialized.chars().count() > QUERY_MAX_CELL_LENGTH {
                capped_text(&serialized)
            } else {
                value
            }
        }
        other => other,
    }
}

struct ConsolePatterns {
    blocked: Vec<(Regex, &'static str)>,
    control: Regex,
    server_functions: Regex,
    clickhouse_settings: Regex,
    clickhouse_external_functions: Regex,
    clickhouse_external_ddl: Regex,
    valkey_token: Regex,
}

static PATTERNS: LazyLock<Option<ConsolePatterns>> = LazyLock::new(|| {
    let blocked = [
        (r"(?i)\bcopy\b[\s\S]*?\bprogram\b", "COPY ... PROGRAM"),
        (
            r"(?i)\bcopy\b[\s\S]*?\b(?:to|from)\b\s*(?:(?:[eE]|[uU]&)?'|\$)",
            "COPY to/from a server file",
        ),
        (r"(?i)(?:^|;)\s*do\b", "DO"),
        (r"(?i)(?:^|;)\s*load\b", "LOAD"),
        (
            r"(?i)\bcreate\s+(?:or\s+replace\s+)?(?:(?:trusted\s+)?(?:procedural\s+)?language|function|procedure|operator|aggregate|cast|event\s+trigger|server|user\s+mapping|foreign\s+(?:data\s+wrapper|server|table))\b",
            "CREATE FUNCTION/PROCEDURE/OPERATOR/FOREIGN",
        ),
        (
            r"(?i)\bimport\s+foreign\s+schema\b",
            "IMPORT FOREIGN SCHEMA",
        ),
        (
            r"(?i)\b(?:create|alter)\s+subscription\b",
            "CREATE/ALTER SUBSCRIPTION",
        ),
        (
            r"(?i)\balter\s+(?:server|user\s+mapping|foreign\s+(?:data\s+wrapper|server|table))\b",
            "ALTER FOREIGN/SERVER/USER MAPPING",
        ),
        (
            r"(?i)\balter\s+(?:role|user|database)\b[\s\S]*?\bset\b",
            "ALTER ROLE/USER/DATABASE ... SET",
        ),
        (
            r"(?i)(?:^|;)\s*(?:commit|rollback|abort|prepare\s+transaction)\b",
            "Transaction control",
        ),
        (r"(?i)(?:^|;)\s*end\b", "END transaction"),
        (r"(?i)\bcreate\s+tablespace\b", "CREATE TABLESPACE"),
        (r"(?i)\bcreate\s+extension\b", "CREATE EXTENSION"),
        (r"(?i)\balter\s+system\b", "ALTER SYSTEM"),
        (r"(?i)\blo_export\b", "lo_export"),
        (r"(?i)\blo_import\b", "lo_import"),
        (r"(?i)\blo_get\b", "lo_get"),
        (r"(?i)\blo_put\b", "lo_put"),
        (r"(?i)\blo_from_bytea\b", "lo_from_bytea"),
        (r"(?i)\blo_unlink\b", "lo_unlink"),
        (r"(?i)\bpg_read_file\b", "pg_read_file"),
        (r"(?i)\bpg_read_binary_file\b", "pg_read_binary_file"),
        (r"(?i)\bpg_ls_\w*dir\b", "pg_ls_*dir"),
        (r"(?i)\bpg_stat_file\b", "pg_stat_file"),
        (r"(?i)\bpg_file_(?:write|unlink|rename)\b", "pg_file_*"),
        (r"(?i)\bpg_backup_(?:start|stop)\b", "pg_backup_*"),
        (
            r"(?i)\bpg_(?:logical_slot_(?:get|peek)_(?:binary_)?changes|(?:create|copy)_(?:physical|logical)_replication_slot|drop_replication_slot|replication_slot_advance)\b",
            "pg_replication_slot_*",
        ),
        (
            r"(?i)\bpg_(?:reload_conf|rotate_logfile|promote|switch_wal|create_restore_point|log_backend_memory_contexts)\b",
            "pg_server_admin",
        ),
        (r"(?i)\bdblink\w*\b", "dblink"),
        (r"(?i)\bquery_to_xml\w*\b", "query_to_xml"),
        (r"(?i)\bcursor_to_xml\w*\b", "cursor_to_xml"),
    ];
    let mut compiled = Vec::with_capacity(blocked.len());
    for (pattern, label) in blocked {
        compiled.push((Regex::new(pattern).ok()?, label));
    }
    Some(ConsolePatterns {
        blocked: compiled,
        control: Regex::new(
            r"(?i)\b(?:commit|rollback|prepare\s+transaction|set\s+(?:session|local|transaction))\b",
        )
        .ok()?,
        server_functions: Regex::new(
            r#"(?i)\b(pg_terminate_backend|pg_cancel_backend|pg_reload_conf|pg_rotate_logfile|pg_promote|pg_switch_wal|pg_create_restore_point|pg_backup_start|pg_backup_stop|pg_drop_replication_slot|pg_create_physical_replication_slot|pg_create_logical_replication_slot|pg_copy_physical_replication_slot|pg_copy_logical_replication_slot|pg_logical_slot_get_changes|pg_logical_slot_get_binary_changes|pg_replication_slot_advance|pg_advisory_lock|pg_advisory_lock_shared|pg_try_advisory_lock|pg_try_advisory_lock_shared|pg_advisory_unlock\w*|pg_log_backend_memory_contexts|set_config|pg_stat_reset\w*|pg_notify)"?\s*\("#,
        )
        .ok()?,
        clickhouse_settings: Regex::new(r"(?i)\bsettings\b").ok()?,
        clickhouse_external_functions: Regex::new(
            r#"(?i)\b(url|urlcluster|s3|s3cluster|s3queue|gcs|gcscluster|hdfs|hdfscluster|azureblobstorage|azureblobstoragecluster|azurequeue|cosn|oss|remote|remotesecure|cluster|clusterallreplicas|postgresql|mysql|mongodb|redis|file|filecluster|sqlite|jdbc|odbc|input|executable|executablepool|iceberg\w*|deltalake\w*|hudi\w*|hive(?:cluster)?|paimon\w*|arrowflight|ytsaurus|meilisearch)["`]?\s*\("#,
        )
        .ok()?,
        clickhouse_external_ddl: Regex::new(
            r#"(?i)\bcreate\s+(?:or\s+replace\s+)?dictionary\b|\bengine\s*=\s*["`]?(?:url|s3|s3queue|gcs|hdfs|azureblobstorage|azurequeue|cosn|oss|file|mysql|postgresql|mongodb|redis|sqlite|jdbc|odbc|executable|executablepool|distributed|externaldistributed|kafka|rabbitmq|nats|materializedpostgresql|materializedmysql|datalakecatalog|iceberg\w*|deltalake\w*|hudi\w*|hive\w*|paimon\w*|arrowflight|ytsaurus|meilisearch)\b"#,
        )
        .ok()?,
        valkey_token: Regex::new(r#""((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'|(\S+)"#).ok()?,
    })
});

fn patterns() -> Result<&'static ConsolePatterns, String> {
    let unavailable = "The query console's statement checks could not be built.";
    PATTERNS.as_ref().ok_or(unavailable.to_string())
}

fn is_pg_dollar_tag_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || !ch.is_ascii()
}

fn is_pg_dollar_tag_cont(ch: char) -> bool {
    is_pg_dollar_tag_start(ch) || ch.is_ascii_digit()
}

fn parse_pg_dollar_tag(chars: &[char], start: usize) -> Option<(usize, bool)> {
    let mut i = start + 1;
    let mut has_non_ascii = false;
    if let Some(&first) = chars.get(i) {
        if first == '$' {
            return Some((i + 1, false));
        }
        if !is_pg_dollar_tag_start(first) {
            return None;
        }
        has_non_ascii |= !first.is_ascii();
        i += 1;
        while let Some(&ch) = chars.get(i) {
            if ch == '$' {
                return Some((i + 1, has_non_ascii));
            }
            if !is_pg_dollar_tag_cont(ch) {
                return None;
            }
            has_non_ascii |= !ch.is_ascii();
            i += 1;
        }
    }
    None
}

/// Rejects PostgreSQL syntax that can desynchronize or obfuscate static console guards:
/// Unicode-escaped identifiers (`U&"..."`) and non-ASCII dollar-quote tags (`$é$...$é$`).
fn reject_unsafe_pg_console_syntax(sql: &str) -> Result<(), String> {
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '-' && chars.get(i + 1) == Some(&'-') {
            i += 2;
            while i < chars.len() && !matches!(chars[i], '\n' | '\r') {
                i += 1;
            }
            continue;
        }
        if ch == '/' && chars.get(i + 1) == Some(&'*') {
            let mut depth = 1usize;
            i += 2;
            while i < chars.len() && depth > 0 {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if ch == '\'' {
            let escaped = i > 0
                && matches!(chars[i - 1], 'e' | 'E')
                && (i < 2 || !(chars[i - 2].is_ascii_alphanumeric() || chars[i - 2] == '_'));
            i += 1;
            while i < chars.len() {
                if escaped && chars[i] == '\\' {
                    i = (i + 2).min(chars.len());
                } else if chars[i] == '\'' && chars.get(i + 1) == Some(&'\'') {
                    i += 2;
                } else if chars[i] == '\'' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if ch == '"' {
            let is_unicode_ident = i >= 2
                && chars[i - 1] == '&'
                && matches!(chars[i - 2], 'u' | 'U')
                && (i < 3
                    || !(chars[i - 3].is_ascii_alphanumeric()
                        || chars[i - 3] == '_'
                        || chars[i - 3] == '$'));
            if is_unicode_ident {
                return Err(
                    "Unicode-escaped identifiers (U&\"...\") are not allowed in the query console."
                        .to_string(),
                );
            }
            i += 1;
            while i < chars.len() {
                if chars[i] == '"' && chars.get(i + 1) == Some(&'"') {
                    i += 2;
                } else if chars[i] == '"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if ch == '$' {
            if let Some((after_open, has_non_ascii)) = parse_pg_dollar_tag(&chars, i) {
                if has_non_ascii {
                    return Err(
                        "Non-ASCII dollar-quote tags are not allowed in the query console."
                            .to_string(),
                    );
                }
                let tag = &chars[i..after_open];
                i = after_open;
                let mut found = false;
                while i + tag.len() <= chars.len() {
                    if &chars[i..i + tag.len()] == tag {
                        i += tag.len();
                        found = true;
                        break;
                    }
                    i += 1;
                }
                if !found {
                    break;
                }
                continue;
            }
        }
        i += 1;
    }
    Ok(())
}

/// Node's `assertPostgresStatementAllowed`: refuses what acts on the database host,
/// running against comment-stripped SQL so inline `/*...*/` comments cannot split
/// blocked tokens from their parentheses or file-target literals.
pub fn assert_postgres_statement_allowed(sql: &str) -> Result<(), String> {
    reject_unsafe_pg_console_syntax(sql)?;
    let comment_stripped = strip_postgres_comments_keeping_literals(sql)?;
    for (pattern, label) in &patterns()?.blocked {
        if pattern.is_match(&comment_stripped) {
            return Err(format!(
                "{label} is blocked in the query console because it can act on the database host. Use psql directly if you genuinely need it."
            ));
        }
    }
    Ok(())
}

/// What read-only mode refuses in a PostgreSQL statement: more than one
/// statement, transaction or session control, non-read-only leading keywords
/// (such as `DO` blocks or writes), and the functions that act on
/// the server outside the transaction (ending sessions, taking session locks,
/// reloading its configuration, changing session settings, replication slots).
pub fn assert_postgres_read_only(sql: &str) -> Result<(), String> {
    reject_unsafe_pg_console_syntax(sql)?;
    let stripped = strip_literals_and_comments(sql)?;
    let stripped = stripped.trim();
    let stripped = stripped.strip_suffix(';').unwrap_or(stripped).trim_end();
    if stripped.contains(';') {
        return Err("Read-only mode allows only a single SQL statement. Disable read-only mode to run multi-statement batches.".to_string());
    }
    let patterns = patterns()?;
    if patterns.control.is_match(stripped) {
        return Err(
            "Transaction or session control statements are not allowed in read-only mode."
                .to_string(),
        );
    }
    let keyword = first_sql_keyword(sql);
    if !matches!(
        keyword.as_str(),
        "SELECT" | "WITH" | "TABLE" | "VALUES" | "SHOW" | "EXPLAIN"
    ) {
        return Err(
            "Read-only mode allows only SELECT, WITH, TABLE, VALUES, SHOW, and EXPLAIN statements. Turn off read-only mode to run other statements."
                .to_string(),
        );
    }
    let without_strings = strip_postgres_comments_and_string_literals(sql)?;
    if let Some(found) = patterns.server_functions.find(&without_strings) {
        let name: String = without_strings[found.range()]
            .trim_end_matches(|c: char| c == '(' || c == '"' || c.is_whitespace())
            .to_lowercase();
        return Err(format!(
            "{name} acts on the database server outside the transaction, so it is not allowed in read-only mode. Turn off read-only mode to run it."
        ));
    }
    Ok(())
}

fn pg_error_message(err: &sqlx::Error) -> String {
    match err {
        sqlx::Error::Database(db) => db.message().to_string(),
        other => other.to_string(),
    }
}

fn pg_timestamp(text: &str, with_zone: bool) -> Option<String> {
    if with_zone {
        chrono::DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%#z")
            .ok()
            .map(|at| iso(at.with_timezone(&chrono::Utc)))
    } else {
        parse_time(text).map(iso)
    }
}

/// A PostgreSQL value, as its text form reads it, as Node's `pg` answers it:
/// booleans and 2- and 4-byte numbers and floats as JSON, 8-byte integers and
/// numerics as text, times as ISO text, JSON parsed, `bytea` as `0x` hex, and
/// anything else as its text.
pub fn pg_cell(type_name: &str, text: &str) -> Value {
    let cell = match type_name {
        "BOOL" => json!(text == "t"),
        "INT2" | "INT4" | "OID" | "FLOAT4" | "FLOAT8" => {
            text.parse::<f64>().map_or_else(|_| json!(text), js_number)
        }
        "TIMESTAMPTZ" | "TIMESTAMP" => pg_timestamp(text, type_name == "TIMESTAMPTZ")
            .map_or_else(|| json!(text), Value::String),
        "DATE" => NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .ok()
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .map_or_else(|| json!(text), |at| json!(iso(at.and_utc()))),
        "JSON" | "JSONB" => serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!(text)),
        "BYTEA" => {
            let hex = text.strip_prefix("\\x").unwrap_or(text);
            return if hex.len() > QUERY_MAX_CELL_LENGTH {
                json!(format!("0x{}… (truncated)", &hex[..QUERY_MAX_CELL_LENGTH]))
            } else {
                json!(format!("0x{hex}"))
            };
        }
        _ => json!(text),
    };
    to_query_cell(cell)
}

fn pg_row_cells(
    row: &PgRow,
    columns: &mut Vec<String>,
    types: &mut Vec<Value>,
) -> Map<String, Value> {
    let mut cells = Map::new();
    for (index, column) in row.columns().iter().enumerate() {
        let name = column.name().to_string();
        let type_name = column.type_info().name().to_string();
        if !columns.contains(&name) {
            columns.push(name.clone());
            types.push(json!({ "name": name, "type": type_name.to_lowercase() }));
        }
        let cell = match row.try_get_raw(index) {
            Ok(raw) if !raw.is_null() => raw
                .as_str()
                .map_or(Value::Null, |text| pg_cell(&type_name, text)),
            _ => Value::Null,
        };
        cells.insert(name, cell);
    }
    cells
}

fn pg_table(records: &[PgRow], row_limit: usize) -> (Vec<String>, Vec<Value>, Vec<Value>) {
    let mut columns = Vec::new();
    let mut types = Vec::new();
    let rows: Vec<Value> = records
        .iter()
        .take(row_limit)
        .map(|row| Value::Object(pg_row_cells(row, &mut columns, &mut types)))
        .collect();
    (columns, types, rows)
}

/// Node's `runPostgresQuery`: the statement in a transaction - read-only and
/// rolled back in read-only mode, a `SELECT` read through a cursor so no more
/// than `row_limit` rows are fetched - under a 30 second statement timeout.
pub async fn run_postgres_query(
    pool: &PgPool,
    sql: &str,
    read_only: bool,
    row_limit: usize,
) -> Result<Value, String> {
    assert_postgres_statement_allowed(sql)?;
    if read_only {
        assert_postgres_read_only(sql)?;
    }
    let keyword = first_sql_keyword(sql);
    let is_read = matches!(
        keyword.as_str(),
        "SELECT" | "WITH" | "TABLE" | "VALUES" | "SHOW" | "EXPLAIN"
    );
    let use_cursor =
        read_only && matches!(keyword.as_str(), "SELECT" | "WITH" | "TABLE" | "VALUES");
    let started = Instant::now();
    let fail = |err: sqlx::Error| pg_error_message(&err);
    let mut tx = pool.begin().await.map_err(fail)?;
    if read_only {
        sqlx::raw_sql("SET TRANSACTION READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
    }
    sqlx::raw_sql(AssertSqlSafe(format!(
        "SET LOCAL statement_timeout = {QUERY_PG_TIMEOUT_MS}"
    )))
    .execute(&mut *tx)
    .await
    .map_err(fail)?;
    let counts_rows = matches!(
        keyword.as_str(),
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "COPY" | "FETCH" | "MOVE"
    );
    let mut affected: Option<u64> = None;
    let records: Vec<PgRow> = if use_cursor {
        let inner = sql.trim();
        let inner = inner.strip_suffix(';').unwrap_or(inner).trim_end();
        // Use Extended Query Protocol (`sqlx::query`, unnamed non-persistent statement) so
        // PostgreSQL rejects multi-statement payloads at the wire-protocol level as defense in
        // depth alongside `assert_postgres_read_only`.
        sqlx::query(AssertSqlSafe(format!(
            "DECLARE {CURSOR} NO SCROLL CURSOR FOR {inner}"
        )))
        .persistent(false)
        .execute(&mut *tx)
        .await
        .map_err(fail)?;
        let fetched = sqlx::raw_sql(AssertSqlSafe(format!(
            "FETCH FORWARD {} FROM {CURSOR}",
            row_limit + 1
        )))
        .fetch_all(&mut *tx)
        .await
        .map_err(fail)?;
        sqlx::raw_sql(AssertSqlSafe(format!("CLOSE {CURSOR}")))
            .execute(&mut *tx)
            .await
            .map_err(fail)?;
        fetched
    } else if read_only {
        // Non-cursorable read-only statements (SHOW, EXPLAIN, or rejected writes) also execute
        // via Extended Query Protocol so stacked queries cannot break out of READ ONLY.
        sqlx::query(AssertSqlSafe(sql))
            .persistent(false)
            .fetch_all(&mut *tx)
            .await
            .map_err(fail)?
    } else {
        let mut stream = sqlx::raw_sql(AssertSqlSafe(sql.to_string())).fetch_many(&mut *tx);
        let mut rows = Vec::new();
        while let Some(step) = stream.try_next().await.map_err(fail)? {
            match step {
                Either::Left(done) if counts_rows => {
                    affected = Some(affected.unwrap_or(0) + done.rows_affected());
                }
                Either::Left(_) => {}
                Either::Right(row) => rows.push(row),
            }
        }
        rows
    };
    if read_only {
        tx.rollback().await.map_err(fail)?;
    } else {
        tx.commit().await.map_err(fail)?;
    }
    let (columns, column_types, rows) = pg_table(&records, row_limit);
    let message = (!is_read && rows.is_empty()).then(|| {
        affected.map_or("Statement(s) executed successfully.".to_string(), |count| {
            format!("Statement executed. {count} row(s) affected.")
        })
    });
    Ok(json!({
        "engine": "postgres",
        "columns": columns,
        "columnTypes": column_types,
        "rowsReturned": rows.len(),
        "totalRows": if use_cursor { rows.len() } else { records.len() },
        "affectedRows": if is_read { None } else { affected },
        "truncated": records.len() > row_limit,
        "readOnly": read_only,
        "executionTimeMs": started.elapsed().as_millis() as u64,
        "message": message,
        "rows": rows,
    }))
}

/// Node's `clickhouseStatementIsRead`, using ClickHouse's own comment/string lexer so
/// `--`, `#`, and bare-CR differences cannot desynchronize keyword detection from ClickHouse.
pub fn clickhouse_statement_is_read(sql: &str) -> bool {
    let Ok(stripped) = strip_clickhouse_sql(sql, true) else {
        return false;
    };
    let keyword: String = stripped
        .trim_start()
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect::<String>()
        .to_ascii_uppercase();
    matches!(
        keyword.as_str(),
        "SELECT" | "WITH" | "SHOW" | "DESC" | "DESCRIBE" | "EXPLAIN" | "EXISTS"
    )
}

/// Parses a ClickHouse HereDoc opening delimiter (`$$` or `$tag$` where ClickHouse's
/// `Lexer.cpp` permits `isWordCharASCII` (`[A-Za-z0-9_]`), including leading digits).
/// Returns `(end_index_exclusive, has_non_ascii)` so non-ASCII tags can be rejected fail-closed.
fn parse_clickhouse_heredoc_tag(chars: &[char], start: usize) -> Option<(usize, bool)> {
    let mut i = start + 1;
    let mut has_non_ascii = false;
    let &first = chars.get(i)?;
    if first == '$' {
        return Some((i + 1, false));
    }
    if !(first.is_ascii_alphanumeric() || first == '_' || !first.is_ascii()) {
        return None;
    }
    has_non_ascii |= !first.is_ascii();
    i += 1;
    while let Some(&ch) = chars.get(i) {
        if ch == '$' {
            return Some((i + 1, has_non_ascii));
        }
        if !(ch.is_ascii_alphanumeric() || ch == '_' || !ch.is_ascii()) {
            return None;
        }
        has_non_ascii |= !ch.is_ascii();
        i += 1;
    }
    None
}

/// ClickHouse-specific SQL scanner: strips `--`, `//`, `#`, and `/* ... */` comments
/// plus single-quoted strings (respecting ClickHouse C-style `\'`/`\\` escapes)
/// and `$tag$...$tag$` heredoc strings. When `blank_quoted_identifiers` is true,
/// `"..."` and `` `...` `` quoted identifiers are blanked; otherwise they are kept
/// intact so forbidden quoted table functions cannot evade inspection.
///
/// ClickHouse terminates `--`, `//`, and `#` line comments strictly on `\n` (not bare `\r`),
/// so bare `\r` (not immediately followed by `\n`) is rejected outright to prevent
/// comment-termination desynchronization.
fn strip_clickhouse_sql(sql: &str, blank_quoted_identifiers: bool) -> Result<String, String> {
    let chars: Vec<char> = sql.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        if ch == '\r' && chars.get(idx + 1) != Some(&'\n') {
            return Err("Bare carriage return is not allowed in ClickHouse SQL.".to_string());
        }
    }
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();
        if (ch == '-' && next == Some('-')) || (ch == '/' && next == Some('/')) || ch == '#' {
            out.push(' ');
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '/' && next == Some('*') {
            out.push(' ');
            i += 2;
            let mut depth = 1usize;
            while i < chars.len() && depth > 0 {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth != 0 {
                return Err("Unterminated block comment in ClickHouse SQL statement.".to_string());
            }
            continue;
        }
        if ch == '\'' {
            out.push(' ');
            i += 1;
            let mut closed = false;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                } else if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                    } else {
                        i += 1;
                        closed = true;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            if !closed {
                return Err("Unterminated string literal in ClickHouse SQL statement.".to_string());
            }
            continue;
        }
        if matches!(ch, '"' | '`') {
            let quote = ch;
            if blank_quoted_identifiers {
                out.push(' ');
            } else {
                out.push(quote);
            }
            i += 1;
            let mut closed = false;
            while i < chars.len() {
                if chars[i] == '\\' {
                    return Err(
                        "Backslash escapes inside quoted identifiers are not allowed in ClickHouse SQL statements."
                            .to_string(),
                    );
                } else if chars[i] == quote {
                    if chars.get(i + 1) == Some(&quote) {
                        if !blank_quoted_identifiers {
                            out.push(quote);
                        }
                        i += 2;
                    } else {
                        if !blank_quoted_identifiers {
                            out.push(quote);
                        }
                        i += 1;
                        closed = true;
                        break;
                    }
                } else {
                    if !blank_quoted_identifiers {
                        out.push(chars[i]);
                    }
                    i += 1;
                }
            }
            if !closed {
                return Err(
                    "Unterminated quoted identifier in ClickHouse SQL statement.".to_string(),
                );
            }
            continue;
        }
        if ch == '$' {
            if let Some((after_open, has_non_ascii)) = parse_clickhouse_heredoc_tag(&chars, i) {
                if let Some(prev) = i.checked_sub(1).map(|p| chars[p]) {
                    if prev.is_ascii_alphanumeric() || matches!(prev, '_' | '$') || !prev.is_ascii()
                    {
                        return Err(
                            "Put whitespace before a ClickHouse heredoc delimiter and quote identifiers containing '$'."
                                .to_string(),
                        );
                    }
                }
                if has_non_ascii {
                    return Err(
                        "Non-ASCII dollar-quote tags are not allowed in ClickHouse SQL statements."
                            .to_string(),
                    );
                }
                let tag = &chars[i..after_open];
                let mut j = after_open;
                let mut found = false;
                while j + tag.len() <= chars.len() {
                    if &chars[j..j + tag.len()] == tag {
                        j += tag.len();
                        found = true;
                        break;
                    }
                    j += 1;
                }
                if !found {
                    return Err(
                        "Unterminated dollar-quoted string in ClickHouse SQL statement."
                            .to_string(),
                    );
                }
                out.push(' ');
                i = j;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    Ok(out)
}

/// Rejects ClickHouse external/filesystem table functions (`url`, `s3`, `remote`, `file`, etc.)
/// that could perform SSRF or host file reads from the ClickHouse server.
pub fn assert_clickhouse_statement_allowed(sql: &str) -> Result<(), String> {
    let without_strings = strip_clickhouse_sql(sql, false)?;
    let pats = patterns()?;
    if let Some(found) = pats.clickhouse_external_functions.find(&without_strings) {
        let name: String = without_strings[found.range()]
            .trim_end_matches(['(', '"', '`', ' ', '\t', '\n', '\r'])
            .to_lowercase();
        return Err(format!(
            "{name}() is blocked in the query console because it can access external URLs, remote hosts, or server files from ClickHouse."
        ));
    }
    if pats.clickhouse_external_ddl.is_match(&without_strings) {
        return Err(
            "External ClickHouse dictionaries and table engines are blocked in the query console because they can access external URLs, remote hosts, or server files."
                .to_string(),
        );
    }
    Ok(())
}

/// Rejects write/DDL statements and inline `SETTINGS` overrides in ClickHouse read-only mode
/// (under `readonly = 2`, inline `SETTINGS` could otherwise raise `max_execution_time` or
/// `max_result_rows`).
pub fn assert_clickhouse_read_only(sql: &str) -> Result<(), String> {
    if !clickhouse_statement_is_read(sql) {
        return Err(
            "This looks like a write or DDL statement. Turn off read-only mode to run it."
                .to_string(),
        );
    }
    let stripped = strip_clickhouse_sql(sql, true)?;
    if patterns()?.clickhouse_settings.is_match(&stripped) {
        return Err(
            "Inline SETTINGS clauses are not allowed in read-only mode. Turn off read-only mode to override query settings."
                .to_string(),
        );
    }
    Ok(())
}

fn clickhouse_error_message(err: &ou_db_ch::ClickHouseError) -> String {
    match err {
        ou_db_ch::ClickHouseError::Http(text) | ou_db_ch::ClickHouseError::Timeout(text) => text
            .split_once(": ")
            .filter(|(head, _)| head.starts_with("HTTP "))
            .map_or_else(|| text.clone(), |(_, message)| message.trim().to_string()),
        other => other.to_string(),
    }
}

/// Node's `runClickhouseQuery`: a read as `FORMAT JSON` under at most
/// `row_limit + 1` result rows (and `readonly = 2` in read-only mode), its
/// 64-bit integers quoted whatever the server's default so the page shows them
/// exactly, as the PostgreSQL console shows `int8`; or, out of read-only mode,
/// any other statement as a command.
pub async fn run_clickhouse_query(
    client: &ClickHouseClient,
    sql: &str,
    read_only: bool,
    row_limit: usize,
) -> Result<Value, String> {
    run_clickhouse_query_with_limits(
        client,
        sql,
        read_only,
        row_limit,
        QUERY_CH_HARD_TIMEOUT,
        QUERY_CH_MAX_RESPONSE_BYTES,
    )
    .await
}

async fn clickhouse_query_timed(
    client: &ClickHouseClient,
    sql: &str,
    settings: &[(&str, &str)],
    hard_timeout: Duration,
) -> Result<String, String> {
    tokio::time::timeout(hard_timeout, client.query_with_settings(sql, settings))
        .await
        .map_err(|_| "ClickHouse query timed out.".to_string())?
        .map_err(|err| clickhouse_error_message(&err))
}

fn check_clickhouse_response_size(body: &str, max_response_bytes: usize) -> Result<(), String> {
    if body.len() > max_response_bytes {
        return Err("ClickHouse query response exceeded the maximum allowed size.".to_string());
    }
    Ok(())
}

async fn run_clickhouse_query_with_limits(
    client: &ClickHouseClient,
    sql: &str,
    read_only: bool,
    row_limit: usize,
    hard_timeout: Duration,
    max_response_bytes: usize,
) -> Result<Value, String> {
    let started = Instant::now();
    assert_clickhouse_statement_allowed(sql)?;
    if read_only {
        assert_clickhouse_read_only(sql)?;
    }
    let is_read = clickhouse_statement_is_read(sql);
    let timeout = QUERY_CH_TIMEOUT_SECONDS.to_string();
    if !is_read {
        clickhouse_query_timed(
            client,
            sql,
            &[("max_execution_time", timeout.as_str())],
            hard_timeout,
        )
        .await?;
        return Ok(json!({
            "engine": "clickhouse",
            "columns": [],
            "columnTypes": [],
            "rows": [],
            "rowsReturned": 0,
            "totalRows": 0,
            "truncated": false,
            "readOnly": read_only,
            "executionTimeMs": started.elapsed().as_millis() as u64,
            "message": "Statement executed successfully.",
        }));
    }
    // As Node's ClickHouse client (`formatQuery`) sends a read: without its
    // trailing semicolons, and `FORMAT` on a line of its own, so a statement
    // that ends in a `--` comment does not comment out the format it is read in.
    let statement = sql.trim().trim_end_matches(';');
    let max_rows = (row_limit + 1).to_string();
    let mut settings = vec![
        ("max_execution_time", timeout.as_str()),
        ("max_result_rows", max_rows.as_str()),
        ("result_overflow_mode", "break"),
        ("output_format_json_quote_64bit_integers", "1"),
    ];
    if read_only {
        settings.push(("readonly", "2"));
    }
    let body = clickhouse_query_timed(
        client,
        &format!("{statement} \nFORMAT JSON"),
        &settings,
        hard_timeout,
    )
    .await?;
    check_clickhouse_response_size(&body, max_response_bytes)?;
    let answer: Value = serde_json::from_str(&body).map_err(|err| err.to_string())?;
    let meta: Vec<(String, String)> = answer["meta"]
        .as_array()
        .map(|meta| {
            meta.iter()
                .map(|column| {
                    (
                        column["name"].as_str().unwrap_or_default().to_string(),
                        column["type"].as_str().unwrap_or_default().to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let all_rows: Vec<Value> = answer["data"].as_array().cloned().unwrap_or_default();
    let columns: Vec<String> = meta.iter().map(|(name, _)| name.clone()).collect();
    let rows: Vec<Value> = all_rows
        .iter()
        .take(row_limit)
        .map(|row| {
            Value::Object(
                columns
                    .iter()
                    .map(|column| (column.clone(), to_query_cell(row[column].clone())))
                    .collect(),
            )
        })
        .collect();
    Ok(json!({
        "engine": "clickhouse",
        "columns": columns,
        "columnTypes": meta.iter().map(|(name, kind)| json!({ "name": name, "type": kind })).collect::<Vec<_>>(),
        "rowsReturned": rows.len(),
        "totalRows": all_rows.len(),
        "truncated": all_rows.len() > row_limit,
        "readOnly": read_only,
        "executionTimeMs": started.elapsed().as_millis() as u64,
        "message": null,
        "rows": rows,
    }))
}

const REDIS_ALWAYS_BLOCKED: &[&str] = &[
    "SHUTDOWN",
    "DEBUG",
    "MONITOR",
    "SYNC",
    "PSYNC",
    "SUBSCRIBE",
    "PSUBSCRIBE",
    "SSUBSCRIBE",
    "FLUSHALL",
    "FLUSHDB",
    "SWAPDB",
    "REPLICAOF",
    "SLAVEOF",
    "FAILOVER",
    "SAVE",
    "BGSAVE",
    "BGREWRITEAOF",
    "CLUSTER",
    "MIGRATE",
    "RESET",
    "CONFIG",
    "ACL",
    "SELECT",
    "CLIENT",
    "EVAL",
    "EVALSHA",
    "EVAL_RO",
    "EVALSHA_RO",
    "FCALL",
    "FCALL_RO",
    "SCRIPT",
    "FUNCTION",
    "BLPOP",
    "BRPOP",
    "BLMOVE",
    "BRPOPLPUSH",
    "BLMPOP",
    "BZPOPMIN",
    "BZPOPMAX",
    "BZMPOP",
    "WAIT",
    "WAITAOF",
    "MODULE",
    "HELLO",
    "AUTH",
];

const REDIS_READONLY_ALLOWED: &[&str] = &[
    "GET",
    "MGET",
    "STRLEN",
    "GETRANGE",
    "SUBSTR",
    "EXISTS",
    "TYPE",
    "TTL",
    "PTTL",
    "EXPIRETIME",
    "PEXPIRETIME",
    "OBJECT",
    "DUMP",
    "RANDOMKEY",
    "KEYS",
    "SCAN",
    "DBSIZE",
    "HGET",
    "HMGET",
    "HGETALL",
    "HKEYS",
    "HVALS",
    "HLEN",
    "HEXISTS",
    "HSTRLEN",
    "HSCAN",
    "HRANDFIELD",
    "LRANGE",
    "LINDEX",
    "LLEN",
    "LPOS",
    "SMEMBERS",
    "SISMEMBER",
    "SMISMEMBER",
    "SCARD",
    "SSCAN",
    "SRANDMEMBER",
    "SINTER",
    "SUNION",
    "SDIFF",
    "ZRANGE",
    "ZRANGEBYSCORE",
    "ZRANGEBYLEX",
    "ZREVRANGE",
    "ZREVRANGEBYSCORE",
    "ZREVRANGEBYLEX",
    "ZSCORE",
    "ZMSCORE",
    "ZCARD",
    "ZCOUNT",
    "ZRANK",
    "ZREVRANK",
    "ZSCAN",
    "ZRANDMEMBER",
    "ZLEXCOUNT",
    "XRANGE",
    "XREVRANGE",
    "XLEN",
    "XINFO",
    "XPENDING",
    "GETBIT",
    "BITCOUNT",
    "BITPOS",
    "GEOPOS",
    "GEODIST",
    "GEOSEARCH",
    "GEOHASH",
    "PFCOUNT",
    "MEMORY",
    "INFO",
    "PING",
    "ECHO",
    "TIME",
    "LASTSAVE",
    "COMMAND",
    "LOLWUT",
];

const REDIS_MEMORY_READONLY_SUBCOMMANDS: &[&str] = &["USAGE", "STATS", "DOCTOR", "MALLOC-STATS"];

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(current) = chars.next() {
        if current == '\\' {
            if let Some(escaped) = chars.next() {
                out.push(escaped);
                continue;
            }
        }
        out.push(current);
    }
    out
}

/// Node's `parseRedisCommandLine`: a command line's words, quoted ones whole.
pub fn parse_valkey_command_line(line: &str) -> Result<Vec<String>, String> {
    Ok(patterns()?
        .valkey_token
        .captures_iter(line)
        .filter_map(|found| {
            if let Some(quoted) = found.get_group(1).or_else(|| found.get_group(2)) {
                Some(unescape(&line[quoted.range()]))
            } else {
                found
                    .get_group(3)
                    .map(|bare| line[bare.range()].to_string())
            }
        })
        .collect())
}

/// Whether `command` is a single plain Valkey command token (no whitespace or control chars that
/// `fred::CustomCommand` would split on spaces and smuggle past `REDIS_ALWAYS_BLOCKED`).
fn is_valid_valkey_command_name(command: &str) -> bool {
    let mut bytes = command.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_uppercase())
        && bytes.all(|b| {
            b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

/// Why a Valkey command line is refused, `None` when it may run.
pub fn valkey_command_refusal(command: &str, args: &[String], read_only: bool) -> Option<String> {
    if !is_valid_valkey_command_name(command) {
        return Some(
            "Valkey command names must be a single unquoted ASCII command without spaces."
                .to_string(),
        );
    }
    if REDIS_ALWAYS_BLOCKED.contains(&command) {
        return Some(format!(
            "The {command} command is not allowed from the query console. Use redis-cli for this operation."
        ));
    }
    if read_only && !REDIS_READONLY_ALLOWED.contains(&command) {
        return Some(format!(
            "{command} is not a permitted read-only command. Turn off read-only mode to run write commands."
        ));
    }
    let subcommand = args
        .first()
        .map(|arg| arg.to_uppercase())
        .unwrap_or_default();
    if read_only
        && command == "MEMORY"
        && !REDIS_MEMORY_READONLY_SUBCOMMANDS.contains(&subcommand.as_str())
    {
        return Some(format!(
            "MEMORY {subcommand} is not a permitted read-only subcommand. Turn off read-only mode to run it."
        ));
    }
    None
}

/// A Valkey reply as `ioredis` answers one: text, numbers, arrays and maps.
pub fn valkey_reply_json(reply: &Reply) -> Value {
    match reply {
        Reply::Null => Value::Null,
        Reply::Boolean(flag) => json!(flag),
        Reply::Integer(number) => json!(number),
        Reply::Double(number) => js_number(*number),
        Reply::String(text) => json!(&**text),
        Reply::Bytes(bytes) => json!(String::from_utf8_lossy(bytes)),
        Reply::Queued => json!("QUEUED"),
        Reply::Array(items) => Value::Array(items.iter().map(valkey_reply_json).collect()),
        Reply::Map(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.as_str_lossy().to_string(), valkey_reply_json(value)))
                .collect(),
        ),
    }
}

struct ConsoleValkeyClient {
    client: fred::clients::Client,
    connection: ConnectHandle,
}

impl ConsoleValkeyClient {
    async fn quit_cleanly(mut self, within: Duration) {
        let _ = tokio::time::timeout(within, async {
            let _ = self.client.quit().await;
            let _ = (&mut self.connection).await;
        })
        .await;
    }
}

impl Drop for ConsoleValkeyClient {
    fn drop(&mut self) {
        self.connection.abort();
    }
}

/// The console's own connection to the instance's Valkey, made in at most
/// `within`: in Node the console's first command waited for it, under the same
/// timeout as the command.
async fn valkey_console_client(
    valkey: &ValkeyCacheBackend,
    within: Duration,
) -> Result<ConsoleValkeyClient, String> {
    let client = valkey.client().clone_new();
    let connection = client.connect();
    let console = ConsoleValkeyClient { client, connection };
    let late = "Valkey did not accept a connection for the query console in time.";
    let connected = tokio::time::timeout(within, console.client.wait_for_connect()).await;
    let initialized = connected.map_err(|_| late.to_string())?;
    initialized.map_err(|err| err.to_string())?;
    Ok(console)
}

/// Node's `runRedisCommands`: each command line in turn, on a connection of
/// the console's own so nothing it does reaches the server's, each in at most
/// 15 seconds.
pub async fn run_valkey_commands(
    valkey: Option<&ValkeyCacheBackend>,
    input: &str,
    read_only: bool,
) -> Result<Value, String> {
    run_valkey_commands_within(valkey, input, read_only, QUERY_REDIS_TIMEOUT).await
}

/// [`run_valkey_commands`] with each command, and each connection the console
/// makes, given at most `command_timeout`; a command that takes longer is
/// answered as timed out and the console's connection replaced, so its late
/// reply reaches no later command.
pub async fn run_valkey_commands_within(
    valkey: Option<&ValkeyCacheBackend>,
    input: &str,
    read_only: bool,
    command_timeout: Duration,
) -> Result<Value, String> {
    let Some(valkey) = valkey else {
        return Err("This OneUptime runs without Valkey.".to_string());
    };
    if !valkey.client().is_connected() {
        return Err("Valkey is not connected on this instance.".to_string());
    }
    let lines: Vec<&str> = input
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    if lines.is_empty() {
        return Err("No Valkey command provided.".to_string());
    }
    if lines.len() > QUERY_REDIS_MAX_COMMANDS {
        return Err(format!(
            "Too many commands — a maximum of {QUERY_REDIS_MAX_COMMANDS} commands can be run at once."
        ));
    }
    let mut parsed = Vec::with_capacity(lines.len());
    for line in lines {
        parsed.push((line, parse_valkey_command_line(line)?));
    }
    let started = Instant::now();
    let mut console: Option<ConsoleValkeyClient> = None;
    let mut results = Vec::new();
    for (line, tokens) in parsed {
        let command = tokens
            .first()
            .map(|first| first.to_uppercase())
            .unwrap_or_default();
        let args = tokens.get(1..).unwrap_or_default();
        if let Some(error) = valkey_command_refusal(&command, args, read_only) {
            results.push(json!({ "command": line, "ok": false, "error": error }));
            continue;
        }
        let active = match console.as_ref() {
            Some(active) => active,
            None => console.insert(valkey_console_client(valkey, command_timeout).await?),
        };
        let call = active.client.custom::<fred::types::Value, String>(
            CustomCommand::new(command.as_str(), ClusterHash::FirstKey, false),
            args.to_vec(),
        );
        match tokio::time::timeout(command_timeout, call).await {
            Ok(Ok(reply)) => results.push(json!({
                "command": line,
                "ok": true,
                "reply": to_query_cell(valkey_reply_json(&reply)),
            })),
            Ok(Err(err)) => results.push(json!({
                "command": line,
                "ok": false,
                "error": query_error_message(err.details()),
            })),
            Err(_) => {
                results.push(json!({
                    "command": line,
                    "ok": false,
                    "error": format!("Valkey command timed out after {}ms", command_timeout.as_millis()),
                }));
                // Drop and abort the wedged connection handle immediately rather than
                // blocking on `QUIT` over a stalled socket.
                console = None;
            }
        }
    }
    if let Some(active) = console {
        active.quit_cleanly(command_timeout).await;
    }
    Ok(json!({
        "engine": "redis",
        "commandsRun": results.len(),
        "readOnly": read_only,
        "executionTimeMs": started.elapsed().as_millis() as u64,
        "results": results,
    }))
}

/// The datastores one console request may reach.
#[derive(Debug)]
pub struct ConsoleTargets<'a> {
    /// The instance's PostgreSQL.
    pub pool: &'a PgPool,
    /// The instance's ClickHouse.
    pub clickhouse: &'a ClickHouseClient,
    /// The instance's Valkey, when it has one.
    pub valkey: Option<&'a ValkeyCacheBackend>,
}

/// Node's `handleQueryRequest` past its checks: the statement run, answered
/// `{ success: true, ... }`, or `{ success: false, engine, readOnly, error,
/// executionTimeMs }` when it was refused or failed.
pub async fn run_console_query(
    targets: &ConsoleTargets<'_>,
    engine: &str,
    query: &str,
    read_only: bool,
    row_limit: usize,
) -> Value {
    let started = Instant::now();
    let answer = match engine {
        "postgres" => run_postgres_query(targets.pool, query, read_only, row_limit).await,
        "clickhouse" => run_clickhouse_query(targets.clickhouse, query, read_only, row_limit).await,
        _ => run_valkey_commands(targets.valkey, query, read_only).await,
    };
    match answer {
        Ok(mut data) => {
            data["success"] = json!(true);
            data
        }
        Err(error) => json!({
            "success": false,
            "engine": engine,
            "readOnly": read_only,
            "error": query_error_message(&error),
            "executionTimeMs": started.elapsed().as_millis() as u64,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::Router;
    use fred::types::{Key, Map as ReplyMap, Value as Reply};
    use ou_db_ch::ClickHouseConfig;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn row_limits_and_messages_are_bounded() {
        assert_eq!(resolve_row_limit(None), QUERY_DEFAULT_ROWS);
        assert_eq!(resolve_row_limit(Some(&json!(5))), 5);
        assert_eq!(resolve_row_limit(Some(&json!(7.9))), 7);
        assert_eq!(resolve_row_limit(Some(&json!(5000))), QUERY_MAX_ROWS);
        assert_eq!(resolve_row_limit(Some(&json!(" 20 "))), 20);
        assert_eq!(resolve_row_limit(Some(&json!("many"))), QUERY_DEFAULT_ROWS);
        assert_eq!(resolve_row_limit(Some(&json!(-3))), QUERY_DEFAULT_ROWS);
        assert_eq!(resolve_row_limit(Some(&json!(true))), QUERY_DEFAULT_ROWS);
        assert_eq!(query_error_message(""), "Query failed.");
        assert_eq!(query_error_message("bad"), "bad");
        let long = query_error_message(&"e".repeat(5000));
        assert_eq!(long.chars().count(), ERROR_MAX_LENGTH + 1);
        assert!(long.ends_with('…'));
        assert_eq!(capped_text("short"), json!("short"));
        let capped = capped_text(&"c".repeat(QUERY_MAX_CELL_LENGTH + 5));
        assert!(capped
            .as_str()
            .is_some_and(|text| text.ends_with("… (truncated)")));
        assert_eq!(to_query_cell(json!([1, 2])), json!([1, 2]));
        assert_eq!(to_query_cell(json!(3)), json!(3));
        let huge = to_query_cell(json!({ "k": "v".repeat(QUERY_MAX_CELL_LENGTH) }));
        assert!(huge.as_str().is_some_and(|text| text.starts_with("{\"k\"")));
        assert!(to_query_cell(json!("x".repeat(QUERY_MAX_CELL_LENGTH + 1))).is_string());
    }

    #[test]
    fn statements_are_read_past_their_comments_and_literals() {
        assert_eq!(
            first_sql_keyword("-- note\n/* block */ (select 1)"),
            "SELECT"
        );
        assert_eq!(first_sql_keyword("show;"), "SHOW");
        assert_eq!(first_sql_keyword("-- only a comment"), "");
        assert_eq!(first_sql_keyword("/* never closed SELECT"), "/*");
        let gap = |n: usize| " ".repeat(n);
        assert_eq!(
            strip_literals_and_comments(
                "SELECT 'a;b', \"c;d\", `e` -- f;\nFROM t /* g /* h */ i; */ ;"
            ),
            Ok(format!(
                "SELECT{},{}, `e`{}\nFROM t{};",
                gap(6),
                gap(6),
                gap(6),
                gap(20)
            ))
        );
        assert_eq!(
            strip_literals_and_comments("SELECT 'it''s';"),
            Ok(format!("SELECT{};", gap(8)))
        );
        assert_eq!(
            strip_literals_and_comments(r"SELECT E'it''s\n\'', e'a\\';"),
            Ok(format!("SELECT E{}, e{};", gap(11), gap(5)))
        );
        // Unclosed strings, escape strings, block comments, and dollar quotes must fail closed.
        assert!(strip_literals_and_comments("SELECT 'open").is_err());
        assert!(strip_literals_and_comments(r"SELECT E'open\").is_err());
        assert!(strip_literals_and_comments(r"SELECT E'open\'").is_err());
        assert!(strip_literals_and_comments("SELECT 1 /* open").is_err());
        assert!(strip_literals_and_comments("SELECT 1 /* a /* b */").is_err());
        assert!(strip_literals_and_comments("SELECT $q$never").is_err());
        assert_eq!(
            strip_literals_and_comments("SELECT $$a;b$$, $tag$c;d$tag$, $1, $x"),
            Ok(format!("SELECT{},{}, $1, $x", gap(8), gap(14)))
        );
        // Multi-line escape string continuation (whitespace newline and comment newline) + non-escape identifier suffix.
        assert!(strip_literals_and_comments("SELECT name'ok'").is_ok());
        assert!(
            strip_literals_and_comments("SELECT E'foo'\n'\\''; COMMIT; -- '")
                .is_ok_and(|s| s.contains("; COMMIT;"))
        );
        assert!(
            strip_literals_and_comments("SELECT E'foo' /*\n*/ '\\''; COMMIT; -- '")
                .is_ok_and(|s| s.contains("; COMMIT;"))
        );
        assert!(strip_literals_and_comments("SELECT /*! 1 */").is_err());
    }

    #[test]
    fn postgres_statements_are_checked_before_they_run() {
        assert!(
            assert_postgres_statement_allowed("COPY t TO PROGRAM 'rm -rf /'")
                .is_err_and(|e| e.starts_with("COPY ... PROGRAM is blocked"))
        );
        assert!(assert_postgres_statement_allowed("SELECT pg_read_file('/etc/passwd')").is_err());
        // Adversarial comment, nested comment, escape-string, dollar-quote, and double-quoted identifier bypass attempts.
        for blocked in [
            r#"COPY "User" TO /*x*/ '/tmp/pwn'"#,
            r#"COPY "User" TO /* outer /* inner */ */ '/tmp/pwn'"#,
            r#"COPY "User" TO E'/tmp/pwn'"#,
            r#"SELECT E'\''; COPY "User" TO '/tmp/pwn'; -- '"#,
            r#"SELECT E'\''; SELECT pg_read_file('/etc/passwd'); -- '"#,
            r#"SELECT /* outer /* inner */ */ pg_read_file('/etc/passwd')"#,
            r#"COPY "User" TO $f$/tmp/pwn$f$"#,
            r#"COPY "User" FROM /*x*/ PROGRAM 'id'"#,
            "SELECT pg_read_file/*x*/('/etc/passwd')",
            r#"SELECT "pg_read_file"/*x*/('/etc/passwd')"#,
            "SELECT pg_read_binary_file/*x*/('/etc/passwd')",
            "SELECT lo_import/*x*/('/etc/passwd')",
            "SELECT lo_export/*x*/(1, '/tmp/pwn')",
            "SELECT pg_ls_dir/*x*/('.')",
            "SELECT pg_stat_file/*x*/('/etc/passwd')",
            "SELECT dblink/*x*/('conn', 'SELECT 1')",
            "SELECT dblink_exec/*x*/('conn', 'SELECT 1')",
            "SELECT 'unclosed",
        ] {
            assert!(
                assert_postgres_statement_allowed(blocked).is_err(),
                "expected blocked: {blocked}"
            );
        }
        assert!(assert_postgres_statement_allowed("SELECT 1").is_ok());
        assert!(assert_postgres_statement_allowed("SELECT '/* not a comment'").is_ok());
        assert!(assert_postgres_read_only("SELECT 1;").is_ok());
        assert!(assert_postgres_read_only("SELECT ';'").is_ok());
        assert!(assert_postgres_read_only("SELECT 1; SELECT 2")
            .is_err_and(|e| e.contains("single SQL statement")));
        // Adversarial PostgreSQL E'\'' / E'\\' / newline-continuation read-only breakout attempts.
        for breakout in [
            r"SELECT E'\''; COMMIT; CREATE TABLE pwned(x int); -- '",
            r"SELECT e'\''; COMMIT; CREATE TABLE pwned(x int); -- '",
            r"SELECT E'\\'; COMMIT; CREATE TABLE pwned(x int); -- '",
            "SELECT E'a'\n'\\''; COMMIT; CREATE TABLE pwned(x int); -- '",
            "SELECT E'a' /*\n*/ '\\''; COMMIT; CREATE TABLE pwned(x int); -- '",
            "SELECT 'unclosed",
            "SELECT 1 /* unclosed",
        ] {
            assert!(
                assert_postgres_read_only(breakout).is_err(),
                "expected read-only breakout rejected: {breakout}"
            );
        }
        assert!(assert_postgres_read_only("COMMIT")
            .is_err_and(|e| e.contains("Transaction or session control")));
        assert_eq!(
            assert_postgres_read_only("SELECT PG_ADVISORY_LOCK (1)"),
            Err("pg_advisory_lock acts on the database server outside the transaction, so it is not allowed in read-only mode. Turn off read-only mode to run it.".to_string())
        );
        assert_eq!(
            assert_postgres_read_only(r#"SELECT "pg_terminate_backend"/*x*/(1)"#),
            Err("pg_terminate_backend acts on the database server outside the transaction, so it is not allowed in read-only mode. Turn off read-only mode to run it.".to_string())
        );
        assert!(assert_postgres_read_only("SELECT 'pg_terminate_backend(1)'").is_ok());
        assert!(assert_postgres_read_only("/*! x */ SELECT 1").is_err());

        // Host-access XML helpers, procedural/admin DDL, directory/file/LO helpers,
        // Unicode-escaped identifiers, and non-ASCII dollar-quote tags.
        for blocked in [
            "SELECT query_to_xml('SELECT 1', true, true, '')",
            "SELECT cursor_to_xml('c', 1, true, true, '')",
            "DO $$ BEGIN EXECUTE 'COPY t TO PROGRAM ''id'''; END $$",
            "SELECT 1; DO $$ BEGIN PERFORM 1; END $$",
            "CREATE FUNCTION evil() RETURNS void AS $$ SELECT 1 $$ LANGUAGE sql",
            "CREATE OR REPLACE PROCEDURE evil() LANGUAGE sql AS $$ SELECT 1 $$",
            "CREATE EXTENSION dblink",
            "ALTER SYSTEM SET log_statement = 'none'",
            "SELECT pg_ls_logdir()",
            "SELECT pg_ls_waldir()",
            "SELECT pg_ls_archive_statusdir()",
            "SELECT pg_ls_tmpdir()",
            "SELECT pg_ls_logicalsnapdir()",
            "SELECT pg_ls_logicalmapdir()",
            "SELECT pg_ls_replslotdir()",
            "SELECT pg_file_write('/tmp/x', 'y', false)",
            "SELECT pg_file_unlink('/tmp/x')",
            "SELECT pg_file_rename('/tmp/a', '/tmp/b')",
            "SELECT lo_get(1)",
            "SELECT lo_put(1, 0, E'\\x00')",
            "SELECT lo_from_bytea(0, E'\\x00')",
            "SELECT lo_unlink(1)",
            "LOAD '/tmp/evil.so'",
            "CREATE OPERATOR === (RIGHTARG = text, FUNCTION = pg_catalog.pg_read_file)",
            "CREATE AGGREGATE evil_agg(text) (SFUNC = pg_catalog.pg_read_file, STYPE = text)",
            "CREATE FOREIGN DATA WRAPPER evil_fdw",
            "CREATE EVENT TRIGGER evil_evt ON ddl_command_start EXECUTE FUNCTION f()",
            "CREATE SERVER evil_srv FOREIGN DATA WRAPPER postgres_fdw",
            "IMPORT FOREIGN SCHEMA public FROM SERVER evil_srv INTO public",
            "CREATE TRUSTED PROCEDURAL LANGUAGE evil_lang HANDLER f",
            "CREATE USER MAPPING FOR CURRENT_USER SERVER evil_srv",
            "SELECT pg_backup_start('lbl')",
            "SELECT pg_logical_slot_get_changes('s', NULL, NULL)",
            "CREATE SUBSCRIPTION sub CONNECTION 'host=169.254.169.254 port=80' PUBLICATION pub",
            "ALTER SUBSCRIPTION sub CONNECTION 'host=127.0.0.1'",
            "ALTER ROLE postgres SET session_preload_libraries = '/tmp/evil.so'",
            "ALTER USER postgres SET dynamic_library_path = '/tmp'",
            "ALTER DATABASE oneuptime SET default_transaction_read_only = on",
            "ALTER SERVER evil_srv OPTIONS (SET host '127.0.0.1')",
            "ALTER FOREIGN DATA WRAPPER evil_fdw NO HANDLER",
            "COMMIT; SELECT 1",
            "SELECT 1; ROLLBACK",
            "ABORT; SELECT 1",
            "PREPARE TRANSACTION 't1'",
            "END; SELECT 1",
            "END TRANSACTION",
            "END AND NO CHAIN; SELECT 1",
            "END WORK AND CHAIN; SELECT 1",
            "CREATE TABLESPACE evil_ts LOCATION '/tmp'",
            "DROP OPERATOR IF EXISTS ` (int, int); /*`*/ DO $$ BEGIN PERFORM 1; END $$;",
            "-- comment\rSELECT $é$x$é$",
        ] {
            assert!(
                assert_postgres_statement_allowed(blocked).is_err(),
                "expected blocked: {blocked}"
            );
        }
        for blocked in [
            r#"SELECT U&"pg_read_\0066ile"('/etc/passwd')"#,
            r#"SELECT u&"pg_read_\0066ile"('/etc/passwd')"#,
            "SELECT $é$'$é$; SELECT pg_read_file('/etc/passwd') -- '",
            "SELECT $tagé$'$tagé$; SELECT pg_read_file('/etc/passwd') -- '",
            "SELECT $q$never",
        ] {
            assert!(
                assert_postgres_statement_allowed(blocked).is_err(),
                "expected blocked: {blocked}"
            );
            assert!(
                assert_postgres_read_only(blocked).is_err(),
                "expected read-only blocked: {blocked}"
            );
        }

        // Valid SQL literals/comments/identifiers containing U&" or non-ASCII tags, plus $1/$bad+/$unclosed/$.
        for ok_sql in [
            "SELECT 'U&\"x\"', '$é$', E'\\'' /* /* nested */ */ -- line\n, \"a\"\"b\", $$U&\"x\"$$, $tag1$ok$tag1$, $1, $bad+, $",
            "SELECT foo_U&\"col\" FROM t",
            "SELECT $tag$ok$tag$",
            "SELECT $unclosed",
        ] {
            assert!(
                reject_unsafe_pg_console_syntax(ok_sql).is_ok(),
                "expected syntax check ok: {ok_sql}"
            );
        }

        // Read-only leading-keyword allowlist and newly blocked server-acting functions.
        for ro_blocked in [
            "DO $$ BEGIN PERFORM 1; END $$",
            "INSERT INTO t VALUES (1)",
            "UPDATE t SET x = 1",
            "SELECT set_config('statement_timeout', '0', true)",
            "SELECT pg_stat_reset()",
            "SELECT pg_notify('chan', 'payload')",
            "SELECT pg_advisory_unlock(1)",
            "SELECT pg_advisory_unlock_all()",
        ] {
            assert!(
                assert_postgres_read_only(ro_blocked).is_err(),
                "expected read-only rejected: {ro_blocked}"
            );
        }
        for ro_allowed in [
            "SELECT 1",
            "WITH x AS (SELECT 1) SELECT * FROM x",
            "TABLE t",
            "VALUES (1)",
            "SHOW server_version",
            "EXPLAIN SELECT 1",
        ] {
            assert!(
                assert_postgres_read_only(ro_allowed).is_ok(),
                "expected read-only allowed: {ro_allowed}"
            );
        }
        assert_eq!(
            pg_error_message(&sqlx::Error::RowNotFound),
            sqlx::Error::RowNotFound.to_string()
        );
    }

    #[test]
    fn postgres_cells_are_values() {
        assert_eq!(pg_cell("BOOL", "t"), json!(true));
        assert_eq!(pg_cell("BOOL", "f"), json!(false));
        assert_eq!(pg_cell("INT4", "5"), json!(5));
        assert_eq!(pg_cell("FLOAT8", "1.5"), json!(1.5));
        assert_eq!(pg_cell("FLOAT8", "NaN"), Value::Null);
        assert_eq!(pg_cell("INT2", "x"), json!("x"));
        assert_eq!(
            pg_cell("INT8", "9007199254740993"),
            json!("9007199254740993")
        );
        assert_eq!(pg_cell("NUMERIC", "1.10"), json!("1.10"));
        assert_eq!(
            pg_cell("TIMESTAMPTZ", "2024-01-02 03:04:05.123+02"),
            json!("2024-01-02T01:04:05.123Z")
        );
        assert_eq!(pg_cell("TIMESTAMPTZ", "infinity"), json!("infinity"));
        assert_eq!(
            pg_cell("TIMESTAMP", "2024-01-02 03:04:05"),
            json!("2024-01-02T03:04:05.000Z")
        );
        assert_eq!(
            pg_cell("DATE", "2024-01-02"),
            json!("2024-01-02T00:00:00.000Z")
        );
        assert_eq!(pg_cell("DATE", "-infinity"), json!("-infinity"));
        assert_eq!(pg_cell("JSONB", "{\"a\": [1]}"), json!({ "a": [1] }));
        assert_eq!(pg_cell("JSON", "{oops"), json!("{oops"));
        assert_eq!(pg_cell("BYTEA", "\\xdeadbeef"), json!("0xdeadbeef"));
        let long = format!("\\x{}", "ab".repeat(QUERY_MAX_CELL_LENGTH));
        assert!(pg_cell("BYTEA", &long)
            .as_str()
            .is_some_and(|text| text.ends_with("… (truncated)")));
        assert_eq!(pg_cell("UUID", "0b5e…"), json!("0b5e…"));
    }

    #[test]
    fn clickhouse_statements_and_errors_are_read() {
        assert!(clickhouse_statement_is_read(
            "  with x AS (SELECT 1) SELECT * FROM x"
        ));
        assert!(clickhouse_statement_is_read("EXISTS TABLE t"));
        assert!(!clickhouse_statement_is_read("INSERT INTO t VALUES (1)"));
        assert!(!clickhouse_statement_is_read(
            "# comment\nINSERT INTO t VALUES (1)"
        ));
        assert!(!clickhouse_statement_is_read("SELECT 1 /* unclosed"));
        assert!(assert_clickhouse_statement_allowed(
            "SELECT 1 -- \r/*\nUNION ALL SELECT * FROM url('http://169.254.169.254/') -- */"
        )
        .is_err());
        assert!(assert_clickhouse_read_only(
            "SELECT 1 # \r/*\nSETTINGS max_execution_time = 0 -- */"
        )
        .is_err());
        assert!(assert_clickhouse_read_only("SELECT 1 -- crlf\r\nFROM system.one").is_ok());
        // R5-AUTH-002: embedded `$` in BareWord, digit-starting heredoc `$1$`, and `//` line comments
        assert!(assert_clickhouse_statement_allowed(
            "SELECT 1 AS a$$, (SELECT * FROM url('http://169.254.169.254/')) -- $$"
        )
        .is_err());
        assert!(assert_clickhouse_statement_allowed(
            "SELECT $1$'$1$, (SELECT * FROM file($$/etc/passwd$$)) -- '"
        )
        .is_err());
        assert!(
            assert_clickhouse_read_only("SELECT $1$'$1$ SETTINGS max_execution_time = 0 -- '")
                .is_err()
        );
        assert!(assert_clickhouse_statement_allowed(
            "SELECT 1 // '\nUNION ALL SELECT * FROM url($$http://169.254.169.254/$$) // '"
        )
        .is_err());
        // Non-heredoc `$` sequences (bare `$+`, `$1+`, unclosed `$abc`) pass cleanly without panic;
        // non-ASCII heredoc tags fail closed.
        assert!(assert_clickhouse_read_only("SELECT 1 -- ok\n// line2\n").is_ok());
        assert!(strip_clickhouse_sql("SELECT $+, $1+, $abc", false).is_ok());
        assert!(strip_clickhouse_sql("$$leading$$", false).is_ok());
        assert!(assert_clickhouse_statement_allowed("SELECT $é$body$é$").is_err());
        let http = ou_db_ch::ClickHouseError::Http(
            "HTTP 404 Not Found: Code: 60. Unknown table".to_string(),
        );
        assert_eq!(clickhouse_error_message(&http), "Code: 60. Unknown table");
        let timeout = ou_db_ch::ClickHouseError::Timeout(
            "HTTP 500 Internal Server Error: Code: 159. Timeout ".to_string(),
        );
        assert_eq!(clickhouse_error_message(&timeout), "Code: 159. Timeout");
        let bare = ou_db_ch::ClickHouseError::Http("connection refused: try later".to_string());
        assert_eq!(
            clickhouse_error_message(&bare),
            "connection refused: try later"
        );
        let other = ou_db_ch::ClickHouseError::Protocol("bad json".to_string());
        assert_eq!(
            clickhouse_error_message(&other),
            "ClickHouse protocol error: bad json"
        );
        assert!(assert_clickhouse_read_only("SELECT 1").is_ok());
        assert!(assert_clickhouse_read_only("SELECT 'settings', \"settings\"").is_ok());
        assert!(assert_clickhouse_read_only("INSERT INTO t VALUES (1)").is_err());
        assert!(
            assert_clickhouse_read_only("SELECT 1 SETTINGS max_execution_time = 0")
                .is_err_and(|e| e.contains("Inline SETTINGS"))
        );
        assert!(
            assert_clickhouse_read_only("SELECT 1 /* c */ settings max_result_rows = 0")
                .is_err_and(|e| e.contains("Inline SETTINGS"))
        );
        // ClickHouse C-style backslash-escaped quotes, # comments, quoted identifiers, and dollar quotes.
        assert!(
            assert_clickhouse_read_only(r"SELECT '\'' SETTINGS max_execution_time = 0 -- '")
                .is_err_and(|e| e.contains("Inline SETTINGS"))
        );
        assert!(assert_clickhouse_read_only(
            "SELECT 'a''b', 'c\\\\', \"settings\", `settings`, $$settings$$, $q$settings$q$, $1 # settings\n-- settings\nFROM system.one"
        )
        .is_ok());
        assert!(assert_clickhouse_read_only("SELECT \"a\"\"b\", `c``d` FROM t").is_ok());
        assert!(assert_clickhouse_read_only("SELECT \"a\\\"b\" FROM t").is_err());
        assert!(assert_clickhouse_read_only("SELECT `a\\`b` FROM t").is_err());
        for malformed in [
            "SELECT 1 /* open",
            "SELECT 'unclosed",
            "SELECT \"unclosed",
            "SELECT `unclosed",
            "SELECT $q$unclosed",
            "SELECT $é$x$é$",
        ] {
            assert!(
                assert_clickhouse_read_only(malformed).is_err(),
                "expected malformed CH SQL rejected: {malformed}"
            );
            assert!(
                assert_clickhouse_statement_allowed(malformed).is_err(),
                "expected malformed CH SQL rejected: {malformed}"
            );
        }
        // External / filesystem ClickHouse table functions (SSRF & host file read) blocked in all modes.
        for blocked in [
            "SELECT * FROM url('http://169.254.169.254/latest/meta-data/')",
            "SELECT * FROM `url`('http://169.254.169.254/')",
            "SELECT * FROM \"url\"('http://169.254.169.254/')",
            "SELECT * FROM s3('https://bucket.s3.amazonaws.com/k')",
            "SELECT * FROM s3Cluster('default', 'https://bucket/k')",
            "SELECT * FROM gcs('https://storage.googleapis.com/b/k')",
            "SELECT * FROM hdfs('hdfs://host/path')",
            "SELECT * FROM azureBlobStorage('conn', 'c', 'b')",
            "SELECT * FROM remote('127.0.0.1', 'default', 't')",
            "SELECT * FROM remoteSecure('127.0.0.1', 'default', 't')",
            "SELECT * FROM postgresql('127.0.0.1:5432', 'db', 't', 'u', 'p')",
            "SELECT * FROM mysql('127.0.0.1:3306', 'db', 't', 'u', 'p')",
            "SELECT * FROM file('/etc/passwd')",
            "SELECT * FROM jdbc('ds', 'SELECT 1')",
            "SELECT * FROM odbc('ds', 't')",
            "SELECT * FROM input('a Int32')",
            "SELECT * FROM executable('cat', 'TabSeparated', 'a String')",
            "SELECT * FROM executablePool('cat', 'TabSeparated', 'a String')",
            "SELECT * FROM urlCluster('oneuptime', 'http://169.254.169.254/', 'RawBLOB')",
            "SELECT * FROM fileCluster('oneuptime', '/etc/passwd')",
            "SELECT * FROM cluster('oneuptime', system.one)",
            "SELECT * FROM clusterAllReplicas('oneuptime', system.one)",
            "SELECT * FROM redis('127.0.0.1:6379', 'k')",
            "SELECT * FROM mongodb('127.0.0.1:27017', 'db', 'c', 'u', 'p')",
            "SELECT * FROM sqlite('/tmp/a.db', 't')",
            "SELECT * FROM icebergS3('https://bucket/t')",
            "SELECT * FROM deltaLake('https://bucket/t')",
            "SELECT * FROM hudi('https://bucket/t')",
            "SELECT * FROM s3Queue('https://bucket/t')",
            "SELECT * FROM gcsCluster('oneuptime', 'https://storage.googleapis.com/b/f')",
            "CREATE DICTIONARY evil_dict (k UInt64) PRIMARY KEY k SOURCE(HTTP(URL 'http://169.254.169.254/')) LAYOUT(FLAT()) LIFETIME(0)",
            "CREATE TABLE evil_t (s String) ENGINE = URL('http://169.254.169.254/', RawBLOB)",
            "CREATE TABLE evil_f (s String) ENGINE = File(TabSeparated)",
            "CREATE TABLE evil_k (s String) ENGINE = Kafka('127.0.0.1:9092', 't', 'g', 'JSON')",
            "CREATE TABLE evil_m (s String) ENGINE = MaterializedPostgreSQL('127.0.0.1:5432', 'db', 'u', 'p')",
            "CREATE DATABASE evil_cat ENGINE = DataLakeCatalog('https://example.com')",
        ] {
            assert!(
                assert_clickhouse_statement_allowed(blocked)
                    .is_err_and(|e| e.contains("blocked in the query console")),
                "expected CH external function blocked: {blocked}"
            );
        }
        // Nested block comments cannot desynchronize ClickHouse string/comment lexing to smuggle
        // blocked functions or inline SETTINGS.
        assert!(assert_clickhouse_statement_allowed(
            "/* outer /* inner */ ' */ SELECT * FROM url('http://169.254.169.254/', RawBLOB) -- '"
        )
        .is_err());
        assert!(assert_clickhouse_read_only(
            "SELECT 1 /* a /* b */ ' */ SETTINGS max_execution_time = 99999 -- '"
        )
        .is_err());
        assert!(assert_clickhouse_statement_allowed("/* outer /* inner */").is_err());
        // Backslash escapes inside double-quoted or backtick-quoted identifiers are refused so
        // ClickHouse \xHH / \uXXXX escapes cannot smuggle blocked functions.
        assert!(assert_clickhouse_statement_allowed(
            r#"SELECT * FROM "\x75rl"('http://169.254.169.254/', RawBLOB)"#
        )
        .is_err());
        assert!(assert_clickhouse_statement_allowed(
            r#"SELECT * FROM `\u0075rl`('http://169.254.169.254/', RawBLOB)"#
        )
        .is_err());
        // String literals and comments mentioning blocked names remain allowed.
        assert!(assert_clickhouse_statement_allowed(
            "SELECT 'url(1)', \"a\"\"b\", `c``d` # file('x')\n-- s3('y')\n/* remote('z') */ FROM system.one"
        )
        .is_ok());
    }

    #[tokio::test]
    async fn clickhouse_query_enforces_hard_timeout_and_response_size_cap() -> TestResult {
        let (slow_stop_tx, slow_stop_rx) = tokio::sync::oneshot::channel::<()>();
        let slow_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let slow_addr = slow_listener.local_addr()?;
        let slow_app = Router::new().fallback(post(|| async {
            tokio::time::sleep(Duration::from_millis(120)).await;
            r#"{"meta":[],"data":[]}"#
        }));
        let slow_srv = tokio::spawn(async move {
            let _ = axum::serve(slow_listener, slow_app)
                .with_graceful_shutdown(async {
                    let _ = slow_stop_rx.await;
                })
                .await;
        });
        let slow_client =
            ClickHouseClient::new(ClickHouseConfig::new(format!("http://{slow_addr}")))?;
        let timed_out = run_clickhouse_query_with_limits(
            &slow_client,
            "SELECT 1",
            true,
            10,
            Duration::from_millis(20),
            1024,
        )
        .await;
        assert_eq!(timed_out, Err("ClickHouse query timed out.".to_string()));
        let completed = run_clickhouse_query_with_limits(
            &slow_client,
            "SELECT 1",
            true,
            10,
            Duration::from_secs(5),
            1024,
        )
        .await?;
        assert_eq!(completed["rows"], json!([]));
        let _ = slow_stop_tx.send(());
        let _ = slow_srv.await;

        let (big_stop_tx, big_stop_rx) = tokio::sync::oneshot::channel::<()>();
        let big_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let big_addr = big_listener.local_addr()?;
        let big_body = format!(
            r#"{{"meta":[{{"name":"x","type":"String"}}],"data":[{{"x":"{}"}}]}}"#,
            "a".repeat(2048)
        );
        let big_app = Router::new().fallback(post(move || {
            let body = big_body.clone();
            async move { body }
        }));
        let big_srv = tokio::spawn(async move {
            let _ = axum::serve(big_listener, big_app)
                .with_graceful_shutdown(async {
                    let _ = big_stop_rx.await;
                })
                .await;
        });
        let big_client =
            ClickHouseClient::new(ClickHouseConfig::new(format!("http://{big_addr}")))?;
        let too_big = run_clickhouse_query_with_limits(
            &big_client,
            "SELECT 'a'",
            true,
            10,
            Duration::from_secs(5),
            256,
        )
        .await;
        let _ = big_stop_tx.send(());
        let _ = big_srv.await;
        assert_eq!(
            too_big,
            Err("ClickHouse query response exceeded the maximum allowed size.".to_string())
        );
        let unreachable_client =
            ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
        assert!(run_clickhouse_query_with_limits(
            &unreachable_client,
            "SELECT 1",
            true,
            10,
            Duration::from_secs(5),
            256,
        )
        .await
        .is_err());

        Ok(())
    }

    #[test]
    fn valkey_command_lines_are_parsed_and_checked() -> TestResult {
        assert_eq!(
            parse_valkey_command_line(r#"SET "a \"b\"" 'c d' e"#)?,
            vec!["SET", "a \"b\"", "c d", "e"]
        );
        assert_eq!(unescape("tail\\"), "tail\\");
        let none: Vec<String> = Vec::new();
        assert!(valkey_command_refusal("FLUSHALL", &none, false)
            .is_some_and(|e| e.contains("not allowed from the query console")));
        assert!(valkey_command_refusal("MODULE", &none, false)
            .is_some_and(|e| e.contains("not allowed from the query console")));
        assert!(valkey_command_refusal("WAITAOF", &none, false)
            .is_some_and(|e| e.contains("not allowed from the query console")));
        assert!(valkey_command_refusal("SHUTDOWN ", &none, false)
            .is_some_and(|e| e.contains("single unquoted ASCII command")));
        assert!(valkey_command_refusal("CONFIG GET", &none, false)
            .is_some_and(|e| e.contains("single unquoted ASCII command")));
        assert!(valkey_command_refusal("", &none, false)
            .is_some_and(|e| e.contains("single unquoted ASCII command")));
        assert!(valkey_command_refusal("SET", &none, true)
            .is_some_and(|e| e.contains("not a permitted read-only command")));
        assert_eq!(valkey_command_refusal("SET", &none, false), None);
        assert_eq!(
            valkey_command_refusal("MEMORY", &["usage".to_string()], true),
            None
        );
        assert!(
            valkey_command_refusal("MEMORY", &["PURGE".to_string()], true)
                .is_some_and(|e| e.starts_with("MEMORY PURGE"))
        );
        assert!(valkey_command_refusal("MEMORY", &none, true).is_some());
        Ok(())
    }

    #[test]
    fn valkey_replies_are_answered_as_values() {
        let mut map = ReplyMap::new();
        map.insert(Key::from("field"), Reply::Integer(1));
        let reply = Reply::Array(vec![
            Reply::Null,
            Reply::Boolean(true),
            Reply::Integer(-2),
            Reply::Double(1.5),
            Reply::String("text".into()),
            Reply::Bytes(bytes::Bytes::from_static(b"raw")),
            Reply::Queued,
            Reply::Map(map),
        ]);
        assert_eq!(
            valkey_reply_json(&reply),
            json!([null, true, -2, 1.5, "text", "raw", "QUEUED", { "field": 1 }])
        );
    }
}
