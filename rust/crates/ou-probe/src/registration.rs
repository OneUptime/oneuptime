//! How a probe that cannot register keeps trying, and when it stops, as the Node probe's
//! `Register.registerProbe` and `RegistrationRetry` decide (#12959), and what `/status/ready`
//! says meanwhile and after, as its `ProbeReadiness` says it.
//!
//! A failed attempt is one of two things:
//!
//!   - A refusal: OneUptime answered 400, 401 or 403, and no retry changes that answer (a
//!     wrong ID or key, a registration key that does not match, registration turned off). The
//!     probe logs OneUptime's words and stops: only whoever runs it can fix what they name.
//!   - Anything else: no answer at all, a server error, a proxy's answer while OneUptime
//!     restarts, or a busy one (429). The probe tries again half a minute after the first
//!     failure, and about once a minute from then on, for as long as it takes; a busy answer's
//!     `Retry-After` is waited out when it asks for longer, to 15 minutes. So a probe that was
//!     started while OneUptime was away is registered before OneUptime calls it disconnected
//!     (`ComesBack::SOON` of `ou-workers`, #18698). The first two failures are warnings, while
//!     OneUptime may still be starting, and the later ones errors.
//!
//! Until the probe is registered, and while its last three heartbeats in a row failed,
//! `/status/ready` says it is not ready, and why.

use crate::client::ProbeClientError;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use parking_lot::Mutex;
use rand::Rng;
use std::sync::Arc;
use std::time::Duration;

/// The wait after the first failed attempt.
const FIRST_RETRY_WAIT_MS: u64 = 30 * 1000;

/// The failed attempts logged as warnings before they are errors: the first 90 seconds, while
/// OneUptime may still be starting or migrating.
const STARTUP_WARN_ATTEMPTS: u32 = 2;

/// The longest wait between two attempts, before its random part.
const MAX_RETRY_WAIT_MS: u64 = 60 * 1000;

/// The longest wait between two attempts while OneUptime does not answer: with its random part of
/// up to a fifth, which keeps probes that were started together from asking at one moment.
#[cfg(any(test, feature = "testkit"))]
pub const LONGEST_REGISTRATION_WAIT: Duration = Duration::from_millis(MAX_RETRY_WAIT_MS * 6 / 5);

/// The longest a busy answer's `Retry-After` holds the next attempt back.
const MAX_RETRY_AFTER_MS: i64 = 15 * 60 * 1000;

/// The shortest wait a `Retry-After` is read as (`RetryAfter`'s default).
const MIN_RETRY_AFTER_MS: i64 = 1000;

/// The answers that refuse the probe in a way no retry changes.
const REFUSAL_STATUS_CODES: [u16; 3] = [400, 401, 403];

/// The busy answer, whose `Retry-After` says when to ask again.
const BUSY_STATUS_CODE: u16 = 429;

/// The heartbeats in a row that fail before `/status/ready` says the probe is not ready.
const MAX_CONSECUTIVE_ALIVE_FAILURES: u32 = 3;

/// The refusal a failed attempt is, in the words the probe stops with, or `None` when a later
/// attempt may succeed (`RegistrationRetry.getRefusal`).
pub(crate) fn refusal(error: &ProbeClientError) -> Option<String> {
    let ProbeClientError::HttpStatus { status, stated, .. } = error else {
        return None;
    };
    if !REFUSAL_STATUS_CODES.contains(&status.as_u16()) {
        return None;
    }
    let code = status.as_u16();
    let said = match js_trim(stated) {
        "" => format!(
            "OneUptime answered HTTP {code} without saying why; a proxy between this probe and OneUptime may have answered instead"
        ),
        stated => format!("OneUptime answered (HTTP {code}): {stated}"),
    };
    Some(format!(
        "This probe stops: OneUptime refused its registration, and trying again would not change that. {said}"
    ))
}

