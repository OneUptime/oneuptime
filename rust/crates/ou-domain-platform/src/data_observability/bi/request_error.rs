//! A BI tool's answer that was an error (Node's `Bi/BiRequestError.ts` and `Bi/BiReadState.ts`,
//! at `9d77202ce4e`): its message names the tool and the status, and the status is kept, so a
//! reader can tell a refusal (401, 403), a thing gone (404) and a limit (429) apart - with how
//! long the tool asked to wait before the next request, where it said (`Retry-After`).

use chrono::{Datelike, NaiveDate, TimeZone, Utc};
use serde_json::Value;
use std::fmt;

/// The least a `Retry-After` header that is read waits (`DEFAULT_RETRY_AFTER_MIN_MS`): 1 second.
const DEFAULT_RETRY_AFTER_MIN_MS: i64 = 1_000;
/// The most a `Retry-After` header that is read waits (`DEFAULT_RETRY_AFTER_MAX_MS`): 1 hour.
const DEFAULT_RETRY_AFTER_MAX_MS: i64 = 60 * 60 * 1000;
/// How far ahead an RFC 850 date's two-digit year may land (RFC 9110 section 5.6.7).
const TWO_DIGIT_YEAR_LOOKAHEAD_YEARS: i32 = 50;

/// A BI tool's answer that was an error (`BiRequestError`), or a request that got none (Node's
/// plain `Error`: the tool could not be reached, or its answer could not be read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiRequestError {
    /// What went wrong, naming the tool and the status: "Power BI answered 403: Forbidden".
    pub message: String,
    /// The answer's status; none for a request that got no answer.
    pub status_code: Option<u16>,
    /// The wait the answer's `Retry-After` asked for; none when it named none.
    pub retry_after_ms: Option<u64>,
}

impl BiRequestError {
    /// An answer of `status_code`, saying `message`.
    pub fn answered(
        message: impl Into<String>,
        status_code: u16,
        retry_after_ms: Option<u64>,
    ) -> Self {
        Self {
            message: message.into(),
            status_code: Some(status_code),
            retry_after_ms,
        }
    }

    /// A request that got no answer, saying why.
    pub fn unanswered(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status_code: None,
            retry_after_ms: None,
        }
    }

    /// Whether the tool asked for fewer requests (429).
    pub fn is_too_many_requests(&self) -> bool {
        self.status_code == Some(429)
    }
}

impl fmt::Display for BiRequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BiRequestError {}

/// Why reading a BI tool failed: a plain message, or a read that has nothing to show yet but kept
/// scans still running so the next read picks them up (`BiReadKeptStateError`).
#[derive(Debug, Clone, PartialEq)]
pub enum BiToolReadError {
    /// A failure with no state to keep.
    Message(String),
    /// A failure whose Power BI `readState` must still be saved (`BiReadKeptStateError`).
    KeptState {
        /// Why it failed.
        message: String,
        /// The Power BI reader's state to keep, if any.
        read_state: Option<Value>,
    },
}

impl BiToolReadError {
    /// The error's message.
    pub fn message(&self) -> &str {
        match self {
            Self::Message(message) | Self::KeptState { message, .. } => message,
        }
    }
}

impl From<String> for BiToolReadError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<BiRequestError> for BiToolReadError {
    fn from(error: BiRequestError) -> Self {
        Self::Message(error.message)
    }
}

impl fmt::Display for BiToolReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for BiToolReadError {}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

const SHORT_DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const LONG_DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

fn month_number(month: &str) -> Option<u32> {
    MONTHS
        .iter()
        .position(|&m| m == month)
        .map(|idx| (idx + 1) as u32)
}

fn parse_two_digits(s: &str) -> Option<u32> {
    if s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit()) {
        s.parse().ok()
    } else {
        None
    }
}

fn parse_four_digits(s: &str) -> Option<i32> {
    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) {
        s.parse().ok()
    } else {
        None
    }
}

fn parse_time_of_day(s: &str) -> Option<(u32, u32, u32)> {
    let bytes = s.as_bytes();
    if bytes.len() != 8 || bytes[2] != b':' || bytes[5] != b':' {
        return None;
    }
    let hour = parse_two_digits(&s[0..2])?;
    let minute = parse_two_digits(&s[3..5])?;
    let second = parse_two_digits(&s[6..8])?;
    if hour <= 23 && minute <= 59 && second <= 60 {
        Some((hour, minute, second))
    } else {
        None
    }
}

