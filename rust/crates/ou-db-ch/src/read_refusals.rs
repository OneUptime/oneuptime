//! What a read ClickHouse did not finish is told as (Node's
//! `ClickhouseReadResult.toReadError`): stopped at its time limit, refused
//! for its size (#12263) or for a pattern in it, or sent to a ClickHouse that
//! does not answer (#12798).
//!
//! Each is a sentence for whoever asked for the read, which says what to
//! change. ClickHouse's own words, which name its tables and its version, go
//! to the log.

use reqwest::header::HeaderMap;
use serde_json::Value;

use crate::client::{clickhouse_error_code_and_type, ClickHouseError};

/// What a read is told while ClickHouse does not answer at all: it is
/// stopped, restarting or gone from the network.
pub const CLICKHOUSE_AWAY_MESSAGE: &str =
    "Telemetry storage is not answering right now. Try again in a few seconds.";

/// After how many seconds to try such a read again, for its `Retry-After`.
pub const CLICKHOUSE_AWAY_RETRY_AFTER_SECONDS: u32 = 10;

const NARROW_THE_READ: &str = "Try a shorter time range or more specific filters.";

const UNREADABLE_PATTERN: &str =
    "Telemetry storage cannot read a pattern of this query: it is too \
     large, or has something in it that it does not know. Use a shorter or simpler one.";

/// The limit a read was refused at: by ClickHouse, or by OneUptime for what it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadLimit {
    /// The rows it reads (`max_rows_to_read`).
    Rows,
    /// The bytes it reads (`max_bytes_to_read`).
    Bytes,
    /// What it answers (`max_result_rows`, `max_result_bytes`).
    Answer,
}

impl ReadLimit {
    /// The limit ClickHouse says in `body` that a read is over, if it does.
    fn of(body: &str) -> Option<Self> {
        match clickhouse_error_code_and_type(body)? {
            ("158", _) | (_, "TOO_MANY_ROWS") => Some(Self::Rows),
            ("307", _) | (_, "TOO_MANY_BYTES") => Some(Self::Bytes),
            ("396", _) | (_, "TOO_MANY_ROWS_OR_BYTES") => Some(Self::Answer),
            _ => None,
        }
    }

    /// What a read is told that OneUptime stopped at this limit.
    pub(crate) fn refused(self) -> ClickHouseError {
        ClickHouseError::TooLarge {
            limit: self,
            message: self.message(ReadBounds::default()),
        }
    }

    fn message(self, bounds: ReadBounds) -> String {
        let too_much = |much: String| {
            format!("This query would read {much}, more than one query may read. {NARROW_THE_READ}")
        };
        match (self, bounds) {
            (
                Self::Rows,
                ReadBounds {
                    rows: Some(rows), ..
                },
            ) => too_much(format!("more than {}", rows_in_words(rows))),
            (
                Self::Bytes,
                ReadBounds {
                    bytes: Some(bytes), ..
                },
            ) => too_much(format!("more than {} of data", bytes_in_words(bytes))),
            (Self::Rows, _) => {
                format!(
                    "This query would read more rows than one query may read. {NARROW_THE_READ}"
                )
            }
            (Self::Bytes, _) => {
                format!(
                    "This query would read more data than one query may read. {NARROW_THE_READ}"
                )
            }
            (Self::Answer, _) => {
                "This query's answer is larger than one query may return. Ask for \
                 fewer rows, or try a shorter time range or more specific filters."
                    .to_string()
            }
        }
    }
}

/// The limits a read runs under, where they are known.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ReadBounds {
    seconds: Option<u64>,
    rows: Option<u64>,
    bytes: Option<u64>,
}

