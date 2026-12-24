//! The inserts ClickHouse refused, for OneUptime Health to say (#14998; the
//! Node release's `TelemetryInsertRefusals`, #12765).
//!
//! ClickHouse refuses an insert for a reason no retry gets past while it
//! lasts - a full disk (`243`), a read-only table (`242`), a Keeper out of
//! reach (`999`, `225`), a password it no longer takes (`516`, which
//! ClickHouse 26 answers over HTTP as `194`, #15665) - and the telemetry is
//! not saved until that is fixed. So each insert this client
//! makes tells such a refusal, of each table, to the sink a process
//! installs ([`install`]): the table, its code and when, at most every
//! [`RECORD_INTERVAL`] for each table and code. An insert into a table that
//! goes through again clears what this process told of it.
//!
//! Fire and forget: the sink never makes an insert wait, and nothing is
//! told while no sink is installed.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use parking_lot::Mutex;

use crate::client::{clickhouse_error_code_and_type, ClickHouseError};

/// The refusals OneUptime Health says, by the code ClickHouse gives each,
/// and each one's name as ClickHouse's log and errors say it
/// (`ClickhouseInsertRefusalCode`, `CLICKHOUSE_INSERT_REFUSAL_NAMES`), in
/// the order of what to look at first.
pub const INSERT_REFUSAL_CODES: [(&str, &str); 5] = [
    ("243", "NOT_ENOUGH_SPACE"),
    ("242", "TABLE_IS_READ_ONLY"),
    ("999", "KEEPER_EXCEPTION"),
    ("225", "NO_ZOOKEEPER"),
    ("516", "AUTHENTICATION_FAILED"),
];

/// What ClickHouse 26, which OneUptime ships, answers a password it does not
/// take with over HTTP (`REQUIRED_PASSWORD`), by basic auth and by
/// `X-ClickHouse-User` / `X-ClickHouse-Key` alike, where older releases
/// answered `516`. It is the same refusal, told as `516`: the Node release
/// read only `516`, and so never said it (#15665).
const REQUIRED_PASSWORD: &str = "194";

/// The refusal a password ClickHouse no longer takes is told as.
const AUTHENTICATION_FAILED: &str = "516";

/// What ClickHouse refuses an insert with for a value that it cannot read, or that its column
/// does not hold.
const UNREADABLE_VALUE_CODES: [&str; 16] = [
    "6",   // CANNOT_PARSE_TEXT
    "26",  // CANNOT_PARSE_QUOTED_STRING
    "27",  // CANNOT_PARSE_INPUT_ASSERTION_FAILED
    "38",  // CANNOT_PARSE_DATE
    "41",  // CANNOT_PARSE_DATETIME
    "53",  // TYPE_MISMATCH
    "69",  // ARGUMENT_OUT_OF_BOUND
    "70",  // CANNOT_CONVERT_TYPE
    "72",  // CANNOT_PARSE_NUMBER
    "117", // INCORRECT_DATA
    "130", // CANNOT_READ_ARRAY_FROM_TEXT
    "131", // TOO_LARGE_STRING_SIZE
    "321", // VALUE_IS_OUT_OF_RANGE_OF_DATA_TYPE
    "349", // CANNOT_INSERT_NULL_IN_ORDINARY_COLUMN
    "407", // DECIMAL_OVERFLOW
    "467", // CANNOT_PARSE_BOOL
];

/// A value for which ClickHouse refuses a row, each time it is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnreadableValue<'a> {
    /// Its column, where ClickHouse names it.
    pub column: Option<&'a str>,
}

/// The value ClickHouse refused an insert for, where `error` is about one.
pub fn unreadable_value(error: &ClickHouseError) -> Option<UnreadableValue<'_>> {
    let ClickHouseError::Http(said) = error else {
        return None;
    };
    let (code, _) = clickhouse_error_code_and_type(said)?;
    if !UNREADABLE_VALUE_CODES.contains(&code) {
        return None;
    }
    let (_, named) = said
        .split_once("(while reading the value of key ")
        .unwrap_or_default();
    let column = named.split_once(')').map(|(column, _)| column);
    Some(UnreadableValue { column })
}

/// A table's refusal is told at most this often, however many of its
/// inserts are refused (`RECORD_INTERVAL_MS`).
pub const RECORD_INTERVAL: Duration = Duration::from_secs(10);

