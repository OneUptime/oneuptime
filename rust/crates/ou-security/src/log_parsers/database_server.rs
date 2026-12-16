//! A database server's own log line: ClickHouse's or PostgreSQL's (`DatabaseServerLogLine.ts`).
//!
//! A database server writes down the queries it runs, with whatever its clients put in
//! them - a security tool's search for `${jndi:`, an application's `UNION ALL SELECT`. None of
//! it is a request the server served, so no parser reads such a line (issue #6419: the
//! server's version number read as the address an attack came from). A line is one only
//! when it starts the way the server starts every line it writes, or is one of its JSON
//! records holding nothing but the server's own fields; a container runtime's prefix is
//! read past.

use super::js::{js_len, js_trim_start};
use super::json::{parse, JsObject, JsValue};
use super::log_line::MAX_JSON_LINE_LENGTH;

const MAX_POSTGRES_PREFIX_LENGTH: usize = 160;

const MAX_CLICKHOUSE_QUERY_ID_LENGTH: usize = 256;

const CLICKHOUSE_LEVELS: [&str; 9] = [
    "Fatal",
    "Critical",
    "Error",
    "Warning",
    "Notice",
    "Information",
    "Debug",
    "Trace",
    "Test",
];

const POSTGRES_SEVERITIES: [&str; 19] = [
    "DEBUG",
    "DEBUG1",
    "DEBUG2",
    "DEBUG3",
    "DEBUG4",
    "DEBUG5",
    "LOG",
    "INFO",
    "NOTICE",
    "WARNING",
    "ERROR",
    "FATAL",
    "PANIC",
    "DETAIL",
    "HINT",
    "QUERY",
    "CONTEXT",
    "LOCATION",
    "STATEMENT",
];

const CLICKHOUSE_JSON_FIELDS: [&str; 10] = [
    "date_time_utc",
    "date_time",
    "thread_name",
    "thread_id",
    "level",
    "query_id",
    "logger_name",
    "message",
    "source_file",
    "source_line",
];

const POSTGRES_JSON_FIELDS: [&str; 29] = [
    "timestamp",
    "user",
    "dbname",
    "pid",
    "remote_host",
    "remote_port",
    "session_id",
    "line_num",
    "ps",
    "session_start",
    "vxid",
    "txid",
    "error_severity",
    "state_code",
    "message",
    "detail",
    "hint",
    "internal_query",
    "internal_position",
    "context",
    "statement",
    "cursor_position",
    "func_name",
    "file_name",
    "file_line_num",
    "application_name",
    "backend_type",
    "leader_pid",
    "query_id",
];

const CLOUDNATIVE_PG_FIELDS: [&str; 6] = ["level", "ts", "logger", "msg", "logging_pod", "record"];

const CLOUDNATIVE_PG_LOGGERS: [&str; 2] = ["postgres", "pgaudit"];

const POSTGRES_ZONE_NAMES: [&str; 49] = [
    "UTC", "GMT", "WET", "WEST", "BST", "IST", "CET", "CEST", "MET", "MEST", "EET", "EEST", "MSK",
    "SAST", "WAT", "CAT", "EAT", "PKT", "WIB", "WITA", "WIT", "ICT", "HKT", "SGT", "PHT", "PST",
    "PDT", "MST", "MDT", "CST", "CDT", "EST", "EDT", "AST", "ADT", "NST", "NDT", "AKST", "AKDT",
    "HST", "JST", "KST", "AWST", "ACST", "ACDT", "AEST", "AEDT", "NZST", "NZDT",
];

const NOT_IN_POSTGRES_PREFIX: &[u8] = b"\"'`${}<>\\?&;%";

fn byte_at(text: &str, index: usize) -> Option<u8> {
    text.as_bytes().get(index).copied()
}

fn is_digit_at(text: &str, index: usize) -> bool {
    byte_at(text, index).is_some_and(|byte| byte.is_ascii_digit())
}

