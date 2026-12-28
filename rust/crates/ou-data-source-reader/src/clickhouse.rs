//! Shared ClickHouse HTTP parameter escaping and lineage query helpers for the server and probe.

use serde_json::{Map, Value};

/// Maximum characters read from `system.tables.as_select` for regular view lineage (matching
/// BigQuery's 200,000-character limit).
pub const CLICKHOUSE_VIEW_DEFINITION_MAX_CHARS: usize = 200_000;

/// Escapes a parameter value for ClickHouse HTTP `param_<name>=...` query parameters.
///
/// ClickHouse parses HTTP query parameter values in its TabSeparated/Escaped format, so
/// backslashes, tabs, line feeds, carriage returns and NUL bytes must be escaped; otherwise
/// patterns like `\bfoo\b`, literal values like `C:\temp`, or trailing backslashes like `a\` are
/// misinterpreted or fail with `CANNOT_PARSE_ESCAPE_SEQUENCE`.
pub fn escape_clickhouse_param(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '\t' => out.push_str(r"\t"),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\0' => out.push_str(r"\0"),
            other => out.push(other),
        }
    }
    out
}

/// Builds the `system.tables` query for regular ClickHouse view definitions using `as_select`
/// (which omits the doubled column-list header of `create_table_query`), reading up to
/// [`CLICKHOUSE_VIEW_DEFINITION_MAX_CHARS`] characters and flagging any truncated definitions.
pub fn clickhouse_view_definitions_sql(filter_sql: &str, limit: usize) -> String {
    format!(
        "SELECT database, name,
                substringUTF8(as_select, 1, {CLICKHOUSE_VIEW_DEFINITION_MAX_CHARS}) AS definition,
                lengthUTF8(as_select) > {CLICKHOUSE_VIEW_DEFINITION_MAX_CHARS} AS is_truncated
         FROM system.tables
         WHERE {filter_sql} AND engine = 'View'
         LIMIT {limit}"
    )
}

/// Builds the `system.query_log` `INSERT ... SELECT` lineage query.
///
/// Groups by `(normalized_query_hash, tables, current_database)` and aliases `tables` as
/// `query_tables` so ClickHouse neither hits `ILLEGAL_AGGREGATION` (code 184) against
/// `WHERE length(tables) > 1` nor collapses distinct table pairs whose quoted identifiers share a
/// `normalized_query_hash`.
pub fn clickhouse_insert_lineage_sql(lookback_in_seconds: u64, limit: usize) -> String {
    format!(
        "SELECT argMax(substring(query, 1, 2000), event_time) AS query_text,
                tables AS query_tables, current_database, argMax(user, event_time) AS seen_by,
                dateDiff('second', max(event_time), now()) AS seconds_since_seen
         FROM system.query_log
         WHERE event_date >= toDate(now() - INTERVAL {lookback_in_seconds} SECOND)
           AND event_time > now() - INTERVAL {lookback_in_seconds} SECOND
           AND type = 'QueryFinish' AND query_kind = 'Insert' AND length(tables) > 1
         GROUP BY normalized_query_hash, tables, current_database
         ORDER BY seconds_since_seen
         LIMIT {limit}"
    )
}

/// Whether a row from [`clickhouse_view_definitions_sql`] had its `as_select` truncated past
/// [`CLICKHOUSE_VIEW_DEFINITION_MAX_CHARS`].
pub fn is_clickhouse_view_definition_truncated(row: &Map<String, Value>) -> bool {
    match row.get("is_truncated") {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(num)) => num.as_u64().is_some_and(|n| n > 0),
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true"),
        _ => false,
    }
}

/// Returns the `SELECT` query portion of a ClickHouse view definition.
///
/// `system.tables.as_select` is already a `SELECT`/`WITH` query and is returned verbatim so column
/// aliases like `SELECT 1 AS a FROM t` are never stripped at `AS`. Legacy `CREATE VIEW ... AS ...`
/// definitions still strip up to the first `AS`.
pub fn clickhouse_view_definition_sql(definition: &str) -> &str {
    let trimmed = definition.trim_start();
    let starts_with_create = trimmed
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("CREATE"))
        && trimmed
            .as_bytes()
            .get(6)
            .is_some_and(u8::is_ascii_whitespace);
    if !starts_with_create {
        return trimmed;
    }
    let bytes = trimmed.as_bytes();
    let mut i = 6;
    while i + 3 <= bytes.len() {
        let before_ok = !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_';
        if before_ok
            && bytes[i..i + 2].eq_ignore_ascii_case(b"AS")
            && bytes[i + 2].is_ascii_whitespace()
        {
            return trimmed[i + 2..].trim_start();
        }
        i += 1;
    }
    trimmed
}