/// How long to wait before the next attempt after `failed_attempts` in a row, at `now`:
/// [`shortest_wait`] and up to a fifth more, at random.
pub(crate) fn wait(failed_attempts: u32, error: &ProbeClientError, now: DateTime<Utc>) -> Duration {
    let wait = shortest_wait(failed_attempts, error, now);
    let at_most = (wait / 5).as_millis() as u64;
    wait + Duration::from_millis(rand::thread_rng().gen_range(0..=at_most))
}

/// [`wait`] without its random part (`RegistrationRetry.getWaitMs`): 30 seconds, then a minute. A
/// busy answer waits its `Retry-After` instead, when that is longer.
fn shortest_wait(failed_attempts: u32, error: &ProbeClientError, now: DateTime<Utc>) -> Duration {
    let doublings = failed_attempts.saturating_sub(1).min(30);
    let back_off_ms = FIRST_RETRY_WAIT_MS
        .saturating_mul(1 << doublings)
        .min(MAX_RETRY_WAIT_MS);
    let asked_ms = match error {
        ProbeClientError::HttpStatus {
            status,
            retry_after_value: Some(value),
            ..
        } if status.as_u16() == BUSY_STATUS_CODE => retry_after_ms(value, now),
        _ => None,
    };
    Duration::from_millis(back_off_ms.max(asked_ms.unwrap_or(0)))
}

/// What went wrong with an attempt, for the log (`RegistrationRetry.describeFailure`).
fn describe_failure(error: &ProbeClientError) -> String {
    match error {
        ProbeClientError::HttpStatus { status, stated, .. } => match js_trim(stated) {
            "" => format!("OneUptime answered HTTP {}", status.as_u16()),
            said => format!("OneUptime answered HTTP {}: {said}", status.as_u16()),
        },
        ProbeClientError::Transport(text)
        | ProbeClientError::NotDelivered(text)
        | ProbeClientError::Json(text)
        | ProbeClientError::Config(text) => text.clone(),
        ProbeClientError::Panicked(panicked) => panicked.to_string(),
    }
}

/// Whether a failure that may pass has gone on past the first minute and a half, and is
/// logged as an error rather than a warning (`RegistrationRetry.shouldLogAsError`).
pub(crate) fn should_log_as_error(failed_attempts: u32) -> bool {
    failed_attempts > STARTUP_WARN_ATTEMPTS
}

/// The line a failed attempt is logged with (`RegistrationRetry.describeRetry`): where the probe
/// registers (`url`, its ingest URL), what went wrong and when it tries again.
pub(crate) fn describe_retry(
    failed_attempts: u32,
    error: &ProbeClientError,
    wait: Duration,
    url: &str,
) -> String {
    format!(
        "Failed to register probe with OneUptime at {url} (attempt {failed_attempts}): {}. Trying again in {}: the probe keeps trying until OneUptime answers, and /status/ready says it is not registered until then.",
        describe_failure(error),
        describe_wait(wait)
    )
}

/// A wait in the words of the log: "30 seconds", "2 minutes" (`RegistrationRetry.describeWait`).
pub(crate) fn describe_wait(wait: Duration) -> String {
    let seconds = wait.as_millis().div_ceil(1000).max(1);
    if !seconds.is_multiple_of(60) {
        let unit = if seconds == 1 { "second" } else { "seconds" };
        return format!("{seconds} {unit}");
    }
    let minutes = seconds / 60;
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    format!("{minutes} {unit}")
}

/// `text` without the white space around it, as JavaScript's `String.prototype.trim` leaves it
/// out (`ou_config::js::trim`).
pub(crate) fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// The wait a `Retry-After` value asks for at `now`, in milliseconds held to 1 second through
/// 15 minutes, or `None` when it is neither delay-seconds nor an HTTP date once the spaces and
/// tabs around it are left out (`RetryAfter.parseMs`).
fn retry_after_ms(value: &str, now: DateTime<Utc>) -> Option<u64> {
    let text = value.trim_matches([' ', '\t']);
    if text.is_empty() {
        return None;
    }
    let wait_ms = if text.bytes().all(|byte| byte.is_ascii_digit()) {
        // More digits than a number holds are the ceiling.
        text.parse::<i64>()
            .map_or(i64::MAX, |seconds| seconds.saturating_mul(1000))
    } else {
        http_date_ms(text, now)? - now.timestamp_millis()
    };
    Some(
        wait_ms
            .clamp(MIN_RETRY_AFTER_MS, MAX_RETRY_AFTER_MS)
            .unsigned_abs(),
    )
}