fn is_word_character_at(text: &str, index: usize) -> bool {
    byte_at(text, index).is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn starts_with_at(text: &str, index: usize, prefix: &str) -> bool {
    text.as_bytes()
        .get(index..)
        .is_some_and(|rest| rest.starts_with(prefix.as_bytes()))
}

fn read_digits(text: &str, from: usize, count: usize) -> Option<usize> {
    (from..from + count)
        .all(|index| is_digit_at(text, index))
        .then_some(from + count)
}

fn read_some_digits(text: &str, from: usize, max: usize) -> Option<usize> {
    let mut index = from;

    while index - from < max && is_digit_at(text, index) {
        index += 1;
    }

    (index > from).then_some(index)
}

// The index past a "YYYY<sep>MM<sep>DD hh:mm:ss" at `from`.
fn read_date_time(text: &str, from: usize, separator: u8) -> Option<usize> {
    let parts = [
        (separator, 2),
        (separator, 2),
        (b' ', 2),
        (b':', 2),
        (b':', 2),
    ];
    let mut index = read_digits(text, from, 4)?;

    for (before, digits) in parts {
        if byte_at(text, index) != Some(before) {
            return None;
        }

        index = read_digits(text, index + 1, digits)?;
    }

    Some(index)
}

/// `skipContainerRuntimePrefix`: where the line itself starts, past a CRI prefix
/// (`2026-11-08T10:00:00.123456789Z stderr F `).
pub fn skip_container_runtime_prefix(text: &str) -> usize {
    if !is_digit_at(text, 0) || byte_at(text, 10) != Some(b'T') {
        return 0;
    }

    let Some(time_end) = text.find(' ') else {
        return 0;
    };

    if time_end > 40 {
        return 0;
    }

    let stream = text.as_bytes().get(time_end + 1..time_end + 8);

    if stream != Some(b"stdout ".as_slice()) && stream != Some(b"stderr ".as_slice()) {
        return 0;
    }

    let tag_start = time_end + 8;

    match byte_at(text, tag_start) {
        Some(b'F') | Some(b'P') if byte_at(text, tag_start + 1) == Some(b' ') => tag_start + 2,
        _ => 0,
    }
}

/// `isClickHouseServerLine`: `2026.11.08 10:00:00.123456 [ 1234 ] {query-id} <Error> logger: ...`.
pub fn is_clickhouse_server_line(text: &str, from: usize) -> bool {
    clickhouse_line(text, from).is_some()
}

fn clickhouse_line(text: &str, from: usize) -> Option<()> {
    let mut index = read_date_time(text, from, b'.')?;

    if byte_at(text, index) == Some(b'.') {
        index = read_some_digits(text, index + 1, 9)?;
    }

    if !starts_with_at(text, index, " [") {
        return None;
    }

    index += 2;

    while byte_at(text, index) == Some(b' ') {
        index += 1;
    }

    index = read_some_digits(text, index, 20)?;

    while byte_at(text, index) == Some(b' ') {
        index += 1;
    }

    if !starts_with_at(text, index, "] ") {
        return None;
    }

    index += 2;

    if byte_at(text, index) == Some(b'{') {
        let query_id_end = index + text.get(index..)?.find("} ")?;

        if query_id_end - index > MAX_CLICKHOUSE_QUERY_ID_LENGTH {
            return None;
        }

        index = query_id_end + 2;
    }

    if byte_at(text, index) != Some(b'<') {
        return None;
    }

    let level_end = index + text.get(index..)?.find("> ")?;

    if level_end - index > 16 {
        return None;
    }

    CLICKHOUSE_LEVELS
        .contains(&text.get(index + 1..level_end)?)
        .then_some(())
}

fn read_postgres_zone(text: &str, from: usize) -> Option<usize> {
    if matches!(byte_at(text, from), Some(b'+') | Some(b'-')) {
        let end = read_some_digits(text, from + 1, 4)?;

        return (!is_word_character_at(text, end)).then_some(end);
    }

    let mut end = from;

    while end - from < 4 && is_word_character_at(text, end) {
        end += 1;
    }

    if is_word_character_at(text, end) {
        return None;
    }

    POSTGRES_ZONE_NAMES
        .contains(&text.get(from..end)?)
        .then_some(end)
}

/// `isPostgresServerLine`: `2026-11-08 10:00:00.123 UTC [1234] ERROR:  ...`, whatever else
/// its `log_line_prefix` puts between the zone and the severity.
pub fn is_postgres_server_line(text: &str, from: usize) -> bool {
    postgres_line(text, from).is_some()
}

fn postgres_line(text: &str, from: usize) -> Option<()> {
    let mut index = read_date_time(text, from, b'-')?;

    if byte_at(text, index) == Some(b'.') {
        index = read_some_digits(text, index + 1, 6)?;
    }

    if byte_at(text, index) != Some(b' ') {
        return None;
    }

    index = read_postgres_zone(text, index + 1)?;

    let bytes = text.as_bytes();
    let mut prefix_end = bytes.len().min(index + MAX_POSTGRES_PREFIX_LENGTH);

    if let Some(offset) = bytes.get(index..prefix_end).and_then(|window| {
        window
            .iter()
            .position(|byte| NOT_IN_POSTGRES_PREFIX.contains(byte))
    }) {
        prefix_end = index + offset;
    }

    let prefix = &bytes[..prefix_end];
    let mut search_from = index;

    while let Some(found) = find_bytes(prefix, b":  ", search_from) {
        let mut word_start = found;

        while word_start > index
            && prefix
                .get(word_start - 1)
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            word_start -= 1;
        }

        if let Some(word) = text.get(word_start..found) {
            if POSTGRES_SEVERITIES.contains(&word) {
                return Some(());
            }
        }

        search_from = found + 1;
    }

    None
}