/// Where the refusals go: Valkey, for every process's OneUptime Health.
pub trait InsertRefusalSink: Send + Sync {
    /// ClickHouse refused an insert into `table`, with `code`, at `at`.
    fn refused(&self, table: &str, code: &'static str, at: DateTime<Utc>);
    /// An insert into `table`, which this process told was refused, went
    /// through.
    fn cleared(&self, table: &str);
}

/// What this process told, so it tells each refusal at most every
/// [`RECORD_INTERVAL`] and clears only the tables it marked.
#[derive(Default)]
struct Told {
    last_told_ms: HashMap<(String, &'static str), i64>,
    marked: HashSet<String>,
}

static SINK: OnceLock<Arc<dyn InsertRefusalSink>> = OnceLock::new();
static TOLD: OnceLock<Mutex<Told>> = OnceLock::new();

fn told() -> &'static Mutex<Told> {
    TOLD.get_or_init(|| Mutex::new(Told::default()))
}

/// Tells `sink` of the inserts this process's WAL sees refused, from now
/// on. The first install stands.
pub fn install(sink: Arc<dyn InsertRefusalSink>) {
    let _ = SINK.set(sink);
}

/// The refusal an insert's error is, by the code of ClickHouse's answer as
/// Node's client reads it (`Code: 243. DB::Exception: … (NOT_ENOUGH_SPACE)`),
/// or `None` for any other error (`getClickhouseInsertRefusalCode`).
pub fn refusal_code(err: &ClickHouseError) -> Option<&'static str> {
    let ClickHouseError::Http(body) = err else {
        return None;
    };
    let (code, _) = clickhouse_error_code_and_type(body)?;
    let code = if code == REQUIRED_PASSWORD {
        AUTHENTICATION_FAILED
    } else {
        code
    };
    INSERT_REFUSAL_CODES
        .iter()
        .find(|(known, _)| *known == code)
        .map(|(known, _)| *known)
}

/// A table's name as ClickHouse gives it (`readClickhouseTableName`).
fn table_name(table: &str) -> Option<&str> {
    let table = table.trim();
    let is_name = !table.is_empty()
        && table.len() <= 200
        && table
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'));
    is_name.then_some(table)
}

/// An insert into `table` ClickHouse failed with `err`, at `now`: told when
/// it is a refusal OneUptime Health says, and none of the same was told in
/// the last [`RECORD_INTERVAL`]; any other error does nothing.
pub fn record_at(table: &str, err: &ClickHouseError, now: DateTime<Utc>) {
    let (Some(code), Some(table), Some(sink)) = (refusal_code(err), table_name(table), SINK.get())
    else {
        return;
    };
    let now_ms = now.timestamp_millis();
    let interval_ms = i64::try_from(RECORD_INTERVAL.as_millis()).unwrap_or(i64::MAX);
    {
        let mut told = told().lock();
        let key = (table.to_string(), code);
        if told
            .last_told_ms
            .get(&key)
            .is_some_and(|last| now_ms.saturating_sub(*last) < interval_ms)
        {
            return;
        }
        told.last_told_ms.insert(key, now_ms);
        told.marked.insert(table.to_string());
    }
    sink.refused(table, code, now);
}

/// [`record_at`], now.
pub fn record(table: &str, err: &ClickHouseError) {
    record_at(table, err, Utc::now());
}