/// The month names of HTTP dates, January first.
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The day names of IMF-fixdate and asctime dates.
const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// The day names of RFC 850 dates.
const LONG_DAY_NAMES: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// The time an HTTP date names, in milliseconds since the epoch: IMF-fixdate, RFC 850 or
/// asctime, exactly as written, as `RetryAfter.parseHttpDate` reads them. Its day name is not
/// checked against its date; an RFC 850 date's two-digit year is read against `now`.
fn http_date_ms(text: &str, now: DateTime<Utc>) -> Option<i64> {
    let mut parts = DateParts::new(text);
    if let Some(time) = parts.imf_fixdate() {
        return Some(time);
    }
    let mut parts = DateParts::new(text);
    if let Some(time) = parts.rfc_850(now) {
        return Some(time);
    }
    DateParts::new(text).asctime()
}

/// An HTTP date being read, from its start.
struct DateParts<'a> {
    rest: &'a str,
}

impl<'a> DateParts<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text }
    }

    /// `Sun, 06 Nov 1994 08:49:37 GMT`.
    fn imf_fixdate(&mut self) -> Option<i64> {
        self.one_of(&DAY_NAMES)?;
        self.literal(", ")?;
        let day = self.digits(2)?;
        self.literal(" ")?;
        let month = self.month()?;
        self.literal(" ")?;
        let year = self.digits(4)?;
        self.literal(" ")?;
        let time = self.time_of_day()?;
        self.literal(" GMT")?;
        self.done()?;
        utc_ms(year, month, day, time)
    }

    /// `Sunday, 06-Nov-94 08:49:37 GMT`: the year is the one of the century in which it is at
    /// most 50 years past `now`.
    fn rfc_850(&mut self, now: DateTime<Utc>) -> Option<i64> {
        self.one_of(&LONG_DAY_NAMES)?;
        self.literal(", ")?;
        let day = self.digits(2)?;
        self.literal("-")?;
        let month = self.month()?;
        self.literal("-")?;
        let two_digit_year = self.digits(2)?;
        self.literal(" ")?;
        let time = self.time_of_day()?;
        self.literal(" GMT")?;
        self.done()?;
        let this_year = i64::from(now.year());
        let year = this_year - this_year.rem_euclid(100) + two_digit_year;
        let at = utc_ms(year, month, day, time)?;
        // `setUTCFullYear` moves a 29 February to 1 March in a year with no such day.
        let lookahead_date = NaiveDate::from_ymd_opt(now.year() + 50, now.month(), now.day())
            .or_else(|| NaiveDate::from_ymd_opt(now.year() + 50, 3, 1))
            .unwrap_or(NaiveDate::MAX);
        let lookahead_end = lookahead_date
            .and_time(now.time())
            .and_utc()
            .timestamp_millis();
        if at > lookahead_end {
            return utc_ms(year - 100, month, day, time);
        }
        Some(at)
    }

    /// `Sun Nov  6 08:49:37 1994`.
    fn asctime(&mut self) -> Option<i64> {
        self.one_of(&DAY_NAMES)?;
        self.literal(" ")?;
        let month = self.month()?;
        self.literal(" ")?;
        let day = match self.literal(" ") {
            Some(()) => self.digits(1)?,
            None => self.digits(2)?,
        };
        self.literal(" ")?;
        let time = self.time_of_day()?;
        self.literal(" ")?;
        let year = self.digits(4)?;
        self.done()?;
        utc_ms(year, month, day, time)
    }

    fn literal(&mut self, expected: &str) -> Option<()> {
        self.rest = self.rest.strip_prefix(expected)?;
        Some(())
    }

    fn one_of(&mut self, names: &[&str]) -> Option<usize> {
        let rest = self.rest;
        let index = names.iter().position(|name| rest.starts_with(name))?;
        self.rest = &rest[names[index].len()..];
        Some(index)
    }

    fn month(&mut self) -> Option<u32> {
        let index = self.one_of(&MONTHS)?;
        u32::try_from(index).ok().map(|index| index + 1)
    }

    /// Exactly `count` ASCII digits, as a number.
    fn digits(&mut self, count: usize) -> Option<i64> {
        let rest = self.rest;
        let digits = rest.get(..count)?;
        if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        self.rest = &rest[count..];
        digits.parse().ok()
    }

    /// `08:49:37`: hours, minutes and seconds, each two digits.
    fn time_of_day(&mut self) -> Option<(i64, i64, i64)> {
        let hours = self.digits(2)?;
        self.literal(":")?;
        let minutes = self.digits(2)?;
        self.literal(":")?;
        let seconds = self.digits(2)?;
        Some((hours, minutes, seconds))
    }

    fn done(&self) -> Option<()> {
        self.rest.is_empty().then_some(())
    }
}