fn find_bytes(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|position| position + from)
}

fn holds_only_fields(record: &JsObject, allowed: &[&str], required: &[&str]) -> bool {
    required.iter().all(|field| record.contains_key(field))
        && record
            .keys()
            .iter()
            .all(|field| allowed.contains(&field.as_str()))
}

/// `isDatabaseServerJsonRecord`: every field one the server writes.
pub fn is_database_server_json_record(text: &str) -> bool {
    if !text.starts_with('{') || js_len(text) > MAX_JSON_LINE_LENGTH {
        return false;
    }

    if !text.contains("\"logger_name\"") && !text.contains("\"error_severity\"") {
        return false;
    }

    let Some(JsValue::Object(parsed)) = parse(text) else {
        return false;
    };

    if matches!(parsed.get("logger_name"), Some(JsValue::String(_)))
        && holds_only_fields(
            &parsed,
            &CLICKHOUSE_JSON_FIELDS,
            &["logger_name", "query_id", "thread_id", "source_file"],
        )
    {
        return true;
    }

    if matches!(parsed.get("error_severity"), Some(JsValue::String(_)))
        && holds_only_fields(
            &parsed,
            &POSTGRES_JSON_FIELDS,
            &["error_severity", "session_id", "backend_type"],
        )
    {
        return true;
    }

    let logger_is_postgres = matches!(
        parsed.get("logger"),
        Some(JsValue::String(logger)) if CLOUDNATIVE_PG_LOGGERS.contains(&logger.as_str())
    );
    let record_has_severity = matches!(
        parsed.get("record"),
        Some(JsValue::Object(record)) if matches!(record.get("error_severity"), Some(JsValue::String(_)))
    );

    logger_is_postgres
        && record_has_severity
        && holds_only_fields(&parsed, &CLOUDNATIVE_PG_FIELDS, &["logger", "record"])
}

/// `isDatabaseServerLogLine`: whether a log line is a database server's own.
pub fn is_database_server_log_line(body: &str) -> bool {
    let text = js_trim_start(body);

    if text.is_empty() {
        return false;
    }

    let from = skip_container_runtime_prefix(text);

    if byte_at(text, from) == Some(b'{') {
        return is_database_server_json_record(&text[from..]);
    }

    is_clickhouse_server_line(text, from) || is_postgres_server_line(text, from)
}