fn to_utc_ms(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Option<i64> {
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let extra_second = if second == 60 { 1 } else { 0 };
    let base_second = if second == 60 { 59 } else { second };
    let dt = date.and_hms_opt(hour, minute, base_second)?;
    Some(Utc.from_utc_datetime(&dt).timestamp_millis() + extra_second * 1_000)
}

/// Parses an RFC 9110 section 5.6.7 HTTP-date (IMF-fixdate, RFC 850, or asctime) to UTC epoch
/// milliseconds (`RetryAfter.parseHttpDate`).
fn parse_http_date(value: &str, now_ms: i64) -> Option<i64> {
    if !value.is_ascii() {
        return None;
    }
    // IMF-fixdate: `Sun, 06 Nov 1994 08:49:37 GMT` (29 bytes)
    if value.len() == 29
        && value.ends_with(" GMT")
        && &value[3..5] == ", "
        && SHORT_DAYS.contains(&&value[0..3])
        && &value[7..8] == " "
        && &value[11..12] == " "
        && &value[16..17] == " "
    {
        let day = parse_two_digits(&value[5..7])?;
        let month = month_number(&value[8..11])?;
        let year = parse_four_digits(&value[12..16])?;
        let (hour, minute, second) = parse_time_of_day(&value[17..25])?;
        return to_utc_ms(year, month, day, hour, minute, second);
    }

    // RFC 850: `Sunday, 06-Nov-94 08:49:37 GMT`
    if let Some((day_name, rest)) = value.split_once(", ") {
        if LONG_DAYS.contains(&day_name)
            && rest.len() == 22
            && rest.ends_with(" GMT")
            && &rest[2..3] == "-"
            && &rest[6..7] == "-"
            && &rest[9..10] == " "
        {
            let day = parse_two_digits(&rest[0..2])?;
            let month = month_number(&rest[3..6])?;
            let two_digit_year = parse_two_digits(&rest[7..9])? as i32;
            let (hour, minute, second) = parse_time_of_day(&rest[10..18])?;
            let now_dt = chrono::DateTime::<Utc>::from_timestamp_millis(now_ms)?;
            let this_year = now_dt.year();
            let lookahead_date = NaiveDate::from_ymd_opt(
                this_year + TWO_DIGIT_YEAR_LOOKAHEAD_YEARS,
                now_dt.month(),
                now_dt.day(),
            )
            .or_else(|| {
                NaiveDate::from_ymd_opt(
                    this_year + TWO_DIGIT_YEAR_LOOKAHEAD_YEARS,
                    now_dt.month(),
                    28,
                )
            })?;
            let lookahead_ms = Utc
                .from_utc_datetime(&lookahead_date.and_time(now_dt.time()))
                .timestamp_millis();
            let mut year = this_year - (this_year % 100) + two_digit_year;
            let mut at_ms = to_utc_ms(year, month, day, hour, minute, second)?;
            if at_ms > lookahead_ms {
                year -= 100;
                at_ms = to_utc_ms(year, month, day, hour, minute, second)?;
            }
            return Some(at_ms);
        }
    }

    // asctime: `Sun Nov  6 08:49:37 1994` (24 bytes)
    if value.len() == 24
        && SHORT_DAYS.contains(&&value[0..3])
        && &value[3..4] == " "
        && &value[7..8] == " "
        && &value[10..11] == " "
        && &value[19..20] == " "
    {
        let month = month_number(&value[4..7])?;
        let day_str = &value[8..10];
        let day: u32 = if day_str.starts_with(' ') && day_str.as_bytes()[1].is_ascii_digit() {
            u32::from(day_str.as_bytes()[1] - b'0')
        } else {
            parse_two_digits(day_str)?
        };
        let (hour, minute, second) = parse_time_of_day(&value[11..19])?;
        let year = parse_four_digits(&value[20..24])?;
        return to_utc_ms(year, month, day, hour, minute, second);
    }

    None
}

/// Parses an RFC 9110 `Retry-After` header value (`RetryAfter.parseMs`) into milliseconds clamped
/// between 1 second and 1 hour.
pub fn parse_retry_after_ms(value: &str, now_ms: i64) -> Option<u64> {
    // SP and HTAB only, as RFC 9110 OWS allows.
    let trimmed = value.trim_matches(|c| c == ' ' || c == '\t');
    if trimmed.is_empty() {
        return None;
    }
    let wait_ms: i64 = if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let secs = trimmed.parse::<u64>().unwrap_or(u64::MAX);
        let millis = secs.saturating_mul(1_000);
        i64::try_from(millis).unwrap_or(i64::MAX)
    } else {
        let retry_at_ms = parse_http_date(trimmed, now_ms)?;
        retry_at_ms - now_ms
    };
    Some(wait_ms.clamp(DEFAULT_RETRY_AFTER_MIN_MS, DEFAULT_RETRY_AFTER_MAX_MS) as u64)
}