/// Parses a `CREATE MATERIALIZED VIEW db.view [ON CLUSTER ...] TO db.table` target
/// (`readMaterializedViewTarget`).
pub fn read_clickhouse_materialized_view_target(
    definition: &str,
    view_database: &str,
) -> Option<(String, String)> {
    let rest = skip_keyword(definition.trim_start(), "CREATE")?;
    let rest = skip_keyword(rest, "MATERIALIZED")?;
    let rest = skip_keyword(rest, "VIEW")?;
    let view_name = take_qualified_name(rest);
    if view_name.is_empty() {
        return None;
    }
    let mut rest = rest[view_name.len()..].trim_start();
    if let Some(after_on) = skip_keyword(rest, "ON") {
        if let Some(after_cluster) = skip_keyword(after_on, "CLUSTER") {
            let cluster_end = after_cluster
                .find(char::is_whitespace)
                .unwrap_or(after_cluster.len());
            rest = after_cluster[cluster_end..].trim_start();
        }
    }
    let after_to = skip_keyword(rest, "TO")?;
    let target = take_qualified_name(after_to);
    read_clickhouse_name(target, view_database)
}

/// Parses an `INSERT INTO [TABLE] db.table ...` target (`readInsertTarget`).
pub fn read_clickhouse_insert_target(
    query: &str,
    current_database: &str,
) -> Option<(String, String)> {
    let rest = skip_keyword(query.trim_start(), "INSERT")?;
    let rest = skip_keyword(rest, "INTO")?;
    let rest = skip_keyword(rest, "TABLE").unwrap_or(rest);
    let target = take_qualified_name(rest);
    read_clickhouse_name(target, current_database)
}

/// Parses `"db.table"`, `` "`db`.`table`" ``, or `"table"` relative to `current_database`.
pub fn read_clickhouse_name(value: &str, current_database: &str) -> Option<(String, String)> {
    let parts = split_clickhouse_parts(value);
    match parts.len() {
        1 if !current_database.is_empty() => Some((
            current_database.to_string(),
            unquote_clickhouse_name(&parts[0]),
        )),
        2 => Some((
            unquote_clickhouse_name(&parts[0]),
            unquote_clickhouse_name(&parts[1]),
        )),
        _ => None,
    }
}

fn unquote_clickhouse_name(part: &str) -> String {
    let trimmed = part.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('`') && trimmed.ends_with('`'))
            || (trimmed.starts_with('"') && trimmed.ends_with('"')))
    {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    trimmed.to_string()
}

fn split_clickhouse_parts(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == '.') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        if matches!(chars[i], '`' | '"') {
            let quote = chars[i];
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            parts.push(chars[start..i].iter().collect());
        } else if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '_' | '$'))
            {
                i += 1;
            }
            parts.push(chars[start..i].iter().collect());
        } else {
            break;
        }
    }
    parts
}

fn skip_keyword<'a>(input: &'a str, keyword: &str) -> Option<&'a str> {
    let trimmed = input.trim_start();
    let prefix = trimmed.get(..keyword.len())?;
    if !prefix.eq_ignore_ascii_case(keyword) {
        return None;
    }
    let after = &trimmed[keyword.len()..];
    if after.is_empty() || after.starts_with(char::is_whitespace) {
        Some(after.trim_start())
    } else {
        None
    }
}

fn take_qualified_name(input: &str) -> &str {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut count = 0;
    while i < bytes.len() && count < 2 {
        let start_i = i;
        if matches!(bytes[i], b'`' | b'"') {
            let quote = bytes[i];
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'$'))
            {
                i += 1;
            }
        } else {
            break;
        }
        if i == start_i {
            break;
        }
        count += 1;
        let saved = i;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        } else {
            i = saved;
            break;
        }
    }
    &input[..i]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn escapes_clickhouse_http_query_parameters() {
        assert_eq!(escape_clickhouse_param(r"\bfoo\b"), r"\\bfoo\\b");
        assert_eq!(escape_clickhouse_param(r"C:\temp"), r"C:\\temp");
        assert_eq!(escape_clickhouse_param(r"^C:\\temp$"), r"^C:\\\\temp$");
        assert_eq!(escape_clickhouse_param(r"a\"), r"a\\");
        assert_eq!(escape_clickhouse_param("a\tb\nc\rd\0e"), r"a\tb\nc\rd\0e");
    }

    #[test]
    fn insert_lineage_sql_aliases_tables_as_query_tables() {
        let sql = clickhouse_insert_lineage_sql(3600, 5000);
        assert!(sql.contains("tables AS query_tables"), "{sql}");
        assert!(
            sql.contains("GROUP BY normalized_query_hash, tables, current_database"),
            "{sql}"
        );
        assert!(!sql.contains("any(tables) AS tables"), "{sql}");
        assert!(sql.contains("AND length(tables) > 1"), "{sql}");
    }

    #[test]
    fn view_definition_sql_keeps_as_select_intact_and_strips_create_header() {
        assert_eq!(
            clickhouse_view_definition_sql("SELECT '--' AS s, id FROM shop.orders"),
            "SELECT '--' AS s, id FROM shop.orders"
        );
        assert_eq!(
            clickhouse_view_definition_sql("CREATE VIEW shop.v AS SELECT 1 AS x FROM shop.orders"),
            "SELECT 1 AS x FROM shop.orders"
        );
        let cut_row = json!({ "is_truncated": 1 })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(is_clickhouse_view_definition_truncated(&cut_row));
    }
}