/// The moment `year`-`month`-`day` at `time` names in UTC, in milliseconds since the epoch, or
/// `None` for a day the month does not have or a time past 23:59:60 (`toUtcMs`). A 60th second
/// is the next minute's first.
fn utc_ms(
    year: i64,
    month: u32,
    day: i64,
    (hours, minutes, seconds): (i64, i64, i64),
) -> Option<i64> {
    let date = NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, u32::try_from(day).ok()?)?;
    if hours > 23 || minutes > 59 || seconds > 60 {
        return None;
    }
    let midnight = date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis();
    Some(midnight + ((hours * 60 + minutes) * 60 + seconds) * 1000)
}

/// Whether the probe is registered and its heartbeats are answered, as `/status/ready` tells
/// it (`ProbeReadiness`).
#[derive(Debug, Clone, Default)]
pub(crate) struct ProbeReadiness {
    state: Arc<Mutex<ReadinessState>>,
}

#[derive(Debug, Default)]
struct ReadinessState {
    registered: bool,
    consecutive_alive_failures: u32,
    last_alive_failure_reason: Option<String>,
}

impl ProbeReadiness {
    /// The probe is registered: a heartbeat failure before it no longer counts.
    pub(crate) fn mark_registered(&self) {
        let mut state = self.state.lock();
        state.registered = true;
        state.consecutive_alive_failures = 0;
        state.last_alive_failure_reason = None;
    }

    /// A heartbeat was answered.
    pub(crate) fn mark_alive_success(&self) {
        let mut state = self.state.lock();
        state.consecutive_alive_failures = 0;
        state.last_alive_failure_reason = None;
    }

    /// A heartbeat failed, for `reason`.
    pub(crate) fn mark_alive_failure(&self, reason: String) {
        let mut state = self.state.lock();
        state.consecutive_alive_failures = state.consecutive_alive_failures.saturating_add(1);
        state.last_alive_failure_reason = Some(if reason.is_empty() {
            "Heartbeat request failed".to_string()
        } else {
            reason
        });
    }