impl ReadBounds {
    /// Those `sql` sets itself, which win, else the operator's `ceilings`
    /// (`CLICKHOUSE_READ_MAX_*`). 0 is no limit.
    pub(crate) fn of(sql: &str, ceilings: &[(&'static str, u64)]) -> Self {
        let bound = |setting: &str| {
            let limit = setting_in(sql, setting).or_else(|| {
                let ceiling = ceilings.iter().find(|(name, _)| *name == setting);
                ceiling.map(|(_, value)| *value)
            });
            limit.filter(|limit| *limit > 0)
        };
        Self {
            seconds: bound("max_execution_time"),
            rows: bound("max_rows_to_read"),
            bytes: bound("max_bytes_to_read"),
        }
    }

    /// Whether a read under these limits stopped at one of them with rows
    /// left to read (`read_overflow_mode = 'break'`), as the `headers` of its
    /// answer tell. They do where its rows are sorted or grouped: such an
    /// answer begins when all has been read.
    pub(crate) fn stopped(self, headers: &HeaderMap) -> bool {
        let summary: Option<Value> = headers
            .get("x-clickhouse-summary")
            .and_then(|summary| serde_json::from_slice(summary.as_bytes()).ok());
        let count =
            |name: &str| -> Option<u64> { summary.as_ref()?.get(name)?.as_str()?.parse().ok() };
        let read = count("read_rows");
        let is_over = |limit: Option<u64>, read: Option<u64>| limit.is_some() && read > limit;
        read < count("total_rows_to_read")
            && (is_over(self.rows, read) || is_over(self.bytes, count("read_bytes")))
    }

    /// `error`, with which a statement under these limits failed, as it is
    /// told: any other failure than those of this module as it is.
    pub(crate) fn told(self, error: ClickHouseError) -> ClickHouseError {
        match error {
            ClickHouseError::Timeout(said) => {
                tracing::warn!(error = %said, "a query of ClickHouse was stopped at its time limit");
                // Without a word of ClickHouse the client gave up, at a limit of its own.
                let seconds = clickhouse_error_code_and_type(&said).and(self.seconds);
                ClickHouseError::Timeout(time_limit_message(seconds))
            }
            ClickHouseError::Http(said) => match ReadLimit::of(&said) {
                Some(limit) => {
                    tracing::debug!(error = %said, "ClickHouse refused a read for its size");
                    ClickHouseError::TooLarge {
                        limit,
                        message: limit.message(self),
                    }
                }
                None if is_unreadable_pattern(&said) => {
                    tracing::debug!(error = %said, "ClickHouse refused a pattern of a read");
                    ClickHouseError::BadQuery(UNREADABLE_PATTERN.to_string())
                }
                None => ClickHouseError::Http(said),
            },
            other => other,
        }
    }
}

/// Whether ClickHouse says in `body` that it cannot compile a regular expression.
fn is_unreadable_pattern(body: &str) -> bool {
    matches!(
        clickhouse_error_code_and_type(body),
        Some(("427", _) | (_, "CANNOT_COMPILE_REGEXP"))
    )
}

fn time_limit_message(seconds: Option<u64>) -> String {
    let took = match seconds {
        Some(1) => "took longer than 1 second".to_string(),
        Some(seconds) => format!("took longer than {seconds} seconds"),
        None => "took too long".to_string(),
    };
    format!("This query {took} and was stopped before it finished. {NARROW_THE_READ}")
}

/// The last `setting = N` of `sql`, whose `SETTINGS` come at its end.
fn setting_in(sql: &str, setting: &str) -> Option<u64> {
    let after = &sql[sql.rfind(setting)? + setting.len()..];
    let value = after.trim_start().strip_prefix('=')?.trim_start();
    let digits = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    value[..digits].parse().ok()
}

/// The line that ClickHouse 25 and later write before an error, and after it,
/// where they had begun an answer when it came.
pub(crate) const EXCEPTION_MARKER: &str = "__exception__";

/// The error that ended `answer`, if one did once ClickHouse had begun it:
/// framed by [`EXCEPTION_MARKER`] or, before version 25, its last row or line.
pub(crate) fn error_at_the_end(answer: &str) -> Option<String> {
    let answer = answer.trim_end();
    if let Some(framed) = answer.strip_suffix(EXCEPTION_MARKER) {
        let (_, said) = framed.rsplit_once(EXCEPTION_MARKER)?;
        return Some(said.trim().to_string());
    }
    let last = answer.rsplit('\n').next()?;
    if last.starts_with("Code: ") && last.contains("DB::Exception: ") {
        return Some(last.to_string());
    }
    if !last.starts_with("{\"exception\":") {
        return None;
    }
    // A read may have a column of this name, such as the fingerprints of exceptions. An error
    // says its code.
    exception_of(&serde_json::from_str(last).ok()?).filter(|said| said.contains("Code: "))
}

/// The error ClickHouse wrote in the place of a row, if `row` is one.
pub(crate) fn exception_of(row: &Value) -> Option<String> {
    let only = row.as_object().filter(|row| row.len() == 1)?;
    let said = only.get("exception")?;
    let said = said
        .as_str()
        .map_or_else(|| said.to_string(), ToString::to_string);
    Some(said)
}

/// A request ClickHouse did not answer: it is away when it refused or dropped
/// the connection, or its host was not found.
pub(crate) fn no_answer(error: reqwest::Error) -> ClickHouseError {
    let is_away = error.is_connect()
        || !error.is_timeout()
            && std::iter::successors(std::error::Error::source(&error), |cause| cause.source())
                .any(is_dropped_connection);
    match ClickHouseError::from(error) {
        ClickHouseError::Http(said) | ClickHouseError::Timeout(said) if is_away => {
            ClickHouseError::Away(said)
        }
        other => other,
    }
}

fn is_dropped_connection(cause: &(dyn std::error::Error + 'static)) -> bool {
    use std::io::ErrorKind;
    let is_dropped = cause.downcast_ref::<std::io::Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
                | ErrorKind::UnexpectedEof
        )
    });
    // hyper's words for a connection closed with no answer on it.
    is_dropped || cause.to_string() == "connection closed before message completed"
}

