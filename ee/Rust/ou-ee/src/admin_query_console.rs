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
use fred::types::{ClusterHash, CustomCommand, Value as Reply};
use futures::TryStreamExt;
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::ClickHouseClient;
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

fn strip_leading_sql_comments(sql: &str) -> &str {
    let mut rest = sql.trim();
    loop {
        let before = rest.len();
        if let Some(comment) = rest.strip_prefix("--") {
            rest = comment
                .find('\n')
                .map_or("", |end| &comment[end + 1..])
                .trim();
        }
        if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment
                .find("*/")
                .map_or(rest, |end| &comment[end + 2..])
                .trim();
        }
        if rest.len() == before {
            return rest;
        }
    }
}

/// Node's `firstSqlKeyword`: a statement's first word, upper-cased, past its
/// leading comments and parentheses.
pub fn first_sql_keyword(sql: &str) -> String {
    strip_leading_sql_comments(sql)
        .trim_start_matches('(')
        .split(|c: char| c.is_whitespace() || c == '(' || c == ';')
        .next()
        .unwrap_or_default()
        .to_uppercase()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LiteralHandling {
    Keep,
    BlankStrings,
    BlankAll,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EscapeContinuation {
    None,
    AfterEscapeString,
    ReadyAfterNewline,
}

fn emit_range(chars: &[char], out: &mut String, start: usize, end: usize, blank: bool) -> usize {
    let clamped = end.min(chars.len());
    for &ch in &chars[start..clamped] {
        out.push(if blank { ' ' } else { ch });
    }
    clamped
}

fn is_pg_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

fn is_escape_string_prefix(chars: &[char], quote_index: usize) -> bool {
    quote_index > 0
        && matches!(chars[quote_index - 1], 'E' | 'e')
        && quote_index
            .checked_sub(2)
            .is_none_or(|prev| !is_pg_ident_char(chars[prev]))
}

fn scan_quoted(
    chars: &[char],
    out: &mut String,
    start: usize,
    quote: char,
    escape: bool,
    blank: bool,
) -> Result<usize, String> {
    let mut index = emit_range(chars, out, start, start + 1, blank);
    while index < chars.len() {
        if escape && chars[index] == '\\' {
            if index + 1 >= chars.len() {
                return Err("Unterminated quoted string in SQL statement.".to_string());
            }
            index = emit_range(chars, out, index, index + 2, blank);
        } else if chars[index] == quote && chars.get(index + 1) == Some(&quote) {
            index = emit_range(chars, out, index, index + 2, blank);
        } else if chars[index] == quote {
            return Ok(emit_range(chars, out, index, index + 1, blank));
        } else {
            index = emit_range(chars, out, index, index + 1, blank);
        }
    }
    Err("Unterminated quoted string in SQL statement.".to_string())
}

fn dollar_tag(chars: &[char], start: usize) -> Option<String> {
    let mut end = start + 1;
    while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
        end += 1;
    }
    let tag_is_word = end == start + 1 || !chars[start + 1].is_ascii_digit();
    (chars.get(end) == Some(&'$') && tag_is_word).then(|| chars[start..=end].iter().collect())
}

fn scan_postgres_sql(sql: &str, handling: LiteralHandling) -> Result<String, String> {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut index = 0;
    let mut escape_cont = EscapeContinuation::None;
    while index < chars.len() {
        let current = chars[index];
        let next = chars.get(index + 1).copied();
        if current == '-' && next == Some('-') {
            let end = chars[index..]
                .iter()
                .position(|c| *c == '\n')
                .map_or(chars.len(), |at| index + at);
            index = emit_range(&chars, &mut out, index, end, true);
        } else if current == '/' && next == Some('*') {
            if chars.get(index + 2) == Some(&'!') {
                return Err("MySQL conditional comments (/*! ... */) are not allowed in read-only data source queries.".to_string());
            }
            let mut depth = 0usize;
            while index < chars.len() {
                if chars[index] == '/' && chars.get(index + 1) == Some(&'*') {
                    depth += 1;
                    index = emit_range(&chars, &mut out, index, index + 2, true);
                } else if chars[index] == '*' && chars.get(index + 1) == Some(&'/') {
                    depth = depth.saturating_sub(1);
                    index = emit_range(&chars, &mut out, index, index + 2, true);
                    if depth == 0 {
                        break;
                    }
                } else {
                    if matches!(chars[index], '\n' | '\r')
                        && escape_cont == EscapeContinuation::AfterEscapeString
                    {
                        escape_cont = EscapeContinuation::ReadyAfterNewline;
                    }
                    index = emit_range(&chars, &mut out, index, index + 1, true);
                }
            }
            if depth > 0 {
                return Err("Unterminated block comment in SQL statement.".to_string());
            }
        } else if matches!(current, '\'' | '"' | '`') {
            let is_escape = current == '\''
                && (escape_cont == EscapeContinuation::ReadyAfterNewline
                    || is_escape_string_prefix(&chars, index));
            let blank = match handling {
                LiteralHandling::Keep => false,
                LiteralHandling::BlankStrings => current == '\'',
                LiteralHandling::BlankAll => true,
            };
            index = scan_quoted(&chars, &mut out, index, current, is_escape, blank)?;
            escape_cont = if is_escape {
                EscapeContinuation::AfterEscapeString
            } else {
                EscapeContinuation::None
            };
        } else if let Some(tag) = (current == '$')
            .then(|| dollar_tag(&chars, index))
            .flatten()
        {
            let tag_len = tag.chars().count();
            let body: String = chars[index + tag_len..].iter().collect();
            let Some(at) = body.find(&tag) else {
                return Err("Unterminated dollar-quoted string in SQL statement.".to_string());
            };
            let end = index + tag_len + body[..at].chars().count() + tag_len;
            let blank = !matches!(handling, LiteralHandling::Keep);
            index = emit_range(&chars, &mut out, index, end, blank);
            escape_cont = EscapeContinuation::None;
        } else {
            if current.is_whitespace() {
                if matches!(current, '\n' | '\r')
                    && escape_cont == EscapeContinuation::AfterEscapeString
                {
                    escape_cont = EscapeContinuation::ReadyAfterNewline;
                }
            } else {
                escape_cont = EscapeContinuation::None;
            }
            out.push(current);
            index += 1;
        }
    }
    Ok(out)
}

/// Node's `SqlQueryGuard.stripLiteralsAndComments` for PostgreSQL: the
/// statement with its comments, quoted text and identifiers and dollar-quoted
/// bodies blanked, so what is left is its words.
pub fn strip_literals_and_comments(sql: &str) -> Result<String, String> {
    scan_postgres_sql(sql, LiteralHandling::BlankAll)
}

struct ConsolePatterns {
    blocked: Vec<(Regex, &'static str)>,
    control: Regex,
    server_functions: Regex,
    valkey_token: Regex,
}

static PATTERNS: LazyLock<Option<ConsolePatterns>> = LazyLock::new(|| {
    let blocked = [
        (r"(?i)\bcopy\b[\s\S]*?\bprogram\b", "COPY ... PROGRAM"),
        (
            r"(?i)\bcopy\b[\s\S]*?\b(?:to|from)\b\s*(?:(?:[eE]|[uU]&)?'|\$)",
            "COPY to/from a server file",
        ),
        (r#"(?i)\blo_export"?\s*\("#, "lo_export"),
        (r#"(?i)\blo_import"?\s*\("#, "lo_import"),
        (r#"(?i)\bpg_read_file"?\s*\("#, "pg_read_file"),
        (r#"(?i)\bpg_read_binary_file"?\s*\("#, "pg_read_binary_file"),
        (r#"(?i)\bpg_ls_dir"?\s*\("#, "pg_ls_dir"),
        (r#"(?i)\bpg_stat_file"?\s*\("#, "pg_stat_file"),
        (r#"(?i)\bdblink\w*"?\s*\("#, "dblink"),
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
            r#"(?i)\b(pg_terminate_backend|pg_cancel_backend|pg_reload_conf|pg_rotate_logfile|pg_promote|pg_switch_wal|pg_create_restore_point|pg_drop_replication_slot|pg_create_physical_replication_slot|pg_create_logical_replication_slot|pg_advisory_lock|pg_advisory_lock_shared|pg_try_advisory_lock|pg_try_advisory_lock_shared|pg_log_backend_memory_contexts)"?\s*\("#,
        )
        .ok()?,
        valkey_token: Regex::new(r#""((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'|(\S+)"#).ok()?,
    })
});

fn patterns() -> Result<&'static ConsolePatterns, String> {
    let unavailable = "The query console's statement checks could not be built.";
    PATTERNS.as_ref().ok_or(unavailable.to_string())
}

/// Node's `assertPostgresStatementAllowed`: refuses what acts on the database host,
/// running against comment-stripped SQL so inline `/*...*/` comments cannot split
/// blocked tokens from their parentheses or file-target literals.
pub fn assert_postgres_statement_allowed(sql: &str) -> Result<(), String> {
    let comment_stripped = scan_postgres_sql(sql, LiteralHandling::Keep)?;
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
/// statement, transaction or session control, and the functions that act on
/// the server outside the transaction (ending sessions, taking session locks,
/// reloading its configuration, replication slots).
pub fn assert_postgres_read_only(sql: &str) -> Result<(), String> {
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
    let without_strings = scan_postgres_sql(sql, LiteralHandling::BlankStrings)?;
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

/// Node's `clickhouseStatementIsRead`.
pub fn clickhouse_statement_is_read(sql: &str) -> bool {
    matches!(
        first_sql_keyword(sql).as_str(),
        "SELECT" | "WITH" | "SHOW" | "DESC" | "DESCRIBE" | "EXPLAIN" | "EXISTS"
    )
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
    let started = Instant::now();
    let is_read = clickhouse_statement_is_read(sql);
    if read_only && !is_read {
        return Err(
            "This looks like a write or DDL statement. Turn off read-only mode to run it."
                .to_string(),
        );
    }
    let timeout = QUERY_CH_TIMEOUT_SECONDS.to_string();
    if !is_read {
        client
            .query_with_settings(sql, &[("max_execution_time", timeout.as_str())])
            .await
            .map_err(|err| clickhouse_error_message(&err))?;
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
    let body = client
        .query_with_settings(&format!("{statement} \nFORMAT JSON"), &settings)
        .await
        .map_err(|err| clickhouse_error_message(&err))?;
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

/// Why a Valkey command line is refused, `None` when it may run.
pub fn valkey_command_refusal(command: &str, args: &[String], read_only: bool) -> Option<String> {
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

/// The console's own connection to the instance's Valkey, made in at most
/// `within`: in Node the console's first command waited for it, under the same
/// timeout as the command.
async fn valkey_console_client(
    valkey: &ValkeyCacheBackend,
    within: Duration,
) -> Result<fred::clients::Client, String> {
    let client = valkey.client().clone_new();
    let late = "Valkey did not accept a connection for the query console in time.";
    let connected = tokio::time::timeout(within, client.init()).await;
    let initialized = connected.map_err(|_| late.to_string())?;
    initialized.map_err(|err| err.to_string())?;
    Ok(client)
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
    let Some(valkey) = valkey.filter(|valkey| valkey.client().is_connected()) else {
        return Err("Valkey is not connected on this instance.".to_string());
    };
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
    let started = Instant::now();
    let mut client = valkey_console_client(valkey, command_timeout).await?;
    let mut results = Vec::new();
    for line in lines {
        let tokens = parse_valkey_command_line(line)?;
        let command = tokens
            .first()
            .map(|first| first.to_uppercase())
            .unwrap_or_default();
        let args = tokens.get(1..).unwrap_or_default();
        if let Some(error) = valkey_command_refusal(&command, args, read_only) {
            results.push(json!({ "command": line, "ok": false, "error": error }));
            continue;
        }
        let call = client.custom::<fred::types::Value, String>(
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
                let _ = client.quit().await;
                client = valkey_console_client(valkey, command_timeout).await?;
            }
        }
    }
    let _ = client.quit().await;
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
    use fred::types::{Key, Map as ReplyMap, Value as Reply};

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
                "SELECT{},{},{}\nFROM t{};",
                gap(6),
                gap(6),
                gap(10),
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
        assert_eq!(dollar_tag(&['$', '1', '$'], 0), None);
        assert_eq!(dollar_tag(&['$', '$'], 0), Some("$$".to_string()));
    }

    #[test]
    fn postgres_statements_are_checked_before_they_run() {
        assert!(
            assert_postgres_statement_allowed("COPY t TO PROGRAM 'rm -rf /'")
                .is_err_and(|e| e.starts_with("COPY ... PROGRAM is blocked"))
        );
        assert!(assert_postgres_statement_allowed("SELECT pg_read_file('/etc/passwd')").is_err());
        // Adversarial comment, escape-string, dollar-quote, and double-quoted identifier bypass attempts.
        for blocked in [
            r#"COPY "User" TO /*x*/ '/tmp/pwn'"#,
            r#"COPY "User" TO E'/tmp/pwn'"#,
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