    /// Why the probe is not ready, if it is not (`ProbeReadiness.checkReady`).
    pub(crate) fn check(&self) -> Result<(), String> {
        let state = self.state.lock();
        if !state.registered {
            return Err("Probe is not registered with the OneUptime server yet.".to_string());
        }
        if state.consecutive_alive_failures >= MAX_CONSECUTIVE_ALIVE_FAILURES {
            let detail = state
                .last_alive_failure_reason
                .as_ref()
                .map(|reason| format!(" ({reason})"))
                .unwrap_or_default();
            return Err(format!(
                "Probe has failed {} consecutive alive heartbeats{detail}.",
                state.consecutive_alive_failures
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::StatusCode;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// OneUptime's answer of `status`, saying `stated`, with `retry_after` as its `Retry-After`.
    fn answer(
        status: u16,
        stated: &str,
        retry_after: Option<&str>,
    ) -> Result<ProbeClientError, Box<dyn std::error::Error>> {
        Ok(ProbeClientError::HttpStatus {
            status: StatusCode::from_u16(status)?,
            message: String::new(),
            retry_after: None,
            stated: stated.to_string(),
            retry_after_value: retry_after.map(str::to_string),
        })
    }

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    fn no_answer() -> ProbeClientError {
        ProbeClientError::Transport("tcp connect error: Connection refused".to_string())
    }

    const STOPS: &str =
        "This probe stops: OneUptime refused its registration, and trying again would not change that.";

    #[test]
    fn a_refusal_stops_the_probe_in_oneuptime_s_words() -> TestResult {
        assert_eq!(
            refusal(&answer(400, " Invalid Probe ID or Probe Key\n", None)?),
            Some(format!(
                "{STOPS} OneUptime answered (HTTP 400): Invalid Probe ID or Probe Key"
            ))
        );
        assert_eq!(
            refusal(&answer(401, "\u{feff} ", None)?),
            Some(format!(
                "{STOPS} OneUptime answered HTTP 401 without saying why; a proxy between this probe and OneUptime may have answered instead"
            ))
        );
        assert_eq!(
            refusal(&answer(403, "Forbidden", None)?),
            Some(format!("{STOPS} OneUptime answered (HTTP 403): Forbidden"))
        );
        // Anything else may pass.
        for status in [404, 408, 429, 500, 502, 503] {
            assert_eq!(refusal(&answer(status, "Busy", None)?), None, "{status}");
        }
        assert_eq!(refusal(&no_answer()), None);
        Ok(())
    }

    #[test]
    fn the_wait_is_half_a_minute_and_then_about_one() -> TestResult {
        let now = at("2026-12-14T10:00:00Z")?;
        for (failed, seconds) in [(0, 30), (1, 30), (2, 60), (3, 60), (31, 60), (u32::MAX, 60)] {
            let shortest = Duration::from_secs(seconds);
            assert_eq!(shortest_wait(failed, &no_answer(), now), shortest);
            let waits: Vec<Duration> = (0..100).map(|_| wait(failed, &no_answer(), now)).collect();
            let longest = LONGEST_REGISTRATION_WAIT.min(shortest * 6 / 5);
            let is_near = |wait: &Duration| (shortest..=longest).contains(wait);
            assert!(waits.iter().all(is_near), "{failed}: {waits:?}");
            // Probes that were started together do not ask at one moment.
            assert!(waits.iter().any(|wait| *wait != waits[0]), "{waits:?}");
        }
        Ok(())
    }

    #[test]
    fn a_busy_answer_waits_out_its_retry_after_up_to_15_minutes() -> TestResult {
        let now = at("2026-12-14T10:00:00Z")?;
        let seconds = |failed: u32,
                       status: u16,
                       value: Option<&str>|
         -> Result<u64, Box<dyn std::error::Error>> {
            Ok(shortest_wait(failed, &answer(status, "", value)?, now).as_secs())
        };
        assert_eq!(seconds(1, 429, Some("600"))?, 600);
        assert_eq!(seconds(1, 429, Some("Mon, 14 Dec 2026 10:12:00 GMT"))?, 720);
        // The back-off when it is longer.
        assert_eq!(seconds(1, 429, Some("5"))?, 30);
        assert_eq!(seconds(5, 429, Some("40"))?, 60);
        assert_eq!(seconds(5, 429, Some("100"))?, 100);
        // At most 15 minutes.
        assert_eq!(seconds(1, 429, Some("86400"))?, 900);
        // A wait it cannot read, or none, or one another answer asks for, is the back-off.
        assert_eq!(seconds(1, 429, Some("soon"))?, 30);
        assert_eq!(seconds(1, 429, None)?, 30);
        assert_eq!(seconds(1, 503, Some("600"))?, 30);
        Ok(())
    }

    #[test]
    fn retry_after_is_read_as_node_s_retry_after_reads_it() -> TestResult {
        let now = at("2026-12-14T10:00:00Z")?;
        for (value, wait_ms) in [
            ("120", Some(120_000)),
            (" \t120\t ", Some(120_000)),
            // At least a second, and at most 15 minutes.
            ("0", Some(1_000)),
            ("99999999999999999999999", Some(900_000)),
            ("", None),
            (" \t", None),
            ("-5", None),
            ("1.5", None),
            ("12 s", None),
            ("\u{a0}120", None),
            // IMF-fixdate, RFC 850 and asctime; the day name is not checked.
            ("Mon, 14 Dec 2026 10:05:00 GMT", Some(300_000)),
            ("Sun, 14 Dec 2026 10:05:00 GMT", Some(300_000)),
            ("Monday, 14-Dec-26 10:05:00 GMT", Some(300_000)),
            ("Mon Dec 14 10:05:00 2026", Some(300_000)),
            ("Mon Dec 15 10:00:00 2026", Some(900_000)),
            // A time gone by is a second.
            ("Mon Dec  4 10:05:00 2026", Some(1_000)),
            ("Mon, 14 Dec 2026 09:00:00 GMT", Some(1_000)),
            // A 60th second is the next minute's first.
            ("Mon, 14 Dec 2026 10:04:60 GMT", Some(300_000)),
            // Anything else is no date.
            ("Mon, 14 Dec 2026 10:05:00 UTC", None),
            ("Mon, 14 Dec 2026 10:05:00 GMT now", None),
            ("Mon,14 Dec 2026 10:05:00 GMT", None),
            ("Mon, 31 Feb 2026 10:05:00 GMT", None),
            ("Mon, 14 Dec 2026 24:00:00 GMT", None),
            ("Mon, 14 Dec 2026 10:60:00 GMT", None),
            ("Mon, 14 Dec 2026 10:05:61 GMT", None),
            ("Mon, 14 Dek 2026 10:05:00 GMT", None),
            ("Mon, 1x Dec 2026 10:05:00 GMT", None),
            ("Mon, 14 Dec 2026 10.05:00 GMT", None),
            ("Mon, 14 Dec 2026 10:05.00 GMT", None),
            ("Mon, 14 Dec 2026 10:05:00", None),
            ("Mon, 14 Dec 2026", None),
            ("Mon, 14 Dec", None),
            ("Mon, 14", None),
            ("Mon,", None),
            ("Monday, 14 Dec 26 10:05:00 GMT", None),
            ("Monday, 14-Dec 26 10:05:00 GMT", None),
            ("Monday, 14-Dec-2026 10:05:00 GMT", None),
            ("Monday 14-Dec-26 10:05:00 GMT", None),
            ("Monday, 14-Dec-26 10:05:00", None),
            ("Monday, 14-Dec-26 10:05", None),
            ("Mon Dec 14 10:05:00 26", None),
            ("Mon Dec 14 10:05:00", None),
            ("Mon Dec 14 10:05", None),
            ("Mon Dec 14", None),
            ("Mon Dec", None),
            ("Mon Dec  x 10:05:00 2026", None),
            ("Mon Dec 1 10:05:00 2026", None),
            ("Mon Dec 14 10:05:00 2026 GMT", None),
            ("Mon 14 Dec 2026", None),
        ] {
            assert_eq!(retry_after_ms(value, now), wait_ms, "{value:?}");
        }
        Ok(())
    }

    #[test]
    fn an_rfc_850_year_is_the_one_at_most_50_years_ahead() -> TestResult {
        let now = at("2026-12-14T10:00:00Z")?;
        let ms = |text: &str| -> Result<Option<i64>, chrono::ParseError> {
            Ok(Some(at(text)?.timestamp_millis()))
        };
        assert_eq!(
            http_date_ms("Monday, 14-Dec-76 10:00:00 GMT", now),
            ms("2076-12-14T10:00:00Z")?
        );
        assert_eq!(
            http_date_ms("Tuesday, 15-Dec-76 10:00:00 GMT", now),
            ms("1976-12-15T10:00:00Z")?
        );
        assert_eq!(
            http_date_ms("Sunday, 06-Nov-94 08:49:37 GMT", now),
            ms("1994-11-06T08:49:37Z")?
        );
        // From a 29 February, 50 years on is 1 March.
        let leap_day = at("2028-02-29T00:00:00Z")?;
        assert_eq!(
            http_date_ms("Tuesday, 01-Mar-78 00:00:00 GMT", leap_day),
            ms("2078-03-01T00:00:00Z")?
        );
        assert_eq!(
            http_date_ms("Tuesday, 01-Mar-78 00:00:01 GMT", leap_day),
            ms("1978-03-01T00:00:01Z")?
        );
        // A day this century's year does not have is no date, whatever the last century's had.
        assert_eq!(http_date_ms("Monday, 29-Feb-27 10:00:00 GMT", now), None);
        Ok(())
    }

    #[test]
    fn each_failed_attempt_is_logged_with_its_cause_and_its_wait() -> TestResult {
        let url = "https://oneuptime.example.com/probe-ingest";
        let line = |attempt: u32, cause: &str, wait: &str| {
            format!(
                "Failed to register probe with OneUptime at {url} (attempt {attempt}): {cause}. Trying again in {wait}: the probe keeps trying until OneUptime answers, and /status/ready says it is not registered until then."
            )
        };
        assert_eq!(
            describe_retry(
                1,
                &answer(502, " Bad gateway ", None)?,
                Duration::from_secs(30),
                url
            ),
            line(1, "OneUptime answered HTTP 502: Bad gateway", "30 seconds")
        );
        assert_eq!(
            describe_retry(3, &answer(503, " ", None)?, Duration::from_secs(120), url),
            line(3, "OneUptime answered HTTP 503", "2 minutes")
        );
        assert_eq!(
            describe_retry(2, &no_answer(), Duration::from_secs(60), url),
            line(2, "tcp connect error: Connection refused", "1 minute")
        );
        Ok(())
    }

    #[test]
    fn waits_are_said_in_seconds_or_in_whole_minutes() {
        let said: Vec<String> = [
            0, 1, 999, 1_000, 1_001, 59_000, 60_000, 61_000, 90_000, 120_000, 900_000,
        ]
        .iter()
        .map(|ms| describe_wait(Duration::from_millis(*ms)))
        .collect();
        assert_eq!(
            said,
            [
                "1 second",
                "1 second",
                "1 second",
                "1 second",
                "2 seconds",
                "59 seconds",
                "1 minute",
                "61 seconds",
                "90 seconds",
                "2 minutes",
                "15 minutes"
            ]
        );
    }

    #[test]
    fn failures_are_warnings_for_the_first_90_seconds() {
        let as_errors: Vec<bool> = (1..=4).map(should_log_as_error).collect();
        assert_eq!(as_errors, [false, false, true, true]);
    }

    #[test]
    fn readiness_waits_for_registration_and_falls_after_three_failed_heartbeats() {
        let readiness = ProbeReadiness::default();
        assert_eq!(
            readiness.check(),
            Err("Probe is not registered with the OneUptime server yet.".to_string())
        );
        // What failed before the probe registered no longer counts.
        for _ in 0..3 {
            readiness.mark_alive_failure("HTTP 500".to_string());
        }
        readiness.mark_registered();
        assert_eq!(readiness.check(), Ok(()));
        readiness.mark_alive_failure("HTTP 500".to_string());
        readiness.mark_alive_failure("HTTP 502".to_string());
        assert_eq!(readiness.check(), Ok(()));
        readiness.mark_alive_failure(String::new());
        assert_eq!(
            readiness.check(),
            Err(
                "Probe has failed 3 consecutive alive heartbeats (Heartbeat request failed)."
                    .to_string()
            )
        );
        readiness.mark_alive_failure("HTTP 503".to_string());
        assert_eq!(
            readiness.check(),
            Err("Probe has failed 4 consecutive alive heartbeats (HTTP 503).".to_string())
        );
        readiness.mark_alive_success();
        assert_eq!(readiness.check(), Ok(()));
    }

    #[test]
    fn text_is_trimmed_as_javascript_trims_it() {
        assert_eq!(js_trim("\u{feff}\u{a0}\u{2028} said \t\r\n"), "said");
        assert_eq!(js_trim("\u{85}said\u{85}"), "\u{85}said\u{85}");
    }
}