/// `500 million rows`, `1.5 billion rows`, `2,500 rows`.
fn rows_in_words(rows: u64) -> String {
    for (size, word) in [(1_000_000_000, "billion"), (1_000_000, "million")] {
        if rows >= size {
            return format!("{} {word} rows", to_one_decimal(rows as f64 / size as f64));
        }
    }
    counted(rows, "row")
}

/// `10 GiB`, `1.5 MiB`, `500 bytes`, the unit on the line of its number.
fn bytes_in_words(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = None;
    for next in ["KiB", "MiB", "GiB", "TiB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = Some(next);
    }
    match unit {
        Some(unit) => format!("{}\u{a0}{unit}", to_one_decimal(value)),
        None => counted(bytes, "byte"),
    }
}

fn to_one_decimal(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// `1 row`, `2,500 rows`.
fn counted(count: u64, thing: &str) -> String {
    let digits = count.to_string();
    let mut written = String::with_capacity(digits.len() + digits.len() / 3);
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            written.push(',');
        }
        written.push(digit);
    }
    let plural = if count == 1 { "" } else { "s" };
    format!("{written} {thing}{plural}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{QueryGuardrailTier, QuerySettings};
    use reqwest::header::{HeaderName, HeaderValue};

    /// What a read of `sql` that ClickHouse answered `body` is told.
    fn told(sql: &str, ceilings: &[(&'static str, u64)], body: &str) -> ClickHouseError {
        ReadBounds::of(sql, ceilings).told(ClickHouseError::Http(body.to_string()))
    }

    #[test]
    fn a_read_that_stopped_at_its_budget_is_told_from_one_that_read_all() -> Result<(), String> {
        let sql = format!("SELECT 1{}", QuerySettings::suggestion().to_sql_clause());
        let budget = ReadBounds::of(&sql, &[]);
        for (rows, bytes, of_rows, has_stopped) in [
            (900_000, 1, 900_000, false),
            // It took granules a skip index told it to pass over for granules to read.
            (900_000, 1, 2_000_000, false),
            (1_003_520, 1, 2_000_000, true),
            // Its last block took it over the limit.
            (1_003_520, 1, 1_003_520, false),
            (500_000, 3_u64 << 30, 2_000_000, true),
        ] {
            let summary = format!(
                r#"{{"read_rows":"{rows}","read_bytes":"{bytes}","total_rows_to_read":"{of_rows}"}}"#
            );
            let value = HeaderValue::from_str(&summary).map_err(|error| error.to_string())?;
            let name = HeaderName::from_static("x-clickhouse-summary");
            let headers = HeaderMap::from_iter([(name, value)]);
            assert_eq!(budget.stopped(&headers), has_stopped, "{summary}");
            // Without a limit there is none to stop at, and a 0 of its own is none.
            let unlimited = "SELECT 1 SETTINGS max_bytes_to_read = 0, max_rows_to_read = 0";
            let ceilings = [("max_rows_to_read", 1), ("max_bytes_to_read", 1)];
            let unlimited = ReadBounds::of(unlimited, &ceilings);
            assert_eq!(unlimited, ReadBounds::default());
            assert!(!unlimited.stopped(&headers), "{summary}");
        }
        assert!(!budget.stopped(&HeaderMap::new()));
        Ok(())
    }

    #[test]
    fn a_read_refused_for_its_size_is_told_what_to_change() {
        let rows = "HTTP 500 Internal Server Error: Code: 158. DB::Exception: Limit for rows (controlled by 'max_rows_to_read' setting) exceeded, max rows: 500.00 million, current rows: 1.20 billion. (TOO_MANY_ROWS) (version 26.7.13.12 (official build))";
        let bytes = "HTTP 500 Internal Server Error: Code: 307. DB::Exception: Limit for (uncompressed) bytes to read exceeded, max bytes: 10.00 GiB, current bytes: 12.00 GiB. (TOO_MANY_BYTES) (version 26.7.13.12 (official build))";
        let answer = "HTTP 500 Internal Server Error: Code: 396. DB::Exception: Limit for result exceeded, max rows: 100.00 thousand, current rows: 131.07 thousand. (TOO_MANY_ROWS_OR_BYTES) (version 26.7.13.12 (official build))";
        let settings = QuerySettings::interactive().with_tier(QueryGuardrailTier::Interactive);
        let interactive = format!("SELECT 1{}", settings.to_sql_clause());
        let ceilings = [("max_rows_to_read", 2_500), ("max_bytes_to_read", 500)];

        for (sql, ceilings, body, limit, message) in [
            (
                interactive.as_str(),
                &ceilings[..],
                rows,
                ReadLimit::Rows,
                "This query would read more than 500 million rows, more than one query may read. Try a shorter time range or more specific filters.",
            ),
            (
                &interactive,
                &[],
                bytes,
                ReadLimit::Bytes,
                "This query would read more than 10\u{a0}GiB of data, more than one query may read. Try a shorter time range or more specific filters.",
            ),
            (
                "SELECT 1",
                &ceilings,
                rows,
                ReadLimit::Rows,
                "This query would read more than 2,500 rows, more than one query may read. Try a shorter time range or more specific filters.",
            ),
            (
                "SELECT 1",
                &ceilings,
                bytes,
                ReadLimit::Bytes,
                "This query would read more than 500 bytes of data, more than one query may read. Try a shorter time range or more specific filters.",
            ),
            (
                "SELECT 1",
                &[],
                rows,
                ReadLimit::Rows,
                "This query would read more rows than one query may read. Try a shorter time range or more specific filters.",
            ),
            (
                "SELECT 1",
                &[],
                bytes,
                ReadLimit::Bytes,
                "This query would read more data than one query may read. Try a shorter time range or more specific filters.",
            ),
            (
                &interactive,
                &[],
                answer,
                ReadLimit::Answer,
                "This query's answer is larger than one query may return. Ask for fewer rows, or try a shorter time range or more specific filters.",
            ),
        ] {
            let refusal = told(sql, ceilings, body);
            assert!(
                matches!(&refusal, ClickHouseError::TooLarge { limit: at, message: said }
                    if *at == limit && said == message),
                "{refusal:?}"
            );
        }

        // Another failure stays as ClickHouse told it.
        let unknown = "HTTP 404 Not Found: Code: 60. DB::Exception: Unknown table expression identifier 'max_rows_to_read'. (UNKNOWN_TABLE)";
        assert!(matches!(
            told(&interactive, &[], unknown),
            ClickHouseError::Http(said) if said == unknown
        ));
    }

    #[test]
    fn a_read_refused_for_a_pattern_is_told_so() {
        let body = "HTTP 400 Bad Request: Code: 427. DB::Exception: OptimizedRegularExpression: cannot compile re2: \\pL{600}, error: pattern too large - compile failed. Look at https://github.com/google/re2/wiki/Syntax for reference. (CANNOT_COMPILE_REGEXP) (version 26.8.80.15 (official build))";
        let refusal = told("SELECT 1", &[], body);
        assert!(
            matches!(&refusal, ClickHouseError::BadQuery(said) if said == UNREADABLE_PATTERN),
            "{refusal:?}"
        );
    }

    #[test]
    fn a_read_stopped_at_its_time_limit_names_the_seconds() {
        for (sql, message) in [
            (
                "SELECT 1 SETTINGS max_threads = 4, max_execution_time = 45, timeout_overflow_mode = 'throw'",
                "This query took longer than 45 seconds and was stopped before it finished. Try a shorter time range or more specific filters.",
            ),
            (
                "SELECT 1 SETTINGS max_execution_time=1",
                "This query took longer than 1 second and was stopped before it finished. Try a shorter time range or more specific filters.",
            ),
            (
                "SELECT 'max_execution_time'",
                "This query took too long and was stopped before it finished. Try a shorter time range or more specific filters.",
            ),
        ] {
            let stopped = ReadBounds::of(sql, &[]).told(ClickHouseError::Timeout(
                "HTTP 408 Request Timeout: Code: 159. DB::Exception: Timeout exceeded. (TIMEOUT_EXCEEDED)".to_string(),
            ));
            assert!(
                matches!(&stopped, ClickHouseError::Timeout(said) if said == message),
                "{stopped:?}"
            );
        }
        // The client gave up before ClickHouse did, so its limit was not reached.
        let given_up = ReadBounds::of("SELECT 1 SETTINGS max_execution_time = 600", &[]).told(
            ClickHouseError::Timeout("error sending request: operation timed out".to_string()),
        );
        assert!(
            matches!(&given_up, ClickHouseError::Timeout(said) if said
                == "This query took too long and was stopped before it finished. Try a shorter time range or more specific filters."),
            "{given_up:?}"
        );
    }

    #[test]
    fn an_error_is_found_at_the_end_of_an_answer_only() {
        let framed = "{\"a\":1}\n\r\n__exception__\r\nhgmeoetogglqprhu\r\nCode: 159. DB::Exception: Timeout exceeded: elapsed 1019.019 ms, maximum: 1000 ms. (TIMEOUT_EXCEEDED) (version 26.7.38.18 (official build))\n140 hgmeoetogglqprhu\r\n__exception__\r\n";
        let said = error_at_the_end(framed).unwrap_or_default();
        assert_eq!(
            clickhouse_error_code_and_type(&said),
            Some(("159", "TIMEOUT_EXCEEDED"))
        );
        let row = "{\"a\":1}\n{\"exception\": \"Code: 158. DB::Exception: Limit for rows. (TOO_MANY_ROWS)\"}\n";
        assert_eq!(
            error_at_the_end(row).as_deref(),
            Some("Code: 158. DB::Exception: Limit for rows. (TOO_MANY_ROWS)")
        );
        let line =
            "{\"a\":1}\nCode: 396. DB::Exception: Limit for result. (TOO_MANY_ROWS_OR_BYTES)\n";
        assert_eq!(
            error_at_the_end(line).as_deref(),
            Some("Code: 396. DB::Exception: Limit for result. (TOO_MANY_ROWS_OR_BYTES)")
        );

        // Logs that quote one are no errors, nor is what a read calls an exception itself.
        for whole in [
            "",
            "{\"exception\":\"13cf3f28f89d5a6064d0b697\"}\n",
            "{\"a\":1}\n",
            "{\"body\":\"__exception__\"}\n{\"body\":\"Code: 159. DB::Exception: x (TIMEOUT_EXCEEDED)\"}\n",
            "{\"exception\":\"a\",\"body\":\"b\"}\n",
        ] {
            assert_eq!(error_at_the_end(whole), None, "{whole}");
        }
    }

    #[test]
    fn amounts_are_written_in_words() {
        for (rows, words) in [
            (1, "1 row"),
            (999, "999 rows"),
            (1_234_567, "1.2 million rows"),
            (500_000_000, "500 million rows"),
            (1_500_000_000, "1.5 billion rows"),
        ] {
            assert_eq!(rows_in_words(rows), words);
        }
        for (bytes, words) in [
            (1, "1 byte"),
            (1_536, "1.5\u{a0}KiB"),
            (10 * 1024 * 1024 * 1024, "10\u{a0}GiB"),
            (3 * 1024_u64.pow(5), "3072\u{a0}TiB"),
        ] {
            assert_eq!(bytes_in_words(bytes), words);
        }
    }
}