/// An insert into `table` went through: what this process told of it is
/// cleared; a table it did not mark costs nothing.
pub fn clear(table: &str) {
    let Some(sink) = SINK.get() else {
        return;
    };
    {
        let mut told = told().lock();
        if !told.marked.remove(table) {
            return;
        }
        told.last_told_ms.retain(|(marked, _), _| marked != table);
    }
    sink.cleared(table);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_read_by_the_code_clickhouse_gives() {
        let refused = ClickHouseError::Http(
            "HTTP 507: Code: 243. DB::Exception: Cannot reserve 1.00 MiB, not enough space. (NOT_ENOUGH_SPACE)".to_string(),
        );
        assert_eq!(refusal_code(&refused), Some("243"));
        let read_only = ClickHouseError::Http(
            "HTTP 500: Code: 242. DB::Exception: Table is in readonly mode. (TABLE_IS_READ_ONLY)"
                .to_string(),
        );
        assert_eq!(refusal_code(&read_only), Some("242"));
        let other = ClickHouseError::Http(
            "HTTP 400: Code: 27. DB::Exception: Cannot parse input. (CANNOT_PARSE_INPUT_ASSERTION_FAILED)"
                .to_string(),
        );
        assert_eq!(refusal_code(&other), None);
        // A password ClickHouse does not take, whichever code it answers it with.
        let required_password = ClickHouseError::Http(
            "insert HTTP 401 Unauthorized: Code: 194. DB::Exception: default: Authentication failed: password is incorrect, or there is no user with such name. (REQUIRED_PASSWORD)"
                .to_string(),
        );
        assert_eq!(refusal_code(&required_password), Some("516"));
        let authentication_failed = ClickHouseError::Http(
            "HTTP 403: Code: 516. DB::Exception: default: Authentication failed. (AUTHENTICATION_FAILED)"
                .to_string(),
        );
        assert_eq!(refusal_code(&authentication_failed), Some("516"));
        assert_eq!(
            refusal_code(&ClickHouseError::Protocol("closed".to_string())),
            None
        );
        assert_eq!(
            table_name("oneuptime.LogItemV3Local"),
            Some("oneuptime.LogItemV3Local")
        );
        assert_eq!(table_name("bad table;"), None);
    }

    #[test]
    fn a_value_clickhouse_does_not_read_is_told_with_its_column() {
        let said = |answer: &str| ClickHouseError::Http(format!("insert HTTP 400: {answer}"));
        let time = said(
            "Code: 41. DB::Exception: Cannot read DateTime: unexpected word: (while reading the value of key time): (at row 1)\n: While executing WaitForAsyncInsert. (CANNOT_PARSE_DATETIME) (version 26.7.38.18 (official build))",
        );
        let column = Some("time");
        assert_eq!(unreadable_value(&time), Some(UnreadableValue { column }));
        let unnamed = said(
            "Code: 27. DB::Exception: Cannot parse input: expected ',' before: '.5}': (at row 1)\n: While executing WaitForAsyncInsert. (CANNOT_PARSE_INPUT_ASSERTION_FAILED) (version 26.7.38.18 (official build))",
        );
        let column = None;
        assert_eq!(unreadable_value(&unnamed), Some(UnreadableValue { column }));
        for other in [
            said("Code: 243. DB::Exception: Cannot reserve 1.00 MiB, not enough space. (NOT_ENOUGH_SPACE)"),
            said("Code: 252. DB::Exception: Too many parts (300). (TOO_MANY_PARTS)"),
            said("nothing"),
            ClickHouseError::Away("connection refused".to_string()),
        ] {
            assert_eq!(unreadable_value(&other), None, "{other:?}");
        }
    }

    #[derive(Default)]
    struct CapturingSink {
        refused: Mutex<Vec<(String, &'static str, DateTime<Utc>)>>,
        cleared: Mutex<Vec<String>>,
    }

    impl InsertRefusalSink for CapturingSink {
        fn refused(&self, table: &str, code: &'static str, at: DateTime<Utc>) {
            self.refused.lock().push((table.to_string(), code, at));
        }

        fn cleared(&self, table: &str) {
            self.cleared.lock().push(table.to_string());
        }
    }

    #[test]
    fn installed_sink_throttles_refusals_and_clears_marked_tables() {
        let sink = Arc::new(CapturingSink::default());
        install(Arc::clone(&sink) as Arc<dyn InsertRefusalSink>);

        let t0 = DateTime::from_timestamp(1_760_000_000, 0).unwrap_or_else(Utc::now);
        let disk_full = ClickHouseError::Http(
            "HTTP 507: Code: 243. DB::Exception: no space (NOT_ENOUGH_SPACE)".to_string(),
        );
        let parse_err = ClickHouseError::Http(
            "HTTP 400: Code: 27. DB::Exception: bad row (CANNOT_PARSE_INPUT_ASSERTION_FAILED)"
                .to_string(),
        );

        // Non-refusal error and invalid table name are ignored.
        record_at("LogItemV3", &parse_err, t0);
        record_at("bad table;", &disk_full, t0);
        assert!(sink.refused.lock().is_empty());

        // First refusal is recorded; a repeat within RECORD_INTERVAL is throttled.
        record_at("LogItemV3", &disk_full, t0);
        record_at("LogItemV3", &disk_full, t0 + chrono::Duration::seconds(5));
        assert_eq!(sink.refused.lock().len(), 1);

        // After RECORD_INTERVAL elapses, the refusal is reported again.
        let t_later = t0 + chrono::Duration::seconds(11);
        record_at("LogItemV3", &disk_full, t_later);
        assert_eq!(sink.refused.lock().len(), 2);

        // Clearing an unmarked table does nothing; clearing a marked table notifies the sink
        // and resets throttling so a subsequent refusal reports immediately.
        clear("NeverMarkedTable");
        assert!(sink.cleared.lock().is_empty());

        clear("LogItemV3");
        assert_eq!(*sink.cleared.lock(), vec!["LogItemV3".to_string()]);

        record_at(
            "LogItemV3",
            &disk_full,
            t_later + chrono::Duration::seconds(1),
        );
        assert_eq!(sink.refused.lock().len(), 3);

        // `record` uses current time for a distinct table.
        record("SpanItemV3", &disk_full);
        assert_eq!(sink.refused.lock().len(), 4);
        assert_eq!(sink.refused.lock()[3].0, "SpanItemV3");
    }
}
